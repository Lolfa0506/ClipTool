"""Game audio (WASAPI loopback) + microphone capture, mixed to one stereo stream.

The mixer is driven by the wall clock: it always emits exactly 48000 frames per
second, so the stream stays continuous even when a device delivers nothing
(WASAPI loopback sends no packets while the game is silent).
"""
from __future__ import annotations

import logging
import queue
import threading
import time
from typing import Callable

import numpy as np
import pyaudiowpatch as pa
import soxr

log = logging.getLogger(__name__)

RATE = 48000
CHANNELS = 2
MAX_BUFFER_S = 0.25   # drop old audio if a source runs ahead (clock drift)
TRIM_TO_S = 0.08
STARTUP_SYNC_S = 4.0  # drop stale audio while ffmpeg starts up
STALE_S = 0.05


def list_devices() -> tuple[list[str], list[str]]:
    """Return (output device names, input device names) for WASAPI."""
    p = pa.PyAudio()
    try:
        wasapi = p.get_host_api_info_by_type(pa.paWASAPI)
        outs, ins = [], []
        for d in p.get_device_info_generator_by_host_api(host_api_index=wasapi["index"]):
            if d.get("isLoopbackDevice"):
                continue
            if d["maxOutputChannels"] > 0:
                outs.append(d["name"])
            if d["maxInputChannels"] > 0:
                ins.append(d["name"])
        return outs, ins
    finally:
        p.terminate()


def _find_device(p: pa.PyAudio, name: str, loopback: bool) -> dict | None:
    wasapi = p.get_host_api_info_by_type(pa.paWASAPI)
    if loopback:
        if not name:
            return p.get_default_wasapi_loopback()
        for d in p.get_loopback_device_info_generator():
            if d["name"].startswith(name):
                return d
        return p.get_default_wasapi_loopback()
    if not name:
        idx = wasapi["defaultInputDevice"]
        return p.get_device_info_by_index(idx) if idx >= 0 else None
    for d in p.get_device_info_generator_by_host_api(host_api_index=wasapi["index"]):
        if d["name"] == name and d["maxInputChannels"] > 0 and not d.get("isLoopbackDevice"):
            return d
    idx = wasapi["defaultInputDevice"]
    return p.get_device_info_by_index(idx) if idx >= 0 else None


class _Source:
    """One capture device -> 48 kHz stereo float32 ring buffer."""

    def __init__(self, p: pa.PyAudio, info: dict, volume: float, label: str):
        self.label = label
        self.volume = volume
        self.channels = max(1, int(info["maxInputChannels"]))
        self.in_rate = int(info["defaultSampleRate"])
        self.resampler = (
            soxr.ResampleStream(self.in_rate, RATE, CHANNELS, dtype="float32")
            if self.in_rate != RATE else None
        )
        self._chunks: list[np.ndarray] = []
        self._frames = 0
        self._lock = threading.Lock()
        self.stream = p.open(
            format=pa.paFloat32,
            channels=self.channels,
            rate=self.in_rate,
            input=True,
            input_device_index=info["index"],
            frames_per_buffer=int(self.in_rate * 0.01),
            stream_callback=self._callback,
        )
        log.info("audio source %s: %s (%d ch, %d Hz)", label, info["name"], self.channels, self.in_rate)

    def _callback(self, data, frame_count, time_info, status):
        a = np.frombuffer(data, dtype=np.float32).reshape(-1, self.channels)
        if self.channels == 1:
            a = np.repeat(a, 2, axis=1)
        elif self.channels > 2:
            a = a[:, :2]
        if self.resampler is not None:
            a = self.resampler.resample_chunk(np.ascontiguousarray(a))
        with self._lock:
            self._chunks.append(a.copy())
            self._frames += len(a)
            if self._frames > RATE * MAX_BUFFER_S:
                self._drop_to(int(RATE * TRIM_TO_S))
        return (None, pa.paContinue)

    def _drop_to(self, keep: int) -> None:
        while self._chunks and self._frames - len(self._chunks[0]) >= keep:
            self._frames -= len(self._chunks.pop(0))

    def read(self, n: int) -> np.ndarray:
        out = np.zeros((n, CHANNELS), dtype=np.float32)
        pos = 0
        with self._lock:
            while pos < n and self._chunks:
                c = self._chunks[0]
                take = min(n - pos, len(c))
                out[pos:pos + take] = c[:take]
                pos += take
                if take == len(c):
                    self._chunks.pop(0)
                else:
                    self._chunks[0] = c[take:]
                self._frames -= take
        return out

    def close(self) -> None:
        try:
            self.stream.stop_stream()
            self.stream.close()
        except Exception:  # noqa: BLE001
            pass


class AudioMixer:
    """Capture configured sources and hand mixed PCM (f32le, 48k, stereo) to `sink`."""

    def __init__(self, cfg: dict, sink: Callable[[bytes], None]):
        self.cfg = cfg
        self.sink = sink
        self._p: pa.PyAudio | None = None
        self._sources: list[_Source] = []
        self._running = threading.Event()
        self._q: queue.Queue[tuple[float, bytes] | None] = queue.Queue()
        self._threads: list[threading.Thread] = []

    @property
    def enabled(self) -> bool:
        return bool(self.cfg["game_audio"] or self.cfg["mic"])

    def start(self) -> None:
        self._p = pa.PyAudio()
        if self.cfg["game_audio"]:
            info = _find_device(self._p, self.cfg["game_audio_device"], loopback=True)
            if info:
                self._sources.append(_Source(self._p, info, float(self.cfg["game_volume"]), "game"))
        if self.cfg["mic"]:
            info = _find_device(self._p, self.cfg["mic_device"], loopback=False)
            if info:
                self._sources.append(_Source(self._p, info, float(self.cfg["mic_volume"]), "mic"))
        self._running.set()
        for target in (self._mix_loop, self._write_loop):
            t = threading.Thread(target=target, daemon=True, name=target.__name__)
            t.start()
            self._threads.append(t)

    def _mix_loop(self) -> None:
        start = time.perf_counter()
        produced = 0
        while self._running.is_set():
            target = int((time.perf_counter() - start) * RATE)
            n = target - produced
            if n < RATE // 100:
                time.sleep(0.005)
                continue
            mix = np.zeros((n, CHANNELS), dtype=np.float32)
            for s in self._sources:
                mix += s.read(n) * s.volume
            np.clip(mix, -1.0, 1.0, out=mix)
            self._q.put((time.perf_counter(), mix.tobytes()))
            produced += n

    def _write_loop(self) -> None:
        # ffmpeg reads stdin only once its pipeline runs. Audio queued before that
        # would land at t=0 and play ahead of the picture, so during start-up
        # stale chunks are dropped. After that nothing is dropped (keeps sync).
        startup_end = time.perf_counter() + STARTUP_SYNC_S
        while True:
            item = self._q.get()
            if item is None or not self._running.is_set():
                return
            created, data = item
            now = time.perf_counter()
            if now < startup_end and now - created > STALE_S:
                continue
            try:
                self.sink(data)
            except (BrokenPipeError, OSError, ValueError):
                log.warning("audio sink closed")
                self._running.clear()
                return

    def stop(self) -> None:
        self._running.clear()
        self._q.put(None)
        for t in self._threads:
            t.join(timeout=1)
        for s in self._sources:
            s.close()
        self._sources.clear()
        if self._p:
            self._p.terminate()
            self._p = None

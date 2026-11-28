"""Replay buffer: ffmpeg records the screen into short .ts segments; saving a clip
joins the newest segments into one MP4 (no re-encode, takes about a second)."""
from __future__ import annotations

import json
import logging
import math
import re
import shutil
import subprocess
import threading
import time
from datetime import datetime
from pathlib import Path
from typing import Callable

from . import config
from .audio import CHANNELS, RATE, AudioMixer
from .util import CREATE_NO_WINDOW, find_ffmpeg, foreground_app_name, kill_with_app

log = logging.getLogger(__name__)

SEGMENT_S = 2                     # keyframe interval = segment length
SEG_RE = re.compile(r"seg_(\d+)\.ts$")

ENCODERS = {
    # name: {codec: ffmpeg encoder}
    "nvenc": {"h264": "h264_nvenc", "hevc": "hevc_nvenc", "av1": "av1_nvenc"},
    "amf": {"h264": "h264_amf", "hevc": "hevc_amf", "av1": "av1_amf"},
    "qsv": {"h264": "h264_qsv", "hevc": "hevc_qsv", "av1": "av1_qsv"},
    "cpu": {"h264": "libx264", "hevc": "libx265", "av1": "libsvtav1"},
}

StatusCallback = Callable[[str, str], None]   # (state, message) state: running|stopped|error


class Recorder:
    def __init__(self, cfg: dict, on_status: StatusCallback | None = None):
        self.cfg = cfg
        self.on_status = on_status or (lambda s, m: None)
        self.ffmpeg, self.ffprobe = "", ""
        self.encoder_name = ""
        self._encoder_cache: dict[tuple[str, str], str] = {}
        self._proc: subprocess.Popen | None = None
        self._mixer: AudioMixer | None = None
        self._log_fh = None
        self._stopping = threading.Event()
        self._lock = threading.Lock()
        self._protected: set[int] = set()
        self._started_at = 0.0
        self._gen = 0
        self.mixer_factory: Callable[[dict, Callable[[bytes], None]], AudioMixer] = AudioMixer

    # ------------------------------------------------------------------ state
    @property
    def running(self) -> bool:
        return self._proc is not None and self._proc.poll() is None

    # ---------------------------------------------------------------- encoder
    def _encoder_works(self, enc: str) -> bool:
        cmd = [self.ffmpeg, "-hide_banner", "-loglevel", "error", "-f", "lavfi",
               "-i", "color=black:s=640x360:r=30:d=0.3", "-pix_fmt", "nv12", "-c:v", enc, "-f", "null", "-"]
        try:
            return subprocess.run(cmd, capture_output=True, timeout=20, creationflags=CREATE_NO_WINDOW).returncode == 0
        except (OSError, subprocess.TimeoutExpired):
            return False

    def pick_encoder(self) -> tuple[str, str]:
        """Return (family, ffmpeg encoder name)."""
        codec = self.cfg["codec"]
        wanted = self.cfg["encoder"]
        self.ensure_ffmpeg()
        key = (wanted, codec)
        if key in self._encoder_cache:
            fam = self._encoder_cache[key]
            return fam, ENCODERS[fam][codec]
        # Testing encoders takes seconds, so the result is kept on disk between starts.
        disk_key = f"{self.ffmpeg}|{wanted}|{codec}"
        saved = self._load_encoder_cache()
        if saved.get(disk_key) in ENCODERS:
            fam = saved[disk_key]
            self._encoder_cache[key] = fam
            return fam, ENCODERS[fam][codec]
        order = [wanted] if wanted != "auto" else ["nvenc", "amf", "qsv", "cpu"]
        for fam in order:
            enc = ENCODERS[fam][codec]
            if self._encoder_works(enc):
                self._encoder_cache[key] = fam
                saved[disk_key] = fam
                self._save_encoder_cache(saved)
                return fam, enc
        if wanted != "auto":
            raise RuntimeError(f"Encoder {ENCODERS[wanted][codec]} funktioniert auf diesem PC nicht.")
        raise RuntimeError("Kein funktionierender Video-Encoder gefunden.")

    @staticmethod
    def _load_encoder_cache() -> dict:
        try:
            return json.loads((config.LOCAL_DIR / "encoders.json").read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}

    @staticmethod
    def _save_encoder_cache(data: dict) -> None:
        try:
            config.LOCAL_DIR.mkdir(parents=True, exist_ok=True)
            (config.LOCAL_DIR / "encoders.json").write_text(json.dumps(data), encoding="utf-8")
        except OSError:
            pass

    def forget_encoder(self) -> None:
        """Drop cached encoder choices (e.g. after the graphics card changed)."""
        self._encoder_cache.clear()
        (config.LOCAL_DIR / "encoders.json").unlink(missing_ok=True)

    def ensure_ffmpeg(self) -> str:
        if not self.ffmpeg:
            self.ffmpeg, self.ffprobe = find_ffmpeg(self.cfg.get("ffmpeg_path", ""))
        return self.ffmpeg

    def _video_args(self, fam: str, enc: str) -> list[str]:
        fps = int(self.cfg["fps"])
        q = int(self.cfg["quality"])
        maxrate = f"{int(self.cfg['max_bitrate_mbps'])}M"
        bufsize = f"{int(self.cfg['max_bitrate_mbps']) * 2}M"
        gop = ["-g", str(fps * SEGMENT_S), "-force_key_frames", f"expr:gte(t,n_forced*{SEGMENT_S})"]
        if fam == "nvenc":
            # ddagrab delivers D3D11 frames; NVENC takes them without a copy to RAM.
            return ["-c:v", enc, "-preset", "p5", "-tune", "hq", "-rc", "vbr", "-cq", str(q), "-b:v", "0",
                    "-maxrate", maxrate, "-bufsize", bufsize, "-forced-idr", "1", *gop]
        down = ["-vf", "hwdownload,format=bgra,format=nv12"]
        if fam == "amf":
            return [*down, "-c:v", enc, "-rc", "qvbr", "-qvbr_quality_level", str(q),
                    "-maxrate", maxrate, "-bufsize", bufsize, *gop]
        if fam == "qsv":
            return [*down, "-c:v", enc, "-global_quality", str(q), "-maxrate", maxrate, "-bufsize", bufsize, *gop]
        preset = ["-preset", "8"] if enc == "libsvtav1" else ["-preset", "veryfast"]
        return [*down, "-c:v", enc, *preset, "-crf", str(q), "-maxrate", maxrate, "-bufsize", bufsize, *gop]

    # ------------------------------------------------------------- start/stop
    def start(self) -> None:
        with self._lock:
            if self.running:
                return
            self._stopping.clear()
            try:
                self._start_locked()
            except Exception as e:  # noqa: BLE001
                log.exception("start failed")
                self._cleanup_proc()
                self.forget_encoder()   # next start tests the encoders again
                self.on_status("error", str(e))
                return
        self._gen += 1
        threading.Thread(target=self._watch, args=(self._proc, self._gen), daemon=True, name="ffmpeg-watch").start()
        threading.Thread(target=self._cleanup_loop, args=(self._gen,), daemon=True, name="buffer-cleanup").start()

    def _start_locked(self) -> None:
        self.ffmpeg, self.ffprobe = find_ffmpeg(self.cfg.get("ffmpeg_path", ""))
        fam, enc = self.pick_encoder()
        self.encoder_name = enc
        shutil.rmtree(config.BUFFER_DIR, ignore_errors=True)
        config.BUFFER_DIR.mkdir(parents=True, exist_ok=True)

        fps = int(self.cfg["fps"])
        grab = (f"ddagrab=output_idx={int(self.cfg['monitor'])}:framerate={fps}"
                f":draw_mouse={1 if self.cfg['draw_mouse'] else 0}")
        mixer = self.mixer_factory(self.cfg, self._write_audio)
        use_audio = mixer.enabled

        cmd = [self.ffmpeg, "-hide_banner", "-loglevel", "warning", "-nostats", "-y",
               "-f", "lavfi", "-i", grab]
        if use_audio:
            cmd += ["-probesize", "32", "-analyzeduration", "0",
                    "-f", "f32le", "-ar", str(RATE), "-ac", str(CHANNELS), "-ch_layout", "stereo", "-i", "pipe:0"]
        cmd += ["-map", "0:v"]
        if use_audio:
            cmd += ["-map", "1:a", "-c:a", "aac", "-b:a", f"{int(self.cfg['audio_bitrate_kbps'])}k"]
        cmd += self._video_args(fam, enc)
        cmd += ["-fps_mode", "cfr", "-r", str(fps),
                "-f", "segment", "-segment_time", str(SEGMENT_S), "-segment_format", "mpegts",
                "-reset_timestamps", "0", str(config.BUFFER_DIR / "seg_%06d.ts")]

        config.APP_DIR.mkdir(parents=True, exist_ok=True)
        self._log_fh = open(config.FFMPEG_LOG, "wb")  # noqa: SIM115
        self._log_fh.write((" ".join(cmd) + "\n\n").encode())
        self._log_fh.flush()
        log.info("starting ffmpeg: %s", " ".join(cmd))
        self._proc = subprocess.Popen(
            cmd, stdin=subprocess.PIPE if use_audio else subprocess.DEVNULL,
            stdout=subprocess.DEVNULL, stderr=self._log_fh, creationflags=CREATE_NO_WINDOW,
        )
        kill_with_app(self._proc)
        self._started_at = time.time()
        if use_audio:
            self._mixer = mixer
            mixer.start()

        # Fail fast if ffmpeg dies right away (wrong monitor, encoder error, ...).
        time.sleep(1.5)
        if self._proc.poll() is not None:
            raise RuntimeError("ffmpeg ist sofort beendet: " + self._last_ffmpeg_error())
        self.on_status("running", f"Buffer läuft · {fps} FPS · {enc}")

    def _write_audio(self, data: bytes) -> None:
        proc = self._proc
        if proc is None or proc.stdin is None:
            raise BrokenPipeError
        proc.stdin.write(data)

    def _last_ffmpeg_error(self) -> str:
        try:
            lines = [ln.strip() for ln in config.FFMPEG_LOG.read_text("utf-8", "replace").splitlines() if ln.strip()]
            return lines[-1] if len(lines) > 1 else "unbekannter Fehler"
        except OSError:
            return "unbekannter Fehler"

    def _watch(self, proc: subprocess.Popen | None, gen: int) -> None:
        if proc is None:
            return
        proc.wait()
        with self._lock:
            # Stopped on purpose, or already replaced by a restart: nothing to report.
            if self._stopping.is_set() or gen != self._gen or self._proc is not proc:
                return
            err = self._last_ffmpeg_error()
            log.error("ffmpeg exited (%s): %s", proc.returncode, err)
            self._cleanup_proc()
        self.on_status("error", f"Aufnahme abgebrochen: {err}")

    def stop(self) -> None:
        self._stopping.set()
        with self._lock:
            self._cleanup_proc()
        self.on_status("stopped", "Buffer gestoppt")

    def _cleanup_proc(self) -> None:
        if self._mixer:
            self._mixer.stop()
            self._mixer = None
        if self._proc:
            if self._proc.poll() is None:
                self._proc.terminate()
                try:
                    self._proc.wait(3)
                except subprocess.TimeoutExpired:
                    self._proc.kill()
            if self._proc.stdin:
                try:
                    self._proc.stdin.close()
                except OSError:
                    pass
            self._proc = None
        if self._log_fh:
            self._log_fh.close()
            self._log_fh = None

    # ---------------------------------------------------------------- buffer
    @staticmethod
    def _segments() -> list[tuple[int, Path]]:
        segs = []
        for p in config.BUFFER_DIR.glob("seg_*.ts"):
            m = SEG_RE.search(p.name)
            if m:
                segs.append((int(m.group(1)), p))
        segs.sort()
        return segs

    def _cleanup_loop(self, gen: int) -> None:
        while not self._stopping.wait(SEGMENT_S) and gen == self._gen:
            keep = math.ceil(int(self.cfg["buffer_seconds"]) / SEGMENT_S) + 2
            segs = self._segments()
            for num, path in segs[:-keep] if len(segs) > keep else []:
                if num in self._protected:
                    continue
                try:
                    path.unlink()
                except OSError:
                    pass

    def buffered_seconds(self) -> float:
        return max(0, len(self._segments()) - 1) * SEGMENT_S

    # ------------------------------------------------------------------ clip
    def save_clip(self, seconds: int | None = None, name: str | None = None) -> Path:
        """Save the last `seconds` before this call as MP4. Blocks ~0-2 s."""
        seconds = int(seconds or self.cfg["clip_seconds"])
        name = name or foreground_app_name()
        stamp = datetime.now().strftime("%Y-%m-%d_%H-%M-%S")

        segs = self._segments()
        if not segs:
            raise RuntimeError("Buffer ist leer. Läuft die Aufnahme?")
        current = segs[-1][0]
        # Wait until the segment that contains "now" is closed, so the moment
        # the hotkey was pressed is in the clip.
        deadline = time.time() + SEGMENT_S + 2.5
        while self.running and time.time() < deadline and self._segments()[-1][0] <= current:
            time.sleep(0.05)

        count = math.ceil(seconds / SEGMENT_S)
        # If ffmpeg stopped meanwhile, the last segment may be cut short; still usable.
        chosen = [s for s in self._segments() if s[0] <= current][-count:]
        nums = {n for n, _ in chosen}
        self._protected |= nums
        try:
            out_dir = Path(self.cfg["output_dir"])
            out_dir.mkdir(parents=True, exist_ok=True)
            out = out_dir / f"{name}_{stamp}.mp4"
            i = 2
            while out.exists():
                out = out_dir / f"{name}_{stamp}_{i}.mp4"
                i += 1
            concat = "concat:" + "|".join(p.name for _, p in chosen)
            # Second try without audio: if the audio feed died, the audio track
            # has no packets and the MP4 muxer refuses it.
            for maps in (["-map", "0:v", "-map", "0:a?"], ["-map", "0:v"]):
                cmd = [self.ffmpeg, "-hide_banner", "-loglevel", "error", "-y", "-i", concat,
                       *maps, "-c", "copy", "-movflags", "+faststart", str(out)]
                r = subprocess.run(cmd, cwd=config.BUFFER_DIR, capture_output=True, timeout=120,
                                   creationflags=CREATE_NO_WINDOW)
                if r.returncode == 0:
                    break
                log.warning("concat failed (%s): %s", maps, r.stderr.decode("utf-8", "replace")[-300:])
                out.unlink(missing_ok=True)
            if r.returncode != 0 or not out.exists():
                raise RuntimeError("Clip speichern fehlgeschlagen: " + r.stderr.decode("utf-8", "replace")[-300:])
            log.info("clip saved: %s (%d segments)", out, len(chosen))
            return out
        finally:
            self._protected -= nums

    # -------------------------------------------------------------- preview
    def grab_preview(self, monitor: int, out_png: Path) -> None:
        """Single screenshot of a monitor (to check the monitor index)."""
        if not self.ffmpeg:
            self.ffmpeg, self.ffprobe = find_ffmpeg(self.cfg.get("ffmpeg_path", ""))
        cmd = [self.ffmpeg, "-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi",
               "-i", f"ddagrab=output_idx={monitor}:framerate=5",
               "-vf", "hwdownload,format=bgra,scale=480:-2", "-frames:v", "1", str(out_png)]
        r = subprocess.run(cmd, capture_output=True, timeout=15, creationflags=CREATE_NO_WINDOW)
        if r.returncode != 0:
            raise RuntimeError(f"Monitor {monitor} nicht gefunden.")

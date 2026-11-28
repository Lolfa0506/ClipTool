"""ffmpeg helpers for finished clips: duration, thumbnail, frame-accurate trim."""
from __future__ import annotations

import re
import subprocess
from pathlib import Path

from .util import CREATE_NO_WINDOW

_DURATION = re.compile(r"Duration: (\d+):(\d+):(\d+(?:\.\d+)?)")


def probe_duration(ffmpeg: str, path: Path) -> float | None:
    """Seconds, read from `ffmpeg -i` (no ffprobe needed)."""
    try:
        r = subprocess.run([ffmpeg, "-hide_banner", "-i", str(path)], capture_output=True, timeout=15,
                           creationflags=CREATE_NO_WINDOW)
    except (OSError, subprocess.TimeoutExpired):
        return None
    m = _DURATION.search(r.stderr.decode("utf-8", "replace"))
    if not m:
        return None
    h, mi, s = m.groups()
    return int(h) * 3600 + int(mi) * 60 + float(s)


def make_thumbnail(ffmpeg: str, path: Path, out: Path, at: float = 1.0) -> bool:
    out.parent.mkdir(parents=True, exist_ok=True)
    for seek in (at, 0.0):
        cmd = [ffmpeg, "-v", "error", "-y", "-ss", str(seek), "-i", str(path), "-frames:v", "1",
               "-vf", "scale=640:-2", "-q:v", "3", str(out)]
        try:
            subprocess.run(cmd, capture_output=True, timeout=20, creationflags=CREATE_NO_WINDOW)
        except (OSError, subprocess.TimeoutExpired):
            return False
        if out.exists() and out.stat().st_size > 0:
            return True
    return False


def encode_args(family: str, encoder: str, quality: int) -> list[str]:
    q = str(quality)
    if family == "nvenc":
        args = ["-c:v", encoder, "-preset", "p5", "-tune", "hq", "-rc", "vbr", "-cq", q, "-b:v", "0"]
    elif family == "amf":
        args = ["-c:v", encoder, "-rc", "qvbr", "-qvbr_quality_level", q]
    elif family == "qsv":
        args = ["-c:v", encoder, "-global_quality", q]
    else:
        preset = "8" if encoder == "libsvtav1" else "veryfast"
        args = ["-c:v", encoder, "-preset", preset, "-crf", q]
    return [*args, "-pix_fmt", "yuv420p"]


def export_trim(ffmpeg: str, src: Path, dst: Path, start: float, end: float, video_args: list[str]) -> None:
    """Cut [start, end] seconds out of src. Re-encodes so the cut is exact to the frame."""
    cmd = [ffmpeg, "-hide_banner", "-loglevel", "error", "-y", "-ss", f"{start:.3f}", "-i", str(src),
           "-t", f"{max(0.1, end - start):.3f}", "-map", "0:v:0", "-map", "0:a?", *video_args,
           "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart", str(dst)]
    r = subprocess.run(cmd, capture_output=True, timeout=600, creationflags=CREATE_NO_WINDOW)
    if r.returncode != 0 or not dst.exists():
        dst.unlink(missing_ok=True)
        raise RuntimeError(r.stderr.decode("utf-8", "replace")[-400:] or "ffmpeg Fehler")

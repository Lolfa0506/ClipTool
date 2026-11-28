"""Settings storage (JSON in %APPDATA%\\ClipTool)."""
from __future__ import annotations

import json
import os
from pathlib import Path

APP_NAME = "ClipTool"
APP_DIR = Path(os.environ.get("APPDATA", Path.home())) / APP_NAME
LOCAL_DIR = Path(os.environ.get("LOCALAPPDATA", Path.home())) / APP_NAME
CONFIG_FILE = APP_DIR / "config.json"
BUFFER_DIR = LOCAL_DIR / "buffer"
LOG_FILE = APP_DIR / "cliptool.log"
FFMPEG_LOG = APP_DIR / "ffmpeg.log"

DEFAULTS: dict = {
    # video
    "fps": 60,
    "monitor": 0,                 # DXGI output index used by ffmpeg ddagrab
    "draw_mouse": True,
    "codec": "h264",              # h264 | hevc | av1
    "encoder": "auto",            # auto | nvenc | amf | qsv | cpu
    "quality": 23,                # constant quality (lower = better, bigger)
    "max_bitrate_mbps": 50,
    # replay buffer
    "buffer_seconds": 120,
    "clip_seconds": 30,
    "hotkey": "alt+f8",
    "output_dir": str(Path.home() / "Videos" / "Clips"),
    # audio
    "game_audio": True,
    "game_audio_device": "",      # "" = Windows default output
    "game_volume": 1.0,
    "mic": True,
    "mic_device": "",             # "" = Windows default input
    "mic_volume": 1.0,
    "audio_bitrate_kbps": 192,
    # misc
    "start_buffer_on_launch": False,  # user starts recording by hand
    "sound_feedback": True,
    "ffmpeg_path": "",            # "" = auto-detect
}


def load() -> dict:
    cfg = dict(DEFAULTS)
    try:
        cfg.update(json.loads(CONFIG_FILE.read_text(encoding="utf-8")))
    except FileNotFoundError:
        pass
    except (OSError, ValueError):
        # Broken file: keep defaults, do not crash the app.
        pass
    return cfg


def save(cfg: dict) -> None:
    APP_DIR.mkdir(parents=True, exist_ok=True)
    tmp = CONFIG_FILE.with_suffix(".tmp")
    tmp.write_text(json.dumps(cfg, indent=2, ensure_ascii=False), encoding="utf-8")
    tmp.replace(CONFIG_FILE)

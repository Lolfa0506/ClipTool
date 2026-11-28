"""Global hotkey via Win32 RegisterHotKey (no keyboard hook, works while a game has focus)."""
from __future__ import annotations

import ctypes
import logging
import threading
from ctypes import wintypes
from typing import Callable

log = logging.getLogger(__name__)

user32 = ctypes.windll.user32
kernel32 = ctypes.windll.kernel32

MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, MOD_NOREPEAT = 0x1, 0x2, 0x4, 0x8, 0x4000
WM_HOTKEY, WM_QUIT = 0x0312, 0x0012

MODS = {"alt": MOD_ALT, "ctrl": MOD_CONTROL, "control": MOD_CONTROL, "shift": MOD_SHIFT, "win": MOD_WIN}
NAMED_KEYS = {
    "space": 0x20, "pageup": 0x21, "pagedown": 0x22, "end": 0x23, "home": 0x24,
    "insert": 0x2D, "delete": 0x2E, "print": 0x2C, "printscreen": 0x2C, "pause": 0x13,
    "scrolllock": 0x91, "tab": 0x09, "enter": 0x0D, "backspace": 0x08,
    "left": 0x25, "up": 0x26, "right": 0x27, "down": 0x28,
}


def parse(hotkey: str) -> tuple[int, int]:
    """'ctrl+alt+f8' -> (modifiers, virtual key). Raises ValueError."""
    parts = [p.strip().lower() for p in hotkey.split("+") if p.strip()]
    if not parts:
        raise ValueError("leerer Hotkey")
    mods = 0
    for p in parts[:-1]:
        if p not in MODS:
            raise ValueError(f"unbekannte Modifier-Taste: {p}")
        mods |= MODS[p]
    key = parts[-1]
    if key in NAMED_KEYS:
        vk = NAMED_KEYS[key]
    elif key.startswith("f") and key[1:].isdigit() and 1 <= int(key[1:]) <= 24:
        vk = 0x70 + int(key[1:]) - 1
    elif key.startswith("num") and key[3:].isdigit() and len(key) == 4:
        vk = 0x60 + int(key[3:])
    elif len(key) == 1 and key.isalnum():
        vk = ord(key.upper())
    else:
        raise ValueError(f"unbekannte Taste: {key}")
    return mods, vk


class HotkeyListener:
    def __init__(self, hotkey: str, callback: Callable[[], None]):
        self.hotkey = hotkey
        self.callback = callback
        self._thread: threading.Thread | None = None
        self._tid = 0
        self._ready = threading.Event()
        self.error: str | None = None

    def start(self) -> bool:
        """Register the hotkey. Returns False (and sets .error) on failure."""
        mods, vk = parse(self.hotkey)
        self._ready.clear()
        self._thread = threading.Thread(target=self._run, args=(mods, vk), daemon=True, name="hotkey")
        self._thread.start()
        self._ready.wait(2)
        return self.error is None

    def _run(self, mods: int, vk: int) -> None:
        self._tid = kernel32.GetCurrentThreadId()
        if not user32.RegisterHotKey(None, 1, mods | MOD_NOREPEAT, vk):
            self.error = f"Hotkey '{self.hotkey}' ist schon von einem anderen Programm belegt."
            log.warning(self.error)
            self._ready.set()
            return
        self.error = None
        self._ready.set()
        log.info("hotkey registered: %s", self.hotkey)
        msg = wintypes.MSG()
        try:
            while user32.GetMessageW(ctypes.byref(msg), None, 0, 0) > 0:
                if msg.message == WM_HOTKEY:
                    try:
                        self.callback()
                    except Exception:  # noqa: BLE001
                        log.exception("hotkey callback failed")
        finally:
            user32.UnregisterHotKey(None, 1)

    def stop(self) -> None:
        if self._thread and self._thread.is_alive() and self._tid:
            user32.PostThreadMessageW(self._tid, WM_QUIT, 0, 0)
            self._thread.join(timeout=1)
        self._thread = None

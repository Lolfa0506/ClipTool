"""Small Windows helpers."""
from __future__ import annotations

import ctypes
import os
import re
import shutil
import subprocess
import sys
from ctypes import wintypes
from pathlib import Path

import psutil

user32 = ctypes.windll.user32
CREATE_NO_WINDOW = 0x08000000

_IGNORED = {"explorer", "python", "pythonw", "applicationframehost", "searchhost", "shellexperiencehost",
            "cliptool"}

FROZEN = getattr(sys, "frozen", False)


def resource_path(rel: str) -> Path:
    """File shipped with the app (assets, bundled ffmpeg). Works from source and from the PyInstaller build."""
    base = Path(getattr(sys, "_MEIPASS", Path(__file__).resolve().parent.parent))
    return base / rel


def foreground_app_name() -> str:
    """Name of the process owning the foreground window, e.g. 'VALORANT'."""
    hwnd = user32.GetForegroundWindow()
    pid = wintypes.DWORD()
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    try:
        name = psutil.Process(pid.value).name()
    except (psutil.Error, ValueError):
        return "Clip"
    stem = Path(name).stem
    if stem.lower() in _IGNORED:
        return "Desktop"
    # Strip common launcher suffixes: "FortniteClient-Win64-Shipping" -> "FortniteClient"
    stem = re.sub(r"(-Win64)?-Shipping$", "", stem, flags=re.I)
    return safe_filename(stem) or "Clip"


def safe_filename(name: str) -> str:
    return re.sub(r'[<>:"/\\|?*\x00-\x1f]', "_", name).strip(" .")


def find_ffmpeg(configured: str = "") -> tuple[str, str]:
    """Return paths (ffmpeg, ffprobe). Raises FileNotFoundError."""
    candidates = []
    if configured:
        candidates.append(Path(configured))
    candidates.append(resource_path("ffmpeg/ffmpeg.exe"))   # bundled with the installed app
    found = shutil.which("ffmpeg")
    if found:
        candidates.append(Path(found))
    local = Path(os.environ.get("LOCALAPPDATA", ""))
    candidates.append(local / "Microsoft" / "WinGet" / "Links" / "ffmpeg.exe")
    candidates += sorted((local / "Microsoft" / "WinGet" / "Packages").glob("Gyan.FFmpeg*/*/bin/ffmpeg.exe"))
    for c in candidates:
        if c.is_file():
            probe = c.with_name("ffprobe.exe")
            return str(c), str(probe) if probe.is_file() else ""
    raise FileNotFoundError("ffmpeg.exe nicht gefunden. Installieren: winget install Gyan.FFmpeg")


def open_path(path: Path) -> None:
    os.startfile(str(path))  # noqa: S606 - opens with the default app


def show_in_explorer(path: Path) -> None:
    subprocess.Popen(["explorer", "/select,", str(path)])


class _SHFILEOPSTRUCTW(ctypes.Structure):
    _fields_ = [
        ("hwnd", wintypes.HWND), ("wFunc", wintypes.UINT),
        ("pFrom", wintypes.LPCWSTR), ("pTo", wintypes.LPCWSTR),
        ("fFlags", ctypes.c_ushort), ("fAnyOperationsAborted", wintypes.BOOL),
        ("hNameMappings", ctypes.c_void_p), ("lpszProgressTitle", wintypes.LPCWSTR),
    ]


def move_to_recycle_bin(path: Path) -> bool:
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_SILENT, FOF_NOERRORUI = 3, 0x40, 0x10, 0x4, 0x400
    op = _SHFILEOPSTRUCTW(
        wFunc=FO_DELETE,
        pFrom=str(path.resolve()) + "\0\0",
        fFlags=FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI,
    )
    return ctypes.windll.shell32.SHFileOperationW(ctypes.byref(op)) == 0


class _JOBOBJECT_EXTENDED_LIMIT_INFORMATION(ctypes.Structure):
    _fields_ = [
        ("PerProcessUserTimeLimit", ctypes.c_int64), ("PerJobUserTimeLimit", ctypes.c_int64),
        ("LimitFlags", wintypes.DWORD), ("MinimumWorkingSetSize", ctypes.c_size_t),
        ("MaximumWorkingSetSize", ctypes.c_size_t), ("ActiveProcessLimit", wintypes.DWORD),
        ("Affinity", ctypes.c_size_t), ("PriorityClass", wintypes.DWORD), ("SchedulingClass", wintypes.DWORD),
        # IO_COUNTERS
        ("ReadOperationCount", ctypes.c_uint64), ("WriteOperationCount", ctypes.c_uint64),
        ("OtherOperationCount", ctypes.c_uint64), ("ReadTransferCount", ctypes.c_uint64),
        ("WriteTransferCount", ctypes.c_uint64), ("OtherTransferCount", ctypes.c_uint64),
        ("ProcessMemoryLimit", ctypes.c_size_t), ("JobMemoryLimit", ctypes.c_size_t),
        ("PeakProcessMemoryUsed", ctypes.c_size_t), ("PeakJobMemoryUsed", ctypes.c_size_t),
    ]


_job = None


def kill_with_app(proc: subprocess.Popen) -> None:
    """Put a child process in a job that Windows kills when this app exits (even on crash)."""
    global _job
    k32 = ctypes.windll.kernel32
    k32.CreateJobObjectW.restype = wintypes.HANDLE
    k32.OpenProcess.restype = wintypes.HANDLE
    if _job is None:
        job = k32.CreateJobObjectW(None, None)
        info = _JOBOBJECT_EXTENDED_LIMIT_INFORMATION()
        info.LimitFlags = 0x2000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if not k32.SetInformationJobObject(wintypes.HANDLE(job), 9, ctypes.byref(info), ctypes.sizeof(info)):
            return
        _job = job
    h = k32.OpenProcess(0x0001 | 0x0100, False, proc.pid)  # PROCESS_TERMINATE | PROCESS_SET_QUOTA
    if h:
        k32.AssignProcessToJobObject(wintypes.HANDLE(_job), wintypes.HANDLE(h))
        k32.CloseHandle(wintypes.HANDLE(h))


def single_instance(name: str) -> object | None:
    """Return a mutex handle, or None if another instance already runs."""
    kernel32 = ctypes.windll.kernel32
    handle = kernel32.CreateMutexW(None, False, name)
    if kernel32.GetLastError() == 183:  # ERROR_ALREADY_EXISTS
        return None
    return handle

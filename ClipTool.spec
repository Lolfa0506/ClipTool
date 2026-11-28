# PyInstaller build:  .venv\Scripts\pyinstaller ClipTool.spec --noconfirm
import glob
import os

ffmpeg = os.environ.get("CLIPTOOL_FFMPEG") or (sorted(glob.glob(os.path.expandvars(
    r"%LOCALAPPDATA%\Microsoft\WinGet\Packages\Gyan.FFmpeg*\*\bin\ffmpeg.exe"))) or [None])[-1]
if not ffmpeg or not os.path.isfile(ffmpeg):
    raise SystemExit("ffmpeg.exe not found. Set CLIPTOOL_FFMPEG or run: winget install Gyan.FFmpeg")

a = Analysis(
    ["main.py"],
    datas=[("assets/icon.ico", "assets"), ("assets/icon.png", "assets"), (ffmpeg, "ffmpeg")],
    excludes=["tkinter", "unittest", "pydoc", "PySide6.QtQml", "PySide6.QtQuick", "PySide6.QtPdf",
              "PySide6.QtWebEngineCore", "PySide6.Qt3DCore", "PySide6.QtCharts", "PySide6.QtDataVisualization"],
    noarchive=False,
)
pyz = PYZ(a.pure)
exe = EXE(
    pyz, a.scripts, [],
    exclude_binaries=True,
    name="ClipTool",
    icon="assets/icon.ico",
    version="packaging/version_info.txt",
    console=False,
    upx=False,
)
coll = COLLECT(exe, a.binaries, a.datas, name="ClipTool", upx=False)

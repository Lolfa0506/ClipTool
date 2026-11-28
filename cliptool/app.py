"""Application entry: logging, single instance, Qt setup."""
from __future__ import annotations

import ctypes
import logging
import os
import sys
from logging.handlers import RotatingFileHandler

from . import config

IPC_NAME = "ClipTool-ipc"


def _setup_logging() -> None:
    config.APP_DIR.mkdir(parents=True, exist_ok=True)
    logging.basicConfig(
        level=logging.INFO,
        format="%(asctime)s %(levelname)s %(name)s: %(message)s",
        handlers=[RotatingFileHandler(config.LOG_FILE, maxBytes=1_000_000, backupCount=2, encoding="utf-8")],
    )

    def hook(exc_type, exc, tb):
        logging.getLogger("cliptool").critical("unhandled", exc_info=(exc_type, exc, tb))
    sys.excepthook = hook


def main() -> int:
    _setup_logging()
    os.environ.setdefault("QT_MEDIA_BACKEND", "ffmpeg")
    try:  # own taskbar group + notification sender name
        ctypes.windll.shell32.SetCurrentProcessExplicitAppUserModelID("ClipTool.App")
    except (AttributeError, OSError):
        pass

    from PySide6.QtGui import QColor, QIcon, QPalette
    from PySide6.QtNetwork import QLocalServer, QLocalSocket
    from PySide6.QtWidgets import QApplication

    from .gui import theme as T
    from .gui.main_window import MainWindow
    from .util import resource_path

    app = QApplication(sys.argv)
    app.setApplicationName("ClipTool")
    app.setQuitOnLastWindowClosed(False)

    # Second start: wake up the running instance and exit.
    sock = QLocalSocket()
    sock.connectToServer(IPC_NAME)
    if sock.waitForConnected(300):
        sock.write(b"show")
        sock.flush()
        sock.waitForBytesWritten(300)
        return 0
    QLocalServer.removeServer(IPC_NAME)
    server = QLocalServer()
    server.listen(IPC_NAME)

    app.setStyle("Fusion")
    pal = QPalette()
    for role, color in ((QPalette.Window, T.CARD), (QPalette.WindowText, T.TEXT), (QPalette.Base, T.INPUT),
                        (QPalette.AlternateBase, T.CARD), (QPalette.Text, T.TEXT), (QPalette.Button, T.CARD_HOVER),
                        (QPalette.ButtonText, T.TEXT), (QPalette.Highlight, T.ACCENT),
                        (QPalette.HighlightedText, "#ffffff"), (QPalette.ToolTipBase, T.CARD),
                        (QPalette.ToolTipText, T.TEXT), (QPalette.PlaceholderText, T.MUTED)):
        pal.setColor(role, QColor(color))
    app.setPalette(pal)
    app.setStyleSheet(T.build_qss())
    app.setWindowIcon(QIcon(str(resource_path("assets/icon.ico"))))

    win = MainWindow(start_hidden="--minimized" in sys.argv)
    server.newConnection.connect(lambda: (server.nextPendingConnection(), win.show_window()))
    logging.getLogger("cliptool").info("ClipTool started (frozen=%s)", getattr(sys, "frozen", False))
    return app.exec()

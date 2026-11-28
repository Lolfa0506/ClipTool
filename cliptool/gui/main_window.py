"""Main window, tray icon and the glue between UI, recorder and hotkey."""
from __future__ import annotations

import logging
import sys
import threading
import winreg
import winsound
from pathlib import Path

from PySide6.QtCore import QMimeData, Qt, QTimer, QUrl, Signal
from PySide6.QtGui import QAction, QDesktopServices, QIcon, QPixmap
from PySide6.QtWidgets import (QApplication, QButtonGroup, QDialog, QFrame, QHBoxLayout, QInputDialog, QLabel,
                               QMainWindow, QMenu, QMessageBox, QProgressBar, QPushButton, QStackedWidget,
                               QSystemTrayIcon, QVBoxLayout, QWidget)

from .. import audio, config, hotkey, media
from ..recorder import Recorder
from ..util import FROZEN, move_to_recycle_bin, resource_path, safe_filename, show_in_explorer
from . import theme as T
from .clips import ClipsPage
from .player import PlayerPage
from .settings import SettingsPage

log = logging.getLogger(__name__)
RUN_KEY = r"Software\Microsoft\Windows\CurrentVersion\Run"

# Changing one of these restarts the recording.
RESTART_KEYS = {"fps", "monitor", "draw_mouse", "codec", "encoder", "quality", "max_bitrate_mbps",
                "game_audio", "game_audio_device", "game_volume", "mic", "mic_device", "mic_volume",
                "audio_bitrate_kbps", "ffmpeg_path"}


def autostart_command() -> str:
    if FROZEN:
        return f'"{sys.executable}" --minimized'
    pyw = Path(sys.executable).with_name("pythonw.exe")
    return f'"{pyw}" "{resource_path("main.py")}" --minimized'


def autostart_enabled() -> bool:
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, RUN_KEY) as k:
            winreg.QueryValueEx(k, config.APP_NAME)
            return True
    except OSError:
        return False


def set_autostart(on: bool) -> None:
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, RUN_KEY, 0, winreg.KEY_SET_VALUE) as k:
        if on:
            winreg.SetValueEx(k, config.APP_NAME, 0, winreg.REG_SZ, autostart_command())
        else:
            try:
                winreg.DeleteValue(k, config.APP_NAME)
            except FileNotFoundError:
                pass


class MainWindow(QMainWindow):
    statusSig = Signal(str, str)
    hotkeySig = Signal()
    clipSaved = Signal(str, str)        # (path, error)

    def __init__(self, start_hidden: bool = False):
        super().__init__()
        self.cfg = config.load()
        self.recorder = Recorder(self.cfg, lambda s, m: self.statusSig.emit(s, m))
        self.hotkey: hotkey.HotkeyListener | None = None
        self.state = "stopped"
        self.saving = 0
        self.last_clip: str | None = None
        self._tray_hint_shown = False

        self.setWindowTitle("ClipTool")
        self.setWindowIcon(QIcon(str(resource_path("assets/icon.ico"))))
        self.resize(1280, 800)
        self.setMinimumSize(980, 640)

        self.statusSig.connect(self._on_status)
        self.hotkeySig.connect(self.save_clip)
        self.clipSaved.connect(self._on_clip_saved)

        self._build()
        self._build_tray()
        self._register_hotkey()
        self.clips.refresh()

        self._timer = QTimer(self, interval=1000, timeout=self._tick)
        self._timer.start()
        if self.cfg["start_buffer_on_launch"]:
            self.start_buffer()
        else:
            self._on_status("stopped", "Aufnahme ist aus")
        if not start_hidden:
            self.show_window()

    # =================================================================== UI
    def _build(self) -> None:
        root = QWidget()
        root.setObjectName("Root")
        h = QHBoxLayout(root)
        h.setContentsMargins(0, 0, 0, 0)
        h.setSpacing(0)
        h.addWidget(self._sidebar())

        self.pages = QStackedWidget()
        self.clips = ClipsPage(self.recorder.ensure_ffmpeg, lambda: Path(self.cfg["output_dir"]))
        self.clips.openClip.connect(self.open_clip)
        self.clips.action.connect(self.clip_action)
        self.clips.set_hotkey_hint(self.cfg["hotkey"], self.cfg["clip_seconds"])
        self.player = PlayerPage(self.recorder.ensure_ffmpeg, self._trim_video_args)
        self.player.back.connect(lambda: self.go("clips"))
        self.player.action.connect(self.clip_action)
        self.player.exported.connect(self._on_exported)
        try:
            devices = audio.list_devices()
        except Exception:  # noqa: BLE001
            log.exception("listing audio devices failed")
            devices = ([], [])
        self.settings = SettingsPage(self.cfg, autostart_enabled(), devices)
        self.settings.applied.connect(self.apply_settings)
        self.settings.previewMonitor.connect(self.preview_monitor)
        self.settings.openLogs.connect(lambda: QDesktopServices.openUrl(QUrl.fromLocalFile(str(config.APP_DIR))))
        self.settings.hotkeyCaptureStarted.connect(lambda: self.hotkey and self.hotkey.stop())
        self.settings.hotkeyCaptureEnded.connect(self._register_hotkey)
        for p in (self.clips, self.player, self.settings):
            self.pages.addWidget(p)
        h.addWidget(self.pages, 1)
        self.setCentralWidget(root)

        self.toast = QLabel(root)
        self.toast.setObjectName("Toast")
        self.toast.hide()
        self._toast_timer = QTimer(self, singleShot=True, interval=3000, timeout=self.toast.hide)

    def _sidebar(self) -> QWidget:
        side = QFrame()
        side.setObjectName("Sidebar")
        side.setFixedWidth(248)
        v = QVBoxLayout(side)
        v.setContentsMargins(16, 20, 16, 16)
        v.setSpacing(4)

        brand = QHBoxLayout()
        logo = QLabel()
        logo.setPixmap(QPixmap(str(resource_path("assets/icon.png"))).scaled(
            30, 30, Qt.KeepAspectRatio, Qt.SmoothTransformation))
        name = QLabel("ClipTool")
        name.setObjectName("Brand")
        brand.addWidget(logo)
        brand.addSpacing(6)
        brand.addWidget(name)
        brand.addStretch(1)
        v.addLayout(brand)
        v.addSpacing(22)

        self.nav = QButtonGroup(self)
        self.nav_buttons: dict[str, QPushButton] = {}
        for key, label, icon in (("clips", "Clips", T.I_VIDEO), ("settings", "Einstellungen", T.I_SETTINGS)):
            b = QPushButton(f"  {label}")
            b.setIcon(T.glyph(icon, T.TEXT, 18))
            b.setObjectName("NavButton")
            b.setCheckable(True)
            b.setCursor(Qt.PointingHandCursor)
            b.clicked.connect(lambda _=False, k=key: self.go(k))
            self.nav.addButton(b)
            self.nav_buttons[key] = b
            v.addWidget(b)
        self.nav_buttons["clips"].setChecked(True)
        v.addStretch(1)

        card = QFrame()
        card.setObjectName("Card")
        cv = QVBoxLayout(card)
        cv.setContentsMargins(16, 14, 16, 16)
        cv.setSpacing(8)
        row = QHBoxLayout()
        self.dot = QLabel()
        self.dot.setFixedSize(10, 10)
        self.status_title = QLabel("Aufnahme")
        self.status_title.setStyleSheet("font-weight: 600;")
        row.addWidget(self.dot)
        row.addSpacing(4)
        row.addWidget(self.status_title, 1)
        cv.addLayout(row)
        self.status_detail = QLabel("")
        self.status_detail.setObjectName("Small")
        self.status_detail.setWordWrap(True)
        cv.addWidget(self.status_detail)
        self.buffer_bar = QProgressBar()
        self.buffer_bar.setTextVisible(False)
        self.buffer_bar.setFixedHeight(6)
        cv.addWidget(self.buffer_bar)
        self.buffer_lbl = QLabel("")
        self.buffer_lbl.setObjectName("Small")
        cv.addWidget(self.buffer_lbl)
        cv.addSpacing(4)
        self.save_btn = QPushButton(T.glyph(T.I_SAVE, "white", 16), "  Clip speichern")
        self.save_btn.setObjectName("Accent")
        self.save_btn.setMinimumHeight(40)
        self.save_btn.setCursor(Qt.PointingHandCursor)
        self.save_btn.clicked.connect(self.save_clip)
        cv.addWidget(self.save_btn)
        self.hotkey_chip = QLabel("")
        self.hotkey_chip.setObjectName("Hotkey")
        self.hotkey_chip.setAlignment(Qt.AlignCenter)
        cv.addWidget(self.hotkey_chip)
        self.toggle_btn = QPushButton("Aufnahme stoppen")
        self.toggle_btn.setObjectName("Ghost")
        self.toggle_btn.setCursor(Qt.PointingHandCursor)
        self.toggle_btn.clicked.connect(self.toggle_buffer)
        cv.addWidget(self.toggle_btn)
        v.addWidget(card)
        self._update_hotkey_chip()
        return side

    def go(self, page: str) -> None:
        if page != "player":
            self.player.release()
        target = {"clips": self.clips, "player": self.player, "settings": self.settings}[page]
        self.pages.setCurrentWidget(target)
        if page in self.nav_buttons:
            self.nav_buttons[page].setChecked(True)
        if page == "clips":
            self.clips.refresh()
            self.clips.list.setFocus()
        if page == "player":
            self.nav_buttons["clips"].setChecked(True)

    def notify(self, text: str, title: str = "ClipTool") -> None:
        """In-app toast when the window is in front, Windows notification otherwise."""
        if self.isVisible() and self.isActiveWindow():
            self.toast.setText(text)
            self.toast.adjustSize()
            c = self.centralWidget()
            self.toast.move((c.width() + 248 - self.toast.width()) // 2, c.height() - self.toast.height() - 28)
            self.toast.raise_()
            self.toast.show()
            self._toast_timer.start()
        else:
            self.tray.showMessage(title, text, QIcon(str(resource_path("assets/icon.ico"))), 3500)

    # ================================================================= tray
    def _build_tray(self) -> None:
        self.tray = QSystemTrayIcon(QIcon(str(resource_path("assets/icon.ico"))), self)
        self.tray.setToolTip("ClipTool")
        m = QMenu()
        m.addAction("Öffnen", self.show_window)
        m.addAction("Clip speichern", self.save_clip)
        self.tray_toggle = QAction("Aufnahme stoppen", m, triggered=self.toggle_buffer)
        m.addAction(self.tray_toggle)
        m.addAction("Clip-Ordner öffnen", self.open_folder)
        m.addSeparator()
        m.addAction("Beenden", self.quit)
        self.tray.setContextMenu(m)
        self._tray_menu = m
        self.tray.activated.connect(
            lambda r: self.show_window() if r in (QSystemTrayIcon.Trigger, QSystemTrayIcon.DoubleClick) else None)
        self.tray.messageClicked.connect(self._open_last_clip)
        self.tray.show()

    def _open_last_clip(self) -> None:
        self.show_window()
        if self.last_clip and Path(self.last_clip).exists():
            self.open_clip(self.last_clip)

    # ============================================================ recording
    def _on_status(self, state: str, msg: str) -> None:
        self.state = state
        color = {"running": T.GREEN, "error": T.RED, "starting": T.YELLOW}.get(state, "#5a6170")
        self.dot.setStyleSheet(f"background: {color}; border-radius: 5px;")
        title = {"running": "Aufnahme läuft", "error": "Fehler", "starting": "Startet …"}.get(state, "Aufnahme aus")
        self.status_title.setText(title)
        if state == "running":
            detail = f"{self.cfg['fps']} FPS · {self.recorder.encoder_name}"
        elif state == "stopped":
            detail = f"Starte die Aufnahme, damit {T.fmt_hotkey(self.cfg['hotkey'])} Clips speichern kann."
        else:
            detail = msg
        self.status_detail.setText(detail)
        self.status_detail.setStyleSheet(f"color: {T.RED};" if state == "error" else "")
        active = state in ("running", "starting")
        self.toggle_btn.setText("Aufnahme stoppen" if active else "Aufnahme starten")
        self.tray_toggle.setText("Aufnahme stoppen" if active else "Aufnahme starten")
        self.save_btn.setEnabled(state == "running")
        self.buffer_bar.setVisible(state == "running")
        self.buffer_lbl.setVisible(state == "running")
        self.tray.setToolTip(f"ClipTool – {title}")
        if state == "error":
            self.notify(msg, "ClipTool – Fehler")
        self._tick()

    def _tick(self) -> None:
        if self.state != "running":
            return
        total = int(self.cfg["buffer_seconds"])
        secs = min(int(self.recorder.buffered_seconds()), total)
        self.buffer_bar.setRange(0, total)
        self.buffer_bar.setValue(secs)
        self.buffer_lbl.setText(f"Buffer {T.fmt_time(secs)} / {T.fmt_time(total)}")

    def start_buffer(self) -> None:
        self._on_status("starting", "Starte Aufnahme …")
        threading.Thread(target=self.recorder.start, daemon=True).start()

    def toggle_buffer(self) -> None:
        if self.recorder.running or self.state == "starting":
            threading.Thread(target=self.recorder.stop, daemon=True).start()
        else:
            self.start_buffer()

    def save_clip(self) -> None:
        if not self.recorder.running:
            self._sound(False)
            self.notify("Aufnahme ist aus – erst „Aufnahme starten“ klicken, dann speichert der Hotkey Clips.",
                        "Kein Clip gespeichert")
            return
        self.saving += 1
        self.save_btn.setText("  Speichere …")

        def work():
            try:
                self.clipSaved.emit(str(self.recorder.save_clip()), "")
            except Exception as e:  # noqa: BLE001
                log.exception("save clip")
                self.clipSaved.emit("", str(e))
        threading.Thread(target=work, daemon=True).start()

    def _on_clip_saved(self, path: str, err: str) -> None:
        self.saving -= 1
        if self.saving == 0:
            self.save_btn.setText("  Clip speichern")
        self._sound(bool(path))
        if path:
            self.last_clip = path
            self.notify(f"Clip gespeichert: {Path(path).name}", "Clip gespeichert")
            if self.pages.currentWidget() is self.clips:
                self.clips.refresh(select=path)
        else:
            self.notify(err, "Clip fehlgeschlagen")

    def _sound(self, ok: bool) -> None:
        if self.cfg["sound_feedback"]:
            winsound.MessageBeep(winsound.MB_OK if ok else winsound.MB_ICONHAND)

    # =============================================================== hotkey
    def _register_hotkey(self) -> None:
        if self.hotkey:
            self.hotkey.stop()
        self.hotkey = hotkey.HotkeyListener(self.cfg["hotkey"], self.hotkeySig.emit)
        try:
            ok = self.hotkey.start()
        except ValueError as e:
            ok, self.hotkey.error = False, str(e)
        if not ok:
            QTimer.singleShot(500, lambda: self.notify(
                f"{self.hotkey.error} Bitte in den Einstellungen einen anderen wählen.", "Hotkey belegt"))
        self._update_hotkey_chip()

    def _update_hotkey_chip(self) -> None:
        self.hotkey_chip.setText(f"Hotkey  {T.fmt_hotkey(self.cfg['hotkey'])}  ·  letzte {self.cfg['clip_seconds']} s")

    # ============================================================== settings
    def apply_settings(self, new: dict, autostart: bool) -> None:
        need_restart = any(new.get(k) != self.cfg.get(k) for k in RESTART_KEYS)
        hotkey_changed = new["hotkey"] != self.cfg["hotkey"]
        self.cfg.clear()
        self.cfg.update(new)                 # Recorder and pages share this dict
        config.save(self.cfg)
        try:
            set_autostart(autostart)
        except OSError:
            log.exception("autostart")
        if hotkey_changed or (self.hotkey and self.hotkey.error):
            self._register_hotkey()
        self._update_hotkey_chip()
        self.clips.set_hotkey_hint(self.cfg["hotkey"], self.cfg["clip_seconds"])
        if need_restart and (self.recorder.running or self.state == "starting"):
            self._on_status("starting", "Starte Aufnahme neu …")
            threading.Thread(target=lambda: (self.recorder.stop(), self.recorder.start()), daemon=True).start()
        self.notify("Einstellungen gespeichert")

    def preview_monitor(self, monitor: int) -> None:
        png = config.LOCAL_DIR / "monitor_preview.png"

        def work():
            try:
                self.recorder.grab_preview(monitor, png)
                QTimer.singleShot(0, self, lambda: self._show_preview(monitor, png))
            except Exception as e:  # noqa: BLE001
                msg = str(e)
                QTimer.singleShot(0, self, lambda: QMessageBox.warning(self, "Vorschau", msg))
        threading.Thread(target=work, daemon=True).start()

    def _show_preview(self, monitor: int, png: Path) -> None:
        d = QDialog(self)
        d.setWindowTitle(f"Monitor {monitor}")
        lay = QVBoxLayout(d)
        lbl = QLabel()
        lbl.setPixmap(QPixmap(str(png)))
        lay.addWidget(lbl)
        T.dark_title_bar(d)
        d.exec()

    def _trim_video_args(self) -> list[str]:
        fam, enc = self.recorder.pick_encoder()
        return media.encode_args(fam, enc, max(14, int(self.cfg["quality"]) - 2))

    # ================================================================ clips
    def open_clip(self, path: str) -> None:
        self.go("player")
        self.player.open(path)

    def open_folder(self) -> None:
        d = Path(self.cfg["output_dir"])
        d.mkdir(parents=True, exist_ok=True)
        QDesktopServices.openUrl(QUrl.fromLocalFile(str(d)))

    def clip_action(self, act: str, path: str) -> None:
        p = Path(path) if path else None
        in_player = self.pages.currentWidget() is self.player
        if act == "folder":
            self.open_folder()
        elif act == "reveal" and p:
            show_in_explorer(p)
        elif act == "copy" and p:
            md = QMimeData()
            md.setUrls([QUrl.fromLocalFile(str(p))])
            QApplication.clipboard().setMimeData(md)
            self.notify("Clip kopiert – in Discord oder im Explorer mit Strg+V einfügen")
        elif act == "rename" and p:
            name, ok = QInputDialog.getText(self, "Umbenennen", "Neuer Name:", text=p.stem)
            name = safe_filename(name or "")
            if not ok or not name or name == p.stem:
                return
            target = p.with_name(name + p.suffix)
            if target.exists():
                QMessageBox.warning(self, "Umbenennen", "Es gibt schon eine Datei mit diesem Namen.")
                return
            if in_player:
                self.player.release()
            try:
                p.rename(target)
            except OSError as e:
                QMessageBox.warning(self, "Umbenennen", str(e))
                target = p
            if in_player:
                self.player.open(str(target))
            else:
                self.clips.refresh(select=str(target))
        elif act == "delete" and p:
            box = QMessageBox(QMessageBox.Question, "Löschen", f"„{p.name}“ in den Papierkorb verschieben?",
                              QMessageBox.Yes | QMessageBox.Cancel, self)
            box.button(QMessageBox.Yes).setText("In den Papierkorb")
            box.button(QMessageBox.Cancel).setText("Abbrechen")
            if box.exec() != QMessageBox.Yes:
                return
            if in_player:
                self.player.release()
            if not move_to_recycle_bin(p):
                QMessageBox.warning(self, "Löschen", "Datei konnte nicht gelöscht werden (noch geöffnet?).")
                return
            if in_player:
                self.go("clips")
            else:
                self.clips.refresh()

    def _on_exported(self, path: str, err: str) -> None:
        if err:
            QMessageBox.warning(self, "Zuschnitt", f"Speichern fehlgeschlagen:\n{err}")
            return
        self.notify(f"Zuschnitt gespeichert: {Path(path).name}")
        self.open_clip(path)

    # ============================================================ lifecycle
    def show_window(self) -> None:
        self.showNormal()
        self.raise_()
        self.activateWindow()

    def showEvent(self, e) -> None:
        super().showEvent(e)
        T.dark_title_bar(self)

    def closeEvent(self, e) -> None:
        e.ignore()
        self.player.release()
        self.hide()
        if not self._tray_hint_shown:
            self._tray_hint_shown = True
            self.tray.showMessage("ClipTool läuft weiter",
                                  f"Clips weiter mit {T.fmt_hotkey(self.cfg['hotkey'])}. Beenden über das Tray-Icon.",
                                  QIcon(str(resource_path("assets/icon.ico"))), 3500)

    def quit(self) -> None:
        if self.hotkey:
            self.hotkey.stop()
        self.player.release()
        self.recorder.stop()
        self.tray.hide()
        QApplication.quit()

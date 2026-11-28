"""Settings page."""
from __future__ import annotations

from pathlib import Path

from PySide6.QtCore import QRectF, Qt, Signal
from PySide6.QtGui import QColor, QPainter
from PySide6.QtWidgets import (QCheckBox, QComboBox, QFileDialog, QFrame, QGridLayout, QHBoxLayout, QLabel,
                               QLineEdit, QPushButton, QScrollArea, QSlider, QSpinBox, QVBoxLayout, QWidget)

from .. import __version__, hotkey
from . import theme as T


class Toggle(QCheckBox):
    """iOS-style switch."""

    def __init__(self, checked: bool = False):
        super().__init__()
        self.setChecked(checked)
        self.setFixedSize(44, 24)
        self.setCursor(Qt.PointingHandCursor)

    def hitButton(self, pos) -> bool:
        return self.rect().contains(pos)

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        p.setRenderHint(QPainter.Antialiasing)
        p.setPen(Qt.NoPen)
        on = self.isChecked()
        p.setBrush(QColor(T.ACCENT if on else "#3a4050"))
        p.drawRoundedRect(QRectF(0, 0, 44, 24), 12, 12)
        p.setBrush(QColor("white"))
        p.drawEllipse(QRectF(22 if on else 2, 2, 20, 20))


_NAMED = {"Key_Space": "space", "Key_PageUp": "pageup", "Key_PageDown": "pagedown", "Key_Home": "home",
          "Key_End": "end", "Key_Insert": "insert", "Key_Delete": "delete", "Key_Print": "print",
          "Key_Pause": "pause", "Key_ScrollLock": "scrolllock", "Key_Left": "left", "Key_Right": "right",
          "Key_Up": "up", "Key_Down": "down"}
_NAMED_CODES = {Qt.Key[k].value: v for k, v in _NAMED.items()}


def key_name(key: int, mods) -> str | None:
    f1, f24 = Qt.Key.Key_F1.value, Qt.Key.Key_F24.value
    if f1 <= key <= f24:
        return f"f{key - f1 + 1}"
    if Qt.Key.Key_A.value <= key <= Qt.Key.Key_Z.value:
        return chr(key).lower()
    if Qt.Key.Key_0.value <= key <= Qt.Key.Key_9.value:
        return ("num" if mods & Qt.KeypadModifier else "") + chr(key)
    return _NAMED_CODES.get(key)


class HotkeyEdit(QPushButton):
    """Click, then press the new key combination."""
    changed = Signal(str)
    captureStarted = Signal()
    captureEnded = Signal()

    def __init__(self, value: str):
        super().__init__(T.fmt_hotkey(value))
        self.value = value
        self._capturing = False
        self.setMinimumWidth(220)
        self.setCursor(Qt.PointingHandCursor)
        self.clicked.connect(self.start)

    def start(self) -> None:
        if self._capturing:
            return
        self._capturing = True
        self.setText("Taste drücken …  (Esc = Abbruch)")
        self.captureStarted.emit()
        self.grabKeyboard()

    def keyPressEvent(self, e) -> None:
        if not self._capturing:
            return super().keyPressEvent(e)
        k = e.key()
        if k in (Qt.Key.Key_Shift.value, Qt.Key.Key_Control.value, Qt.Key.Key_Alt.value, Qt.Key.Key_Meta.value,
                 Qt.Key.Key_AltGr.value):
            return
        if k == Qt.Key.Key_Escape.value:
            self._finish(None)
            return
        m = e.modifiers()
        name = key_name(k, m)
        if not name:
            return
        mods = [n for flag, n in ((Qt.ControlModifier, "ctrl"), (Qt.AltModifier, "alt"),
                                  (Qt.ShiftModifier, "shift"), (Qt.MetaModifier, "win")) if m & flag]
        self._finish("+".join([*mods, name]))

    def focusOutEvent(self, e) -> None:
        if self._capturing:
            self._finish(None)
        super().focusOutEvent(e)

    def _finish(self, combo: str | None) -> None:
        self.releaseKeyboard()
        self._capturing = False
        if combo:
            try:
                hotkey.parse(combo)
                if combo != self.value:
                    self.value = combo
                    self.changed.emit(combo)
            except ValueError:
                pass
        self.setText(T.fmt_hotkey(self.value))
        self.captureEnded.emit()


class SettingsPage(QWidget):
    applied = Signal(dict, bool)        # (new config, autostart)
    previewMonitor = Signal(int)
    openLogs = Signal()
    hotkeyCaptureStarted = Signal()
    hotkeyCaptureEnded = Signal()

    def __init__(self, cfg: dict, autostart: bool, devices: tuple[list[str], list[str]]):
        super().__init__()
        self.setObjectName("Page")
        self.cfg = cfg
        outs, ins = devices

        outer = QVBoxLayout(self)
        outer.setContentsMargins(0, 0, 0, 0)
        outer.setSpacing(0)
        scroll = QScrollArea()
        scroll.setWidgetResizable(True)
        scroll.setFrameShape(QFrame.NoFrame)
        body = QWidget()
        col = QVBoxLayout(body)
        col.setContentsMargins(32, 28, 32, 24)
        col.setSpacing(18)
        h1 = QLabel("Einstellungen")
        h1.setObjectName("H1")
        col.addWidget(h1)

        c = cfg
        # ---- widgets
        self.hotkey = HotkeyEdit(c["hotkey"])
        self.hotkey.captureStarted.connect(self.hotkeyCaptureStarted)
        self.hotkey.captureEnded.connect(self.hotkeyCaptureEnded)
        self.clip_seconds = self._combo([str(x) for x in (15, 20, 30, 45, 60, 90, 120, 180, 300)], c["clip_seconds"],
                                        suffix=" s")
        self.buffer_seconds = self._spin(30, 1800, c["buffer_seconds"], 30, " s")
        self.output_dir = QLineEdit(c["output_dir"])
        self.output_dir.setMinimumWidth(320)
        browse = QPushButton("Ändern …")
        browse.clicked.connect(self._pick_dir)
        out_row = self._row(self.output_dir, browse)

        self.monitor = self._spin(0, 7, c["monitor"])
        prev = QPushButton(T.glyph(T.I_EYE), " Vorschau")
        prev.clicked.connect(lambda: self.previewMonitor.emit(self.monitor.value()))
        mon_row = self._row(self.monitor, prev)
        self.fps = self._combo(["30", "60", "120", "144", "165", "240"], c["fps"], suffix=" FPS")
        self.codec = self._combo_data([("H.264 – läuft überall (Discord, Handy)", "h264"),
                                       ("HEVC / H.265 – kleiner", "hevc"), ("AV1 – am kleinsten", "av1")], c["codec"])
        self.encoder = self._combo_data([("Automatisch", "auto"), ("NVIDIA NVENC", "nvenc"), ("AMD AMF", "amf"),
                                         ("Intel Quick Sync", "qsv"), ("CPU (langsam)", "cpu")], c["encoder"])
        self.quality = QSlider(Qt.Horizontal)
        self.quality.setRange(14, 34)
        self.quality.setInvertedAppearance(True)
        self.quality.setValue(int(c["quality"]))
        self.quality.setFixedWidth(220)
        self.quality_lbl = QLabel()
        self.quality_lbl.setObjectName("Muted")
        self.quality.valueChanged.connect(self._quality_text)
        self._quality_text(self.quality.value())
        self.bitrate = self._spin(5, 200, c["max_bitrate_mbps"], 5, " Mbit/s")
        self.draw_mouse = Toggle(c["draw_mouse"])

        self.game_audio = Toggle(c["game_audio"])
        self.game_dev = self._combo_data([("Windows-Standard", ""), *[(d, d) for d in outs]], c["game_audio_device"])
        self.game_vol, game_vol_row = self._volume(c["game_volume"])
        self.mic = Toggle(c["mic"])
        self.mic_dev = self._combo_data([("Windows-Standard", ""), *[(d, d) for d in ins]], c["mic_device"])
        self.mic_vol, mic_vol_row = self._volume(c["mic_volume"])

        self.start_buffer = Toggle(c["start_buffer_on_launch"])
        self.sound = Toggle(c["sound_feedback"])
        self.autostart = Toggle(autostart)
        logs = QPushButton("Logs öffnen")
        logs.clicked.connect(self.openLogs)

        # ---- cards
        col.addWidget(self._card("Clips", T.I_SAVE, [
            ("Hotkey", "Speichert die letzten Sekunden als Clip", self.hotkey),
            ("Clip-Länge", "So viel wird beim Hotkey gespeichert", self.clip_seconds),
            ("Buffer-Länge", "Wie weit zurück aufgenommen wird", self.buffer_seconds),
            ("Speicherort", "", out_row),
        ]))
        col.addWidget(self._card("Video", T.I_VIDEO, [
            ("Monitor", "0 = erster Monitor. Vorschau zeigt ein Standbild", mon_row),
            ("Bildrate", "", self.fps),
            ("Format", "", self.codec),
            ("Encoder", "Automatisch nimmt die Grafikkarte", self.encoder),
            ("Qualität", "", self._row(self.quality, self.quality_lbl)),
            ("Max. Bitrate", "Obergrenze bei viel Bewegung", self.bitrate),
            ("Mauszeiger aufnehmen", "", self.draw_mouse),
        ]))
        col.addWidget(self._card("Audio", T.I_VOLUME, [
            ("Spiel-Sound", "Alles, was du hörst", self.game_audio),
            ("Ausgabegerät", "", self.game_dev),
            ("Lautstärke", "", game_vol_row),
            ("Mikrofon", "Deine Stimme", self.mic),
            ("Mikrofon-Gerät", "", self.mic_dev),
            ("Lautstärke", "", mic_vol_row),
        ]))
        ver = QLabel(f"ClipTool {__version__}")
        ver.setObjectName("Muted")
        col.addWidget(self._card("Allgemein", T.I_SETTINGS, [
            ("Aufnahme beim Start aktivieren", "", self.start_buffer),
            ("Sound beim Speichern", "Kurzer Ton als Bestätigung im Spiel", self.sound),
            ("Mit Windows starten", "Startet unsichtbar im Tray", self.autostart),
            ("Fehlersuche", "", self._row(logs, ver)),
        ]))
        col.addStretch(1)
        scroll.setWidget(body)
        outer.addWidget(scroll, 1)

        # ---- sticky apply bar
        bar = QFrame()
        bar.setStyleSheet(f"QFrame {{ background: {T.SIDEBAR}; border-top: 1px solid {T.BORDER}; }}")
        bl = QHBoxLayout(bar)
        bl.setContentsMargins(32, 12, 32, 12)
        self.dirty_lbl = QLabel("")
        self.dirty_lbl.setObjectName("Muted")
        self.dirty_lbl.setStyleSheet("border: none;")
        self.revert_btn = QPushButton("Verwerfen")
        self.revert_btn.clicked.connect(self.revert)
        self.apply_btn = QPushButton("Übernehmen")
        self.apply_btn.setObjectName("Accent")
        self.apply_btn.clicked.connect(self.apply)
        bl.addWidget(self.dirty_lbl, 1)
        bl.addWidget(self.revert_btn)
        bl.addWidget(self.apply_btn)
        outer.addWidget(bar)

        self._watch_changes()
        self._set_dirty(False)

    # ------------------------------------------------------------- builders
    @staticmethod
    def _row(*widgets) -> QWidget:
        w = QWidget()
        lay = QHBoxLayout(w)
        lay.setContentsMargins(0, 0, 0, 0)
        lay.setSpacing(8)
        for x in widgets:
            lay.addWidget(x)
        lay.addStretch(1)
        return w

    @staticmethod
    def _spin(lo: int, hi: int, val, step: int = 1, suffix: str = "") -> QSpinBox:
        s = QSpinBox()
        s.setRange(lo, hi)
        s.setSingleStep(step)
        s.setValue(int(val))
        s.setSuffix(suffix)
        s.setFixedWidth(130)
        s.lineEdit().setTextMargins(6, 0, 0, 0)
        return s

    @staticmethod
    def _combo(values: list[str], current, suffix: str = "") -> QComboBox:
        cb = QComboBox()
        for v in values:
            cb.addItem(v + suffix, v)
        i = cb.findData(str(current))
        if i < 0:
            cb.addItem(f"{current}{suffix}", str(current))
            i = cb.count() - 1
        cb.setCurrentIndex(i)
        cb.setFixedWidth(160)
        return cb

    @staticmethod
    def _combo_data(items: list[tuple[str, str]], current: str) -> QComboBox:
        cb = QComboBox()
        for label, data in items:
            cb.addItem(label, data)
        i = cb.findData(current)
        if i < 0 and current:
            cb.addItem(f"{current} (nicht gefunden)", current)
            i = cb.count() - 1
        cb.setCurrentIndex(max(0, i))
        cb.setMinimumWidth(320)
        return cb

    def _volume(self, value: float) -> tuple[QSlider, QWidget]:
        s = QSlider(Qt.Horizontal)
        s.setRange(0, 200)
        s.setValue(int(round(value * 100)))
        s.setFixedWidth(220)
        lbl = QLabel(f"{s.value()} %")
        lbl.setObjectName("Muted")
        lbl.setMinimumWidth(48)
        s.valueChanged.connect(lambda v: lbl.setText(f"{v} %"))
        return s, self._row(s, lbl)

    def _card(self, title: str, icon: str, rows: list[tuple[str, str, QWidget]]) -> QFrame:
        card = QFrame()
        card.setObjectName("Card")
        lay = QVBoxLayout(card)
        lay.setContentsMargins(22, 18, 22, 14)
        lay.setSpacing(4)
        head = QHBoxLayout()
        ic = QLabel()
        ic.setPixmap(T.glyph(icon, T.ACCENT, 18).pixmap(18, 18))
        t = QLabel(title)
        t.setObjectName("H2")
        head.addWidget(ic)
        head.addWidget(t)
        head.addStretch(1)
        lay.addLayout(head)
        lay.addSpacing(6)
        grid = QGridLayout()
        grid.setHorizontalSpacing(24)
        grid.setVerticalSpacing(0)
        grid.setColumnStretch(0, 1)
        for i, (label, hint, widget) in enumerate(rows):
            box = QVBoxLayout()
            box.setSpacing(0)
            box.setContentsMargins(0, 9, 0, 9)
            lb = QLabel(label)
            box.addWidget(lb)
            if hint:
                h = QLabel(hint)
                h.setObjectName("Small")
                box.addWidget(h)
            grid.addLayout(box, i * 2, 0)
            grid.addWidget(widget, i * 2, 1, Qt.AlignRight | Qt.AlignVCenter)
            if i < len(rows) - 1:
                line = QFrame()
                line.setFixedHeight(1)
                line.setStyleSheet(f"background: {T.BORDER};")
                grid.addWidget(line, i * 2 + 1, 0, 1, 2)
        lay.addLayout(grid)
        return card

    def _quality_text(self, v: int) -> None:
        name = "sehr hoch" if v <= 18 else "hoch" if v <= 22 else "mittel" if v <= 26 else "niedrig"
        self.quality_lbl.setText(f"{name} ({v})")

    def _pick_dir(self) -> None:
        d = QFileDialog.getExistingDirectory(self, "Speicherort für Clips", self.output_dir.text())
        if d:
            self.output_dir.setText(str(Path(d)))

    # ----------------------------------------------------------------- state
    def _watch_changes(self) -> None:
        mark = lambda *_: self._set_dirty(True)  # noqa: E731
        self.hotkey.changed.connect(mark)
        self.output_dir.textChanged.connect(mark)
        for w in (self.clip_seconds, self.fps, self.codec, self.encoder, self.game_dev, self.mic_dev):
            w.currentIndexChanged.connect(mark)
        for w in (self.buffer_seconds, self.monitor, self.bitrate):
            w.valueChanged.connect(mark)
        for w in (self.quality, self.game_vol, self.mic_vol):
            w.valueChanged.connect(mark)
        for w in (self.draw_mouse, self.game_audio, self.mic, self.start_buffer, self.sound, self.autostart):
            w.toggled.connect(mark)
        self.game_audio.toggled.connect(self._audio_enabled)
        self.mic.toggled.connect(self._audio_enabled)
        self._audio_enabled()

    def _audio_enabled(self) -> None:
        for w in (self.game_dev, self.game_vol):
            w.setEnabled(self.game_audio.isChecked())
        for w in (self.mic_dev, self.mic_vol):
            w.setEnabled(self.mic.isChecked())

    def _set_dirty(self, dirty: bool) -> None:
        self.apply_btn.setEnabled(dirty)
        self.revert_btn.setVisible(dirty)
        self.dirty_lbl.setText("Ungespeicherte Änderungen" if dirty else "Alle Änderungen gespeichert")

    def values(self) -> dict:
        new = dict(self.cfg)
        new.update(
            hotkey=self.hotkey.value,
            clip_seconds=int(self.clip_seconds.currentData()),
            buffer_seconds=int(self.buffer_seconds.value()),
            output_dir=self.output_dir.text().strip() or self.cfg["output_dir"],
            monitor=self.monitor.value(),
            fps=int(self.fps.currentData()),
            codec=self.codec.currentData(),
            encoder=self.encoder.currentData(),
            quality=self.quality.value(),
            max_bitrate_mbps=self.bitrate.value(),
            draw_mouse=self.draw_mouse.isChecked(),
            game_audio=self.game_audio.isChecked(),
            game_audio_device=self.game_dev.currentData(),
            game_volume=round(self.game_vol.value() / 100, 2),
            mic=self.mic.isChecked(),
            mic_device=self.mic_dev.currentData(),
            mic_volume=round(self.mic_vol.value() / 100, 2),
            start_buffer_on_launch=self.start_buffer.isChecked(),
            sound_feedback=self.sound.isChecked(),
        )
        if new["clip_seconds"] > new["buffer_seconds"]:
            new["buffer_seconds"] = new["clip_seconds"]
        return new

    def apply(self) -> None:
        new = self.values()
        self.buffer_seconds.setValue(new["buffer_seconds"])
        self.applied.emit(new, self.autostart.isChecked())
        self._set_dirty(False)

    def revert(self) -> None:
        """Reset all widgets to the saved config."""
        c = self.cfg
        self.hotkey.value = c["hotkey"]
        self.hotkey.setText(T.fmt_hotkey(c["hotkey"]))
        for cb, val in ((self.clip_seconds, str(c["clip_seconds"])), (self.fps, str(c["fps"])),
                        (self.codec, c["codec"]), (self.encoder, c["encoder"]),
                        (self.game_dev, c["game_audio_device"]), (self.mic_dev, c["mic_device"])):
            cb.setCurrentIndex(max(0, cb.findData(val)))
        self.buffer_seconds.setValue(int(c["buffer_seconds"]))
        self.output_dir.setText(c["output_dir"])
        self.monitor.setValue(int(c["monitor"]))
        self.quality.setValue(int(c["quality"]))
        self.bitrate.setValue(int(c["max_bitrate_mbps"]))
        self.draw_mouse.setChecked(c["draw_mouse"])
        self.game_audio.setChecked(c["game_audio"])
        self.game_vol.setValue(int(round(c["game_volume"] * 100)))
        self.mic.setChecked(c["mic"])
        self.mic_vol.setValue(int(round(c["mic_volume"] * 100)))
        self.start_buffer.setChecked(c["start_buffer_on_launch"])
        self.sound.setChecked(c["sound_feedback"])
        self._set_dirty(False)

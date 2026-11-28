"""Clip player with a trim timeline."""
from __future__ import annotations

import threading
from pathlib import Path
from typing import Callable

from PySide6.QtCore import QPointF, QRectF, Qt, QUrl, Signal
from PySide6.QtGui import QColor, QKeySequence, QPainter, QShortcut
from PySide6.QtMultimedia import QAudioOutput, QMediaPlayer
from PySide6.QtMultimediaWidgets import QVideoWidget
from PySide6.QtWidgets import QHBoxLayout, QLabel, QPushButton, QSlider, QVBoxLayout, QWidget

from .. import media
from . import theme as T

MIN_RANGE_MS = 500


class Timeline(QWidget):
    """Seek bar with two trim handles (start/end)."""
    seek = Signal(int)
    rangeChanged = Signal(int, int)
    PAD = 12

    def __init__(self):
        super().__init__()
        self.setMinimumHeight(48)
        self.setMouseTracking(True)
        self.setCursor(Qt.PointingHandCursor)
        self.duration = 0
        self.pos_ms = 0
        self.a = 0
        self.b = 0
        self._drag: str | None = None

    @property
    def trimmed(self) -> bool:
        return self.duration > 0 and (self.a > 0 or self.b < self.duration)

    def set_duration(self, ms: int) -> None:
        self.duration = max(0, ms)
        self.a, self.b = 0, self.duration
        self.update()
        self.rangeChanged.emit(self.a, self.b)

    def set_position(self, ms: int) -> None:
        self.pos_ms = ms
        self.update()

    def set_range(self, a: int, b: int) -> None:
        a = max(0, min(a, self.duration))
        b = max(0, min(b, self.duration))
        if b - a < MIN_RANGE_MS:
            return
        self.a, self.b = a, b
        self.update()
        self.rangeChanged.emit(a, b)

    def _x(self, ms: int) -> float:
        w = self.width() - 2 * self.PAD
        return self.PAD + (w * ms / self.duration if self.duration else 0)

    def _ms(self, x: float) -> int:
        w = self.width() - 2 * self.PAD
        if w <= 0 or not self.duration:
            return 0
        return int(min(max((x - self.PAD) / w, 0.0), 1.0) * self.duration)

    def _hit(self, x: float) -> str | None:
        for name, val in (("b", self.b), ("a", self.a)):
            if abs(x - self._x(val)) <= 9:
                return name
        return None

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        p.setRenderHint(QPainter.Antialiasing)
        h = self.height()
        cy = h / 2
        p.setPen(Qt.NoPen)
        p.setBrush(QColor(T.BORDER))
        p.drawRoundedRect(QRectF(self.PAD, cy - 4, self.width() - 2 * self.PAD, 8), 4, 4)
        if self.duration:
            xa, xb = self._x(self.a), self._x(self.b)
            sel = QColor(T.ACCENT) if self.trimmed else QColor("#4a5160")
            p.setBrush(sel)
            p.drawRoundedRect(QRectF(xa, cy - 4, xb - xa, 8), 4, 4)
            # played part inside the selection
            xp = min(max(self._x(self.pos_ms), xa), xb)
            p.setBrush(QColor(255, 255, 255, 70))
            p.drawRoundedRect(QRectF(xa, cy - 4, xp - xa, 8), 4, 4)
            # trim handles
            for x in (xa, xb):
                p.setBrush(QColor("white"))
                p.drawRoundedRect(QRectF(x - 4, cy - 14, 8, 28), 3, 3)
                p.setBrush(QColor(T.ACCENT) if self.trimmed else QColor("#6b7280"))
                p.drawRoundedRect(QRectF(x - 1, cy - 7, 2, 14), 1, 1)
            # playhead
            x = self._x(self.pos_ms)
            p.setBrush(QColor(T.TEXT))
            p.drawRect(QRectF(x - 1, 6, 2, h - 12))
            p.drawEllipse(QPointF(x, 7), 5, 5)

    def mousePressEvent(self, e) -> None:
        if e.button() != Qt.LeftButton or not self.duration:
            return
        x = e.position().x()
        self._drag = self._hit(x) or "pos"
        if self._drag == "pos":
            self.seek.emit(self._ms(x))

    def mouseMoveEvent(self, e) -> None:
        x = e.position().x()
        if self._drag == "a":
            self.set_range(min(self._ms(x), self.b - MIN_RANGE_MS), self.b)
            self.seek.emit(self.a)
        elif self._drag == "b":
            self.set_range(self.a, max(self._ms(x), self.a + MIN_RANGE_MS))
            self.seek.emit(self.b)
        elif self._drag == "pos":
            self.seek.emit(self._ms(x))
        else:
            self.setCursor(Qt.SizeHorCursor if self._hit(x) else Qt.PointingHandCursor)

    def mouseReleaseEvent(self, _e) -> None:
        self._drag = None


def _btn(text: str, icon: str | None = None, name: str = "", tip: str = "") -> QPushButton:
    b = QPushButton(text)
    if icon:
        b.setIcon(T.glyph(icon, T.ACCENT if name == "Danger" else T.TEXT, 16))
    if name:
        b.setObjectName(name)
    if tip:
        b.setToolTip(tip)
    b.setFocusPolicy(Qt.NoFocus)
    b.setCursor(Qt.PointingHandCursor)
    return b


class PlayerPage(QWidget):
    back = Signal()
    action = Signal(str, str)          # (copy|reveal|rename|delete, path)
    exported = Signal(str, str)        # (new path, error)

    def __init__(self, get_ffmpeg: Callable[[], str], get_video_args: Callable[[], list[str]]):
        super().__init__()
        self.setObjectName("Page")
        self.get_ffmpeg = get_ffmpeg
        self.get_video_args = get_video_args
        self.path: Path | None = None

        self.player = QMediaPlayer(self)
        self.audio = QAudioOutput(self)
        self.player.setAudioOutput(self.audio)
        self.video = QVideoWidget()
        self.video.setStyleSheet("background: black;")
        self.player.setVideoOutput(self.video)

        root = QVBoxLayout(self)
        root.setContentsMargins(24, 18, 24, 18)
        root.setSpacing(12)

        top = QHBoxLayout()
        back = _btn(" Clips", T.I_BACK, "Ghost", "Zurück (Esc)")
        back.clicked.connect(self.back.emit)
        self.title = QLabel("")
        self.title.setObjectName("H2")
        top.addWidget(back)
        top.addSpacing(8)
        top.addWidget(self.title, 1)
        for text, icon, act, name, tip in (
                (" Kopieren", T.I_COPY, "copy", "", "Datei in die Zwischenablage (in Discord mit Strg+V einfügen)"),
                (" Im Ordner", T.I_FOLDER, "reveal", "", ""),
                (" Umbenennen", T.I_RENAME, "rename", "", ""),
                (" Löschen", T.I_DELETE, "delete", "Danger", "In den Papierkorb")):
            b = _btn(text, icon, name, tip)
            b.clicked.connect(lambda _=False, a=act: self.path and self.action.emit(a, str(self.path)))
            top.addWidget(b)
        root.addLayout(top)

        root.addWidget(self.video, 1)

        self.timeline = Timeline()
        self.timeline.seek.connect(self.player.setPosition)
        self.timeline.rangeChanged.connect(self._range_changed)
        root.addWidget(self.timeline)

        ctl = QHBoxLayout()
        ctl.setSpacing(8)
        self.play_btn = _btn("", T.I_PLAY, "Icon", "Abspielen / Pause (Leertaste)")
        self.play_btn.setIconSize(self.play_btn.iconSize() * 1.4)
        self.play_btn.clicked.connect(self.toggle)
        self.time_lbl = QLabel("0:00 / 0:00")
        self.time_lbl.setObjectName("Muted")
        self.time_lbl.setMinimumWidth(96)
        ctl.addWidget(self.play_btn)
        ctl.addWidget(self.time_lbl)
        ctl.addSpacing(16)
        b_in = _btn(" Start hier", T.I_FLAG_IN, tip="Zuschnitt-Start auf aktuelle Position (I)")
        b_in.clicked.connect(self.set_in)
        b_out = _btn(" Ende hier", T.I_FLAG_OUT, tip="Zuschnitt-Ende auf aktuelle Position (O)")
        b_out.clicked.connect(self.set_out)
        self.b_reset = _btn("", T.I_RESET, "Icon", "Zuschnitt zurücksetzen")
        self.b_reset.clicked.connect(lambda: self.timeline.set_range(0, self.timeline.duration))
        self.sel_lbl = QLabel("")
        self.sel_lbl.setObjectName("Muted")
        for w in (b_in, b_out, self.b_reset, self.sel_lbl):
            ctl.addWidget(w)
        ctl.addStretch(1)
        vol_icon = QLabel()
        vol_icon.setPixmap(T.glyph(T.I_VOLUME, T.MUTED, 16).pixmap(16, 16))
        self.vol = QSlider(Qt.Horizontal)
        self.vol.setRange(0, 100)
        self.vol.setValue(80)
        self.vol.setFixedWidth(110)
        self.vol.setFocusPolicy(Qt.NoFocus)
        self.vol.valueChanged.connect(lambda v: self.audio.setVolume(v / 100))
        self.audio.setVolume(0.8)
        ctl.addWidget(vol_icon)
        ctl.addWidget(self.vol)
        ctl.addSpacing(12)
        self.export_btn = _btn(" Zuschnitt speichern", T.I_CUT, "Accent",
                               "Ausgewählten Bereich als neuen Clip speichern")
        self.export_btn.clicked.connect(self.export)
        ctl.addWidget(self.export_btn)
        root.addLayout(ctl)

        self.player.positionChanged.connect(self._pos_changed)
        self.player.durationChanged.connect(self.timeline.set_duration)
        self.player.playbackStateChanged.connect(self._state_changed)
        self.exported.connect(self._export_done)

        for key, fn in ((Qt.Key_Space, self.toggle), (Qt.Key_Left, lambda: self.step(-5000)),
                        (Qt.Key_Right, lambda: self.step(5000)), (Qt.Key_Comma, lambda: self.step(-33)),
                        (Qt.Key_Period, lambda: self.step(33)), (Qt.Key_I, self.set_in), (Qt.Key_O, self.set_out),
                        (Qt.Key_Escape, self.back.emit)):
            sc = QShortcut(QKeySequence(key), self)
            sc.setContext(Qt.WidgetWithChildrenShortcut)
            sc.activated.connect(fn)

    # ------------------------------------------------------------- playback
    def open(self, path: str) -> None:
        self.path = Path(path)
        self.title.setText(self.path.stem)
        self.player.setSource(QUrl.fromLocalFile(str(self.path)))
        self.player.play()
        self.setFocus()

    def release(self) -> None:
        """Stop and let go of the file (needed before rename/delete on Windows)."""
        self.player.stop()
        self.player.setSource(QUrl())

    def toggle(self) -> None:
        if self.player.playbackState() == QMediaPlayer.PlayingState:
            self.player.pause()
        else:
            pos = self.player.position()
            if self.timeline.trimmed and not (self.timeline.a <= pos < self.timeline.b - 50):
                self.player.setPosition(self.timeline.a)
            self.player.play()

    def step(self, ms: int) -> None:
        self.player.setPosition(max(0, min(self.player.position() + ms, self.player.duration())))

    def set_in(self) -> None:
        self.timeline.set_range(self.player.position(), self.timeline.b)

    def set_out(self) -> None:
        self.timeline.set_range(self.timeline.a, self.player.position())

    def _pos_changed(self, ms: int) -> None:
        self.timeline.set_position(ms)
        self.time_lbl.setText(f"{T.fmt_time(ms / 1000)} / {T.fmt_time(self.player.duration() / 1000)}")
        tl = self.timeline
        # Loop inside the selection while trimming.
        if tl.trimmed and self.player.playbackState() == QMediaPlayer.PlayingState and ms >= tl.b:
            self.player.setPosition(tl.a)

    def _state_changed(self, state) -> None:
        playing = state == QMediaPlayer.PlayingState
        self.play_btn.setIcon(T.glyph(T.I_PAUSE if playing else T.I_PLAY, T.TEXT, 16))

    def _range_changed(self, a: int, b: int) -> None:
        trimmed = self.timeline.trimmed
        self.export_btn.setEnabled(trimmed)
        self.b_reset.setVisible(trimmed)
        self.sel_lbl.setText(f"Auswahl {T.fmt_time(a / 1000)} – {T.fmt_time(b / 1000)}  ({(b - a) / 1000:.1f} s)"
                             if trimmed else "Zuschneiden: Griffe ziehen oder I / O")

    # --------------------------------------------------------------- export
    def export(self) -> None:
        if not self.path or not self.timeline.trimmed:
            return
        src = self.path
        a, b = self.timeline.a / 1000, self.timeline.b / 1000
        dst = src.with_name(f"{src.stem}_schnitt.mp4")
        i = 2
        while dst.exists():
            dst = src.with_name(f"{src.stem}_schnitt{i}.mp4")
            i += 1
        self.export_btn.setEnabled(False)
        self.export_btn.setText(" Speichere …")
        try:
            ffmpeg, vargs = self.get_ffmpeg(), self.get_video_args()
        except Exception as e:  # noqa: BLE001
            self._export_done("", str(e))
            return

        def work():
            try:
                media.export_trim(ffmpeg, src, dst, a, b, vargs)
                self.exported.emit(str(dst), "")
            except Exception as e:  # noqa: BLE001
                self.exported.emit("", str(e))
        threading.Thread(target=work, daemon=True).start()

    def _export_done(self, _path: str, _err: str) -> None:
        self.export_btn.setText(" Zuschnitt speichern")
        self.export_btn.setEnabled(self.timeline.trimmed)

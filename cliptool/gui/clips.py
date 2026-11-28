"""Clip gallery: cards with thumbnail, duration, game and date."""
from __future__ import annotations

import hashlib
import re
from datetime import datetime, timedelta
from pathlib import Path
from typing import Callable

from PySide6.QtCore import (QFileSystemWatcher, QMimeData, QObject, QRectF, QRunnable, QSize, Qt, QThreadPool,
                            QTimer, QUrl, Signal)
from PySide6.QtGui import QColor, QFont, QPainter, QPainterPath, QPen, QPixmap
from PySide6.QtWidgets import (QAbstractItemView, QComboBox, QHBoxLayout, QLabel, QLineEdit, QListView, QListWidget,
                               QListWidgetItem, QMenu, QPushButton, QStackedWidget, QStyle, QStyledItemDelegate,
                               QVBoxLayout, QWidget)

from .. import config, media
from . import theme as T

THUMB_DIR = config.LOCAL_DIR / "thumbs"
NAME_RE = re.compile(r"^(?P<game>.+?)_(?P<date>\d{4}-\d{2}-\d{2})_(?P<time>\d{2}-\d{2}-\d{2})")
CARD_W, THUMB_H, TEXT_H, GAP = 300, 169, 62, 16

R_PATH = Qt.UserRole
R_PIX, R_DUR, R_GAME, R_DATE, R_SIZE, R_TITLE = range(Qt.UserRole + 1, Qt.UserRole + 7)


def describe(p: Path) -> tuple[str, datetime, str]:
    """(game, datetime, display title) from a clip file name like 'VALORANT_2026-11-28_21-40-12.mp4'."""
    mtime = datetime.fromtimestamp(p.stat().st_mtime)
    m = NAME_RE.match(p.stem)
    if not m:
        return "Sonstige", mtime, p.stem
    try:
        dt = datetime.strptime(f"{m['date']} {m['time']}", "%Y-%m-%d %H-%M-%S")
    except ValueError:
        dt = mtime
    rest = p.stem[m.end():].strip("_ ").replace("_", " ")
    return m["game"], dt, f"{m['game']} · {rest}" if rest else m["game"]


def nice_date(dt: datetime) -> str:
    today = datetime.now().date()
    if dt.date() == today:
        return f"Heute, {dt:%H:%M}"
    if dt.date() == today - timedelta(days=1):
        return f"Gestern, {dt:%H:%M}"
    return f"{dt:%d.%m.%Y, %H:%M}"


def file_key(p: Path) -> str:
    st = p.stat()
    return hashlib.md5(f"{p}|{st.st_mtime}|{st.st_size}".encode()).hexdigest()


class _ThumbSignals(QObject):
    done = Signal(str, str, float)   # clip path, thumbnail path ("" = none), duration (-1 = unknown)


class _ThumbJob(QRunnable):
    def __init__(self, ffmpeg: str, path: Path, signals: _ThumbSignals):
        super().__init__()
        self.ffmpeg, self.path, self.signals = ffmpeg, path, signals

    def run(self) -> None:
        try:
            key = file_key(self.path)
        except OSError:
            return
        thumb, meta = THUMB_DIR / f"{key}.jpg", THUMB_DIR / f"{key}.txt"
        if not thumb.exists():
            media.make_thumbnail(self.ffmpeg, self.path, thumb)
        try:
            dur = float(meta.read_text())
        except (OSError, ValueError):
            dur = media.probe_duration(self.ffmpeg, self.path) or -1.0
            if dur > 0:
                meta.parent.mkdir(parents=True, exist_ok=True)
                meta.write_text(str(dur))
        self.signals.done.emit(str(self.path), str(thumb) if thumb.exists() else "", dur)


class ClipDelegate(QStyledItemDelegate):
    def sizeHint(self, option, index) -> QSize:
        return QSize(CARD_W + GAP, THUMB_H + TEXT_H + GAP)

    def paint(self, p: QPainter, opt, idx) -> None:
        p.save()
        p.setRenderHint(QPainter.Antialiasing)
        p.setRenderHint(QPainter.SmoothPixmapTransform)
        r = QRectF(opt.rect).adjusted(GAP / 2, GAP / 2, -GAP / 2, -GAP / 2)
        hover = bool(opt.state & QStyle.State_MouseOver)
        selected = bool(opt.state & QStyle.State_Selected)

        card = QPainterPath()
        card.addRoundedRect(r, 12, 12)
        p.fillPath(card, QColor(T.CARD_HOVER if hover else T.CARD))

        # thumbnail (cover-fit, clipped to the card's rounded top)
        thumb = QRectF(r.x(), r.y(), r.width(), THUMB_H)
        p.save()
        p.setClipPath(card)
        p.fillRect(thumb, QColor("#0b0d10"))
        pix: QPixmap | None = idx.data(R_PIX)
        if pix and not pix.isNull():
            scaled = pix.scaled(int(thumb.width()), int(thumb.height()), Qt.KeepAspectRatioByExpanding,
                                Qt.SmoothTransformation)
            sx = (scaled.width() - thumb.width()) / 2
            sy = (scaled.height() - thumb.height()) / 2
            p.drawPixmap(thumb.topLeft(), scaled, QRectF(sx, sy, thumb.width(), thumb.height()))
            if hover:
                p.fillRect(thumb, QColor(0, 0, 0, 60))
        p.restore()

        # play glyph on hover
        if hover:
            c = thumb.center()
            p.setPen(Qt.NoPen)
            p.setBrush(QColor(255, 70, 85, 230))
            p.drawEllipse(c, 26, 26)
            f = QFont(T.icon_family())
            f.setPixelSize(20)
            p.setFont(f)
            p.setPen(QColor("white"))
            p.drawText(QRectF(c.x() - 26 + 2, c.y() - 26, 52, 52), Qt.AlignCenter, T.I_PLAY)

        # duration badge
        dur = idx.data(R_DUR)
        if dur:
            f = QFont("Segoe UI", 9)
            f.setWeight(QFont.DemiBold)
            p.setFont(f)
            tw = p.fontMetrics().horizontalAdvance(dur) + 14
            badge = QRectF(thumb.right() - tw - 8, thumb.bottom() - 28, tw, 20)
            p.setPen(Qt.NoPen)
            p.setBrush(QColor(0, 0, 0, 180))
            p.drawRoundedRect(badge, 5, 5)
            p.setPen(QColor("white"))
            p.drawText(badge, Qt.AlignCenter, dur)

        # text
        f = QFont("Segoe UI", 10)
        f.setWeight(QFont.DemiBold)
        p.setFont(f)
        p.setPen(QColor(T.TEXT))
        title_r = QRectF(r.x() + 14, thumb.bottom() + 10, r.width() - 28, 20)
        p.drawText(title_r, Qt.AlignLeft | Qt.AlignVCenter,
                   p.fontMetrics().elidedText(idx.data(R_TITLE) or "", Qt.ElideRight, int(title_r.width())))
        p.setFont(QFont("Segoe UI", 9))
        p.setPen(QColor(T.MUTED))
        sub = f"{idx.data(R_DATE)}  ·  {idx.data(R_SIZE)}"
        p.drawText(QRectF(r.x() + 14, thumb.bottom() + 32, r.width() - 28, 18), Qt.AlignLeft | Qt.AlignVCenter, sub)

        if selected:
            p.setPen(QPen(QColor(T.ACCENT), 2))
            p.setBrush(Qt.NoBrush)
            p.drawRoundedRect(r.adjusted(1, 1, -1, -1), 11, 11)
        p.restore()


class ClipList(QListWidget):
    """Grid that can drag clips out (e.g. straight into Discord or Explorer)."""

    def mimeData(self, items) -> QMimeData:
        md = QMimeData()
        md.setUrls([QUrl.fromLocalFile(i.data(R_PATH)) for i in items])
        return md

    def mimeTypes(self) -> list[str]:
        return ["text/uri-list"]


class ClipsPage(QWidget):
    openClip = Signal(str)
    action = Signal(str, str)       # (action, path)  action: play|reveal|copy|rename|delete

    def __init__(self, get_ffmpeg: Callable[[], str], get_folder: Callable[[], Path]):
        super().__init__()
        self.setObjectName("Page")
        self.get_ffmpeg = get_ffmpeg
        self.get_folder = get_folder
        self._pix: dict[str, QPixmap] = {}
        self._dur: dict[str, str] = {}
        self._pending: set[str] = set()
        self._signals = _ThumbSignals()
        self._signals.done.connect(self._on_thumb)
        self._pool = QThreadPool(self)
        self._pool.setMaxThreadCount(3)

        root = QVBoxLayout(self)
        root.setContentsMargins(32, 28, 24, 16)
        root.setSpacing(18)

        head = QHBoxLayout()
        col = QVBoxLayout()
        col.setSpacing(2)
        h1 = QLabel("Clips")
        h1.setObjectName("H1")
        self.sub = QLabel("")
        self.sub.setObjectName("Muted")
        col.addWidget(h1)
        col.addWidget(self.sub)
        head.addLayout(col)
        head.addStretch(1)
        self.search = QLineEdit()
        self.search.setPlaceholderText("Suchen …")
        self.search.addAction(T.glyph(T.I_SEARCH, T.MUTED, 14), QLineEdit.LeadingPosition)
        self.search.setFixedWidth(220)
        self.search.textChanged.connect(self._apply_filter)
        self.game = QComboBox()
        self.game.setMinimumWidth(170)
        self.game.currentIndexChanged.connect(self._apply_filter)
        folder = QPushButton(T.glyph(T.I_FOLDER), " Ordner öffnen")
        folder.clicked.connect(lambda: self.action.emit("folder", ""))
        for w in (self.search, self.game, folder):
            head.addWidget(w, 0, Qt.AlignBottom)
        root.addLayout(head)

        self.stack = QStackedWidget()
        self.list = ClipList()
        lw = self.list
        lw.setViewMode(QListView.IconMode)
        lw.setResizeMode(QListView.Adjust)
        lw.setMovement(QListView.Static)
        lw.setUniformItemSizes(True)
        lw.setWrapping(True)
        lw.setSpacing(0)
        lw.setGridSize(QSize(CARD_W + GAP, THUMB_H + TEXT_H + GAP))
        lw.setItemDelegate(ClipDelegate(lw))
        lw.setMouseTracking(True)
        lw.setVerticalScrollMode(QAbstractItemView.ScrollPerPixel)
        lw.verticalScrollBar().setSingleStep(30)
        lw.setSelectionMode(QAbstractItemView.SingleSelection)
        lw.setDragEnabled(True)
        lw.setDragDropMode(QAbstractItemView.DragOnly)
        lw.setDefaultDropAction(Qt.CopyAction)
        lw.setContextMenuPolicy(Qt.CustomContextMenu)
        lw.customContextMenuRequested.connect(self._menu)
        lw.itemActivated.connect(lambda it: self.openClip.emit(it.data(R_PATH)))
        lw.viewport().setCursor(Qt.PointingHandCursor)

        empty = QWidget()
        ev = QVBoxLayout(empty)
        ev.addStretch(1)
        icon = QLabel()
        icon.setPixmap(T.glyph(T.I_VIDEO, "#3a4250", 56).pixmap(56, 56))
        icon.setAlignment(Qt.AlignCenter)
        t1 = QLabel("Noch keine Clips")
        t1.setObjectName("H2")
        t1.setAlignment(Qt.AlignCenter)
        self.empty_hint = QLabel("")
        self.empty_hint.setObjectName("Muted")
        self.empty_hint.setAlignment(Qt.AlignCenter)
        for w in (icon, t1, self.empty_hint):
            ev.addWidget(w)
        ev.addStretch(2)

        self.stack.addWidget(lw)
        self.stack.addWidget(empty)
        root.addWidget(self.stack, 1)

        self.watcher = QFileSystemWatcher(self)
        self.watcher.directoryChanged.connect(lambda _: self._debounce.start())
        self._debounce = QTimer(self, singleShot=True, interval=600, timeout=self.refresh)
        self._folder: Path | None = None

    # ------------------------------------------------------------------ data
    def set_hotkey_hint(self, hotkey: str, seconds: int) -> None:
        self.empty_hint.setText(f"Drück {T.fmt_hotkey(hotkey)} im Spiel, um die letzten {seconds} Sekunden "
                                f"zu speichern.")

    def refresh(self, select: str | None = None) -> None:
        folder = self.get_folder()
        folder.mkdir(parents=True, exist_ok=True)
        if folder != self._folder:
            if self.watcher.directories():
                self.watcher.removePaths(self.watcher.directories())
            self.watcher.addPath(str(folder))
            self._folder = folder

        current = select or (self.list.currentItem().data(R_PATH) if self.list.currentItem() else None)
        files = []
        for p in folder.glob("*.mp4"):
            try:
                files.append((p.stat().st_mtime, p))
            except OSError:
                pass
        files.sort(reverse=True)

        self.list.setUpdatesEnabled(False)
        self.list.clear()
        games: dict[str, int] = {}
        total = 0
        try:
            ffmpeg = self.get_ffmpeg()
        except FileNotFoundError:
            ffmpeg = ""
        for _, p in files:
            try:
                size = p.stat().st_size
                game, dt, title = describe(p)
                key = file_key(p)
            except OSError:
                continue
            total += size
            games[game] = games.get(game, 0) + 1
            it = QListWidgetItem()
            it.setData(R_PATH, str(p))
            it.setData(R_GAME, game)
            it.setData(R_TITLE, title)
            it.setData(R_DATE, nice_date(dt))
            it.setData(R_SIZE, f"{size / 1e6:.0f} MB" if size >= 1e6 else f"{size / 1e3:.0f} KB")
            it.setData(R_DUR, self._dur.get(key, ""))
            if key in self._pix:
                it.setData(R_PIX, self._pix[key])
            it.setSizeHint(QSize(CARD_W + GAP, THUMB_H + TEXT_H + GAP))
            it.setToolTip(p.name)
            self.list.addItem(it)
            if key not in self._pix and key not in self._pending and ffmpeg:
                self._pending.add(key)
                self._pool.start(_ThumbJob(ffmpeg, p, self._signals))
            if current and str(p) == current:
                self.list.setCurrentItem(it)
        self.list.setUpdatesEnabled(True)

        # game filter
        chosen = self.game.currentData()
        self.game.blockSignals(True)
        self.game.clear()
        self.game.addItem("Alle Spiele", "")
        for g in sorted(games, key=str.lower):
            self.game.addItem(f"{g}  ({games[g]})", g)
        i = self.game.findData(chosen) if chosen else 0
        self.game.setCurrentIndex(max(0, i))
        self.game.blockSignals(False)

        n = len(files)
        size = f"{total / 1e9:.1f} GB" if total >= 1e9 else f"{total / 1e6:.0f} MB"
        self.sub.setText(f"{n} Clip{'s' if n != 1 else ''}  ·  {size}  ·  {folder}")
        self.stack.setCurrentIndex(0 if n else 1)
        self._apply_filter()

    def _on_thumb(self, path: str, thumb: str, dur: float) -> None:
        p = Path(path)
        try:
            key = file_key(p)
        except OSError:
            return
        self._pending.discard(key)
        if thumb:
            self._pix[key] = QPixmap(thumb)
        if dur > 0:
            self._dur[key] = T.fmt_time(dur)
        for i in range(self.list.count()):
            it = self.list.item(i)
            if it.data(R_PATH) == path:
                if key in self._pix:
                    it.setData(R_PIX, self._pix[key])
                it.setData(R_DUR, self._dur.get(key, ""))
                break

    def _apply_filter(self) -> None:
        text = self.search.text().strip().lower()
        game = self.game.currentData() or ""
        for i in range(self.list.count()):
            it = self.list.item(i)
            hay = f"{it.data(R_TITLE)} {Path(it.data(R_PATH)).name}".lower()
            it.setHidden(bool((text and text not in hay) or (game and it.data(R_GAME) != game)))

    def _menu(self, pos) -> None:
        it = self.list.itemAt(pos)
        if not it:
            return
        path = it.data(R_PATH)
        m = QMenu(self)
        for label, icon, act in (("Abspielen", T.I_PLAY, "open"), ("Kopieren (für Discord)", T.I_COPY, "copy"),
                                 ("Im Ordner zeigen", T.I_FOLDER, "reveal"), ("Umbenennen", T.I_RENAME, "rename")):
            m.addAction(T.glyph(icon, T.TEXT, 16), label, lambda a=act: self._emit(a, path))
        m.addSeparator()
        m.addAction(T.glyph(T.I_DELETE, T.ACCENT, 16), "Löschen", lambda: self._emit("delete", path))
        m.exec(self.list.viewport().mapToGlobal(pos))

    def _emit(self, act: str, path: str) -> None:
        if act == "open":
            self.openClip.emit(path)
        else:
            self.action.emit(act, path)

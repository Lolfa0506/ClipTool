"""Colors, stylesheet and icon helpers."""
from __future__ import annotations

import ctypes

from PySide6.QtCore import QRect, Qt
from PySide6.QtGui import QColor, QFont, QFontDatabase, QIcon, QPainter, QPixmap
from PySide6.QtWidgets import QWidget

BG = "#0f1115"
SIDEBAR = "#14171c"
CARD = "#1a1e25"
CARD_HOVER = "#222731"
INPUT = "#12151a"
BORDER = "#262b35"
TEXT = "#e8eaed"
MUTED = "#8b93a1"
ACCENT = "#ff4655"
ACCENT_HOVER = "#ff5d6a"
GREEN = "#3dd68c"
YELLOW = "#f5a524"
RED = "#ff4655"

# Segoe Fluent Icons / MDL2 code points
I_PLAY, I_PAUSE, I_BACK = "", "", ""
I_FOLDER, I_DELETE, I_COPY, I_RENAME = "", "", "", ""
I_SETTINGS, I_VIDEO, I_SAVE, I_CUT = "", "", "", ""
I_VOLUME, I_MUTE, I_SEARCH, I_RECORD, I_STOP = "", "", "", "", ""
I_RESET, I_FLAG_IN, I_FLAG_OUT, I_EYE = "", "", "", ""

QSS = f"""
* {{ font-family: 'Segoe UI Variable Text', 'Segoe UI'; font-size: 10pt; color: {TEXT}; }}
QMainWindow, #Root, #Page, QStackedWidget {{ background: {BG}; }}
QScrollArea {{ background: transparent; border: none; }}
QScrollArea > QWidget > QWidget {{ background: transparent; }}
#Sidebar {{ background: {SIDEBAR}; border-right: 1px solid {BORDER}; }}
#Brand {{ font-size: 14pt; font-weight: 600; }}
#NavButton {{ text-align: left; padding: 10px 14px; border-radius: 8px; background: transparent;
              border: none; color: {MUTED}; font-size: 10.5pt; }}
#NavButton:hover {{ background: {CARD}; color: {TEXT}; }}
#NavButton:checked {{ background: {CARD_HOVER}; color: {TEXT}; font-weight: 600; }}
QPushButton {{ background: {CARD_HOVER}; border: 1px solid {BORDER}; border-radius: 8px; padding: 7px 14px; }}
QPushButton:hover {{ background: #2a303b; }}
QPushButton:pressed {{ background: #1c2028; }}
QPushButton:disabled {{ color: #5a6170; background: {CARD}; }}
QPushButton#Accent {{ background: {ACCENT}; border: none; color: white; font-weight: 600; }}
QPushButton#Accent:hover {{ background: {ACCENT_HOVER}; }}
QPushButton#Accent:disabled {{ background: #5a2a30; color: #c9a0a5; }}
QPushButton#Danger:hover {{ background: #3a1d22; border-color: #6b2a33; }}
QPushButton#Ghost {{ background: transparent; border: none; color: {MUTED}; }}
QPushButton#Ghost:hover {{ color: {TEXT}; background: {CARD}; }}
QPushButton#Icon {{ background: transparent; border: none; padding: 6px; border-radius: 18px; }}
QPushButton#Icon:hover {{ background: {CARD_HOVER}; }}
QLineEdit, QComboBox, QSpinBox {{ background: {INPUT}; border: 1px solid {BORDER}; border-radius: 7px;
                                  padding: 6px 10px; selection-background-color: {ACCENT}; min-height: 20px; }}
QLineEdit:focus, QComboBox:focus, QSpinBox:focus {{ border-color: {ACCENT}; }}
QComboBox::drop-down {{ border: none; width: 28px; }}
QComboBox::down-arrow {{ image: url(__CHEVRON__); width: 12px; height: 12px; }}
QComboBox::down-arrow:disabled {{ image: none; }}
QSpinBox {{ padding-right: 10px; }}
QSpinBox::up-button, QSpinBox::down-button {{ width: 0px; border: none; }}
QComboBox:disabled, QSpinBox:disabled {{ color: #5a6170; }}
QSlider::sub-page:horizontal:disabled {{ background: #4a5160; }}
QSlider::handle:horizontal:disabled {{ background: #6b7280; }}
QComboBox QAbstractItemView {{ background: {CARD}; border: 1px solid {BORDER}; padding: 4px; outline: 0;
                               selection-background-color: {CARD_HOVER}; }}
QScrollBar:vertical {{ background: transparent; width: 10px; margin: 2px; }}
QScrollBar::handle:vertical {{ background: #2c323d; border-radius: 4px; min-height: 30px; }}
QScrollBar::handle:vertical:hover {{ background: #3a4250; }}
QScrollBar::add-line, QScrollBar::sub-line {{ height: 0; width: 0; }}
QScrollBar::add-page, QScrollBar::sub-page {{ background: none; }}
QSlider::groove:horizontal {{ height: 4px; background: {BORDER}; border-radius: 2px; }}
QSlider::sub-page:horizontal {{ background: {ACCENT}; border-radius: 2px; }}
QSlider::handle:horizontal {{ background: white; width: 14px; height: 14px; margin: -5px 0; border-radius: 7px; }}
QMenu {{ background: {CARD}; border: 1px solid {BORDER}; padding: 6px; }}
QMenu::item {{ padding: 7px 22px 7px 14px; border-radius: 5px; }}
QMenu::item:selected {{ background: {CARD_HOVER}; }}
QMenu::separator {{ height: 1px; background: {BORDER}; margin: 5px 8px; }}
QToolTip {{ background: {CARD}; color: {TEXT}; border: 1px solid {BORDER}; padding: 5px; }}
#Card {{ background: {CARD}; border: 1px solid {BORDER}; border-radius: 12px; }}
#H1 {{ font-size: 20pt; font-weight: 600; }}
#H2 {{ font-size: 12pt; font-weight: 600; }}
#Muted {{ color: {MUTED}; }}
#Small {{ color: {MUTED}; font-size: 9pt; }}
#Hotkey {{ background: {INPUT}; border: 1px solid {BORDER}; border-radius: 6px; padding: 3px 8px;
           color: {MUTED}; font-size: 9pt; }}
QListView {{ background: transparent; border: none; outline: 0; }}
QProgressBar {{ background: {BORDER}; border: none; border-radius: 3px; max-height: 6px; }}
QProgressBar::chunk {{ background: {GREEN}; border-radius: 3px; }}
#Toast {{ background: #2a303b; border: 1px solid #39404d; border-radius: 10px; padding: 10px 16px; }}
QMessageBox, QInputDialog, QDialog {{ background: {CARD}; }}
QVideoWidget {{ background: black; }}
"""

I_CHEVRON = ""


def build_qss() -> str:
    """Stylesheet with runtime-rendered images (needs a running QApplication)."""
    from .. import config
    ui_dir = config.LOCAL_DIR / "ui"
    ui_dir.mkdir(parents=True, exist_ok=True)
    chevron = ui_dir / "chevron.png"
    glyph(I_CHEVRON, MUTED, 12).pixmap(24, 24).save(str(chevron))
    return QSS.replace("__CHEVRON__", chevron.as_posix())


_icon_family: str | None = None


def icon_family() -> str:
    global _icon_family
    if _icon_family is None:
        fams = set(QFontDatabase.families())
        _icon_family = next((f for f in ("Segoe Fluent Icons", "Segoe MDL2 Assets") if f in fams), "Segoe UI Symbol")
    return _icon_family


def glyph(code: str, color: str = TEXT, size: int = 18) -> QIcon:
    """QIcon rendered from an icon-font glyph (crisp on high-DPI)."""
    scale = 3
    pm = QPixmap(size * scale, size * scale)
    pm.fill(Qt.transparent)
    p = QPainter(pm)
    p.setRenderHint(QPainter.Antialiasing)
    f = QFont(icon_family())
    f.setPixelSize(int(size * scale * 0.78))
    p.setFont(f)
    p.setPen(QColor(color))
    p.drawText(QRect(0, 0, size * scale, size * scale), Qt.AlignCenter, code)
    p.end()
    pm.setDevicePixelRatio(scale)
    icon = QIcon(pm)
    return icon


def dark_title_bar(w: QWidget) -> None:
    """Dark native title bar on Windows 10/11, caption colored like the sidebar on Windows 11."""
    try:
        hwnd = int(w.winId())
        dwm = ctypes.windll.dwmapi
        on = ctypes.c_int(1)
        dwm.DwmSetWindowAttribute(hwnd, 20, ctypes.byref(on), 4)          # DWMWA_USE_IMMERSIVE_DARK_MODE
        c = QColor(SIDEBAR)
        colorref = ctypes.c_int(c.red() | (c.green() << 8) | (c.blue() << 16))
        dwm.DwmSetWindowAttribute(hwnd, 35, ctypes.byref(colorref), 4)    # DWMWA_CAPTION_COLOR
    except (AttributeError, OSError):
        pass


def fmt_time(seconds: float) -> str:
    seconds = max(0, int(seconds))
    return f"{seconds // 60}:{seconds % 60:02d}"


def fmt_hotkey(hk: str) -> str:
    return " + ".join(p.capitalize() if len(p) > 1 else p.upper() for p in hk.split("+"))

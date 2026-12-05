//! Instant replay: the last seconds play in a small box at the bottom right, on top of the game.
//! Like the overlay it never takes the focus and lets clicks pass through. The hotkey shows it,
//! pressing it again (or the end of the video) hides it.
//!
//! The window is made when it is needed and goes a little after: it brings a browser along, which
//! should not take memory from the game for the rest of the time.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_EXSTYLE, HWND_TOPMOST, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

use crate::display;

pub const LABEL: &str = "replay";
/// 16:9 video plus a 30 px title line.
const WIDTH: f64 = 480.0;
const HEIGHT: f64 = 300.0;
/// The window stays so long after a replay (the next one is there at once).
const KEEP: Duration = Duration::from_secs(45);

static SHOWN: AtomicBool = AtomicBool::new(false);
/// Counts the replays, so a timer of an older one does not hide a newer one.
static GEN: AtomicU64 = AtomicU64::new(0);
/// What the page shows; it asks for it as soon as it is there.
static PLAYING: Mutex<Option<Play>> = Mutex::new(None);
/// Making and removing the window take turns.
static WINDOW: Mutex<()> = Mutex::new(());

fn hwnd(app: &AppHandle) -> Option<HWND> {
    let w = app.get_webview_window(LABEL)?;
    w.hwnd().ok().map(|h| HWND(h.0 as *mut _))
}

/// The hidden window, made if it is not there (`browser_args` as for the main window). Not on the main thread.
pub fn prepare(app: &AppHandle, browser_args: Option<String>) -> tauri::Result<()> {
    let _turn = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
    if app.get_webview_window(LABEL).is_some() {
        return Ok(());
    }
    let mut builder = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("replay.html".into()));
    if let Some(args) = browser_args {
        builder = builder.additional_browser_args(&args);
    }
    builder
        .title("ClipTool Replay")
        .inner_size(WIDTH, HEIGHT)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .visible(false)
        .build()?;
    if let Some(h) = hwnd(app) {
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            let add = (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED).0 as isize;
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex | add);
        }
    }
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.set_ignore_cursor_events(true);
    }
    Ok(())
}

pub fn shown() -> bool {
    SHOWN.load(Ordering::SeqCst)
}

#[derive(serde::Serialize, Clone)]
pub struct Play {
    path: String,
    title: String,
}

/// What the page shows right now (a page that was just made has missed the event).
pub fn playing() -> Option<Play> {
    PLAYING.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Play `file` (lasting `seconds`) at the bottom right of the monitor with the game. The file goes
/// with the replay.
pub fn show(app: &AppHandle, file: &Path, seconds: f64, title: &str, game_window: Option<isize>) {
    let Some(h) = hwnd(app) else { return };
    let scale = app.get_webview_window(LABEL).and_then(|w| w.scale_factor().ok()).unwrap_or(1.0);
    let (_, _, right, bottom) = display::monitor_rect(game_window);
    let margin = (24.0 * scale) as i32;
    let x = right - (WIDTH * scale) as i32 - margin;
    let y = bottom - (HEIGHT * scale) as i32 - margin * 3; // above the taskbar
    let play = Play { path: file.to_string_lossy().into_owned(), title: title.into() };
    *PLAYING.lock().unwrap_or_else(|e| e.into_inner()) = Some(play.clone());
    SHOWN.store(true, Ordering::SeqCst);
    let gen = GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let _ = app.emit_to(LABEL, "replay", play);
    unsafe {
        let _ = SetWindowPos(h, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
    let app = app.clone();
    // Hide after the video, even if the page does not report its end.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs_f64(seconds + 1.5));
        if GEN.load(Ordering::SeqCst) == gen {
            hide(&app);
        }
    });
}

pub fn hide(app: &AppHandle) {
    let was = SHOWN.swap(false, Ordering::SeqCst);
    let gen = GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let file = PLAYING.lock().unwrap_or_else(|e| e.into_inner()).take().map(|p| PathBuf::from(p.path));
    let _ = app.emit_to(LABEL, "replay-stop", ());
    if let Some(h) = hwnd(app) {
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
    if !was && file.is_none() && app.get_webview_window(LABEL).is_none() {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        if let Some(f) = file {
            std::thread::sleep(Duration::from_secs(1)); // the page lets go of it
            let _ = std::fs::remove_file(f);
        }
        std::thread::sleep(KEEP);
        let _turn = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
        if GEN.load(Ordering::SeqCst) == gen && !PREPARING.load(Ordering::SeqCst) {
            if let Some(w) = app.get_webview_window(LABEL) {
                let _ = w.destroy();
            }
        }
    });
}

/// A replay is being saved: the window is needed in a moment, and a second press does nothing.
static PREPARING: AtomicBool = AtomicBool::new(false);

/// True if no other replay is being made; `done` ends it.
pub fn begin() -> bool {
    !PREPARING.swap(true, Ordering::SeqCst)
}

/// Only once the replay is shown (`show`) or given up (`hide`): both count the replays on, and until then the timer of an
/// older one may remove the window as soon as this is false.
pub fn done() {
    PREPARING.store(false, Ordering::SeqCst);
}

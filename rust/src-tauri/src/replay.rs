//! Instant replay: the last seconds play in a small box at the bottom right, on top of the game.
//! Like the overlay it never takes the focus and lets clicks pass through. The hotkey shows it,
//! pressing it again (or the end of the video) hides it.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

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

static SHOWN: AtomicBool = AtomicBool::new(false);
/// Counts the replays, so a timer of an older one does not hide a newer one.
static GEN: AtomicU64 = AtomicU64::new(0);

fn hwnd(app: &AppHandle) -> Option<HWND> {
    let w = app.get_webview_window(LABEL)?;
    w.hwnd().ok().map(|h| HWND(h.0 as *mut _))
}

/// Create the hidden window once at start (`browser_args` as for the main window).
pub fn create(app: &AppHandle, browser_args: Option<String>) -> tauri::Result<()> {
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
struct Play {
    path: String,
    title: String,
}

/// Play `file` (lasting `seconds`) at the bottom right of the monitor with the game.
pub fn show(app: &AppHandle, file: &Path, seconds: f64, title: &str, game_window: Option<isize>) {
    let Some(h) = hwnd(app) else { return };
    let scale = app.get_webview_window(LABEL).and_then(|w| w.scale_factor().ok()).unwrap_or(1.0);
    let (_, _, right, bottom) = display::monitor_rect(game_window);
    let margin = (24.0 * scale) as i32;
    let x = right - (WIDTH * scale) as i32 - margin;
    let y = bottom - (HEIGHT * scale) as i32 - margin * 3; // above the taskbar
    let _ = app.emit_to(LABEL, "replay", Play { path: file.to_string_lossy().into_owned(), title: title.into() });
    unsafe {
        let _ = SetWindowPos(h, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
    SHOWN.store(true, Ordering::SeqCst);
    let gen = GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    // Hide after the video, even if the page does not report its end.
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs_f64(seconds + 1.5));
        if GEN.load(Ordering::SeqCst) == gen {
            hide(&app);
        }
    });
}

pub fn hide(app: &AppHandle) {
    SHOWN.store(false, Ordering::SeqCst);
    GEN.fetch_add(1, Ordering::SeqCst);
    let _ = app.emit_to(LABEL, "replay-stop", ());
    if let Some(h) = hwnd(app) {
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

//! Small "clip saved" box on top of the game. It never takes the focus (a focus change can
//! minimize fullscreen games) and lets mouse clicks pass through.

use std::sync::atomic::{AtomicU32, Ordering};

use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_EXSTYLE, HWND_TOPMOST, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

use crate::display;

const LABEL: &str = "overlay";
const WIDTH: f64 = 340.0;
const HEIGHT: f64 = 60.0;
/// Counts the texts shown.
static SHOWN: AtomicU32 = AtomicU32::new(0);

fn hwnd(app: &AppHandle) -> Option<HWND> {
    let w = app.get_webview_window(LABEL)?;
    w.hwnd().ok().map(|h| HWND(h.0 as *mut _))
}

/// Create the hidden overlay window once at start.
/// `browser_args` must match the main window: WebView2 needs the same options for all windows.
pub fn create(app: &AppHandle, browser_args: Option<String>) -> tauri::Result<()> {
    let mut builder = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("overlay.html".into()));
    if let Some(args) = browser_args {
        builder = builder.additional_browser_args(&args);
    }
    builder
        .title("ClipTool Overlay")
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

/// Show `text` for 2.5 s in the top right corner of the monitor with the game (or the main monitor).
pub fn show(app: &AppHandle, text: &str, game_window: Option<isize>) {
    let Some(h) = hwnd(app) else { return };
    let scale = app.get_webview_window(LABEL).and_then(|w| w.scale_factor().ok()).unwrap_or(1.0);
    let (_, top, right, _) = display::monitor_rect(game_window);
    let margin = (24.0 * scale) as i32;
    let x = right - (WIDTH * scale) as i32 - margin;
    let y = top + margin;
    let _ = app.emit_to(LABEL, "overlay", text.to_string());
    let turn = SHOWN.fetch_add(1, Ordering::SeqCst) + 1; // first: the timer of the text before must not hide this one
    unsafe {
        let _ = SetWindowPos(h, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
    let raw = h.0 as isize;
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(2600));
        // A newer text has its own full time.
        if SHOWN.load(Ordering::SeqCst) == turn {
            unsafe {
                let _ = ShowWindow(HWND(raw as *mut _), SW_HIDE);
            }
        }
    });
}

// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod archive;
mod audio;
mod av1;
mod beats;
mod bestof;
mod border;
mod buffer;
mod chat;
mod config;
mod display;
mod edits;
mod events;
mod exports;
mod games;
mod highlights;
mod hotkey;
mod icons;
mod i18n;
mod keyframes;
mod library;
mod media;
mod mic;
mod mobile;
mod overlay;
mod perf;
mod perflog;
mod phone;
mod proc_audio;
mod recap;
mod recorder;
mod push;
mod remote;
mod replay;
mod share;
mod sound;
mod stats;
mod subtitles;
mod tunnel;
mod updater;
mod upload;
mod util;
mod valorant;
mod watermark;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde::Serialize;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WindowEvent, Wry};
use tauri_plugin_notification::NotificationExt;

use config::{Config, MAX_MBPS};
use i18n::{t, tf};
use recorder::Recorder;
use sound::Sound;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

struct AppState {
    cfg: Arc<Mutex<Config>>,
    recorder: Arc<Recorder>,
    /// The hotkeys that work, each with what it is for (see `register_hotkey`).
    hotkeys: Mutex<Vec<(String, hotkey::HotkeyListener)>>,
    hotkey_error: Mutex<Option<String>>,
    status: Mutex<(String, String)>,
    tray_toggle: Mutex<Option<MenuItem<Wry>>>,
    tray_items: Mutex<Vec<MenuItem<Wry>>>, // open, save, folder, quit
    tray_hint_shown: AtomicBool,
    /// Game in the foreground (or alt-tabbed but still running).
    game: Mutex<Option<games::Game>>,
    /// Game the user stopped the recording for: no automatic restart for it.
    suppress_pid: Mutex<Option<u32>>,
    /// The running recording was started by game detection.
    auto_started: AtomicBool,
    /// Newer release found on GitHub.
    update: Mutex<Option<updater::UpdateInfo>>,
    /// An update is being downloaded or installed.
    updating: AtomicBool,
    /// CS2 game state integration: "ok", "missing" or an error text.
    cs2_status: Mutex<String>,
    /// A best-of montage is being made.
    bestof_busy: AtomicBool,
    /// The running session was started by game detection (it ends with the game).
    session_auto: AtomicBool,
    /// Game running since (unix time), and the last finished game session, for recaps.
    game_since: Mutex<Option<(String, i64)>>,
    last_session: Mutex<Option<(String, i64)>>,
    /// File name of the last saved clip (phone remote).
    last_clip: Mutex<Option<String>>,
}

#[derive(Serialize, Clone)]
struct StatusPayload {
    state: String,
    message: String,
}

#[derive(Serialize)]
struct AppInfo {
    state: String,
    message: String,
    running: bool,
    /// The game excludes its window from recordings right now.
    blocked: bool,
    buffered: u32,
    buffer_total: u32,
    /// The first page since the program started.
    fresh: bool,
    /// Memory of this PC.
    ram_mb: u32,
    hotkey: String,
    hotkey_error: Option<String>,
    clip_seconds: u32,
    output_dir: String,
    version: String,
    lang: String,
    game: Option<String>,
    theme: String,
    update: Option<updater::UpdateInfo>,
    updating: bool,
    hotkey_long: String,
    hotkey_screenshot: String,
    clip_seconds_long: u32,
    cs2: String,
    hotkey_marker: String,
    /// The watermark picture, if one was chosen (for the preview in the settings).
    watermark_file: Option<String>,
    /// The background picture of the window, if one is set.
    background_file: Option<String>,
    /// Installed from the Microsoft Store: Windows updates it, autostart is a Windows setting.
    packaged: bool,
    /// The replay buffer is in memory, and how big it is.
    buffer_ram: bool,
    buffer_mb: u32,
    /// The recording converts an HDR screen.
    hdr: bool,
    /// Running session: seconds and megabytes.
    session_secs: Option<u64>,
    session_mb: Option<u32>,
    streaming: bool,
    stream_secs: Option<u64>,
    stream_error: Option<String>,
    /// Whether Windows lets ClipTool use the microphone: "allowed", "denied" or "ask" (Store version, not asked yet).
    mic_access: String,
    /// Whether Windows lets ClipTool record a window without the yellow border around it: "allowed", "denied"
    /// or "ask" (Store version, not asked yet). Also "allowed" where no border can show: the recording that
    /// runs is of the screen or began without it, or windows are not recorded at all.
    border_access: String,
    hotkey_replay: String,
    hotkey_session: String,
    hotkey_stream: String,
}

#[derive(Serialize)]
struct ClipInfo {
    path: String,
    file: String,
    title: String,
    game: String,
    date: i64,
    size: u64,
    thumb: Option<String>,
    duration: Option<f64>,
    /// "video" or "image" (screenshot)
    kind: String,
    favorite: bool,
    tags: Vec<String>,
    /// Seconds into the clip marked with the marker hotkey.
    markers: Vec<f64>,
}

#[derive(Serialize)]
struct ClipMeta {
    thumb: Option<String>,
    duration: Option<f64>,
}

#[derive(Serialize, Clone)]
struct ClipSaved {
    path: Option<String>,
    error: Option<String>,
}

// ------------------------------------------------------------------ helpers
fn state(app: &AppHandle) -> tauri::State<'_, AppState> {
    app.state::<AppState>()
}

/// The page of the main window draws (see `page_active`).
static PAGE_ACTIVE: AtomicBool = AtomicBool::new(true);
/// The window opens as soon as its page is ready.
static SHOW_WHEN_READY: AtomicBool = AtomicBool::new(false);
/// The main window is there only while it is needed: its page brings a whole browser along, which
/// should not take memory from the game. Changed on the main thread only (except MAKING -> THERE).
static WINDOW: AtomicU8 = AtomicU8::new(NONE);
const NONE: u8 = 0;
const MAKING: u8 = 1;
const THERE: u8 = 2;
const GOING: u8 = 3;
/// How many windows there were since the start (the first page starts with the clip list).
static WINDOWS: AtomicU32 = AtomicU32::new(0);
/// The page has something to lose (see `page_busy`).
static PAGE_BUSY: AtomicBool = AtomicBool::new(false);
/// Since when the window is closed (not just minimized).
static CLOSED: Mutex<Option<std::time::Instant>> = Mutex::new(None);
/// Where the window was: (x, y, width, height, maximized).
static PLACE: Mutex<Option<(i32, i32, u32, u32, bool)>> = Mutex::new(None);
/// A closed window stays so long for the next time; not while a game runs.
const REST_AFTER: std::time::Duration = std::time::Duration::from_secs(60);
const REST_IN_GAME: std::time::Duration = std::time::Duration::from_secs(4);
/// ClipTool is ending: nothing opens the window any more.
static QUITTING: AtomicBool = AtomicBool::new(false);

fn show_window(app: &AppHandle) {
    let h = app.clone();
    // All of it on the window's own thread, so that nothing (closing it, say) comes in between.
    let _ = app.run_on_main_thread(move || {
        if QUITTING.load(Ordering::SeqCst) {
            return;
        }
        let Some(w) = h.get_webview_window("main").filter(|_| WINDOW.load(Ordering::SeqCst) == THERE) else {
            // Not there, being made or just going: it opens as soon as its page is ready.
            SHOW_WHEN_READY.store(true, Ordering::SeqCst);
            make_window(&h);
            return;
        };
        *CLOSED.lock().unwrap() = None;
        // The window library goes by its own note of what is visible: if another program has hidden the window, "show"
        // would do nothing. "hide" first brings the note in line.
        if !w.is_visible().unwrap_or(true) {
            let _ = w.hide();
        }
        let _ = w.unminimize();
        let _ = w.show();
        if MAXIMIZE.swap(false, Ordering::SeqCst) {
            let _ = w.maximize();
        }
        let _ = w.set_focus();
        // Only now that the window is there: a page woken in a hidden window can get stuck at one frame a second.
        page_active(&h, true);
        SHOW_WHEN_READY.store(false, Ordering::SeqCst);
    });
}

/// Make the main window (hidden; `ui_ready` shows it). Does nothing if there is one already.
fn make_window(app: &AppHandle) {
    if QUITTING.load(Ordering::SeqCst) || WINDOW.compare_exchange(NONE, MAKING, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    let app = app.clone();
    // (Not on the main thread: making a page there, inside of an event, never ends.)
    std::thread::spawn(move || {
        if let Err(e) = build_window(&app) {
            log::error!("window: {e}");
            tell_no_window(&e.to_string());
            let _ = app.clone().run_on_main_thread(move || {
                WINDOW.store(NONE, Ordering::SeqCst);
                SHOW_WHEN_READY.store(false, Ordering::SeqCst);
            });
        }
    });
}

/// The window cannot be made: almost always the WebView2 Runtime is missing or broken (an old or stripped Windows). Said
/// once, in a box of Windows' own (the page is what is missing), instead of ClipTool ending without a word.
fn tell_no_window(e: &str) {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if TOLD.swap(true, Ordering::SeqCst) {
        return;
    }
    let text: Vec<u16> = tf("no_window", &[("e", e)]).encode_utf16().chain([0]).collect();
    let title: Vec<u16> = "ClipTool".encode_utf16().chain([0]).collect();
    std::thread::spawn(move || unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK};
        MessageBoxW(None, windows::core::PCWSTR(text.as_ptr()), windows::core::PCWSTR(title.as_ptr()), MB_OK | MB_ICONWARNING);
    });
}

/// Main window from tauri.conf.json.
fn build_window(app: &AppHandle) -> tauri::Result<()> {
    let cfg = state(app).cfg.lock().unwrap().clone();
    let mut win = app.config().app.windows.iter().find(|w| w.label == "main").cloned().expect("main window in tauri.conf.json");
    let show = SHOW_WHEN_READY.load(Ordering::SeqCst);
    win.focus = show; // a window nobody sees must not take the keyboard from another program
    win.theme = theme_of(&cfg.theme);
    win.background_color = Some(window_color(&cfg.theme));
    win.additional_browser_args = browser_args();
    // Not bigger than the screen (a laptop with 1366x768, or 125 % on it: 1280x800, at least 980x640, did not fit). With
    // room for the title bar and the frame. (A place from before is put right below.)
    if let Ok(Some(m)) = app.primary_monitor() {
        let (s, area) = (m.scale_factor(), m.work_area().size);
        let (w, h) = (area.width as f64 / s - 16.0, area.height as f64 / s - 40.0);
        if w > 300.0 && h > 200.0 {
            (win.width, win.height) = (win.width.min(w), win.height.min(h));
            (win.min_width, win.min_height) = (win.min_width.map(|v| v.min(w)), win.min_height.map(|v| v.min(h)));
        }
    }
    PAGE_BUSY.store(false, Ordering::SeqCst);
    PAGE_ACTIVE.store(true, Ordering::SeqCst);
    WINDOWS.fetch_add(1, Ordering::SeqCst);
    *CLOSED.lock().unwrap() = Some(std::time::Instant::now());
    let w = tauri::WebviewWindowBuilder::from_config(app, &win)?.build()?;
    WINDOW.store(THERE, Ordering::SeqCst);
    // Where it was before, if there is still a monitor.
    let place = *PLACE.lock().unwrap(); // (not held: what follows waits for the main thread)
    if let Some((x, y, width, height, max)) = place {
        let on_screen = w.available_monitors().unwrap_or_default().iter().any(|m| {
            let (p, s) = (m.position(), m.size());
            x + 100 < p.x + s.width as i32 && x + width as i32 > p.x + 100 && y >= p.y - 10 && y + 60 < p.y + s.height as i32
        });
        if on_screen {
            // (First to its monitor: one with another scaling would change the size once more.)
            let _ = w.set_position(tauri::PhysicalPosition::new(x, y));
            let _ = w.set_size(tauri::PhysicalSize::new(width, height));
        }
        MAXIMIZE.store(max, Ordering::SeqCst);
    }
    watch_page(app, &w);
    let opener = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(2500));
        ui_ready(opener); // the page did not report: open anyway
    });
    Ok(())
}

/// The window was maximized before: again when it opens.
static MAXIMIZE: AtomicBool = AtomicBool::new(false);

/// CLIPTOOL_DEVTOOLS_PORT opens a local DevTools port for automated UI tests (only in builds with
/// the feature "dev"). All windows need the same.
fn browser_args() -> Option<String> {
    let port: u16 = util::test_env("CLIPTOOL_DEVTOOLS_PORT")?.parse().ok()?;
    Some(format!("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --remote-debugging-port={port}"))
}

/// If the browser behind the page ends (crash, driver reset), the window would stay empty: make a new one.
fn watch_page(app: &AppHandle, w: &tauri::WebviewWindow) {
    let (app, label) = (app.clone(), w.label().to_string());
    let _ = w.with_webview(move |wv| {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
        };
        let handler = webview2_com::ProcessFailedEventHandler::create(Box::new(move |_, args| {
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
            if let Some(a) = args {
                unsafe { a.ProcessFailedKind(&mut kind)? };
            }
            log::warn!("page of \"{label}\": browser process failed ({})", kind.0);
            if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
                let app = app.clone();
                // (Not from inside of its own event.)
                std::thread::spawn(move || page_failed(&app));
            }
            Ok(())
        }));
        unsafe {
            let mut token = 0;
            if let Ok(core) = wv.controller().CoreWebView2() {
                let _ = core.add_ProcessFailed(&handler, &mut token);
            }
        }
    });
}

fn page_failed(app: &AppHandle) {
    // At most once a minute: a browser that cannot start must not be started over and over.
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap();
        PAGE_BUSY.store(false, Ordering::SeqCst); // what it had to lose is lost
        if let Some(ago) = last.map(|t| t.elapsed()).filter(|a| *a < std::time::Duration::from_secs(60)) {
            let (app, made) = (app.clone(), WINDOWS.load(Ordering::SeqCst));
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(61).saturating_sub(ago));
                if WINDOWS.load(Ordering::SeqCst) == made {
                    page_failed(&app); // still that window
                }
            });
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    let h = app.clone();
    let _ = app.run_on_main_thread(move || {
        if WINDOW.load(Ordering::SeqCst) != THERE || QUITTING.load(Ordering::SeqCst) {
            return;
        }
        let Some(w) = h.get_webview_window("main") else { return };
        // (Minimized it stays away until someone wants it: a new window would come to the front.)
        SHOW_WHEN_READY.store(w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false), Ordering::SeqCst);
        remove_window(&w);
    });
}

/// (On the main thread.) The event that it is gone follows.
fn remove_window(w: &tauri::WebviewWindow) {
    if let (Ok(p), Ok(s)) = (w.outer_position(), w.inner_size()) {
        let max = w.is_maximized().unwrap_or(false);
        let mut place = PLACE.lock().unwrap();
        // (A minimized window is somewhere far outside.)
        if p.x > -30_000 && s.width > 200 && s.height > 200 {
            let old = *place;
            *place = match old {
                // The size to go back to is the one before it was maximized.
                Some((x, y, w, h, _)) if max => Some((x, y, w, h, true)),
                None if max => Some((p.x.max(0) + 60, p.y.max(0) + 60, 1280, 800, true)),
                _ => Some((p.x, p.y, s.width, s.height, max)),
            };
        }
    }
    WINDOW.store(GOING, Ordering::SeqCst);
    if let Err(e) = w.destroy() {
        log::warn!("window: {e}");
        WINDOW.store(THERE, Ordering::SeqCst);
    }
}

/// Every 2 s: a closed window goes after a while, and with it the browser.
fn rest_window(app: &AppHandle) {
    let in_game = util::GAME_RUNS.load(Ordering::SeqCst);
    let due = CLOSED.lock().unwrap().is_some_and(|t| t.elapsed() >= if in_game { REST_IN_GAME } else { REST_AFTER });
    if !due || WINDOW.load(Ordering::SeqCst) != THERE || PAGE_BUSY.load(Ordering::SeqCst) || SHOW_WHEN_READY.load(Ordering::SeqCst) {
        return;
    }
    let h = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(w) = h.get_webview_window("main") else { return };
        let still = WINDOW.load(Ordering::SeqCst) == THERE && !SHOW_WHEN_READY.load(Ordering::SeqCst) && !PAGE_BUSY.load(Ordering::SeqCst)
            && CLOSED.lock().unwrap().is_some() && !w.is_visible().unwrap_or(true);
        if still {
            remove_window(&w);
        }
    });
}

/// The page has something to lose (an unsaved change, a running export, an open dialog): its
/// window stays, also while it is closed.
#[tauri::command(async)]
fn page_busy(busy: bool) {
    PAGE_BUSY.store(busy, Ordering::SeqCst);
}

#[tauri::command(async)]
fn replay_playing() -> Option<replay::Play> {
    replay::playing()
}

/// Let the page of the main window work, or rest. WebView2 does not notice by itself that its window is minimized
/// or hidden: the page would go on drawing at the monitor's refresh rate and playing videos, next to the game.
/// A resting page still gets events; it just draws nothing and gives memory back.
fn page_active(app: &AppHandle, active: bool) {
    if PAGE_ACTIVE.swap(active, Ordering::SeqCst) == active {
        return;
    }
    let Some(w) = app.get_webview_window("main") else { return };
    let _ = w.with_webview(move |wv| {
        use wcore::Interface;
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
        };
        let level = if active { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL } else { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW };
        unsafe {
            let c = wv.controller();
            if let Err(e) = c.SetIsVisible(active) {
                log::warn!("page visibility: {e}");
            }
            // (Older WebView2 runtimes do not have this.)
            if let Ok(core) = c.CoreWebView2().and_then(|v| v.cast::<ICoreWebView2_19>()) {
                let _ = core.SetMemoryUsageTargetLevel(level);
            }
        }
    });
}

/// The page asks for this when its pictures do not get to the screen although its window is in front (seen rarely, after
/// it had rested for a while: WebView2 then draws once a second). Hidden and shown again, it draws as before.
#[tauri::command]
fn wake_page(app: AppHandle) {
    let Some(w) = app.get_webview_window("main") else { return };
    if !PAGE_ACTIVE.load(Ordering::SeqCst) {
        return;
    }
    log::warn!("the page did not draw, waking it");
    let _ = w.with_webview(|wv| unsafe {
        let c = wv.controller();
        let _ = c.SetIsVisible(false);
        let _ = c.SetIsVisible(true);
    });
}

/// The page works exactly while the window can be seen. The window events set this at once; `game_watch` asks again every
/// 2 s, because another program can show or hide the window without one.
fn sync_page(app: &AppHandle) {
    let Some(w) = app.get_webview_window("main").filter(|_| WINDOW.load(Ordering::SeqCst) == THERE) else { return };
    let visible = w.is_visible().unwrap_or(true);
    let seen = visible && !w.is_minimized().unwrap_or(false);
    let opening = SHOW_WHEN_READY.load(Ordering::SeqCst);
    page_active(app, seen || opening);
    // Minimized, and a game runs: the memory goes to the game, once. (A closed window goes altogether.)
    static TRIMMED: AtomicBool = AtomicBool::new(false);
    let give = visible && !seen && !opening && util::GAME_RUNS.load(Ordering::SeqCst);
    if give && !TRIMMED.swap(true, Ordering::SeqCst) {
        std::thread::spawn(util::trim_browser);
    } else if seen {
        TRIMMED.store(false, Ordering::SeqCst);
    }
    let mut closed = CLOSED.lock().unwrap();
    if visible || opening {
        *closed = None;
    } else if closed.is_none() {
        *closed = Some(std::time::Instant::now());
    }
}

/// The page has drawn its first picture: the window opens with it, not with an empty frame.
#[tauri::command(async)]
fn ui_ready(app: AppHandle) {
    // (show_window takes the mark back once the window is there. Until then nothing may put the page to rest.)
    if SHOW_WHEN_READY.load(Ordering::SeqCst) {
        show_window(&app);
    }
}

/// Color of the window before the page has drawn (the theme's own, so nothing flashes).
fn window_color(theme: &str) -> tauri::window::Color {
    let dark = || {
        winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
            .and_then(|k| k.get_value::<u32, _>("AppsUseLightTheme"))
            .map(|light| light == 0)
            .unwrap_or(true)
    };
    match theme {
        "light" => tauri::window::Color(0xee, 0xee, 0xf2, 0xff),
        "system" if !dark() => tauri::window::Color(0xee, 0xee, 0xf2, 0xff),
        "oled" => tauri::window::Color(0, 0, 0, 0xff),
        "nord" => tauri::window::Color(0x1d, 0x21, 0x29, 0xff),
        _ => tauri::window::Color(0x0b, 0x0b, 0x0e, 0xff),
    }
}

fn window_focused(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .map(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false))
        .unwrap_or(false)
}

/// In-app toast when the window is in front, Windows notification otherwise.
fn notify(app: &AppHandle, title: &str, body: &str) {
    if window_focused(app) {
        let _ = app.emit("toast", body.to_string());
    } else if state(app).cfg.lock().unwrap().windows_notices {
        let _ = app.notification().builder().title(title).body(body).show();
    }
}

/// Unless the message is on screen already: `in_game` in the box over the game (a second one from
/// Windows, perhaps with a sound of its own, would only be in the way).
fn notify_unless(app: &AppHandle, in_game: bool, title: &str, body: &str) {
    if !in_game || window_focused(app) {
        notify(app, title, body);
    }
}

fn allow_asset_dir(app: &AppHandle, dir: &Path) {
    if dir.as_os_str().is_empty() {
        return;
    }
    let _ = std::fs::create_dir_all(dir);
    let _ = app.asset_protocol_scope().allow_directory(dir, true);
}

fn set_status(app: &AppHandle, st: &str, msg: &str) {
    *state(app).status.lock().unwrap() = (st.to_string(), msg.to_string());
    let active = st == "running" || st == "starting";
    // (Not while holding the lock: set_text waits for the main thread, which may want the lock itself.)
    let item = state(app).tray_toggle.lock().unwrap().clone();
    if let Some(item) = item {
        let _ = item.set_text(if active { t("tray_stop") } else { t("tray_start") });
    }
    if let Some(tray) = app.tray_by_id("main") {
        let title = match st {
            "running" => t("tip_running"),
            "starting" => t("tip_starting"),
            "error" => t("tip_error"),
            _ => t("tip_off"),
        };
        let _ = tray.set_tooltip(Some(format!("ClipTool – {title}")));
    }
    let _ = app.emit("status", StatusPayload { state: st.into(), message: msg.into() });
    if st == "error" {
        // Said once: the game detection tries again for as long as the game runs.
        static SAID: Mutex<Option<(String, std::time::Instant)>> = Mutex::new(None);
        let mut said = SAID.lock().unwrap();
        let again = said.as_ref().is_some_and(|(m, at)| m == msg && at.elapsed() < std::time::Duration::from_secs(600));
        if !again {
            *said = Some((msg.to_string(), std::time::Instant::now()));
            drop(said);
            notify(app, t("err_title"), msg);
        }
    }
}

/// Re-label the tray menu after a language change.
fn refresh_tray_texts(app: &AppHandle) {
    let st = state(app);
    let items = st.tray_items.lock().unwrap().clone();
    for (item, key) in items.iter().zip(["tray_open", "tray_save", "tray_folder", "tray_quit"]) {
        let _ = item.set_text(t(key));
    }
    let (s, m) = st.status.lock().unwrap().clone();
    let msg = if s == "stopped" { t("status_off").to_string() } else { m };
    set_status(app, &s, &msg);
}

/// Window title bar theme for the "theme" setting (None = follow Windows).
fn theme_of(theme: &str) -> Option<tauri::Theme> {
    match theme {
        "light" => Some(tauri::Theme::Light),
        "system" => None,
        _ => Some(tauri::Theme::Dark),
    }
}

/// Since when the game has excluded its window from recordings (display::capture_blocked).
static BLOCKED: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// The last `secs` hold nothing: the game has been blocking the recording for longer.
fn blocked_for(secs: u32) -> bool {
    BLOCKED.lock().unwrap().is_some_and(|t| t.elapsed().as_secs() >= secs as u64)
}

/// Say at once when the game blocks being recorded: otherwise one notices it when a clip is missing.
fn watch_block(app: &AppHandle) {
    let st = state(app);
    let game = st.game.lock().unwrap().clone();
    let window = *st.recorder.current_window.lock().unwrap();
    let name = game.as_ref().map(|g| g.name.clone()).unwrap_or_default();
    let blocked = st.recorder.running()
        && game.is_some_and(|g| (window.is_none() || window == Some(g.hwnd)) && display::capture_blocked(g.hwnd));
    let was = {
        let mut b = BLOCKED.lock().unwrap();
        let was = b.is_some();
        if blocked != was {
            *b = blocked.then(std::time::Instant::now);
        }
        was
    };
    if blocked == was {
        return;
    }
    let cfg = st.cfg.lock().unwrap().clone();
    if blocked {
        log::warn!("{name} excludes its window from recordings");
        if cfg.overlay {
            overlay::show(t("blocked_overlay"), game_window(app));
        }
        if cfg.sound_feedback {
            sound::play(Sound::Failed, cfg.sound_volume);
        }
        notify(app, t("blocked_title"), &tf("blocked_text", &[("game", &name)]));
    } else if st.recorder.running() && st.game.lock().unwrap().as_ref().is_some_and(|g| display::window_alive(g.hwnd)) {
        log::info!("the game can be recorded again");
        if cfg.overlay {
            overlay::show(t("unblocked_overlay"), game_window(app));
        }
    }
    let (s, m) = st.status.lock().unwrap().clone();
    let _ = app.emit("status", StatusPayload { state: s, message: m });
}

/// A failed start is tried again after so many seconds (longer and longer), not with every look.
const RETRY: [u64; 4] = [10, 30, 60, 300];

/// Another window of the same game (a dialog, a launcher screen) does not take the place of the one
/// that is recorded, as long as that one is there and not smaller.
fn stays(recorded: isize, new: isize) -> bool {
    if recorded == new {
        return true;
    }
    let area = |h: isize| display::window_size(h).map_or(0, |(w, h)| w as u64 * h as u64);
    display::window_alive(recorded) && display::visible(recorded) && !display::minimized(recorded) && area(recorded) >= area(new)
}

/// How many threads look after the end of a game (see game_watch): whether the recording ends with the next
/// game is not settled yet.
static ENDING: AtomicU32 = AtomicU32::new(0);

/// Takes that back, whatever happens.
struct Ended;

impl Drop for Ended {
    fn drop(&mut self) {
        ENDING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Every 2 s: look for a game in the foreground. A new game starts the recording on its
/// monitor; when the game process ends, a recording started this way stops again.
/// If the user stops the recording while a game runs, it is not restarted for that game.
fn game_watch(app: AppHandle) {
    /// One more with every game that is detected: the end of a game does not decide for one that came after it.
    static GAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    // The game that another one has taken over from while it still runs.
    let mut before = None::<u32>;
    // Another program in front while the game still runs: (its process, how often in a row).
    let mut other = (0u32, 0u32);
    // Starts that failed for this game, and when the last one did.
    let (mut failed, mut failed_at) = (0usize, None::<std::time::Instant>);
    let mut known_error = false; // it is from before the last start
    let mut by_hand = false; // a recording ran that the game did not start: it does not end with the game
    let mut ok_since = None::<std::time::Instant>;
    loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        watch_block(&app);
        let h = app.clone();
        let _ = app.run_on_main_thread(move || sync_page(&h));
        rest_window(&app);
        let st = state(&app);
        let cfg = st.cfg.lock().unwrap().clone();
        let known = st.game.lock().unwrap().clone();
        let mut found = games::foreground_game();
        // A program that only looks like a game (a launcher, an overlay, a fullscreen tool) must not take
        // over in passing: the buffer would be lost. The game's own end is noticed at once.
        match (&found, &known) {
            (Some(g), Some(k)) if g.pid != k.pid => {
                other = if other.0 == g.pid { (g.pid, other.1 + 1) } else { (g.pid, 1) };
                // (One that ended: first its end, the new game with the next look. Back to the one from before:
                // at once.)
                if (other.1 < 6 && before != Some(g.pid)) || !games::process_alive(k.pid) {
                    found = None;
                } else {
                    before = if before == Some(g.pid) { None } else { before.filter(|p| games::process_alive(*p)).or(Some(k.pid)) };
                }
            }
            _ => other = (0, 0),
        }
        match (found, known) {
            (Some(mut g), prev) => {
                if let Some(p) = prev.as_ref().filter(|p| p.pid == g.pid && stays(p.hwnd, g.hwnd)) {
                    g.hwnd = p.hwnd;
                }
                let new = prev.as_ref().map(|p| p.pid) != Some(g.pid);
                // First of all: nothing may start work in the background from now on.
                *st.game.lock().unwrap() = Some(g.clone());
                util::GAME_RUNS.store(true, Ordering::SeqCst);
                BACKGROUND_STOP.store(true, Ordering::SeqCst);
                util::calm_background(); // (exports that run already)
                if new {
                    GAMES.fetch_add(1, Ordering::SeqCst);
                    log::info!("game detected: {} (pid {})", g.name, g.pid);
                    *st.game_since.lock().unwrap() = Some((g.name.clone(), chrono::Local::now().timestamp()));
                    *st.recorder.game_name.lock().unwrap() = Some(g.name.clone());
                    *st.recorder.game_pid.lock().unwrap() = Some(g.pid);
                    st.recorder.forget_failures();
                    (failed, failed_at, ok_since) = (0, None, None);
                    (known_error, by_hand) = (true, false);
                    let _ = app.emit("game", g.name.clone());
                    let suppressed = *st.suppress_pid.lock().unwrap() == Some(g.pid);
                    let will_run = st.recorder.running() || (cfg.auto_game && !suppressed);
                    if cfg.session_auto && will_run && st.recorder.session_info().is_none() {
                        begin_session(app.clone(), true);
                    }
                }
                *st.recorder.window_override.lock().unwrap() = Some(g.hwnd);
                let monitor = if cfg.monitor_auto { display::output_for_window(g.hwnd) } else { None };
                if monitor.is_some() {
                    *st.recorder.monitor_override.lock().unwrap() = monitor;
                }
                let status = st.status.lock().unwrap().0.clone();
                let starting = status == "starting";
                let running = st.recorder.running();
                // How it went since the last look.
                if running {
                    (failed_at, known_error) = (None, false);
                    by_hand |= !st.auto_started.load(Ordering::SeqCst) && ENDING.load(Ordering::SeqCst) == 0;
                    if ok_since.get_or_insert_with(std::time::Instant::now).elapsed() > std::time::Duration::from_secs(60) {
                        failed = 0;
                    }
                } else if !starting {
                    ok_since = None;
                    if status == "error" && !known_error {
                        known_error = true;
                        failed_at = Some(std::time::Instant::now());
                        failed += 1;
                    }
                }
                let wait = std::time::Duration::from_secs(RETRY[failed.clamp(1, RETRY.len()) - 1]);
                let due = failed_at.is_none_or(|t| t.elapsed() >= wait);
                let suppressed = *st.suppress_pid.lock().unwrap() == Some(g.pid);
                let ending = QUITTING.load(Ordering::SeqCst) || st.updating.load(Ordering::SeqCst); // a session is being finished
                if cfg.auto_game && !suppressed && !running && !starting && !ending {
                    if due {
                        if !by_hand {
                            st.auto_started.store(true, Ordering::SeqCst);
                        }
                        if failed == 0 {
                            notify(&app, "ClipTool", &tf("game_started", &[("game", &g.name)]));
                        }
                        failed_at = None;
                        known_error = false;
                        start_recording(&app);
                    }
                } else if running && !starting && {
                    // Record the game window itself, or follow the game to its monitor. (An HDR screen is
                    // recorded as a whole.)
                    let window_ok = cfg.capture_window && display::window_capture_works() && display::window_alive(g.hwnd)
                        && *st.recorder.window_failed.lock().unwrap() != Some(g.hwnd)
                        && !st.recorder.hdr_active.load(Ordering::SeqCst);
                    // With the game's sound only: that of this game.
                    let other_sound = audio::app_sound(&cfg) && *st.recorder.current_pid.lock().unwrap() != Some(g.pid);
                    other_sound || if window_ok {
                        *st.recorder.current_window.lock().unwrap() != Some(g.hwnd)
                    } else {
                        cfg.monitor_auto && monitor.is_some() && *st.recorder.current_monitor.lock().unwrap() != monitor
                    }
                } {
                    log::info!("game window or monitor changed, restarting recording");
                    set_status(&app, "starting", t("status_restarting"));
                    let rec = st.recorder.clone();
                    std::thread::spawn(move || {
                        rec.restart();
                    });
                }
            }
            (None, Some(prev)) => {
                if games::process_alive(prev.pid) {
                    continue; // alt-tabbed out, the game still runs
                }
                log::info!("game closed: {}", prev.name);
                // What was about to become a clip: before the recording ends.
                events::flush(true);
                if let Some((name, since)) = st.game_since.lock().unwrap().take() {
                    *st.last_session.lock().unwrap() = Some((name.clone(), since));
                    if cfg.session_recap {
                        recap_after_game(&app, name, since);
                    }
                }
                *st.game.lock().unwrap() = None;
                util::GAME_RUNS.store(false, Ordering::SeqCst);
                BACKGROUND_STOP.store(false, Ordering::SeqCst);
                *st.recorder.game_pid.lock().unwrap() = None;
                *st.recorder.monitor_override.lock().unwrap() = None;
                *st.recorder.window_override.lock().unwrap() = None;
                *st.suppress_pid.lock().unwrap() = None;
                let session = st.session_auto.swap(false, Ordering::SeqCst);
                before = None;
                ENDING.fetch_add(1, Ordering::SeqCst);
                let auto = st.auto_started.swap(false, Ordering::SeqCst);
                let ended = GAMES.load(Ordering::SeqCst);
                let h = app.clone();
                std::thread::spawn(move || {
                    let _ended = Ended;
                    let st = state(&h);
                    // A clip that is being saved needs the buffer, and the name of the game. (It is counted before its
                    // thread starts; the moment is for one that a hotkey or the auto clips start at the same time.)
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    st.recorder.wait_saved(std::time::Duration::from_secs(20));
                    let next = st.game.lock().unwrap().is_some();
                    // A game detected since this one ended (meanwhile game_watch went on) got a session of its own if this
                    // one's was over by then: that one is not this game's to end.
                    let theirs = GAMES.load(Ordering::SeqCst) != ended && st.session_auto.load(Ordering::SeqCst);
                    if session && !theirs && st.recorder.session_info().is_some() {
                        st.recorder.stop_session();
                        let _ = h.emit("session", false);
                        // (Also for a game detected after the look above: it saw this session still on and began none.)
                        let next = next || (GAMES.load(Ordering::SeqCst) != ended && st.game.lock().unwrap().is_some());
                        if next && st.cfg.lock().unwrap().session_auto {
                            begin_session(h.clone(), true); // a session of its own for the next game
                        }
                    }
                    // (The next game is there already: the recording goes on for that one. Also if it was detected only
                    // just now, after the look above: then its recording would be stopped under it.)
                    let next = next || (GAMES.load(Ordering::SeqCst) != ended && st.game.lock().unwrap().is_some());
                    if !next {
                        *st.recorder.game_name.lock().unwrap() = None;
                    }
                    let active = st.recorder.running() || st.status.lock().unwrap().0 == "starting";
                    if auto && next {
                        if active {
                            st.auto_started.store(true, Ordering::SeqCst);
                        }
                    } else if auto {
                        if active {
                            notify(&h, "ClipTool", &tf("game_ended", &[("game", &prev.name)]));
                        }
                        st.recorder.stop(); // (also a start that is under way, or one that is tried again later)
                    }
                });
                let _ = app.emit("game", "");
            }
            (None, None) => {}
        }
    }
}

/// Look on GitHub for a newer release and remember it. Returns the new version, if any.
fn check_and_store(app: &AppHandle) -> Result<Option<String>, updater::CheckFailed> {
    let st = state(app);
    let info = match updater::check() {
        Ok(Some(info)) => info,
        Ok(None) => {
            // One found before is not to be installed any more (taken back, or no longer the newest).
            if !st.updating.load(Ordering::SeqCst) && st.update.lock().unwrap().take().is_some() {
                log::info!("update: no newer release any more");
                let _ = app.emit("update", "");
            }
            return Ok(None);
        }
        Err(e) => {
            log::warn!("update check failed: {}", e.error);
            return Err(e);
        }
    };
    let version = info.version.clone();
    let is_new = st.update.lock().unwrap().as_ref().map(|u| u.version != version).unwrap_or(true);
    *st.update.lock().unwrap() = Some(info);
    if is_new {
        log::info!("update available: {version}");
        // The app asks before installing (dialog in the window, see ui/app.js).
        let _ = app.emit("update", version.clone());
        if !window_focused(app) {
            notify(app, t("update_title"), &tf("update_available", &[("v", &version)]));
        }
    }
    Ok(Some(version))
}

/// Download the known update, verify it, start the installer and quit. The installer
/// replaces the app and starts the new version.
fn update_flow(app: AppHandle) {
    let st = state(&app);
    let Some(info) = st.update.lock().unwrap().clone() else { return };
    if st.updating.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = app.emit("update-progress", 0u32);
    std::thread::spawn(move || {
        let st = state(&app);
        let progress_app = app.clone();
        let mut last = u32::MAX;
        let result = updater::download(&info, move |done, total| {
            let pct = if total > 0 { (done * 100 / total) as u32 } else { 0 };
            if pct != last {
                last = pct;
                let _ = progress_app.emit("update-progress", pct);
            }
        });
        let fail = |e: String| {
            log::error!("update failed: {e}");
            st.updating.store(false, Ordering::SeqCst);
            notify(&app, t("update_title"), &tf("update_failed", &[("e", &e)]));
            let _ = app.emit("update-failed", e);
        };
        match result {
            Ok(setup) if util::test_env("CLIPTOOL_UPDATE_DRYRUN").is_some() => {
                // Test mode: everything except starting the installer.
                log::info!("update dry run, not starting {}", setup.path.display());
                st.updating.store(false, Ordering::SeqCst);
                let _ = app.emit("update-done", setup.path.to_string_lossy().into_owned());
            }
            Ok(setup) => {
                notify(&app, t("update_title"), &tf("updating", &[("v", &info.version)]));
                let recording = st.recorder.running();
                {
                    let _turn = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
                    st.hotkeys.lock().unwrap().clear();
                }
                events::flush(true);
                std::thread::sleep(std::time::Duration::from_millis(200));
                st.recorder.wait_saved(std::time::Duration::from_secs(20));
                st.recorder.stop();
                recorder::wait_finishing(std::time::Duration::from_secs(120)); // a session file would be cut off
                match updater::launch_installer(setup).and_then(|mut i| i.wait_started()) {
                    Ok(()) => {
                        std::thread::sleep(std::time::Duration::from_millis(800));
                        Recorder::clean_buffer();
                        app.exit(0);
                    }
                    // It did not start, or nobody allowed it: everything goes on as before.
                    Err(e) => {
                        {
                            let _turn = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
                            register_hotkey(&app, true);
                        }
                        if recording {
                            start_recording(&app);
                        }
                        fail(e);
                    }
                }
            }
            Err(e) => fail(e),
        }
    });
}

/// Files nobody needs any more: what a run that was cut off left behind, and what belonged to clips
/// that are gone.
fn tidy(app: &AppHandle) {
    let st = state(app);
    if st.updating.load(Ordering::SeqCst) {
        return;
    }
    watermark::clean_stale();
    let temp = std::env::temp_dir();
    let day = std::time::Duration::from_secs(86_400);
    let older = |p: &Path, than: std::time::Duration| {
        p.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a > than)
    };
    // (The installer of an update may still run for a moment: then it stays until the next time.)
    let _ = std::fs::remove_dir_all(temp.join("ClipTool-Update"));
    for e in std::fs::read_dir(temp.join("ClipTool-Replay")).into_iter().flatten().flatten() {
        if older(&e.path(), std::time::Duration::from_secs(3600)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    // What was being made when a run was cut off: previews, stickers and sounds, the speech model.
    for (dir, part) in [(config::thumb_dir(), ""), (config::assets_dir().join("stickers"), ""), (config::assets_dir().join("sfx"), ""),
                        (config::local_dir().join("models"), ".part")] {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let unfinished = if part.is_empty() { name.starts_with('.') } else { name.ends_with(part) };
            if unfinished && older(&e.path(), day) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    // (Grammar files that the voice command of older versions left behind.)
    for e in std::fs::read_dir(&temp).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with("cliptool-voice-") && name.ends_with(".grxml") && older(&e.path(), day) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    // Previews, performance data and phone versions of clips that are gone. Not if the clip folder is
    // empty or missing: it may be on a drive that is not there right now.
    let root = clip_root(app);
    let files = library::files(&root);
    if files.is_empty() {
        return;
    }
    let thumbs: std::collections::HashSet<String> = files.iter().filter_map(|f| file_key(&f.0)).collect();
    let gone = |dir: PathBuf, age: std::time::Duration, known: &dyn Fn(&str) -> bool| {
        let (mut n, mut bytes) = (0, 0);
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            let stem = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let ours = stem.len() == 32 && stem.bytes().all(|b| b.is_ascii_hexdigit());
            if ours && !known(&stem) && older(&p, age) {
                let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                if std::fs::remove_file(&p).is_ok() {
                    n += 1;
                    bytes += size;
                }
            }
        }
        (n, bytes)
    };
    let (a, b) = gone(config::thumb_dir(), day, &|s| thumbs.contains(s));
    // (Not the performance data: it cannot be made again, and the clips may just be in another folder.)
    let phone: std::collections::HashSet<String> = files.iter().filter_map(|f| mobile::key(&f.0)).collect();
    let (e, f) = gone(mobile::cache_dir(), day, &|s| phone.contains(s));
    if a + e > 0 {
        log::info!("tidied up: {} files of clips that are gone, {} MB", a + e, (b + f) / 1_000_000);
    }
}

/// Check at start (after 15 s) and every 6 hours; after a check that failed again soon (see `updater::next_look`).
/// Nothing is installed without the user's OK: a found update shows a dialog and a box in the window.
fn update_watch(app: AppHandle) {
    std::thread::sleep(std::time::Duration::from_secs(15));
    let started = std::time::Instant::now();
    // When to look for an update next (at once), and how many looks failed in a row.
    let (mut next_check, mut failed) = (std::time::Instant::now(), 0u32);
    let mut last_cleanup: Option<std::time::Instant> = None;
    loop {
        let st = state(&app);
        let cfg = st.cfg.lock().unwrap().clone();
        // The best-of re-encodes for a minute or two: not right at start, not while a game runs.
        if cfg.bestof_weekly && started.elapsed() >= std::time::Duration::from_secs(105) && quiet(&app) {
            util::stoppable(&BACKGROUND_STOP, || weekly_bestof(&app));
        }
        if cfg.update_check && !util::is_packaged() && std::time::Instant::now() >= next_check {
            let wait = match check_and_store(&app) {
                Ok(_) => {
                    failed = 0;
                    None
                }
                Err(e) => {
                    failed = failed.saturating_add(1);
                    e.wait
                }
            };
            let pause = updater::next_look(failed, wait);
            if failed > 0 {
                log::info!("update: next look in {} min", pause.as_secs().div_ceil(60));
            }
            next_check = std::time::Instant::now() + pause;
        }
        if quiet(&app) && started.elapsed() >= std::time::Duration::from_secs(105) && last_cleanup.map_or(true, |c| c.elapsed() >= std::time::Duration::from_secs(6 * 3600)) {
            last_cleanup = Some(std::time::Instant::now());
            if library::cleanup(&cfg).0 > 0 {
                let _ = app.emit("clips-changed", ());
            }
            tidy(&app);
        }
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

#[tauri::command]
async fn check_update(app: AppHandle) -> Result<Option<String>, String> {
    if util::is_packaged() {
        return Ok(None); // the Microsoft Store updates this version
    }
    tauri::async_runtime::spawn_blocking(move || check_and_store(&app).map_err(|e| e.error))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
fn install_update(app: AppHandle) {
    update_flow(app);
}

/// The page is asking for a key: no hotkey works meanwhile.
static CAPTURING: AtomicBool = AtomicBool::new(false);
/// Changes of the hotkeys and the settings take turns.
static SETTINGS: Mutex<()> = Mutex::new(());

/// The hotkeys work again, whatever the page is doing.
fn end_capture(app: &AppHandle) {
    if CAPTURING.swap(false, Ordering::SeqCst) {
        let app = app.clone();
        std::thread::spawn(move || {
            let _turn = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
            // (The page may have asked for the next key meanwhile.)
            if !CAPTURING.load(Ordering::SeqCst) {
                register_hotkey(&app, true);
            }
        });
    }
}

/// Register the hotkeys: clip, long clip, screenshot, marker, replay, session, stream. One that works already, with
/// the same key for the same action, stays as it is; the others (new, changed, or that did not work so far) are
/// registered anew. `tell`: a notification says which one does not work, unless that is known already. (Not after
/// "Apply": the settings page says it itself.)
fn register_hotkey(app: &AppHandle, tell: bool) {
    if QUITTING.load(Ordering::SeqCst) {
        return; // (quit has taken them for good)
    }
    let st = state(app);
    let cfg = st.cfg.lock().unwrap().clone();
    let (a, b, c, d) = (app.clone(), app.clone(), app.clone(), app.clone());
    let (e, f, g) = (app.clone(), app.clone(), app.clone());
    let long = cfg.clip_seconds_long;
    let list: Vec<(&String, Box<dyn Fn() + Send + Sync>)> = vec![
        (&cfg.hotkey, Box::new(move || save_clip_flow(a.clone(), None, None))),
        (&cfg.hotkey_long, Box::new(move || save_clip_flow(b.clone(), Some(long), None))),
        (&cfg.hotkey_screenshot, Box::new(move || screenshot_flow(c.clone()))),
        (&cfg.hotkey_marker, Box::new(move || marker_flow(d.clone()))),
        (&cfg.hotkey_replay, Box::new(move || replay_flow(e.clone()))),
        (&cfg.hotkey_session, Box::new(move || session_toggle_flow(&f))),
        (&cfg.hotkey_stream, Box::new(move || stream_toggle_flow(&g))),
    ];
    // What each one is for: the action (its place in the list), its key, and the length of the long clip.
    let wanted: Vec<(String, &String, Box<dyn Fn() + Send + Sync>)> = list.into_iter().enumerate()
        .filter(|(_, (combo, _))| !combo.trim().is_empty())
        .map(|(i, (combo, callback))| (format!("{i} {combo} {}", if i == 1 { long } else { 0 }), combo, callback))
        .collect();
    // The old ones go first: the key of one may be the new key of another.
    let old: Vec<(String, hotkey::HotkeyListener)> = {
        let mut keys = st.hotkeys.lock().unwrap();
        let (keep, old) = std::mem::take(&mut *keys).into_iter().partition(|(id, _)| wanted.iter().any(|(w, _, _)| w == id));
        *keys = keep;
        old
    };
    drop(old); // (unregistered, outside of the lock)
    let mut errors = Vec::new();
    for (id, combo, callback) in wanted {
        if st.hotkeys.lock().unwrap().iter().any(|(k, _)| *k == id) {
            continue;
        }
        match hotkey::HotkeyListener::start(combo, callback) {
            Ok(l) => st.hotkeys.lock().unwrap().push((id, l)),
            Err(e) => {
                log::warn!("{e}");
                errors.push(e);
            }
        }
    }
    let msg = (!errors.is_empty()).then(|| errors.join(" "));
    let known = std::mem::replace(&mut *st.hotkey_error.lock().unwrap(), msg.clone()) == msg;
    if let Some(msg) = msg.filter(|_| tell && !known) {
        notify(app, t("hotkey_taken_title"), &format!("{msg} {}", t("hotkey_choose")));
    }
}

fn game_window(app: &AppHandle) -> Option<isize> {
    state(app).game.lock().unwrap().as_ref().map(|g| g.hwnd)
}

fn screenshot_flow(app: AppHandle) {
    std::thread::spawn(move || {
        let st = state(&app);
        let cfg = st.cfg.lock().unwrap().clone();
        let res = st.recorder.screenshot();
        if cfg.sound_feedback {
            sound::play(if res.is_ok() { Sound::Tick } else { Sound::Failed }, cfg.sound_volume);
        }
        match &res {
            Ok(p) => {
                if cfg.overlay {
                    overlay::show(t("overlay_shot"), game_window(&app));
                }
                notify_unless(&app, cfg.overlay, t("overlay_shot"), &p.file_name().unwrap_or_default().to_string_lossy());
            }
            Err(e) => notify(&app, t("save_failed_title"), e),
        }
        let _ = app.emit("clip-saved", ClipSaved {
            path: res.as_ref().ok().map(|p| p.to_string_lossy().into_owned()),
            error: res.err(),
        });
    });
}

/// Mark the moment for the next clip (marker hotkey).
fn marker_flow(app: AppHandle) {
    std::thread::spawn(move || {
        let st = state(&app);
        let cfg = st.cfg.lock().unwrap().clone();
        let res = st.recorder.add_marker();
        if cfg.sound_feedback {
            sound::play(if res.is_ok() { Sound::Tick } else { Sound::Failed }, cfg.sound_volume);
        }
        match res {
            Ok(()) => {
                if cfg.overlay {
                    overlay::show(t("marker_set"), game_window(&app));
                }
                let _ = app.emit("toast", t("marker_set").to_string());
            }
            Err(e) => notify(&app, t("marker_title"), &e),
        }
    });
}

/// Instant replay hotkey: the last seconds play in a small box over the game; pressed again,
/// the box goes away.
fn replay_flow(app: AppHandle) {
    if replay::shown() {
        replay::hide(&app);
        return;
    }
    std::thread::spawn(move || {
        let st = state(&app);
        let cfg = st.cfg.lock().unwrap().clone();
        if !st.recorder.running() {
            notify(&app, t("no_clip_title"), t("no_clip"));
            return;
        }
        if !replay::begin() {
            return; // pressed again while it is being saved
        }
        // The window is made meanwhile: it is there when the video is.
        let maker = std::thread::spawn({
            let app = app.clone();
            move || replay::prepare(&app, browser_args())
        });
        let secs = cfg.replay_seconds.clamp(5, 30);
        let saved = st.recorder.save_temp(secs);
        if !matches!(maker.join(), Ok(Ok(()))) {
            log::warn!("replay window could not be made");
        }
        // `done` only once the replay is shown (or hidden): until then the timer of an older replay must not remove
        // the window that was just made for this one.
        match saved {
            Ok(p) => {
                let dur = st.recorder.ensure_ffmpeg().ok().and_then(|f| media::probe_duration(&f, &p)).unwrap_or(secs as f64);
                let game = st.recorder.game_name.lock().unwrap().clone();
                let title = match game {
                    Some(g) => format!("{} · {g}", t("replay_title")),
                    None => t("replay_title").to_string(),
                };
                replay::show(&app, &p, dur, &title, game_window(&app));
                replay::done();
            }
            Err(e) => {
                replay::hide(&app);
                replay::done();
                notify(&app, t("replay_title"), &e)
            }
        }
    });
}

/// Session button / hotkey: start recording the whole session (the buffer starts first if it
/// is off) or stop it (the file is finished in the background, see RecEvent::SessionSaved).
fn session_toggle_flow(app: &AppHandle) {
    let st = state(app);
    if st.recorder.session_info().is_some() {
        st.session_auto.store(false, Ordering::SeqCst);
        st.recorder.stop_session();
        let _ = app.emit("session", false);
        notify(app, t("session_title"), t("session_stopping"));
        return;
    }
    begin_session(app.clone(), false);
}

/// Start the session once the recording runs (starting it if needed). `auto`: started by game
/// detection, so it ends with the game.
fn begin_session(app: AppHandle, auto: bool) {
    std::thread::spawn(move || {
        let st = state(&app);
        if !st.recorder.running() {
            // Game detection starts the recording itself (if the settings say so).
            if !auto && st.status.lock().unwrap().0 != "starting" {
                start_recording(&app);
            }
            let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while !st.recorder.running() && std::time::Instant::now() < until {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        }
        // (The game may have ended meanwhile.)
        if st.recorder.session_info().is_some() || (auto && st.game.lock().unwrap().is_none()) {
            return;
        }
        match st.recorder.start_session() {
            Ok(()) => {
                st.session_auto.store(auto, Ordering::SeqCst);
                let in_game = st.cfg.lock().unwrap().overlay;
                if in_game {
                    overlay::show(t("session_started"), game_window(&app));
                }
                notify_unless(&app, in_game, t("session_title"), t("session_started"));
                let _ = app.emit("session", true);
            }
            Err(e) => notify(&app, t("session_title"), &e),
        }
    });
}

/// Highest bitrate (kbit/s), picture height and frame rate of the stream. YouTube takes up to about
/// 50 Mbit/s, Twitch far less; a server of one's own takes what it can.
fn stream_limits(service: &str) -> (u32, u32, u32) {
    if service == "custom" { (500_000, 2160, 240) } else { (50_000, 1440, 60) }
}

/// RTMP address of the stream settings.
fn stream_target(cfg: &Config) -> Result<recorder::StreamTarget, String> {
    let key = config::opened(&cfg.stream_key);
    let server = match cfg.stream_service.as_str() {
        "youtube" => "rtmp://a.rtmp.youtube.com/live2".to_string(),
        "custom" => cfg.stream_server.trim().trim_end_matches('/').to_string(),
        _ => "rtmp://live.twitch.tv/app".to_string(),
    };
    // No characters that mean something to ffmpeg's tee output ("|", "[", "]") or to the shell.
    let clean = |s: &str| s.chars().all(|c| c.is_ascii_graphic() && !"|[]\"'\\<>".contains(c));
    let server_ok = (server.starts_with("rtmp://") || server.starts_with("rtmps://")) && server.len() > 9 && clean(&server);
    if !server_ok {
        return Err(t("stream_bad_server").into());
    }
    if key.is_empty() && cfg.stream_service != "custom" {
        return Err(t("stream_no_key").into());
    }
    if !clean(key) {
        return Err(t("stream_bad_key").into());
    }
    let url = if key.is_empty() { server } else { format!("{server}/{key}") };
    let (max_kbps, max_height, max_fps) = stream_limits(&cfg.stream_service);
    let height = cfg.stream_height.min(max_height);
    let height = [480, 720, 900, 1080, 1440, 2160].into_iter().find(|h| *h == height).unwrap_or(1080);
    let fps = [30, 60, 120, 144, 165, 240].into_iter().find(|f| *f >= cfg.stream_fps).unwrap_or(240).min(max_fps);
    Ok(recorder::StreamTarget { url, bitrate_k: cfg.stream_bitrate_kbps.clamp(1000, max_kbps), height, fps })
}

/// Go live / end the stream. The recording (re)starts for it; clips keep working while live.
fn stream_toggle_flow(app: &AppHandle) {
    let st = state(app);
    let starting = st.status.lock().unwrap().0 == "starting";
    if st.recorder.streaming() {
        let rec = st.recorder.clone();
        if rec.running() {
            set_status(app, "starting", t("status_restarting"));
        }
        chat::stop();
        std::thread::spawn(move || rec.set_stream(None));
        let _ = app.emit("stream", false);
        notify(app, t("stream_title"), t("stream_ended"));
        return;
    }
    let cfg = st.cfg.lock().unwrap().clone();
    let target = match stream_target(&cfg) {
        Ok(t) => t,
        Err(e) => {
            notify(app, t("stream_title"), &e);
            let _ = app.emit("stream-error", e);
            return;
        }
    };
    let rec = st.recorder.clone();
    let running = rec.running();
    rec.note_stream(target.clone()); // (the chat, started below, ends without a stream)
    set_status(app, "starting", t("status_restarting"));
    std::thread::spawn(move || {
        rec.set_stream(Some(target)); // restarts a running recording with the stream
        if !running {
            if starting {
                // A start is under way and may have missed the stream: restart once it runs.
                let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
                while !rec.running() && std::time::Instant::now() < until {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                if rec.running() && rec.stream_seconds().is_none() {
                    rec.restart();
                }
            } else {
                rec.start();
            }
        }
    });
    start_chat(app, &cfg);
    let _ = app.emit("stream", true);
    notify(app, t("stream_title"), t("stream_live"));
}

/// Twitch chat and alerts for the stream overlay, while the stream runs.
fn start_chat(app: &AppHandle, cfg: &Config) {
    let rec = state(app).recorder.clone();
    chat::start(cfg, Arc::new(move || rec.streaming()));
}

/// Session results and stream errors from the recorder.
fn recorder_event(app: &AppHandle, e: recorder::RecEvent) {
    match e {
        recorder::RecEvent::SessionSaved(p) => {
            let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            notify(app, t("session_title"), &tf("session_saved", &[("name", &name)]));
            push_clip(app, &p, "push_session", false);
            let _ = app.emit("clip-saved", ClipSaved { path: Some(p.to_string_lossy().into_owned()), error: None });
        }
        recorder::RecEvent::SessionFailed(e) => {
            notify(app, t("session_title"), &tf("session_failed", &[("e", &e)]));
            let _ = app.emit("session", false);
        }
        // A part of a session that goes on: the list shows it, the user hears of the session when it ends. (A part that
        // could not be made into an MP4 is kept as it is, and said once; the session goes on.)
        recorder::RecEvent::SessionPart(Ok(_)) => {
            let _ = app.emit("clips-changed", ());
        }
        recorder::RecEvent::SessionPart(Err(e)) => {
            if !e.is_empty() {
                notify(app, t("session_title"), &tf("session_failed", &[("e", &e)]));
            }
            let _ = app.emit("clips-changed", ());
        }
        recorder::RecEvent::SessionEnded(why) => {
            notify(app, t("session_title"), &tf("session_ended", &[("e", &why)]));
            let _ = app.emit("session", false);
        }
        recorder::RecEvent::SessionRaw { path, need } => {
            let gb = need.div_ceil(1_000_000_000).to_string();
            notify(app, t("session_title"), &tf("session_raw", &[("gb", &gb), ("path", &path.to_string_lossy())]));
        }
        recorder::RecEvent::OtherFolder(p) => {
            notify(app, t("saved_title"), &tf("folder_fallback", &[("d", &p.to_string_lossy())]));
        }
        recorder::RecEvent::StreamFailed(e) => {
            notify(app, t("stream_title"), &tf("stream_failed", &[("e", &e)]));
            let _ = app.emit("stream-error", e);
        }
        recorder::RecEvent::CpuEncoder { wanted, fps, driver } => {
            // (As many pictures as set: nothing to say about them.)
            let fewer = fps < wanted;
            let (fps, want) = (fps.to_string(), wanted.to_string());
            let text = match (driver, fewer) {
                (Some(d), true) => tf("cpu_encoder_driver", &[("fps", &fps), ("want", &want), ("driver", &d)]),
                (Some(d), false) => tf("cpu_encoder_driver_same", &[("driver", &d)]),
                (None, true) => tf("cpu_encoder", &[("fps", &fps), ("want", &want)]),
                (None, false) => t("cpu_encoder_same").to_string(),
            };
            notify(app, t("cpu_encoder_title"), &text);
        }
        recorder::RecEvent::EncoderFallback { wanted, used } => {
            notify(app, t("encoder_fallback_title"), &tf("encoder_fallback", &[("wanted", &wanted), ("used", &used)]));
        }
    }
}

/// The page of the Windows settings with the switch for the microphone.
const MIC_SETTINGS: &str = "ms-settings:privacy-microphone";

/// After the button "Allow" Windows often shows no question at all: it answers at once, and its setting still says
/// "ask" (or "denied"). Then the user gets the page of the Windows settings with the switch. Not after a question that
/// stood for minutes: the user has seen that one.
fn open_settings_after(by_user: bool, allowed: bool, asked: std::time::Instant) -> bool {
    by_user && !allowed && asked.elapsed() < std::time::Duration::from_secs(120)
}

/// Store version, while Windows has not asked yet whether ClipTool may use the microphone: let Windows ask
/// now. Only from the thread with the windows does Windows show its question (see `proc_audio::ask_for_mic`).
/// Once allowed, the recording opens the microphone within 20 s.
/// `by_user`: the button on the page. It asks even while an earlier question has no answer yet (it may not have
/// been shown); otherwise one question at a time. If it is not allowed afterwards, the Windows settings open
/// (see `open_settings_after`).
fn ask_mic(app: &AppHandle, by_user: bool) {
    static OPEN: AtomicUsize = AtomicUsize::new(0); // questions without an answer
    if mic::access() != mic::Access::Ask {
        return;
    }
    if OPEN.fetch_add(1, Ordering::SeqCst) > 0 && !by_user {
        OPEN.fetch_sub(1, Ordering::SeqCst);
        return;
    }
    let queued = app.run_on_main_thread(move || {
        log::info!("mic: Windows is to ask whether ClipTool may use the microphone");
        let since = std::time::Instant::now();
        let asked = proc_audio::ask_for_mic(std::time::Duration::from_secs(300), move |hr| {
            OPEN.fetch_sub(1, Ordering::SeqCst);
            // Opened: Windows allowed it. Give the setting a moment to say so too.
            let mut now = mic::access();
            for _ in 0..30 {
                if now != mic::Access::Ask || hr.is_err() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
                now = mic::access();
            }
            // (0x0 with "ask" afterwards: Windows did not show its question.)
            if open_settings_after(by_user, now == mic::Access::Allowed, since) {
                log::info!("mic: Windows answered 0x{:08X}, microphone {}: opening the Windows settings", hr.0 as u32, now.name());
                util::open_url(MIC_SETTINGS);
            } else {
                log::info!("mic: Windows answered 0x{:08X}, microphone {}", hr.0 as u32, now.name());
            }
        });
        if let Err(e) = asked {
            OPEN.fetch_sub(1, Ordering::SeqCst);
            log::warn!("mic: could not let Windows ask: {e}");
            if by_user {
                util::open_url(MIC_SETTINGS);
            }
        }
    });
    if queued.is_err() {
        OPEN.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Whether Windows lets ClipTool record without the yellow border, read now. Once it says "allowed", a
/// recording that began with the border starts again: the user just allowed to drop it. (The buffer starts
/// anew with it; what was about to be saved is saved first.) A recording that is only starting waits for the
/// next look.
fn border_access(app: &AppHandle) -> border::Access {
    static LAST: AtomicU8 = AtomicU8::new(0); // 0 not read yet, 1 allowed, 2 not allowed
    let now = border::access();
    let allowed = now == border::Access::Allowed;
    if LAST.swap(if allowed { 1 } else { 2 }, Ordering::SeqCst) == 2 && allowed {
        log::info!("border: allowed now");
    }
    let st = state(app);
    // (swap: one restart, whoever looks at the same time.)
    if allowed && st.recorder.running() && st.recorder.bordered.swap(false, Ordering::SeqCst) {
        log::info!("border: the recording starts again without it");
        set_status(app, "starting", t("status_restarting"));
        let rec = st.recorder.clone();
        std::thread::spawn(move || rec.restart());
    }
    now
}

/// Store version, while Windows has not asked yet whether ClipTool may record without the yellow border: let
/// Windows ask now, from the thread with the windows. `by_user`: the button on the page, which asks even while
/// an earlier question has no answer yet (it may not have been shown); otherwise one question at a time. If it is
/// not allowed afterwards, the Windows settings open (see `open_settings_after`).
fn ask_border(app: &AppHandle, by_user: bool) {
    static OPEN: AtomicUsize = AtomicUsize::new(0); // questions without an answer
    if border_access(app) != border::Access::Ask {
        return;
    }
    if OPEN.fetch_add(1, Ordering::SeqCst) > 0 && !by_user {
        OPEN.fetch_sub(1, Ordering::SeqCst);
        return;
    }
    let h = app.clone();
    let queued = app.run_on_main_thread(move || {
        log::info!("border: Windows is to ask whether ClipTool may record without the yellow border");
        let after = h.clone();
        let since = std::time::Instant::now();
        let asked = border::ask(std::time::Duration::from_secs(300), move |answer| {
            OPEN.fetch_sub(1, Ordering::SeqCst);
            // Give the setting a moment to say what Windows answered.
            let mut now = border_access(&after);
            for _ in 0..30 {
                if now != border::Access::Ask || answer != Ok("allowed") {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
                now = border_access(&after);
            }
            let open = open_settings_after(by_user, now == border::Access::Allowed, since);
            let then = if open { ": opening the Windows settings" } else { "" };
            match answer {
                Ok(a) => log::info!("border: Windows answered: {a}; without the border: {}{then}", now.name()),
                // (0x8007041D at once: Windows did not show its question.)
                Err(e) => log::warn!("border: Windows did not ask ({e}); without the border: {}{then}", now.name()),
            }
            if open {
                util::open_url(border::SETTINGS);
            }
        });
        if let Err(e) = asked {
            OPEN.fetch_sub(1, Ordering::SeqCst);
            log::warn!("border: could not let Windows ask: {e}");
            if by_user {
                util::open_url(border::SETTINGS);
            }
        }
    });
    if queued.is_err() {
        OPEN.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Serialize)]
struct ShareLink {
    link: String,
    /// It is on the clipboard.
    copied: bool,
}

/// Upload a clip (or the trimmed part) and copy the link. Too big for the host: made smaller
/// first, like for Discord. Progress goes to the page as "share-progress" (0..100).
#[tauri::command]
async fn share_link(app: AppHandle, path: String, start: f64, end: f64) -> Result<ShareLink, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = state(&app);
        let host = st.cfg.lock().unwrap().share_host.clone();
        let host = if host == "catbox" { "catbox" } else { "litterbox" };
        let src = clip_path(&app, &path)?;
        let ffmpeg = st.recorder.ensure_ffmpeg()?;
        let dur = media::probe_duration(&ffmpeg, &src).ok_or_else(|| t("file_missing").to_string())?;
        let (start, end) = (start.max(0.0), end.min(dur));
        let full = start <= 0.05 && end >= dur - 0.05;
        let mark = mark_for(&app, &src);
        // A folder of its own (gone afterwards): two uploads at once must not mix up their files.
        let work = watermark::Work::new("Share")?;
        let dir = &work.0;
        let mut file = src.clone();
        if !full || mark.is_some() {
            let _ = app.emit("share-progress", -1); // preparing
            let cut = dir.join(src.file_name().unwrap_or_default());
            media::export_trim(&ffmpeg, &src, &cut, start, end, &quality_args(&app)?, mark.as_ref())?;
            file = cut;
        }
        let limit = upload::limit(host);
        if file.metadata().map(|m| m.len() > limit).unwrap_or(false) {
            let _ = app.emit("share-progress", -1);
            let (fam, _) = st.recorder.pick_encoder()?;
            let small = dir.join(format!("small-{}", src.file_name().unwrap_or_default().to_string_lossy()));
            exports::discord(&ffmpeg, &fam, &file, &small, limit, None)?;
            file = small;
        }
        let mut last = -1i64;
        let res = upload::upload(&file, host, |done, total| {
            let pct = (done * 100 / total.max(1)) as i64;
            if pct != last {
                last = pct;
                let _ = app.emit("share-progress", pct);
            }
        });
        let link = res.map_err(|e| tf("share_failed", &[("e", &e)]))?;
        let copied = util::copy_text_to_clipboard(&link).map_err(|e| log::warn!("clipboard: {e}")).is_ok();
        log::info!("share link for {}", src.display());
        Ok(ShareLink { link, copied })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
fn session_toggle(app: AppHandle) {
    session_toggle_flow(&app);
}

#[tauri::command(async)]
fn stream_toggle(app: AppHandle) {
    stream_toggle_flow(&app);
}

#[tauri::command(async)]
fn replay_now(app: AppHandle) {
    replay_flow(app);
}

#[derive(Serialize)]
struct Asset {
    name: String,
    path: String,
}

fn list_assets(dir: &Path, exts: &[&str]) -> Vec<Asset> {
    let mut v: Vec<(std::time::SystemTime, Asset)> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let ext = Path::new(&name).extension()?.to_string_lossy().to_lowercase();
                    if name.starts_with('.') || name.starts_with("builtin-") || !exts.contains(&ext.as_str()) {
                        return None;
                    }
                    let mtime = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                    Some((mtime, Asset { name, path: e.path().to_string_lossy().into_owned() }))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().map(|(_, a)| a).collect()
}

/// Own stickers (pictures and emojis used before), newest first.
#[tauri::command(async)]
fn list_stickers() -> Vec<Asset> {
    list_assets(&config::assets_dir().join("stickers"), &["png"])
}

/// Own sound effects, newest first.
#[tauri::command(async)]
fn list_sounds() -> Vec<Asset> {
    list_assets(&config::assets_dir().join("sfx"), &["wav"])
}

/// A sticker picture (an emoji drawn by the page, or a picture of the user): stored as PNG of at
/// most 512 px. Returns its file name.
#[tauri::command]
async fn store_sticker(app: AppHandle, request: tauri::ipc::Request<'_>) -> Result<String, String> {
    let (data, name) = upload(&request, 20_000_000)?;
    let path = Path::new(&name);
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !["png", "jpg", "jpeg", "webp", "bmp", "gif"].contains(&ext.as_str()) {
        return Err(t("image_invalid").into());
    }
    let stem: String = path.file_stem().unwrap_or_default().to_string_lossy().chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).take(40).collect();
    let stem = if stem.is_empty() { "sticker".to_string() } else { stem };
    let ffmpeg = state(&app).recorder.ensure_ffmpeg()?;
    tauri::async_runtime::spawn_blocking(move || {
        let dir = config::assets_dir().join("stickers");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let dst = dir.join(format!("{stem}.png"));
        if stem.starts_with("emoji-") && dst.is_file() {
            return Ok(format!("{stem}.png")); // the same emoji is drawn the same way
        }
        let tmp = dir.join(format!(".upload.{ext}"));
        std::fs::write(&tmp, &data).map_err(|e| e.to_string())?;
        let new = dir.join(".new.png");
        let ok = util::run(util::background_command(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(util::input(&tmp))
            .args(["-frames:v", "1", "-vf", "scale='min(512,iw)':'min(512,ih)':force_original_aspect_ratio=decrease:flags=lanczos",
                   "-pix_fmt", "rgba"])
            .arg(&new))
            .map(|o| o.status.success())
            .unwrap_or(false);
        let _ = std::fs::remove_file(&tmp);
        if !ok || !new.metadata().map(|m| m.len() > 0).unwrap_or(false) {
            let _ = std::fs::remove_file(&new);
            return Err(t("image_invalid").to_string());
        }
        let mut out = dst;
        let mut i = 2;
        while out.exists() {
            out = dir.join(format!("{stem}-{i}.png"));
            i += 1;
        }
        std::fs::rename(&new, &out).map_err(|e| e.to_string())?;
        Ok(out.file_name().unwrap_or_default().to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// An own sound effect: converted to WAV, at most 10 s. Returns "file:<name>".
#[tauri::command]
async fn store_sound(app: AppHandle, request: tauri::ipc::Request<'_>) -> Result<String, String> {
    let (data, name) = upload(&request, 50_000_000)?;
    let path = Path::new(&name);
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !["mp3", "m4a", "aac", "wav", "ogg", "opus", "flac"].contains(&ext.as_str()) {
        return Err(t("music_invalid").into());
    }
    let stem: String = path.file_stem().unwrap_or_default().to_string_lossy().chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).take(40).collect();
    let stem = if stem.is_empty() || stem.starts_with("builtin") { "sound".to_string() } else { stem };
    let ffmpeg = state(&app).recorder.ensure_ffmpeg()?;
    tauri::async_runtime::spawn_blocking(move || {
        let dir = config::assets_dir().join("sfx");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let tmp = dir.join(format!(".upload.{ext}"));
        std::fs::write(&tmp, &data).map_err(|e| e.to_string())?;
        let mut out = dir.join(format!("{stem}.wav"));
        let mut i = 2;
        while out.exists() {
            out = dir.join(format!("{stem}-{i}.wav"));
            i += 1;
        }
        let ok = util::run(util::background_command(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(util::input(&tmp))
            .args(["-vn", "-t", "10", "-ac", "2", "-ar", "48000", "-c:a", "pcm_s16le"])
            .arg(&out))
            .map(|o| o.status.success())
            .unwrap_or(false);
        let _ = std::fs::remove_file(&tmp);
        let long_enough = media::probe_duration(&ffmpeg, &out).map(|d| d >= 0.05).unwrap_or(false);
        if !ok || !long_enough {
            let _ = std::fs::remove_file(&out);
            return Err(t("music_invalid").to_string());
        }
        Ok(format!("file:{}", out.file_name().unwrap_or_default().to_string_lossy()))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// File of a sound effect, to hear it in the editor.
#[tauri::command]
async fn sound_file(app: AppHandle, sound: String) -> Result<String, String> {
    let ffmpeg = state(&app).recorder.ensure_ffmpeg()?;
    tauri::async_runtime::spawn_blocking(move || {
        let ok = edits::SOUNDS.contains(&sound.as_str()) || sound.starts_with("file:");
        if !ok {
            return Err(t("file_missing").to_string());
        }
        edits::sound_file(&ffmpeg, &config::assets_dir(), &sound).map(|p| p.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Remove an own sticker or sound ("stickers" / "sfx").
#[tauri::command(async)]
fn delete_asset(kind: String, name: String) -> Result<(), String> {
    let folder = if kind == "sfx" { "sfx" } else { "stickers" };
    if util::safe_filename(&name) != name || name.starts_with('.') || name.starts_with("builtin-") {
        return Err(t("file_missing").into());
    }
    std::fs::remove_file(config::assets_dir().join(folder).join(name)).map_err(|e| e.to_string())
}

// ------------------------------------------------------------------- 2.9
/// Performance graph of a clip (None: recorded without the data).
#[tauri::command]
async fn clip_keyframes(app: AppHandle, path: String) -> Result<Vec<f64>, String> {
    let p = clip_path(&app, &path)?;
    tauri::async_runtime::spawn_blocking(move || keyframes::read(&p)).await.map_err(|e| e.to_string())
}

#[tauri::command(async)]
fn perf_data(app: AppHandle, path: String) -> Option<perflog::PerfData> {
    perflog::load(&library::key(&clip_root(&app), Path::new(&path)))
}

/// A game started: work in the background stops at once (the game gets the graphics card).
static BACKGROUND_STOP: AtomicBool = AtomicBool::new(false);

/// Nothing of the user's is going on that work in the background would slow down.
fn quiet(app: &AppHandle) -> bool {
    let st = state(app);
    let game = st.game.lock().unwrap().is_some();
    !game && st.recorder.session_info().is_none() && !st.recorder.streaming() && !QUITTING.load(Ordering::SeqCst)
        && !st.updating.load(Ordering::SeqCst)
}

/// Convert old clips to AV1 now (also used by the background check). Returns (converted, bytes saved).
fn archive_flow(app: &AppHandle) -> Result<(usize, u64), String> {
    let st = state(app);
    let cfg = st.cfg.lock().unwrap().clone();
    let ffmpeg = st.recorder.ensure_ffmpeg()?;
    let root = clip_root(app);
    if !cfg.archive_favorites && !library::favorites_known() {
        log::warn!("archive: skipped, favorites unknown");
        return Ok((0, 0));
    }
    let days = if cfg.archive_days == 0 { 30 } else { cfg.archive_days };
    // "Right after the game": what is not brand new any more (it may just be watched or sent).
    let age = if cfg.archive_after_game { std::time::Duration::from_secs(120) } else { std::time::Duration::from_secs(days as u64 * 86_400) };
    let list = archive::due(&root, age, cfg.archive_favorites, &|p: &Path| library::is_favorite(&library::key(&root, p)));
    let h = app.clone();
    // Thumbnail and length (`file_key`) and the phone version (`mobile::key`) are kept under names made from the
    // size of the clip, which the archive changes: they move to the new names (same pictures and sound).
    let caches = |p: &Path| {
        let mut v = Vec::new();
        if let Some(k) = file_key(p) {
            v.extend([config::thumb_dir().join(format!("{k}.jpg")), config::thumb_dir().join(format!("{k}.txt"))]);
        }
        if let Some(k) = mobile::key(p) {
            v.push(mobile::cache_dir().join(format!("{k}.mp4")));
        }
        v
    };
    // (While a run is going on already: Err(archive::RUNNING), which the settings page shows as such.)
    let (n, saved) = archive::try_run(&ffmpeg, cfg.quality, list, &BACKGROUND_STOP, &move |done, total, saved, converted| {
        let _ = h.emit("archive-progress", (done, total, saved, converted));
    }, &caches)?;
    if n > 0 {
        let _ = app.emit("clips-changed", ());
    }
    Ok((n, saved))
}

#[tauri::command]
async fn archive_now(app: AppHandle) -> Result<(usize, u64), String> {
    tauri::async_runtime::spawn_blocking(move || archive_flow(&app)).await.map_err(|e| e.to_string())?
}

/// While no game runs: old clips to AV1 (setting "archive_days"), every 10 minutes; right after the
/// game a minute after it ended.
fn archive_watch(app: AppHandle) {
    let mut quiet_for = 0;
    let mut last = Some(std::time::Instant::now());
    loop {
        std::thread::sleep(std::time::Duration::from_secs(30));
        let st = state(&app);
        quiet_for = if quiet(&app) { quiet_for + 30 } else { 0 };
        let (on, soon) = { let c = st.cfg.lock().unwrap(); (c.archive_days > 0, c.archive_after_game) };
        let since = last.map_or(u64::MAX, |t| t.elapsed().as_secs());
        let due = if soon { quiet_for >= 60 && since >= 120 } else { quiet_for >= 60 && since >= 600 };
        // (A recap being made reads the same clips.)
        if on && due && !archive::BUSY.load(Ordering::SeqCst) && !st.bestof_busy.load(Ordering::SeqCst) {
            last = Some(std::time::Instant::now());
            match archive_flow(&app) {
                Ok((n, saved)) if n > 0 => log::info!("archive: {n} clips, {} MB saved", saved / 1_000_000),
                Ok(_) => {}
                Err(e) => log::warn!("archive: {e}"),
            }
        }
    }
}

/// Clips of `game` recorded between `from` and `to` (unix time) with their best moment, for a recap.
fn recap_candidates(app: &AppHandle, game: &str, from: i64, to: i64) -> Result<Vec<(bestof::Candidate, f64, f64)>, String> {
    let ffmpeg = state(app).recorder.ensure_ffmpeg()?;
    let root = clip_root(app);
    let mut out = Vec::new();
    for (p, _, mtime) in library::files(&root) {
        if !bestof::is_clip(&root, &p) {
            continue;
        }
        let (g, date, title) = describe(&p, mtime);
        if date < from || date > to || (!game.is_empty() && !g.eq_ignore_ascii_case(game)) {
            continue;
        }
        let stem = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        if bestof::is_derived(&stem) {
            continue;
        }
        let rest = title.strip_prefix(&format!("{g} · ")).unwrap_or("");
        let key = library::key(&root, &p);
        let favorite = library::is_favorite(&key);
        // Clips saved by hand count too, a little less than auto clips.
        let score = match bestof::score(&g, &stem, rest, favorite) {
            Some(s) => s,
            None if rest.is_empty() => 15,
            None => continue,
        };
        let Some(dur) = cached_meta(&p).1.or_else(|| media::probe_duration(&ffmpeg, &p)) else { continue };
        let marker = library::markers(&key).first().copied();
        let peak = if marker.is_none() {
            highlights::find(&ffmpeg, &p).ok().and_then(|m| m.into_iter().max_by(|a, b| a.score.total_cmp(&b.score))).map(|m| m.peak)
        } else {
            None
        };
        let (start, end) = recap::moment(dur, marker, peak);
        out.push((bestof::Candidate { path: p, date, score, duration: dur }, start, end));
    }
    Ok(out)
}

/// The recap of a game session. Ok(None): too few clips.
fn recap_flow(app: &AppHandle, game: &str, from: i64, to: i64) -> Result<Option<PathBuf>, String> {
    let st = state(app);
    if st.bestof_busy.swap(true, Ordering::SeqCst) {
        return Err(t("bestof_busy").into());
    }
    let result = (|| {
        let cands = recap_candidates(app, game, from, to)?;
        if util::stopped() {
            return Err(exports::STOPPED.into()); // (what was found is not all there is)
        }
        let Some(pieces) = recap::choose(cands, recap::MAX_LEN, 0.6) else { return Ok(None) };
        let ffmpeg = st.recorder.ensure_ffmpeg()?;
        let cfg = st.cfg.lock().unwrap().clone();
        let mark = watermark::Mark::from_config(&cfg);
        let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
        let label = if game.is_empty() { String::new() } else { format!("_{}", util::safe_filename(game)) };
        let dst = clip_root(app).join(format!("{}_{stamp}{label}.mp4", t("recap_prefix")));
        let work = std::env::temp_dir().join(format!("ClipTool-Recap-{}", std::process::id()));
        let opts = montage_opts(&cfg, mark.as_ref(), vec![false; pieces.len()]);
        let r = recap::render(&ffmpeg, &quality_args(app)?, &pieces, &dst, opts, &work);
        let _ = std::fs::remove_dir_all(&work);
        r?;
        if mark.is_some() {
            library::set_marked(&library::key(&clip_root(app), &dst));
        }
        log::info!("recap with {} moments: {}", pieces.len(), dst.display());
        Ok(Some(dst))
    })();
    st.bestof_busy.store(false, Ordering::SeqCst);
    result
}

/// After a game: its recap in the background, then a notice.
fn recap_after_game(app: &AppHandle, game: String, from: i64) {
    let app = app.clone();
    std::thread::spawn(move || {
        // The last auto clip of the game may still be on its way.
        std::thread::sleep(std::time::Duration::from_secs(20));
        let to = chrono::Local::now().timestamp();
        let result = loop {
            // Not into the next game; if that starts meanwhile, once more after it (today).
            while !quiet(&app) {
                if QUITTING.load(Ordering::SeqCst) || chrono::Local::now().timestamp() - to > 12 * 3600 {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_secs(10));
            }
            match util::stoppable(&BACKGROUND_STOP, || recap_flow(&app, &game, from, to)) {
                Err(e) if e == "stopped" || e == t("bestof_busy") => std::thread::sleep(std::time::Duration::from_secs(20)),
                r => break r,
            }
        };
        match result {
            Ok(Some(p)) => {
                notify(&app, t("recap_title"), &tf("recap_done", &[("game", &game)]));
                push_clip(&app, &p, "push_recap", true);
                let _ = app.emit("clip-saved", ClipSaved { path: Some(p.to_string_lossy().into_owned()), error: None });
            }
            Ok(None) => log::info!("recap: not enough clips of {game}"),
            Err(e) => log::warn!("recap: {e}"),
        }
    });
}

/// Recap of the last game session (or the last three hours), from the settings.
#[tauri::command]
async fn make_recap(app: AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (game, from) = state(&app).last_session.lock().unwrap().clone()
            .unwrap_or_else(|| (String::new(), chrono::Local::now().timestamp() - 3 * 3600));
        match recap_flow(&app, &game, from, chrono::Local::now().timestamp())? {
            Some(p) => Ok(p.to_string_lossy().into_owned()),
            None => Err(t("recap_none").to_string()),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

// --- phone as a remote control
fn remote_token_file() -> PathBuf {
    config::app_dir().join("remote-token.txt")
}

fn remote_action(app: &AppHandle, a: remote::Action) -> Result<String, String> {
    use remote::Action;
    let st = state(app);
    let running = st.recorder.running();
    let need_rec = matches!(a, Action::SaveClip | Action::SaveLong | Action::Marker | Action::Replay);
    if need_rec && !running {
        return Err(t("no_clip").into());
    }
    let long = st.cfg.lock().unwrap().clip_seconds_long;
    match a {
        Action::SaveClip => save_clip_flow(app.clone(), None, None),
        Action::SaveLong => save_clip_flow(app.clone(), Some(long), None),
        Action::Marker => marker_flow(app.clone()),
        Action::Screenshot => screenshot_flow(app.clone()),
        Action::Replay => replay_flow(app.clone()),
        Action::Record => toggle_recording_flow(app),
        Action::Session => session_toggle_flow(app),
        Action::Stream => stream_toggle_flow(app),
    }
    let key = match a {
        Action::SaveClip | Action::SaveLong => "remote_saving",
        Action::Marker => "marker_set",
        Action::Screenshot => "remote_shot",
        Action::Replay => "remote_replay",
        Action::Record => if running { "remote_rec_off" } else { "remote_rec_on" },
        Action::Session => "remote_session",
        Action::Stream => "remote_stream",
    };
    Ok(t(key).to_string())
}

fn remote_status(app: &AppHandle) -> remote::Status {
    let st = state(app);
    let cfg = st.cfg.lock().unwrap().clone();
    let state_name = st.status.lock().unwrap().0.clone();
    let game = st.game.lock().unwrap().as_ref().map(|g| g.name.clone());
    let stream_error = st.recorder.stream_error.lock().unwrap().clone();
    let last_clip = st.last_clip.lock().unwrap().clone();
    remote::Status {
        recording: st.recorder.running(),
        starting: state_name == "starting",
        game,
        buffered: st.recorder.buffered_seconds().min(cfg.buffer_seconds),
        clip_seconds: cfg.clip_seconds,
        session_secs: st.recorder.session_info().map(|s| s.0),
        streaming: st.recorder.streaming(),
        stream_secs: st.recorder.stream_seconds(),
        stream_error,
        last_clip,
        can_stream: stream_target(&cfg).is_ok(),
    }
}

/// Longer work the phone asked for (see remote::Work); Ok(the file made).
fn phone_work(app: &AppHandle, work: remote::Work) -> Result<PathBuf, String> {
    phone_work_flow(app, work).map_err(|e| {
        // (Stopped on purpose: no phone wants this phone version any more.)
        if util::stopped() {
            log::info!("phone: stopped: {e}");
        } else {
            log::warn!("phone: {e}");
        }
        // What ffmpeg says names folders of this PC: the phone gets our own short texts only.
        let ours = e.len() <= 160 && !e.contains(['\\', '/', '\n']) && !e.contains("Error");
        if ours { e } else { t("ffmpeg_error").to_string() }
    })
}

fn phone_work_flow(app: &AppHandle, work: remote::Work) -> Result<PathBuf, String> {
    let st = state(app);
    let ffmpeg = st.recorder.ensure_ffmpeg()?;
    let made = match work {
        remote::Work::Small(p) => {
            let family = st.recorder.pick_encoder().map(|(f, _)| f).unwrap_or_else(|_| "cpu".into());
            return mobile::make_in(&mobile::cache_dir(), &ffmpeg, &family, &p);
        }
        remote::Work::Cut { path, start, end, upright, x } => {
            let mark = mark_for(app, &path);
            let args = quality_args(app)?;
            let dst = if upright {
                let dst = exports::sibling(&path, t("vertical_suffix"), "mp4");
                exports::vertical(&ffmpeg, &args, &path, &dst, start, end, x, mark.as_ref())?;
                dst
            } else {
                let dst = exports::sibling(&path, t("trim_suffix"), "mp4");
                media::export_trim(&ffmpeg, &path, &dst, start, end, &args, mark.as_ref())?;
                dst
            };
            note_mark(app, &path, &dst, mark.is_some());
            dst
        }
        remote::Work::Recap => {
            let now = chrono::Local::now().timestamp();
            let (game, from) = st.last_session.lock().unwrap().clone().unwrap_or_else(|| (String::new(), now - 3 * 3600));
            recap_flow(app, &game, from, now)?.ok_or_else(|| t("recap_none").to_string())?
        }
        remote::Work::Montage(clips) => montage_flow(app, &clips)?,
    };
    log::info!("phone: made {}", made.display());
    let _ = app.emit("clips-changed", ());
    Ok(made)
}

/// The same file name for Windows (it does not care for capital letters).
fn same_name(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// A new name from the phone: game and time stay in front ("VALORANT_2026-11-29_20-00-00_<name>"),
/// so the clip keeps its place in the list.
fn phone_rename(app: &AppHandle, p: &Path, name: &str) -> Result<PathBuf, String> {
    let name = util::safe_filename(name);
    if name.is_empty() {
        return Err(t("invalid_name").into());
    }
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let re = regex::Regex::new(r"^(.+?_\d{4}-\d{2}-\d{2}_\d{2}-\d{2}-\d{2})").unwrap();
    let new_stem = match re.captures(&stem) {
        Some(c) => format!("{}_{name}", &c[1]),
        None => name,
    };
    let ext = p.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "mp4".into());
    let target = p.with_file_name(format!("{new_stem}.{ext}"));
    if target == p {
        return Ok(target);
    }
    if target.exists() && !same_name(&target, p) {
        return Err(t("name_exists").into());
    }
    std::fs::rename(p, &target).map_err(|e| e.to_string())?;
    let root = clip_root(app);
    library::renamed(&library::key(&root, p), &library::key(&root, &target));
    let _ = app.emit("clips-changed", ());
    Ok(target)
}

/// A notification on the phones that asked for one (see push.rs), with the clip to open.
fn push_clip(app: &AppHandle, p: &Path, key: &'static str, highlight: bool) {
    if !state(app).cfg.lock().unwrap().remote_enabled {
        return;
    }
    let (_, _, title) = describe(p, chrono::Local::now().timestamp());
    let id = remote::ClipEntry::id_of(p);
    push::notify(push::Message { title: "ClipTool".into(), body: tf(key, &[("t", &title)]), url: format!("./#clip={id}"), tag: id }, highlight);
}

/// The clips for the phone's gallery: list, preview pictures (made if missing), favorites,
/// phone versions, work (cut, recap, montage), delete and rename.
fn phone_library(app: &AppHandle) -> remote::Library {
    let (a, b, c) = (app.clone(), app.clone(), app.clone());
    let (d, e, f) = (app.clone(), app.clone(), app.clone());
    remote::Library {
        list: Arc::new(move || {
            let root = clip_root(&a);
            let mut v: Vec<remote::ClipEntry> = library::files(&root)
                .into_iter()
                .map(|(p, size, mtime)| {
                    let image = p.extension().map(|x| x.eq_ignore_ascii_case("png")).unwrap_or(false);
                    let (game, date, title) = describe(&p, mtime);
                    let duration = if image { None } else { cached_meta(&p).1 };
                    let favorite = library::is_favorite(&library::key(&root, &p));
                    remote::ClipEntry { id: remote::ClipEntry::id_of(&p), title, game, date, size, duration, favorite, image, path: p }
                })
                .collect();
            v.sort_by(|x, y| y.date.cmp(&x.date));
            v
        }),
        thumb: Arc::new(move |p: &Path| {
            if let (Some(t), _) = cached_meta(p) {
                return Some(t);
            }
            let ffmpeg = state(&b).recorder.ensure_ffmpeg().ok()?;
            let key = file_key(p)?;
            let _ = std::fs::create_dir_all(config::thumb_dir());
            let out = config::thumb_dir().join(format!("{key}.jpg"));
            media::make_thumbnail(&ffmpeg, p, &out);
            let meta = config::thumb_dir().join(format!("{key}.txt"));
            if !meta.exists() {
                if let Some(d) = media::probe_duration(&ffmpeg, p) {
                    let _ = std::fs::write(&meta, d.to_string());
                }
            }
            out.exists().then_some(out)
        }),
        favorite: Arc::new(move |p: &Path, on: bool| {
            library::set_favorite(&library::key(&clip_root(&c), p), on);
            let _ = c.emit("clips-changed", ());
        }),
        small: Arc::new(|p: &Path| mobile::cached_in(&mobile::cache_dir(), p)),
        work: Arc::new(move |w| phone_work(&d, w)),
        delete: Arc::new(move |p: &Path| phone_delete(&e, p)),
        rename: Arc::new(move |p: &Path, name: &str| phone_rename(&f, p, name)),
    }
}

/// Delete a clip from the phone: only into the recycle bin. Where Windows would ask something (file
/// too large for the bin, bin turned off), the phone does not wait for an answer at the PC.
fn phone_delete(app: &AppHandle, p: &Path) -> Result<(), String> {
    static BUSY: AtomicBool = AtomicBool::new(false);
    if !util::on_fixed_drive(p) {
        return Err(t("delete_no_bin").into());
    }
    if BUSY.swap(true, Ordering::SeqCst) {
        return Err(t("delete_at_pc").into());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let (app, path) = (app.clone(), p.to_path_buf());
    let spawned = std::thread::Builder::new().name("phone-delete".into()).spawn(move || {
        let ok = util::move_to_recycle_bin(&path, true);
        if ok {
            library::removed(&library::key(&clip_root(&app), &path));
            let _ = app.emit("clips-changed", ());
        }
        BUSY.store(false, Ordering::SeqCst);
        let _ = tx.send(ok);
    });
    if spawned.is_err() {
        BUSY.store(false, Ordering::SeqCst);
        return Err(t("delete_failed").into());
    }
    match rx.recv_timeout(std::time::Duration::from_secs(8)) {
        Ok(true) => Ok(()),
        Ok(false) => Err(t("delete_failed").into()),
        Err(_) => Err(t("delete_at_pc").into()),
    }
}

/// Start or stop the phone app (remote control and gallery) after the setting.
fn apply_remote(app: &AppHandle) -> Result<Option<remote::RemoteInfo>, String> {
    let on = state(app).cfg.lock().unwrap().remote_enabled;
    if !on {
        tunnel::stop();
        remote::stop();
        remote::set_library(None);
        return Ok(None);
    }
    remote::set_library(Some(phone_library(app)));
    let (a, s) = (app.clone(), app.clone());
    let info = remote::start(&remote_token_file(), i18n::current(), Arc::new(move |x| remote_action(&a, x)), Arc::new(move || remote_status(&s)));
    apply_tunnel(app);
    info.map(Some)
}

/// This PC's own key for ClipTool's server (see tunnel.rs).
fn relay_key_file() -> PathBuf {
    config::app_dir().join("relay-key.txt")
}

/// Connect to the relay server (phone app from anywhere) if the phone app is on and a connection
/// code of an own server is set, or "on the go" is on (ClipTool's server); else disconnect.
fn apply_tunnel(app: &AppHandle) {
    let st = state(app);
    let link = remote::local_link();
    let (on, away, code) = {
        let c = st.cfg.lock().unwrap();
        remote::set_away_control(c.away_control);
        (c.remote_enabled && link.is_some(), c.away_enabled, c.relay_code.clone())
    };
    let guest = || match tunnel::Relay::guest(tunnel::PUBLIC, &relay_key_file()) {
        Ok(relay) => {
            GUEST_FAILS.store(0, Ordering::SeqCst);
            Some(relay)
        }
        Err(e) => {
            log::warn!("relay: {e}");
            retry_tunnel(app);
            None
        }
    };
    let relay = match tunnel::Relay::parse(&code) {
        _ if !on => None,
        // (Not if there is a code that does not work: it was meant to go through the own server.)
        None if away && code.trim().is_empty() => guest(),
        own => own,
    };
    match relay {
        Some(relay) => {
            let token = link.map(|(_, t)| t).unwrap_or_default();
            tunnel::start(relay, &token, Arc::new(|| remote::local_link().map(|(addr, _)| addr)))
        }
        None => tunnel::stop(),
    }
}

/// Failed tries in a row to read or make this PC's key for ClipTool's server.
static GUEST_FAILS: AtomicU32 = AtomicU32::new(0);

/// The key for ClipTool's server could not be read or made (the disk busy or full, say): "on the go" tries again in a
/// minute, after more failures less often. Not if it is switched off by then, or ClipTool is ending. (One try waits
/// at a time.)
fn retry_tunnel(app: &AppHandle) {
    static WAITING: AtomicBool = AtomicBool::new(false);
    if WAITING.swap(true, Ordering::SeqCst) {
        return;
    }
    let fails = GUEST_FAILS.fetch_add(1, Ordering::SeqCst).min(4);
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(60 << fails));
        // (Like a change of the settings, and not in the middle of one.)
        let _turn = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
        WAITING.store(false, Ordering::SeqCst);
        let st = state(&app);
        let wanted = {
            let c = st.cfg.lock().unwrap();
            c.remote_enabled && c.away_enabled && c.relay_code.trim().is_empty()
        };
        if wanted && !QUITTING.load(Ordering::SeqCst) {
            apply_tunnel(&app);
        }
    });
}

/// The phone app's links: in the home network, and from anywhere while the relay is connected.
#[derive(Serialize)]
struct PhoneInfo {
    #[serde(flatten)]
    lan: remote::RemoteInfo,
    away: tunnel::Status,
    away_url: Option<String>,
    away_qr: Option<String>,
}

fn phone_info(lan: remote::RemoteInfo) -> PhoneInfo {
    let away_url = tunnel::online_base().zip(remote::local_link()).map(|(base, (_, token))| format!("{base}/{token}/"));
    // (Asked every two seconds while the dialog is open: the code is made once.)
    static QR: Mutex<Option<(String, String)>> = Mutex::new(None);
    let away_qr = away_url.as_deref().and_then(|u| {
        let mut last = QR.lock().unwrap();
        if last.as_ref().is_none_or(|(of, _)| of != u) {
            *last = phone::qr_svg(u).ok().map(|svg| (u.to_string(), svg));
        }
        last.as_ref().map(|(_, svg)| svg.clone())
    });
    PhoneInfo { lan, away: tunnel::status(), away_url, away_qr }
}

#[tauri::command(async)]
fn remote_info(app: AppHandle) -> Result<Option<PhoneInfo>, String> {
    // (Not in the middle of "Apply", which starts and stops the same: two would run at once.)
    let _turn = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
    let lan = match remote::info() {
        Some(i) => Some(i),
        None => apply_remote(&app)?,
    };
    Ok(lan.map(phone_info))
}

/// New link: the old one (a bookmark on a phone) stops working.
#[tauri::command(async)]
fn remote_new_link(app: AppHandle) -> Result<Option<PhoneInfo>, String> {
    // (Not in the middle of "Apply": the relay could be started again with the old token.)
    let _turn = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
    // Who had the old link gets no notifications any more, whatever happens next.
    push::forget_all()?;
    let info = remote::new_link(&remote_token_file());
    apply_tunnel(&app); // the relay learns the new token
    Ok(info?.map(phone_info))
}

/// Watermark for an export of `src`, if the settings ask for one and `src` does not carry it
/// already (an export of an export would get it twice).
fn mark_for(app: &AppHandle, src: &Path) -> Option<watermark::Mark> {
    if is_marked(app, src) {
        return None;
    }
    watermark::Mark::from_config(&state(app).cfg.lock().unwrap())
}

fn is_marked(app: &AppHandle, p: &Path) -> bool {
    library::is_marked(&library::key(&clip_root(app), p))
}

/// Remember that `dst` carries the watermark: it got one now (`applied`), or `src` had one.
fn note_mark(app: &AppHandle, src: &Path, dst: &Path, applied: bool) {
    if applied || is_marked(app, src) {
        library::set_marked(&library::key(&clip_root(app), dst));
    }
}

/// Encoder settings for re-encoded exports (vertical, montage, trim).
fn quality_args(app: &AppHandle) -> Result<Vec<String>, String> {
    let st = state(app);
    let quality = st.cfg.lock().unwrap().quality;
    let (fam, enc) = st.recorder.pick_encoder()?;
    Ok(media::encode_args(&fam, &enc, quality.saturating_sub(2).max(14)))
}

fn clip_root(app: &AppHandle) -> PathBuf {
    PathBuf::from(&state(app).cfg.lock().unwrap().output_dir)
}

/// A clip or screenshot the page names. The page has only paths from the clip folder; whatever
/// else might call a command must not read, send or delete other files.
fn clip_path(app: &AppHandle, path: &str) -> Result<PathBuf, String> {
    util::file_in(&clip_root(app), Path::new(path), &["mp4", "png", "gif"]).ok_or_else(|| t("file_missing").to_string())
}

/// Copy of `src` below Discord's limit in a temp folder of its own, which goes with the `Work`
/// (or `src` itself if it is small enough).
fn discord_sized(app: &AppHandle, src: &Path, start: f64, end: f64) -> Result<(PathBuf, Option<watermark::Work>), String> {
    let st = state(app);
    let ffmpeg = st.recorder.ensure_ffmpeg()?;
    let (fam, _) = st.recorder.pick_encoder()?;
    let probe = exports::probe(&ffmpeg, src).ok();
    let full = start <= 0.05 && probe.as_ref().map(|p| end >= p.duration - 0.05).unwrap_or(true);
    let mark = mark_for(app, src);
    // Small enough already: sent as it is, unless the watermark has to go on or it is not H.264 (HEVC and AV1,
    // from the recording settings or "save space", do not play everywhere).
    let h264 = probe.is_some_and(|p| p.codec == "h264");
    if full && mark.is_none() && h264 && src.metadata().map(|m| m.len() <= share::DISCORD_LIMIT).unwrap_or(false) {
        return Ok((src.to_path_buf(), None));
    }
    let work = watermark::Work::new("Discord")?;
    let mut input = src.to_path_buf();
    if !full {
        let cut = work.0.join(".cut.mp4");
        media::export_trim(&ffmpeg, src, &cut, start, end, &quality_args(app)?, None)?;
        input = cut;
    }
    let out = work.0.join(src.file_name().unwrap_or_default());
    exports::discord(&ffmpeg, &fam, &input, &out, share::DISCORD_LIMIT, mark.as_ref())?;
    Ok((out, Some(work)))
}

#[tauri::command]
async fn export_clip(app: AppHandle, path: String, kind: String, start: f64, end: f64, x: f64) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let src = clip_path(&app, &path)?;
        let ffmpeg = state(&app).recorder.ensure_ffmpeg()?;
        let dst = match kind.as_str() {
            "discord" => {
                let applied = mark_for(&app, &src).is_some();
                let (tmp, work) = discord_sized(&app, &src, start, end)?;
                let dst = exports::sibling(&src, "discord", "mp4");
                exports::finish(&dst, |part| std::fs::copy(if work.is_some() { &tmp } else { &src }, part).map(|_| ()).map_err(|e| e.to_string()))?;
                note_mark(&app, &src, &dst, applied && work.is_some());
                dst
            }
            "vertical" => {
                let dst = exports::sibling(&src, t("vertical_suffix"), "mp4");
                let mark = mark_for(&app, &src);
                exports::vertical(&ffmpeg, &quality_args(&app)?, &src, &dst, start, end, x, mark.as_ref())?;
                note_mark(&app, &src, &dst, mark.is_some());
                dst
            }
            "gif" => {
                let dst = exports::sibling(&src, "gif", "gif");
                let mark = mark_for(&app, &src);
                exports::gif(&ffmpeg, &src, &dst, start, end, mark.as_ref())?;
                note_mark(&app, &src, &dst, mark.is_some());
                dst
            }
            other => return Err(format!("unknown export {other}")),
        };
        log::info!("export {kind}: {}", dst.display());
        Ok(dst.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// A montage of `clips` (in this order) in the clip folder.
fn montage_flow(app: &AppHandle, clips: &[PathBuf]) -> Result<PathBuf, String> {
    let ffmpeg = state(app).recorder.ensure_ffmpeg()?;
    let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let dst = clip_root(app).join(format!("Montage_{stamp}.mp4"));
    let cfg = state(app).cfg.lock().unwrap().clone();
    let mark = watermark::Mark::from_config(&cfg);
    let marked: Vec<bool> = clips.iter().map(|c| is_marked(app, c)).collect();
    exports::montage(&ffmpeg, &quality_args(app)?, clips, &dst, &montage_opts(&cfg, mark.as_ref(), marked.clone()))?;
    if mark.is_some() || marked.iter().all(|m| *m) {
        library::set_marked(&library::key(&clip_root(app), &dst));
    }
    log::info!("montage of {} clips: {}", clips.len(), dst.display());
    Ok(dst)
}

#[tauri::command]
async fn make_montage(app: AppHandle, paths: Vec<String>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let clips = paths.iter().map(|p| clip_path(&app, p)).collect::<Result<Vec<PathBuf>, String>>()?;
        montage_flow(&app, &clips).map(|p| p.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn share_discord(app: AppHandle, path: String, start: f64, end: f64) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let webhook = config::opened(&state(&app).cfg.lock().unwrap().discord_webhook).to_string();
        if webhook.is_empty() {
            return Err(t("webhook_missing").to_string());
        }
        if !share::valid_webhook(&webhook) {
            return Err(t("webhook_invalid").to_string());
        }
        let src = clip_path(&app, &path)?;
        let (file, work) = discord_sized(&app, &src, start, end)?;
        let mtime = src.metadata().ok().and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
        let (game, _, title) = describe(&src, mtime);
        let text = if game.is_empty() { title } else { format!("{title} – ClipTool") };
        let res = share::send_file(&webhook, &file, &text);
        drop(work);
        res?;
        log::info!("sent to Discord: {}", src.display());
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Transition, music and watermark of montages and best-ofs, from the settings.
/// `marked`: which clips already carry the watermark.
fn montage_opts<'a>(cfg: &'a Config, mark: Option<&'a watermark::Mark>, marked: Vec<bool>) -> exports::MontageOpts<'a> {
    let name = &cfg.montage_music;
    let music = (!name.is_empty() && util::safe_filename(name) == *name)
        .then(|| config::music_dir().join(name))
        .filter(|p| p.is_file());
    exports::MontageOpts {
        transition: &cfg.montage_transition,
        music,
        music_volume: cfg.montage_music_volume as f64,
        game_volume: cfg.montage_game_volume as f64,
        mark,
        marked,
        size: (1920, 1080),
        beat_sync: cfg.montage_beats,
    }
}

/// Speed, backwards, zoom, texts, stickers and sounds (and own levels for the audio tracks), saved as a new clip
/// next to the original.
#[tauri::command]
async fn render_edit(app: AppHandle, path: String, effects: Vec<edits::Effect>, mix: Option<edits::AudioMix>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let src = clip_path(&app, &path)?;
        let ffmpeg = state(&app).recorder.ensure_ffmpeg()?;
        let dst = exports::sibling(&src, t("edit_suffix"), "mp4");
        let mark = mark_for(&app, &src);
        edits::render(&ffmpeg, &quality_args(&app)?, &src, &dst, &effects, mix, mark.as_ref(), &config::assets_dir())?;
        note_mark(&app, &src, &dst, mark.is_some());
        log::info!("edit with {} effects: {}", effects.len(), dst.display());
        Ok(dst.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Favorites and auto clips recorded in [from, to), for a best-of.
fn bestof_candidates(app: &AppHandle, from: i64, to: i64) -> Result<Vec<bestof::Candidate>, String> {
    let ffmpeg = state(app).recorder.ensure_ffmpeg()?;
    let root = clip_root(app);
    let mut out = Vec::new();
    for (p, _, mtime) in library::files(&root) {
        if !bestof::is_clip(&root, &p) {
            continue;
        }
        let (game, date, title) = describe(&p, mtime);
        if date < from || date >= to {
            continue;
        }
        let stem = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let rest = title.strip_prefix(&format!("{game} · ")).unwrap_or("");
        let favorite = library::is_favorite(&library::key(&root, &p));
        let Some(score) = bestof::score(&game, &stem, rest, favorite) else { continue };
        let duration = cached_meta(&p).1.or_else(|| media::probe_duration(&ffmpeg, &p)).unwrap_or(0.0);
        out.push(bestof::Candidate { path: p, date, score, duration });
    }
    Ok(out)
}

/// Montage of the best clips from [from, to). Ok(None): fewer than two candidates.
fn bestof_flow(app: &AppHandle, from: i64, to: i64, label: &str) -> Result<Option<(PathBuf, usize)>, String> {
    let st = state(app);
    if st.bestof_busy.swap(true, Ordering::SeqCst) {
        return Err(t("bestof_busy").into());
    }
    let result = (|| {
        let found = bestof_candidates(app, from, to)?;
        if util::stopped() {
            return Err(exports::STOPPED.into()); // (what was found is not all there is)
        }
        let Some(list) = bestof::pick(found) else { return Ok(None) };
        let ffmpeg = st.recorder.ensure_ffmpeg()?;
        let dst = clip_root(app).join(bestof::file_name(label));
        let cfg = st.cfg.lock().unwrap().clone();
        let mark = watermark::Mark::from_config(&cfg);
        let clips = bestof::paths(&list);
        let marked: Vec<bool> = clips.iter().map(|c| is_marked(app, c)).collect();
        exports::montage(&ffmpeg, &quality_args(app)?, &clips, &dst, &montage_opts(&cfg, mark.as_ref(), marked.clone()))?;
        if mark.is_some() || marked.iter().all(|m| *m) {
            library::set_marked(&library::key(&clip_root(app), &dst));
        }
        log::info!("best-of with {} clips: {}", list.len(), dst.display());
        Ok(Some((dst, list.len())))
    })();
    st.bestof_busy.store(false, Ordering::SeqCst);
    result
}

/// Best-of of the last 7 days, made now.
#[tauri::command]
async fn make_bestof(app: AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        use chrono::Datelike;
        let now = chrono::Local::now();
        let label = tf("bestof_label", &[("w", &now.iso_week().week().to_string())]);
        match bestof_flow(&app, now.timestamp() - 7 * 86_400, now.timestamp() + 60, &label)? {
            Some((p, _)) => Ok(p.to_string_lossy().into_owned()),
            None => Err(t("bestof_too_few").into()),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Once a week (from Monday on, when no game runs): best-of of the week before.
fn weekly_bestof(app: &AppHandle) {
    let (key, week, from, to) = bestof::previous_week(chrono::Local::now());
    if bestof::is_done(&key) {
        return;
    }
    let label = tf("bestof_label", &[("w", &week.to_string())]);
    match bestof_flow(app, from, to, &label) {
        Ok(Some((p, n))) => {
            bestof::mark_done(&key);
            notify(app, t("bestof_title"), &tf("bestof_done", &[("l", &label), ("n", &n.to_string())]));
            let _ = app.emit("clip-saved", ClipSaved { path: Some(p.to_string_lossy().into_owned()), error: None });
        }
        Ok(None) => {
            log::info!("best-of {key}: not enough clips");
            bestof::mark_done(&key);
        }
        Err(e) if e == t("bestof_busy") || e == "stopped" => {} // a game started: later
        Err(e) => {
            log::warn!("best-of {key} failed: {e}");
            bestof::mark_done(&key); // no retry every minute
        }
    }
}

/// Offer clips to a phone in the home network. Returns the address and its QR code.
#[tauri::command(async)]
fn phone_share(app: AppHandle, paths: Vec<String>) -> Result<phone::ShareInfo, String> {
    let items = paths
        .iter()
        .filter_map(|p| clip_path(&app, p).ok())
        .map(|p| {
            let mtime = p.metadata().ok().and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
            let (game, _, title) = describe(&p, mtime);
            let video = p.extension().map(|e| e.eq_ignore_ascii_case("mp4")).unwrap_or(false);
            let poster = if video { cached_meta(&p).0 } else { None };
            let title = if game.is_empty() && title.is_empty() { p.file_name().unwrap_or_default().to_string_lossy().into_owned() } else { title };
            phone::Item { path: p, title, poster }
        })
        .collect();
    phone::start(items)
}

#[tauri::command(async)]
fn phone_stop() {
    phone::stop();
}

/// Get a clip ready for YouTube, YouTube Shorts or TikTok: export it if needed (9:16 for
/// Shorts and TikTok, H.264), copy the file and its path, and open the upload page.
#[tauri::command]
async fn upload_prepare(app: AppHandle, path: String, target: String, start: f64, end: f64, x: f64) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = state(&app);
        let src = clip_path(&app, &path)?;
        let ffmpeg = st.recorder.ensure_ffmpeg()?;
        let dur = media::probe_duration(&ffmpeg, &src).ok_or_else(|| t("file_missing").to_string())?;
        let (start, end) = (start.max(0.0), end.min(dur));
        let full = start <= 0.05 && end >= dur - 0.05;
        let (file, url) = match target.as_str() {
            "youtube" => {
                let mark = mark_for(&app, &src);
                let file = if full && mark.is_none() {
                    src.clone()
                } else {
                    let dst = exports::sibling(&src, t("trim_suffix"), "mp4");
                    media::export_trim(&ffmpeg, &src, &dst, start, end, &quality_args(&app)?, mark.as_ref())?;
                    note_mark(&app, &src, &dst, mark.is_some());
                    dst
                };
                (file, "https://www.youtube.com/upload")
            }
            "shorts" | "tiktok" => {
                if target == "shorts" && end - start > 180.5 {
                    return Err(t("shorts_too_long").to_string());
                }
                let (fam, _) = st.recorder.pick_encoder()?;
                let q = st.cfg.lock().unwrap().quality.saturating_sub(2).max(14);
                let dst = exports::sibling(&src, t("vertical_suffix"), "mp4");
                let mark = mark_for(&app, &src);
                exports::vertical(&ffmpeg, &media::encode_args(&fam, exports::h264(&fam), q), &src, &dst, start, end, x, mark.as_ref())?;
                note_mark(&app, &src, &dst, mark.is_some());
                (dst, if target == "shorts" { "https://www.youtube.com/upload" } else { "https://www.tiktok.com/tiktokstudio/upload" })
            }
            other => return Err(format!("unknown upload target {other}")),
        };
        util::copy_file_and_path_to_clipboard(&file)?;
        util::open_url(url);
        log::info!("upload {target}: {}", file.display());
        Ok(file.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
fn add_marker(app: AppHandle) {
    marker_flow(app);
}

/// Loud moments of a clip, suggested as clips of their own.
#[tauri::command]
async fn find_highlights(app: AppHandle, path: String) -> Result<Vec<highlights::Moment>, String> {
    let ffmpeg = state(&app).recorder.ensure_ffmpeg()?;
    let path = clip_path(&app, &path)?;
    tauri::async_runtime::spawn_blocking(move || highlights::find(&ffmpeg, &path))
        .await
        .map_err(|e| e.to_string())?
}

/// Numbers for the statistics page.
#[tauri::command]
async fn get_stats(app: AppHandle) -> Result<stats::Stats, String> {
    let root = clip_root(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let entries: Vec<stats::Entry> = library::files(&root)
            .into_iter()
            .map(|(p, size, mtime)| {
                let image = p.extension().map(|x| x.eq_ignore_ascii_case("png")).unwrap_or(false);
                let (game, date, title) = describe(&p, mtime);
                let stem = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                let rest = title.strip_prefix(&format!("{game} · ")).unwrap_or("").to_string();
                let favorite = library::is_favorite(&library::key(&root, &p));
                // (Montages, best-ofs and recaps: not clips of the user's own.)
                let montage = bestof::is_made_by_app_game(&game);
                stats::Entry {
                    path: p.to_string_lossy().into_owned(),
                    duration: if image { None } else { cached_meta(&p).1 },
                    score: if image { None } else { bestof::score(&game, &stem, &rest, favorite) },
                    derived: montage || bestof::is_derived(&stem),
                    kills: stats::kill_labels(&rest),
                    title,
                    game,
                    date,
                    size,
                    image,
                    favorite,
                }
            })
            .collect();
        Ok(stats::compute(&entries, chrono::Local::now()))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Number of audio tracks of a clip (3 = recorded with separate tracks: mix, game, microphone).
#[tauri::command]
async fn audio_tracks(app: AppHandle, path: String) -> Result<u32, String> {
    let ffmpeg = state(&app).recorder.ensure_ffmpeg()?;
    let path = clip_path(&app, &path)?;
    tauri::async_runtime::spawn_blocking(move || exports::probe(&ffmpeg, &path).map(|p| p.audio_tracks))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
fn subtitle_model_ready() -> bool {
    subtitles::model_ready()
}

/// Load the speech model once (progress as "model-progress" events, 0..100).
#[tauri::command]
async fn download_subtitle_model(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut last = u32::MAX;
        subtitles::download_model(|done, total| {
            let pct = (done * 100 / total.max(1)).min(100) as u32;
            if pct != last {
                last = pct;
                let _ = app.emit("model-progress", pct);
            }
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Subtitles (SRT text) of what is said in a clip. `lang`: spoken language, "de", "en" or "auto"
/// (default: the app's language).
#[tauri::command]
async fn auto_subtitles(app: AppHandle, path: String, lang: Option<String>) -> Result<String, String> {
    let ffmpeg = state(&app).recorder.ensure_ffmpeg()?;
    let lang = match lang.as_deref() {
        Some("de") => "de",
        Some("en") => "en",
        Some("auto") => "auto",
        _ => i18n::current(),
    };
    tauri::async_runtime::spawn_blocking(move || {
        let src = clip_path(&app, &path)?;
        let tracks = exports::probe(&ffmpeg, &src)?.audio_tracks;
        if tracks == 0 {
            return Err(t("hl_no_audio").to_string());
        }
        // With separate tracks the microphone alone gives the cleanest result.
        subtitles::transcribe(&ffmpeg, &src, if tracks >= 3 { 2 } else { 0 }, lang)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// "%C3%A4" -> "ä" (file names come URL-encoded in a header).
fn percent_decode(s: &str) -> String {
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Bytes and file name of a file the page sends (raw body, name in the "x-name" header).
fn upload(request: &tauri::ipc::Request, max: usize) -> Result<(Vec<u8>, String), String> {
    let tauri::ipc::InvokeBody::Raw(data) = request.body() else { return Err("no file".into()) };
    if data.len() > max {
        return Err(t("file_too_big").into());
    }
    let name = request.headers().get("x-name").and_then(|v| v.to_str().ok()).map(percent_decode).unwrap_or_default();
    Ok((data.clone(), util::safe_filename(&name)))
}

/// Background music for montages: the picked file is copied into the music folder. Returns its
/// file name. Files the settings no longer use are removed at the next start (`cleanup_music`).
#[tauri::command]
async fn store_music(app: AppHandle, request: tauri::ipc::Request<'_>) -> Result<String, String> {
    let (data, name) = upload(&request, 200_000_000)?;
    let ext = Path::new(&name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if name.is_empty() || !["mp3", "m4a", "aac", "wav", "ogg", "opus", "flac"].contains(&ext.as_str()) {
        return Err(t("music_invalid").into());
    }
    let ffmpeg = state(&app).recorder.ensure_ffmpeg()?;
    tauri::async_runtime::spawn_blocking(move || {
        let dir = config::music_dir();
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let tmp = dir.join(format!(".upload.{ext}"));
        std::fs::write(&tmp, &data).map_err(|e| e.to_string())?;
        let ok = exports::probe(&ffmpeg, &tmp).map(|p| p.audio && p.duration >= 1.0).unwrap_or(false);
        if !ok {
            let _ = std::fs::remove_file(&tmp);
            return Err(t("music_invalid").to_string());
        }
        let dst = dir.join(&name);
        let _ = std::fs::remove_file(&dst);
        std::fs::rename(&tmp, &dst).map_err(|e| e.to_string())?;
        log::info!("montage music: {name} ({} bytes)", data.len());
        Ok(name)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Watermark picture: converted to PNG (at most 1024 px wide). Returns its path for the preview.
#[tauri::command]
async fn store_watermark(app: AppHandle, request: tauri::ipc::Request<'_>) -> Result<String, String> {
    let (data, name) = upload(&request, 20_000_000)?;
    let ext = Path::new(&name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !["png", "jpg", "jpeg", "webp", "bmp"].contains(&ext.as_str()) {
        return Err(t("image_invalid").into());
    }
    let ffmpeg = state(&app).recorder.ensure_ffmpeg()?;
    tauri::async_runtime::spawn_blocking(move || {
        let dst = watermark::image_file();
        let dir = dst.parent().map(Path::to_path_buf).unwrap_or_else(config::local_dir);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let tmp = dir.join(format!("watermark-upload.{ext}"));
        let new = dir.join("watermark-new.png");
        std::fs::write(&tmp, &data).map_err(|e| e.to_string())?;
        let out = util::run(util::background_command(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(util::input(&tmp))
            .args(["-frames:v", "1", "-vf", "scale='min(1024,iw)':-2:flags=lanczos", "-pix_fmt", "rgba"])
            .arg(&new));
        let _ = std::fs::remove_file(&tmp);
        // The picture before stays until the new one converted fine.
        match out {
            Ok(o) if o.status.success() && new.metadata().map(|m| m.len() > 0).unwrap_or(false) => {
                std::fs::rename(&new, &dst).map_err(|e| e.to_string())?;
                Ok(dst.to_string_lossy().into_owned())
            }
            _ => {
                let _ = std::fs::remove_file(&new);
                Err(t("image_invalid").to_string())
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Own background picture of the window: converted to JPEG (at most 2560 px on its longer side, first
/// frame of an animation) and stored under a new name. Returns that name and the path for the preview;
/// the settings take the name with "Apply" (pictures no setting uses are removed then and at the start).
#[tauri::command]
async fn store_background(app: AppHandle, request: tauri::ipc::Request<'_>) -> Result<(String, String), String> {
    let (data, name) = upload(&request, 40_000_000)?;
    let ext = Path::new(&name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !["png", "jpg", "jpeg", "webp", "bmp", "gif", "avif", "jfif"].contains(&ext.as_str()) {
        return Err(t("image_invalid").into());
    }
    let ffmpeg = state(&app).recorder.ensure_ffmpeg()?;
    tauri::async_runtime::spawn_blocking(move || {
        let dir = config::local_dir();
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let name = format!("background-{stamp}.jpg");
        // (Its own name for each upload: two quick ones would else write and remove each other's.)
        let tmp = dir.join(format!("background-upload-{stamp}.{ext}"));
        let dst = dir.join(&name);
        std::fs::write(&tmp, &data).map_err(|e| e.to_string())?;
        let out = util::run(util::background_command(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(util::input(&tmp))
            .args(["-frames:v", "1", "-vf",
                   "scale='min(2560,iw)':'min(2560,ih)':force_original_aspect_ratio=decrease:flags=lanczos,format=yuvj420p",
                   "-q:v", "3"])
            .arg(&dst));
        let _ = std::fs::remove_file(&tmp);
        match out {
            Ok(o) if o.status.success() && dst.metadata().map(|m| m.len() > 0).unwrap_or(false) => {
                log::info!("background picture: {name} ({} bytes in)", data.len());
                Ok((name, dst.to_string_lossy().into_owned()))
            }
            _ => {
                let _ = std::fs::remove_file(&dst);
                Err(t("image_invalid").to_string())
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Remove background pictures other than `keep` (the one the settings use).
fn cleanup_backgrounds(keep: &str) {
    if let Ok(rd) = std::fs::read_dir(config::local_dir()) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name != keep && (config::is_background_name(&name) || name.starts_with("background-upload")) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// Transition and music of montages (dialog before a montage). `music`: file name in the music
/// folder, "" = no music (the stored file is removed).
#[tauri::command(async)]
fn save_montage_options(app: AppHandle, transition: String, music: String, music_volume: f32, game_volume: f32)
                        -> Result<Config, String> {
    // (Not in the middle of "Apply": that writes the file before it changes the settings in memory.)
    let _turn = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
    let st = state(&app);
    // (Changed and written on a copy: the settings in memory stay locked only for a moment, and stay as on disk
    // if writing fails.)
    let mut cfg = st.cfg.lock().unwrap().clone();
    cfg.montage_transition = if exports::TRANSITIONS.contains(&transition.as_str()) { transition } else { "fade".into() };
    let safe = util::safe_filename(&music) == music;
    cfg.montage_music = if safe && !music.is_empty() && config::music_dir().join(&music).is_file() { music } else { String::new() };
    cfg.montage_music_volume = if music_volume.is_finite() { music_volume.clamp(0.0, 1.0) } else { 0.5 };
    cfg.montage_game_volume = if game_volume.is_finite() { game_volume.clamp(0.0, 1.0) } else { 0.8 };
    cfg.save().map_err(|e| e.to_string())?;
    *st.cfg.lock().unwrap() = cfg.clone();
    Ok(cfg)
}

/// Remove music files other than `keep` (the one the settings use). Only at start: while the app
/// runs, the settings page and the montage dialog may each hold a picked file that is not saved yet.
fn cleanup_music(keep: &str) {
    if let Ok(rd) = std::fs::read_dir(config::music_dir()) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy() != keep {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

#[tauri::command(async)]
fn set_favorite(app: AppHandle, path: String, on: bool) {
    library::set_favorite(&library::key(&clip_root(&app), Path::new(&path)), on);
}

#[tauri::command(async)]
fn set_tags(app: AppHandle, path: String, tags: Vec<String>) {
    library::set_tags(&library::key(&clip_root(&app), Path::new(&path)), tags);
}

#[tauri::command]
async fn cleanup_now(app: AppHandle) -> (usize, u64) {
    let cfg = state(&app).cfg.lock().unwrap().clone();
    tauri::async_runtime::spawn_blocking(move || library::cleanup(&cfg)).await.unwrap_or((0, 0))
}

#[tauri::command(async)]
fn take_screenshot(app: AppHandle) {
    screenshot_flow(app);
}

#[tauri::command(async)]
fn list_monitors() -> Vec<display::Output> {
    display::outputs()
}

fn start_recording(app: &AppHandle) {
    if QUITTING.load(Ordering::SeqCst) {
        return; // (it is being stopped for good)
    }
    set_status(app, "starting", t("status_starting"));
    let rec = state(app).recorder.clone();
    std::thread::spawn(move || rec.start());
}

fn toggle_recording_flow(app: &AppHandle) {
    let st = state(app);
    let starting = st.status.lock().unwrap().0 == "starting";
    if st.recorder.running() || starting {
        if let Some(g) = st.game.lock().unwrap().as_ref() {
            *st.suppress_pid.lock().unwrap() = Some(g.pid);
        }
        st.auto_started.store(false, Ordering::SeqCst);
        let rec = st.recorder.clone();
        std::thread::spawn(move || {
            // What was about to become a clip: before the recording ends (like at the end of a game or an update). (It
            // is counted as being saved already when flush returns: see save_clip_flow.)
            if events::flush(true) {
                rec.wait_saved(std::time::Duration::from_secs(20));
            }
            rec.stop();
        });
    } else {
        // By hand: it does not end with the game, and it is looked after like one that started by itself. Unless it
        // stands in for the start with the game, which failed: then it ends with the game as that one would have (the
        // friend of a user went on recording the whole monitor after the game).
        // (One lock at a time.)
        let auto_game = st.cfg.lock().unwrap().auto_game;
        let game = st.game.lock().unwrap().is_some();
        let failed = st.status.lock().unwrap().0 == "error";
        let stands_in = auto_game && game && failed;
        st.auto_started.store(stands_in, Ordering::SeqCst);
        *st.suppress_pid.lock().unwrap() = None;
        start_recording(app);
    }
}

fn save_clip_flow(app: AppHandle, seconds: Option<u32>, label: Option<String>) {
    if !state(&app).recorder.running() {
        log::info!("no clip: nothing is being recorded");
        let cfg = state(&app).cfg.lock().unwrap().clone();
        if cfg.sound_feedback {
            sound::play(Sound::Failed, cfg.sound_volume);
        }
        notify(&app, t("no_clip_title"), t("no_clip"));
        return;
    }
    // Counted before the thread starts: a stop right after this (the end of a game, quitting; events::flush calls this
    // before it returns) waits for the clip instead of emptying the buffer under it.
    let saving = state(&app).recorder.begin_save();
    let _ = app.emit("saving", true);
    std::thread::spawn(move || {
        let length = seconds.unwrap_or(state(&app).cfg.lock().unwrap().clip_seconds);
        let res = if blocked_for(length) {
            let game = state(&app).game.lock().unwrap().as_ref().map(|g| g.name.clone()).unwrap_or_default();
            Err(tf("blocked_text", &[("game", &game)]))
        } else {
            state(&app).recorder.save_clip(seconds, label.as_deref())
        };
        drop(saving); // (the buffer is not needed any more)
        let cfg = state(&app).cfg.lock().unwrap().clone();
        if res.is_ok() && cfg.overlay {
            let text = match &label {
                Some(l) => tf("overlay_auto", &[("l", l)]),
                None => tf("overlay_saved", &[("s", &seconds.unwrap_or(cfg.clip_seconds).to_string())]),
            };
            overlay::show(&text, game_window(&app));
        }
        if cfg.sound_feedback {
            sound::play(if res.is_ok() { Sound::Saved } else { Sound::Failed }, cfg.sound_volume);
        }
        match &res {
            Ok(p) => {
                push_clip(&app, p, if label.is_some() { "push_best" } else { "push_clip" }, label.is_some());
                *state(&app).last_clip.lock().unwrap() = Some(p.file_name().unwrap_or_default().to_string_lossy().into_owned());
                notify_unless(&app, cfg.overlay, t("saved_title"),
                              &tf("saved", &[("name", &p.file_name().unwrap_or_default().to_string_lossy())]))
            }
            Err(e) => {
                log::error!("save clip: {e}");
                notify(&app, t("save_failed_title"), e)
            }
        }
        let _ = app.emit("clip-saved", ClipSaved {
            path: res.as_ref().ok().map(|p| p.to_string_lossy().into_owned()),
            error: res.err(),
        });
    });
}

fn autostart_enabled() -> bool {
    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(RUN_KEY)
        .and_then(|k| k.get_value::<String, _>(config::APP_NAME))
        .is_ok()
}

fn set_autostart(on: bool) -> std::io::Result<()> {
    if util::is_test_copy() {
        return Ok(()); // the entry is the one of the real ClipTool
    }
    if util::is_packaged() {
        return Ok(()); // Store version: Windows' autostart settings (startup task in the package)
    }
    let key = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey_with_flags(RUN_KEY, winreg::enums::KEY_SET_VALUE)?;
    if on {
        let exe = std::env::current_exe()?;
        key.set_value(config::APP_NAME, &format!("\"{}\" --minimized", exe.display()))
    } else {
        match key.delete_value(config::APP_NAME) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

fn file_key(p: &Path) -> Option<String> {
    let m = p.metadata().ok()?;
    let mtime = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
    Some(format!("{:x}", md5::compute(format!("{}|{}|{}", p.display(), mtime, m.len()))))
}

/// Thumbnail and length of a clip, as far as they are known already. Remembered until the file changes:
/// the clip list, the statistics and the phone ask for all clips at once.
fn cached_meta(p: &Path) -> (Option<PathBuf>, Option<f64>) {
    type Known = (u64, std::time::SystemTime, PathBuf, Option<f64>);
    static KNOWN: OnceLock<Mutex<HashMap<PathBuf, Known>>> = OnceLock::new();
    let known = KNOWN.get_or_init(Default::default);
    let Some((len, at)) = p.metadata().ok().and_then(|m| Some((m.len(), m.modified().ok()?))) else { return (None, None) };
    let hit = known.lock().unwrap().get(p).filter(|k| k.0 == len && k.1 == at).map(|k| (k.2.clone(), k.3));
    if let Some((thumb, dur)) = hit {
        if thumb.exists() {
            return (Some(thumb), dur);
        }
    }
    let Some(key) = file_key(p) else { return (None, None) };
    let thumb = Some(config::thumb_dir().join(format!("{key}.jpg"))).filter(|t| t.metadata().is_ok_and(|m| m.len() > 0));
    let dur: Option<f64> = std::fs::read_to_string(config::thumb_dir().join(format!("{key}.txt"))).ok()
        .and_then(|s| s.trim().parse().ok());
    if let (Some(t), true) = (&thumb, dur.is_some() || is_image(p)) {
        let mut k = known.lock().unwrap();
        if k.len() > 20_000 {
            k.clear(); // deleted and renamed files stay in it otherwise
        }
        k.insert(p.to_path_buf(), (len, at, t.clone(), dur));
    }
    (thumb, dur)
}

/// A screenshot (everything else in the clip folder is a video).
fn is_image(p: &Path) -> bool {
    p.extension().map(|x| x.eq_ignore_ascii_case("png")).unwrap_or(false)
}

/// (game, unix time, title) from "VALORANT_2026-11-28_21-40-12.mp4".
fn describe(p: &Path, mtime: i64) -> (String, i64, String) {
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    static NAME: OnceLock<regex::Regex> = OnceLock::new();
    let re = NAME.get_or_init(|| regex::Regex::new(r"^(.+?)_(\d{4}-\d{2}-\d{2})_(\d{2}-\d{2}-\d{2})").unwrap());
    // An empty game means "other"; the interface shows it in the chosen language.
    let Some(c) = re.captures(&stem) else { return (String::new(), mtime, stem) };
    let game = c[1].to_string();
    let dt = chrono::NaiveDateTime::parse_from_str(&format!("{} {}", &c[2], &c[3]), "%Y-%m-%d %H-%M-%S")
        .ok()
        .and_then(|d| d.and_local_timezone(chrono::Local).single())
        .map(|d| d.timestamp())
        .unwrap_or(mtime);
    let rest = stem[c.get(0).unwrap().end()..].trim_matches(|ch| ch == '_' || ch == ' ').replace('_', " ");
    let title = if rest.is_empty() { game.clone() } else { format!("{game} · {rest}") };
    (game, dt, title)
}

// ----------------------------------------------------------------- commands
#[tauri::command(async)]
fn get_info(app: AppHandle) -> AppInfo {
    let st = state(&app);
    let cfg = st.cfg.lock().unwrap().clone();
    let (s, m) = st.status.lock().unwrap().clone();
    let hotkey_error = st.hotkey_error.lock().unwrap().clone();
    let game = st.game.lock().unwrap().as_ref().map(|g| g.name.clone());
    let update = st.update.lock().unwrap().clone();
    let cs2 = st.cs2_status.lock().unwrap().clone();
    let session = st.recorder.session_info();
    let stream_error = st.recorder.stream_error.lock().unwrap().clone();
    let mic_access = mic::access();
    // (Read in any case: that is what notices that Windows allows it now.)
    let border_now = border_access(&app);
    let border_shows = if st.recorder.running() { st.recorder.bordered.load(Ordering::SeqCst) } else { cfg.capture_window };
    let border = if border_shows { border_now } else { border::Access::Allowed };
    AppInfo {
        state: s,
        message: m,
        running: st.recorder.running(),
        blocked: BLOCKED.lock().unwrap().is_some(),
        buffered: st.recorder.buffered_seconds().min(cfg.buffer_seconds),
        buffer_total: cfg.buffer_seconds,
        fresh: WINDOWS.load(Ordering::SeqCst) <= 1,
        ram_mb: (buffer::total_ram() / 1_000_000) as u32,
        hotkey: cfg.hotkey,
        hotkey_error,
        clip_seconds: cfg.clip_seconds,
        output_dir: cfg.output_dir,
        version: env!("CARGO_PKG_VERSION").into(),
        lang: i18n::current().into(),
        game,
        theme: cfg.theme,
        update,
        updating: st.updating.load(Ordering::SeqCst),
        hotkey_long: cfg.hotkey_long,
        hotkey_screenshot: cfg.hotkey_screenshot,
        clip_seconds_long: cfg.clip_seconds_long,
        cs2,
        hotkey_marker: cfg.hotkey_marker,
        watermark_file: Some(watermark::image_file()).filter(|p| p.is_file()).map(|p| p.to_string_lossy().into_owned()),
        background_file: config::background_file(&cfg.background).filter(|p| p.is_file()).map(|p| p.to_string_lossy().into_owned()),
        packaged: util::is_packaged(),
        buffer_ram: st.recorder.running() && st.recorder.in_ram(),
        buffer_mb: (st.recorder.buffer_bytes() / 1_000_000) as u32,
        hdr: st.recorder.running() && st.recorder.hdr_active.load(Ordering::SeqCst),
        session_secs: session.map(|s| s.0),
        session_mb: session.map(|s| (s.1 / 1_000_000) as u32),
        streaming: st.recorder.streaming(),
        stream_secs: st.recorder.stream_seconds(),
        stream_error,
        mic_access: mic_access.name().into(),
        border_access: border.name().into(),
        hotkey_replay: cfg.hotkey_replay,
        hotkey_session: cfg.hotkey_session,
        hotkey_stream: cfg.hotkey_stream,
    }
}

#[tauri::command(async)]
fn get_config(app: AppHandle) -> Config {
    state(&app).cfg.lock().unwrap().clone()
}

#[tauri::command(async)]
fn get_encoder(app: AppHandle) -> String {
    state(&app).recorder.encoder_name.lock().unwrap().clone()
}

#[tauri::command(async)]
fn list_devices() -> (Vec<String>, Vec<String>) {
    audio::list_devices()
}

/// Programs that have sound open now, for the choice of apps in the clip.
#[tauri::command(async)]
fn playing_apps(app: AppHandle) -> Vec<String> {
    let game = *state(&app).recorder.current_pid.lock().unwrap();
    audio::playing_apps(game)
}

/// Icons of programs for the mixer (exe file -> PNG data URL), of those that run now or ran before.
#[tauri::command(async)]
fn app_icons(exes: Vec<String>) -> std::collections::HashMap<String, String> {
    icons::icons(&exes)
}

/// Levels for the mixer of the settings: asked many times a second while it is shown.
#[tauri::command(async)]
fn audio_levels(app: AppHandle) -> audio::Levels {
    let st = state(&app);
    // (The game of the recording; without one the game that runs now.)
    let game = if st.recorder.running() { *st.recorder.current_pid.lock().unwrap() } else { *st.recorder.game_pid.lock().unwrap() };
    let apps = audio::app_sound(&st.cfg.lock().unwrap());
    audio::levels(game, !(apps && game.is_some()))
}

#[tauri::command(async)]
fn get_autostart() -> bool {
    autostart_enabled()
}

/// A folder clips can be saved to: there (made if not) and writable.
fn usable_folder(dir: &str) -> bool {
    let d = Path::new(dir);
    if !d.is_absolute() || std::fs::create_dir_all(d).is_err() {
        return false;
    }
    let probe = d.join(format!(".cliptool-{}.tmp", std::process::id()));
    let ok = std::fs::write(&probe, b"x").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

#[tauri::command(async)]
fn apply_settings(app: AppHandle, cfg: Config, autostart: bool) -> Result<(), String> {
    let _turn = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
    if QUITTING.load(Ordering::SeqCst) {
        return Err(t("tip_quitting").into()); // (nothing may start again now)
    }
    let st = state(&app);
    let old = st.cfg.lock().unwrap().clone();
    let mut new = cfg;
    // Which program runs as ffmpeg is not up to the page.
    new.ffmpeg_path = old.ffmpeg_path.clone();
    new.output_dir = new.output_dir.trim().to_string();
    if new.output_dir != old.output_dir && !usable_folder(&new.output_dir) {
        return Err(t("folder_unusable").into());
    }
    new.fix_numbers();
    new.fix_buffer();
    if config::background_file(&new.background).is_some_and(|p| !p.is_file()) {
        new.background.clear(); // (stored by store_background first)
    }
    new.replay_seconds = new.replay_seconds.clamp(5, 30);
    new.sound_volume = new.sound_volume.clamp(5, 100);
    new.max_bitrate_mbps = new.max_bitrate_mbps.clamp(5, MAX_MBPS);
    new.stream_bitrate_kbps = new.stream_bitrate_kbps.clamp(1000, stream_limits(&new.stream_service).0);
    let keys: Vec<&String> = [&new.hotkey, &new.hotkey_long, &new.hotkey_screenshot, &new.hotkey_marker, &new.hotkey_replay,
                              &new.hotkey_session, &new.hotkey_stream].into_iter()
        .filter(|k| !k.trim().is_empty()).collect();
    for k in &keys {
        hotkey::parse(k)?;
    }
    // (By what they are, not how they are written: "Ctrl+Alt+F9" and "alt+ctrl+f9" are one key, it would do both.)
    let norm: Vec<_> = keys.iter().map(|k| hotkey::identity(k)).collect();
    if (1..norm.len()).any(|i| norm[..i].contains(&norm[i])) {
        return Err(t("hotkey_duplicate").into());
    }
    new.save().map_err(|e| e.to_string())?;
    *st.cfg.lock().unwrap() = new.clone();
    audio::set_mix(&new); // (a recording takes the volumes at once and the apps within seconds, without a restart)
    if new.background != old.background {
        cleanup_backgrounds(&new.background);
    }
    if new.theme != old.theme {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.set_theme(theme_of(&new.theme));
            let _ = w.set_background_color(Some(window_color(&new.theme)));
        }
    }
    if new.language != old.language {
        i18n::set(&new.language);
        refresh_tray_texts(&app);
    }
    if let Err(e) = set_autostart(autostart) {
        log::error!("autostart: {e}");
    }
    if new.auto_clips && !old.auto_clips {
        *st.cs2_status.lock().unwrap() = events::install_cs2();
    }
    // Only what changed, or did not work so far. (Whether they work, the page says after "Apply".)
    register_hotkey(&app, false);
    if new.output_dir != old.output_dir {
        allow_asset_dir(&app, Path::new(&new.output_dir));
    }
    // (A restart for it would throw away what is in the buffer: only if there is no other way.)
    let too_big = new.buffer_seconds != old.buffer_seconds && !st.recorder.resize_buffer(&new);
    CAPTURING.store(false, Ordering::SeqCst); // (register_hotkey below, or in hotkey_capture)
    if new.remote_enabled != old.remote_enabled || (new.remote_enabled && new.language != old.language) {
        if let Err(e) = apply_remote(&app) {
            log::warn!("remote control: {e}");
        }
    } else if new.relay_code != old.relay_code || new.away_enabled != old.away_enabled || new.away_control != old.away_control {
        apply_tunnel(&app);
    }
    if new.mic && !old.mic {
        ask_mic(&app, false);
    }
    if new.capture_window && !old.capture_window {
        ask_border(&app, false);
    }
    let starting = st.status.lock().unwrap().0 == "starting";
    // Stream settings changed while live: go on with the new ones (restarts the recording).
    let stream_changed = new.stream_service != old.stream_service || new.stream_server != old.stream_server
        || new.stream_key != old.stream_key || new.stream_bitrate_kbps != old.stream_bitrate_kbps
        || new.stream_height != old.stream_height || new.stream_fps != old.stream_fps;
    let overlay_changed = new.twitch_channel != old.twitch_channel || new.overlay_chat != old.overlay_chat
        || new.overlay_alerts != old.overlay_alerts || new.overlay_text != old.overlay_text
        || new.overlay_chat_pos != old.overlay_chat_pos;
    if (stream_changed || overlay_changed) && st.recorder.streaming() {
        start_chat(&app, &new);
        if let Ok(target) = stream_target(&new) {
            set_status(&app, "starting", t("status_restarting"));
            let rec = st.recorder.clone();
            std::thread::spawn(move || rec.set_stream(Some(target)));
            return Ok(());
        }
    }
    if (too_big || old.needs_restart(&new)) && (st.recorder.running() || starting) {
        log::info!("settings changed, restarting recording");
        set_status(&app, "starting", t("status_restarting"));
        let rec = st.recorder.clone();
        std::thread::spawn(move || {
            rec.restart();
        });
    }
    Ok(())
}

#[tauri::command(async)]
fn toggle_recording(app: AppHandle) {
    toggle_recording_flow(&app);
}

/// "Listen" in the settings: the sound of a saved clip.
#[tauri::command(async)]
fn test_sound(volume: u32) {
    sound::play(Sound::Saved, volume.clamp(5, 100));
}

#[tauri::command(async)]
fn save_clip(app: AppHandle) {
    save_clip_flow(app, None, None);
}

#[tauri::command(async)]
fn hotkey_capture(app: AppHandle, active: bool) {
    let _turn = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
    if active {
        CAPTURING.store(true, Ordering::SeqCst);
        let old = std::mem::take(&mut *state(&app).hotkeys.lock().unwrap()); // otherwise the hotkey fires instead of reaching the page
        drop(old);
    } else if CAPTURING.swap(false, Ordering::SeqCst) {
        register_hotkey(&app, true);
    }
}

#[tauri::command(async)]
fn list_clips(app: AppHandle) -> Vec<ClipInfo> {
    let root = clip_root(&app);
    let _ = std::fs::create_dir_all(&root);
    let mut clips: Vec<ClipInfo> = library::files(&root)
        .into_iter()
        .filter_map(|(p, size, mtime)| {
            let image = is_image(&p);
            let (game, date, title) = describe(&p, mtime);
            let (thumb, duration) = cached_meta(&p);
            let k = library::key(&root, &p);
            Some(ClipInfo {
                path: p.to_string_lossy().into_owned(),
                file: p.file_name()?.to_string_lossy().into_owned(),
                title,
                game,
                date,
                size,
                thumb: thumb.map(|t| t.to_string_lossy().into_owned()),
                duration,
                kind: if image { "image" } else { "video" }.into(),
                favorite: library::is_favorite(&k),
                tags: library::tags(&k),
                markers: library::markers(&k),
            })
        })
        .collect();
    clips.sort_by(|a, b| b.date.cmp(&a.date));
    clips
}

#[tauri::command]
async fn clip_meta(app: AppHandle, path: String) -> Result<ClipMeta, String> {
    let ffmpeg = state(&app).recorder.ensure_ffmpeg()?;
    tauri::async_runtime::spawn_blocking(move || {
        let p = clip_path(&app, &path)?;
        let key = file_key(&p).ok_or_else(|| t("file_missing").to_string())?;
        let thumb = config::thumb_dir().join(format!("{key}.jpg"));
        if !thumb.metadata().is_ok_and(|m| m.len() > 0) {
            media::make_thumbnail(&ffmpeg, &p, &thumb);
        }
        let meta = config::thumb_dir().join(format!("{key}.txt"));
        let duration = if is_image(&p) {
            None
        } else {
            std::fs::read_to_string(&meta).ok().and_then(|s| s.trim().parse().ok()).or_else(|| {
                let d = media::probe_duration(&ffmpeg, &p)?;
                let _ = std::fs::write(&meta, d.to_string());
                Some(d)
            })
        };
        Ok(ClipMeta { thumb: thumb.exists().then(|| thumb.to_string_lossy().into_owned()), duration })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
fn clip_action(app: AppHandle, action: String, path: String) -> Result<(), String> {
    match action.as_str() {
        "reveal" => util::show_in_explorer(&clip_path(&app, &path)?),
        // In the player Windows has for it (a clip ClipTool's page cannot play, see "cannot_play").
        "open" => util::shell_open(&clip_path(&app, &path)?),
        "copy" => {
            util::copy_file_to_clipboard(&clip_path(&app, &path)?)?;
            notify(&app, "ClipTool", t("copied"));
        }
        "delete" => {
            let p = clip_path(&app, &path)?;
            if !util::move_to_recycle_bin(&p, true) {
                return Err(t("delete_failed").into());
            }
            library::removed(&library::key(&clip_root(&app), &p));
        }
        "folder" => {
            let d = PathBuf::from(&state(&app).cfg.lock().unwrap().output_dir);
            let _ = std::fs::create_dir_all(&d);
            // Only a folder: a file here would be started.
            if d.is_dir() {
                util::shell_open(&d);
            }
        }
        "logs" => util::shell_open(&util::real_path(&config::app_dir())),
        // The microphone: let Windows ask (Store version), or its page in the Windows settings.
        "mic_ask" => ask_mic(&app, true),
        "mic_settings" => util::open_url(MIC_SETTINGS),
        // The yellow border around a recorded window: the same two ways.
        "border_ask" => ask_border(&app, true),
        "border_settings" => util::open_url(border::SETTINGS),
        // A share link in the browser (only web links).
        "url" if path.starts_with("https://") && !path.contains(char::is_whitespace) => util::open_url(&path),
        other => return Err(format!("unbekannte Aktion {other}")),
    }
    Ok(())
}

/// Several clips on the clipboard as files, in one go (paste into Discord, Explorer, ...).
#[tauri::command(async)]
fn copy_clips(app: AppHandle, paths: Vec<String>) -> Result<(), String> {
    // (One that is gone meanwhile, deleted in Explorer or by the cleanup, does not keep the others from the clipboard.)
    let list: Vec<PathBuf> = paths.iter().filter_map(|p| clip_path(&app, p).ok()).collect();
    if list.is_empty() {
        return Err(t("file_missing").into());
    }
    util::copy_files_to_clipboard(&list.iter().map(PathBuf::as_path).collect::<Vec<_>>())
}

/// Text on the clipboard (the links of several clips): the page itself may not write there when its window is in
/// the background, which it often is after minutes of uploads.
#[tauri::command(async)]
fn copy_text(text: String) -> Result<(), String> {
    util::copy_text_to_clipboard(&text)
}

/// Several clips into the recycle bin, in one go.
#[tauri::command]
async fn delete_clips(app: AppHandle, paths: Vec<String>) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        // (What is gone already does not keep the others from being deleted.)
        let list: Vec<PathBuf> = paths.iter().filter_map(|p| clip_path(&app, p).ok()).collect();
        let ok = util::move_all_to_recycle_bin(&list, true);
        let root = clip_root(&app);
        list.iter().filter(|p| !p.exists()).for_each(|p| library::removed(&library::key(&root, p)));
        if ok { Ok(()) } else { Err(t("delete_failed").into()) }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
fn rename_clip(app: AppHandle, path: String, name: String) -> Result<String, String> {
    let p = clip_path(&app, &path)?;
    let name = util::safe_filename(&name);
    if name.is_empty() {
        return Err(t("invalid_name").into());
    }
    let ext = p.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "mp4".into());
    let target = p.with_file_name(format!("{name}.{ext}"));
    if target == p {
        return Ok(path);
    }
    // (Only other capital letters: that is the file itself.)
    if target.exists() && !same_name(&target, &p) {
        return Err(t("name_exists").into());
    }
    std::fs::rename(&p, &target).map_err(|e| e.to_string())?;
    let root = clip_root(&app);
    library::renamed(&library::key(&root, &p), &library::key(&root, &target));
    Ok(target.to_string_lossy().into_owned())
}

#[tauri::command]
async fn trim_clip(app: AppHandle, path: String, start: f64, end: f64) -> Result<String, String> {
    let rec = state(&app).recorder.clone();
    let quality = state(&app).cfg.lock().unwrap().quality;
    tauri::async_runtime::spawn_blocking(move || {
        let ffmpeg = rec.ensure_ffmpeg()?;
        let (fam, enc) = rec.pick_encoder()?;
        let src = clip_path(&app, &path)?;
        let dst = exports::sibling(&src, t("trim_suffix"), "mp4");
        let mark = mark_for(&app, &src);
        media::export_trim(&ffmpeg, &src, &dst, start, end, &media::encode_args(&fam, &enc, quality.saturating_sub(2).max(14)), mark.as_ref())?;
        note_mark(&app, &src, &dst, mark.is_some());
        Ok(dst.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn preview_monitor(app: AppHandle, monitor: u32) -> Result<String, String> {
    let rec = state(&app).recorder.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let png = config::local_dir().join("monitor_preview.png");
        rec.grab_preview(monitor, &png)?;
        Ok(png.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
fn quit_app(app: AppHandle) {
    quit(&app);
}

/// ClipTool was started again (Start menu, desktop, or the autostart of a second installation, Store and GitHub): the
/// one that runs opens its window. Not for an autostart (no window at the start of Windows). While this one is ending,
/// the new start comes after it.
fn second_start(app: &AppHandle, args: &[String]) {
    if args.iter().any(|a| a == "--minimized") {
        return;
    }
    if QUITTING.load(Ordering::SeqCst) {
        // (Right away: the new one waits until this one is gone. Left to the end of quitting, a start in its last
        // moment would be lost.) Also when it is the one started here, which waited too long for this one's end:
        // one more that waits.
        let mine = args.iter().any(|a| a.strip_prefix(AFTER).and_then(|p| p.parse::<u32>().ok()) == Some(std::process::id()));
        if !START_AGAIN.swap(true, Ordering::SeqCst) || mine {
            log::info!("started again while ending: starts anew afterwards");
            start_again();
        }
    } else {
        show_window(app);
    }
}

/// See `second_start`.
static START_AGAIN: AtomicBool = AtomicBool::new(false);
/// "--after=<process id>": started by one that was ending; it waits until that one is gone.
const AFTER: &str = "--after=";

/// A new ClipTool, which waits until this one has ended (it would end at once otherwise: there is one already).
fn start_again() {
    let started = std::env::current_exe()
        .and_then(|exe| std::process::Command::new(exe).arg(format!("{AFTER}{}", std::process::id())).spawn());
    if let Err(e) = started {
        log::warn!("start again: {e}");
    }
}

fn quit(app: &AppHandle) {
    if QUITTING.swap(true, Ordering::SeqCst) {
        return;
    }
    SHOW_WHEN_READY.store(false, Ordering::SeqCst);
    BACKGROUND_STOP.store(true, Ordering::SeqCst);
    let h = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(w) = h.get_webview_window("main") {
            let _ = w.hide();
            page_active(&h, false); // (a session being finished can take a while)
        }
        if let Some(tray) = h.tray_by_id("main") {
            let _ = tray.set_tooltip(Some(t("tip_quitting")));
        }
    });
    let app = app.clone();
    // (Not on the main thread: what is waited for here may want something from it.)
    std::thread::spawn(move || {
        let st = state(&app);
        // (After a change of the settings that is under way: it would register its hotkeys again.)
        let turn = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
        let keys = std::mem::take(&mut *st.hotkeys.lock().unwrap());
        drop(turn);
        drop(keys);
        // A clip that was about to be made, and one that is being saved.
        events::flush(true);
        std::thread::sleep(std::time::Duration::from_millis(100));
        st.recorder.wait_saved(std::time::Duration::from_secs(20));
        chat::stop();
        tunnel::stop();
        remote::stop();
        phone::stop();
        replay::hide(&app);
        st.recorder.stop();
        // A session file being finished would be cut off. (If it takes too long, it is finished at the next start.)
        recorder::wait_finishing(std::time::Duration::from_secs(120));
        Recorder::clean_buffer();
        app.exit(0);
    });
}

// -------------------------------------------------------------------- setup
fn init_logging() {
    let _ = std::fs::create_dir_all(config::app_dir());
    let log = config::log_file();
    // (Not if ClipTool runs already: this second start ends in a moment, and the log belongs to the other one.)
    if util::only_one("ClipTool-log") && log.metadata().map(|m| m.len() > 1_000_000).unwrap_or(false) {
        let _ = std::fs::rename(&log, log.with_extension("log.1"));
    }
    if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&log) {
        let cfg = simplelog::ConfigBuilder::new()
            .set_time_format_rfc3339()
            .set_time_offset_to_local()
            .unwrap_or_else(|b| b)
            .build();
        let _ = simplelog::WriteLogger::init(log::LevelFilter::Info, cfg, f);
    }
    std::panic::set_hook(Box::new(|info| log::error!("panic: {info}")));
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", t("tray_open"), true, None::<&str>)?;
    let save = MenuItem::with_id(app, "save", t("tray_save"), true, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", t("tray_start"), true, None::<&str>)?;
    let folder = MenuItem::with_id(app, "folder", t("tray_folder"), true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let exit = MenuItem::with_id(app, "quit", t("tray_quit"), true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &save, &toggle, &folder, &sep, &exit])?;
    *state(app).tray_items.lock().unwrap() = vec![open.clone(), save.clone(), folder.clone(), exit.clone()];
    *state(app).tray_toggle.lock().unwrap() = Some(toggle);
    TrayIconBuilder::with_id("main")
        .icon(Image::from_bytes(include_bytes!("../icons/icon.png"))?)
        .tooltip("ClipTool")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, ev| match ev.id().as_ref() {
            "open" => show_window(app),
            "save" => save_clip_flow(app.clone(), None, None),
            "toggle" => toggle_recording_flow(app),
            "folder" => {
                // (Not on this thread, the one of all windows: a folder on a drive that is gone can take long to answer.)
                let app = app.clone();
                std::thread::spawn(move || {
                    let _ = clip_action(app, "folder".into(), String::new());
                });
            }
            "quit" => quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, ev| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                show_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

fn main() {
    // Started by one that was ending (see `start_again`): only once it is gone.
    if let Some(pid) = std::env::args().find_map(|a| a.strip_prefix(AFTER).and_then(|p| p.parse::<u32>().ok())) {
        // (Ending may take up to 20 s for a clip and 120 s for a session file.)
        let until = std::time::Instant::now() + std::time::Duration::from_secs(180);
        while games::process_alive(pid) && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    init_logging();
    let cfg = Arc::new(Mutex::new(Config::load()));
    i18n::set(&cfg.lock().unwrap().language);
    audio::set_mix(&cfg.lock().unwrap());

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| second_start(app, &args)))
        .plugin(tauri_plugin_notification::init())
        .setup(move |app| {
            let handle = app.handle().clone();
            let h2 = handle.clone();
            let recorder = Recorder::new(cfg.clone(), Arc::new(move |s: &str, m: &str| set_status(&h2, s, m)));
            app.manage(AppState {
                cfg: cfg.clone(),
                recorder,
                hotkeys: Mutex::new(Vec::new()),
                hotkey_error: Mutex::new(None),
                status: Mutex::new(("stopped".into(), t("status_off").into())),
                tray_toggle: Mutex::new(None),
                tray_items: Mutex::new(Vec::new()),
                game: Mutex::new(None),
                suppress_pid: Mutex::new(None),
                auto_started: AtomicBool::new(false),
                update: Mutex::new(None),
                updating: AtomicBool::new(false),
                cs2_status: Mutex::new(String::new()),
                bestof_busy: AtomicBool::new(false),
                tray_hint_shown: AtomicBool::new(false),
                session_auto: AtomicBool::new(false),
                game_since: Mutex::new(None),
                last_session: Mutex::new(None),
                last_clip: Mutex::new(None),
            });
            let he = handle.clone();
            state(&handle).recorder.set_events(Arc::new(move |e| recorder_event(&he, e)));
            // Folders the pages may show files from, before the first page loads.
            let out_dir = cfg.lock().unwrap().output_dir.clone();
            // (In the background: the folder may be on a drive that has to wake up, or that is not there.)
            let (dir, h, rec, now) = (PathBuf::from(&out_dir), handle.clone(), state(&handle).recorder.clone(), std::time::SystemTime::now());
            std::thread::spawn(move || {
                allow_asset_dir(&h, &dir);
                av1::clean(&dir, now);
                archive::clean(&dir);
                rec.recover_sessions(&dir, now);
            });
            Recorder::clean_buffer();
            allow_asset_dir(&handle, &config::thumb_dir());
            allow_asset_dir(&handle, &config::local_dir());
            allow_asset_dir(&handle, &std::env::temp_dir().join("ClipTool-Replay"));
            // Started with Windows (--minimized): no window until someone wants one.
            if !std::env::args().any(|a| a == "--minimized") {
                SHOW_WHEN_READY.store(true, Ordering::SeqCst);
                WINDOW.store(MAKING, Ordering::SeqCst);
                // (Not the end of ClipTool: without the window it records all the same, from the tray.)
                if let Err(e) = build_window(&handle) {
                    log::error!("window: {e}");
                    WINDOW.store(NONE, Ordering::SeqCst);
                    SHOW_WHEN_READY.store(false, Ordering::SeqCst);
                    tell_no_window(&e.to_string());
                }
            }
            build_tray(&handle)?;
            register_hotkey(&handle, true);
            if cfg.lock().unwrap().auto_clips {
                let h = handle.clone();
                std::thread::spawn(move || {
                    let r = events::install_cs2();
                    *state(&h).cs2_status.lock().unwrap() = r;
                });
            }
            let (hs, ha, hr) = (handle.clone(), handle.clone(), handle.clone());
            let (hv, hw, hn, hf) = (handle.clone(), handle.clone(), handle.clone(), handle.clone());
            events::start(
                // `secs` covers the whole group of kills plus a few seconds before the first one.
                Arc::new(move |label: String, secs: u32| save_clip_flow(hs.clone(), Some(secs.max(10)), Some(label))),
                Arc::new(move || {
                    let st = state(&ha);
                    let on = st.cfg.lock().unwrap().auto_clips;
                    on && st.recorder.running()
                }),
                Arc::new(move |game: &str| {
                    let cfg = state(&hr).cfg.lock().unwrap().clone();
                    match game {
                        "lol" => cfg.auto_lol,
                        "valorant" => cfg.auto_valorant,
                        _ => cfg.auto_cs2,
                    }
                }),
            );
            valorant::start(
                Arc::new(move || {
                    let st = state(&hv);
                    let on = st.cfg.lock().unwrap().auto_clips;
                    on && st.recorder.running()
                }),
                Arc::new(move || {
                    state(&hw).game.lock().unwrap().as_ref().filter(|g| g.name == "VALORANT").map(|g| g.hwnd)
                }),
                Arc::new(move || state(&hn).cfg.lock().unwrap().riot_name.clone()),
                Arc::new(move || state(&hf).recorder.ensure_ffmpeg().ok()),
            );
            let watcher = handle.clone();
            std::thread::spawn(move || game_watch(watcher));
            let updates = handle.clone();
            std::thread::spawn(move || update_watch(updates));
            let archiver = handle.clone();
            std::thread::spawn(move || archive_watch(archiver));
            if std::env::args().any(|a| a == "--updated") {
                notify(&handle, "ClipTool", &tf("updated", &[("v", env!("CARGO_PKG_VERSION"))]));
            }
            let c = cfg.lock().unwrap().clone();
            if !config::was_broken() {
                cleanup_music(&c.montage_music);
                cleanup_backgrounds(&c.background);
            }
            if c.remote_enabled {
                if let Err(e) = apply_remote(&handle) {
                    log::warn!("remote control: {e}");
                }
            }
            if c.mic {
                ask_mic(&handle, false);
            }
            // (Also without a question: what the setting says now, to notice when it changes.)
            if c.capture_window {
                ask_border(&handle, false);
            } else {
                border_access(&handle);
            }
            if c.start_buffer_on_launch {
                start_recording(&handle);
            }
            log::info!("ClipTool {} started", env!("CARGO_PKG_VERSION"));
            Ok(())
        })
        .on_window_event(|window, event| {
            let app = window.app_handle();
            if window.label() == "main" {
                // Minimizing and restoring change the size; the rest (another program shows the window) at least the focus.
                if let WindowEvent::Resized(_) | WindowEvent::Focused(true) = event {
                    sync_page(app);
                }
                // A hotkey was about to be chosen: without this none would work any more.
                if let WindowEvent::Focused(false) | WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed = event {
                    end_capture(app);
                }
                if let WindowEvent::Destroyed = event {
                    WINDOW.store(NONE, Ordering::SeqCst);
                    *CLOSED.lock().unwrap() = None;
                    phone::stop(); // (its dialog is gone)
                    let st = state(app);
                    let rec = &st.recorder;
                    if SHOW_WHEN_READY.load(Ordering::SeqCst) {
                        make_window(app); // asked for while it was going
                    } else if !(rec.running() && rec.in_ram()) {
                        // (Not with the replay buffer in memory: Windows would write it to the page file, during the
                        // game, and read it back for every clip.)
                        util::trim_memory_soon();
                    }
                }
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
                // (Only the main window: overlay and replay are shown past the library and must not be activated.)
                if window.label() == "main" && window.is_visible().unwrap_or(false) {
                    let _ = window.show(); // the same the other way round: another program has shown it
                    let _ = window.hide();
                }
                if window.label() == "main" {
                    page_active(app, false);
                    *CLOSED.lock().unwrap() = Some(std::time::Instant::now());
                }
                let notices = state(app).cfg.lock().unwrap().windows_notices;
                if notices && !state(app).tray_hint_shown.swap(true, Ordering::SeqCst) {
                    let hk = state(app).cfg.lock().unwrap().hotkey.to_uppercase();
                    let _ = app.notification().builder().title(t("tray_hint_title"))
                        .body(tf("tray_hint", &[("hk", &hk)])).show();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_info, get_config, get_encoder, list_devices, playing_apps, audio_levels, get_autostart, apply_settings, toggle_recording,
            save_clip, hotkey_capture, list_clips, clip_meta, clip_action, copy_clips, copy_text, delete_clips, rename_clip, trim_clip,
            preview_monitor, quit_app, list_monitors, check_update, install_update, export_clip, make_montage,
            share_discord, set_favorite, set_tags, cleanup_now, take_screenshot, render_edit, make_bestof,
            phone_share, phone_stop, upload_prepare, add_marker, find_highlights, get_stats, audio_tracks,
            subtitle_model_ready, download_subtitle_model, auto_subtitles, store_music, store_watermark, store_background, app_icons, save_montage_options,
            share_link, session_toggle, stream_toggle, replay_now, list_stickers, list_sounds, store_sticker, store_sound,
            sound_file, delete_asset, perf_data, archive_now, make_recap, remote_info, remote_new_link, ui_ready, clip_keyframes, wake_page,
            test_sound, page_busy, replay_playing
        ])
        .build(tauri::generate_context!())
        .expect("error while running ClipTool")
        .run(|_, event| {
            // No window left: ClipTool goes on (tray). It ends with app.exit only.
            if let tauri::RunEvent::ExitRequested { code: None, api, .. } = event {
                api.prevent_exit();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_addresses() {
        i18n::set("de");
        let cfg = |service: &str, server: &str, key: &str| Config {
            stream_service: service.into(), stream_server: server.into(), stream_key: key.into(), ..Config::default()
        };
        let t1 = stream_target(&cfg("twitch", "", " live_1_abc ")).unwrap();
        assert_eq!(t1.url, "rtmp://live.twitch.tv/app/live_1_abc");
        assert_eq!((t1.height, t1.fps, t1.bitrate_k), (1080, 60, 6000));
        assert_eq!(stream_target(&cfg("youtube", "", "abcd-efgh")).unwrap().url, "rtmp://a.rtmp.youtube.com/live2/abcd-efgh");
        assert_eq!(stream_target(&cfg("custom", "rtmps://x.example/live/", "")).unwrap().url, "rtmps://x.example/live");
        assert_eq!(stream_target(&cfg("twitch", "", "")).unwrap_err(), t("stream_no_key"));
        assert_eq!(stream_target(&cfg("twitch", "", "a|b")).unwrap_err(), t("stream_bad_key"));
        assert_eq!(stream_target(&cfg("twitch", "", "a b")).unwrap_err(), t("stream_bad_key"));
        assert_eq!(stream_target(&cfg("custom", "http://x", "k")).unwrap_err(), t("stream_bad_server"));
        // Odd values from config.json are brought into range.
        let mut c = cfg("twitch", "", "k");
        c.stream_height = 1000;
        c.stream_fps = 25;
        c.stream_bitrate_kbps = 90_000;
        let t2 = stream_target(&c).unwrap();
        assert_eq!((t2.height, t2.fps, t2.bitrate_k), (1080, 30, 50000));
        // A server of one's own takes more than Twitch and YouTube.
        let quality = |service: &str, height, fps, kbps| {
            let mut c = cfg(service, "rtmp://192.168.0.5/live", "k");
            (c.stream_height, c.stream_fps, c.stream_bitrate_kbps) = (height, fps, kbps);
            let t = stream_target(&c).unwrap();
            (t.height, t.fps, t.bitrate_k)
        };
        assert_eq!(quality("custom", 2160, 240, 500_000), (2160, 240, 500_000));
        assert_eq!(quality("custom", 1440, 144, 75_000), (1440, 144, 75_000));
        assert_eq!(quality("custom", 4320, 500, 900_000), (2160, 240, 500_000));
        for s in ["twitch", "youtube"] {
            assert_eq!(quality(s, 2160, 240, 500_000), (1440, 60, 50_000));
        }
    }
}

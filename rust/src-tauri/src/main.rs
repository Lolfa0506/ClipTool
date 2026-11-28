// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod config;
mod display;
mod games;
mod hotkey;
mod i18n;
mod media;
mod recorder;
mod updater;
mod util;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WindowEvent, Wry};
use tauri_plugin_notification::NotificationExt;

use config::Config;
use i18n::{t, tf};
use recorder::Recorder;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

struct AppState {
    cfg: Arc<Mutex<Config>>,
    recorder: Arc<Recorder>,
    hotkey: Mutex<Option<hotkey::HotkeyListener>>,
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
    buffered: u32,
    buffer_total: u32,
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

fn show_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// In-app toast when the window is in front, Windows notification otherwise.
fn notify(app: &AppHandle, title: &str, body: &str) {
    let focused = app
        .get_webview_window("main")
        .map(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false))
        .unwrap_or(false);
    if focused {
        let _ = app.emit("toast", body.to_string());
    } else {
        let _ = app.notification().builder().title(title).body(body).show();
    }
}

fn allow_asset_dir(app: &AppHandle, dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let _ = app.asset_protocol_scope().allow_directory(dir, true);
}

fn set_status(app: &AppHandle, st: &str, msg: &str) {
    *state(app).status.lock().unwrap() = (st.to_string(), msg.to_string());
    let active = st == "running" || st == "starting";
    if let Some(item) = state(app).tray_toggle.lock().unwrap().as_ref() {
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
        notify(app, t("err_title"), msg);
    }
}

/// Re-label the tray menu after a language change.
fn refresh_tray_texts(app: &AppHandle) {
    let st = state(app);
    for (item, key) in st.tray_items.lock().unwrap().iter().zip(["tray_open", "tray_save", "tray_folder", "tray_quit"]) {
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

/// Every 2 s: look for a game in the foreground. A new game starts the recording on its
/// monitor; when the game process ends, a recording started this way stops again.
/// If the user stops the recording while a game runs, it is not restarted for that game.
fn game_watch(app: AppHandle) {
    loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        let st = state(&app);
        let cfg = st.cfg.lock().unwrap().clone();
        let known = st.game.lock().unwrap().clone();
        match (games::foreground_game(), known) {
            (Some(g), prev) => {
                if prev.as_ref().map(|p| p.pid) != Some(g.pid) {
                    log::info!("game detected: {} (pid {})", g.name, g.pid);
                    *st.recorder.game_name.lock().unwrap() = Some(g.name.clone());
                    let _ = app.emit("game", g.name.clone());
                }
                *st.game.lock().unwrap() = Some(g.clone());
                let monitor = if cfg.monitor_auto { display::output_for_window(g.hwnd) } else { None };
                if monitor.is_some() {
                    *st.recorder.monitor_override.lock().unwrap() = monitor;
                }
                let starting = st.status.lock().unwrap().0 == "starting";
                let suppressed = *st.suppress_pid.lock().unwrap() == Some(g.pid);
                if cfg.auto_game && !suppressed && !st.recorder.running() && !starting {
                    st.auto_started.store(true, Ordering::SeqCst);
                    notify(&app, "ClipTool", &tf("game_started", &[("game", &g.name)]));
                    start_recording(&app);
                } else if cfg.monitor_auto && st.recorder.running() && !starting && monitor.is_some()
                    && *st.recorder.current_monitor.lock().unwrap() != monitor
                {
                    log::info!("game is on monitor {monitor:?}, restarting recording there");
                    set_status(&app, "starting", t("status_restarting"));
                    let rec = st.recorder.clone();
                    std::thread::spawn(move || {
                        rec.stop();
                        rec.start();
                    });
                }
            }
            (None, Some(prev)) => {
                if games::process_alive(prev.pid) {
                    continue; // alt-tabbed out, the game still runs
                }
                log::info!("game closed: {}", prev.name);
                *st.game.lock().unwrap() = None;
                *st.recorder.game_name.lock().unwrap() = None;
                *st.recorder.monitor_override.lock().unwrap() = None;
                *st.suppress_pid.lock().unwrap() = None;
                if st.auto_started.swap(false, Ordering::SeqCst) && st.recorder.running() {
                    notify(&app, "ClipTool", &tf("game_ended", &[("game", &prev.name)]));
                    let rec = st.recorder.clone();
                    std::thread::spawn(move || rec.stop());
                }
                let _ = app.emit("game", "");
            }
            (None, None) => {}
        }
    }
}

/// Look on GitHub for a newer release and remember it. Returns the new version, if any.
fn check_and_store(app: &AppHandle, manual: bool) -> Result<Option<String>, String> {
    let info = match updater::check() {
        Ok(Some(info)) => info,
        Ok(None) => return Ok(None),
        Err(e) => {
            log::warn!("update check failed: {e}");
            return Err(e);
        }
    };
    let st = state(app);
    let version = info.version.clone();
    let is_new = st.update.lock().unwrap().as_ref().map(|u| u.version != version).unwrap_or(true);
    *st.update.lock().unwrap() = Some(info);
    if is_new {
        log::info!("update available: {version}");
        let _ = app.emit("update", version.clone());
        let auto = st.cfg.lock().unwrap().update_auto && updater::is_installed();
        if manual || !auto {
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
            Ok(path) if std::env::var("CLIPTOOL_UPDATE_DRYRUN").is_ok() => {
                // Test mode: everything except starting the installer.
                log::info!("update dry run, not starting {}", path.display());
                st.updating.store(false, Ordering::SeqCst);
                let _ = app.emit("update-done", path.to_string_lossy().into_owned());
            }
            Ok(path) => {
                notify(&app, t("update_title"), &tf("updating", &[("v", &info.version)]));
                *st.hotkey.lock().unwrap() = None;
                st.recorder.stop();
                match updater::launch_installer(&path) {
                    Ok(()) => {
                        std::thread::sleep(std::time::Duration::from_millis(800));
                        app.exit(0);
                    }
                    Err(e) => {
                        register_hotkey(&app);
                        fail(e);
                    }
                }
            }
            Err(e) => fail(e),
        }
    });
}

/// Check at start (after 15 s) and every 6 hours. A found update is installed by itself
/// once nothing is recorded and no game runs (if "install automatically" is on and this
/// is an installed copy, not a build folder).
fn update_watch(app: AppHandle) {
    std::thread::sleep(std::time::Duration::from_secs(15));
    let mut last_check: Option<std::time::Instant> = None;
    loop {
        let st = state(&app);
        let cfg = st.cfg.lock().unwrap().clone();
        if cfg.update_check && last_check.map_or(true, |c| c.elapsed() >= std::time::Duration::from_secs(6 * 3600)) {
            last_check = Some(std::time::Instant::now());
            let _ = check_and_store(&app, false);
        }
        let pending = st.update.lock().unwrap().is_some();
        let busy = st.recorder.running()
            || st.game.lock().unwrap().is_some()
            || st.status.lock().unwrap().0 == "starting";
        if pending && cfg.update_auto && updater::is_installed() && !busy && !st.updating.load(Ordering::SeqCst) {
            update_flow(app.clone());
        }
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

#[tauri::command]
async fn check_update(app: AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || check_and_store(&app, true))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn install_update(app: AppHandle) {
    update_flow(app);
}

#[tauri::command]
fn list_monitors() -> Vec<display::Output> {
    display::outputs()
}

fn register_hotkey(app: &AppHandle) {
    let st = state(app);
    *st.hotkey.lock().unwrap() = None; // unregister the old one first
    let combo = st.cfg.lock().unwrap().hotkey.clone();
    let handle = app.clone();
    match hotkey::HotkeyListener::start(&combo, move || save_clip_flow(handle.clone())) {
        Ok(l) => {
            *st.hotkey.lock().unwrap() = Some(l);
            *st.hotkey_error.lock().unwrap() = None;
        }
        Err(e) => {
            log::warn!("{e}");
            *st.hotkey_error.lock().unwrap() = Some(e.clone());
            notify(app, t("hotkey_taken_title"), &format!("{e} {}", t("hotkey_choose")));
        }
    }
}

fn start_recording(app: &AppHandle) {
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
        std::thread::spawn(move || rec.stop());
    } else {
        start_recording(app);
    }
}

fn save_clip_flow(app: AppHandle) {
    let (running, sound) = {
        let st = state(&app);
        let s = st.cfg.lock().unwrap().sound_feedback;
        (st.recorder.running(), s)
    };
    if !running {
        if sound {
            util::beep(false);
        }
        notify(&app, t("no_clip_title"), t("no_clip"));
        return;
    }
    let _ = app.emit("saving", true);
    std::thread::spawn(move || {
        let res = state(&app).recorder.save_clip();
        if sound {
            util::beep(res.is_ok());
        }
        match &res {
            Ok(p) => notify(&app, t("saved_title"),
                            &tf("saved", &[("name", &p.file_name().unwrap_or_default().to_string_lossy())])),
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

fn cached_meta(p: &Path) -> (Option<PathBuf>, Option<f64>) {
    let Some(key) = file_key(p) else { return (None, None) };
    let thumb = config::thumb_dir().join(format!("{key}.jpg"));
    let dur = std::fs::read_to_string(config::thumb_dir().join(format!("{key}.txt"))).ok()
        .and_then(|s| s.trim().parse().ok());
    (thumb.exists().then_some(thumb), dur)
}

/// (game, unix time, title) from "VALORANT_2026-11-28_21-40-12.mp4".
fn describe(p: &Path, mtime: i64) -> (String, i64, String) {
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let re = regex::Regex::new(r"^(.+?)_(\d{4}-\d{2}-\d{2})_(\d{2}-\d{2}-\d{2})").unwrap();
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
#[tauri::command]
fn get_info(app: AppHandle) -> AppInfo {
    let st = state(&app);
    let cfg = st.cfg.lock().unwrap().clone();
    let (s, m) = st.status.lock().unwrap().clone();
    let hotkey_error = st.hotkey_error.lock().unwrap().clone();
    let game = st.game.lock().unwrap().as_ref().map(|g| g.name.clone());
    let update = st.update.lock().unwrap().clone();
    AppInfo {
        state: s,
        message: m,
        running: st.recorder.running(),
        buffered: st.recorder.buffered_seconds().min(cfg.buffer_seconds),
        buffer_total: cfg.buffer_seconds,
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
    }
}

#[tauri::command]
fn get_config(app: AppHandle) -> Config {
    state(&app).cfg.lock().unwrap().clone()
}

#[tauri::command]
fn get_encoder(app: AppHandle) -> String {
    state(&app).recorder.encoder_name.lock().unwrap().clone()
}

#[tauri::command]
fn list_devices() -> (Vec<String>, Vec<String>) {
    audio::list_devices()
}

#[tauri::command]
fn get_autostart() -> bool {
    autostart_enabled()
}

#[tauri::command]
fn apply_settings(app: AppHandle, cfg: Config, autostart: bool) -> Result<(), String> {
    let st = state(&app);
    let old = st.cfg.lock().unwrap().clone();
    let mut new = cfg;
    if new.clip_seconds > new.buffer_seconds {
        new.buffer_seconds = new.clip_seconds;
    }
    hotkey::parse(&new.hotkey)?;
    new.save().map_err(|e| e.to_string())?;
    *st.cfg.lock().unwrap() = new.clone();
    if new.theme != old.theme {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.set_theme(theme_of(&new.theme));
        }
    }
    if new.language != old.language {
        i18n::set(&new.language);
        refresh_tray_texts(&app);
    }
    if let Err(e) = set_autostart(autostart) {
        log::error!("autostart: {e}");
    }
    if new.hotkey != old.hotkey || st.hotkey_error.lock().unwrap().is_some() {
        register_hotkey(&app);
    }
    if new.output_dir != old.output_dir {
        allow_asset_dir(&app, Path::new(&new.output_dir));
    }
    let starting = st.status.lock().unwrap().0 == "starting";
    if old.needs_restart(&new) && (st.recorder.running() || starting) {
        set_status(&app, "starting", t("status_restarting"));
        let rec = st.recorder.clone();
        std::thread::spawn(move || {
            rec.stop();
            rec.start();
        });
    }
    Ok(())
}

#[tauri::command]
fn toggle_recording(app: AppHandle) {
    toggle_recording_flow(&app);
}

#[tauri::command]
fn save_clip(app: AppHandle) {
    save_clip_flow(app);
}

#[tauri::command]
fn hotkey_capture(app: AppHandle, active: bool) {
    if active {
        *state(&app).hotkey.lock().unwrap() = None; // otherwise the hotkey fires instead of reaching the page
    } else {
        register_hotkey(&app);
    }
}

#[tauri::command]
fn list_clips(app: AppHandle) -> Vec<ClipInfo> {
    let dir = PathBuf::from(&state(&app).cfg.lock().unwrap().output_dir);
    let _ = std::fs::create_dir_all(&dir);
    let mut clips: Vec<ClipInfo> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().extension().map(|x| x.eq_ignore_ascii_case("mp4")).unwrap_or(false))
                .filter_map(|e| {
                    let p = e.path();
                    let m = e.metadata().ok()?;
                    let mtime = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
                    let (game, date, title) = describe(&p, mtime);
                    let (thumb, duration) = cached_meta(&p);
                    Some(ClipInfo {
                        path: p.to_string_lossy().into_owned(),
                        file: p.file_name()?.to_string_lossy().into_owned(),
                        title,
                        game,
                        date,
                        size: m.len(),
                        thumb: thumb.map(|t| t.to_string_lossy().into_owned()),
                        duration,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    clips.sort_by(|a, b| b.date.cmp(&a.date));
    clips
}

#[tauri::command]
async fn clip_meta(app: AppHandle, path: String) -> Result<ClipMeta, String> {
    let ffmpeg = state(&app).recorder.ensure_ffmpeg()?;
    tauri::async_runtime::spawn_blocking(move || {
        let p = PathBuf::from(&path);
        let key = file_key(&p).ok_or_else(|| t("file_missing").to_string())?;
        let thumb = config::thumb_dir().join(format!("{key}.jpg"));
        if !thumb.exists() {
            media::make_thumbnail(&ffmpeg, &p, &thumb);
        }
        let meta = config::thumb_dir().join(format!("{key}.txt"));
        let duration = std::fs::read_to_string(&meta).ok().and_then(|s| s.trim().parse().ok()).or_else(|| {
            let d = media::probe_duration(&ffmpeg, &p)?;
            let _ = std::fs::write(&meta, d.to_string());
            Some(d)
        });
        Ok(ClipMeta { thumb: thumb.exists().then(|| thumb.to_string_lossy().into_owned()), duration })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn clip_action(app: AppHandle, action: String, path: String) -> Result<(), String> {
    let p = PathBuf::from(&path);
    match action.as_str() {
        "open" => util::shell_open(&p),
        "reveal" => util::show_in_explorer(&p),
        "copy" => {
            util::copy_file_to_clipboard(&p)?;
            notify(&app, "ClipTool", t("copied"));
        }
        "delete" => {
            if !util::move_to_recycle_bin(&p) {
                return Err(t("delete_failed").into());
            }
        }
        "folder" => {
            let d = PathBuf::from(&state(&app).cfg.lock().unwrap().output_dir);
            let _ = std::fs::create_dir_all(&d);
            util::shell_open(&d);
        }
        "logs" => util::shell_open(&config::app_dir()),
        other => return Err(format!("unbekannte Aktion {other}")),
    }
    Ok(())
}

#[tauri::command]
fn rename_clip(path: String, name: String) -> Result<String, String> {
    let p = PathBuf::from(&path);
    let name = util::safe_filename(&name);
    if name.is_empty() {
        return Err(t("invalid_name").into());
    }
    let target = p.with_file_name(format!("{name}.mp4"));
    if target == p {
        return Ok(path);
    }
    if target.exists() {
        return Err(t("name_exists").into());
    }
    std::fs::rename(&p, &target).map_err(|e| e.to_string())?;
    Ok(target.to_string_lossy().into_owned())
}

#[tauri::command]
async fn trim_clip(app: AppHandle, path: String, start: f64, end: f64) -> Result<String, String> {
    let rec = state(&app).recorder.clone();
    let quality = state(&app).cfg.lock().unwrap().quality;
    tauri::async_runtime::spawn_blocking(move || {
        let ffmpeg = rec.ensure_ffmpeg()?;
        let (fam, enc) = rec.pick_encoder()?;
        let src = PathBuf::from(&path);
        let stem = src.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let suffix = t("trim_suffix");
        let mut dst = src.with_file_name(format!("{stem}_{suffix}.mp4"));
        let mut i = 2;
        while dst.exists() {
            dst = src.with_file_name(format!("{stem}_{suffix}{i}.mp4"));
            i += 1;
        }
        media::export_trim(&ffmpeg, &src, &dst, start, end, &media::encode_args(&fam, &enc, quality.saturating_sub(2).max(14)))?;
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

#[tauri::command]
fn quit_app(app: AppHandle) {
    quit(&app);
}

fn quit(app: &AppHandle) {
    let st = state(app);
    *st.hotkey.lock().unwrap() = None;
    st.recorder.stop();
    app.exit(0);
}

// -------------------------------------------------------------------- setup
fn init_logging() {
    let _ = std::fs::create_dir_all(config::app_dir());
    let log = config::log_file();
    if log.metadata().map(|m| m.len() > 1_000_000).unwrap_or(false) {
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
            "save" => save_clip_flow(app.clone()),
            "toggle" => toggle_recording_flow(app),
            "folder" => {
                let _ = clip_action(app.clone(), "folder".into(), String::new());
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
    init_logging();
    let cfg = Arc::new(Mutex::new(Config::load()));
    i18n::set(&cfg.lock().unwrap().language);

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_window(app)))
        .plugin(tauri_plugin_notification::init())
        .setup(move |app| {
            let handle = app.handle().clone();
            let h2 = handle.clone();
            let recorder = Recorder::new(cfg.clone(), Arc::new(move |s: &str, m: &str| set_status(&h2, s, m)));
            app.manage(AppState {
                cfg: cfg.clone(),
                recorder,
                hotkey: Mutex::new(None),
                hotkey_error: Mutex::new(None),
                status: Mutex::new(("stopped".into(), t("status_off").into())),
                tray_toggle: Mutex::new(None),
                tray_items: Mutex::new(Vec::new()),
                game: Mutex::new(None),
                suppress_pid: Mutex::new(None),
                auto_started: AtomicBool::new(false),
                update: Mutex::new(None),
                updating: AtomicBool::new(false),
                tray_hint_shown: AtomicBool::new(false),
            });
            // Main window from tauri.conf.json. CLIPTOOL_DEVTOOLS_PORT opens a local
            // DevTools port for automated UI tests; it is off unless that variable is set.
            let mut win = app.config().app.windows.iter().find(|w| w.label == "main").cloned()
                .expect("main window in tauri.conf.json");
            win.theme = theme_of(&cfg.lock().unwrap().theme);
            if let Ok(port) = std::env::var("CLIPTOOL_DEVTOOLS_PORT") {
                if port.parse::<u16>().is_ok() {
                    win.additional_browser_args = Some(format!(
                        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --remote-debugging-port={port}"));
                }
            }
            tauri::WebviewWindowBuilder::from_config(&handle, &win)?.build()?;
            build_tray(&handle)?;
            register_hotkey(&handle);
            let watcher = handle.clone();
            std::thread::spawn(move || game_watch(watcher));
            let updates = handle.clone();
            std::thread::spawn(move || update_watch(updates));
            if std::env::args().any(|a| a == "--updated") {
                notify(&handle, "ClipTool", &tf("updated", &[("v", env!("CARGO_PKG_VERSION"))]));
            }
            let c = cfg.lock().unwrap().clone();
            allow_asset_dir(&handle, Path::new(&c.output_dir));
            allow_asset_dir(&handle, &config::thumb_dir());
            allow_asset_dir(&handle, &config::local_dir());
            if c.start_buffer_on_launch {
                start_recording(&handle);
            }
            if !std::env::args().any(|a| a == "--minimized") {
                show_window(&handle);
            }
            log::info!("ClipTool {} started", env!("CARGO_PKG_VERSION"));
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
                let app = window.app_handle();
                if !state(app).tray_hint_shown.swap(true, Ordering::SeqCst) {
                    let hk = state(app).cfg.lock().unwrap().hotkey.to_uppercase();
                    let _ = app.notification().builder().title(t("tray_hint_title"))
                        .body(tf("tray_hint", &[("hk", &hk)])).show();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_info, get_config, get_encoder, list_devices, get_autostart, apply_settings, toggle_recording,
            save_clip, hotkey_capture, list_clips, clip_meta, clip_action, rename_clip, trim_clip,
            preview_monitor, quit_app, list_monitors, check_update, install_update
        ])
        .run(tauri::generate_context!())
        .expect("error while running ClipTool");
}

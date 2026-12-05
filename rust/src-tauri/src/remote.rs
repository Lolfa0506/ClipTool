//! "Fernbedienung": the phone as a remote control for ClipTool.
//!
//! A small web page in the home network with big buttons (save clip, marker, screenshot, ...)
//! and a live status card. The address carries a random 128-bit token that is kept in a file,
//! so a bookmark or a home-screen icon on the phone keeps working across restarts. The port is
//! fixed where possible for the same reason. Only clients from private network addresses get
//! an answer. The small HTTP helpers are shared with `phone.rs`.

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::phone::{esc, lan_ip, qr_svg, read_request, respond};

/// Fixed ports, first free one wins, so the link stays the same across restarts.
const PORTS: std::ops::RangeInclusive<u16> = 47820..=47829;
/// Connections at once, and of one device: one device on the network that holds its connections open without a
/// request (it has no token) must not leave none for the phone and the relay (tunnel.rs).
const MAX_CONNECTIONS: usize = 24;
const PER_DEVICE: usize = 6;
/// At most this many actions per second (per server).
const ACTIONS_PER_SEC: usize = 4;
/// The same action again within this time is a double tap: it runs only once.
const SAME_ACTION: Duration = Duration::from_millis(400);
/// Pause of the accept loop when Windows has no connection to give (too many are open, ...).
const PAUSE: Duration = Duration::from_millis(40);
/// The accept loop ends at once when the server does; at most this long.
const STOP_WITHIN: Duration = Duration::from_secs(2);
/// A download goes on if the phone takes nothing for this long (weak Wi-Fi). Only some of them at a
/// time: the others, and videos being played, give their place back sooner.
const PATIENCE: Duration = Duration::from_secs(60);
const MAX_PATIENT: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    SaveClip,
    SaveLong,
    Marker,
    Screenshot,
    Replay,
    /// Start/stop recording.
    Record,
    /// Start/stop a session.
    Session,
    /// Go live / end the stream.
    Stream,
}

const ACTIONS: [Action; 8] = [
    Action::SaveClip,
    Action::SaveLong,
    Action::Marker,
    Action::Screenshot,
    Action::Replay,
    Action::Record,
    Action::Session,
    Action::Stream,
];

impl Action {
    /// Name in the URL (`/action/<name>`).
    pub fn name(self) -> &'static str {
        match self {
            Action::SaveClip => "save",
            Action::SaveLong => "long",
            Action::Marker => "marker",
            Action::Screenshot => "shot",
            Action::Replay => "replay",
            Action::Record => "record",
            Action::Session => "session",
            Action::Stream => "stream",
        }
    }

    pub fn from_name(name: &str) -> Option<Action> {
        ACTIONS.into_iter().find(|a| a.name() == name)
    }

    fn index(self) -> usize {
        self as usize
    }
}

#[allow(dead_code)] // built by the app's status callback once the remote is wired into the UI
#[derive(Clone, Debug, Default, Serialize)]
pub struct Status {
    pub recording: bool,
    pub starting: bool,
    pub game: Option<String>,
    /// Seconds in the replay buffer.
    pub buffered: u32,
    /// Length of a normal clip.
    pub clip_seconds: u32,
    pub session_secs: Option<u64>,
    pub streaming: bool,
    pub stream_secs: Option<u64>,
    pub stream_error: Option<String>,
    pub last_clip: Option<String>,
    pub can_stream: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct RemoteInfo {
    /// The link; without a network a text that says so (the window shows it in the link's place).
    pub url: String,
    /// QR code of `url` as an SVG element; empty without a network.
    pub qr: String,
}

/// Runs an action: Ok(message to show on the phone), Err(error text).
pub type ActionFn = Arc<dyn Fn(Action) -> Result<String, String> + Send + Sync>;
pub type StatusFn = Arc<dyn Fn() -> Status + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lang {
    De,
    En,
}

impl Lang {
    fn parse(s: &str) -> Lang {
        if s.trim().to_ascii_lowercase().starts_with("de") {
            Lang::De
        } else {
            Lang::En
        }
    }

    fn code(self) -> &'static str {
        match self {
            Lang::De => "de",
            Lang::En => "en",
        }
    }
}

/// Texts of the page and of the server's own answers: (key, German, English).
const TEXTS: &[(&str, &str, &str)] = &[
    ("title", "Fernbedienung", "Remote"),
    ("save", "Clip speichern", "Save clip"),
    ("save_sub", "Letzte {n} s", "Last {n} s"),
    ("long", "Langer Clip", "Long clip"),
    ("marker", "Marker", "Marker"),
    ("shot", "Screenshot", "Screenshot"),
    ("replay", "Replay", "Replay"),
    ("record", "Aufnahme an/aus", "Recording on/off"),
    ("record_on", "Aufnahme starten", "Start recording"),
    ("record_off", "Aufnahme stoppen", "Stop recording"),
    ("session", "Session", "Session"),
    ("session_on", "Session starten", "Start session"),
    ("session_off", "Session beenden", "End session"),
    ("stream", "Live", "Live"),
    ("stream_on", "Live gehen", "Go live"),
    ("stream_off", "Live beenden", "End stream"),
    ("state_on", "Aufnahme läuft", "Recording"),
    ("state_starting", "Aufnahme startet …", "Recording is starting …"),
    ("state_off", "Aufnahme aus", "Not recording"),
    ("no_game", "Kein Spiel erkannt", "No game detected"),
    ("buffer", "Puffer", "Buffer"),
    ("last_clip", "Letzter Clip", "Last clip"),
    ("connecting", "Verbinde …", "Connecting …"),
    ("offline", "Keine Verbindung zu ClipTool", "No connection to ClipTool"),
    ("offline_hint", "Läuft ClipTool und ist das Handy im selben WLAN?", "Is ClipTool running and the phone on the same Wi-Fi?"),
    ("expired", "Dieser Link gilt nicht mehr. Scanne den neuen QR-Code in ClipTool.",
     "This link no longer works. Scan the new QR code in ClipTool."),
    ("done", "Erledigt", "Done"),
    ("busy", "Läuft schon …", "Already running …"),
    ("busy_jobs", "Der PC ist noch beschäftigt. Warte, bis das Letzte fertig ist.", "The PC is still busy. Wait until the last one is done."),
    ("away_locked", "Unterwegs gesperrt. Erlauben: ClipTool am PC → Einstellungen → „Unterwegs fernsteuern“.",
     "Locked on the go. To allow it: ClipTool on the PC → Settings → “Remote control on the go”."),
    ("too_many", "Zu viele Aktionen, kurz warten", "Too many actions, wait a moment"),
    ("no_stream", "Live ist nicht eingerichtet", "Live is not set up"),
    ("tab_clips", "Clips", "Clips"),
    ("all", "Alle", "All"),
    ("favs", "Favoriten", "Favorites"),
    ("other", "Sonstige", "Other"),
    ("screenshot", "Screenshot", "Screenshot"),
    ("empty", "Noch keine Clips. Drück im Spiel den Hotkey oder unten in der Fernbedienung „Clip speichern“.",
     "No clips yet. Press the hotkey in game or “Save clip” in the remote below."),
    ("favorite", "Favorit", "Favorite"),
    ("download", "Laden", "Download"),
    ("close", "Schließen", "Close"),
    ("save_hint", "In die Fotos: „Laden“, dann in der Dateien-App teilen und „Video sichern“.",
     "To Photos: “Download”, then share it in the Files app and “Save Video”."),
    ("cant_play", "Dieses Handy kann den Clip nicht abspielen (AV1 nach „Speicher sparen“). Am PC oder auf neueren Handys (iPhone 15 Pro und neuer) geht es.",
     "This phone cannot play the clip (AV1 after “Save space”). It plays on the PC and on newer phones (iPhone 15 Pro and later)."),
    ("offline_away", "Keine Verbindung zu deinem PC. Ist er an und läuft ClipTool?", "No connection to your PC. Is it on and ClipTool running?"),
    ("tab_set", "Einstellungen", "Settings"),
    ("make", "Erstellen", "Create"),
    ("cancel", "Abbrechen", "Cancel"),
    ("failed", "Hat nicht geklappt", "That did not work"),
    ("gone", "Diesen Clip gibt es nicht mehr", "This clip is gone"),
    ("ready", "Fertig", "Done"),
    ("loading", "Lädt", "Loading"),
    ("preparing", "Wird fürs Handy vorbereitet …", "Getting it ready for your phone …"),
    ("share", "Teilen", "Share"),
    ("share_now", "Jetzt teilen", "Share now"),
    ("share_hint", "Teilen → „Video sichern“ legt den Clip in die Fotos; oder direkt zu TikTok, Instagram, WhatsApp.",
     "Share → “Save Video” puts the clip in Photos; or straight to TikTok, Instagram, WhatsApp."),
    ("share_lan", "Teilen geht über den Unterwegs-Link (https). Im WLAN: „Laden“.",
     "Sharing works through the on-the-go link (https). On Wi-Fi: “Download”."),
    ("share_none", "Dieser Browser kann keine Videos teilen. Nimm „Laden“.", "This browser cannot share videos. Use “Download”."),
    ("cut", "Kürzen", "Trim"),
    ("cut_start", "Start", "Start"),
    ("cut_end", "Ende", "End"),
    ("cut_here", "Hier", "Here"),
    ("cut_orig", "Original", "Original"),
    ("cut_up", "Hochformat 9:16", "Upright 9:16"),
    ("cut_left", "Links", "Left"),
    ("cut_mid", "Mitte", "Middle"),
    ("cut_right", "Rechts", "Right"),
    ("cut_make", "Erstellen", "Create"),
    ("cut_len", "Länge: {n} s – spiel das Video bis zur Stelle und tipp „Hier“.",
     "Length: {n} s – play to the spot and tap “Here”."),
    ("cut_bad", "Start und Ende passen nicht", "Start and end do not fit"),
    ("making_cut", "Clip wird gekürzt …", "Trimming the clip …"),
    ("rename", "Umbenennen", "Rename"),
    ("rename_q", "Neuer Name:", "New name:"),
    ("renamed", "Umbenannt", "Renamed"),
    ("delete", "Löschen", "Delete"),
    ("delete_q", "Clip löschen? Er kommt am PC in den Papierkorb.", "Delete this clip? It goes to the recycle bin on the PC."),
    ("deleted", "In den Papierkorb verschoben", "Moved to the recycle bin"),
    ("recap", "Rückblick der letzten Session", "Recap of the last session"),
    ("recap_sub", "Die besten Momente als Video im Hochformat", "The best moments as an upright video"),
    ("making_recap", "Rückblick wird erstellt …", "Making the recap …"),
    ("montage", "Montage aus Favoriten", "Montage of favorites"),
    ("montage_sub", "{n} Favoriten, im Takt der Musik aus ClipTool", "{n} favorites, on the beat of the music set in ClipTool"),
    ("montage_none", "Markiere zuerst mindestens 2 Clips mit ★", "First mark at least 2 clips with ★"),
    ("making_montage", "Montage wird erstellt …", "Making the montage …"),
    ("q_title", "Videoqualität", "Video quality"),
    ("q_auto", "Automatisch", "Automatic"),
    ("q_orig", "Original", "Original"),
    ("q_small", "Handy 720p", "Phone 720p"),
    ("q_auto_lan", "Im WLAN gerade das Original, unterwegs die kleinere Handy-Fassung.",
     "On Wi-Fi the original (now), on the go the smaller phone version."),
    ("q_auto_away", "Unterwegs gerade die Handy-Fassung (720p): startet schneller und spart mobile Daten.",
     "On the go the phone version (720p, now): starts faster and saves mobile data."),
    ("q_small_hint", "Immer die Handy-Fassung (720p). Der PC macht sie beim ersten Ansehen, danach geht es sofort.",
     "Always the phone version (720p). The PC makes it the first time, then it starts at once."),
    ("q_orig_hint", "Immer das Original in voller Qualität. Unterwegs braucht das viel mobile Daten.",
     "Always the original in full quality. On the go that uses a lot of mobile data."),
    ("push_title", "Benachrichtigungen", "Notifications"),
    ("push_off", "Aus", "Off"),
    ("push_on_all", "An – bei jedem neuen Clip", "On – for every new clip"),
    ("push_on_best", "An – bei Highlights (Ace, Clutch, Multi-Kills)", "On – for highlights (ace, clutch, multi-kills)"),
    ("push_all", "Alle Clips", "All clips"),
    ("push_best", "Nur Highlights", "Highlights only"),
    ("push_on", "Einschalten", "Turn on"),
    ("push_test", "Test senden", "Send a test"),
    ("push_disable", "Ausschalten", "Turn off"),
    ("push_ready", "Benachrichtigungen sind an", "Notifications are on"),
    ("push_sent", "Gesendet – gleich kommt die Nachricht", "Sent – the notification is on its way"),
    ("push_denied", "Benachrichtigungen sind in den iPhone-Einstellungen für ClipTool aus", "Notifications are off for ClipTool in the phone's settings"),
    ("push_hint", "Der PC meldet sich direkt bei deinem Handy, auch wenn ClipTool am Handy zu ist.",
     "The PC notifies your phone directly, also when ClipTool is closed on the phone."),
    ("push_need_away", "Geht nur über den Unterwegs-Link (https): QR-Code in ClipTool scannen, wenn „Unterwegs“ eingerichtet ist.",
     "Works only through the on-the-go link (https): scan the QR code in ClipTool once “On the go” is set up."),
    ("push_need_app", "iPhone: Erst in Safari Teilen → „Zum Home-Bildschirm“, dann ClipTool von dort öffnen (iOS 16.4 oder neuer).",
     "iPhone: first Share → “Add to Home Screen” in Safari, then open ClipTool from there (iOS 16.4 or later)."),
    ("push_test_body", "Test von ClipTool: Benachrichtigungen kommen an.", "Test from ClipTool: notifications arrive."),
    ("push_gone", "Das Handy ist nicht mehr angemeldet. Schalte die Benachrichtigungen neu ein.",
     "This phone is no longer signed up. Turn notifications on again."),
    ("push_fail", "Senden hat nicht geklappt", "Sending failed"),
    ("conn_title", "Verbindung", "Connection"),
    ("conn_lan", "Über dein WLAN, direkt mit dem PC.", "Through your Wi-Fi, straight to the PC."),
    ("conn_away", "Über deinen Unterwegs-Server: geht überall, solange der PC an ist.",
     "Through your on-the-go server: works anywhere while the PC is on."),
];

fn tr(lang: Lang, key: &str) -> &'static str {
    TEXTS
        .iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, de, en)| if lang == Lang::De { *de } else { *en })
        .unwrap_or("")
}

#[derive(Clone)]
struct Cfg {
    lang: Lang,
    on_action: ActionFn,
    status: StatusFn,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Reply {
    ok: bool,
    message: String,
}

enum Pass {
    Go,
    /// Double tap: the same action ran less than `SAME_ACTION` ago. Its reply, once it has one.
    Repeat(Option<Reply>),
    TooMany,
}

/// Rate limit and double-tap protection for actions.
#[derive(Default)]
struct Gate {
    /// Start times of the actions run in the last second.
    recent: VecDeque<Instant>,
    /// Per action: when it last ran and its reply (None while it is still running).
    last: [Option<(Instant, Option<Reply>)>; ACTIONS.len()],
}

impl Gate {
    fn check(&mut self, action: Action, now: Instant) -> Pass {
        if let Some((at, reply)) = &self.last[action.index()] {
            if now.saturating_duration_since(*at) < SAME_ACTION {
                return Pass::Repeat(reply.clone());
            }
        }
        while self.recent.front().is_some_and(|t| now.saturating_duration_since(*t) >= Duration::from_secs(1)) {
            self.recent.pop_front();
        }
        if self.recent.len() >= ACTIONS_PER_SEC {
            return Pass::TooMany;
        }
        self.recent.push_back(now);
        self.last[action.index()] = Some((now, None));
        Pass::Go
    }

    fn done(&mut self, action: Action, started: Instant, reply: &Reply) {
        if let Some((at, r)) = &mut self.last[action.index()] {
            if *at == started {
                *r = Some(reply.clone());
            }
        }
    }
}

struct Shared {
    token: String,
    stop: AtomicBool,
    cfg: Mutex<Cfg>,
    gate: Mutex<Gate>,
    /// Downloads that may wait for a slow phone.
    patient: AtomicUsize,
}

impl Shared {
    fn cfg(&self) -> Cfg {
        lock(&self.cfg).clone()
    }
}

struct Server {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    /// The last link asked for (the QR code takes a moment to make).
    info: Mutex<Option<RemoteInfo>>,
    /// The address it only listens on (tests); else it is reached at any address of this PC.
    only: Option<IpAddr>,
    port: u16,
    /// Where this PC itself reaches the server (the relay tunnel forwards to it).
    local: SocketAddr,
}

impl Server {
    /// Stops the accept loop and waits for it, so the port is free again afterwards.
    fn shutdown(mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            if crate::phone::wake(self.local, &t, STOP_WITHIN) {
                let _ = t.join();
            } else {
                // It answers nobody any more and ends with the next connection.
                log::warn!("remote control: port {} is still open", self.port);
            }
        }
    }

    /// The link as it is now: the PC may have got another address, or its first one.
    fn info(&self) -> RemoteInfo {
        self.info_at(self.only.or_else(lan_ip))
    }

    fn info_at(&self, host: Option<IpAddr>) -> RemoteInfo {
        let Some(host) = host else {
            return RemoteInfo { url: crate::i18n::t("phone_no_network").into(), qr: String::new() };
        };
        let url = format!("http://{}/{}/", SocketAddr::new(host, self.port), self.shared.token);
        let mut last = lock(&self.info);
        if let Some(i) = last.as_ref().filter(|i| i.url == url) {
            return i.clone();
        }
        let qr = qr_svg(&url).unwrap_or_else(|e| {
            log::warn!("remote control: {e}");
            String::new()
        });
        last.insert(RemoteInfo { url, qr }).clone()
    }
}

static SERVER: Mutex<Option<Server>> = Mutex::new(None);

/// Whether a phone that comes through ClipTool's server may also delete, rename, take a clip's star
/// away (the automatic cleanup may then delete it), record, stream and take screenshots. Who runs
/// that server (or breaks into it) could do it too, so it is off by default; in the home network and
/// with an own server it is always allowed.
static AWAY_CONTROL: AtomicBool = AtomicBool::new(false);

pub fn set_away_control(on: bool) {
    AWAY_CONTROL.store(on, Ordering::SeqCst);
}

/// What fills the disk, through ClipTool's server: not more often than a person would.
fn too_often_away(route: &Route) -> bool {
    static SAVES: Mutex<VecDeque<Instant>> = Mutex::new(VecDeque::new());
    static MADE: Mutex<VecDeque<Instant>> = Mutex::new(VecDeque::new());
    let full = |list: &Mutex<VecDeque<Instant>>, most: usize, within: Duration| {
        let mut l = lock(list);
        while l.front().is_some_and(|t| t.elapsed() >= within) {
            l.pop_front();
        }
        if l.len() >= most {
            return true;
        }
        l.push_back(Instant::now());
        false
    };
    match route {
        Route::Action(Action::SaveClip | Action::SaveLong | Action::Replay) => full(&SAVES, 6, Duration::from_secs(60)),
        Route::Make(Make::Cut(_) | Make::Recap | Make::Montage) => full(&MADE, 20, Duration::from_secs(600)),
        _ => false,
    }
}

fn locked_away(route: &Route) -> bool {
    match route {
        Route::Delete(_) | Route::Rename(_) | Route::Favorite(_, false) => true,
        Route::Action(a) => matches!(a, Action::Screenshot | Action::Record | Action::Session | Action::Stream),
        _ => false,
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Start (or keep running) the server. `token_file`: where the token is kept, so a bookmark on
/// the phone keeps working across restarts. `lang`: "de" or "en" for the page.
#[allow(dead_code)] // called from the settings UI once the remote is wired in
pub fn start(token_file: &Path, lang: &str, on_action: ActionFn, status: StatusFn) -> Result<RemoteInfo, String> {
    let token = load_token(token_file);
    let cfg = Cfg { lang: Lang::parse(lang), on_action, status };
    let mut guard = lock(&SERVER);
    if let Some(s) = guard.as_mut() {
        // (A file that cannot be read right now is no reason to end what runs.)
        if token.as_ref().map_or(true, |t| s.shared.token == *t) {
            // Already running with this link: only take the new callbacks and language.
            *lock(&s.shared.cfg) = cfg;
            return Ok(s.info());
        }
    }
    let token = token?;
    if let Some(old) = guard.take() {
        old.shutdown();
    }
    let server = launch(token, cfg, None)?;
    let info = server.info();
    *guard = Some(server);
    if !cfg!(test) {
        // (Not the folder of this PC's ClipTool in tests.)
        let _ = std::thread::Builder::new().name("phone-tidy".into()).spawn(tidy_small);
    }
    Ok(info)
}

/// What a crash left of phone versions, and too many of them (unless one is being made right now).
fn tidy_small() {
    if let Ok(_turn) = MAKING_SMALL.try_lock() {
        crate::mobile::tidy(&crate::mobile::cache_dir());
    }
}

#[allow(dead_code)] // called from the settings UI and on exit once the remote is wired in
pub fn stop() {
    let mut guard = lock(&SERVER);
    if let Some(s) = guard.take() {
        s.shutdown();
        log::info!("remote control stopped");
    }
}

/// Address and QR code while the server runs.
#[allow(dead_code)] // called from the settings UI once the remote is wired in
pub fn info() -> Option<RemoteInfo> {
    lock(&SERVER).as_ref().map(|s| s.info())
}

/// Address of the server on this PC and its token, while it runs.
pub fn local_link() -> Option<(SocketAddr, String)> {
    lock(&SERVER).as_ref().map(|s| (s.local, s.shared.token.clone()))
}

/// New token: the old link stops working (also writes the token file); restarts the server if running.
#[allow(dead_code)] // called from the settings UI once the remote is wired in
pub fn new_link(token_file: &Path) -> Result<Option<RemoteInfo>, String> {
    let token = crate::phone::token()?;
    save_token(token_file, &token)?;
    let mut guard = lock(&SERVER);
    let Some(old) = guard.take() else { return Ok(None) };
    let (cfg, port) = (old.shared.cfg(), old.port);
    old.shutdown();
    log::info!("remote control: new link");
    let server = launch(token, cfg, Some(port))?;
    let info = server.info();
    *guard = Some(server);
    Ok(Some(info))
}

fn valid_token(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The token from `file`, or a new one (written to `file`) if there is none or it is broken.
fn load_token(file: &Path) -> Result<String, String> {
    if let Some(token) = crate::phone::read_key(file, |s| valid_token(s).then(|| s.to_ascii_lowercase()))? {
        return Ok(token);
    }
    let token = crate::phone::token()?;
    save_token(file, &token)?;
    Ok(token)
}

fn save_token(file: &Path, token: &str) -> Result<(), String> {
    if let Some(dir) = file.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    crate::util::write_atomic(file, token.as_bytes()).map_err(|e| format!("{}: {e}", file.display()))?;
    // No copy of the one before: its link was ended on purpose.
    let mut copy = file.as_os_str().to_os_string();
    copy.push(".bak");
    let _ = std::fs::remove_file(copy);
    Ok(())
}

/// Compares without stopping at the first different byte.
fn same_token(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Addresses of the home network and this PC: 10/8, 172.16/12, 192.168/16, 127/8, 169.254/16,
/// fc00::/7, fe80::/10, ::1 (also IPv4 addresses in IPv6 form).
pub(crate) fn is_local_client(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_local_client(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            v6.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

fn bind_port(ip: IpAddr, prefer: Option<u16>) -> Result<TcpListener, String> {
    for port in prefer.into_iter().chain(PORTS) {
        if let Ok(l) = TcpListener::bind((ip, port)) {
            return Ok(l);
        }
    }
    // All fixed ports taken: any free port still works, only the link changes.
    TcpListener::bind((ip, 0)).map_err(|e| e.to_string())
}

fn launch(token: String, cfg: Cfg, prefer: Option<u16>) -> Result<Server, String> {
    // CLIPTOOL_PHONE_BIND=127.0.0.1 keeps the server on this PC (tests; no firewall prompt).
    let only: Option<IpAddr> = match crate::util::test_env("CLIPTOOL_PHONE_BIND") {
        Some(ip) => Some(ip.parse().map_err(|_| format!("CLIPTOOL_PHONE_BIND: {ip}"))?),
        None => None,
    };
    // Also without a network: it may come later (Wi-Fi after sleep), and the relay needs none here.
    let listener = bind_port(only.unwrap_or(Ipv4Addr::UNSPECIFIED.into()), prefer)?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let shared = Arc::new(Shared {
        token,
        stop: AtomicBool::new(false),
        cfg: Mutex::new(cfg),
        gate: Mutex::new(Gate::default()),
        patient: AtomicUsize::new(0),
    });
    let s = shared.clone();
    let thread = std::thread::Builder::new()
        .name("remote-server".into())
        .spawn(move || serve(listener, s))
        .map_err(|e| e.to_string())?;
    log::info!("remote control: listening on port {port}");
    let local = SocketAddr::new(only.unwrap_or(Ipv4Addr::LOCALHOST.into()), port);
    Ok(Server { shared, thread: Some(thread), info: Mutex::new(None), only, port, local })
}

fn serve(listener: TcpListener, shared: Arc<Shared>) {
    let active = Arc::new(AtomicUsize::new(0));
    let peers = Arc::new(crate::phone::Peers::default());
    loop {
        let next = listener.accept();
        if shared.stop.load(Ordering::SeqCst) {
            break; // (`shutdown` connects to wake it)
        }
        match next {
            Ok((stream, peer)) => {
                if !is_local_client(peer.ip()) {
                    log::debug!("remote control: refused {}", peer.ip());
                    continue; // dropped = closed
                }
                if active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                    continue;
                }
                let Some(place) = peers.take(peer.ip(), PER_DEVICE) else { continue };
                active.fetch_add(1, Ordering::SeqCst);
                let (s, a) = (shared.clone(), active.clone());
                let spawned = std::thread::Builder::new().name("remote-conn".into()).spawn(move || {
                    let _place = place;
                    let end = stream.try_clone().ok();
                    let _ = handle(stream, &s);
                    if let Some(st) = end {
                        crate::phone::finish(&st);
                    }
                    a.fetch_sub(1, Ordering::SeqCst);
                });
                if spawned.is_err() {
                    active.fetch_sub(1, Ordering::SeqCst);
                }
            }
            Err(_) => std::thread::sleep(PAUSE),
        }
    }
}

// ------------------------------------------------------------------ clips
/// A clip or screenshot for the phone's gallery. `id`: stable name for the address (no path).
#[derive(Clone, Debug, Serialize)]
pub struct ClipEntry {
    pub id: String,
    pub title: String,
    pub game: String,
    pub date: i64,
    pub size: u64,
    pub duration: Option<f64>,
    pub favorite: bool,
    pub image: bool,
    #[serde(skip)]
    pub path: PathBuf,
}

impl ClipEntry {
    /// Id of a file: a hash of its path, so addresses never contain the path.
    pub fn id_of(path: &Path) -> String {
        format!("{:x}", md5::compute(path.to_string_lossy().as_bytes()))
    }
}

/// Longer work for the phone, done on the PC while the phone asks how it goes.
#[derive(Debug)]
pub enum Work {
    /// The phone version (720p) of a clip.
    Small(PathBuf),
    /// A part of a clip as a new clip, as it is or upright (9:16; `x`: where, 0 left to 1 right).
    Cut { path: PathBuf, start: f64, end: f64, upright: bool, x: f64 },
    /// The recap of the last session.
    Recap,
    /// A montage of these clips, in this order.
    Montage(Vec<PathBuf>),
}

/// Does the work; Ok(the file made).
pub type WorkFn = Arc<dyn Fn(Work) -> Result<PathBuf, String> + Send + Sync>;

/// What the gallery needs from the app: the clips (newest first), a preview picture of a clip
/// (made if missing), setting a favorite, the phone version of a clip (if made), longer work,
/// deleting (to the recycle bin) and renaming (the part after game and time; Ok(new path)).
#[derive(Clone)]
pub struct Library {
    pub list: Arc<dyn Fn() -> Vec<ClipEntry> + Send + Sync>,
    pub thumb: Arc<dyn Fn(&Path) -> Option<PathBuf> + Send + Sync>,
    pub favorite: Arc<dyn Fn(&Path, bool) + Send + Sync>,
    pub small: Arc<dyn Fn(&Path) -> Option<PathBuf> + Send + Sync>,
    pub work: WorkFn,
    pub delete: Arc<dyn Fn(&Path) -> Result<(), String> + Send + Sync>,
    pub rename: Arc<dyn Fn(&Path, &str) -> Result<PathBuf, String> + Send + Sync>,
}

static LIBRARY: Mutex<Option<Library>> = Mutex::new(None);
/// The list, and when it was made (reading the folder takes a while).
static LIST: Mutex<Option<(Instant, Vec<ClipEntry>)>> = Mutex::new(None);
/// How old it may be for the phone's gallery, and for finding the file of an id: a playing video
/// asks for many pieces of the same file.
const LIST_FRESH: Duration = Duration::from_secs(3);
const IDS_FRESH: Duration = Duration::from_secs(30);

/// The clips the phone may show (None: no gallery).
pub fn set_library(lib: Option<Library>) {
    *lock(&LIBRARY) = lib;
    *lock(&LIST) = None;
}

/// The list, made again if it is older than `fresh` (empty without a gallery).
fn list_in(cache: &mut Option<(Instant, Vec<ClipEntry>)>, fresh: Duration) -> &[ClipEntry] {
    if cache.as_ref().map_or(true, |(at, _)| at.elapsed() >= fresh) {
        let lib = lock(&LIBRARY).clone();
        *cache = lib.map(|l| {
            let list = (l.list)();
            (Instant::now(), list)
        });
    }
    cache.as_ref().map_or(&[][..], |(_, list)| list.as_slice())
}

fn clips() -> Vec<ClipEntry> {
    list_in(&mut lock(&LIST), LIST_FRESH).to_vec()
}

/// Only files of the list can be reached, by their id. (One that is not in it may be new. One whose file
/// is not there any more was deleted or renamed on the PC, maybe after the list was read.)
fn clip(id: &str) -> Option<ClipEntry> {
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut cache = lock(&LIST);
    [IDS_FRESH, LIST_FRESH]
        .iter()
        .find_map(|fresh| list_in(&mut cache, *fresh).iter().find(|c| c.id == id && c.path.exists()).cloned())
}

// ------------------------------------------------------------------- work
#[derive(Clone, Debug, Serialize)]
struct JobInfo {
    id: String,
    /// "waiting", "running", "done" or "failed".
    state: &'static str,
    /// The clip made (its id); for a phone version the clip itself.
    clip: Option<String>,
    error: Option<String>,
}

impl JobInfo {
    fn finished(&self) -> bool {
        matches!(self.state, "done" | "failed")
    }
}

struct Job {
    /// The same work asked for twice runs once.
    key: String,
    at: Instant,
    /// When the phone last asked how it goes.
    asked: Instant,
    /// Not finished because it did not.
    unwanted: bool,
    info: JobInfo,
}

static JOBS: Mutex<Vec<Job>> = Mutex::new(Vec::new());
/// One piece of work at a time (ffmpeg, maybe next to a game); phone versions in their own line,
/// so a montage does not hold up watching.
static WORKING: Mutex<()> = Mutex::new(());
static MAKING_SMALL: Mutex<()> = Mutex::new(());
/// Ends the phone version being made (there is only one at a time).
static STOP_SMALL: AtomicBool = AtomicBool::new(false);
/// A phone that waits for a phone version asks every second or two. One that has not asked for this
/// long is gone, and the version is not made. (A cut or a montage is: it is a new clip on the PC.)
const GONE: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 30 });
/// Clips (by id) that got no phone version, and when that was said last. The page then plays the
/// original; if the phone cannot, the page asks for the phone version again, and so on without end.
/// So within `SAID` the answer is "done", and `small/<id>` is the original, which ends that.
static NO_SMALL: Mutex<VecDeque<(String, Instant)>> = Mutex::new(VecDeque::new());
const SAID: Duration = Duration::from_secs(30);
/// Work that is not done yet, at most: the rest is refused (it all runs next to a game).
const MAX_WAITING: usize = 8;

fn set_job(id: &str, f: impl FnOnce(&mut JobInfo)) {
    if let Some(j) = lock(&JOBS).iter_mut().find(|j| j.info.id == id) {
        f(&mut j.info);
    }
}

fn job_info(id: &str) -> Option<JobInfo> {
    lock(&JOBS).iter().find(|j| j.info.id == id).map(|j| j.info.clone())
}

/// The phone asks how the job goes: it still wants it. (Or again, after it was locked for a while:
/// then it gets a new job, which the page goes on with.)
fn asked_job(id: &str, lang: Lang) -> Option<JobInfo> {
    let mut jobs = lock(&JOBS);
    let j = jobs.iter_mut().find(|j| j.info.id == id)?;
    j.asked = Instant::now();
    let info = j.info.clone();
    let again = j.key.strip_prefix("small:").filter(|_| j.unwanted).map(|c| Make::Small(c.to_string()));
    drop(jobs);
    let Some(mut new) = again.and_then(|m| make(m, "", lang).ok()) else { return Some(info) };
    if new.id.is_empty() {
        new.id = info.id; // (made already; the page wants an id here)
    }
    Some(new)
}

fn phone_gone(id: &str) -> bool {
    lock(&JOBS).iter().find(|j| j.info.id == id).map_or(true, |j| j.asked.elapsed() >= GONE)
}

/// Why a phone version was not made: no fault of the clip.
const UNWANTED: &str = "not asked for any more";

/// A phone version, which ends early when no phone wants it any more. (With `MAKING_SMALL` held.)
fn make_small(job: &str, work: impl FnOnce() -> Result<PathBuf, String>) -> Result<PathBuf, String> {
    if phone_gone(job) {
        return Err(UNWANTED.into());
    }
    STOP_SMALL.store(false, Ordering::SeqCst);
    let (done, rest) = std::sync::mpsc::channel::<()>();
    let res = std::thread::scope(|s| {
        // It ends before the next version begins, so it can only stop this one.
        let _ = std::thread::Builder::new().name("phone-work-end".into()).spawn_scoped(s, move || {
            while rest.recv_timeout(Duration::from_secs(1)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                if phone_gone(job) {
                    STOP_SMALL.store(true, Ordering::SeqCst);
                }
            }
        });
        let res = crate::util::stoppable(&STOP_SMALL, work);
        drop(done);
        res
    });
    match res {
        Err(_) if STOP_SMALL.load(Ordering::SeqCst) => Err(UNWANTED.into()),
        res => res,
    }
}

/// `id` got no phone version.
fn no_small(id: &str) {
    let mut l = lock(&NO_SMALL);
    l.retain(|(i, _)| i != id);
    l.push_back((id.to_string(), Instant::now()));
    if l.len() > 64 {
        l.pop_front();
    }
}

/// When it was said last that `id` gets no phone version.
fn no_small_since(id: &str) -> Option<Duration> {
    lock(&NO_SMALL).iter().find(|(i, _)| i == id).map(|(_, at)| at.elapsed())
}

/// Starts `work` in the background (or finds it running). `result`: the clip to report when done
/// (else the file made).
fn start_job(key: String, work: Work, result: Option<String>, lang: Lang) -> Result<JobInfo, String> {
    let mut jobs = lock(&JOBS);
    if let Some(j) = jobs.iter_mut().find(|j| j.key == key && !j.info.finished()) {
        j.asked = Instant::now();
        return Ok(j.info.clone());
    }
    if jobs.iter().filter(|j| !j.info.finished()).count() >= MAX_WAITING {
        return Err(tr(lang, "busy_jobs").into());
    }
    jobs.retain(|j| !j.info.finished() || j.at.elapsed() < Duration::from_secs(1800));
    while jobs.len() >= 64 {
        let Some(i) = jobs.iter().position(|j| j.info.finished()) else { break };
        jobs.remove(i);
    }
    let id = crate::phone::token().unwrap_or_else(|_| format!("{:x}", md5::compute(format!("{key}{:?}", Instant::now()))));
    let info = JobInfo { id: id.clone(), state: "waiting", clip: None, error: None };
    jobs.push(Job { key, at: Instant::now(), asked: Instant::now(), unwanted: false, info: info.clone() });
    drop(jobs);
    let lib = lock(&LIBRARY).clone();
    let small = matches!(work, Work::Small(_));
    let job = id.clone();
    let spawned = std::thread::Builder::new().name("phone-work".into()).spawn(move || {
        let _turn = lock(if small { &MAKING_SMALL } else { &WORKING });
        set_job(&job, |i| i.state = "running");
        let res = match lib {
            Some(l) if small => make_small(&job, || (l.work)(work)),
            Some(l) => (l.work)(work),
            None => Err("off".into()),
        };
        if !small {
            *lock(&LIST) = None; // (a phone version is no clip of its own)
        }
        match res {
            Ok(p) => set_job(&job, |i| {
                i.state = "done";
                i.clip = Some(result.unwrap_or_else(|| ClipEntry::id_of(&p)));
            }),
            Err(e) if e == UNWANTED => {
                log::info!("phone work: {e}");
                if let Some(j) = lock(&JOBS).iter_mut().find(|j| j.info.id == job) {
                    (j.info.state, j.info.error, j.unwanted) = ("failed", Some(tr(lang, "failed").into()), true);
                }
            }
            Err(e) => {
                log::warn!("phone work: {e}");
                if let Some(id) = result.filter(|_| small) {
                    no_small(&id);
                }
                set_job(&job, |i| {
                    i.state = "failed";
                    i.error = Some(e);
                })
            }
        }
    });
    if spawned.is_err() {
        set_job(&id, |i| i.state = "failed");
    }
    Ok(job_info(&id).unwrap_or(info))
}

#[derive(Debug, PartialEq, Eq)]
enum Make {
    Small(String),
    Cut(String),
    Recap,
    Montage,
}

/// A value from the query string, %-decoded.
fn param(query: &str, name: &str) -> Option<String> {
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (k == name).then(|| unescape(v))
    })
}

fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        if b[i] == b'%' && i + 3 <= b.len() {
            if let (Some(h), Some(l)) = ((b[i + 1] as char).to_digit(16), (b[i + 2] as char).to_digit(16)) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn make(m: Make, query: &str, lang: Lang) -> Result<JobInfo, String> {
    if lock(&LIBRARY).is_none() {
        return Err(tr(lang, "failed").into());
    }
    let find = |id: &str| clip(id).ok_or_else(|| tr(lang, "gone").to_string());
    match m {
        Make::Small(id) => {
            let c = find(&id)?;
            if c.image {
                return Err(tr(lang, "failed").into());
            }
            let lib = lock(&LIBRARY).clone().ok_or_else(|| tr(lang, "failed").to_string())?;
            if (lib.small)(&c.path).is_some() {
                return Ok(JobInfo { id: String::new(), state: "done", clip: Some(c.id), error: None });
            }
            if no_small_since(&c.id).is_some_and(|t| t < SAID) {
                return Ok(JobInfo { id: String::new(), state: "done", clip: Some(c.id), error: None });
            }
            if c.duration.is_some_and(|d| d > crate::mobile::MAX_SECONDS) {
                no_small(&c.id);
                return Err(crate::mobile::too_long());
            }
            start_job(format!("small:{id}"), Work::Small(c.path), Some(c.id), lang)
        }
        Make::Cut(id) => {
            let c = find(&id)?;
            let num = |k: &str| param(query, k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite());
            let start = num("s").unwrap_or(0.0).max(0.0);
            let end = num("e").unwrap_or(0.0);
            let end = c.duration.map_or(end, |d| end.min(d + 0.5));
            let upright = param(query, "up").as_deref() == Some("1");
            let x = num("x").unwrap_or(0.5).clamp(0.0, 1.0);
            if c.image || end - start < 0.5 {
                return Err(tr(lang, "cut_bad").into());
            }
            let key = format!("cut:{id}:{start:.2}:{end:.2}:{upright}:{x:.2}");
            start_job(key, Work::Cut { path: c.path, start, end, upright, x }, None, lang)
        }
        Make::Recap => start_job("recap".into(), Work::Recap, None, lang),
        Make::Montage => {
            let ids = param(query, "ids").unwrap_or_default();
            let mut paths = Vec::new();
            for id in ids.split(',').filter(|s| !s.is_empty()).take(30) {
                let c = find(id)?;
                if !c.image && !paths.contains(&c.path) {
                    paths.push(c.path);
                }
            }
            if paths.len() < 2 {
                return Err(tr(lang, "montage_none").into());
            }
            start_job(format!("montage:{ids}"), Work::Montage(paths), None, lang)
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Route {
    /// `/<token>` without the slash.
    Redirect,
    Page,
    Status,
    Manifest,
    Icon,
    PngIcon,
    Action(Action),
    Clips,
    Thumb(String),
    Media(String),
    Download(String),
    Favorite(String, bool),
    Small(String),
    Make(Make),
    Job(String),
    Delete(String),
    Rename(String),
    Worker,
    PushKey,
    PushState,
    PushOn,
    PushOff,
    PushTest,
}

/// None: wrong token or unknown path (404).
fn route(path: &str, token: &str) -> Option<Route> {
    let rest = path.strip_prefix('/')?;
    let (tok, rest) = match rest.split_once('/') {
        Some((t, r)) => (t, Some(r)),
        None => (rest, None),
    };
    if !same_token(tok, token) {
        return None;
    }
    let Some(rest) = rest else { return Some(Route::Redirect) };
    Some(match rest {
        "" => Route::Page,
        "status" => Route::Status,
        "app.webmanifest" => Route::Manifest,
        "icon.svg" => Route::Icon,
        "icon.png" => Route::PngIcon,
        "clips" => Route::Clips,
        "sw.js" => Route::Worker,
        "push/key" => Route::PushKey,
        "push/state" => Route::PushState,
        "push/on" => Route::PushOn,
        "push/off" => Route::PushOff,
        "push/test" => Route::PushTest,
        "make/recap" => Route::Make(Make::Recap),
        "make/montage" => Route::Make(Make::Montage),
        _ => {
            if let Some(id) = rest.strip_prefix("small/") {
                Route::Small(id.to_string())
            } else if let Some(id) = rest.strip_prefix("make/small/") {
                Route::Make(Make::Small(id.to_string()))
            } else if let Some(id) = rest.strip_prefix("make/cut/") {
                Route::Make(Make::Cut(id.to_string()))
            } else if let Some(id) = rest.strip_prefix("job/") {
                Route::Job(id.to_string())
            } else if let Some(id) = rest.strip_prefix("delete/") {
                Route::Delete(id.to_string())
            } else if let Some(id) = rest.strip_prefix("rename/") {
                Route::Rename(id.to_string())
            } else if let Some(id) = rest.strip_prefix("thumb/") {
                Route::Thumb(id.to_string())
            } else if let Some(id) = rest.strip_prefix("media/") {
                Route::Media(id.to_string())
            } else if let Some(id) = rest.strip_prefix("download/") {
                Route::Download(id.to_string())
            } else if let Some(f) = rest.strip_prefix("favorite/") {
                let (id, on) = f.split_once('/')?;
                Route::Favorite(id.to_string(), match on { "on" => true, "off" => false, _ => return None })
            } else {
                Route::Action(Action::from_name(rest.strip_prefix("action/")?)?)
            }
        }
    })
}

const CSP_NONE: &str = "default-src 'none'; frame-ancestors 'none'";
/// The relay sets the same one (PAGE_CSP in main.py).
const CSP_PAGE: &str = "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; connect-src 'self'; \
img-src 'self'; media-src 'self'; worker-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'; \
frame-ancestors 'none'";

fn send(stream: &mut TcpStream, status: &str, ctype: &str, csp: &str, extra: &[(&str, String)], body: &[u8], head: bool)
        -> std::io::Result<()> {
    let mut h: Vec<(&str, String)> = vec![
        ("X-Content-Type-Options", "nosniff".into()),
        ("Referrer-Policy", "no-referrer".into()),
        ("Content-Security-Policy", csp.into()),
    ];
    if !ctype.is_empty() {
        h.push(("Content-Type", ctype.into()));
    }
    h.extend(extra.iter().cloned());
    respond(stream, status, &h, body, head)
}

fn send_json<T: Serialize>(stream: &mut TcpStream, status: &str, value: &T, head: bool) -> std::io::Result<()> {
    let body = serde_json::to_vec(value).unwrap_or_default();
    send(stream, status, "application/json; charset=utf-8", CSP_NONE, &[], &body, head)
}

fn handle(mut stream: TcpStream, shared: &Shared) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    // Through the tunnel a phone on the move may take nothing for a while.
    let tunnel = stream.peer_addr().is_ok_and(|a| a.ip().is_loopback());
    stream.set_write_timeout(Some(Duration::from_secs(if tunnel { 30 } else { 10 })))?;
    // A download in the home network, if there are not too many already (the place is for this answer).
    let patient = |stream: &TcpStream, download: bool| -> Option<Patient> {
        let place = if download && !tunnel { Patient::take(shared) } else { None };
        if place.is_some() {
            let _ = stream.set_write_timeout(Some(PATIENCE));
        }
        place
    };
    let Some(req) = read_request(&stream) else { return Ok(()) };
    if shared.stop.load(Ordering::SeqCst) {
        return Ok(()); // stopped meanwhile (or a new link): the old address must not answer
    }
    let head = req.method == "HEAD";
    let get = req.method == "GET" || head;
    let Some(route) = route(&req.path, &shared.token) else {
        return send(&mut stream, "404 Not Found", "", CSP_NONE, &[], b"", head);
    };
    let not_allowed = |stream: &mut TcpStream, allow: &str| {
        send(stream, "405 Method Not Allowed", "", CSP_NONE, &[("Allow", allow.into())], b"", head)
    };
    // A clip that is not there (any more): the page says so and takes it out of its list. A 404 would
    // tell it the link is wrong.
    let gone = |stream: &mut TcpStream| {
        let message = tr(shared.cfg().lang, "gone");
        send_json(stream, "200 OK", &serde_json::json!({ "ok": false, "message": message, "gone": true }), false)
    };
    if req.away && locked_away(&route) && !AWAY_CONTROL.load(Ordering::SeqCst) {
        let message = tr(shared.cfg().lang, "away_locked");
        return send_json(&mut stream, "200 OK", &serde_json::json!({ "ok": false, "message": message }), head);
    }
    if req.away && req.method == "POST" && too_often_away(&route) {
        let message = tr(shared.cfg().lang, "too_many");
        return send_json(&mut stream, "200 OK", &serde_json::json!({ "ok": false, "message": message }), false);
    }
    match route {
        Route::Action(action) if req.method == "POST" => {
            let (status, reply) = run_action(shared, action);
            send_json(&mut stream, status, &reply, false)
        }
        Route::Action(_) => not_allowed(&mut stream, "POST"),
        Route::Favorite(id, on) if req.method == "POST" => match clip(&id) {
            Some(c) => {
                if let Some(lib) = lock(&LIBRARY).clone() {
                    (lib.favorite)(&c.path, on);
                }
                *lock(&LIST) = None;
                send_json(&mut stream, "200 OK", &serde_json::json!({ "ok": true }), false)
            }
            None => gone(&mut stream),
        },
        Route::Favorite(..) => not_allowed(&mut stream, "POST"),
        Route::Make(m) if req.method == "POST" => {
            let lang = shared.cfg().lang;
            match make(m, &req.query, lang) {
                Ok(info) => send_json(&mut stream, "200 OK", &info, false),
                Err(message) => {
                    let gone = message == tr(lang, "gone"); // (what `make` says of a clip that is not there)
                    let reply = serde_json::json!({ "ok": false, "message": message, "gone": gone });
                    send_json(&mut stream, "200 OK", &reply, false)
                }
            }
        }
        Route::Delete(id) if req.method == "POST" => {
            let lang = shared.cfg().lang;
            let (Some(c), Some(lib)) = (clip(&id), lock(&LIBRARY).clone()) else {
                return gone(&mut stream);
            };
            let res = (lib.delete)(&c.path);
            *lock(&LIST) = None;
            log::info!("phone: delete -> {}", if res.is_ok() { "ok" } else { "failed" });
            let reply = match res {
                Ok(()) => serde_json::json!({ "ok": true }),
                Err(e) => serde_json::json!({ "ok": false, "message": if e.is_empty() { tr(lang, "failed").to_string() } else { e } }),
            };
            send_json(&mut stream, "200 OK", &reply, false)
        }
        Route::Rename(id) if req.method == "POST" => {
            let (Some(c), Some(lib)) = (clip(&id), lock(&LIBRARY).clone()) else {
                return gone(&mut stream);
            };
            let name = param(&req.query, "name").unwrap_or_default();
            let res = (lib.rename)(&c.path, name.trim());
            *lock(&LIST) = None;
            let reply = match res {
                Ok(p) => serde_json::json!({ "ok": true, "id": ClipEntry::id_of(&p) }),
                Err(e) => serde_json::json!({ "ok": false, "message": e }),
            };
            send_json(&mut stream, "200 OK", &reply, false)
        }
        Route::PushOn if req.method == "POST" => {
            let sub = crate::push::Sub {
                endpoint: param(&req.query, "endpoint").unwrap_or_default(),
                p256dh: param(&req.query, "p256dh").unwrap_or_default(),
                auth: param(&req.query, "auth").unwrap_or_default(),
                best: param(&req.query, "mode").as_deref() != Some("all"),
            };
            let reply = match crate::push::subscribe(sub) {
                Ok(()) => serde_json::json!({ "ok": true }),
                Err(e) => {
                    log::warn!("push subscription: {e}");
                    serde_json::json!({ "ok": false, "message": tr(shared.cfg().lang, "failed") })
                }
            };
            send_json(&mut stream, "200 OK", &reply, false)
        }
        Route::PushOff if req.method == "POST" => {
            let _ = crate::push::unsubscribe(&param(&req.query, "endpoint").unwrap_or_default());
            send_json(&mut stream, "200 OK", &serde_json::json!({ "ok": true }), false)
        }
        Route::PushTest if req.method == "POST" => {
            let lang = shared.cfg().lang;
            let msg = crate::push::Message {
                title: "ClipTool".into(),
                body: tr(lang, "push_test_body").into(),
                url: "./".into(),
                tag: "test".into(),
            };
            let reply = match crate::push::send_one(&param(&req.query, "endpoint").unwrap_or_default(), &msg) {
                Ok(()) => serde_json::json!({ "ok": true }),
                Err(e) if e == "gone" || e == "not subscribed" => {
                    serde_json::json!({ "ok": false, "gone": true, "message": tr(lang, "push_gone") })
                }
                Err(e) => {
                    log::warn!("push test: {e}");
                    serde_json::json!({ "ok": false, "message": tr(lang, "push_fail") })
                }
            };
            send_json(&mut stream, "200 OK", &reply, false)
        }
        Route::Make(_) | Route::Delete(_) | Route::Rename(_) | Route::PushOn | Route::PushOff | Route::PushTest => {
            not_allowed(&mut stream, "POST")
        }
        _ if !get => not_allowed(&mut stream, "GET, HEAD"),
        Route::Redirect => {
            let location = format!("/{}/", shared.token);
            send(&mut stream, "301 Moved Permanently", "", CSP_NONE, &[("Location", location)], b"", head)
        }
        Route::Page => {
            let nonce = crate::phone::token().unwrap_or_default();
            let csp = CSP_PAGE.replace("{nonce}", &nonce);
            let body = page(shared.cfg().lang, &nonce);
            send(&mut stream, "200 OK", "text/html; charset=utf-8", &csp, &[], body.as_bytes(), head)
        }
        Route::Status => {
            let status = (shared.cfg().status)();
            send_json(&mut stream, "200 OK", &status, head)
        }
        Route::Manifest => {
            let body = manifest(shared.cfg().lang);
            send(&mut stream, "200 OK", "application/manifest+json", CSP_NONE, &[], body.as_bytes(), head)
        }
        Route::Icon => send(&mut stream, "200 OK", "image/svg+xml", CSP_NONE, &[], ICON.as_bytes(), head),
        Route::PngIcon => send(&mut stream, "200 OK", "image/png", CSP_NONE, &[], ICON_PNG, head),
        Route::Clips => send_json(&mut stream, "200 OK", &clips(), head),
        Route::Thumb(id) => {
            let picture = clip(&id).and_then(|c| {
                let lib = lock(&LIBRARY).clone()?;
                // (A screenshot itself has several megabytes; the gallery shows many of them.)
                (lib.thumb)(&c.path).or_else(|| (c.image && c.size <= SMALL_IMAGE).then_some(c.path))
            });
            match picture.and_then(|p| Some((std::fs::read(&p).ok()?, p))) {
                Some((bytes, p)) => {
                    let png = p.extension().map(|e| e.eq_ignore_ascii_case("png")).unwrap_or(false);
                    let cache = [("Cache-Control", "private, max-age=86400".to_string())];
                    send(&mut stream, "200 OK", if png { "image/png" } else { "image/jpeg" }, CSP_NONE, &cache, &bytes, head)
                }
                None => send(&mut stream, "404 Not Found", "", CSP_NONE, &[], b"", head),
            }
        }
        // The file itself, with ranges (seeking, and Safari asks for pieces before it plays). Without
        // one it is loaded as a whole (to share it).
        Route::Media(id) => match clip(&id) {
            Some(c) => {
                let _place = patient(&stream, req.range.is_none());
                crate::phone::send_file(&mut stream, &c.path, &req, false, &shared.stop)
            }
            None => send(&mut stream, "404 Not Found", "", CSP_NONE, &[], b"", head),
        },
        Route::Small(id) => {
            let small = clip(&id).and_then(|c| {
                let lib = lock(&LIBRARY).clone()?;
                // None can be made: the player gets the original (see NO_SMALL). Sharing does not, it
                // would load hours of video into the phone's memory.
                (lib.small)(&c.path).or_else(|| (req.range.is_some() && no_small_since(&id).is_some()).then_some(c.path))
            });
            match small {
                Some(p) => {
                    let _place = patient(&stream, req.range.is_none());
                    crate::phone::send_file(&mut stream, &p, &req, false, &shared.stop)
                }
                None => send(&mut stream, "404 Not Found", "", CSP_NONE, &[], b"", head),
            }
        }
        Route::Job(id) => match asked_job(&id, shared.cfg().lang) {
            Some(info) => send_json(&mut stream, "200 OK", &info, head),
            None => send(&mut stream, "404 Not Found", "", CSP_NONE, &[], b"", head),
        },
        Route::Worker => {
            let extra = [("Cache-Control", "no-cache".to_string())];
            send(&mut stream, "200 OK", "text/javascript; charset=utf-8", CSP_NONE, &extra, WORKER.as_bytes(), head)
        }
        Route::PushKey => {
            let key = crate::push::public_key().ok();
            send_json(&mut stream, "200 OK", &serde_json::json!({ "key": key }), head)
        }
        Route::PushState => {
            let sub = crate::push::subscribed(&param(&req.query, "endpoint").unwrap_or_default());
            let reply = serde_json::json!({ "on": sub.is_some(), "best": sub.map(|s| s.best).unwrap_or(true) });
            send_json(&mut stream, "200 OK", &reply, head)
        }
        Route::Download(id) => match clip(&id) {
            Some(c) => {
                let _place = patient(&stream, true);
                crate::phone::send_file(&mut stream, &c.path, &req, true, &shared.stop)
            }
            None => send(&mut stream, "404 Not Found", "", CSP_NONE, &[], b"", head),
        },
    }
}

/// A screenshot up to this size may be its own preview.
const SMALL_IMAGE: u64 = 500_000;

/// One of the downloads that may wait for a slow phone.
struct Patient<'a>(&'a Shared);

impl<'a> Patient<'a> {
    fn take(shared: &'a Shared) -> Option<Patient<'a>> {
        let place = Patient(shared);
        (shared.patient.fetch_add(1, Ordering::SeqCst) < MAX_PATIENT).then_some(place)
    }
}

impl Drop for Patient<'_> {
    fn drop(&mut self) {
        self.0.patient.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Runs `action` unless it is a double tap or too many came in. Returns the HTTP status and the reply.
fn run_action(shared: &Shared, action: Action) -> (&'static str, Reply) {
    let cfg = shared.cfg();
    let started = Instant::now();
    let pass = lock(&shared.gate).check(action, started);
    match pass {
        Pass::Go => {}
        Pass::Repeat(reply) => {
            let reply = reply.unwrap_or_else(|| Reply { ok: true, message: tr(cfg.lang, "busy").into() });
            return ("200 OK", reply);
        }
        Pass::TooMany => {
            return ("429 Too Many Requests", Reply { ok: false, message: tr(cfg.lang, "too_many").into() });
        }
    }
    let stream_ready = || {
        let s = (cfg.status)();
        s.can_stream || s.streaming
    };
    let reply = if action == Action::Stream && !stream_ready() {
        Reply { ok: false, message: tr(cfg.lang, "no_stream").into() }
    } else {
        match (cfg.on_action)(action) {
            Ok(message) => Reply { ok: true, message },
            Err(message) => Reply { ok: false, message },
        }
    };
    log::info!("remote control: {} -> {}", action.name(), if reply.ok { "ok" } else { "failed" });
    lock(&shared.gate).done(action, started, &reply);
    ("200 OK", reply)
}

const ICON: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 96 96\">\
<rect width=\"96\" height=\"96\" rx=\"22\" fill=\"#0b0b0e\"/><circle cx=\"48\" cy=\"48\" r=\"27\" fill=\"#ff5266\"/>\
<path d=\"M41 35v26l21-13z\" fill=\"#fff\"/></svg>";

/// The phone app's service worker: shows the notifications ClipTool sends (Web Push) and opens
/// the clip on a tap.
const WORKER: &str = r#"self.addEventListener('install',()=>self.skipWaiting());
self.addEventListener('activate',e=>e.waitUntil(self.clients.claim()));
self.addEventListener('push',e=>{let d={};try{d=e.data?e.data.json():{}}catch(x){d={body:e.data?e.data.text():''}}
e.waitUntil(self.registration.showNotification(d.title||'ClipTool',{body:d.body||'',tag:d.tag||undefined,icon:'icon.png',badge:'icon.png',data:{url:d.url||'./'}}))});
self.addEventListener('notificationclick',e=>{e.notification.close();
const scope=self.registration.scope;let url=new URL((e.notification.data&&e.notification.data.url)||'./',scope).href;
if(!url.startsWith(scope))url=scope;
e.waitUntil(self.clients.matchAll({type:'window',includeUncontrolled:true}).then(ws=>{
for(const w of ws){if(w.url.startsWith(self.registration.scope)&&'focus' in w){return w.focus().then(f=>(f||w).navigate?(f||w).navigate(url):null).catch(()=>null)}}
return self.clients.openWindow(url)}))});
"#;

/// Home screen icon of iPhones (they take no SVG).
const ICON_PNG: &[u8] = include_bytes!("../../ui/icon.png");

fn manifest(lang: Lang) -> String {
    serde_json::json!({
        "name": "ClipTool",
        "short_name": "ClipTool",
        "lang": lang.code(),
        "start_url": "./",
        "scope": "./",
        "display": "standalone",
        "orientation": "portrait",
        "background_color": "#0b0b0e",
        "theme_color": "#0b0b0e",
        "icons": [{ "src": "icon.svg", "sizes": "any", "type": "image/svg+xml", "purpose": "any" },
                  { "src": "icon.png", "sizes": "512x512", "type": "image/png", "purpose": "any" }],
    })
    .to_string()
}

fn page(lang: Lang, nonce: &str) -> String {
    let mut html = PAGE.replace("{{lang}}", lang.code()).replace("{{nonce}}", nonce);
    for (key, _, _) in TEXTS {
        html = html.replace(&format!("{{{{{key}}}}}"), &esc(tr(lang, key)));
    }
    let texts: serde_json::Map<String, serde_json::Value> =
        TEXTS.iter().map(|(k, _, _)| (k.to_string(), tr(lang, k).into())).collect();
    // "</" must not end the script element early.
    let json = serde_json::Value::Object(texts).to_string().replace("</", "<\\/");
    html.replace("{{texts}}", &json)
}

const PAGE: &str = r##"<!doctype html>
<html lang="{{lang}}"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">
<meta name="theme-color" content="#0b0b0e">
<meta name="color-scheme" content="dark">
<meta name="referrer" content="no-referrer">
<meta name="mobile-web-app-capable" content="yes">
<meta name="apple-mobile-web-app-capable" content="yes">
<meta name="apple-mobile-web-app-status-bar-style" content="black-translucent">
<meta name="apple-mobile-web-app-title" content="ClipTool">
<link rel="manifest" href="app.webmanifest">
<link rel="icon" href="icon.svg" type="image/svg+xml">
<link rel="apple-touch-icon" href="icon.png">
<title>ClipTool</title>
<style>
:root{--bg:#0b0b0e;--s1:#1b1b20;--s2:#232329;--s0:#141418;--line:rgba(255,255,255,.07);--line2:rgba(255,255,255,.13);
--fg:#f4f4f6;--fg2:#a7a7b0;--fg3:#6f6f79;--acc:#ff5266;--acc2:#f2344d;--ok:#3ccf91;--gold:#ffc53d;color-scheme:dark}
*{box-sizing:border-box;-webkit-tap-highlight-color:transparent}
html,body{margin:0;background:var(--bg);color:var(--fg)}
body{font:16px/1.4 "Segoe UI Variable","Segoe UI",system-ui,-apple-system,Roboto,sans-serif;min-height:100vh;min-height:100dvh;
-webkit-user-select:none;user-select:none;-webkit-text-size-adjust:100%}
main{max-width:720px;margin:0 auto;padding:calc(14px + env(safe-area-inset-top)) 16px calc(96px + env(safe-area-inset-bottom))}
header{display:flex;align-items:center;gap:10px;margin:4px 2px 14px}
.logo{width:28px;height:28px;border-radius:8px;background:var(--acc);display:grid;place-items:center;flex:none}
.logo svg{width:14px;height:14px}
.brand{font-weight:700;font-size:18px;min-width:0}.brand small{color:var(--fg2);font-weight:500;font-size:14px;margin-left:6px}
.hbtn{margin-left:auto;appearance:none;border:1px solid var(--line2);background:var(--s1);color:var(--fg);font:inherit;font-size:14px;font-weight:600;
padding:7px 13px;border-radius:18px;display:flex;align-items:center;gap:6px;flex:none}
.hbtn svg{width:16px;height:16px}
.card{background:var(--s1);border:1px solid var(--line);border-radius:18px;padding:14px 16px;margin-bottom:14px;transition:opacity .2s}
.card h2{font-size:16px;margin:0 0 4px}
.card p{color:var(--fg2);font-size:13.5px;margin:6px 0 0}
.row{display:flex;align-items:center;gap:10px;min-height:26px}
.dot{width:12px;height:12px;border-radius:50%;background:var(--fg3);flex:none}
.dot.on{background:var(--acc);animation:pulse 1.6s infinite}
.dot.wait{background:var(--gold)}
.dot.ok{background:var(--ok)}
@keyframes pulse{0%{box-shadow:0 0 0 0 rgba(255,82,102,.55)}70%{box-shadow:0 0 0 9px rgba(255,82,102,0)}100%{box-shadow:0 0 0 0 rgba(255,82,102,0)}}
#state{font-weight:600}
.live{margin-left:auto;background:var(--acc);color:#fff;font-weight:700;font-size:12px;padding:3px 8px;border-radius:7px;
letter-spacing:.5px;font-variant-numeric:tabular-nums;white-space:nowrap}
.game{color:var(--fg2);font-size:14px;margin:2px 0 0 22px;overflow-wrap:anywhere}
.stats{display:grid;grid-template-columns:1fr 1fr;gap:8px;margin-top:12px}
.stats div{background:var(--s0);border-radius:12px;padding:8px 12px}
.k{display:block;color:var(--fg3);font-size:12px}
.v{font-size:19px;font-weight:600;font-variant-numeric:tabular-nums}
.err{margin-top:10px;color:var(--acc);font-size:14px;overflow-wrap:anywhere}
.last{margin-top:10px;color:var(--fg2);font-size:13px;overflow-wrap:anywhere}
.btn{appearance:none;-webkit-appearance:none;border:1px solid var(--line);background:var(--s1);color:var(--fg);border-radius:18px;
font:inherit;font-weight:600;font-size:16px;min-height:84px;padding:10px 8px;display:flex;flex-direction:column;align-items:center;
justify-content:center;gap:7px;touch-action:manipulation;cursor:pointer;transition:transform .08s,background .15s,opacity .2s;width:100%}
.btn svg{width:24px;height:24px;flex:none}
.btn:active{transform:scale(.97);background:var(--s2)}
.btn.busy{opacity:.55}
.btn:disabled{opacity:.3}
.btn.on{border-color:rgba(255,82,102,.55);color:var(--acc)}
.btn.primary{min-height:140px;background:var(--acc);border-color:var(--acc);color:#fff;font-size:23px;margin-bottom:12px;
box-shadow:0 10px 30px rgba(255,82,102,.28)}
.btn.primary svg{width:36px;height:36px}
.btn.primary:active{background:var(--acc2)}
.small{font-size:13px;font-weight:500;opacity:.85;min-height:18px}
.grid{display:grid;grid-template-columns:1fr 1fr;gap:12px}
.wide{grid-column:1/-1}
.toast{position:fixed;left:50%;bottom:calc(84px + env(safe-area-inset-bottom));transform:translate(-50%,16px);width:max-content;
max-width:calc(100% - 32px);background:#232329;border:1px solid var(--line2);color:var(--fg);padding:12px 16px;border-radius:14px;
font-size:15px;opacity:0;pointer-events:none;transition:opacity .2s,transform .2s;box-shadow:0 14px 34px rgba(0,0,0,.5);text-align:center;z-index:40}
.toast.show{opacity:1;transform:translate(-50%,0)}
.toast.bad{border-color:var(--acc);color:#ffd5da}
.off .card{opacity:.75}
[hidden]{display:none!important}
.spin{width:16px;height:16px;border-radius:50%;border:2px solid rgba(255,255,255,.2);border-top-color:var(--acc);animation:spin .8s linear infinite;flex:none}
@keyframes spin{to{transform:rotate(360deg)}}
/* buttons in a row, one chosen */
.seg{display:flex;background:var(--s0);border:1px solid var(--line);border-radius:12px;padding:3px;gap:3px;margin-top:10px}
.seg button{flex:1;appearance:none;border:0;background:none;color:var(--fg2);font:inherit;font-size:14px;font-weight:600;padding:8px 4px;border-radius:9px;min-width:0}
.seg button.on{background:var(--s2);color:var(--fg)}
.act{appearance:none;border:1px solid var(--line2);background:var(--s2);color:var(--fg);border-radius:12px;font:inherit;font-weight:600;
font-size:15px;min-height:44px;padding:8px 14px}
.act.main{background:var(--acc);border-color:var(--acc);color:#fff}
.act:disabled{opacity:.4}
.acts{display:flex;gap:10px;margin-top:12px;flex-wrap:wrap}
.acts .act{flex:1}
/* gallery */
.jobs{display:flex;align-items:center;gap:10px;background:var(--s1);border:1px solid var(--line2);border-radius:14px;padding:10px 14px;
margin:0 0 12px;font-size:14px;font-weight:600}
.filters{display:flex;gap:8px;overflow-x:auto;margin:0 -16px 12px;padding:2px 16px 4px;scrollbar-width:none}
.filters::-webkit-scrollbar{display:none}
.chip{flex:none;appearance:none;border:1px solid var(--line2);background:transparent;color:var(--fg2);font:inherit;font-size:14px;font-weight:600;
padding:7px 14px;border-radius:18px;white-space:nowrap}
.chip.on{background:rgba(255,82,102,.16);border-color:rgba(255,82,102,.6);color:var(--fg)}
.gallery{display:grid;grid-template-columns:1fr 1fr;gap:12px}
@media (min-width:600px){.gallery{grid-template-columns:1fr 1fr 1fr}}
.tile{appearance:none;border:0;background:none;color:inherit;font:inherit;text-align:left;padding:0;min-width:0}
.th{position:relative;aspect-ratio:16/9;border-radius:12px;overflow:hidden;background:var(--s1);border:1px solid var(--line)}
.th img{width:100%;height:100%;object-fit:cover;display:block;opacity:0;transition:opacity .2s}
.th img.ok{opacity:1}
.dur{position:absolute;right:6px;bottom:6px;background:rgba(0,0,0,.72);color:#fff;font-size:11.5px;font-weight:700;padding:2px 6px;
border-radius:6px;font-variant-numeric:tabular-nums}
.star{position:absolute;left:6px;top:5px;color:var(--gold);font-size:16px;text-shadow:0 1px 3px rgba(0,0,0,.8)}
.badge{position:absolute;left:6px;bottom:6px;background:rgba(0,0,0,.72);color:#fff;font-size:11px;font-weight:600;padding:2px 6px;border-radius:6px}
.tt{font-weight:600;font-size:14px;margin-top:6px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.td{color:var(--fg3);font-size:12px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.empty{color:var(--fg2);text-align:center;margin:48px 12px}
/* viewer */
.viewer{position:fixed;inset:0;background:#000;z-index:20;display:flex;flex-direction:column;
padding:env(safe-area-inset-top) 0 env(safe-area-inset-bottom)}
.vtop{display:flex;align-items:center;gap:10px;padding:10px 12px}
.vclose{appearance:none;border:0;background:rgba(255,255,255,.12);color:#fff;width:38px;height:38px;border-radius:50%;font-size:20px;flex:none}
.vtitle{font-weight:700;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.vmedia{flex:1;min-height:0;display:flex;align-items:center;justify-content:center;position:relative}
.vmedia video,.vmedia img{width:100%;max-height:100%;background:#000}
.vload{position:absolute;inset:auto 16px;display:flex;align-items:center;justify-content:center;gap:10px;background:rgba(20,20,24,.9);
border:1px solid var(--line2);border-radius:14px;padding:12px 14px;font-size:14px;font-weight:600}
.vbar{padding:12px 16px 14px;background:linear-gradient(transparent,rgba(0,0,0,.6))}
.vmeta{color:var(--fg2);font-size:13px;margin-bottom:10px}
.vbtns{display:grid;grid-template-columns:1fr 1fr 1fr;gap:8px}
.vbtn{appearance:none;border:1px solid var(--line2);background:var(--s1);color:var(--fg);border-radius:14px;font:inherit;font-weight:600;font-size:13px;
min-height:58px;padding:6px 4px;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:4px;text-decoration:none;min-width:0}
.vbtn svg{width:20px;height:20px;flex:none}
.vbtn span{white-space:nowrap;overflow:hidden;text-overflow:ellipsis;max-width:100%}
.vbtn.on{color:var(--gold);border-color:rgba(255,197,61,.5)}
.vbtn.ready{background:var(--acc);border-color:var(--acc);color:#fff}
.vbtn.bad{color:#ff9aa6}
.vbtn:disabled{opacity:.4}
.vhint{color:var(--fg3);font-size:12.5px;margin:10px 0 0}
.verr{color:#ffd5da;background:rgba(255,82,102,.15);border:1px solid rgba(255,82,102,.4);border-radius:12px;padding:10px 12px;font-size:14px;margin:0 16px}
.cut{background:var(--s1);border:1px solid var(--line2);border-radius:16px;padding:12px}
.cutrow{display:grid;grid-template-columns:auto 1fr auto;align-items:center;gap:10px;margin-bottom:8px}
.cutrow b{font-variant-numeric:tabular-nums;font-size:17px}
.cutrow span{color:var(--fg3);font-size:13px}
.cutlen{color:var(--fg2);font-size:13px;margin-top:8px}
/* sheet */
.sheetbg{position:fixed;inset:0;background:rgba(0,0,0,.55);z-index:30;display:flex;align-items:flex-end;justify-content:center}
.sheet{width:100%;max-width:720px;background:var(--s1);border:1px solid var(--line2);border-radius:20px 20px 0 0;
padding:16px 16px calc(16px + env(safe-area-inset-bottom))}
.sheet h2{font-size:17px;margin:2px 4px 12px}
.opt{appearance:none;width:100%;text-align:left;border:1px solid var(--line);background:var(--s0);color:var(--fg);font:inherit;border-radius:14px;
padding:12px 14px;margin-bottom:10px;display:block}
.opt b{display:block;font-size:15.5px}
.opt span{color:var(--fg2);font-size:13px}
.opt:disabled{opacity:.45}
/* tab bar */
.tabs{position:fixed;left:0;right:0;bottom:0;display:flex;justify-content:center;gap:4px;padding:8px 12px calc(8px + env(safe-area-inset-bottom));
background:rgba(11,11,14,.92);-webkit-backdrop-filter:blur(14px);backdrop-filter:blur(14px);border-top:1px solid var(--line);z-index:10}
.tab{appearance:none;border:0;background:none;color:var(--fg3);font:inherit;font-size:12px;font-weight:600;display:flex;flex-direction:column;
align-items:center;gap:3px;padding:4px 10px;min-width:92px}
.tab svg{width:24px;height:24px}
.tab.on{color:var(--acc)}
</style></head>
<body>
<main id="v-clips">
<header><div class="logo"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M7 4v16l13-8z" fill="#fff"/></svg></div>
<div class="brand">ClipTool<small>{{tab_clips}}</small></div>
<button class="hbtn" id="mk"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" aria-hidden="true"><path d="M12 5v14M5 12h14"/></svg>{{make}}</button></header>
<div class="jobs" id="jobs" hidden><span class="spin"></span><span id="jobt"></span></div>
<div class="filters" id="filters"></div>
<div class="gallery" id="gallery"></div>
<p class="empty" id="empty" hidden>{{empty}}</p>
</main>
<main id="v-remote" hidden>
<header><div class="logo"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M7 4v16l13-8z" fill="#fff"/></svg></div>
<div class="brand">ClipTool<small>{{title}}</small></div></header>
<section class="card" aria-live="polite">
<div class="row"><span class="dot" id="dot"></span><span id="state">{{connecting}}</span><span class="live" id="live" hidden>LIVE <span id="livet"></span></span></div>
<div class="game" id="game"></div>
<div class="stats" id="stats"><div><span class="k">{{buffer}}</span><span class="v" id="buf">–</span></div>
<div><span class="k">{{session}}</span><span class="v" id="ses">–</span></div></div>
<div class="err" id="err" hidden></div>
<div class="last" id="last" hidden></div>
</section>
<button class="btn primary" data-a="save" id="b-save"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 4v11m-5-5 5 5 5-5M5 20h14"/></svg><span>{{save}}</span><span class="small" id="save-sub"></span></button>
<div class="grid">
<button class="btn" data-a="long"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/></svg><span>{{long}}</span></button>
<button class="btn" data-a="marker"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M6 21V4h11l-2.5 4.5L17 13H6"/></svg><span>{{marker}}</span></button>
<button class="btn" data-a="shot"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 8h3l2-3h6l2 3h3v11H4z"/><circle cx="12" cy="13" r="3.5"/></svg><span>{{shot}}</span></button>
<button class="btn" data-a="replay"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 12a8 8 0 1 0 2.4-5.7M4 4v5h5"/></svg><span>{{replay}}</span></button>
<button class="btn" data-a="record" id="b-record"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><circle cx="12" cy="12" r="8.5"/><circle cx="12" cy="12" r="4" fill="currentColor"/></svg><span>{{record}}</span></button>
<button class="btn" data-a="session" id="b-session"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="13.5" r="7.5"/><path d="M12 13.5V10M10 3h4"/></svg><span>{{session}}</span></button>
<button class="btn wide" data-a="stream" id="b-stream" hidden><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="2"/><path d="M8.2 8.2a5.4 5.4 0 0 0 0 7.6m7.6-7.6a5.4 5.4 0 0 1 0 7.6M5.1 5.1a9.8 9.8 0 0 0 0 13.8m13.8-13.8a9.8 9.8 0 0 1 0 13.8"/></svg><span>{{stream}}</span></button>
</div>
</main>
<main id="v-set" hidden>
<header><div class="logo"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M7 4v16l13-8z" fill="#fff"/></svg></div>
<div class="brand">ClipTool<small>{{tab_set}}</small></div></header>
<section class="card"><h2>{{q_title}}</h2>
<div class="seg" id="qseg"><button data-q="auto">{{q_auto}}</button><button data-q="orig">{{q_orig}}</button><button data-q="small">{{q_small}}</button></div>
<p id="qhint"></p></section>
<section class="card"><h2>{{push_title}}</h2>
<div class="row"><span class="dot" id="pdot"></span><span id="pstate">{{push_off}}</span></div>
<div id="pctl"><div class="seg" id="pseg"><button data-p="all">{{push_all}}</button><button data-p="best">{{push_best}}</button></div>
<div class="acts"><button class="act main" id="pon">{{push_on}}</button><button class="act" id="ptest" hidden>{{push_test}}</button><button class="act" id="poff" hidden>{{push_disable}}</button></div></div>
<p id="phint"></p></section>
<section class="card"><h2>{{conn_title}}</h2><p id="conn"></p></section>
</main>
<div class="viewer" id="viewer" hidden>
<div class="vtop"><button class="vclose" id="vclose" aria-label="{{close}}">&#x2715;</button><div class="vtitle" id="vtitle"></div></div>
<div class="vmedia"><video id="vvideo" controls playsinline preload="metadata"></video><img id="vimg" alt="" hidden>
<div class="vload" id="vload" hidden><span class="spin"></span><span>{{preparing}}</span></div></div>
<p class="verr" id="verr" hidden>{{cant_play}}</p>
<div class="vbar"><div class="vmeta" id="vmeta"></div>
<div id="vmain"><div class="vbtns">
<button class="vbtn" id="vfav"><svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="m12 3.5 2.6 5.4 5.9.8-4.3 4.1 1 5.9L12 16.9l-5.2 2.8 1-5.9-4.3-4.1 5.9-.8z"/></svg><span>{{favorite}}</span></button>
<button class="vbtn" id="vshare"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 15V3m-4 4 4-4 4 4M6 11H5v10h14V11h-1"/></svg><span id="vsharet">{{share}}</span></button>
<a class="vbtn" id="vdl" download><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 4v11m-5-5 5 5 5-5M5 20h14"/></svg><span>{{download}}</span></a>
<button class="vbtn" id="vcut"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="6" cy="6" r="3"/><circle cx="6" cy="18" r="3"/><path d="M20 4 8.1 15.9M14.5 14.5 20 20M8.1 8.1 12 12"/></svg><span>{{cut}}</span></button>
<button class="vbtn" id="vren"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 20h4L19 9l-4-4L4 16z"/></svg><span>{{rename}}</span></button>
<button class="vbtn bad" id="vdel"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 7h16M9 7V4h6v3m-9 0 1 13h10l1-13"/></svg><span>{{delete}}</span></button>
</div><p class="vhint" id="vhint"></p></div>
<div class="cut" id="cutp" hidden>
<div class="cutrow"><span>{{cut_start}}</span><b id="cst">0:00</b><button class="act" id="cs">{{cut_here}}</button></div>
<div class="cutrow"><span>{{cut_end}}</span><b id="cen">0:00</b><button class="act" id="ce">{{cut_here}}</button></div>
<div class="seg" id="cfmt"><button data-f="0">{{cut_orig}}</button><button data-f="1">{{cut_up}}</button></div>
<div class="seg" id="cpos" hidden><button data-x="0">{{cut_left}}</button><button data-x="0.5">{{cut_mid}}</button><button data-x="1">{{cut_right}}</button></div>
<div class="cutlen" id="clen"></div>
<div class="acts"><button class="act" id="cno">{{cancel}}</button><button class="act main" id="cgo">{{cut_make}}</button></div>
</div></div>
</div>
<div class="sheetbg" id="sheet" hidden><div class="sheet" role="dialog" aria-modal="true">
<h2>{{make}}</h2>
<button class="opt" id="mrecap"><b>{{recap}}</b><span>{{recap_sub}}</span></button>
<button class="opt" id="mmont"><b>{{montage}}</b><span id="mmonts"></span></button>
<button class="act" id="mno" style="width:100%">{{cancel}}</button>
</div></div>
<nav class="tabs">
<button class="tab on" data-v="clips"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="5" width="18" height="14" rx="3"/><path d="M10 9.5v5l4.5-2.5z" fill="currentColor"/></svg>{{tab_clips}}</button>
<button class="tab" data-v="remote"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><rect x="7" y="2.5" width="10" height="19" rx="3"/><circle cx="12" cy="8" r="2"/><path d="M10 14h4M10 17h4"/></svg>{{title}}</button>
<button class="tab" data-v="set"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 7h10M18 7h2M4 17h4M12 17h8"/><circle cx="16" cy="7" r="2"/><circle cx="10" cy="17" r="2"/></svg>{{tab_set}}</button>
</nav>
<div class="toast" id="toast" role="status" aria-live="polite"></div>
<script nonce="{{nonce}}">
(()=>{
const T={{texts}};
const $=id=>document.getElementById(id);
let timer=0,toastTimer=0,inflight=false,online=true,expired=false,view='clips';
const two=n=>String(n).padStart(2,'0');
const fmt=s=>{s=Math.max(0,Math.floor(s));const h=Math.floor(s/3600),m=Math.floor(s%3600/60),x=s%60;return h?h+':'+two(m)+':'+two(x):m+':'+two(x)};
const q=o=>Object.entries(o).map(([k,v])=>k+'='+encodeURIComponent(v)).join('&');
const sleep=ms=>new Promise(r=>setTimeout(r,ms));
function toast(msg,bad){const t=$('toast');t.textContent=msg;t.classList.toggle('bad',!!bad);t.classList.add('show');
clearTimeout(toastTimer);toastTimer=setTimeout(()=>t.classList.remove('show'),3000)}
const okId=s=>typeof s==='string'&&/^[0-9a-f]{32}$/.test(s);
/* JSON from the PC; {status, j} (j null when there is none). A 404 without JSON: the link is wrong (the PC
and the relay say so that way); a clip that is gone comes as JSON. (job/: a job the PC does not know.) */
async function api(path,method){const r=await fetch(path,{method:method||'GET',cache:'no-store'});let j=null;try{j=await r.json()}catch(e){}
if(r.status===404&&!j&&!path.startsWith('job/')){expired=true}return {status:r.status,j}}
function setOnline(on){online=on;document.body.classList.toggle('off',!on);
document.querySelectorAll('.btn').forEach(b=>b.disabled=!on)}
function label(a,text,on){const b=$('b-'+a);b.querySelector('span').textContent=text;b.classList.toggle('on',!!on)}
function render(s){
$('dot').className='dot'+(s.recording?' on':s.starting?' wait':'');
$('state').textContent=s.recording?T.state_on:s.starting?T.state_starting:T.state_off;
$('game').textContent=s.game||T.no_game;
$('stats').hidden=false;
$('buf').textContent=(s.recording||s.buffered)?s.buffered+' s':'–';
$('ses').textContent=s.session_secs!=null?fmt(s.session_secs):'–';
$('save-sub').textContent=s.clip_seconds?T.save_sub.replace('{n}',s.clip_seconds):'';
$('live').hidden=!s.streaming;$('livet').textContent=s.stream_secs!=null?fmt(s.stream_secs):'';
$('err').hidden=!s.stream_error;$('err').textContent=s.stream_error||'';
$('last').hidden=!s.last_clip;$('last').textContent=s.last_clip?T.last_clip+': '+s.last_clip:'';
label('record',(s.recording||s.starting)?T.record_off:T.record_on,s.recording);
const ses=s.session_secs!=null;label('session',ses?T.session_off:T.session_on,ses);
label('stream',s.streaming?T.stream_off:T.stream_on,s.streaming);
$('b-stream').hidden=!(s.can_stream||s.streaming)}
function lost(text,hint){setOnline(false);$('dot').className='dot';$('state').textContent=text;$('game').textContent=hint;
$('stats').hidden=true;$('live').hidden=true;$('err').hidden=true;$('last').hidden=true}
async function poll(){
if(inflight||expired||view!=='remote')return;clearTimeout(timer);
if(document.hidden)return;
inflight=true;
try{const r=await fetch('status',{cache:'no-store',signal:AbortSignal.timeout?AbortSignal.timeout(4000):undefined});
if(r.status===404){expired=true;lost(T.expired,'');return}
if(!r.ok)throw new Error(r.status);
render(await r.json());setOnline(true)}
catch(e){lost(T.offline,lan?T.offline_hint:T.offline_away)}
finally{inflight=false;if(!expired&&view==='remote')timer=setTimeout(poll,1000)}}
document.querySelectorAll('.btn[data-a]').forEach(b=>b.addEventListener('click',async()=>{
if(b.classList.contains('busy')||!online)return;
if(navigator.vibrate)navigator.vibrate(30);
b.classList.add('busy');
try{const r=await fetch('action/'+b.dataset.a,{method:'POST',cache:'no-store'});
let j=null;try{j=await r.json()}catch(e){}
if(j)toast(j.message||(j.ok?T.done:T.offline),!j.ok);else if(r.status===404){expired=true;lost(T.expired,'')}else toast(T.offline,true)}
catch(e){toast(T.offline,true)}
finally{b.classList.remove('busy');poll()}}));
/* ---- home network or on the go (through the relay server) */
const lan=/^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.|127\.|169\.254\.|localhost$|\[?f[cd]|\[?fe80)|\.local$/i.test(location.hostname);
let quality=localStorage.getItem('ct-quality')||'auto';
const wantSmall=()=>quality==='small'||(quality==='auto'&&!lan);
/* ---- work on the PC (phone version, cut, recap, montage): started, then asked how it goes */
const running=new Map();let jobSeq=0;
function showJobs(){const l=[...running.values()].filter(x=>x);$('jobs').hidden=!l.length;if(l.length)$('jobt').textContent=l[l.length-1]}
/* An error that says why: .gone (the clip is not on the PC any more), .offline (no answer from the PC). */
const fail=(m,why)=>Object.assign(new Error(m),why);
async function runJob(path,text){const n=++jobSeq;
try{let {j,status}=await api(path,'POST').catch(()=>({status:0,j:null}));
if(!j)throw status===404?fail(T.expired):fail(T.offline,{offline:true});
if(j.ok===false)throw fail(j.message||T.failed,{gone:!!j.gone});
if(j.id&&!okId(j.id))throw new Error(T.failed);
running.set(n,text);showJobs();
for(let tries=0;j.state==='waiting'||j.state==='running';tries++){await sleep(tries<10?700:1500);
let r=null;try{r=await api('job/'+j.id)}catch(e){}
/* No answer, or none from the PC (502/504 of the relay, a page in between): ask again. 404: the PC does not
know the job (ClipTool started again), or the link is not valid any more (a new one was made on the PC). */
if(!r||!r.j){if(r&&r.status===404){const st=await fetch('status',{cache:'no-store'}).catch(()=>null);
if(st&&st.status===404){expired=true;throw fail(T.expired)}throw new Error(T.failed)}
if(tries>400)throw fail(T.offline,{offline:true});continue}
if(!okId(r.j.id))throw new Error(r.j.message||T.failed);j=r.j}
if(j.state!=='done')throw new Error(j.error||T.failed);if(j.clip!=null&&!okId(j.clip))throw new Error(T.failed);return j.clip}
finally{running.delete(n);showJobs()}}
/* ---- gallery */
let clips=[],filter='*',listAt=0;
const loc=document.documentElement.lang==='de'?'de-DE':'en-GB';
const size=b=>b>=1e9?(b/1e9).toFixed(1)+' GB':b>=1e6?Math.round(b/1e6)+' MB':Math.round(b/1e3)+' KB';
const when=d=>new Date(d*1000).toLocaleString(loc,{day:'numeric',month:'short',hour:'2-digit',minute:'2-digit'});
const el=(tag,cls,text)=>{const e=document.createElement(tag);if(cls)e.className=cls;if(text!=null)e.textContent=text;return e};
/* Preview pictures one after another (the PC makes missing ones first). One that does not come is asked for
twice more, a moment later (on the go a request may get lost). */
const queue=[];let loading=0;
function pump(){while(loading<3&&queue.length){const img=queue.shift(),n=+img.dataset.tries||0;loading++;
img.onload=()=>{img.classList.add('ok');loading--;pump()};
img.onerror=()=>{loading--;if(n<2)setTimeout(()=>{if(img.isConnected){img.dataset.tries=n+1;queue.push(img);pump()}},1500*(n+1));pump()};
img.src=img.dataset.src+(n?'?again='+n:'')}}
const seen=new IntersectionObserver(es=>{for(const e of es)if(e.isIntersecting){seen.unobserve(e.target);queue.push(e.target);pump()}},{rootMargin:'300px'});
function shown(){return clips.filter(c=>filter==='*'||(filter==='fav'?c.favorite:c.game===filter))}
function renderFilters(){
const games=[...new Set(clips.map(c=>c.game))].sort((a,b)=>(a||T.other).localeCompare(b||T.other));
if(filter!=='*'&&filter!=='fav'&&!games.includes(filter))filter='*';
const box=$('filters');box.replaceChildren();
const add=(v,text)=>{const b=el('button','chip'+(filter===v?' on':''),text);b.onclick=()=>{filter=v;renderFilters();renderGallery()};box.append(b)};
add('*',T.all);if(clips.some(c=>c.favorite))add('fav','★ '+T.favs);
for(const g of games)add(g,g||T.other)}
function renderGallery(){
const list=shown(),g=$('gallery');g.replaceChildren();queue.length=0;
$('empty').hidden=list.length>0;
for(const c of list){
const t=el('button','tile');t.onclick=()=>open(c);
const th=el('div','th');const img=el('img');img.alt='';img.dataset.src='thumb/'+c.id;th.append(img);seen.observe(img);
if(c.duration)th.append(el('span','dur',fmt(c.duration)));
if(c.image)th.append(el('span','badge',T.screenshot));
if(c.favorite)th.append(el('span','star','★'));
t.append(th,el('div','tt',c.title||T.other),el('div','td',when(c.date)+' · '+size(c.size)));
g.append(t)}}
async function loadClips(force){
if(!force&&Date.now()-listAt<15000)return;
try{const r=await fetch('clips',{cache:'no-store'});if(r.status===404){expired=true;toast(T.expired,true);return}
if(!r.ok)throw new Error(r.status);
clips=(await r.json()).filter(c=>okId(c.id));listAt=Date.now();renderFilters();renderGallery();openFromHash()}catch(e){toast(lan?T.offline:T.offline_away,true)}}
function openFromHash(){const m=location.hash.match(/clip=([0-9a-f]{32})/);if(!m)return;
history.replaceState(null,'',location.pathname);const c=clips.find(x=>x.id===m[1]);if(c){show('clips');open(c)}}
addEventListener('hashchange',()=>loadClips(true));
/* ---- viewer */
let current=null,openSeq=0,small=false,smallTried=false,share=null,retried='';
function open(c,again){current=c;const n=++openSeq;small=false;smallTried=false;share=null;retried='';
$('vtitle').textContent=c.title||T.other;
$('vmeta').textContent=when(c.date)+' · '+size(c.size)+(c.duration?' · '+fmt(c.duration):'');
const v=$('vvideo'),img=$('vimg');$('verr').hidden=true;$('vload').hidden=true;
v.hidden=c.image;img.hidden=!c.image;$('vcut').disabled=c.image;
showCut(false);markFav();shareLabel(T.share,false);
$('vhint').textContent=canShare()?T.share_hint:T.save_hint;
if(c.image){v.removeAttribute('src');img.src='media/'+c.id}
else if(wantSmall())playSmall(c,n);
else{v.src='media/'+c.id;v.play().catch(()=>{})}
$('vdl').href='download/'+c.id;
if(!again){$('viewer').hidden=false;history.pushState({v:1},'')}}
/* The phone version, else the original; asked for once per opening, so the two never take turns. */
async function playSmall(c,n){const v=$('vvideo');small=true;smallTried=true;$('vload').hidden=false;
try{await runJob('make/small/'+c.id,null);if(n!==openSeq)return;v.src='small/'+c.id;v.play().catch(()=>{})}
catch(e){if(e.gone){vanished(c);return}if(n!==openSeq)return;
/* No answer (or a link that no longer works): the original would not come either. */
if(e.offline||expired){videoError(expired?T.expired:lan?T.offline:T.offline_away);return}
toast(e.message,true);small=false;v.src='media/'+c.id}
finally{if(n===openSeq)$('vload').hidden=true}}
/* The clip is not on the PC any more (deleted or renamed there): one hint, out of the list and the viewer. */
function vanished(c){clips=clips.filter(x=>x.id!==c.id);renderFilters();renderGallery();
if(current&&current.id===c.id)history.back();toast(T.gone,true)}
function close(){openSeq++;const v=$('vvideo');v.pause();v.removeAttribute('src');v.load();$('vimg').removeAttribute('src');$('viewer').hidden=true;current=null;share=null}
function markFav(){$('vfav').classList.toggle('on',!!(current&&current.favorite))}
/* The original does not play (AV1 on an older phone): the phone version does. A connection that broke is
tried once more, from where it was. */
function videoError(text){$('verr').textContent=text;$('verr').hidden=false}
$('vvideo').addEventListener('playing',()=>{retried=''});
$('vvideo').addEventListener('error',()=>{const v=$('vvideo'),src=v.getAttribute('src'),code=v.error&&v.error.code,n=openSeq;
if(!current||current.image||!src)return;
if(code===3||code===4){if(!small&&!smallTried)playSmall(current,n);else videoError(T.cant_play);return}
if(code!==2)return;
if(retried===src){videoError(lan?T.offline:T.offline_away);return}
retried=src;const at=v.currentTime||0,go=!v.paused;
setTimeout(()=>{if(n!==openSeq||v.getAttribute('src')!==src)return;
if(at)v.addEventListener('loadedmetadata',()=>{if(n===openSeq&&v.getAttribute('src')===src)v.currentTime=at},{once:true});
v.load();if(go)v.play().catch(()=>{})},1500)});
$('vclose').onclick=()=>history.back();
addEventListener('popstate',()=>{if(!$('viewer').hidden)close()});
$('vfav').onclick=async()=>{if(!current)return;const c=current,on=!c.favorite;let j=null;
try{j=(await api('favorite/'+c.id+'/'+(on?'on':'off'),'POST')).j}catch(e){}
/* Not done (locked on the go, the clip is gone, no connection): the star stays as it was. */
if(j&&j.ok){c.favorite=on;renderFilters();renderGallery();if(navigator.vibrate)navigator.vibrate(20)}
else if(j&&j.gone)vanished(c);else toast(j&&j.message||T.offline,true);
markFav()};
/* After a change on the PC: the new list, and this clip again (its id may have changed). */
async function reopen(id){await loadClips(true);const n=clips.find(x=>x.id===id);if(n){if($('viewer').hidden)open(n);else open(n,true)}return n}
$('vren').onclick=async()=>{if(!current)return;const c=current;const parts=(c.title||'').split(' · ');
const old=parts.length>1?parts.slice(1).join(' · '):(c.title||'');
const name=prompt(T.rename_q,old);if(name==null||!name.trim()||name.trim()===old)return;
try{const {j}=await api('rename/'+c.id+'?'+q({name:name.trim()}),'POST');if(j&&j.gone){vanished(c);return}
if(!j||!j.ok)throw new Error(j&&j.message||T.failed);
if(current===c)await reopen(j.id);toast(T.renamed)}catch(e){toast(e.message,true)}};
$('vdel').onclick=async()=>{if(!current)return;const c=current;if(!confirm(T.delete_q))return;
try{const {j}=await api('delete/'+c.id,'POST');if(j&&j.gone){vanished(c);return}
if(!j||!j.ok)throw new Error(j&&j.message||T.failed);
clips=clips.filter(x=>x.id!==c.id);if(current===c)history.back();renderFilters();renderGallery();toast(T.deleted)}catch(e){toast(e.message,true)}};
/* ---- share: first the file onto the phone, then the share sheet (it needs a fresh tap) */
function canShare(){try{return !!(window.isSecureContext&&navigator.canShare&&navigator.canShare({files:[new File([''],'a.mp4',{type:'video/mp4'})]}))}catch(e){return false}}
function shareLabel(text,ready){$('vsharet').textContent=text;$('vshare').classList.toggle('ready',!!ready)}
async function fetchFile(url,progress){const r=await fetch(url);if(!r.ok)throw new Error(T.failed);
const total=+r.headers.get('content-length')||0;const type=r.headers.get('content-type')||'';
if(!r.body||!total)return new Blob([await r.arrayBuffer()],{type});
const reader=r.body.getReader(),parts=[];let got=0;
for(;;){const {done,value}=await reader.read();if(done)break;parts.push(value);got+=value.length;progress(Math.min(99,Math.floor(got*100/total)))}
return new Blob(parts,{type})}
const fileName=c=>((c.title||'ClipTool').replace(/[\\/:*?"<>|·]+/g,' ').replace(/\s+/g,' ').trim()||'ClipTool')+(c.image?'.png':'.mp4');
$('vshare').onclick=async()=>{if(!current)return;const c=current;
if(share&&share.id===c.id&&share.file){try{await navigator.share({files:[share.file]})}catch(e){if(e.name!=='AbortError')toast(T.failed,true)}return}
if(!canShare()){toast(lan?T.share_lan:T.share_none,true);return}
if(share)return;share={id:c.id};shareLabel(T.loading+' …');
try{let src='media/'+c.id;
if(!c.image&&(c.size>80e6||wantSmall())){await runJob('make/small/'+c.id,null);src='small/'+c.id}
const blob=await fetchFile(src,p=>{if(current===c)shareLabel(T.loading+' '+p+' %')});
if(current!==c)return;
share.file=new File([blob],fileName(c),{type:c.image?'image/png':'video/mp4'});shareLabel(T.share_now,true)}
catch(e){share=null;shareLabel(T.share);if(e.gone)vanished(c);else toast(e.message,true)}};
/* ---- cut */
let cut={s:0,e:0,up:0,x:0.5};
function showCut(on){$('cutp').hidden=!on;$('vmain').hidden=on}
function renderCut(){$('cst').textContent=fmt(cut.s);$('cen').textContent=fmt(cut.e);
$('clen').textContent=T.cut_len.replace('{n}',Math.round(cut.e-cut.s));
document.querySelectorAll('#cfmt button').forEach(b=>b.classList.toggle('on',+b.dataset.f===cut.up));
document.querySelectorAll('#cpos button').forEach(b=>b.classList.toggle('on',+b.dataset.x===cut.x));
$('cpos').hidden=!cut.up;$('cgo').disabled=cut.e-cut.s<0.5}
$('vcut').onclick=()=>{if(!current||current.image)return;const v=$('vvideo');const d=isFinite(v.duration)&&v.duration>0?v.duration:(current.duration||0);
const t=v.currentTime||0;cut={s:Math.max(0,t>1?t-1:0),e:d,up:0,x:0.5};if(cut.e-cut.s<1)cut.s=0;showCut(true);renderCut()};
$('cs').onclick=()=>{cut.s=Math.max(0,Math.min($('vvideo').currentTime||0,cut.e-0.5));renderCut()};
$('ce').onclick=()=>{cut.e=Math.max($('vvideo').currentTime||0,cut.s+0.5);renderCut()};
document.querySelectorAll('#cfmt button').forEach(b=>b.onclick=()=>{cut.up=+b.dataset.f;renderCut()});
document.querySelectorAll('#cpos button').forEach(b=>b.onclick=()=>{cut.x=+b.dataset.x;renderCut()});
$('cno').onclick=()=>showCut(false);
$('cgo').onclick=async()=>{if(!current)return;const c=current;showCut(false);$('vvideo').pause();
try{const id=await runJob('make/cut/'+c.id+'?'+q({s:cut.s.toFixed(2),e:cut.e.toFixed(2),up:cut.up,x:cut.x}),T.making_cut);
toast(T.ready);if(current===c||$('viewer').hidden)await reopen(id);else loadClips(true)}catch(e){if(e.gone)vanished(c);else toast(e.message,true)}};
/* ---- recap and montage */
function favPick(){return clips.filter(c=>c.favorite&&!c.image&&(filter==='*'||filter==='fav'||c.game===filter)).sort((a,b)=>a.date-b.date).slice(-20)}
$('mk').onclick=()=>{const f=favPick();$('mmont').disabled=f.length<2;
$('mmonts').textContent=f.length<2?T.montage_none:T.montage_sub.replace('{n}',f.length);$('sheet').hidden=false};
$('mno').onclick=()=>{$('sheet').hidden=true};
$('sheet').onclick=e=>{if(e.target===$('sheet'))$('sheet').hidden=true};
async function make(path,text){$('sheet').hidden=true;
try{const id=await runJob(path,text);toast(T.ready);await reopen(id)}catch(e){toast(e.message,true);if(e.gone)loadClips(true)}}
$('mrecap').onclick=()=>make('make/recap',T.making_recap);
$('mmont').onclick=()=>{const f=favPick();if(f.length>=2)make('make/montage?'+q({ids:f.map(c=>c.id).join(',')}),T.making_montage)};
/* ---- settings: quality */
function renderQuality(){document.querySelectorAll('#qseg button').forEach(b=>b.classList.toggle('on',b.dataset.q===quality));
$('qhint').textContent=quality==='auto'?(lan?T.q_auto_lan:T.q_auto_away):quality==='small'?T.q_small_hint:T.q_orig_hint}
document.querySelectorAll('#qseg button').forEach(b=>b.onclick=()=>{quality=b.dataset.q;localStorage.setItem('ct-quality',quality);renderQuality()});
$('conn').textContent=lan?T.conn_lan:T.conn_away;
/* ---- settings: notifications (Web Push: https and the app on the home screen) */
const pushCan='serviceWorker' in navigator&&'PushManager' in window&&window.isSecureContext;
let reg=null,sub=null,pushKey=null,pushMode=localStorage.getItem('ct-push')||'best',pcKnows=false;
const b64=s=>{s=s.replace(/-/g,'+').replace(/_/g,'/');s+='='.repeat((4-s.length%4)%4);return Uint8Array.from(atob(s),c=>c.charCodeAt(0))};
function renderPush(){const on=!!(sub&&pcKnows);
$('pdot').className='dot'+(on?' ok':'');
$('pstate').textContent=on?(pushMode==='best'?T.push_on_best:T.push_on_all):T.push_off;
document.querySelectorAll('#pseg button').forEach(b=>b.classList.toggle('on',b.dataset.p===pushMode));
$('pctl').hidden=!pushCan||!reg;$('pon').hidden=on;$('ptest').hidden=!on;$('poff').hidden=!on;
$('phint').textContent=!pushCan?(lan?T.push_need_away:T.push_need_app):!reg?T.push_need_app:T.push_hint}
async function pushInit(){if(!pushCan){renderPush();return}
try{reg=await navigator.serviceWorker.register('sw.js');sub=await reg.pushManager.getSubscription();
const k=await api('push/key');pushKey=k.j&&k.j.key;
if(sub){const {j}=await api('push/state?'+q({endpoint:sub.endpoint}));pcKnows=!!(j&&j.on);if(pcKnows)pushMode=j.best?'best':'all'}}
catch(e){reg=null}renderPush()}
async function tellPc(){const k=sub.toJSON().keys;
const {j}=await api('push/on?'+q({endpoint:sub.endpoint,p256dh:k.p256dh,auth:k.auth,mode:pushMode}),'POST');
if(!j||!j.ok)throw new Error(j&&j.message||T.failed);pcKnows=true}
$('pon').onclick=async()=>{if(!reg||!pushKey){toast(T.offline,true);return}
try{/* iPhone: subscribe straight from the tap (it asks for permission itself). */
sub=await reg.pushManager.subscribe({userVisibleOnly:true,applicationServerKey:b64(pushKey)});await tellPc();toast(T.push_ready)}
catch(e){toast(Notification.permission==='denied'?T.push_denied:(T.failed+' ('+e.message+')'),true)}renderPush()};
document.querySelectorAll('#pseg button').forEach(b=>b.onclick=async()=>{pushMode=b.dataset.p;localStorage.setItem('ct-push',pushMode);
if(sub&&pcKnows){try{await tellPc()}catch(e){toast(e.message,true)}}renderPush()});
$('ptest').onclick=async()=>{if(!sub)return;try{const {j}=await api('push/test?'+q({endpoint:sub.endpoint}),'POST');
if(j&&j.ok)toast(T.push_sent);else{if(j&&j.gone){pcKnows=false;renderPush()}toast(j&&j.message||T.failed,true)}}catch(e){toast(T.offline,true)}};
$('poff').onclick=async()=>{if(sub){try{await api('push/off?'+q({endpoint:sub.endpoint}),'POST')}catch(e){}try{await sub.unsubscribe()}catch(e){}}
sub=null;pcKnows=false;renderPush()};
/* ---- tabs */
function show(v){view=v;$('v-clips').hidden=v!=='clips';$('v-remote').hidden=v!=='remote';$('v-set').hidden=v!=='set';
document.querySelectorAll('.tab').forEach(t=>t.classList.toggle('on',t.dataset.v===v));
if(v==='remote')poll();else{clearTimeout(timer);if(v==='clips')loadClips(false)}}
document.querySelectorAll('.tab').forEach(t=>t.onclick=()=>show(t.dataset.v));
document.addEventListener('visibilitychange',()=>{if(!document.hidden){if(view==='remote')poll();else if(view==='clips')loadClips(false)}});
renderQuality();pushInit();
show(location.hash==='#remote'?'remote':'clips');loadClips(true);
})();
</script>
</body></html>
"##;

/// Hashes of everything in the phone app a browser runs or takes as a page (with empty nonces).
/// ClipTool's server passes only these on for guests (relay/main.py), so they have to be in
/// relay/pages.txt when a version is published.
#[cfg(test)]
fn page_hashes() -> Vec<(String, String)> {
    use sha2::{Digest, Sha256};
    let mut v = Vec::new();
    let mut add = |ctype: &str, what: &str, body: &str| {
        let mut h = Sha256::new();
        h.update(ctype.as_bytes());
        h.update(b"\n");
        h.update(body.as_bytes());
        v.push((h.finalize().iter().map(|b| format!("{b:02x}")).collect(), what.to_string()));
    };
    for lang in [Lang::De, Lang::En] {
        add("text/html", &format!("page {}", lang.code()), &page(lang, ""));
        add("application/manifest+json", &format!("manifest {}", lang.code()), &manifest(lang));
    }
    add("text/javascript", "sw.js", WORKER);
    add("image/svg+xml", "icon.svg", ICON);
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::path::PathBuf;

    /// The server is a global: tests that start it run one after another.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn setup() -> MutexGuard<'static, ()> {
        let g = lock(&SERIAL);
        std::env::set_var("CLIPTOOL_PHONE_BIND", "127.0.0.77");
        stop();
        g
    }

    fn token_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cliptool-remote-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("sub").join("remote_token.txt")
    }

    type Calls = Arc<Mutex<Vec<Action>>>;

    fn start_test(file: &Path) -> (RemoteInfo, Calls) {
        let calls: Calls = Arc::default();
        let c = calls.clone();
        let on_action: ActionFn = Arc::new(move |a| {
            lock(&c).push(a);
            match a {
                Action::Marker => Err("Kein Spiel".into()),
                _ => Ok(format!("ok {}", a.name())),
            }
        });
        let status: StatusFn = Arc::new(|| Status {
            recording: true,
            game: Some("VALORANT".into()),
            buffered: 42,
            clip_seconds: 30,
            session_secs: Some(65),
            ..Default::default()
        });
        (start(file, "de", on_action, status).unwrap(), calls)
    }

    fn token_of(url: &str) -> &str {
        url.trim_end_matches('/').rsplit('/').next().unwrap()
    }

    /// (status code, headers, body); None if the connection failed.
    fn http(url: &str, method: &str, path: &str) -> Option<(u16, String, String)> {
        let rest = url.strip_prefix("http://")?;
        let addr: SocketAddr = rest[..rest.find('/')?].parse().ok()?;
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(15))).ok()?;
        write!(s, "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").ok()?;
        let mut buf = String::new();
        s.read_to_string(&mut buf).ok()?;
        let (head, body) = buf.split_once("\r\n\r\n")?;
        let code = head.split_whitespace().nth(1)?.parse().ok()?;
        Some((code, head.to_string(), body.to_string()))
    }

    /// The published list has this version's pages, and the relay sends the same page headers.
    /// With CLIPTOOL_PAGES=1 missing ones are added to the list.
    #[test]
    fn official_pages() {
        let relay = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("relay");
        let file = relay.join("pages.txt");
        let mut list = std::fs::read_to_string(&file).unwrap_or_default().replace("\r\n", "\n");
        let missing: Vec<_> = page_hashes().into_iter().filter(|(h, _)| !list.lines().any(|l| l.starts_with(h.as_str()))).collect();
        if std::env::var_os("CLIPTOOL_PAGES").is_some() && !missing.is_empty() {
            for (h, what) in &missing {
                list += &format!("{h}  {} {what}\n", env!("CARGO_PKG_VERSION"));
            }
            std::fs::write(&file, list).unwrap();
        } else {
            assert!(missing.is_empty(), "relay/pages.txt is missing (run this test with CLIPTOOL_PAGES=1): {missing:?}");
        }
        let main = std::fs::read_to_string(relay.join("main.py")).unwrap().replace("\r\n", "\n");
        let csp: String = main.split("PAGE_CSP = (").nth(1).unwrap().split(")\n").next().unwrap()
            .lines().map(|l| l.trim().trim_matches('"')).collect();
        assert_eq!(csp, CSP_PAGE);
    }

    #[test]
    fn locked_on_the_go() {
        let t = "0123456789abcdef0123456789abcdef";
        let r = |p: &str| route(&format!("/{t}/{p}"), t).unwrap();
        let id = "a".repeat(32);
        for p in ["action/shot", "action/record", "action/session", "action/stream"] {
            assert!(locked_away(&r(p)), "{p}");
        }
        assert!(locked_away(&r(&format!("delete/{id}"))) && locked_away(&r(&format!("rename/{id}"))));
        // Without its star the automatic cleanup may delete a clip; giving one is harmless.
        assert!(locked_away(&r(&format!("favorite/{id}/off"))));
        for p in ["", "clips", "status", "action/save", "action/long", "action/marker", "action/replay", "make/recap", "push/key"] {
            assert!(!locked_away(&r(p)), "{p}");
        }
        assert!(!locked_away(&r(&format!("media/{id}"))) && !locked_away(&r(&format!("favorite/{id}/on"))));
        // Saving and making: a few times, then not for a while. Looking is never limited.
        assert_eq!((0..50).filter(|_| !too_often_away(&r("action/save"))).count() + (0..9).filter(|_| !too_often_away(&r("action/long"))).count(), 6);
        assert_eq!((0..50).filter(|_| !too_often_away(&r(&format!("make/cut/{id}")))).count(), 20);
        assert!(too_often_away(&r("make/recap")) && (0..500).all(|_| !too_often_away(&r("status")) && !too_often_away(&r(&format!("make/small/{id}")))));
    }

    /// A phone that comes through ClipTool's server: deleting only if allowed, and then it works.
    #[test]
    fn deleting_on_the_go() {
        let _g = setup();
        let dir = std::env::temp_dir().join(format!("cliptool-away-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("VALORANT_2026-11-29_20-00-00_Ace.mp4");
        std::fs::write(&clip, b"x").unwrap();
        let file = token_file("away");
        let nothing: StatusFn = Arc::new(Status::default);
        let info = start(&file, "de", Arc::new(|a| Ok(a.name().into())), nothing).unwrap();
        let c = clip.clone();
        let entry = move || ClipEntry { id: ClipEntry::id_of(&c), title: "t".into(), game: "g".into(), date: 1, size: 1, duration: None, favorite: false,
                                        image: false, path: c.clone() };
        let e = entry.clone();
        set_library(Some(Library {
            list: Arc::new(move || if e().path.exists() { vec![e()] } else { vec![] }),
            thumb: Arc::new(|_| None),
            favorite: Arc::new(|_, _| {}),
            small: Arc::new(|_| None),
            work: Arc::new(|_| Err("no".into())),
            delete: Arc::new(|p| std::fs::remove_file(p).map_err(|e| e.to_string())),
            rename: Arc::new(|p, _| Ok(p.to_path_buf())),
        }));
        let addr = local_link().unwrap().0;
        let path = info.url.splitn(4, '/').nth(3).unwrap().to_string();
        let ask = |what: &str, guest: bool| {
            let mut s = TcpStream::connect(addr).unwrap();
            let mark = if guest { "X-ClipTool-Guest: 1\r\n" } else { "" };
            std::io::Write::write_all(&mut s, format!("POST /{path}{what} HTTP/1.1\r\nHost: x\r\n{mark}Content-Length: 0\r\n\r\n").as_bytes()).unwrap();
            let mut text = String::new();
            let _ = std::io::Read::read_to_string(&mut s, &mut text);
            text.split("\r\n\r\n").nth(1).unwrap_or("").to_string()
        };
        let delete = format!("delete/{}", entry().id);
        set_away_control(false);
        assert!(ask(&delete, true).contains("Unterwegs gesperrt") && clip.exists());
        assert!(ask("action/record", true).contains("Unterwegs gesperrt"));
        assert!(ask(&format!("rename/{}?name=x", entry().id), true).contains("Unterwegs gesperrt"));
        assert!(ask(&format!("favorite/{}/off", entry().id), true).contains("Unterwegs gesperrt"));
        assert!(ask(&format!("favorite/{}/on", entry().id), true).contains("\"ok\":true"));
        assert!(ask("action/marker", true).contains("\"ok\":true"));
        set_away_control(true);
        assert!(ask("action/record", true).contains("\"ok\":true"));
        set_away_control(false);
        // At home it always works.
        assert!(ask(&delete, false).contains("\"ok\":true") && !clip.exists());
        stop();
        set_library(None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn query_values() {
        assert_eq!(param("a=1&name=Mein%20Ace+%C3%A4&x=%zz", "name").as_deref(), Some("Mein Ace ä"));
        assert_eq!(param("x=%zz%4", "x").as_deref(), Some("%zz%4"));
        assert_eq!(param("a=1", "b"), None);
        assert_eq!(param("flag", "flag").as_deref(), Some(""));
        let t = "0123456789abcdef0123456789abcdef";
        assert_eq!(route(&format!("/{t}/make/cut/abc"), t), Some(Route::Make(Make::Cut("abc".into()))));
        assert_eq!(route(&format!("/{t}/make/small/abc"), t), Some(Route::Make(Make::Small("abc".into()))));
        assert_eq!(route(&format!("/{t}/make/recap"), t), Some(Route::Make(Make::Recap)));
        assert_eq!(route(&format!("/{t}/push/on"), t), Some(Route::PushOn));
        assert_eq!(route(&format!("/{t}/sw.js"), t), Some(Route::Worker));
        assert_eq!(route(&format!("/{t}/make/other"), t), None);
    }

    /// Phone versions, cuts, montage, recap as background work; rename, delete; notifications.
    #[test]
    fn phone_work() {
        let _g = setup();
        let _p = lock(&crate::push::TEST_DIR);
        let dir = std::env::temp_dir().join(format!("cliptool-remote-{}-work-clips", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("small")).unwrap();
        crate::push::use_dir(Some(dir.join("push")));
        let data: Vec<u8> = (0..50_000u32).map(|i| (i % 249) as u8).collect();
        for name in ["VALORANT_2026-11-29_20-00-00_Ace.mp4", "VALORANT_2026-11-29_21-00-00_3K.mp4"] {
            std::fs::write(dir.join(name), &data).unwrap();
        }
        let (d1, d2, d3, d4, d5) = (dir.clone(), dir.clone(), dir.clone(), dir.clone(), dir.clone());
        set_library(Some(Library {
            list: Arc::new(move || {
                let mut v: Vec<ClipEntry> = std::fs::read_dir(&d1).unwrap().flatten().map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "mp4"))
                    .map(|p| ClipEntry { id: ClipEntry::id_of(&p), title: p.file_stem().unwrap().to_string_lossy().into(),
                                         game: "VALORANT".into(), date: 1, size: 50_000, duration: Some(10.0), favorite: false,
                                         image: false, path: p })
                    .collect();
                v.sort_by(|a, b| a.path.cmp(&b.path));
                v
            }),
            thumb: Arc::new(|_| None),
            favorite: Arc::new(|_, _| {}),
            small: Arc::new(move |p| Some(d2.join("small").join(p.file_name()?)).filter(|s| s.exists())),
            work: Arc::new(move |w| {
                std::thread::sleep(Duration::from_millis(150));
                match w {
                    Work::Small(p) => {
                        let s = d3.join("small").join(p.file_name().unwrap());
                        std::fs::write(&s, &std::fs::read(&p).unwrap()[..1000]).unwrap();
                        Ok(s)
                    }
                    Work::Cut { path, start, end, upright, x } => {
                        assert!((start - 1.5).abs() < 1e-9 && (end - 4.0).abs() < 1e-9 && upright && (x - 0.0).abs() < 1e-9);
                        let out = d3.join("cut.mp4");
                        std::fs::copy(&path, &out).unwrap();
                        Ok(out)
                    }
                    Work::Montage(clips) => {
                        assert_eq!(clips.len(), 2);
                        let out = d3.join("Montage.mp4");
                        std::fs::copy(&clips[0], &out).unwrap();
                        Ok(out)
                    }
                    Work::Recap => Err("Nicht genug Clips".into()),
                }
            }),
            delete: Arc::new(move |p| std::fs::remove_file(p).map_err(|e| e.to_string())),
            rename: Arc::new(move |p, name| {
                let t = d4.join(format!("VALORANT_2026-11-29_20-00-00_{name}.mp4"));
                std::fs::rename(p, &t).map_err(|e| e.to_string())?;
                Ok(t)
            }),
        }));
        let _ = d5;
        let (info, _) = start_test(&token_file("work"));
        let b = base(&info.url);
        let json = |method: &str, path: &str| -> serde_json::Value {
            let (code, _, body) = http(&info.url, method, &format!("{b}{path}")).unwrap();
            assert_eq!(code, 200, "{path}: {body}");
            serde_json::from_str(&body).unwrap()
        };
        let wait = |job: serde_json::Value| -> serde_json::Value {
            let mut j = job;
            for _ in 0..100 {
                if j["state"] == "done" || j["state"] == "failed" {
                    return j;
                }
                std::thread::sleep(Duration::from_millis(50));
                j = json("GET", &format!("job/{}", j["id"].as_str().unwrap()));
            }
            panic!("job did not end: {j}");
        };
        let list = json("GET", "clips");
        let ace = list[0]["id"].as_str().unwrap().to_string();
        let k3 = list[1]["id"].as_str().unwrap().to_string();

        // Phone version: made once in the background, then served with ranges; the same asked twice runs once.
        assert_eq!(http(&info.url, "GET", &format!("{b}small/{ace}")).unwrap().0, 404);
        let first = json("POST", &format!("make/small/{ace}"));
        let second = json("POST", &format!("make/small/{ace}"));
        assert_eq!(first["id"], second["id"]);
        let done = wait(first);
        assert_eq!(done["clip"], ace.as_str());
        let (code, head, part) = http_raw(&info.url, "GET", &format!("{b}small/{ace}"), "Range: bytes=10-19
").unwrap();
        assert!(code == 206 && part == data[10..20] && head.contains("/1000"), "{head}");
        assert_eq!(json("POST", &format!("make/small/{ace}"))["state"], "done", "made already: at once");
        assert_eq!(http(&info.url, "GET", &format!("{b}make/small/{ace}")).unwrap().0, 405);

        // Cut: bad times are refused; the new clip is in the list.
        assert_eq!(json("POST", &format!("make/cut/{ace}?s=3&e=3.2"))["ok"], false);
        let cut = wait(json("POST", &format!("make/cut/{ace}?s=1.5&e=4&up=1&x=0")));
        assert_eq!(cut["state"], "done");
        let cut_id = cut["clip"].as_str().unwrap().to_string();
        assert!(json("GET", "clips").as_array().unwrap().iter().any(|c| c["id"] == cut_id.as_str()), "cut in the list");

        // Montage of two, recap that fails with its reason.
        assert_eq!(json("POST", &format!("make/montage?ids={ace}"))["ok"], false, "one clip is no montage");
        assert_eq!(wait(json("POST", &format!("make/montage?ids={ace},{k3}")))["state"], "done");
        let recap = wait(json("POST", "make/recap"));
        assert!(recap["state"] == "failed" && recap["error"] == "Nicht genug Clips", "{recap}");
        assert_eq!(http(&info.url, "GET", &format!("{b}job/00000000000000000000000000000000")).unwrap().0, 404);

        // Rename (new id), delete.
        let renamed = json("POST", &format!("rename/{k3}?name=Mein%20Clip"));
        assert_eq!(renamed["ok"], true);
        let new_id = renamed["id"].as_str().unwrap().to_string();
        assert!(dir.join("VALORANT_2026-11-29_20-00-00_Mein Clip.mp4").exists());
        assert_eq!(json("POST", &format!("delete/{new_id}"))["ok"], true);
        assert!(!json("GET", "clips").as_array().unwrap().iter().any(|c| c["id"] == new_id.as_str()));
        // A clip that is gone: said as JSON, not with a 404 (the page takes that as a dead link), and
        // marked, so the page takes it out of its list instead of trying the original again.
        for what in [format!("delete/{new_id}"), format!("rename/{new_id}?name=x"), format!("make/small/{new_id}")] {
            let again = json("POST", &what);
            assert!(again["ok"] == false && again["message"] == tr(Lang::De, "gone") && again["gone"] == true, "{what}: {again}");
        }
        assert_eq!(json("POST", &format!("make/cut/{ace}?s=3&e=3.2"))["gone"], false);
        assert_eq!(http(&info.url, "GET", &format!("{b}delete/{ace}")).unwrap().0, 405);

        // Service worker and notifications.
        let (code, head, body) = http(&info.url, "GET", &format!("{b}sw.js")).unwrap();
        assert!(code == 200 && head.contains("text/javascript") && body.contains("showNotification"), "{head}");
        let key = json("GET", "push/key")["key"].as_str().unwrap().to_string();
        assert_eq!(key.len(), 87, "{key}");
        let phone = p256::SecretKey::from_slice(&[3u8; 32]).unwrap();
        use base64::Engine;
        use p256::elliptic_curve::sec1::ToSec1Point;
        let b64 = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
        let p256dh = b64(phone.public_key().to_sec1_point(false).as_bytes());
        let endpoint = "https://web.push.apple.com/QAbcDEF";
        let q = |s: &str| s.replace(':', "%3A").replace('/', "%2F");
        assert_eq!(json("POST", &format!("push/on?endpoint={}&p256dh=AAAA&auth={}", q(endpoint), b64(&[1u8; 16])))["ok"], false);
        assert_eq!(json("POST", &format!("push/on?endpoint={}&p256dh={p256dh}&auth={}&mode=best", q(endpoint), b64(&[1u8; 16])))["ok"], true);
        let state = json("GET", &format!("push/state?endpoint={}", q(endpoint)));
        assert!(state["on"] == true && state["best"] == true, "{state}");
        json("POST", &format!("push/off?endpoint={}", q(endpoint)));
        assert_eq!(json("GET", &format!("push/state?endpoint={}", q(endpoint)))["on"], false);
        assert_eq!(json("POST", &format!("push/test?endpoint={}", q(endpoint)))["gone"], true);

        // The page allows the service worker.
        let (_, head, _) = http(&info.url, "GET", &b).unwrap();
        assert!(head.contains("worker-src 'self'"), "{head}");
        stop();
        set_library(None);
        crate::push::use_dir(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn base(url: &str) -> String {
        format!("/{}/", token_of(url))
    }

    /// Like `http`, with extra request headers and the body as bytes (videos, pictures).
    fn http_raw(url: &str, method: &str, path: &str, extra: &str) -> Option<(u16, String, Vec<u8>)> {
        let rest = url.strip_prefix("http://")?;
        let addr: SocketAddr = rest[..rest.find('/')?].parse().ok()?;
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(15))).ok()?;
        write!(s, "{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n").ok()?;
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).ok()?;
        let end = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
        let head = String::from_utf8_lossy(&buf[..end]).to_string();
        let code = head.split_whitespace().nth(1)?.parse().ok()?;
        Some((code, head, buf[end + 4..].to_vec()))
    }

    fn entry(path: &Path, duration: Option<f64>) -> ClipEntry {
        let image = path.extension().is_some_and(|x| x == "png");
        let size = path.metadata().map(|m| m.len()).unwrap_or(0);
        ClipEntry { id: ClipEntry::id_of(path), title: "t".into(), game: "g".into(), date: 1, size, duration, favorite: false, image, path: path.into() }
    }

    /// A gallery of these files; `scans` counts how often the folder is read.
    fn library(files: Vec<(PathBuf, Option<f64>)>, scans: Arc<AtomicUsize>, work: WorkFn) -> Library {
        Library {
            list: Arc::new(move || {
                scans.fetch_add(1, Ordering::SeqCst);
                files.iter().filter(|(p, _)| p.exists()).map(|(p, d)| entry(p, *d)).collect()
            }),
            thumb: Arc::new(|p| Some(p.with_extension("jpg")).filter(|t| t.exists())),
            favorite: Arc::new(|_, _| {}),
            small: Arc::new(|_| None),
            work,
            delete: Arc::new(|p| std::fs::remove_file(p).map_err(|e| e.to_string())),
            rename: Arc::new(|p, _| Ok(p.to_path_buf())),
        }
    }

    /// The link is the one of the address this PC has now; without a network there is a text, and
    /// the server runs all the same.
    #[test]
    fn link_follows_the_network() {
        let _g = setup();
        let (info, _) = start_test(&token_file("network"));
        let guard = lock(&SERVER);
        let s = guard.as_ref().unwrap();
        let none = s.info_at(None);
        assert_eq!((none.url.as_str(), none.qr.as_str()), (crate::i18n::t("phone_no_network"), ""));
        assert_eq!(s.info().url, info.url);
        let a = s.info_at(Some("192.168.5.6".parse().unwrap()));
        assert_eq!(a.url, format!("http://192.168.5.6:{}/{}/", s.port, token_of(&info.url)));
        assert!(a.qr.starts_with("<svg") && a.qr != info.qr);
        // The same address: the code is not made again (a page asks every two seconds).
        lock(&s.info).as_mut().unwrap().qr = "kept".into();
        assert_eq!(s.info_at(Some("192.168.5.6".parse().unwrap())).qr, "kept");
        assert_eq!(s.info_at(None).qr, "");
        assert_eq!(s.info().qr, info.qr);
        drop(guard);
        assert!(local_link().is_some());
        stop();
    }

    /// Something blocks even connections inside this PC: stopping takes a moment, but not for ever.
    #[test]
    fn stopping_never_hangs() {
        let _g = setup();
        let (info, _) = start_test(&token_file("hang"));
        let mut s = lock(&SERVER).take().unwrap();
        let shared = s.shared.clone();
        s.local.set_port(9); // (nobody is there)
        let t = Instant::now();
        s.shutdown();
        assert!(t.elapsed() < STOP_WITHIN + Duration::from_secs(1), "{:?}", t.elapsed());
        // Whoever connects then gets no answer, and it ends.
        assert!(Arc::strong_count(&shared) > 1);
        assert!(http(&info.url, "GET", &base(&info.url)).is_none());
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(Arc::strong_count(&shared), 1);
    }

    #[test]
    fn token_file_open_elsewhere() {
        use std::os::windows::fs::OpenOptionsExt;
        let _g = setup();
        let file = token_file("held");
        let (info, _) = start_test(&file);
        // (4: others may not read it, but could replace it.)
        let hold = || std::fs::OpenOptions::new().read(true).share_mode(4).open(&file).unwrap();
        let held = hold();
        // Running: it goes on with its link. Not running: no new link.
        assert_eq!(start_test(&file).0.url, info.url);
        stop();
        let nothing: StatusFn = Arc::new(Status::default);
        assert!(start(&file, "de", Arc::new(|a| Ok(a.name().into())), nothing).is_err() && super::info().is_none());
        drop(held);
        assert_eq!(start_test(&file).0.url, info.url);
        // A new link: the old one is nowhere any more.
        new_link(&file).unwrap().unwrap();
        stop();
        let names: Vec<_> = std::fs::read_dir(file.parent().unwrap()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(names, ["remote_token.txt"]);
    }

    /// Previews: also of screenshots the small picture; the browser may keep it.
    #[test]
    fn previews() {
        let _g = setup();
        let dir = std::env::temp_dir().join(format!("cliptool-remote-{}-previews-clips", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, len: usize| {
            let p = dir.join(name);
            std::fs::write(&p, vec![7u8; len]).unwrap();
            (p, None)
        };
        let files = vec![file("shot.png", 2_000_000), file("large.png", 2_000_000), file("little.png", 3000), file("clip.mp4", 3000)];
        std::fs::write(dir.join("shot.jpg"), b"\xff\xd8 preview").unwrap();
        let ids: Vec<String> = files.iter().map(|(p, _)| ClipEntry::id_of(p)).collect();
        set_library(Some(library(files, Arc::default(), Arc::new(|_| Err("no".into())))));
        let (info, _) = start_test(&token_file("previews"));
        let get = |i: usize| http_raw(&info.url, "GET", &format!("{}thumb/{}", base(&info.url), ids[i]), "").unwrap();
        let (code, head, pic) = get(0);
        assert!(code == 200 && head.contains("image/jpeg") && pic == b"\xff\xd8 preview", "{head}");
        let cache: Vec<&str> = head.lines().filter(|l| l.starts_with("Cache-Control")).collect();
        assert_eq!(cache, ["Cache-Control: private, max-age=86400"]);
        // No preview: the screenshot itself only if it is small. Never a video.
        assert_eq!(get(1).0, 404);
        let (code, head, pic) = get(2);
        assert!(code == 200 && head.contains("image/png") && pic.len() == 3000, "{head}");
        let (code, head, _) = get(3);
        assert!(code == 404 && head.contains("Cache-Control: no-store"), "{head}");
        stop();
        set_library(None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A playing video asks again and again: the folder is not read for that every time.
    #[test]
    fn the_folder_is_not_read_for_every_piece() {
        let _g = setup();
        let dir = std::env::temp_dir().join(format!("cliptool-remote-{}-scans-clips", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.mp4"), dir.join("b.mp4"));
        std::fs::write(&a, b"aaaa").unwrap();
        let scans = Arc::new(AtomicUsize::new(0));
        set_library(Some(library(vec![(a.clone(), None), (b.clone(), None)], scans.clone(), Arc::new(|_| Err("no".into())))));
        let n = || scans.load(Ordering::SeqCst);
        let older = |by: u64| {
            if let Some((at, _)) = lock(&LIST).as_mut() {
                *at -= Duration::from_secs(by);
            }
        };
        let (ida, idb) = (ClipEntry::id_of(&a), ClipEntry::id_of(&b));
        for _ in 0..50 {
            assert_eq!(clip(&ida).unwrap().path, a);
        }
        assert_eq!(n(), 1);
        older(20);
        assert!(clip(&ida).is_some() && n() == 1);
        // One that is not in the list may be new: looked for, but not for every question.
        std::fs::write(&b, b"bbbb").unwrap();
        assert!(clip(&idb).is_some() && n() == 2);
        std::fs::remove_file(&b).unwrap();
        *lock(&LIST) = None;
        for _ in 0..50 {
            assert!(clip(&idb).is_none());
        }
        assert_eq!(n(), 3);
        older(31);
        assert!(clip(&ida).is_some() && n() == 4);
        // The gallery asks for the list: a few seconds at most.
        assert!(clips().len() == 1 && n() == 4);
        older(3);
        assert!(clips().len() == 1 && n() == 5);
        // Deleted or renamed on the PC: gone at once, also while the list read before still has it.
        std::fs::remove_file(&a).unwrap();
        assert!(clip(&ida).is_none() && n() == 5);
        // No gallery (any more): nothing to find.
        set_library(None);
        assert!(clip(&ida).is_none() && clips().is_empty() && n() == 5);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A whole session, or a clip no phone version can be made of: the page plays the original. If
    /// the phone cannot, the page asks again and gets the original once more, as the phone version:
    /// then it says so instead of asking for ever.
    #[test]
    fn no_phone_version() {
        let _g = setup();
        let dir = std::env::temp_dir().join(format!("cliptool-remote-{}-long-clips", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (long, odd) = (dir.join("session.mp4"), dir.join("odd.mp4"));
        std::fs::write(&long, b"a whole session").unwrap();
        std::fs::write(&odd, b"no video").unwrap();
        let made = Arc::new(AtomicUsize::new(0));
        let m = made.clone();
        let work: WorkFn = Arc::new(move |_| {
            m.fetch_add(1, Ordering::SeqCst);
            Err("no video".into())
        });
        set_library(Some(library(vec![(long.clone(), Some(3600.0)), (odd.clone(), Some(20.0))], Arc::default(), work)));
        let (info, _) = start_test(&token_file("long"));
        let b = base(&info.url);
        let post = |id: &str| -> serde_json::Value { serde_json::from_str(&http(&info.url, "POST", &format!("{b}make/small/{id}")).unwrap().2).unwrap() };
        let small = |id: &str, extra: &str| http_raw(&info.url, "GET", &format!("{b}small/{id}"), extra).unwrap();
        let (l, o) = (ClipEntry::id_of(&long), ClipEntry::id_of(&odd));

        assert_eq!(small(&l, "Range: bytes=0-\r\n").0, 404);
        let first = post(&l);
        assert!(first["ok"] == false && first["message"] == crate::mobile::too_long().as_str(), "{first}");
        let again = post(&l);
        assert!(again["state"] == "done" && again["clip"] == l.as_str() && again["id"] == "", "{again}");
        let (code, head, body) = small(&l, "Range: bytes=0-\r\n");
        assert!(code == 206 && body == b"a whole session", "{head}");
        // To share it, hours of video are not loaded.
        assert_eq!(small(&l, "").0, 404);
        assert_eq!(made.load(Ordering::SeqCst), 0);

        let job = post(&o);
        let id = job["id"].as_str().unwrap().to_string();
        let mut state = job;
        while state["state"] != "failed" {
            std::thread::sleep(Duration::from_millis(50));
            state = serde_json::from_str(&http(&info.url, "GET", &format!("{b}job/{id}")).unwrap().2).unwrap();
        }
        assert_eq!(state["error"], "no video");
        assert!(post(&o)["state"] == "done" && small(&o, "Range: bytes=0-1\r\n").0 == 206);
        assert_eq!(made.load(Ordering::SeqCst), 1);
        // Later it is tried again, and the reason said again.
        for e in lock(&NO_SMALL).iter_mut() {
            e.1 -= SAID;
        }
        assert!(post(&l)["ok"] == false && post(&o)["state"] != "done");
        stop();
        set_library(None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The phone is gone: its phone version is not made to the end, and the next one is.
    #[test]
    fn nobody_waits_for_it() {
        let _g = setup();
        let dir = std::env::temp_dir().join(format!("cliptool-remote-{}-gone-clips", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.mp4"), dir.join("b.mp4"));
        std::fs::write(&a, b"aaaa").unwrap();
        let runs = AtomicUsize::new(0);
        let work: WorkFn = Arc::new(move |w| {
            let Work::Small(p) = w else { return Err("other work".into()) };
            // (Only the first one takes long.)
            let secs = if runs.fetch_add(1, Ordering::SeqCst) == 0 { "60" } else { "2" };
            let r = crate::util::run(crate::util::background_command("ping").args(["-n", secs, "127.0.0.1"])).map_err(|e| e.to_string());
            r.map(|_| p)
        });
        set_library(Some(library(vec![(a.clone(), None), (b.clone(), None)], Arc::default(), work)));
        let begin = |p: &Path| start_job(format!("small:{}", ClipEntry::id_of(p)), Work::Small(p.into()), Some(ClipEntry::id_of(p)), Lang::De).unwrap().id;
        // Asked for all the time, the first one goes on (longer than it would without).
        let first = begin(&a);
        let t = Instant::now();
        while t.elapsed() < GONE + Duration::from_secs(2) {
            assert!(asked_job(&first, Lang::De).is_some_and(|j| !j.finished() && j.id == first));
            std::thread::sleep(Duration::from_millis(100));
        }
        let t = Instant::now();
        while !job_info(&first).unwrap().finished() {
            assert!(t.elapsed() < GONE + Duration::from_secs(5), "still running");
            std::thread::sleep(Duration::from_millis(100));
        }
        let end = job_info(&first).unwrap();
        assert!(end.state == "failed" && end.error.as_deref() == Some(tr(Lang::De, "failed")), "{end:?}");
        assert!(no_small_since(&ClipEntry::id_of(&a)).is_none(), "no fault of the clip");
        // The next one, and the same one again.
        let next = begin(&b);
        let t = Instant::now();
        let wait = |id: &str| loop {
            assert!(t.elapsed() < Duration::from_secs(15));
            let j = asked_job(id, Lang::De).unwrap();
            if j.finished() {
                return j;
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        assert_eq!(wait(&next).state, "done");
        // The phone was only locked, and asks again: it goes on with a new job.
        let again = asked_job(&first, Lang::De).unwrap();
        assert!(again.id != first && !again.finished(), "{again:?}");
        let end = wait(&again.id);
        assert!(end.state == "done" && end.clip == Some(ClipEntry::id_of(&a)), "{end:?}");
        assert!(asked_job("none", Lang::De).is_none());
        set_library(None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_some_downloads_wait_for_long() {
        let _g = setup();
        start_test(&token_file("patient"));
        let guard = lock(&SERVER);
        let shared = guard.as_ref().unwrap().shared.clone();
        drop(guard);
        let mut places: Vec<_> = (0..MAX_PATIENT).map(|_| Patient::take(&shared).expect("a place")).collect();
        assert!(Patient::take(&shared).is_none() && MAX_PATIENT + 2 < MAX_CONNECTIONS);
        places.pop();
        assert!(Patient::take(&shared).is_some());
        drop(places);
        assert_eq!(shared.patient.load(Ordering::SeqCst), 0);
        stop();
    }

    /// The phone's gallery: list without paths, preview picture, video with ranges, download,
    /// favorite; only files of the list, by id.
    #[test]
    fn gallery() {
        let _g = setup();
        let dir = std::env::temp_dir().join(format!("cliptool-remote-{}-gallery-clips", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let video = dir.join("VALORANT_2026-11-29_20-00-00_Ace.mp4");
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&video, &data).unwrap();
        let thumb = dir.join("thumb.jpg");
        std::fs::write(&thumb, b"\xff\xd8 preview").unwrap();
        let favs: Arc<Mutex<Vec<(PathBuf, bool)>>> = Arc::default();
        let (v, t, f) = (video.clone(), thumb.clone(), favs.clone());
        set_library(Some(Library {
            list: Arc::new(move || {
                vec![ClipEntry { id: ClipEntry::id_of(&v), title: "VALORANT · Ace".into(), game: "VALORANT".into(), date: 1,
                                 size: 100_000, duration: Some(30.0), favorite: false, image: false, path: v.clone() }]
            }),
            thumb: Arc::new(move |_| Some(t.clone())),
            favorite: Arc::new(move |p, on| lock(&f).push((p.to_path_buf(), on))),
            small: Arc::new(|_| None),
            work: Arc::new(|_| Err("no".into())),
            delete: Arc::new(|_| Ok(())),
            rename: Arc::new(|p, _| Ok(p.to_path_buf())),
        }));
        let (info, _) = start_test(&token_file("gallery"));
        let b = base(&info.url);
        let (code, _, body) = http(&info.url, "GET", &format!("{b}clips")).unwrap();
        assert_eq!(code, 200);
        let list: serde_json::Value = serde_json::from_str(&body).unwrap();
        let id = list[0]["id"].as_str().unwrap().to_string();
        assert_eq!(list[0]["title"], "VALORANT · Ace");
        assert!(list[0].get("path").is_none() && !body.contains("cliptool-remote"), "no paths to the phone: {body}");

        let (code, head, pic) = http_raw(&info.url, "GET", &format!("{b}thumb/{id}"), "").unwrap();
        assert!(code == 200 && head.contains("image/jpeg") && pic == b"\xff\xd8 preview", "{head}");
        let (code, _, all) = http_raw(&info.url, "GET", &format!("{b}media/{id}"), "").unwrap();
        assert!(code == 200 && all == data);
        let (code, head, part) = http_raw(&info.url, "GET", &format!("{b}media/{id}"), "Range: bytes=1000-1999\r\n").unwrap();
        assert!(code == 206 && head.contains("Content-Range: bytes 1000-1999/100000") && part == data[1000..2000], "{head}");
        let (code, head, _) = http_raw(&info.url, "GET", &format!("{b}download/{id}"), "").unwrap();
        assert!(code == 200 && head.to_lowercase().contains("content-disposition: attachment"), "{head}");

        for bad in ["00000000000000000000000000000000", "..%2F..%2Fwindows", "x"] {
            assert_eq!(http(&info.url, "GET", &format!("{b}media/{bad}")).unwrap().0, 404, "{bad}");
        }
        assert_eq!(http(&info.url, "GET", &format!("{b}favorite/{id}/on")).unwrap().0, 405);
        assert_eq!(http(&info.url, "POST", &format!("{b}favorite/{id}/on")).unwrap().0, 200);
        assert_eq!(lock(&favs).as_slice(), &[(video.clone(), true)]);
        // A clip that is not there (any more) is no wrong link; a wrong token is.
        let (code, _, body) = http(&info.url, "POST", &format!("{b}favorite/{}/off", "0".repeat(32))).unwrap();
        assert!(code == 200 && body.contains("\"ok\":false") && body.contains("\"gone\":true") && body.contains(tr(Lang::De, "gone")), "{body}");
        assert_eq!(http(&info.url, "POST", &format!("/{}/favorite/{id}/on", "0".repeat(32))).unwrap().0, 404);
        assert_eq!(lock(&favs).len(), 1);
        assert_eq!(http_raw(&info.url, "GET", &format!("{b}icon.png"), "").unwrap().0, 200);
        // Wrong token: nothing, not even the list.
        assert_eq!(http(&info.url, "GET", "/00000000000000000000000000000000/clips").unwrap().0, 404);
        set_library(None);
        assert_eq!(http(&info.url, "GET", &format!("{b}clips")).unwrap().2, "[]");
        stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn page_and_wrong_token() {
        let _g = setup();
        let (info, _) = start_test(&token_file("page"));
        assert!(info.qr.starts_with("<svg"));
        let tok = token_of(&info.url).to_string();
        assert_eq!(tok.len(), 32);

        let (code, head, body) = http(&info.url, "GET", &base(&info.url)).unwrap();
        assert_eq!(code, 200);
        assert!(body.contains("Clip speichern") && body.contains("apple-mobile-web-app-capable"));
        assert!(!body.contains("{{"), "placeholder left in the page");
        let csp = head.lines().find(|l| l.starts_with("Content-Security-Policy:")).unwrap();
        assert!(csp.contains("default-src 'none'") && csp.contains("connect-src 'self'"));
        let nonce = csp.split("'nonce-").nth(1).unwrap().split('\'').next().unwrap();
        assert!(body.contains(&format!("<script nonce=\"{nonce}\">")));

        let wrong = format!("/{}/", "0".repeat(32));
        let (code, _, body) = http(&info.url, "GET", &wrong).unwrap();
        assert_eq!((code, body.as_str()), (404, ""));
        assert_eq!(http(&info.url, "GET", &format!("/{}/status", "0".repeat(32))).unwrap().0, 404);
        assert_eq!(http(&info.url, "GET", "/").unwrap().0, 404);
        assert_eq!(http(&info.url, "GET", &format!("{}nothing", base(&info.url))).unwrap().0, 404);
        let (code, head, _) = http(&info.url, "GET", &format!("/{tok}")).unwrap();
        assert_eq!(code, 301);
        assert!(head.contains(&format!("Location: /{tok}/")));
        assert_eq!(http(&info.url, "GET", &format!("{}app.webmanifest", base(&info.url))).unwrap().0, 200);
        stop();
    }

    #[test]
    fn status_is_json() {
        let _g = setup();
        let (info, _) = start_test(&token_file("status"));
        let (code, head, body) = http(&info.url, "GET", &format!("{}status", base(&info.url))).unwrap();
        assert_eq!(code, 200);
        assert!(head.contains("application/json"));
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["recording"], true);
        assert_eq!(v["game"], "VALORANT");
        assert_eq!(v["buffered"], 42);
        assert_eq!(v["clip_seconds"], 30);
        assert_eq!(v["session_secs"], 65);
        assert_eq!(v["can_stream"], false);
        assert!(v["stream_error"].is_null());
        // POST on the status route is not allowed.
        assert_eq!(http(&info.url, "POST", &format!("{}status", base(&info.url))).unwrap().0, 405);
        stop();
    }

    #[test]
    fn actions() {
        let _g = setup();
        let (info, calls) = start_test(&token_file("actions"));
        let b = base(&info.url);
        let (code, _, body) = http(&info.url, "POST", &format!("{b}action/save")).unwrap();
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!((v["ok"].as_bool(), v["message"].as_str()), (Some(true), Some("ok save")));
        assert_eq!(*lock(&calls), vec![Action::SaveClip]);

        let (code, head, _) = http(&info.url, "GET", &format!("{b}action/save")).unwrap();
        assert_eq!(code, 405);
        assert!(head.contains("Allow: POST"));

        let (_, _, body) = http(&info.url, "POST", &format!("{b}action/marker")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!((v["ok"].as_bool(), v["message"].as_str()), (Some(false), Some("Kein Spiel")));

        // Live is not set up (can_stream false): the callback is not called.
        let (_, _, body) = http(&info.url, "POST", &format!("{b}action/stream")).unwrap();
        assert!(body.contains("\"ok\":false"));
        assert_eq!(http(&info.url, "POST", &format!("{b}action/nope")).unwrap().0, 404);
        assert_eq!(http(&info.url, "POST", &format!("/{}/action/save", "1".repeat(32))).unwrap().0, 404);
        assert_eq!(*lock(&calls), vec![Action::SaveClip, Action::Marker]);
        stop();
    }

    #[test]
    fn double_tap_runs_once() {
        let _g = setup();
        let (info, calls) = start_test(&token_file("double"));
        let path = format!("{}action/save", base(&info.url));
        let first = http(&info.url, "POST", &path).unwrap();
        let second = http(&info.url, "POST", &path).unwrap();
        assert_eq!((first.0, second.0), (200, 200));
        assert_eq!(first.2, second.2);
        assert_eq!(lock(&calls).len(), 1);
        std::thread::sleep(SAME_ACTION + Duration::from_millis(50));
        http(&info.url, "POST", &path).unwrap();
        assert_eq!(lock(&calls).len(), 2);
        stop();
    }

    #[test]
    fn token_persists_and_new_link() {
        let _g = setup();
        let file = token_file("persist");
        let (first, _) = start_test(&file);
        let tok = token_of(&first.url).to_string();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), tok);
        // Start again while running: same server.
        let (again, _) = start_test(&file);
        assert_eq!(again.url, first.url);
        stop();
        assert!(info().is_none());
        let (second, _) = start_test(&file);
        assert_eq!(token_of(&second.url), tok);
        assert_eq!(second.url, first.url, "same port after a restart");

        let third = new_link(&file).unwrap().unwrap();
        let new_tok = token_of(&third.url).to_string();
        assert_ne!(new_tok, tok);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), new_tok);
        assert_eq!(info().unwrap().url, third.url);
        // The old link is dead, the new one works.
        let old = http(&first.url, "GET", &base(&first.url)).map(|r| r.0);
        assert!(old.is_none() || old == Some(404), "{old:?}");
        assert_eq!(http(&third.url, "GET", &base(&third.url)).unwrap().0, 200);
        stop();

        // Not running: only the file changes.
        assert!(new_link(&file).unwrap().is_none());
        assert_ne!(std::fs::read_to_string(&file).unwrap(), new_tok);
        // A broken token file gets a new token.
        std::fs::write(&file, "nonsense").unwrap();
        let (fresh, _) = start_test(&file);
        assert!(valid_token(token_of(&fresh.url)));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), token_of(&fresh.url));
        stop();
    }

    #[test]
    fn stop_is_quick() {
        let _g = setup();
        let (running, _) = start_test(&token_file("stop"));
        assert_eq!(http(&running.url, "GET", &format!("{}status", base(&running.url))).unwrap().0, 200);
        let t = Instant::now();
        stop();
        assert!(t.elapsed() < Duration::from_millis(300), "{:?}", t.elapsed());
        assert!(info().is_none());
        assert!(!matches!(http(&running.url, "GET", &base(&running.url)), Some((200, ..))));
    }

    #[test]
    fn local_clients_only() {
        let ok = ["10.1.2.3", "172.16.0.1", "172.31.255.254", "192.168.178.20", "127.0.0.1", "169.254.10.1", "::1",
                  "fd12:3456::1", "fc00::1", "fe80::1", "::ffff:192.168.1.5"];
        let bad = ["8.8.8.8", "172.32.0.1", "172.15.255.255", "192.169.0.1", "100.64.0.1", "0.0.0.0", "2001:db8::1",
                   "2a00:1450::1", "::ffff:8.8.8.8", "fec0::1", "::"];
        for ip in ok {
            assert!(is_local_client(ip.parse().unwrap()), "{ip}");
        }
        for ip in bad {
            assert!(!is_local_client(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn gate_limits() {
        let mut g = Gate::default();
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        assert!(matches!(g.check(Action::SaveClip, t0), Pass::Go));
        // Double tap while the first one still runs, then after it finished.
        assert!(matches!(g.check(Action::SaveClip, ms(100)), Pass::Repeat(None)));
        let reply = Reply { ok: true, message: "gespeichert".into() };
        g.done(Action::SaveClip, t0, &reply);
        assert!(matches!(g.check(Action::SaveClip, ms(399)), Pass::Repeat(Some(r)) if r == reply));
        assert!(matches!(g.check(Action::Marker, ms(10)), Pass::Go));
        assert!(matches!(g.check(Action::Screenshot, ms(20)), Pass::Go));
        assert!(matches!(g.check(Action::Replay, ms(30)), Pass::Go));
        // Fifth action within a second.
        assert!(matches!(g.check(Action::SaveLong, ms(40)), Pass::TooMany));
        assert!(matches!(g.check(Action::SaveLong, ms(1001)), Pass::Go));
        assert!(matches!(g.check(Action::SaveClip, ms(1100)), Pass::Go));
    }

    #[test]
    fn routes() {
        let tok = "ab".repeat(16);
        assert_eq!(route(&format!("/{tok}/"), &tok), Some(Route::Page));
        assert_eq!(route(&format!("/{tok}"), &tok), Some(Route::Redirect));
        assert_eq!(route(&format!("/{tok}/status"), &tok), Some(Route::Status));
        for a in ACTIONS {
            assert_eq!(route(&format!("/{tok}/action/{}", a.name()), &tok), Some(Route::Action(a)));
        }
        assert_eq!(route(&format!("/{tok}/action/"), &tok), None);
        assert_eq!(route(&format!("/{tok}/status/x"), &tok), None);
        assert_eq!(route(&format!("/{}/", "AB".repeat(16)), &tok), None);
        assert_eq!(route("", &tok), None);
    }
}

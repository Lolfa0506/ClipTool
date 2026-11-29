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
const MAX_CONNECTIONS: usize = 8;
/// At most this many actions per second (per server).
const ACTIONS_PER_SEC: usize = 4;
/// The same action again within this time is a double tap: it runs only once.
const SAME_ACTION: Duration = Duration::from_millis(400);
/// How often the accept loop looks at the stop flag.
const POLL: Duration = Duration::from_millis(40);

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
    pub url: String,
    /// QR code of `url` as an SVG element.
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
}

impl Shared {
    fn cfg(&self) -> Cfg {
        lock(&self.cfg).clone()
    }
}

struct Server {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    info: RemoteInfo,
    port: u16,
    /// Where this PC itself reaches the server (the relay tunnel forwards to it).
    local: SocketAddr,
}

impl Server {
    /// Stops the accept loop and waits for it, so the port is free again afterwards.
    fn shutdown(mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

static SERVER: Mutex<Option<Server>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Start (or keep running) the server. `token_file`: where the token is kept, so a bookmark on
/// the phone keeps working across restarts. `lang`: "de" or "en" for the page.
#[allow(dead_code)] // called from the settings UI once the remote is wired in
pub fn start(token_file: &Path, lang: &str, on_action: ActionFn, status: StatusFn) -> Result<RemoteInfo, String> {
    let token = load_token(token_file)?;
    let cfg = Cfg { lang: Lang::parse(lang), on_action, status };
    let mut guard = lock(&SERVER);
    if let Some(s) = guard.as_mut() {
        if s.shared.token == token {
            // Already running with this link: only take the new callbacks and language.
            *lock(&s.shared.cfg) = cfg;
            return Ok(s.info.clone());
        }
    }
    if let Some(old) = guard.take() {
        old.shutdown();
    }
    let server = launch(token, cfg, None)?;
    let info = server.info.clone();
    *guard = Some(server);
    Ok(info)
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
    lock(&SERVER).as_ref().map(|s| s.info.clone())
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
    let info = server.info.clone();
    *guard = Some(server);
    Ok(Some(info))
}

fn valid_token(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The token from `file`, or a new one (written to `file`) if there is none or it is broken.
fn load_token(file: &Path) -> Result<String, String> {
    if let Ok(s) = std::fs::read_to_string(file) {
        let s = s.trim();
        if valid_token(s) {
            return Ok(s.to_ascii_lowercase());
        }
    }
    let token = crate::phone::token()?;
    save_token(file, &token)?;
    Ok(token)
}

fn save_token(file: &Path, token: &str) -> Result<(), String> {
    if let Some(dir) = file.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(file, token).map_err(|e| format!("{}: {e}", file.display()))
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
    let bind = std::env::var("CLIPTOOL_PHONE_BIND").ok().filter(|s| !s.is_empty());
    let (host, bind_ip): (IpAddr, IpAddr) = match &bind {
        Some(ip) => {
            let ip: IpAddr = ip.parse().map_err(|_| format!("CLIPTOOL_PHONE_BIND: {ip}"))?;
            (ip, ip)
        }
        None => (lan_ip().ok_or_else(|| crate::i18n::t("phone_no_network").to_string())?, Ipv4Addr::UNSPECIFIED.into()),
    };
    let listener = bind_port(bind_ip, prefer)?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let url = format!("http://{}/{token}/", SocketAddr::new(host, port));
    let qr = qr_svg(&url)?;
    let shared = Arc::new(Shared {
        token,
        stop: AtomicBool::new(false),
        cfg: Mutex::new(cfg),
        gate: Mutex::new(Gate::default()),
    });
    let s = shared.clone();
    let thread = std::thread::Builder::new()
        .name("remote-server".into())
        .spawn(move || serve(listener, s))
        .map_err(|e| e.to_string())?;
    log::info!("remote control: listening on port {port}");
    let local = SocketAddr::new(if bind_ip.is_unspecified() { Ipv4Addr::LOCALHOST.into() } else { bind_ip }, port);
    Ok(Server { shared, thread: Some(thread), info: RemoteInfo { url, qr }, port, local })
}

fn serve(listener: TcpListener, shared: Arc<Shared>) {
    let active = Arc::new(AtomicUsize::new(0));
    while !shared.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, peer)) => {
                if !is_local_client(peer.ip()) {
                    log::debug!("remote control: refused {}", peer.ip());
                    continue; // dropped = closed
                }
                if active.load(Ordering::SeqCst) >= MAX_CONNECTIONS || stream.set_nonblocking(false).is_err() {
                    continue;
                }
                active.fetch_add(1, Ordering::SeqCst);
                let (s, a) = (shared.clone(), active.clone());
                let spawned = std::thread::Builder::new().name("remote-conn".into()).spawn(move || {
                    let _ = handle(stream, &s);
                    a.fetch_sub(1, Ordering::SeqCst);
                });
                if spawned.is_err() {
                    active.fetch_sub(1, Ordering::SeqCst);
                }
            }
            Err(_) => std::thread::sleep(POLL),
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

/// What the gallery needs from the app: the clips (newest first), a preview picture of a clip
/// (made if missing), and setting a favorite.
#[derive(Clone)]
pub struct Library {
    pub list: Arc<dyn Fn() -> Vec<ClipEntry> + Send + Sync>,
    pub thumb: Arc<dyn Fn(&Path) -> Option<PathBuf> + Send + Sync>,
    pub favorite: Arc<dyn Fn(&Path, bool) + Send + Sync>,
}

static LIBRARY: Mutex<Option<Library>> = Mutex::new(None);
/// The list for a few seconds: a playing video asks for many pieces of the file.
static LIST: Mutex<Option<(Instant, Vec<ClipEntry>)>> = Mutex::new(None);

/// The clips the phone may show (None: no gallery).
pub fn set_library(lib: Option<Library>) {
    *lock(&LIBRARY) = lib;
    *lock(&LIST) = None;
}

fn clips() -> Vec<ClipEntry> {
    let mut cache = lock(&LIST);
    if let Some((at, list)) = cache.as_ref() {
        if at.elapsed() < Duration::from_secs(3) {
            return list.clone();
        }
    }
    let Some(lib) = lock(&LIBRARY).clone() else { return Vec::new() };
    let list = (lib.list)();
    *cache = Some((Instant::now(), list.clone()));
    list
}

/// Only files of the list can be reached, by their id.
fn clip(id: &str) -> Option<ClipEntry> {
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    clips().into_iter().find(|c| c.id == id)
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
        _ => {
            if let Some(id) = rest.strip_prefix("thumb/") {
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
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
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
            None => send(&mut stream, "404 Not Found", "", CSP_NONE, &[], b"", false),
        },
        Route::Favorite(..) => not_allowed(&mut stream, "POST"),
        _ if !get => not_allowed(&mut stream, "GET, HEAD"),
        Route::Redirect => {
            let location = format!("/{}/", shared.token);
            send(&mut stream, "301 Moved Permanently", "", CSP_NONE, &[("Location", location)], b"", head)
        }
        Route::Page => {
            let nonce = crate::phone::token().unwrap_or_default();
            let csp = format!(
                "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; connect-src 'self'; \
                 img-src 'self'; media-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
            );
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
                if c.image {
                    return Some(c.path);
                }
                let lib = lock(&LIBRARY).clone()?;
                (lib.thumb)(&c.path)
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
        // The file itself, with ranges (seeking, and Safari asks for pieces before it plays).
        Route::Media(id) | Route::Download(id) if clip(&id).is_none() => {
            send(&mut stream, "404 Not Found", "", CSP_NONE, &[], b"", head)
        }
        Route::Media(id) => crate::phone::send_file(&mut stream, &clip(&id).map(|c| c.path).unwrap_or_default(), &req, false, &shared.stop),
        Route::Download(id) => crate::phone::send_file(&mut stream, &clip(&id).map(|c| c.path).unwrap_or_default(), &req, true, &shared.stop),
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
.brand{font-weight:700;font-size:18px}.brand small{color:var(--fg2);font-weight:500;font-size:14px;margin-left:6px}
.card{background:var(--s1);border:1px solid var(--line);border-radius:18px;padding:14px 16px;margin-bottom:14px;transition:opacity .2s}
.row{display:flex;align-items:center;gap:10px;min-height:26px}
.dot{width:12px;height:12px;border-radius:50%;background:var(--fg3);flex:none}
.dot.on{background:var(--acc);animation:pulse 1.6s infinite}
.dot.wait{background:var(--gold)}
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
font-size:15px;opacity:0;pointer-events:none;transition:opacity .2s,transform .2s;box-shadow:0 14px 34px rgba(0,0,0,.5);text-align:center;z-index:30}
.toast.show{opacity:1;transform:translate(-50%,0)}
.toast.bad{border-color:var(--acc);color:#ffd5da}
.off .card{opacity:.75}
[hidden]{display:none!important}
/* gallery */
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
.vmedia{flex:1;min-height:0;display:flex;align-items:center;justify-content:center}
.vmedia video,.vmedia img{width:100%;max-height:100%;background:#000}
.vbar{padding:12px 16px 16px;background:linear-gradient(transparent,rgba(0,0,0,.6))}
.vmeta{color:var(--fg2);font-size:13px;margin-bottom:10px}
.vbtns{display:grid;grid-template-columns:1fr 1fr;gap:10px}
.vbtn{appearance:none;border:1px solid var(--line2);background:var(--s1);color:var(--fg);border-radius:14px;font:inherit;font-weight:600;
min-height:48px;display:flex;align-items:center;justify-content:center;gap:8px;text-decoration:none}
.vbtn.on{color:var(--gold);border-color:rgba(255,197,61,.5)}
.vhint{color:var(--fg3);font-size:12.5px;margin:10px 0 0}
.verr{color:#ffd5da;background:rgba(255,82,102,.15);border:1px solid rgba(255,82,102,.4);border-radius:12px;padding:10px 12px;font-size:14px;margin:0 16px}
/* tab bar */
.tabs{position:fixed;left:0;right:0;bottom:0;display:flex;justify-content:center;gap:8px;padding:8px 16px calc(8px + env(safe-area-inset-bottom));
background:rgba(11,11,14,.92);-webkit-backdrop-filter:blur(14px);backdrop-filter:blur(14px);border-top:1px solid var(--line);z-index:10}
.tab{appearance:none;border:0;background:none;color:var(--fg3);font:inherit;font-size:12px;font-weight:600;display:flex;flex-direction:column;
align-items:center;gap:3px;padding:4px 18px;min-width:96px}
.tab svg{width:24px;height:24px}
.tab.on{color:var(--acc)}
</style></head>
<body>
<main id="v-clips">
<header><div class="logo"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M7 4v16l13-8z" fill="#fff"/></svg></div>
<div class="brand">ClipTool<small>{{tab_clips}}</small></div></header>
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
<div class="viewer" id="viewer" hidden>
<div class="vtop"><button class="vclose" id="vclose" aria-label="{{close}}">&#x2715;</button><div class="vtitle" id="vtitle"></div></div>
<div class="vmedia"><video id="vvideo" controls playsinline preload="metadata"></video><img id="vimg" alt="" hidden></div>
<p class="verr" id="verr" hidden>{{cant_play}}</p>
<div class="vbar"><div class="vmeta" id="vmeta"></div>
<div class="vbtns"><button class="vbtn" id="vfav">&#9733; <span>{{favorite}}</span></button><a class="vbtn" id="vdl" download>&#8681; <span>{{download}}</span></a></div>
<p class="vhint">{{save_hint}}</p></div>
</div>
<nav class="tabs">
<button class="tab on" data-v="clips"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="5" width="18" height="14" rx="3"/><path d="M10 9.5v5l4.5-2.5z" fill="currentColor"/></svg>{{tab_clips}}</button>
<button class="tab" data-v="remote"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><rect x="7" y="2.5" width="10" height="19" rx="3"/><circle cx="12" cy="8" r="2"/><path d="M10 14h4M10 17h4"/></svg>{{title}}</button>
</nav>
<div class="toast" id="toast" role="status" aria-live="polite"></div>
<script nonce="{{nonce}}">
(()=>{
const T={{texts}};
const $=id=>document.getElementById(id);
let timer=0,toastTimer=0,inflight=false,online=true,expired=false,view='clips';
const two=n=>String(n).padStart(2,'0');
const fmt=s=>{s=Math.max(0,Math.floor(s));const h=Math.floor(s/3600),m=Math.floor(s%3600/60),x=s%60;return h?h+':'+two(m)+':'+two(x):m+':'+two(x)};
function toast(msg,bad){const t=$('toast');t.textContent=msg;t.classList.toggle('bad',!!bad);t.classList.add('show');
clearTimeout(toastTimer);toastTimer=setTimeout(()=>t.classList.remove('show'),2600)}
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
catch(e){lost(T.offline,T.offline_hint)}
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
/* ---- gallery */
let clips=[],filter='*',listAt=0;
const loc=document.documentElement.lang==='de'?'de-DE':'en-GB';
const size=b=>b>=1e9?(b/1e9).toFixed(1)+' GB':b>=1e6?Math.round(b/1e6)+' MB':Math.round(b/1e3)+' KB';
const when=d=>new Date(d*1000).toLocaleString(loc,{day:'numeric',month:'short',hour:'2-digit',minute:'2-digit'});
const el=(tag,cls,text)=>{const e=document.createElement(tag);if(cls)e.className=cls;if(text!=null)e.textContent=text;return e};
/* Preview pictures one after another (the PC makes missing ones first). */
const queue=[];let loading=0;
function pump(){while(loading<3&&queue.length){const img=queue.shift();loading++;
img.onload=()=>{img.classList.add('ok');loading--;pump()};img.onerror=()=>{loading--;pump()};img.src=img.dataset.src}}
const seen=new IntersectionObserver(es=>{for(const e of es)if(e.isIntersecting){seen.unobserve(e.target);queue.push(e.target);pump()}},{rootMargin:'300px'});
function shown(){return clips.filter(c=>filter==='*'||(filter==='fav'?c.favorite:c.game===filter))}
function renderFilters(){
const games=[...new Set(clips.map(c=>c.game))].sort((a,b)=>(a||T.other).localeCompare(b||T.other));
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
clips=await r.json();listAt=Date.now();renderFilters();renderGallery()}catch(e){toast(T.offline,true)}}
/* ---- viewer */
let current=null;
function open(c){current=c;$('vtitle').textContent=c.title||T.other;
$('vmeta').textContent=when(c.date)+' · '+size(c.size)+(c.duration?' · '+fmt(c.duration):'');
const v=$('vvideo'),img=$('vimg');$('verr').hidden=true;
v.hidden=c.image;img.hidden=!c.image;
if(c.image){img.src='media/'+c.id}else{v.src='media/'+c.id;v.play().catch(()=>{})}
$('vdl').href='download/'+c.id;
markFav();$('viewer').hidden=false;history.pushState({v:1},'')}
function close(){const v=$('vvideo');v.pause();v.removeAttribute('src');v.load();$('vimg').removeAttribute('src');$('viewer').hidden=true;current=null}
function markFav(){$('vfav').classList.toggle('on',!!(current&&current.favorite))}
$('vvideo').addEventListener('error',()=>{if(current&&!current.image)$('verr').hidden=false});
$('vclose').onclick=()=>history.back();
addEventListener('popstate',()=>{if(!$('viewer').hidden)close()});
$('vfav').onclick=async()=>{if(!current)return;const on=!current.favorite;
try{const r=await fetch('favorite/'+current.id+'/'+(on?'on':'off'),{method:'POST'});if(!r.ok)throw 0;
current.favorite=on;markFav();renderFilters();renderGallery();if(navigator.vibrate)navigator.vibrate(20)}catch(e){toast(T.offline,true)}};
/* ---- tabs */
function show(v){view=v;$('v-clips').hidden=v!=='clips';$('v-remote').hidden=v!=='remote';
document.querySelectorAll('.tab').forEach(t=>t.classList.toggle('on',t.dataset.v===v));
if(v==='remote')poll();else{clearTimeout(timer);loadClips(false)}}
document.querySelectorAll('.tab').forEach(t=>t.onclick=()=>show(t.dataset.v));
document.addEventListener('visibilitychange',()=>{if(!document.hidden){if(view==='remote')poll();else loadClips(false)}});
show(location.hash==='#remote'?'remote':'clips');loadClips(true);
})();
</script>
</body></html>
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::path::PathBuf;

    /// The server is a global: tests that start it run one after another.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn setup() -> MutexGuard<'static, ()> {
        let g = lock(&SERIAL);
        std::env::set_var("CLIPTOOL_PHONE_BIND", "127.0.0.1");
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
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(1500)).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        write!(s, "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").ok()?;
        let mut buf = String::new();
        s.read_to_string(&mut buf).ok()?;
        let (head, body) = buf.split_once("\r\n\r\n")?;
        let code = head.split_whitespace().nth(1)?.parse().ok()?;
        Some((code, head.to_string(), body.to_string()))
    }

    fn base(url: &str) -> String {
        format!("/{}/", token_of(url))
    }

    /// Like `http`, with extra request headers and the body as bytes (videos, pictures).
    fn http_raw(url: &str, method: &str, path: &str, extra: &str) -> Option<(u16, String, Vec<u8>)> {
        let rest = url.strip_prefix("http://")?;
        let addr: SocketAddr = rest[..rest.find('/')?].parse().ok()?;
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(1500)).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        write!(s, "{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n").ok()?;
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).ok()?;
        let end = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
        let head = String::from_utf8_lossy(&buf[..end]).to_string();
        let code = head.split_whitespace().nth(1)?.parse().ok()?;
        Some((code, head, buf[end + 4..].to_vec()))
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
        assert!(t.elapsed() < Duration::from_millis(500), "{:?}", t.elapsed());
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

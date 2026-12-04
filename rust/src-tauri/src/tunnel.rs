//! The phone app from anywhere: ClipTool keeps a WebSocket open to a small relay server
//! (`rust/relay`, e.g. on Bot-Hosting.net). The relay hands each request of the phone to this
//! PC, and the answer of the local phone app server (remote.rs) goes back the same way. The PC
//! needs no open port and the clips stay on the PC; while it is off, the relay says so.
//!
//! Protocol (see `rust/relay/main.py`): the "control" WebSocket `/agent/control` carries one JSON
//! text message per request: `{"id", "method", "path", "range"}`. The answer goes over a new
//! WebSocket `/agent/data/<id>`: a text message `{"status", "headers": [[name, value], ...]}`,
//! then the body as binary messages. Both carry `Authorization: Bearer <key>`.
//!
//! Two ways in: with the connection code of an own server ("owner", the only PC at `/`), or as a
//! "guest" of ClipTool's server. A guest PC makes its own secret key and is reached at
//! `/p/<id>/`, the id being a hash of that key: every PC has its own address, and nobody else can
//! answer there. Guests use `/pc/control` and `/pc/data/<id>`. The control connection also says the
//! SHA-256 of the token in the links (`X-Token-Hash`): the relay turns other requests away itself.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tungstenite::client::IntoClientRequest;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{HandshakeError, Message, WebSocket};

/// Where the phone app server of this PC listens (None while it is off).
pub type LocalFn = Arc<dyn Fn() -> Option<SocketAddr> + Send + Sync>;

type Ws = WebSocket<MaybeTlsStream<TcpStream>>;

/// ClipTool's server, for everyone who turns on "Unterwegs" without an own server.
pub const PUBLIC: &str = "https://d33mg1rdb0.apps.bot-hosting.cloud";

/// Requests answered at once; more wait on the relay (which gives up after a while).
const MAX_ACTIVE: usize = 32;
/// The relay pings the control connection every 20 s: this long without anything means it is gone.
const CONTROL_SILENCE: Duration = Duration::from_secs(70);
/// A connection that held this long counts as a working one. Two PCs with the same connection code
/// push each other out: without this they would do it once a second, for ever.
const STEADY: Duration = Duration::from_secs(60);
/// Longest wait before the next try (seconds).
const MAX_WAIT: u64 = 30;
/// Tries in a row that may fail before the app shows an error: mostly it is only a moment without
/// network (the PC just woke up) or the relay restarting.
const QUIET_TRIES: u32 = 3;
/// Largest message taken from the relay (a request: path and range), and requests taken in a second.
const MAX_MESSAGE: usize = 64 * 1024;
const MAX_RATE: usize = 60;
/// Pieces of the body sent to the relay.
const PIECE: usize = 64 * 1024;
/// Connections to the local server at once: it takes 8 and drops more, so the others wait here
/// (a gallery asks for many previews at once). Two stay free for the home network.
const LOCAL_SLOTS: usize = 6;

static SLOTS: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

struct Slot;

impl Drop for Slot {
    fn drop(&mut self) {
        *lock(&SLOTS.0) -= 1;
        SLOTS.1.notify_one();
    }
}

/// A free connection to the local server, waiting up to `within` for one.
fn slot(within: Duration) -> Option<Slot> {
    let end = Instant::now() + within;
    let mut n = lock(&SLOTS.0);
    while *n >= LOCAL_SLOTS {
        let left = end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
        n = SLOTS.1.wait_timeout(n, left).unwrap_or_else(|e| e.into_inner()).0;
    }
    *n += 1;
    Some(Slot)
}

/// Server address and key, from the connection code `https://<host>#<key>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relay {
    /// `https://host` (`http://127.0.0.1:port` only for tests), no slash at the end.
    pub base: String,
    pub key: String,
    /// One of many PCs on ClipTool's server, at its own address there.
    pub guest: bool,
}

impl Relay {
    pub fn parse(code: &str) -> Option<Relay> {
        // Copied from the server's log, the code may be broken over lines.
        let code: String = code.split_whitespace().collect();
        let (url, key) = code.split_once('#')?;
        if !(32..=200).contains(&key.len()) || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return None;
        }
        let (tls, rest) = match (url.get(..8), url.get(..7)) {
            (Some(s), _) if s.eq_ignore_ascii_case("https://") => (true, &url[8..]),
            (_, Some(s)) if s.eq_ignore_ascii_case("http://") => (false, &url[7..]),
            _ => return None,
        };
        let host = rest.trim_end_matches('/').to_ascii_lowercase();
        if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b)) {
            return None;
        }
        // Plain http only to this PC (tests): the key must not cross the internet unencrypted.
        let name = host.rsplit_once(':').filter(|(_, p)| p.bytes().all(|b| b.is_ascii_digit())).map_or(host.as_str(), |(h, _)| h);
        if !tls && name != "127.0.0.1" && name != "localhost" {
            return None;
        }
        Some(Relay { base: format!("{}://{host}", if tls { "https" } else { "http" }), key: key.to_string(), guest: false })
    }

    /// This PC as a guest of the server at `base`, with the key in `file` (made if there is none).
    pub fn guest(base: &str, file: &Path) -> Result<Relay, String> {
        let saved = crate::phone::read_key(file, |s| valid_guest_key(s).then(|| s.to_string()))?;
        let key = match saved {
            Some(key) => key,
            None => {
                let key = new_guest_key()?;
                if let Some(dir) = file.parent().filter(|d| !d.as_os_str().is_empty()) {
                    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                }
                crate::util::write_atomic(file, key.as_bytes()).map_err(|e| format!("{}: {e}", file.display()))?;
                key
            }
        };
        Ok(Relay { base: base.to_string(), key, guest: true })
    }

    /// The guest's part of the address. The server works it out from the key the same way.
    fn id(&self) -> String {
        let hash = Sha256::digest(format!("cliptool-pc:{}", self.key).as_bytes());
        hash[..16].iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Where the phone finds this PC (no slash at the end).
    fn link_base(&self) -> String {
        if self.guest {
            format!("{}/p/{}", self.base, self.id())
        } else {
            self.base.clone()
        }
    }

    fn control_path(&self) -> &'static str {
        if self.guest { "/pc/control" } else { "/agent/control" }
    }

    fn data_path(&self, id: &str) -> String {
        format!("{}/data/{id}", if self.guest { "/pc" } else { "/agent" })
    }

    fn ws_url(&self, path: &str) -> String {
        match self.base.strip_prefix("https://") {
            Some(host) => format!("wss://{host}{path}"),
            None => format!("ws://{}{path}", self.base.trim_start_matches("http://")),
        }
    }
}

/// 32 random bytes in base64url.
fn new_guest_key() -> Result<String, String> {
    use base64::Engine;
    let mut b = [0u8; 32];
    getrandom::getrandom(&mut b).map_err(|e| e.to_string())?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b))
}

fn valid_guest_key(key: &str) -> bool {
    key.len() == 43 && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Status {
    /// "off", "connecting", "online" or "error".
    pub state: &'static str,
    pub error: Option<String>,
}

const OFF: Status = Status { state: "off", error: None };

struct Tunnel {
    relay: Relay,
    token: String,
    run: Arc<Run>,
}

/// What ends a running tunnel.
#[derive(Default)]
struct Run {
    stop: AtomicBool,
    /// The control connection's socket, to end a blocking read at once.
    control: Mutex<Option<TcpStream>>,
    stopped: Condvar,
}

impl Run {
    fn end(&self) {
        let mut control = lock(&self.control);
        self.stop.store(true, Ordering::SeqCst);
        self.stopped.notify_all();
        if let Some(s) = control.take() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }

    fn ended(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Waits before the next try, but ends at once when the tunnel does.
    fn pause(&self, time: Duration) {
        let end = Instant::now() + time;
        let mut control = lock(&self.control);
        while !self.ended() {
            let Some(left) = end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else { return };
            control = self.stopped.wait_timeout(control, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

static TUNNEL: Mutex<Option<Tunnel>> = Mutex::new(None);
/// Status of the tunnel of this generation; an older tunnel still winding down changes nothing.
static STATUS: Mutex<(u64, Status)> = Mutex::new((0, OFF));
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_status(gen: u64, state: &'static str, error: Option<String>) {
    let mut s = lock(&STATUS);
    if s.0 == gen {
        s.1 = Status { state, error };
    }
}

/// Connect to `relay` (or keep the connection if it is the same) and answer through `local`.
/// `token`: the one in the links. The relay gets its hash, so it can turn strangers away itself.
pub fn start(relay: Relay, token: &str, local: LocalFn) {
    let mut guard = lock(&TUNNEL);
    if guard.as_ref().is_some_and(|t| t.relay == relay && t.token == token) {
        return;
    }
    let token_hash: String = Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    if let Some(old) = guard.take() {
        old.run.end();
    }
    let gen = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    *lock(&STATUS) = (gen, Status { state: "connecting", error: None });
    let ctl = Arc::new(Run::default());
    let (c, r) = (ctl.clone(), relay.clone());
    let spawned = std::thread::Builder::new().name("relay-tunnel".into()).spawn(move || run(gen, r, token_hash, local, c));
    if let Err(e) = spawned {
        set_status(gen, "error", Some(e.to_string()));
    }
    *guard = Some(Tunnel { relay, token: token.to_string(), run: ctl });
}

pub fn stop() {
    if let Some(t) = lock(&TUNNEL).take() {
        t.run.end();
        log::info!("relay: stopped");
    }
    let gen = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    *lock(&STATUS) = (gen, OFF);
}

pub fn status() -> Status {
    lock(&STATUS).1.clone()
}

/// Start of this PC's links at the relay while connected to it: `https://host`, for a guest
/// `https://host/p/<id>`.
pub fn online_base() -> Option<String> {
    let guard = lock(&TUNNEL);
    let t = guard.as_ref()?;
    (status().state == "online").then(|| t.relay.link_base())
}

fn run(gen: u64, relay: Relay, token_hash: String, local: LocalFn, ctl: Arc<Run>) {
    let active = Arc::new(AtomicUsize::new(0));
    let mut wait = 1u64;
    let mut last_error = String::new();
    let mut short = 0u32; // connections in a row that did not hold
    let mut failed = 0u32; // tries in a row that did not connect
    while !ctl.ended() {
        match connect(&relay, relay.control_path(), CONTROL_SILENCE, &token_hash) {
            Ok((mut ws, raw)) => {
                failed = 0;
                *lock(&ctl.control) = Some(raw);
                if ctl.ended() {
                    break; // stopped while connecting: `end` found no socket to close
                }
                if short < 2 {
                    log::info!("relay: connected to {}", relay.base);
                }
                set_status(gen, "online", None);
                let since = Instant::now();
                let (mut second, mut taken) = (Instant::now(), 0);
                let why = loop {
                    match ws.read() {
                        Ok(msg) if msg.is_text() => {
                            if second.elapsed() >= Duration::from_secs(1) {
                                (second, taken) = (Instant::now(), 0);
                            }
                            taken += 1;
                            if taken > MAX_RATE {
                                continue; // the relay answers the phone with a timeout
                            }
                            if let Ok(text) = msg.to_text() {
                                job(text, &relay, &local, &active);
                            }
                        }
                        Ok(Message::Close(_)) => break "closed by the server".to_string(),
                        Ok(_) => {}
                        Err(e) => break e.to_string(),
                    }
                };
                if let Some(s) = lock(&ctl.control).take() {
                    let _ = s.shutdown(Shutdown::Both);
                }
                if ctl.ended() {
                    break;
                }
                if since.elapsed() >= STEADY {
                    (wait, short, last_error) = (1, 0, String::new());
                } else {
                    short += 1;
                }
                match short {
                    0 | 1 => log::info!("relay: connection lost ({why})"),
                    2 => log::warn!("relay: connection lost again ({why}), trying less often. Does another PC use the same connection code?"),
                    _ => {} // (said already)
                }
                set_status(gen, "connecting", None);
            }
            Err(e) => {
                failed += 1;
                // A key the server refuses is shown at once, anything else only after a few tries.
                let lasting = e == crate::i18n::t("relay_bad_code") || e == crate::i18n::t("relay_no_guests");
                if failed <= QUIET_TRIES && !lasting {
                    log::info!("relay: {e}");
                    set_status(gen, "connecting", None);
                } else {
                    if e != last_error {
                        log::warn!("relay: {e}");
                        last_error = e.clone();
                    }
                    set_status(gen, "error", Some(e));
                }
            }
        }
        ctl.pause(Duration::from_secs(wait));
        wait = (wait * 2).min(MAX_WAIT);
    }
}

/// WebSocket to `path` of the relay, and a handle of its socket (to close it).
fn connect(relay: &Relay, path: &str, read_timeout: Duration, token_hash: &str) -> Result<(Ws, TcpStream), String> {
    let unreachable = || crate::i18n::t("relay_unreachable").to_string();
    let mut req = relay.ws_url(path).into_client_request().map_err(|e| e.to_string())?;
    let auth = format!("Bearer {}", relay.key).parse().map_err(|_| crate::i18n::t("relay_bad_code").to_string())?;
    req.headers_mut().insert("Authorization", auth);
    req.headers_mut().insert("User-Agent", concat!("ClipTool/", env!("CARGO_PKG_VERSION")).parse().expect("ascii"));
    if let Ok(v) = tungstenite::http::HeaderValue::from_str(token_hash) {
        if !token_hash.is_empty() {
            req.headers_mut().insert("X-Token-Hash", v);
        }
    }
    let host = req.uri().host().ok_or_else(unreachable)?.trim_start_matches('[').trim_end_matches(']').to_string();
    let port = req.uri().port_u16().unwrap_or(if relay.base.starts_with("https://") { 443 } else { 80 });
    let addrs: Vec<SocketAddr> = (host.as_str(), port).to_socket_addrs().map_err(|_| unreachable())?.collect();
    let tcp = addrs
        .iter()
        .find_map(|a| TcpStream::connect_timeout(a, Duration::from_secs(10)).ok())
        .ok_or_else(unreachable)?;
    tcp.set_read_timeout(Some(Duration::from_secs(20))).map_err(|e| e.to_string())?;
    tcp.set_write_timeout(Some(Duration::from_secs(60))).map_err(|e| e.to_string())?;
    let _ = tcp.set_nodelay(true);
    let raw = tcp.try_clone().map_err(|e| e.to_string())?;
    // The relay sends short messages only; a hostile one must not fill the memory.
    let limits = tungstenite::protocol::WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE)).max_frame_size(Some(MAX_MESSAGE));
    let (ws, _) = tungstenite::client_tls_with_config(req, tcp, Some(limits), None).map_err(|e| match e {
        // The relay answers a wrong key like an unknown page, and so it does when it takes no guests.
        HandshakeError::Failure(tungstenite::Error::Http(r)) if r.status().as_u16() == 404 => {
            crate::i18n::t(if relay.guest { "relay_no_guests" } else { "relay_bad_code" }).to_string()
        }
        HandshakeError::Failure(tungstenite::Error::Http(r)) if relay.guest && matches!(r.status().as_u16(), 429 | 503) => {
            crate::i18n::t("relay_full").to_string()
        }
        HandshakeError::Failure(e) => format!("{} ({e})", unreachable()),
        HandshakeError::Interrupted(_) => unreachable(),
    })?;
    // On the stream that is read: on Windows a timeout set on a clone (`raw`) changes nothing here,
    // and the control connection would end at the handshake's 20 s, before the relay's first ping.
    socket(&ws).set_read_timeout(Some(read_timeout)).map_err(|e| e.to_string())?;
    Ok((ws, raw))
}

/// The socket `ws` reads from.
fn socket(ws: &Ws) -> &TcpStream {
    match ws.get_ref() {
        MaybeTlsStream::Plain(s) => s,
        MaybeTlsStream::NativeTls(s) => s.get_ref(),
        _ => unreachable!("no other TLS is built in"),
    }
}

#[derive(Deserialize)]
struct Job {
    id: String,
    method: String,
    path: String,
    range: Option<String>,
}

fn job(text: &str, relay: &Relay, local: &LocalFn, active: &Arc<AtomicUsize>) {
    let Ok(job) = serde_json::from_str::<Job>(text) else { return };
    if job.id.is_empty() || job.id.len() > 64 || !job.id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return;
    }
    if active.fetch_add(1, Ordering::SeqCst) >= MAX_ACTIVE {
        active.fetch_sub(1, Ordering::SeqCst);
        return; // the relay answers the phone with a timeout
    }
    let (relay, local, done) = (relay.clone(), local.clone(), active.clone());
    let spawned = std::thread::Builder::new().name("relay-request".into()).stack_size(256 * 1024).spawn(move || {
        if let Err(e) = answer(&relay, local(), &job) {
            log::debug!("relay: request {}: {e}", job.path.split('/').next_back().unwrap_or(""));
        }
        done.fetch_sub(1, Ordering::SeqCst);
    });
    if spawned.is_err() {
        active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The request to the local server, or None if the relay sent something odd. `guest`: the relay is
/// run by someone else, so not everything is allowed (see remote.rs).
fn request_head(job: &Job, addr: SocketAddr, guest: bool) -> Option<String> {
    let method = match job.method.as_str() {
        m @ ("GET" | "HEAD" | "POST") => m,
        _ => return None,
    };
    let path = &job.path;
    if !path.starts_with('/') || path.len() > 2048 || path.bytes().any(|b| b <= b' ' || b >= 0x7f) {
        return None;
    }
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\n");
    let range = job.range.as_deref().filter(|r| {
        r.len() <= 200 && r.starts_with("bytes=") && r[6..].bytes().all(|b| b.is_ascii_digit() || b"-, ".contains(&b))
    });
    if let Some(r) = range {
        head.push_str(&format!("Range: {r}\r\n"));
    }
    if guest {
        head.push_str("X-ClipTool-Guest: 1\r\n");
    }
    head.push_str("Content-Length: 0\r\nConnection: close\r\n\r\n");
    Some(head)
}

/// Status, headers and the start of the body of the local server's answer.
fn read_head(conn: &mut TcpStream) -> Result<(u16, Vec<(String, String)>, Vec<u8>), String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..end]).to_string();
            let mut lines = head.split("\r\n");
            let status = lines
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|c| c.parse().ok())
                .ok_or("bad answer")?;
            let headers = lines
                .filter_map(|l| l.split_once(':'))
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .collect();
            return Ok((status, headers, buf[end + 4..].to_vec()));
        }
        if buf.len() > 32 * 1024 {
            return Err("answer head too long".into());
        }
        let n = conn.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("no answer".into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn send_head(ws: &mut Ws, status: u16, headers: &[(String, String)]) -> Result<(), String> {
    let pairs: Vec<[&str; 2]> = headers.iter().map(|(k, v)| [k.as_str(), v.as_str()]).collect();
    let head = serde_json::json!({ "status": status, "headers": pairs }).to_string();
    ws.send(Message::text(head)).map_err(|e| e.to_string())
}

/// Ends the data connection the polite way (the relay then knows the body is complete).
fn finish(mut ws: Ws) {
    let _ = ws.close(None);
    for _ in 0..8 {
        if ws.read().is_err() {
            break;
        }
    }
}

/// One request: asked of the local server, its answer sent to the relay as it comes.
fn answer(relay: &Relay, local: Option<SocketAddr>, job: &Job) -> Result<(), String> {
    let held = slot(Duration::from_secs(20));
    // The way back first: without it the answer would be lost after the local server did the
    // request, and the phone would ask again (a recording started, then stopped).
    let (mut ws, raw) = connect(relay, &relay.data_path(&job.id), Duration::from_secs(15), "")?;
    let _ = raw; // the socket closes with `ws`
    let asked = local.ok_or("phone app is off").and_then(|addr| {
        if held.is_none() {
            return Err("busy");
        }
        let head = request_head(job, addr, relay.guest).ok_or("bad request")?;
        let mut conn = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).map_err(|_| "phone app not reachable")?;
        conn.set_read_timeout(Some(Duration::from_secs(60))).map_err(|_| "socket")?;
        conn.write_all(head.as_bytes()).map_err(|_| "phone app not reachable")?;
        Ok(conn)
    });
    let mut conn = match asked {
        Ok(c) => c,
        Err(e) => {
            let status = match e {
                "bad request" => 400,
                "busy" => 503,
                _ => 502,
            };
            send_head(&mut ws, status, &[])?;
            finish(ws);
            return Err(e.to_string());
        }
    };
    let (status, headers, first) = match read_head(&mut conn) {
        Ok(h) => h,
        Err(e) => {
            send_head(&mut ws, 502, &[])?;
            finish(ws);
            return Err(e);
        }
    };
    send_head(&mut ws, status, &headers)?;
    let no_body = job.method == "HEAD" || status == 204 || status == 304 || (100..200).contains(&status);
    if !no_body {
        // As much as Content-Length says, or up to the end of the connection. In whole pieces: the
        // relay does not take crumbs.
        let mut left: u64 = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.parse().ok())
            .unwrap_or(u64::MAX);
        let mut buf = first;
        let mut chunk = vec![0u8; PIECE];
        loop {
            let want = left.min(PIECE as u64) as usize;
            while buf.len() < want {
                let n = conn.read(&mut chunk[..want - buf.len()]).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let take = buf.len().min(want);
            if take == 0 {
                break;
            }
            ws.send(Message::binary(buf[..take].to_vec())).map_err(|e| e.to_string())?;
            buf.drain(..take);
            left -= take as u64;
        }
    }
    finish(ws);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc;
    use tungstenite::handshake::server::{ErrorResponse, Request, Response};

    /// The app's tunnel and its status are globals: tests that use them run one after another.
    static ONE_TUNNEL: Mutex<()> = Mutex::new(());

    #[test]
    fn parse_code() {
        let key = "abcdefghijklmnopqrstuvwxyz0123456789-_AB";
        // As copied from a log that breaks long lines.
        let r = Relay::parse(&format!(" https://My-App.apps.bot-hosting.cloud/#{}\r\n{} ", &key[..20], &key[20..])).unwrap();
        assert_eq!(r.base, "https://my-app.apps.bot-hosting.cloud");
        assert_eq!(r.key, key);
        assert_eq!((r.guest, r.link_base()), (false, r.base.clone()));
        assert_eq!((r.control_path(), r.data_path("ab").as_str()), ("/agent/control", "/agent/data/ab"));
        assert_eq!(r.ws_url("/agent/control"), "wss://my-app.apps.bot-hosting.cloud/agent/control");
        let t = Relay::parse(&format!("http://127.0.0.1:8080#{key}")).unwrap();
        assert_eq!(t.ws_url("/x"), "ws://127.0.0.1:8080/x");
        for bad in [
            format!("http://example.com#{key}"), // key in clear text over the internet
            "https://example.com#short".to_string(),
            format!("https://example.com/path#{key}"),
            format!("https://user@example.com#{key}"),
            format!("ftp://example.com#{key}"),
            format!("https://example.com#{key}!"),
            "https://example.com".to_string(),
            String::new(),
        ] {
            assert_eq!(Relay::parse(&bad), None, "{bad}");
        }
    }

    #[test]
    fn guest_key() {
        let dir = std::env::temp_dir().join(format!("cliptool-guest-{}", std::process::id()));
        let (a, b) = (dir.join("a").join("key.txt"), dir.join("b.txt"));
        let one = Relay::guest("https://example.com", &a).unwrap();
        assert!(one.guest && valid_guest_key(&one.key));
        // The same PC keeps its address, another PC has another one.
        assert_eq!(Relay::guest("https://example.com", &a).unwrap(), one);
        let two = Relay::guest("https://example.com", &b).unwrap();
        assert!(one.key != two.key && one.id() != two.id());
        assert_eq!(one.id().len(), 32);
        assert_eq!(one.link_base(), format!("https://example.com/p/{}", one.id()));
        // The address does not give the key away, and is what the server makes of it (main.py).
        assert!(!one.link_base().contains(&one.key));
        let known = Relay { base: "https://h".into(), key: "A".repeat(43), guest: true };
        assert_eq!(known.id(), "a03c6443892730e13cfc7018717951ea");
        assert_eq!((known.control_path(), known.data_path("ab").as_str()), ("/pc/control", "/pc/data/ab"));
        // A broken file gets a new key.
        std::fs::write(&b, "oops").unwrap();
        assert!(valid_guest_key(&Relay::guest("https://example.com", &b).unwrap().key));
        // One that is open in another program is not broken: the PC keeps its address. (4: others may
        // not read it, but could replace it.)
        use std::os::windows::fs::OpenOptionsExt;
        let held = std::fs::OpenOptions::new().read(true).share_mode(4).open(&a).unwrap();
        assert!(Relay::guest("https://example.com", &a).is_err());
        drop(held);
        assert_eq!(Relay::guest("https://example.com", &a).unwrap(), one);
        std::fs::remove_dir_all(&dir).unwrap();
        // What the app uses.
        assert!(PUBLIC.starts_with("https://") && !PUBLIC.ends_with('/'));
    }

    #[test]
    fn request_to_local_server() {
        let addr: SocketAddr = "127.0.0.1:47820".parse().unwrap();
        let job = |m: &str, p: &str, r: Option<&str>| Job { id: "ab".into(), method: m.into(), path: p.into(), range: r.map(Into::into) };
        let h = request_head(&job("GET", "/tok/media/x?a=1", Some("bytes=0-99")), addr, false).unwrap();
        assert_eq!(h, "GET /tok/media/x?a=1 HTTP/1.1\r\nHost: 127.0.0.1:47820\r\nRange: bytes=0-99\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        // A strange Range is left out, a strange request is refused.
        assert!(!request_head(&job("GET", "/x", Some("bytes=0-1\r\nX: y")), addr, false).unwrap().contains("Range"));
        // Through ClipTool's server: marked, and the mark cannot be taken away or added from outside.
        let g = request_head(&job("POST", "/tok/action/record", None), addr, true).unwrap();
        assert!(g.contains("\r\nX-ClipTool-Guest: 1\r\n") && !h.contains("Guest"));
        assert!(request_head(&job("PUT", "/x", None), addr, false).is_none());
        assert!(request_head(&job("GET", "/x HTTP/1.1\r\nX: y", None), addr, false).is_none());
        assert!(request_head(&job("GET", "x", None), addr, false).is_none());
    }

    /// A relay that hands one request to the PC and collects the answer, against a local server
    /// that answers with part of a video.
    #[test]
    fn round_trip() {
        let _one = lock(&ONE_TUNNEL);
        let body: Vec<u8> = (0..300_000u32).map(|i| (i % 253) as u8).collect();
        // The local phone app server.
        let local = TcpListener::bind("127.0.0.1:0").unwrap();
        let local_addr = local.local_addr().unwrap();
        let (req_tx, req_rx) = mpsc::channel();
        let part = body[1000..201_000].to_vec();
        std::thread::spawn(move || {
            let (mut s, _) = local.accept().unwrap();
            let mut buf = Vec::new();
            let mut b = [0u8; 1024];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = s.read(&mut b).unwrap();
                buf.extend_from_slice(&b[..n]);
            }
            req_tx.send(String::from_utf8(buf).unwrap()).unwrap();
            let head = "HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nContent-Length: 200000\r\nContent-Range: bytes 1000-200999/300000\r\n\r\n";
            s.write_all(head.as_bytes()).unwrap();
            s.write_all(&part).unwrap();
        });
        // The relay.
        let relay = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = relay.local_addr().unwrap().port();
        let key = "k".repeat(40);
        let (out_tx, out_rx) = mpsc::channel();
        let k = key.clone();
        std::thread::spawn(move || {
            let check = |path: &'static str| {
                let k = k.clone();
                move |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
                    let auth = req.headers().get("Authorization").and_then(|v| v.to_str().ok()).unwrap_or("");
                    assert_eq!(auth, format!("Bearer {k}"));
                    assert!(req.uri().path().starts_with(path), "{}", req.uri());
                    // The token's hash goes with the control connection (never the token itself).
                    let hash = req.headers().get("X-Token-Hash").map(|v| v.to_str().unwrap().to_string());
                    let want: String = Sha256::digest(b"tok").iter().map(|b| format!("{b:02x}")).collect();
                    assert_eq!(hash, (path == "/agent/control").then_some(want));
                    Ok(resp)
                }
            };
            let (c, _) = relay.accept().unwrap();
            let mut control = tungstenite::accept_hdr(c, check("/agent/control")).unwrap();
            let job = r#"{"id":"0123abcd","method":"GET","path":"/tok/media/x","range":"bytes=1000-200999"}"#;
            control.send(Message::text(job)).unwrap();
            let (d, _) = relay.accept().unwrap();
            let mut data = tungstenite::accept_hdr(d, check("/agent/data/0123abcd")).unwrap();
            let mut head = String::new();
            let mut got = Vec::new();
            loop {
                match data.read() {
                    Ok(m) if m.is_text() => head = m.to_text().unwrap().to_string(),
                    Ok(Message::Binary(b)) => got.extend_from_slice(&b),
                    Ok(Message::Close(_)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            out_tx.send((head, got)).unwrap();
            // Keep the control connection open until the test is done.
            let _ = control.read();
        });
        let code = format!("http://127.0.0.1:{port}#{key}");
        start(Relay::parse(&code).unwrap(), "tok", Arc::new(move || Some(local_addr)));
        let (head, got) = out_rx.recv_timeout(Duration::from_secs(20)).expect("answer at the relay");
        let req = req_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(req.starts_with("GET /tok/media/x HTTP/1.1\r\n") && req.contains("Range: bytes=1000-200999\r\n"), "{req}");
        let head: serde_json::Value = serde_json::from_str(&head).unwrap();
        assert_eq!(head["status"], 206);
        assert!(head["headers"].as_array().unwrap().iter().any(|h| h[0] == "Content-Range" && h[1] == "bytes 1000-200999/300000"));
        assert!(got == body[1000..201_000], "body: {} bytes", got.len());
        assert_eq!(status().state, "online");
        assert_eq!(online_base().as_deref(), Some(&*format!("http://127.0.0.1:{port}")));
        stop();
        assert_eq!(status(), OFF);
    }

    /// The real phone app server through the real relay (`rust/relay/main.py`), driven by a script:
    /// RELAY_E2E = "http://127.0.0.1:<port>#<key>" ("#guest": as a guest, with the key in
    /// RELAY_E2E_DIR/relay-key.txt; its address goes to RELAY_E2E_DIR/link.txt), RELAY_E2E_DIR = a folder with "clip.mp4" and
    /// "thumb.jpg". Writes the token to RELAY_E2E_DIR/token.txt and serves until the file "stop"
    /// appears there (at most 10 minutes).
    #[test]
    #[ignore]
    fn relay_e2e() {
        use crate::remote::{self, ClipEntry, Library};
        let code = std::env::var("RELAY_E2E").expect("RELAY_E2E");
        let dir = std::path::PathBuf::from(std::env::var("RELAY_E2E_DIR").expect("RELAY_E2E_DIR"));
        std::env::set_var("CLIPTOOL_PHONE_BIND", "127.0.0.77");
        crate::push::use_dir(Some(dir.join("push")));
        let (clip, thumb) = (dir.join("clip.mp4"), dir.join("thumb.jpg"));
        // The clips: clip.mp4 and what the phone makes from it (in RELAY_E2E_DIR/clips).
        let clips = dir.join("clips");
        std::fs::create_dir_all(&clips).unwrap();
        if std::fs::read_dir(&clips).map(|mut d| d.next().is_none()).unwrap_or(true) {
            std::fs::copy(&clip, clips.join("VALORANT_2026-11-29_20-00-00_Ace.mp4")).unwrap();
        }
        let ff = crate::util::find_ffmpeg("").expect("ffmpeg");
        let favs: Arc<Mutex<Vec<std::path::PathBuf>>> = Arc::default();
        let (c1, f1, f2) = (clips.clone(), favs.clone(), favs.clone());
        let (ff1, small_dir) = (ff.clone(), dir.join("small"));
        let small_dir2 = small_dir.clone();
        remote::set_library(Some(Library {
            list: Arc::new(move || {
                let mut v: Vec<ClipEntry> = std::fs::read_dir(&c1).unwrap().flatten().map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "mp4"))
                    .map(|p| {
                        let stem = p.file_stem().unwrap().to_string_lossy().into_owned();
                        let title = match stem.splitn(4, '_').nth(3) { Some(rest) => format!("VALORANT · {}", rest.replace('_', " ")), None => stem };
                        let m = std::fs::metadata(&p).unwrap();
                        let date = m.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
                        let favorite = lock(&f1).contains(&p);
                        ClipEntry { id: ClipEntry::id_of(&p), title, game: "VALORANT".into(), date, size: m.len(),
                                    duration: crate::media::probe_duration(&ff1, &p), favorite, image: false, path: p }
                    })
                    .collect();
                v.sort_by(|a, b| b.date.cmp(&a.date));
                v
            }),
            thumb: Arc::new(move |_| Some(thumb.clone())),
            favorite: Arc::new(move |p, on| {
                let mut f = lock(&f2);
                f.retain(|x| x != p);
                if on {
                    f.push(p.to_path_buf());
                }
            }),
            small: Arc::new(move |p| crate::mobile::cached_in(&small_dir, p)),
            work: Arc::new(move |w| match w {
                remote::Work::Small(p) => crate::mobile::make_in(&small_dir2, &ff, "cpu", &p),
                remote::Work::Cut { path, start, end, upright, x } => {
                    let args: Vec<String> = ["-c:v", "libx264", "-preset", "veryfast", "-crf", "23"].iter().map(|s| s.to_string()).collect();
                    let dst = crate::exports::sibling(&path, if upright { "TikTok" } else { "kurz" }, "mp4");
                    if upright {
                        crate::exports::vertical(&ff, &args, &path, &dst, start, end, x, None)?;
                    } else {
                        crate::media::export_trim(&ff, &path, &dst, start, end, &args, None)?;
                    }
                    Ok(dst)
                }
                remote::Work::Montage(list) => {
                    let dst = list[0].with_file_name("VALORANT_2026-11-29_23-00-00_Montage.mp4");
                    std::fs::copy(&list[0], &dst).map_err(|e| e.to_string())?;
                    Ok(dst)
                }
                remote::Work::Recap => Err("Noch keine Session gespielt".into()),
            }),
            delete: Arc::new(|p| std::fs::remove_file(p).map_err(|e| e.to_string())),
            rename: Arc::new(|p, name| {
                let stem = p.file_stem().unwrap().to_string_lossy().into_owned();
                let front: Vec<&str> = stem.splitn(4, '_').take(3).collect();
                let t = p.with_file_name(format!("{}_{name}.mp4", front.join("_")));
                std::fs::rename(p, &t).map_err(|e| e.to_string())?;
                Ok(t)
            }),
        }));
        let pc: remote::StatusFn = Arc::new(|| remote::Status { recording: true, game: Some("VALORANT".into()), ..Default::default() });
        remote::start(&dir.join("token.txt"), "de", Arc::new(|a| Ok(format!("ok {}", a.name()))), pc).unwrap();
        let relay = match code.strip_suffix("#guest") {
            Some(base) => Relay::guest(base, &dir.join("relay-key.txt")).expect("guest"),
            None => Relay::parse(&code).expect("code"),
        };
        std::fs::write(dir.join("link.txt"), relay.link_base()).unwrap();
        let (_, token) = remote::local_link().unwrap();
        start(relay, &token, Arc::new(|| remote::local_link().map(|(a, _)| a)));
        for _ in 0..6000 {
            if dir.join("stop").exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let state = status().state;
        stop();
        remote::stop();
        assert_eq!(state, "online");
    }

    /// The read timeout counts from the connection on, not the one of the handshake (20 s): with
    /// that the control connection ended before the relay's first ping, every 20 s.
    #[test]
    fn read_timeout() {
        let relay = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = relay.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (c, _) = relay.accept().unwrap();
            let mut ws = tungstenite::accept(c).unwrap();
            let _ = ws.read(); // silent until the PC is gone
        });
        let r = Relay::parse(&format!("http://127.0.0.1:{port}#{}", "x".repeat(40))).unwrap();
        let (mut ws, _raw) = connect(&r, "/agent/control", Duration::from_secs(1), "").unwrap();
        let t = Instant::now();
        assert!(ws.read().is_err());
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    }

    /// Two PCs with one connection code: the server ends each connection as soon as it is there. The
    /// first tries come quickly, then less and less often. Stopping does not wait for the next one.
    #[test]
    fn pushed_out_again_and_again() {
        let relay = TcpListener::bind("127.0.0.77:0").unwrap();
        let addr = relay.local_addr().unwrap();
        let came: Arc<Mutex<Vec<Instant>>> = Arc::default();
        let c = came.clone();
        std::thread::spawn(move || {
            while let Ok((s, _)) = relay.accept() {
                lock(&c).push(Instant::now());
                if let Ok(mut ws) = tungstenite::accept(s) {
                    let _ = ws.close(None);
                    let _ = ws.read();
                }
            }
        });
        let r = Relay { base: format!("http://{addr}"), key: "x".repeat(40), guest: false };
        let ctl = Arc::new(Run::default());
        let c = ctl.clone();
        // (No tunnel's generation: the status of the others stays as it is.)
        let t = std::thread::spawn(move || run(u64::MAX, r, String::new(), Arc::new(|| None), c));
        std::thread::sleep(Duration::from_millis(5500));
        let n = lock(&came).len();
        assert!((2..=3).contains(&n), "tries after 0, 1 and 3 s, not every second: {n}");
        let asked = Instant::now();
        ctl.end();
        t.join().unwrap();
        assert!(asked.elapsed() < Duration::from_secs(1), "{:?}", asked.elapsed());
    }

    /// A relay that is away for a moment (here the proxy in front of it says 502, as while it
    /// restarts) is "connecting" at first, an error only after a few tries.
    #[test]
    fn short_outage_is_no_error() {
        let _one = lock(&ONE_TUNNEL);
        let relay = TcpListener::bind("127.0.0.77:0").unwrap();
        let addr = relay.local_addr().unwrap();
        let (came_tx, came) = mpsc::channel();
        let (go, go_rx) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            while let Ok((mut s, _)) = relay.accept() {
                let mut buf = Vec::new();
                let mut b = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(n) if n > 0 => buf.extend_from_slice(&b[..n]),
                        _ => break,
                    }
                }
                // The test looks at the status while this try waits for its answer.
                if came_tx.send(()).is_err() || go_rx.recv().is_err() {
                    return;
                }
                let _ = s.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n");
            }
        });
        let gen = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let connecting = Status { state: "connecting", error: None };
        *lock(&STATUS) = (gen, connecting.clone());
        let r = Relay { base: format!("http://{addr}"), key: "x".repeat(40), guest: false };
        let ctl = Arc::new(Run::default());
        let c = ctl.clone();
        let t = std::thread::spawn(move || run(gen, r, String::new(), Arc::new(|| None), c));
        for n in 1..=QUIET_TRIES + 1 {
            came.recv_timeout(Duration::from_secs(15)).expect("next try");
            assert_eq!(status(), connecting, "after {} failed tries", n - 1);
            go.send(()).unwrap();
        }
        let end = Instant::now() + Duration::from_secs(5);
        while status().state != "error" && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let s = status();
        assert!(s.state == "error" && s.error.as_deref().is_some_and(|e| e.starts_with(crate::i18n::t("relay_unreachable"))), "{s:?}");
        ctl.end();
        t.join().unwrap();
        *lock(&STATUS) = (GENERATION.fetch_add(1, Ordering::SeqCst) + 1, OFF);
    }

    /// Without the way back to the relay the local server is not asked: it would do what the phone,
    /// left without an answer, asks for again.
    #[test]
    fn no_way_back_no_request() {
        let local = TcpListener::bind("127.0.0.77:0").unwrap();
        local.set_nonblocking(true).unwrap();
        let relay = TcpListener::bind("127.0.0.77:0").unwrap();
        let addr = relay.local_addr().unwrap();
        // The relay does not wait for this answer any more (the phone gave up).
        std::thread::spawn(move || {
            let (c, _) = relay.accept().unwrap();
            let _ = tungstenite::accept_hdr(c, |_: &Request, _: Response| -> Result<Response, ErrorResponse> {
                let mut r = ErrorResponse::new(None);
                *r.status_mut() = tungstenite::http::StatusCode::NOT_FOUND;
                Err(r)
            });
        });
        let r = Relay { base: format!("http://{addr}"), key: "x".repeat(40), guest: false };
        let job = Job { id: "ab".into(), method: "POST".into(), path: "/tok/action/record".into(), range: None };
        assert!(answer(&r, Some(local.local_addr().unwrap()), &job).is_err());
        assert!(local.accept().is_err(), "the local server was asked");
    }

    #[test]
    fn wrong_key() {
        let relay = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = relay.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (c, _) = relay.accept().unwrap();
            let _ = tungstenite::accept_hdr(c, |_: &Request, _: Response| -> Result<Response, ErrorResponse> {
                let mut r = ErrorResponse::new(None);
                *r.status_mut() = tungstenite::http::StatusCode::NOT_FOUND;
                Err(r)
            });
        });
        let r = Relay::parse(&format!("http://127.0.0.1:{port}#{}", "x".repeat(40))).unwrap();
        let err = connect(&r, "/agent/control", Duration::from_secs(5), "").err().unwrap();
        assert_eq!(err, crate::i18n::t("relay_bad_code"));
    }
}

//! "Aufs Handy": a small web server in the home network that offers a few clips to a phone.
//!
//! The phone scans a QR code with a random address (128-bit token). Only the shared files
//! are reachable, nothing else on the PC. The server stops when the dialog in ClipTool closes,
//! or after 15 minutes without a request or a running download. Range requests are supported, which phones need to
//! play videos in the browser.

use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::i18n::t;

const IDLE: Duration = Duration::from_secs(15 * 60);
const MAX_CONNECTIONS: usize = 16;

pub struct Item {
    pub path: PathBuf,
    pub title: String,
    /// Preview picture for videos.
    pub poster: Option<PathBuf>,
}

#[derive(Serialize)]
pub struct ShareInfo {
    pub url: String,
    /// QR code of `url` as an SVG element.
    pub qr: String,
}

/// A running share.
struct Share {
    stop: AtomicBool,
    /// When a connection last began or ended, and how many there are now.
    used: Mutex<(Instant, usize)>,
    ended: Condvar,
}

impl Share {
    fn used(&self) -> MutexGuard<'_, (Instant, usize)> {
        self.used.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn end(&self) {
        let _g = self.used();
        self.stop.store(true, Ordering::SeqCst);
        self.ended.notify_all();
    }

    /// Waits until the share is stopped, or ends it when nobody used it for `idle`. A download that
    /// takes longer than that is use.
    fn wait(&self, idle: Duration) {
        let mut used = self.used();
        while !self.stop.load(Ordering::SeqCst) {
            let rest = if used.1 > 0 { idle } else { idle.saturating_sub(used.0.elapsed()) };
            if rest.is_zero() {
                log::info!("phone share: idle, stopping");
                self.stop.store(true, Ordering::SeqCst);
                break;
            }
            used = self.ended.wait_timeout(used, rest).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

static RUNNING: Mutex<Option<Arc<Share>>> = Mutex::new(None);

/// Stop the running share (if any).
pub fn stop() {
    if let Some(share) = RUNNING.lock().unwrap().take() {
        share.end();
        log::info!("phone share stopped");
    }
}

/// Ends an accept loop, which waits for connections without looking at anything else: `accept` is
/// its thread, whose stop flag is set already. Connects to it at `addr` until it has noticed, but
/// not longer than `within` (something on this PC may block even that). True if it has ended.
pub(crate) fn wake(addr: SocketAddr, accept: &JoinHandle<()>, within: Duration) -> bool {
    let end = Instant::now() + within;
    while !accept.is_finished() {
        let Some(left) = end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else { return false };
        let _ = TcpStream::connect_timeout(&addr, left.min(Duration::from_millis(250)));
        for _ in 0..20 {
            if accept.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    true
}

/// Address of this PC in the home network: the one Windows would use to reach the internet, unless that is
/// the address of a VPN (the phone cannot reach it): then that of the network card (Wi-Fi or cable).
/// (A UDP "connect" only picks the route, it sends nothing.)
pub(crate) fn lan_ip() -> Option<IpAddr> {
    let cards = card_ips();
    let route = route_ip();
    match route {
        Some(IpAddr::V4(ip)) if cards.is_empty() || cards.contains(&ip) => route,
        _ => cards.first().map(|ip| IpAddr::V4(*ip)).or(route),
    }
}

fn route_ip() -> Option<IpAddr> {
    for target in ["8.8.8.8:53", "192.168.0.1:9", "10.0.0.1:9", "172.16.0.1:9"] {
        let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else { continue };
        if sock.connect(target).is_err() {
            continue;
        }
        if let Ok(addr) = sock.local_addr() {
            let ip = addr.ip();
            if !ip.is_unspecified() && !ip.is_loopback() {
                return Some(ip);
            }
        }
    }
    None
}

/// Private IPv4 addresses of the network cards that are connected and have a gateway (Wi-Fi or cable, not a
/// VPN or a virtual machine's switch), the one Windows prefers first.
fn card_ips() -> Vec<std::net::Ipv4Addr> {
    use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
    const ETHERNET: u32 = 6;
    const WIFI: u32 = 71;
    const VIRTUAL: [&str; 10] = ["virtual", "vpn", "tap-", "tap ", "wireguard", "hyper-v", "vmware", "vethernet", "tunnel", "nord"];
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    let mut buf: Vec<u64> = Vec::new(); // (8-byte aligned)
    let mut ok = false;
    for _ in 0..3 {
        buf = vec![0u64; size as usize / 8 + 1];
        let r = unsafe {
            GetAdaptersAddresses(AF_INET.0 as u32, flags, None, Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH), &mut size)
        };
        if r == ERROR_SUCCESS.0 {
            ok = true;
            break;
        }
        if r != ERROR_BUFFER_OVERFLOW.0 {
            break;
        }
    }
    if !ok {
        return Vec::new();
    }
    let mut found: Vec<(u32, std::net::Ipv4Addr)> = Vec::new();
    let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !p.is_null() {
        let a = unsafe { &*p };
        p = a.Next;
        let name = unsafe { a.Description.to_string() }.unwrap_or_default().to_lowercase();
        if !(a.IfType == ETHERNET || a.IfType == WIFI) || a.OperStatus != IfOperStatusUp || a.FirstGatewayAddress.is_null()
            || VIRTUAL.iter().any(|v| name.contains(v))
        {
            continue;
        }
        let mut u = a.FirstUnicastAddress;
        while !u.is_null() {
            let ua = unsafe { &*u };
            u = ua.Next;
            let sa = ua.Address.lpSockaddr;
            if sa.is_null() || unsafe { (*sa).sa_family } != AF_INET {
                continue;
            }
            let b = unsafe { (*(sa as *const SOCKADDR_IN)).sin_addr.S_un.S_un_b };
            let ip = std::net::Ipv4Addr::new(b.s_b1, b.s_b2, b.s_b3, b.s_b4);
            if ip.is_private() {
                found.push((a.Ipv4Metric, ip));
            }
        }
    }
    found.sort_by_key(|f| f.0);
    found.into_iter().map(|f| f.1).collect()
}

pub(crate) fn token() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).map_err(|e| e.to_string())?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// The key in `file` (`valid` finds it in the text). None if there is no file or no key in it: only
/// then a new one may be made. A file that cannot be read right now (open in another program, disk
/// error) is an error after a few tries: a new key would change the phone's link for good.
pub(crate) fn read_key<T>(file: &std::path::Path, valid: impl Fn(&str) -> Option<T>) -> Result<Option<T>, String> {
    let mut tries = 0;
    loop {
        match std::fs::read(file) {
            Ok(b) => return Ok(valid(String::from_utf8_lossy(&b).trim())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) if tries < 10 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("{}: {e}", file.display())),
        }
    }
}

pub(crate) fn qr_svg(url: &str) -> Result<String, String> {
    use qrcode::render::svg;
    let code = qrcode::QrCode::new(url.as_bytes()).map_err(|e| e.to_string())?;
    let s = code
        .render::<svg::Color>()
        .min_dimensions(220, 220)
        .quiet_zone(true)
        .dark_color(svg::Color("#000000"))
        .light_color(svg::Color("#ffffff"))
        .build();
    Ok(s.find("<svg").map(|i| s[i..].to_string()).unwrap_or(s))
}

/// Start sharing `items` (stops an earlier share). Returns the address for the phone.
pub fn start(items: Vec<Item>) -> Result<ShareInfo, String> {
    stop();
    if items.is_empty() {
        return Err(t("phone_nothing").into());
    }
    // CLIPTOOL_PHONE_BIND=127.0.0.1 keeps the server on this PC (tests; no firewall prompt).
    let bind = crate::util::test_env("CLIPTOOL_PHONE_BIND");
    let host: IpAddr = match &bind {
        Some(ip) => ip.parse().map_err(|_| format!("CLIPTOOL_PHONE_BIND: {ip}"))?,
        None => lan_ip().ok_or_else(|| t("phone_no_network").to_string())?,
    };
    let listener = TcpListener::bind((bind.as_deref().unwrap_or("0.0.0.0"), 0)).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let token = token()?;
    let url = format!("http://{host}:{port}/{token}/");
    let qr = qr_svg(&url)?;
    log::info!("phone share: {} files on port {port}", items.len());
    *RUNNING.lock().unwrap() = Some(run(listener, token, items, IDLE)?);
    Ok(ShareInfo { url, qr })
}

/// Serves `items` until it is stopped or nobody used it for `idle`.
fn run(listener: TcpListener, token: String, items: Vec<Item>, idle: Duration) -> Result<Arc<Share>, String> {
    let mut local = listener.local_addr().map_err(|e| e.to_string())?;
    if local.ip().is_unspecified() {
        local.set_ip(Ipv4Addr::LOCALHOST.into());
    }
    let share = Arc::new(Share { stop: AtomicBool::new(false), used: Mutex::new((Instant::now(), 0)), ended: Condvar::new() });
    let (s, w) = (share.clone(), share.clone());
    let accept = std::thread::Builder::new()
        .name("phone-share".into())
        .spawn(move || serve(listener, token, Arc::new(items), s))
        .map_err(|e| e.to_string())?;
    let watch = std::thread::Builder::new().name("phone-share-end".into()).spawn(move || {
        w.wait(idle);
        wake(local, &accept, Duration::from_secs(2));
    });
    if let Err(e) = watch {
        share.end(); // (nobody would do it later)
        let _ = TcpStream::connect_timeout(&local, Duration::from_millis(250));
        return Err(e.to_string());
    }
    Ok(share)
}

fn serve(listener: TcpListener, token: String, items: Arc<Vec<Item>>, share: Arc<Share>) {
    let peers = Arc::new(Peers::default());
    let begun = |s: &Share| {
        let mut used = s.used();
        *used = (Instant::now(), used.1 + 1);
    };
    let ended = |s: &Share| {
        let mut used = s.used();
        *used = (Instant::now(), used.1 - 1);
    };
    loop {
        let next = listener.accept();
        if share.stop.load(Ordering::SeqCst) {
            break;
        }
        match next {
            Ok((stream, peer)) => {
                if !may_ask(peer.ip()) || share.used().1 >= MAX_CONNECTIONS {
                    continue; // dropped
                }
                let Some(place) = peers.take(peer.ip(), MAX_CONNECTIONS / 2) else { continue };
                begun(&share);
                let (token, items, s) = (token.clone(), items.clone(), share.clone());
                let spawned = std::thread::Builder::new().name("phone-share-conn".into()).spawn(move || {
                    let _place = place;
                    let end = stream.try_clone().ok();
                    let _ = handle(stream, &token, &items, &s.stop);
                    if let Some(st) = end {
                        finish(&st);
                    }
                    ended(&s);
                });
                if spawned.is_err() {
                    ended(&share);
                }
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

pub(crate) struct Request {
    pub(crate) method: String,
    pub(crate) path: String,
    /// What follows "?" in the address (still %-encoded).
    pub(crate) query: String,
    pub(crate) range: Option<String>,
    /// Through ClipTool's server, which somebody else runs (see tunnel.rs).
    pub(crate) away: bool,
}

/// The head of a request: at most this large, and all of it within this time.
const MAX_HEAD: usize = 16 * 1024;
const HEAD_TIME: Duration = Duration::from_secs(5);

pub(crate) fn read_request(stream: &TcpStream) -> Option<Request> {
    let end = Instant::now() + HEAD_TIME;
    let mut s = stream;
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    // Anyone in the home network can connect and send what they like (the token comes later).
    // (An empty line ends it; lines may also end with a plain line feed.)
    while !buf.windows(3).any(|w| w == b"\n\r\n") && !buf.windows(2).any(|w| w == b"\n\n") {
        if buf.len() > MAX_HEAD {
            return None;
        }
        let left = end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
        stream.set_read_timeout(Some(left)).ok()?;
        let n = s.read(&mut chunk).ok().filter(|n| *n > 0)?;
        buf.extend_from_slice(&chunk[..n]);
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.lines();
    let mut parts = lines.next()?.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?;
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target.to_string(), String::new()),
    };
    let (mut range, mut away) = (None, false);
    for (k, v) in lines.take_while(|l| !l.is_empty()).filter_map(|l| l.split_once(':')) {
        if k.trim().eq_ignore_ascii_case("range") {
            range = Some(v.trim().to_string());
        } else if k.trim().eq_ignore_ascii_case("x-cliptool-guest") {
            away = true;
        }
    }
    Some(Request { method, path, query, range, away })
}

/// Devices of the network this PC is in: private addresses, those of Tailscale and the like
/// (100.64/10), and any if the PC itself has a public address (campus networks).
fn may_ask(ip: IpAddr) -> bool {
    let local = crate::remote::is_local_client;
    let shared = |ip: IpAddr| match ip {
        IpAddr::V4(v4) => v4.octets()[0] == 100 && v4.octets()[1] & 0xc0 == 64,
        IpAddr::V6(v6) => v6.to_ipv4_mapped().is_some_and(|v4| v4.octets()[0] == 100 && v4.octets()[1] & 0xc0 == 64),
    };
    local(ip) || shared(ip) || lan_ip().is_some_and(|own| !local(own) && !shared(own))
}

/// Connections by address: one device must not take all the places.
#[derive(Default)]
pub(crate) struct Peers(Mutex<std::collections::HashMap<IpAddr, usize>>);

impl Peers {
    /// A place for `ip`, or None if it has enough of them. (Not counted: this PC, where the
    /// relay tunnel and its own limit are.)
    pub(crate) fn take(self: &Arc<Self>, ip: IpAddr, most: usize) -> Option<Place> {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let n = m.entry(ip).or_insert(0);
        if *n >= most && !ip.is_loopback() {
            return None;
        }
        *n += 1;
        Some(Place(self.clone(), ip))
    }
}

pub(crate) struct Place(Arc<Peers>, IpAddr);

impl Drop for Place {
    fn drop(&mut self) {
        let mut m = self.0 .0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = m.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.1);
            }
        }
    }
}

/// Byte range from a Range header: Ok(None) = whole file, Err = not satisfiable (416).
pub fn parse_range(header: Option<&str>, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = header.and_then(|h| h.trim().strip_prefix("bytes=")) else { return Ok(None) };
    let first = spec.split(',').next().unwrap_or("").trim();
    let Some((a, b)) = first.split_once('-') else { return Ok(None) };
    let (a, b) = (a.trim(), b.trim());
    if size == 0 {
        return Err(());
    }
    if a.is_empty() {
        // Last n bytes.
        let Ok(n) = b.parse::<u64>() else { return Ok(None) };
        if n == 0 {
            return Err(());
        }
        return Ok(Some((size - n.min(size), size - 1)));
    }
    let Ok(start) = a.parse::<u64>() else { return Ok(None) };
    let end = if b.is_empty() {
        size - 1
    } else {
        match b.parse::<u64>() {
            Ok(e) if e >= start => e.min(size - 1),
            _ => return Ok(None),
        }
    };
    if start >= size {
        return Err(());
    }
    Ok(Some((start, end)))
}

/// Ends a connection gently: nothing more to send, then read what the other side still sends
/// until it closes (at most a moment). Closing at once can make Windows reset the connection,
/// and the other side may then lose the end of the answer.
pub(crate) fn finish(stream: &TcpStream) {
    let _ = stream.shutdown(Shutdown::Write);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
    let until = Instant::now() + Duration::from_secs(2);
    let mut buf = [0u8; 2048];
    let mut s = stream;
    while Instant::now() < until {
        match s.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

pub(crate) fn respond(stream: &mut TcpStream, status: &str, headers: &[(&str, String)], body: &[u8], head: bool) -> std::io::Result<()> {
    let mut out = format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    // (Not two of them: browsers take the stricter one.)
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("cache-control")) {
        out += "Cache-Control: no-store\r\n";
    }
    for (k, v) in headers {
        out += &format!("{k}: {v}\r\n");
    }
    out += "\r\n";
    stream.write_all(out.as_bytes())?;
    if !head {
        stream.write_all(body)?;
    }
    stream.flush()
}

fn content_type(p: &std::path::Path) -> &'static str {
    match p.extension().map(|e| e.to_string_lossy().to_lowercase()).as_deref() {
        Some("mp4") => "video/mp4",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        _ => "application/octet-stream",
    }
}

/// `attachment; filename="..."; filename*=UTF-8''...` for any file name.
pub fn disposition(name: &str) -> String {
    let ascii: String = name.chars().map(|c| if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' { c } else { '_' }).collect();
    let encoded: String = name
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect();
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

pub(crate) fn send_file(stream: &mut TcpStream, path: &std::path::Path, req: &Request, download: bool, stop: &AtomicBool)
             -> std::io::Result<()> {
    let Ok(mut file) = std::fs::File::open(path) else {
        return respond(stream, "404 Not Found", &[], b"", req.method == "HEAD");
    };
    let size = file.metadata()?.len();
    let head = req.method == "HEAD";
    let (status, start, end) = match parse_range(req.range.as_deref(), size) {
        Ok(Some((a, b))) => ("206 Partial Content", a, b),
        Ok(None) => ("200 OK", 0, size.saturating_sub(1)),
        Err(()) => {
            return respond(stream, "416 Range Not Satisfiable", &[("Content-Range", format!("bytes */{size}"))], b"", head);
        }
    };
    let len = if size == 0 { 0 } else { end - start + 1 };
    let mut out = format!(
        "HTTP/1.1 {status}\r\nConnection: close\r\nCache-Control: no-store\r\nAccept-Ranges: bytes\r\nContent-Type: {}\r\nContent-Length: {len}\r\n",
        content_type(path)
    );
    if status.starts_with("206") {
        out += &format!("Content-Range: bytes {start}-{end}/{size}\r\n");
    }
    if download {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        out += &format!("Content-Disposition: {}\r\n", disposition(&name));
    }
    out += "\r\n";
    stream.write_all(out.as_bytes())?;
    if head || len == 0 {
        return stream.flush();
    }
    file.seek(SeekFrom::Start(start))?;
    let mut left = len;
    let mut buf = vec![0u8; 256 * 1024];
    while left > 0 {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let chunk = left.min(buf.len() as u64) as usize;
        let n = file.read(&mut buf[..chunk])?;
        if n == 0 {
            break;
        }
        stream.write_all(&buf[..n])?;
        left -= n as u64;
    }
    stream.flush()
}

pub(crate) fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn size_text(b: u64) -> String {
    if b >= 1_000_000_000 {
        format!("{:.1} GB", b as f64 / 1e9)
    } else if b >= 1_000_000 {
        format!("{} MB", (b as f64 / 1e6).round())
    } else {
        format!("{} KB", (b as f64 / 1e3).round())
    }
}

fn page(items: &[Item]) -> String {
    let mut list = String::new();
    for (i, it) in items.iter().enumerate() {
        let size = it.path.metadata().map(|m| m.len()).unwrap_or(0);
        let name = it.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let media = if content_type(&it.path).starts_with("video") {
            let poster = if it.poster.is_some() { format!(" poster=\"p/{i}\"") } else { String::new() };
            format!("<video controls playsinline preload=\"metadata\"{poster} src=\"v/{i}\"></video>")
        } else {
            format!("<img src=\"v/{i}\" alt=\"\">")
        };
        list += &format!(
            "<section><h2>{}</h2><div class=\"meta\">{}</div>{media}<a class=\"btn\" href=\"d/{i}\" download=\"{}\">{}</a></section>",
            esc(&it.title),
            size_text(size),
            esc(&name),
            esc(t("phone_save"))
        );
    }
    format!(
        "<!doctype html><html lang=\"{lang}\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>ClipTool</title><style>\
         body{{margin:0;background:#111113;color:#ededef;font:16px/1.5 system-ui,-apple-system,\"Segoe UI\",sans-serif}}\
         main{{max-width:720px;margin:0 auto;padding:18px 16px 40px}}h1{{font-size:20px;margin:4px 0 2px}}\
         .hint{{color:#a0a0a8;font-size:14px;margin:0 0 18px}}section{{margin:0 0 26px}}\
         h2{{font-size:15px;font-weight:600;margin:0;overflow-wrap:anywhere}}.meta{{color:#6b6b74;font-size:13px;margin:0 0 8px}}\
         video,img{{display:block;width:100%;border-radius:10px;background:#000}}\
         .btn{{display:block;margin-top:10px;padding:12px;border-radius:10px;background:#ef5a5f;color:#fff;\
         text-align:center;font-weight:600;text-decoration:none}}</style></head><body><main>\
         <h1>{title}</h1><p class=\"hint\">{hint}</p>{list}</main></body></html>",
        lang = crate::i18n::current(),
        title = esc(t("phone_page_title")),
        hint = esc(t("phone_page_hint")),
    )
}

fn handle(mut stream: TcpStream, token: &str, items: &[Item], stop: &AtomicBool) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(15)))?;
    stream.set_write_timeout(Some(Duration::from_secs(60)))?;
    let Some(req) = read_request(&stream) else { return Ok(()) };
    let head = req.method == "HEAD";
    if req.method != "GET" && !head {
        return respond(&mut stream, "405 Method Not Allowed", &[("Allow", "GET, HEAD".into())], b"", false);
    }
    let base = format!("/{token}");
    if req.path == base {
        return respond(&mut stream, "301 Moved Permanently", &[("Location", format!("{base}/"))], b"", head);
    }
    let Some(rest) = req.path.strip_prefix(&format!("{base}/")) else {
        return respond(&mut stream, "404 Not Found", &[], b"", head);
    };
    if rest.is_empty() {
        let body = page(items);
        return respond(&mut stream, "200 OK", &[("Content-Type", "text/html; charset=utf-8".into())], body.as_bytes(), head);
    }
    let item = rest.split_once('/').and_then(|(kind, i)| Some((kind, items.get(i.parse::<usize>().ok()?)?)));
    match item {
        Some(("v", it)) => send_file(&mut stream, &it.path, &req, false, stop),
        Some(("d", it)) => send_file(&mut stream, &it.path, &req, true, stop),
        Some(("p", Item { poster: Some(p), .. })) => send_file(&mut stream, p, &req, false, stop),
        _ => respond(&mut stream, "404 Not Found", &[], b"", head),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(parts: Vec<Vec<u8>>, pause: Duration) -> (Option<Request>, Duration) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut s = TcpStream::connect(addr).unwrap();
            for p in parts {
                if s.write_all(&p).is_err() {
                    return;
                }
                std::thread::sleep(pause);
            }
            let _ = s.read(&mut [0u8; 64]);
        });
        let t = Instant::now();
        let r = read_request(&l.accept().unwrap().0);
        (r, t.elapsed())
    }

    #[test]
    fn requests_have_limits() {
        let none = Duration::ZERO;
        let r = ask(vec![b"GET /tok/x?a=1 HTTP/1.1\r\nHost: h\r\nRANGE: bytes=0-1\r\n\r\n".to_vec()], none).0.unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str(), r.query.as_str(), r.range.as_deref(), r.away), ("GET", "/tok/x", "a=1", Some("bytes=0-1"), false));
        assert!(ask(vec![b"POST /t/ HTTP/1.1\r\nX-ClipTool-Guest: 1\r\n\r\n".to_vec()], none).0.unwrap().away);
        let r = ask(vec![b"GET /tok/ HTTP/1.1\nHost: h\nRange: bytes=5-\n\nrest".to_vec()], none).0.unwrap();
        assert_eq!((r.path.as_str(), r.range.as_deref()), ("/tok/", Some("bytes=5-")));
        // In pieces.
        let whole = b"GET /tok/ HTTP/1.1\r\nHost: h\r\n\r\n";
        assert_eq!(ask(whole.chunks(7).map(|c| c.to_vec()).collect(), Duration::from_millis(5)).0.unwrap().path, "/tok/");
        // Endless line, endless headers: refused before they fill the memory.
        assert!(ask(vec![vec![b'A'; 1 << 20]], none).0.is_none());
        assert!(ask(vec![b"GET / HTTP/1.1\r\n".to_vec(), b"X: y\r\n".repeat(100_000)], none).0.is_none());
        // One byte now and then: over after the time for a request.
        let (r, took) = ask(vec![b"G".to_vec(); 100], Duration::from_millis(150));
        assert!(r.is_none() && took < Duration::from_secs(8), "{took:?}");
    }

    #[test]
    fn who_may_ask() {
        for ok in ["192.168.1.5", "10.0.0.1", "172.16.3.4", "127.0.0.1", "100.64.0.1", "100.101.102.103", "fe80::1", "fd00::1", "::ffff:100.64.1.1"] {
            assert!(may_ask(ok.parse().unwrap()), "{ok}");
        }
        // (On a PC with a private address, like this one.)
        if lan_ip().is_some_and(crate::remote::is_local_client) {
            for bad in ["8.8.8.8", "100.63.0.1", "100.128.0.1", "2001:db8::1", "172.32.0.1"] {
                assert!(!may_ask(bad.parse().unwrap()), "{bad}");
            }
        }
    }

    #[test]
    fn one_device_does_not_take_all_places() {
        let p = Arc::new(Peers::default());
        let (a, b): (IpAddr, IpAddr) = ("192.168.1.5".parse().unwrap(), "192.168.1.6".parse().unwrap());
        let mut held: Vec<_> = (0..4).map(|_| p.take(a, 4).expect("a place")).collect();
        assert!(p.take(a, 4).is_none() && p.take(b, 4).is_some());
        held.pop();
        assert!(p.take(a, 4).is_some());
        drop(held);
        assert!(p.0.lock().unwrap().is_empty());
        let here: Vec<_> = (0..20).map(|_| p.take("127.0.0.1".parse().unwrap(), 4)).collect();
        assert!(here.iter().all(|x| x.is_some()));
    }

    /// Not before nobody loads anything any more, and then by itself. Stopped, it is gone at once.
    #[test]
    fn idle_share_ends_but_not_during_a_download() {
        let start = |idle| {
            let l = TcpListener::bind("127.0.0.77:0").unwrap();
            let addr = l.local_addr().unwrap();
            (run(l, "tok".into(), Vec::new(), idle).unwrap(), addr)
        };
        let gone = |addr: &SocketAddr| TcpStream::connect_timeout(addr, Duration::from_millis(300)).is_err();
        let (share, addr) = start(Duration::from_millis(500));
        let mut slow = TcpStream::connect(addr).unwrap();
        slow.write_all(b"GET /tok/ HTTP/1.1\r\n").unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!share.stop.load(Ordering::SeqCst), "a connection is open");
        slow.write_all(b"\r\n").unwrap();
        let mut text = String::new();
        let _ = slow.read_to_string(&mut text);
        assert!(text.starts_with("HTTP/1.1 200"), "{text}");
        drop(slow);
        std::thread::sleep(Duration::from_millis(1500));
        assert!(share.stop.load(Ordering::SeqCst) && gone(&addr), "idle");

        let (share, addr) = start(IDLE);
        assert!(!gone(&addr));
        share.end();
        std::thread::sleep(Duration::from_millis(600));
        assert!(gone(&addr), "stopped");
    }

    #[test]
    fn a_key_that_cannot_be_read_is_not_a_missing_one() {
        use std::os::windows::fs::OpenOptionsExt;
        let file = std::env::temp_dir().join(format!("cliptool-key-{}.txt", std::process::id()));
        let read = || read_key(&file, |s| (s.len() == 4).then(|| s.to_string()));
        let _ = std::fs::remove_file(&file);
        assert_eq!(read(), Ok(None));
        std::fs::write(&file, "abcd\r\n").unwrap();
        assert_eq!(read(), Ok(Some("abcd".into())));
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
        assert!(read().is_err());
        // Free again after a moment: read.
        let t = std::thread::spawn({ let file = file.clone(); move || read_key(&file, |s| Some(s.len())) });
        std::thread::sleep(Duration::from_millis(120));
        drop(held);
        assert_eq!(t.join().unwrap(), Ok(Some(4)));
        // Something else in it: no key.
        for bad in [&b""[..], &[0u8; 64], b"\xff\xfe", b"nonsense"] {
            std::fs::write(&file, bad).unwrap();
            assert_eq!(read(), Ok(None), "{bad:?}");
        }
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn one_cache_control() {
        let answer = |headers: &[(&str, String)]| {
            let l = TcpListener::bind("127.0.0.77:0").unwrap();
            let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
            let mut s = l.accept().unwrap().0;
            respond(&mut s, "200 OK", headers, b"x", false).unwrap();
            drop(s);
            let mut text = String::new();
            c.read_to_string(&mut text).unwrap();
            text.lines().filter(|l| l.to_lowercase().starts_with("cache-control:")).map(|l| l.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(answer(&[]), ["Cache-Control: no-store"]);
        assert_eq!(answer(&[("Cache-Control", "private, max-age=86400".into())]), ["Cache-Control: private, max-age=86400"]);
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range(None, 100), Ok(None));
        assert_eq!(parse_range(Some("bytes=0-"), 100), Ok(Some((0, 99))));
        assert_eq!(parse_range(Some("bytes=10-19"), 100), Ok(Some((10, 19))));
        assert_eq!(parse_range(Some("bytes=90-500"), 100), Ok(Some((90, 99))));
        assert_eq!(parse_range(Some("bytes=-10"), 100), Ok(Some((90, 99))));
        assert_eq!(parse_range(Some("bytes=-500"), 100), Ok(Some((0, 99))));
        assert_eq!(parse_range(Some("bytes=0-1, 5-6"), 100), Ok(Some((0, 1))));
        assert_eq!(parse_range(Some("bytes=100-"), 100), Err(()));
        assert_eq!(parse_range(Some("bytes=5-2"), 100), Ok(None));
        assert_eq!(parse_range(Some("items=0-1"), 100), Ok(None));
    }

    #[test]
    fn download_names() {
        assert_eq!(disposition("Ace Clip.mp4"), "attachment; filename=\"Ace Clip.mp4\"; filename*=UTF-8''Ace%20Clip.mp4");
        assert!(disposition("Größe\".mp4").starts_with("attachment; filename=\"Gr__e_.mp4\"; filename*=UTF-8''Gr%C3%B6%C3%9Fe%22.mp4"));
    }
}

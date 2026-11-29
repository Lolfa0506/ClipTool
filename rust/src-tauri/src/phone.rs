//! "Aufs Handy": a small web server in the home network that offers a few clips to a phone.
//!
//! The phone scans a QR code with a random address (128-bit token). Only the shared files
//! are reachable, nothing else on the PC. The server stops when the dialog in ClipTool closes,
//! or after 15 minutes without a request. Range requests are supported, which phones need to
//! play videos in the browser.

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Shutdown, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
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

static RUNNING: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// Stop the running share (if any).
pub fn stop() {
    if let Some(flag) = RUNNING.lock().unwrap().take() {
        flag.store(true, Ordering::SeqCst);
        log::info!("phone share stopped");
    }
}

/// Address of this PC in the home network: the one Windows would use to reach the internet.
/// (A UDP "connect" only picks the route, it sends nothing.)
pub(crate) fn lan_ip() -> Option<IpAddr> {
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

pub(crate) fn token() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).map_err(|e| e.to_string())?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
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
    let bind = std::env::var("CLIPTOOL_PHONE_BIND").ok().filter(|s| !s.is_empty());
    let host: IpAddr = match &bind {
        Some(ip) => ip.parse().map_err(|_| format!("CLIPTOOL_PHONE_BIND: {ip}"))?,
        None => lan_ip().ok_or_else(|| t("phone_no_network").to_string())?,
    };
    let listener = TcpListener::bind((bind.as_deref().unwrap_or("0.0.0.0"), 0)).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let token = token()?;
    let url = format!("http://{host}:{port}/{token}/");
    let qr = qr_svg(&url)?;
    let flag = Arc::new(AtomicBool::new(false));
    *RUNNING.lock().unwrap() = Some(flag.clone());
    log::info!("phone share: {} files on port {port}", items.len());
    let items = Arc::new(items);
    std::thread::spawn(move || serve(listener, token, items, flag));
    Ok(ShareInfo { url, qr })
}

fn serve(listener: TcpListener, token: String, items: Arc<Vec<Item>>, stop: Arc<AtomicBool>) {
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    let last = Arc::new(Mutex::new(Instant::now()));
    let active = Arc::new(AtomicUsize::new(0));
    while !stop.load(Ordering::SeqCst) {
        if last.lock().unwrap().elapsed() > IDLE {
            log::info!("phone share: idle, stopping");
            stop.store(true, Ordering::SeqCst);
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                if active.load(Ordering::SeqCst) >= MAX_CONNECTIONS || stream.set_nonblocking(false).is_err() {
                    continue; // dropped
                }
                *last.lock().unwrap() = Instant::now();
                active.fetch_add(1, Ordering::SeqCst);
                let (token, items, stop, active) = (token.clone(), items.clone(), stop.clone(), active.clone());
                std::thread::spawn(move || {
                    let end = stream.try_clone().ok();
                    let _ = handle(stream, &token, &items, &stop);
                    if let Some(s) = end {
                        finish(&s);
                    }
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

pub(crate) struct Request {
    pub(crate) method: String,
    pub(crate) path: String,
    /// What follows "?" in the address (still %-encoded).
    pub(crate) query: String,
    range: Option<String>,
}

pub(crate) fn read_request(stream: &TcpStream) -> Option<Request> {
    let mut r = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?;
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target.to_string(), String::new()),
    };
    let mut range = None;
    let mut total = line.len();
    loop {
        let mut h = String::new();
        let n = r.read_line(&mut h).ok()?;
        total += n;
        if n == 0 || h.trim().is_empty() || total > 16 * 1024 {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.trim().eq_ignore_ascii_case("range") {
                range = Some(v.trim().to_string());
            }
        }
    }
    Some(Request { method, path, query, range })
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
    let mut out = format!("HTTP/1.1 {status}\r\nConnection: close\r\nCache-Control: no-store\r\nContent-Length: {}\r\n", body.len());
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

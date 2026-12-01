//! Overlays in the live stream: the Twitch chat, alerts (new subs, gifted subs, raids, bits)
//! and a text of your own. Clips stay clean, only the stream shows them.
//!
//! The chat is read anonymously over Twitch's IRC interface (read only, no login). What the
//! overlays show is written to small text files that ffmpeg's `drawtext` reads again every few
//! frames (`reload`), so the picture changes without restarting the encoder. Follows are not
//! in the chat; they would need a Twitch developer app.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::{self, Config};

/// Chat lines shown at once, characters per line, and how long a message stays.
const LINES: usize = 7;
const WIDTH: usize = 44;
const KEEP: Duration = Duration::from_secs(90);
const ALERT_FOR: Duration = Duration::from_secs(8);
/// ffmpeg reads the text files again after this many frames (a quarter of a second at 60 FPS), and
/// the chat's file is not written more often than that.
const RELOAD: u32 = 15;
const WRITE_EVERY: Duration = Duration::from_millis(250);
/// Waiting before the chat is connected again: longer each time, but short again after a
/// connection that held for a while.
const FIRST_WAIT: Duration = Duration::from_secs(2);
const LAST_WAIT: Duration = Duration::from_secs(60);
const STEADY: Duration = Duration::from_secs(60);

/// Folder with the overlay files; ffmpeg runs in it, so its filter needs no paths.
pub fn dir() -> PathBuf {
    config::local_dir().join("overlay")
}

/// Any overlay on? (Chat and alerts need a Twitch channel.)
pub fn wanted(cfg: &Config) -> bool {
    let twitch = cfg.stream_service == "twitch" && valid_channel(&cfg.twitch_channel);
    (twitch && (cfg.overlay_chat || cfg.overlay_alerts)) || !cfg.overlay_text.trim().is_empty()
}

pub fn valid_channel(c: &str) -> bool {
    let c = c.trim();
    (3..=25).contains(&c.len()) && c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// Write the files (empty chat and alert) and the font; ffmpeg needs them before it starts.
pub fn prepare(cfg: &Config) -> Result<(), String> {
    let d = dir();
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let fonts = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("Fonts");
    if !d.join("font.ttf").is_file() {
        let copied = ["segoeuib.ttf", "arialbd.ttf", "arial.ttf"].iter().any(|n| std::fs::copy(fonts.join(n), d.join("font.ttf")).is_ok());
        if !copied {
            return Err("no font".into());
        }
    }
    put(&d.join("chat.txt"), " ")?;
    put(&d.join("alert.txt"), " ")?;
    let text: String = cfg.overlay_text.replace('\r', "").trim().chars().take(120).collect();
    put(&d.join("text.txt"), if text.is_empty() { " " } else { &text })?;
    Ok(())
}

/// Replace a text file in one step. ffmpeg may have it open for a moment (it reads it again and
/// again), then the rename fails and is tried again.
fn put(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text.as_bytes()).map_err(|e| e.to_string())?;
    for _ in 0..50 {
        if std::fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = std::fs::remove_file(&tmp);
    Err(format!("could not write {}", path.display()))
}

/// The `drawtext` filters for a stream picture of `w` x `h` (None if no overlay is on).
/// `pos`: corner of the chat, "bl", "br", "tl" or "tr".
pub fn filter(cfg: &Config, w: u32, h: u32) -> Option<String> {
    if !wanted(cfg) {
        return None;
    }
    let h = h as f64;
    let margin = (h * 0.03).round();
    let style = |size: f64| {
        let size = size.round().max(8.0);
        format!("fontfile=font.ttf:expansion=none:reload={RELOAD}:fontsize={size}:fontcolor=white:borderw={b}:bordercolor=black@0.85:\
                 shadowcolor=black@0.5:shadowx=0:shadowy={b}:line_spacing={ls}", b = (size * 0.08).round().max(1.0), ls = (size * 0.25).round())
    };
    let twitch = cfg.stream_service == "twitch" && valid_channel(&cfg.twitch_channel);
    let mut parts = Vec::new();
    if twitch && cfg.overlay_chat {
        let (x, y) = match cfg.overlay_chat_pos.as_str() {
            "br" => (format!("w-text_w-{margin}"), format!("h-text_h-{}", (h * 0.10).round())),
            "tl" => (format!("{margin}"), format!("{}", (h * 0.12).round())),
            "tr" => (format!("w-text_w-{margin}"), format!("{}", (h * 0.12).round())),
            _ => (format!("{margin}"), format!("h-text_h-{}", (h * 0.10).round())),
        };
        parts.push(format!("drawtext=textfile=chat.txt:{}:x={x}:y={y}", style(h * 0.026)));
    }
    if twitch && cfg.overlay_alerts {
        parts.push(format!("drawtext=textfile=alert.txt:{}:fontcolor=0xffd84d:x=(w-text_w)/2:y={}", style(h * 0.05), (h * 0.08).round()));
    }
    if !cfg.overlay_text.trim().is_empty() {
        let y = if cfg.overlay_chat_pos == "br" && twitch && cfg.overlay_chat { format!("{margin}") } else { format!("h-text_h-{margin}") };
        parts.push(format!("drawtext=textfile=text.txt:{}:x=w-text_w-{margin}:y={y}", style(h * 0.03)));
    }
    let _ = w;
    (!parts.is_empty()).then(|| parts.join(","))
}

// ------------------------------------------------------------------ chat
/// One parsed line from Twitch's chat server.
#[derive(Debug, PartialEq)]
pub enum Event {
    Message { name: String, text: String, bits: u32 },
    Notice { kind: String, name: String, months: u32, count: u32, recipient: String },
    Ping(String),
    Other,
}

fn unescape_tag(v: &str) -> String {
    let mut out = String::new();
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('s') => out.push(' '),
                Some(':') => out.push(';'),
                Some('\\') => out.push('\\'),
                Some('r') | Some('n') => {}
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn parse(line: &str) -> Event {
    let line = line.trim_end_matches(['\r', '\n']);
    if let Some(rest) = line.strip_prefix("PING ") {
        return Event::Ping(rest.to_string());
    }
    let (tags, rest) = match line.strip_prefix('@') {
        Some(t) => t.split_once(' ').unwrap_or((t, "")),
        None => ("", line),
    };
    let tag = |k: &str| {
        tags.split(';').find_map(|kv| kv.split_once('=').filter(|(key, _)| *key == k).map(|(_, v)| unescape_tag(v))).unwrap_or_default()
    };
    // ":nick!user@host COMMAND #channel :text"
    let rest = rest.strip_prefix(':').unwrap_or(rest);
    let (prefix, rest) = rest.split_once(' ').unwrap_or((rest, ""));
    let (command, rest) = rest.split_once(' ').unwrap_or((rest, ""));
    let text = rest.split_once(" :").map(|(_, t)| t).unwrap_or("").to_string();
    let login = prefix.split('!').next().unwrap_or("").to_string();
    let name = { let d = tag("display-name"); if d.trim().is_empty() { login } else { d } };
    match command {
        "PRIVMSG" => Event::Message { name, text, bits: tag("bits").parse().unwrap_or(0) },
        "USERNOTICE" => Event::Notice {
            kind: tag("msg-id"),
            name,
            months: tag("msg-param-cumulative-months").parse().unwrap_or(0),
            count: tag("msg-param-viewerCount").parse().or_else(|_| tag("msg-param-mass-gift-count").parse()).unwrap_or(0),
            recipient: tag("msg-param-recipient-display-name"),
        },
        _ => Event::Other,
    }
}

/// Alert text for a notice or cheer (None: not worth an alert).
pub fn alert(ev: &Event, de: bool) -> Option<String> {
    match ev {
        Event::Message { name, bits, .. } if *bits > 0 => Some(if de { format!("{name}: {bits} Bits!") } else { format!("{name}: {bits} bits!") }),
        Event::Notice { kind, name, months, count, recipient } => match kind.as_str() {
            "sub" => Some(if de { format!("Neues Abo: {name}") } else { format!("New sub: {name}") }),
            "resub" => Some(if de { format!("{name}: {months} Monate Abo") } else { format!("{name}: {months} months subscribed") }),
            "subgift" => Some(if de { format!("{name} verschenkt ein Abo an {recipient}") } else { format!("{name} gifted a sub to {recipient}") }),
            "submysterygift" => Some(if de { format!("{name} verschenkt {count} Abos") } else { format!("{name} gifted {count} subs") }),
            "raid" => Some(if de { format!("Raid: {name} mit {count} Zuschauern") } else { format!("Raid: {name} with {count} viewers") }),
            _ => None,
        },
        _ => None,
    }
}

/// Chat messages for the overlay: name and text, wrapped, newest at the bottom.
#[derive(Default)]
pub struct ChatBox {
    lines: Vec<(Instant, String)>,
}

impl ChatBox {
    pub fn push(&mut self, name: &str, text: &str, now: Instant) {
        // No control characters; emojis and other symbols the font lacks would show as boxes.
        let clean = |s: &str| s.chars().filter(|c| !c.is_control() && (*c as u32) < 0x2000).collect::<String>();
        let full = format!("{}: {}", clean(name).trim(), clean(text).trim());
        let mut line = String::new();
        let mut wrapped = Vec::new();
        for word in full.split_whitespace() {
            let word: String = word.chars().take(WIDTH).collect();
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > WIDTH {
                wrapped.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(&word);
        }
        if !line.is_empty() {
            wrapped.push(line);
        }
        // Long messages: the first three lines.
        if wrapped.len() > 3 {
            wrapped.truncate(3);
            wrapped[2].push('…');
        }
        for l in wrapped {
            self.lines.push((now, l));
        }
        self.trim(now);
    }

    fn trim(&mut self, now: Instant) {
        self.lines.retain(|(t, _)| now.duration_since(*t) < KEEP);
        let n = self.lines.len();
        if n > LINES {
            self.lines.drain(..n - LINES);
        }
    }

    pub fn text(&mut self, now: Instant) -> String {
        self.trim(now);
        let t = self.lines.iter().map(|(_, l)| l.as_str()).collect::<Vec<_>>().join("\n");
        if t.is_empty() { " ".into() } else { t }
    }
}

/// What the overlays show. It stays when the connection is lost: the text files would keep what
/// they show just then, and nobody would take it away.
#[derive(Default)]
struct Board {
    chat: ChatBox,
    /// Alerts waiting for their turn, and until when the one on screen stays.
    alerts: Vec<String>,
    alert_until: Option<Instant>,
    /// What chat.txt has, and since when ("": as `prepare` left it).
    shown: String,
    written: Option<Instant>,
}

impl Board {
    /// Writes to the files in `d` what has changed. The chat only now and then, so this has to be
    /// called again and again: the last state gets there as well.
    fn show(&mut self, d: &Path, now: Instant) {
        if self.alert_until.map_or(true, |t| now >= t) {
            if let Some(a) = (!self.alerts.is_empty()).then(|| self.alerts.remove(0)) {
                let _ = put(&d.join("alert.txt"), &a);
                self.alert_until = Some(now + ALERT_FOR);
            } else if self.alert_until.is_some() {
                let _ = put(&d.join("alert.txt"), " ");
                self.alert_until = None;
            }
        }
        if self.written.is_some_and(|t| now.saturating_duration_since(t) < WRITE_EVERY) {
            return;
        }
        // New messages, and old ones leaving even when nobody writes.
        let t = self.chat.text(now);
        if t.trim() != self.shown.trim() {
            self.written = Some(now);
            if put(&d.join("chat.txt"), &t).is_ok() {
                self.shown = t;
            }
        }
    }
}

/// How long to wait after a connection that lasted `lasted` (`wait`: how long it was the last time).
fn next_wait(wait: Duration, lasted: Duration) -> Duration {
    if lasted >= STEADY { FIRST_WAIT } else { (wait * 2).min(LAST_WAIT) }
}

static RUN: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// Read the chat of `channel` into the overlay files while `active()` holds (the stream runs).
pub fn start(cfg: &Config, active: Arc<dyn Fn() -> bool + Send + Sync>) {
    stop();
    let twitch = cfg.stream_service == "twitch" && valid_channel(&cfg.twitch_channel);
    if !twitch || !(cfg.overlay_chat || cfg.overlay_alerts) {
        return;
    }
    let run = Arc::new(AtomicBool::new(true));
    *RUN.lock().unwrap() = Some(run.clone());
    let channel = cfg.twitch_channel.trim().to_lowercase();
    let (show_chat, show_alerts) = (cfg.overlay_chat, cfg.overlay_alerts);
    let de = crate::i18n::current() == "de";
    std::thread::Builder::new()
        .name("twitch-chat".into())
        .spawn(move || {
            let mut wait = FIRST_WAIT;
            let mut board = Board::default();
            while run.load(Ordering::SeqCst) && active() {
                let since = Instant::now();
                match read_chat(&channel, show_chat, show_alerts, de, &run, &*active, &mut board) {
                    Ok(()) => wait = FIRST_WAIT,
                    Err(e) => {
                        log::warn!("twitch chat: {e}");
                        wait = next_wait(wait, since.elapsed());
                    }
                }
                let until = Instant::now() + wait;
                while Instant::now() < until && run.load(Ordering::SeqCst) && active() {
                    board.show(&dir(), Instant::now());
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            let _ = put(&dir().join("chat.txt"), " ");
            let _ = put(&dir().join("alert.txt"), " ");
            log::info!("twitch chat stopped");
        })
        .ok();
}

pub fn stop() {
    if let Some(r) = RUN.lock().unwrap().take() {
        r.store(false, Ordering::SeqCst);
    }
}

/// Longest line of the chat server (Twitch's are below 9 KB), and alerts waiting for their turn.
const MAX_LINE: usize = 16 * 1024;
const MAX_ALERTS: usize = 20;

trait Wire: std::io::Read + Write {}
impl<T: std::io::Read + Write> Wire for T {}

/// Encrypted, so nobody on the way (open Wi-Fi) can put texts into the stream.
fn connect() -> Result<Box<dyn Wire>, String> {
    let test = crate::util::test_env("CLIPTOOL_CHAT_SERVER");
    let host = test.clone().unwrap_or_else(|| format!("{SERVER}:6697"));
    let addr = std::net::ToSocketAddrs::to_socket_addrs(&host).map_err(|e| e.to_string())?.next().ok_or("no address")?;
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(10)).map_err(|e| e.to_string())?;
    let short = Some(Duration::from_millis(500));
    if test.is_some() {
        tcp.set_read_timeout(short).map_err(|e| e.to_string())?;
        return Ok(Box::new(tcp));
    }
    tcp.set_read_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
    let tls = native_tls::TlsConnector::new().map_err(|e| e.to_string())?.connect(SERVER, tcp).map_err(|e| e.to_string())?;
    // On the stream that is read: on Windows a timeout set on a clone changes nothing.
    tls.get_ref().set_read_timeout(short).map_err(|e| e.to_string())?;
    Ok(Box::new(tls))
}

const SERVER: &str = "irc.chat.twitch.tv";

/// Adds what is there of a line; Some(true): the line is complete. None: the connection is closed.
fn read_part(reader: &mut impl BufRead, line: &mut Vec<u8>) -> std::io::Result<Option<bool>> {
    let buf = reader.fill_buf()?;
    if buf.is_empty() {
        return Ok(None);
    }
    let (n, end) = match buf.iter().position(|b| *b == b'\n') {
        Some(i) => (i + 1, true),
        None => (buf.len(), false),
    };
    line.extend_from_slice(&buf[..n]);
    reader.consume(n);
    Ok(Some(end))
}

/// One line, not too long, without control characters (and without emoji the font does not have).
fn clean_alert(a: &str) -> String {
    a.chars().filter(|c| !c.is_control() && (*c as u32) < 0x2000).take(120).collect()
}

fn read_chat(channel: &str, show_chat: bool, show_alerts: bool, de: bool, run: &AtomicBool, active: &dyn Fn() -> bool, board: &mut Board)
             -> Result<(), String> {
    let mut stream = connect()?;
    // Anonymous, read only ("justinfan" + a number is Twitch's guest login).
    let mut n = [0u8; 4];
    let _ = getrandom::getrandom(&mut n);
    let nick = format!("justinfan{}", 10000 + u32::from_le_bytes(n) % 89999);
    write!(stream, "CAP REQ :twitch.tv/tags twitch.tv/commands\r\nNICK {nick}\r\nJOIN #{channel}\r\n").map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())?;
    log::info!("twitch chat: joined #{channel}");
    let mut reader = BufReader::new(stream);
    let mut line: Vec<u8> = Vec::new();
    let mut last_data = Instant::now();
    let d = dir();
    while run.load(Ordering::SeqCst) && active() {
        // A timeout keeps what was read of a line; the next read completes it.
        match read_part(&mut reader, &mut line) {
            Ok(None) => return Err("connection closed".into()),
            Ok(Some(false)) => {
                last_data = Instant::now();
                if line.len() > MAX_LINE {
                    return Err("line too long".into());
                }
            }
            Ok(Some(true)) => {
                last_data = Instant::now();
                let ev = parse(&String::from_utf8_lossy(&line));
                line.clear();
                match &ev {
                    Event::Ping(p) => {
                        let s = reader.get_mut();
                        write!(s, "PONG {p}\r\n").and_then(|_| s.flush()).map_err(|e| e.to_string())?;
                    }
                    Event::Message { name, text, .. } if show_chat => board.chat.push(name, text, Instant::now()),
                    _ => {}
                }
                if show_alerts {
                    if let Some(a) = alert(&ev, de).filter(|_| board.alerts.len() < MAX_ALERTS) {
                        board.alerts.push(clean_alert(&a));
                    }
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                // Twitch pings every ~5 minutes; nothing for longer means the connection is dead.
                if last_data.elapsed() > Duration::from_secs(400) {
                    return Err("no data from the chat server".into());
                }
            }
            Err(e) => return Err(e.to_string()),
        }
        board.show(&d, Instant::now());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_twitch_lines() {
        let msg = "@badge-info=;color=#FF0000;display-name=Ninja\\sFan;bits=0 :ninjafan!ninjafan@ninjafan.tmi.twitch.tv PRIVMSG #luna :gg ez\r\n";
        assert_eq!(parse(msg), Event::Message { name: "Ninja Fan".into(), text: "gg ez".into(), bits: 0 });
        let cheer = "@bits=500;display-name=Rich :rich!rich@rich.tmi.twitch.tv PRIVMSG #luna :cheer500 nice";
        assert_eq!(alert(&parse(cheer), true).as_deref(), Some("Rich: 500 Bits!"));
        let raid = "@display-name=Streamer;msg-id=raid;msg-param-viewerCount=25 :tmi.twitch.tv USERNOTICE #luna";
        assert_eq!(alert(&parse(raid), true).as_deref(), Some("Raid: Streamer mit 25 Zuschauern"));
        let resub = "@display-name=Fan;msg-id=resub;msg-param-cumulative-months=7 :tmi.twitch.tv USERNOTICE #luna :still here";
        assert_eq!(alert(&parse(resub), false).as_deref(), Some("Fan: 7 months subscribed"));
        let gift = "@display-name=Giver;msg-id=subgift;msg-param-recipient-display-name=Lucky :tmi.twitch.tv USERNOTICE #luna";
        assert_eq!(alert(&parse(gift), true).as_deref(), Some("Giver verschenkt ein Abo an Lucky"));
        assert_eq!(parse("PING :tmi.twitch.tv"), Event::Ping(":tmi.twitch.tv".into()));
        assert_eq!(alert(&parse("@msg-id=announcement :tmi.twitch.tv USERNOTICE #luna :hi"), true), None);
        // No display name: the login.
        assert!(matches!(parse(":anon!anon@x PRIVMSG #luna :hi"), Event::Message { ref name, .. } if name == "anon"));
    }

    #[test]
    fn lines_and_alerts_have_limits() {
        let mut r = BufReader::with_capacity(8, &b"PING :a\r\nnext li"[..]);
        let (mut line, mut got) = (Vec::new(), Vec::new());
        while let Some(end) = read_part(&mut r, &mut line).unwrap() {
            if end {
                got.push(String::from_utf8(std::mem::take(&mut line)).unwrap());
            }
        }
        assert_eq!((got, line), (vec!["PING :a\r\n".to_string()], b"next li".to_vec()));
        assert_eq!(clean_alert("a\nb\u{7}c\u{1F600}"), "abc");
        assert_eq!(clean_alert(&"x".repeat(5000)).len(), 120);
    }

    #[test]
    fn chat_box_wraps_and_forgets() {
        let mut c = ChatBox::default();
        let t0 = Instant::now();
        assert_eq!(c.text(t0), " ");
        c.push("Viewer", "hello", t0);
        c.push("Spammer", &"word ".repeat(60), t0);
        let text = c.text(t0);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "Viewer: hello");
        assert_eq!(lines.len(), 4, "a long message takes at most three lines");
        assert!(lines.iter().all(|l| l.chars().count() <= WIDTH + 1) && lines[3].ends_with('…'));
        for i in 0..20 {
            c.push("x", &i.to_string(), t0);
        }
        assert_eq!(c.text(t0).lines().count(), LINES);
        assert_eq!(c.text(t0 + KEEP + Duration::from_secs(1)), " ");
    }

    /// A busy chat: the file changes a few times a second, and what was said last gets there.
    #[test]
    fn busy_chat_writes_now_and_then() {
        let d = std::env::temp_dir().join(format!("cliptool-board-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let file = d.join("chat.txt");
        put(&file, " ").unwrap();
        let read = || std::fs::read_to_string(&file).unwrap();
        let mut b = Board::default();
        let t0 = Instant::now();
        b.show(&d, t0);
        assert!(b.written.is_none() && read() == " ", "nothing to say");
        let (mut writes, mut now) = (0, t0);
        for i in 0..200 {
            now = t0 + Duration::from_millis(i * 10);
            b.chat.push("x", &format!("message {i}"), now);
            let before = b.written;
            b.show(&d, now);
            writes += (b.written != before) as u32;
        }
        assert!((7..=9).contains(&writes), "{writes} in 2 s");
        assert!(!read().ends_with("message 199"));
        b.show(&d, now + WRITE_EVERY);
        assert!(read().ends_with("message 199"));
        // Old ones leave, also when nobody writes (or while there is no connection).
        b.show(&d, now + KEEP + WRITE_EVERY);
        assert_eq!(read(), " ");
        // Alerts one after another; the last one does not stay for ever.
        b.alerts = vec!["a".into(), "b".into()];
        let alert = |b: &mut Board, secs: u64| {
            b.show(&d, t0 + Duration::from_secs(200 + secs));
            std::fs::read_to_string(d.join("alert.txt")).unwrap()
        };
        let got = [0, 7, 8, 15, 16].map(|s| alert(&mut b, s));
        assert_eq!(got, ["a", "a", "b", "b", " "]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn waits_longer_until_it_worked() {
        let s = Duration::from_secs;
        let mut wait = FIRST_WAIT;
        let mut seen = Vec::new();
        for lasted in [0, 1, 5, 59, 10, 10, 60, 1, 4000] {
            wait = next_wait(wait, s(lasted));
            seen.push(wait.as_secs());
        }
        assert_eq!(seen, [4, 8, 16, 32, 60, 60, 2, 4, 2]);
    }

    #[test]
    fn filter_only_with_overlays() {
        let mut cfg = Config::default();
        assert_eq!(filter(&cfg, 1920, 1080), None);
        cfg.overlay_text = "discord.gg/abc".into();
        let f = filter(&cfg, 1920, 1080).unwrap();
        assert!(f.contains("textfile=text.txt") && !f.contains("chat.txt"), "{f}");
        cfg.twitch_channel = "luna_tv".into();
        cfg.overlay_chat = true;
        cfg.overlay_alerts = true;
        let f = filter(&cfg, 1920, 1080).unwrap();
        assert!(f.contains("textfile=chat.txt") && f.contains("textfile=alert.txt") && f.contains(":reload=15:"), "{f}");
        // Chat and alerts are Twitch only.
        cfg.stream_service = "youtube".into();
        assert!(!filter(&cfg, 1920, 1080).unwrap().contains("chat.txt"));
        assert!(!valid_channel("a b") && !valid_channel("ab") && valid_channel("Luna_TV"));
    }

    /// Against Twitch itself (not in the normal run; needs the internet):
    /// CLIPTOOL_CHAT_LIVE=<channel> cargo test --release chat_live -- --ignored --nocapture
    /// Joins as a guest, reads for 30 s and writes what the overlay would show.
    #[test]
    #[ignore]
    fn chat_live() {
        let Ok(channel) = std::env::var("CLIPTOOL_CHAT_LIVE") else { return };
        let cfg = Config { stream_service: "twitch".into(), twitch_channel: channel, overlay_chat: true, overlay_alerts: true,
                           ..Config::default() };
        prepare(&cfg).unwrap();
        let until = Instant::now() + Duration::from_secs(30);
        let run = AtomicBool::new(true);
        let r = read_chat(&cfg.twitch_channel, true, true, true, &run, &|| Instant::now() < until, &mut Board::default());
        println!("result: {r:?}");
        println!("chat.txt:
{}", std::fs::read_to_string(dir().join("chat.txt")).unwrap());
        assert!(r.is_ok());
    }

    /// The overlay in a real ffmpeg run: chat text shows, and a changed file shows up while
    /// ffmpeg runs (reload). Skipped without ffmpeg.
    #[test]
    fn drawn_and_reloaded() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let work = std::env::temp_dir().join(format!("cliptool-overlay-test-{}", std::process::id()));
        std::fs::create_dir_all(&work).unwrap();
        let fonts = std::env::var_os("WINDIR").map(PathBuf::from).unwrap().join("Fonts");
        std::fs::copy(fonts.join("arialbd.ttf"), work.join("font.ttf")).unwrap();
        put(&work.join("chat.txt"), " ").unwrap();
        put(&work.join("alert.txt"), " ").unwrap();
        put(&work.join("text.txt"), "discord.gg/test").unwrap();
        let mut cfg = Config { twitch_channel: "luna_tv".into(), overlay_chat: true, overlay_alerts: true,
                               overlay_text: "x".into(), ..Config::default() };
        cfg.stream_service = "twitch".into();
        let f = filter(&cfg, 1280, 720).unwrap();
        // 4 s of black at 10 fps; the chat file gets text after 1.5 s.
        let mut child = crate::util::hidden_command(&ff)
            .args(["-v", "error", "-f", "lavfi", "-i", "color=c=black:s=1280x720:r=10:d=4,realtime", "-vf", &f,
                   "-f", "rawvideo", "-pix_fmt", "gray", "pipe:1"])
            .current_dir(&work)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = child.stdout.take().unwrap();
        let writer = {
            let work = work.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(1500));
                put(&work.join("chat.txt"), "Viewer: gg\nFan: nice shot").unwrap();
            })
        };
        let mut frames = Vec::new();
        let mut buf = vec![0u8; 1280 * 720];
        while std::io::Read::read_exact(&mut out, &mut buf).is_ok() {
            frames.push(buf.clone());
        }
        let _ = child.wait();
        writer.join().unwrap();
        let _ = std::fs::remove_dir_all(&work);
        assert!(frames.len() >= 30, "{} frames", frames.len());
        // Bright pixels in the chat corner (bottom left) and the own text (bottom right).
        let lit = |f: &[u8], x0: usize, x1: usize, y0: usize, y1: usize| {
            (y0..y1).map(|y| (x0..x1).filter(|x| f[y * 1280 + x] > 200).count()).sum::<usize>()
        };
        let first = &frames[2];
        let last = frames.last().unwrap();
        assert_eq!(lit(first, 0, 600, 450, 720), 0, "no chat yet");
        assert!(lit(last, 0, 600, 450, 720) > 200, "chat text appears after the file changed");
        assert!(lit(last, 900, 1280, 650, 720) > 100, "own text bottom right");
    }
}

//! Automatic clips on kills.
//!
//! - CS2: Game State Integration. A config file in CS2's cfg folder makes the game POST its
//!   state to 127.0.0.1:27532; a rising `round_kills` of the local player is a kill.
//! - League of Legends: Live Client Data API on https://127.0.0.1:2999 while a match runs.
//!
//! Kills close together become one clip: it is saved 4 s after the last kill (at most 15 s
//! after the first) and named after the best moment, e.g. "Ace" or "Pentakill".

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const CS2_PORT: u16 = 27532;
const CFG_NAME: &str = "gamestate_integration_cliptool.cfg";
const AFTER_LAST: Duration = Duration::from_secs(4);
const MAX_SPAN: Duration = Duration::from_secs(15);

/// Called with (label, extra seconds) when an auto clip is due.
pub type SaveFn = Arc<dyn Fn(String, u32) + Send + Sync>;
/// Whether auto clips are on right now (setting + recording running).
pub type ActiveFn = Arc<dyn Fn() -> bool + Send + Sync>;

struct Pending {
    first: Instant,
    due: Instant,
    label: String,
    rank: u8,
}

static PENDING: OnceLock<Mutex<Option<Pending>>> = OnceLock::new();

fn pending() -> &'static Mutex<Option<Pending>> {
    PENDING.get_or_init(|| Mutex::new(None))
}

/// Register a kill moment. Higher `rank` wins the clip name.
fn moment(label: &str, rank: u8) {
    log::info!("auto clip moment: {label}");
    let now = Instant::now();
    let mut p = pending().lock().unwrap();
    match p.as_mut() {
        Some(cur) => {
            cur.due = (now + AFTER_LAST).min(cur.first + MAX_SPAN);
            if rank >= cur.rank {
                cur.rank = rank;
                cur.label = label.to_string();
            }
        }
        None => *p = Some(Pending { first: now, due: now + AFTER_LAST, label: label.into(), rank }),
    }
}

pub fn start(save: SaveFn, active: ActiveFn) {
    // Due clips.
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(250));
        let due = {
            let mut p = pending().lock().unwrap();
            match p.as_ref() {
                Some(cur) if Instant::now() >= cur.due => p.take(),
                _ => None,
            }
        };
        if let Some(cur) = due {
            let span = cur.due.duration_since(cur.first).as_secs() as u32;
            save(cur.label, span);
        }
    });
    let a = active.clone();
    std::thread::spawn(move || cs2_server(a));
    std::thread::spawn(move || lol_poller(active));
}

// --------------------------------------------------------------------- CS2
/// CS2's cfg folders in all Steam libraries.
fn cs2_cfg_dirs() -> Vec<PathBuf> {
    let steam = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(r"Software\Valve\Steam")
        .and_then(|k| k.get_value::<String, _>("SteamPath"))
        .map(PathBuf::from);
    let Ok(steam) = steam else { return Vec::new() };
    let mut libs = vec![steam.clone()];
    if let Ok(vdf) = std::fs::read_to_string(steam.join("steamapps").join("libraryfolders.vdf")) {
        let re = regex::Regex::new(r#""path"\s+"([^"]+)""#).unwrap();
        libs.extend(re.captures_iter(&vdf).map(|c| PathBuf::from(c[1].replace("\\\\", "\\"))));
    }
    libs.into_iter()
        .map(|l| l.join(r"steamapps\common\Counter-Strike Global Offensive\game\csgo\cfg"))
        .filter(|d| d.is_dir())
        .collect()
}

/// Write the Game State Integration file. Returns "ok", "missing" (CS2 not found) or an error text.
/// CS2 reads it at its next start.
pub fn install_cs2() -> String {
    let dirs = cs2_cfg_dirs();
    if dirs.is_empty() {
        return "missing".into();
    }
    let content = format!(
        "\"ClipTool\"\n{{\n  \"uri\" \"http://127.0.0.1:{CS2_PORT}/\"\n  \"timeout\" \"1.0\"\n  \"buffer\" \"0.1\"\n  \"throttle\" \"0.2\"\n  \"heartbeat\" \"10.0\"\n  \"data\"\n  {{\n    \"provider\" \"1\"\n    \"player_id\" \"1\"\n    \"player_state\" \"1\"\n    \"round\" \"1\"\n  }}\n}}\n"
    );
    let mut result = "ok".to_string();
    for d in dirs {
        let f = d.join(CFG_NAME);
        if std::fs::read_to_string(&f).map(|c| c == content).unwrap_or(false) {
            continue;
        }
        match std::fs::write(&f, &content) {
            Ok(()) => log::info!("CS2 game state integration installed: {}", f.display()),
            Err(e) => {
                log::warn!("CS2 cfg {}: {e}", f.display());
                result = e.to_string();
            }
        }
    }
    result
}

fn cs2_server(active: ActiveFn) {
    let listener = match TcpListener::bind(("127.0.0.1", CS2_PORT)) {
        Ok(l) => l,
        Err(e) => {
            log::warn!("CS2 listener on port {CS2_PORT}: {e}");
            return;
        }
    };
    let mut last_kills: u64 = 0;
    for stream in listener.incoming().flatten() {
        let Some(body) = read_request(stream) else { continue };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) else { continue };
        // Only the player this PC plays as, not someone being spectated.
        let me = v["provider"]["steamid"].as_str();
        if me.is_none() || v["player"]["steamid"].as_str() != me {
            continue;
        }
        let Some(kills) = v["player"]["state"]["round_kills"].as_u64() else { continue };
        if kills > last_kills && active() {
            let (label, rank) = match kills {
                1 => ("Kill", 1),
                2 => ("2K", 2),
                3 => ("3K", 3),
                4 => ("4K", 4),
                _ => ("Ace", 5),
            };
            moment(label, rank);
        }
        last_kills = kills; // drops back to 0 at the next round
    }
}

/// Read one HTTP request, answer 200, return its body.
fn read_request(mut stream: TcpStream) -> Option<String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut len = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some(v) = l.to_ascii_lowercase().strip_prefix("content-length:") {
            len = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; len.min(1 << 20)];
    reader.read_exact(&mut body).ok()?;
    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    String::from_utf8(body).ok()
}

// --------------------------------------------------------- League of Legends
fn lol_agent() -> Option<ureq::Agent> {
    // The game serves the API on localhost with its own certificate.
    let tls = native_tls::TlsConnector::builder().danger_accept_invalid_certs(true).build().ok()?;
    Some(
        ureq::AgentBuilder::new()
            .tls_connector(Arc::new(tls))
            .timeout(Duration::from_millis(1500))
            .build(),
    )
}

fn lol_poller(active: ActiveFn) {
    let Some(agent) = lol_agent() else { return };
    let base = "https://127.0.0.1:2999/liveclientdata";
    let mut last_id: Option<i64> = None;
    let mut me = String::new();
    loop {
        let name: Option<String> = agent.get(&format!("{base}/activeplayername")).call().ok()
            .and_then(|r| r.into_json().ok());
        let Some(name) = name else {
            last_id = None; // no match running
            std::thread::sleep(Duration::from_secs(3));
            continue;
        };
        if name != me {
            me = name;
            last_id = None;
        }
        let events: Option<serde_json::Value> = agent.get(&format!("{base}/eventdata")).call().ok()
            .and_then(|r| r.into_json().ok());
        if let Some(list) = events.as_ref().and_then(|e| e["Events"].as_array()) {
            let newest = list.iter().filter_map(|e| e["EventID"].as_i64()).max().unwrap_or(-1);
            match last_id {
                // First look at a match: earlier events are not clipped.
                None => last_id = Some(newest),
                Some(seen) => {
                    let short = me.split('#').next().unwrap_or(&me).to_string();
                    let is_me = |v: &serde_json::Value| v.as_str().map(|n| n == me || n == short).unwrap_or(false);
                    for e in list.iter().filter(|e| e["EventID"].as_i64().unwrap_or(-1) > seen) {
                        if !active() {
                            continue;
                        }
                        match e["EventName"].as_str().unwrap_or("") {
                            "ChampionKill" if is_me(&e["KillerName"]) => moment("Kill", 1),
                            "Multikill" if is_me(&e["KillerName"]) => match e["KillStreak"].as_u64().unwrap_or(2) {
                                2 => moment("Doublekill", 2),
                                3 => moment("Triplekill", 3),
                                4 => moment("Quadrakill", 4),
                                _ => moment("Pentakill", 5),
                            },
                            "Ace" if is_me(&e["Acer"]) => moment("Ace", 5),
                            _ => {}
                        }
                    }
                    last_id = Some(newest.max(seen));
                }
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

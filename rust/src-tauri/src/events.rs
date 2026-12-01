//! Automatic clips on kills, filtered by the categories the user picked per game.
//!
//! - CS2: Game State Integration. A config file in CS2's cfg folder makes the game POST its
//!   state to 127.0.0.1:27532. Kills of the local player in a round are counted; the round's
//!   clip is decided when the player dies, the round ends, or 25 s pass without a kill.
//! - League of Legends: Live Client Data API on https://127.0.0.1:2999 while a match runs.
//!   Kills are counted over the multikill window (11 s, 31 s from a quadra kill).
//! - VALORANT has no such interface (its log has no kills): see valorant.rs, which reads the
//!   kill feed on screen and calls `kill` / `finish` here.
//!
//! Categories: "knife" (CS2), "1k", "2k", "3k", "4k", "ace" (5 kills / pentakill). A clip
//! starts a few seconds before the first kill, so a 4K spread over 30 s is complete.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const CS2_PORT: u16 = 27532;
const CFG_NAME: &str = "gamestate_integration_cliptool.cfg";
/// Seconds before the first kill that belong in the clip.
const PRE_ROLL: u64 = 6;
/// A group never runs longer than this (then it is decided anyway). VALORANT: a whole round
/// (100 s plus 45 s after the spike is planted).
fn max_group(game: Game) -> Duration {
    Duration::from_secs(if game == Game::Valorant { 150 } else { 120 })
}

/// Called with (label, clip seconds) when an auto clip is due.
pub type SaveFn = Arc<dyn Fn(String, u32) + Send + Sync>;
/// Whether auto clips are on right now (setting + recording running).
pub type ActiveFn = Arc<dyn Fn() -> bool + Send + Sync>;
/// Enabled categories for a game ("cs2" or "lol").
pub type RulesFn = Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Game {
    Cs2,
    Lol,
    Valorant,
}

impl Game {
    fn key(self) -> &'static str {
        match self {
            Game::Cs2 => "cs2",
            Game::Lol => "lol",
            Game::Valorant => "valorant",
        }
    }
}

#[derive(Debug)]
struct Group {
    game: Game,
    first: Instant,
    kills: u32,
    knife: bool,
    /// Won a 1 v N at the end of the round (VALORANT).
    clutch: Option<u32>,
    due: Instant,
}

static GROUP: OnceLock<Mutex<Option<Group>>> = OnceLock::new();

fn group() -> &'static Mutex<Option<Group>> {
    GROUP.get_or_init(|| Mutex::new(None))
}

/// The local player got a kill; `total` = kills in this group so far (if the game tells).
pub fn kill(game: Game, total: Option<u32>, knife: bool, wait: Duration) {
    let now = Instant::now();
    let mut g = group().lock().unwrap();
    match g.as_mut() {
        Some(cur) if cur.game == game => {
            cur.kills = total.unwrap_or(cur.kills + 1).max(cur.kills);
            cur.knife |= knife;
            cur.due = (now + wait).min(cur.first + max_group(game));
        }
        _ => {
            *g = Some(Group { game, first: now, kills: total.unwrap_or(1).max(1), knife, clutch: None, due: now + wait });
        }
    }
    log::info!("auto clip: {} kill #{}{}", game.key(), g.as_ref().unwrap().kills, if knife { " (knife)" } else { "" });
}

/// Decide in `delay` (or earlier if already due): no more kills possible, but what happened just
/// before may still come in.
pub fn finish_in(game: Game, delay: Duration) {
    if let Some(cur) = group().lock().unwrap().as_mut() {
        if cur.game == game {
            cur.due = cur.due.min(Instant::now() + delay);
        }
    }
}

/// The player won a 1 v `n` clutch with the kills of the current group.
pub fn clutch(game: Game, n: u32) {
    if let Some(cur) = group().lock().unwrap().as_mut() {
        if cur.game == game {
            cur.clutch = Some(n);
            log::info!("auto clip: {} clutch 1v{n}", game.key());
        }
    }
}

/// No more kills possible for now (death, round over): decide right away.
pub fn finish(game: Game) {
    if let Some(cur) = group().lock().unwrap().as_mut() {
        if cur.game == game {
            cur.due = Instant::now();
        }
    }
}

/// Category of a kill count.
pub fn category(kills: u32) -> &'static str {
    match kills {
        0 | 1 => "1k",
        2 => "2k",
        3 => "3k",
        4 => "4k",
        _ => "ace",
    }
}

fn label(game: Game, cat: &str) -> &'static str {
    match (game, cat) {
        (Game::Lol, "1k") => "Kill",
        (Game::Lol, "2k") => "Doublekill",
        (Game::Lol, "3k") => "Triplekill",
        (Game::Lol, "4k") => "Quadrakill",
        (Game::Lol, _) => "Pentakill",
        (_, "1k") => "1K",
        (_, "2k") => "2K",
        (_, "3k") => "3K",
        (_, "4k") => "4K",
        _ => "Ace",
    }
}

/// File name label for a finished group, or None if the user did not pick its category.
pub fn decide(game: Game, kills: u32, knife: bool, clutch: Option<u32>, rules: &[String]) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(n) = clutch.filter(|_| rules.iter().any(|r| r == "clutch")) {
        parts.push(format!("Clutch 1v{n}"));
    }
    let cat = category(kills);
    if rules.iter().any(|r| r == cat) {
        parts.push(label(game, cat).to_string());
    }
    if knife && rules.iter().any(|r| r == "knife") {
        parts.push("Knife".to_string());
    }
    (!parts.is_empty()).then(|| parts.join("-"))
}

static DECIDE: OnceLock<(SaveFn, RulesFn)> = OnceLock::new();

/// The group is complete: save its clip, if the user picked its category.
fn settle(cur: Group) {
    let Some((save, rules)) = DECIDE.get() else { return };
    let picked = rules(cur.game.key());
    match decide(cur.game, cur.kills, cur.knife, cur.clutch, &picked) {
        Some(name) => {
            let secs = cur.first.elapsed().as_secs() + PRE_ROLL;
            log::info!("auto clip: {name} ({} kills, {secs} s)", cur.kills);
            save(name, secs as u32);
        }
        None => log::info!("auto clip skipped: {} kills{} not picked for {}", cur.kills,
                           if cur.knife { " + knife" } else { "" }, cur.game.key()),
    }
}

/// The recording is about to end: what would have been decided later is decided now. `all`: it ends for good.
/// Otherwise (it only starts again) what would not become a clip stays, more kills may come. True if a clip may
/// come of it.
pub fn flush(all: bool) -> bool {
    let cur = {
        let mut g = group().lock().unwrap();
        let stays = !all && g.as_ref().is_some_and(|c| !would_be_saved(c));
        if stays { None } else { g.take() }
    };
    let some = cur.is_some();
    if let Some(cur) = cur {
        settle(cur);
    }
    some
}

fn would_be_saved(c: &Group) -> bool {
    DECIDE.get().is_some_and(|(_, rules)| decide(c.game, c.kills, c.knife, c.clutch, &rules(c.game.key())).is_some())
}

pub fn start(save: SaveFn, active: ActiveFn, rules: RulesFn) {
    let _ = DECIDE.set((save, rules.clone()));
    // Decide due groups.
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(250));
        let due = {
            let mut g = group().lock().unwrap();
            match g.as_ref() {
                Some(cur) if Instant::now() >= cur.due => g.take(),
                _ => None,
            }
        };
        if let Some(cur) = due {
            settle(cur);
        }
    });
    let a = active.clone();
    std::thread::spawn(move || cs2_server(a));
    std::thread::spawn(move || lol_poller(active, rules));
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

/// The game sends this back with every message ("auth" in its file). Other programs and web pages
/// can reach the port as well, but do not know it: they cannot make ClipTool save clips.
fn cs2_token() -> &'static str {
    static TOKEN: OnceLock<String> = OnceLock::new();
    TOKEN.get_or_init(|| {
        let file = crate::config::app_dir().join("cs2-token.txt");
        let saved = std::fs::read_to_string(&file).unwrap_or_default().trim().to_string();
        if saved.len() == 32 && saved.bytes().all(|b| b.is_ascii_hexdigit()) {
            return saved;
        }
        let new = crate::phone::token().unwrap_or_default();
        let _ = std::fs::create_dir_all(crate::config::app_dir());
        if let Err(e) = std::fs::write(&file, &new) {
            log::warn!("{}: {e}", file.display());
        }
        new
    })
}

/// Write the Game State Integration file. Returns "ok", "missing" (CS2 not found) or an error text.
/// CS2 reads it at its next start.
pub fn install_cs2() -> String {
    if crate::util::is_test_copy() {
        return "missing".into(); // the file belongs to the real ClipTool
    }
    let dirs = cs2_cfg_dirs();
    if dirs.is_empty() {
        return "missing".into();
    }
    let content = format!(
        "\"ClipTool\"\n{{\n  \"uri\" \"http://127.0.0.1:{CS2_PORT}/\"\n  \"timeout\" \"1.0\"\n  \"buffer\" \"0.1\"\n  \"throttle\" \"0.2\"\n  \"heartbeat\" \"10.0\"\n  \"auth\"\n  {{\n    \"token\" \"{}\"\n  }}\n  \"data\"\n  {{\n    \"provider\" \"1\"\n    \"player_id\" \"1\"\n    \"player_state\" \"1\"\n    \"player_weapons\" \"1\"\n    \"round\" \"1\"\n  }}\n}}\n",
        cs2_token()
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

fn active_weapon_is_knife(v: &serde_json::Value) -> bool {
    v["player"]["weapons"].as_object().map_or(false, |ws| {
        ws.values().any(|w| w["state"].as_str() == Some("active") && w["type"].as_str() == Some("Knife"))
    })
}

fn cs2_server(active: ActiveFn) {
    let listener = match TcpListener::bind(("127.0.0.1", CS2_PORT)) {
        Ok(l) => l,
        Err(e) => {
            log::warn!("CS2 listener on port {CS2_PORT}: {e}");
            return;
        }
    };
    let last_kills = Arc::new(Mutex::new(0u64));
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming().flatten() {
        // Each in its own thread: one that says nothing must not hold up the game's messages.
        if open.fetch_add(1, Ordering::SeqCst) >= MAX_OPEN {
            open.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let (kills, done, active) = (last_kills.clone(), open.clone(), active.clone());
        let spawned = std::thread::Builder::new().name("cs2-state".into()).spawn(move || {
            if let Some(v) = read_request(stream).and_then(|body| from_game(&body, cs2_token())) {
                cs2_state(&v, &mut kills.lock().unwrap(), &active);
            }
            done.fetch_sub(1, Ordering::SeqCst);
        });
        if spawned.is_err() {
            open.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// A message of the game: it knows the token from its file.
fn from_game(body: &str, token: &str) -> Option<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    if !token.is_empty() && v["auth"]["token"].as_str() == Some(token) {
        return Some(v);
    }
    static TOLD: std::sync::Once = std::sync::Once::new();
    TOLD.call_once(|| log::warn!("CS2: a message without our token was ignored (if it was the game: restart CS2 once, it reads its file only then)"));
    None
}

fn cs2_state(v: &serde_json::Value, last_kills: &mut u64, active: &ActiveFn) {
    if v["round"]["phase"].as_str() == Some("over") {
        finish(Game::Cs2);
    }
    let me = v["provider"]["steamid"].as_str();
    if me.is_none() || v["player"]["steamid"].as_str() != me {
        // Spectating someone else: the local player is dead, no more kills this round.
        finish(Game::Cs2);
        return;
    }
    if v["player"]["state"]["health"].as_u64() == Some(0) {
        finish(Game::Cs2);
    }
    let Some(kills) = v["player"]["state"]["round_kills"].as_u64() else { return };
    if kills < *last_kills {
        finish(Game::Cs2); // new round
    }
    if kills > *last_kills && active() {
        kill(Game::Cs2, Some(kills.min(99) as u32), active_weapon_is_knife(v), Duration::from_secs(25));
    }
    *last_kills = kills;
}

/// Connections at once, size of a request's head and body, and how long it may take altogether.
const MAX_OPEN: usize = 8;
const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 1 << 20;
const REQUEST_TIME: Duration = Duration::from_secs(2);

/// Read one HTTP request, answer 200, return its body.
fn read_request(mut stream: TcpStream) -> Option<String> {
    let end = Instant::now() + REQUEST_TIME;
    let _ = stream.set_write_timeout(Some(REQUEST_TIME));
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut need: Option<(usize, usize)> = None; // where the body starts and ends
    loop {
        if let Some((start, stop)) = need {
            if buf.len() >= stop {
                let body = String::from_utf8(buf[start..stop].to_vec()).ok();
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                return body;
            }
        }
        let left = end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
        stream.set_read_timeout(Some(left)).ok()?;
        let n = stream.read(&mut chunk).ok().filter(|n| *n > 0)?;
        buf.extend_from_slice(&chunk[..n]);
        if need.is_some() {
            continue;
        }
        let Some(head) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
            if buf.len() > MAX_HEAD {
                return None;
            }
            continue;
        };
        let text = String::from_utf8_lossy(&buf[..head]).to_ascii_lowercase();
        // Browsers say where a request comes from, the game does not.
        if text.lines().any(|l| l.starts_with("origin:") || l.starts_with("sec-fetch-")) {
            let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            return None;
        }
        let len = text.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
        if len > MAX_BODY {
            return None;
        }
        need = Some((head + 4, head + 4 + len));
    }
}

// --------------------------------------------------------- League of Legends
fn lol_agent() -> Option<ureq::Agent> {
    // The game serves the API on localhost with its own certificate.
    let tls = native_tls::TlsConnector::builder().danger_accept_invalid_certs(true).build().ok()?;
    Some(
        ureq::AgentBuilder::new()
            .tls_connector(Arc::new(tls))
            .timeout(Duration::from_millis(1500))
            // Without checking certificates it must not be sent anywhere else.
            .redirects(0)
            .build(),
    )
}

fn lol_get(agent: &ureq::Agent, url: &str) -> Option<serde_json::Value> {
    let r = agent.get(url).call().ok().filter(|r| r.status() == 200)?;
    let mut text = String::new();
    r.into_reader().take(4 << 20).read_to_string(&mut text).ok()?;
    serde_json::from_str(&text).ok()
}

fn lol_poller(active: ActiveFn, rules: RulesFn) {
    let Some(agent) = lol_agent() else { return };
    let base = "https://127.0.0.1:2999/liveclientdata";
    let mut last_id: Option<i64> = None;
    let mut me = String::new();
    loop {
        // Nothing to ask for: not recording, or no category picked.
        if !active() || rules("lol").is_empty() {
            last_id = None;
            std::thread::sleep(Duration::from_secs(3));
            continue;
        }
        let name = lol_get(&agent, &format!("{base}/activeplayername")).and_then(|v| v.as_str().map(String::from));
        let Some(name) = name else {
            last_id = None; // no match running
            std::thread::sleep(Duration::from_secs(3));
            continue;
        };
        if name != me {
            me = name;
            last_id = None;
        }
        let events = lol_get(&agent, &format!("{base}/eventdata"));
        if let Some(list) = events.as_ref().and_then(|e| e["Events"].as_array()) {
            let newest = list.iter().filter_map(|e| e["EventID"].as_i64()).max().unwrap_or(-1);
            match last_id {
                // First look at a match: earlier events are not clipped.
                None => last_id = Some(newest),
                Some(seen) => {
                    let short = me.split('#').next().unwrap_or(&me).to_string();
                    let is_me = |v: &serde_json::Value| v.as_str().map(|n| n == me || n == short).unwrap_or(false);
                    for e in list.iter().filter(|e| e["EventID"].as_i64().unwrap_or(-1) > seen) {
                        match e["EventName"].as_str().unwrap_or("") {
                            "ChampionKill" if is_me(&e["VictimName"]) => finish(Game::Lol),
                            "ChampionKill" if is_me(&e["KillerName"]) && active() => {
                                kill(Game::Lol, None, false, Duration::from_secs(11))
                            }
                            "Multikill" if is_me(&e["KillerName"]) && active() => {
                                let streak = e["KillStreak"].as_u64().unwrap_or(2) as u32;
                                // From a quadra kill, the pentakill window is 30 s.
                                let wait = if streak >= 4 { 31 } else { 11 };
                                kill(Game::Lol, Some(streak), false, Duration::from_secs(wait));
                            }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends `parts` (with a pause between them) and returns what read_request made of it.
    fn ask(parts: Vec<Vec<u8>>, pause: Duration) -> (Option<String>, Duration) {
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
            let _ = s.read(&mut [0u8; 256]);
        });
        let t = Instant::now();
        let r = read_request(l.accept().unwrap().0);
        (r, t.elapsed())
    }

    #[test]
    fn game_state_only_from_the_game() {
        let post = |extra: &str, body: &str| format!("POST / HTTP/1.1\r\nHost: 127.0.0.1:27532\r\n{extra}Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes();
        let none = Duration::ZERO;
        // As the game sends it, also in pieces.
        assert_eq!(ask(vec![post("User-Agent: Valve/Steam HTTP Client 1.0\r\n", "{\"a\":1}")], none).0.as_deref(), Some("{\"a\":1}"));
        let whole = post("", "{\"a\":12345678}");
        assert_eq!(ask(whole.chunks(20).map(|c| c.to_vec()).collect(), Duration::from_millis(20)).0.as_deref(), Some("{\"a\":12345678}"));
        // A web page in the browser.
        assert_eq!(ask(vec![post("Origin: https://evil.example\r\n", "{}")], none).0, None);
        assert_eq!(ask(vec![post("sec-fetch-site: cross-site\r\n", "{}")], none).0, None);
        // Endless head, announced size, dripping bytes: refused, and soon.
        assert_eq!(ask(vec![vec![b'x'; 200_000]], none).0, None);
        assert_eq!(ask(vec![b"POST / HTTP/1.1\r\nContent-Length: 999999999999\r\n\r\n".to_vec()], none).0, None);
        let (r, took) = ask(vec![b"x".to_vec(); 60], Duration::from_millis(100));
        assert!(r.is_none() && took < Duration::from_secs(4), "{took:?}");
        // Only with the token of the game's file.
        assert!(from_game(r#"{"auth":{"token":"abc"},"round":{}}"#, "abc").is_some());
        for bad in [r#"{"auth":{"token":"abd"}}"#, r#"{"auth":{}}"#, "{}", "[]", "no json", r#"{"auth":{"token":["abc"]}}"#] {
            assert!(from_game(bad, "abc").is_none(), "{bad}");
        }
        assert!(from_game(r#"{"auth":{"token":""}}"#, "").is_none());
    }

    #[test]
    fn a_restart_takes_only_what_becomes_a_clip() {
        let _turn = crate::util::audio_test_turn(); // (recordings of other tests decide, too)
        let saved = Arc::new(Mutex::new(Vec::new()));
        let s = saved.clone();
        let _ = DECIDE.set((Arc::new(move |name, _| s.lock().unwrap().push(name)), Arc::new(|_| vec!["4k".to_string()])));
        let wait = Duration::from_secs(60);
        assert!(!flush(false) && !flush(true));
        for _ in 0..2 {
            kill(Game::Valorant, None, false, wait);
        }
        // The recording starts again: two are no clip yet, and they still count.
        assert!(!flush(false));
        for _ in 0..2 {
            kill(Game::Valorant, None, false, wait);
        }
        flush(false); // (or a recording of another test that starts again right now)
        assert!(!flush(false));
        assert_eq!(*saved.lock().unwrap(), ["4K"]);
        // It ends: nothing stays behind.
        kill(Game::Valorant, None, false, wait);
        assert!(flush(true) && !flush(true));
        assert_eq!(saved.lock().unwrap().len(), 1);
    }

    #[test]
    fn decide_follows_the_picked_categories() {
        let only_big: Vec<String> = vec!["4k".into(), "ace".into()];
        assert_eq!(decide(Game::Cs2, 1, false, None, &only_big), None);
        assert_eq!(decide(Game::Cs2, 3, false, None, &only_big), None);
        assert_eq!(decide(Game::Cs2, 4, false, None, &only_big).as_deref(), Some("4K"));
        assert_eq!(decide(Game::Cs2, 5, false, None, &only_big).as_deref(), Some("Ace"));
        let knife: Vec<String> = vec!["knife".into()];
        assert_eq!(decide(Game::Cs2, 1, true, None, &knife).as_deref(), Some("Knife"));
        assert_eq!(decide(Game::Cs2, 2, false, None, &knife), None);
        let both: Vec<String> = vec!["2k".into(), "knife".into()];
        assert_eq!(decide(Game::Cs2, 2, true, None, &both).as_deref(), Some("2K-Knife"));
        assert_eq!(decide(Game::Lol, 5, false, None, &only_big).as_deref(), Some("Pentakill"));
        // A clutch counts when picked, also when its kill count is not.
        let clutch: Vec<String> = vec!["clutch".into(), "4k".into()];
        assert_eq!(decide(Game::Valorant, 3, false, Some(3), &clutch).as_deref(), Some("Clutch 1v3"));
        assert_eq!(decide(Game::Valorant, 4, false, Some(2), &clutch).as_deref(), Some("Clutch 1v2-4K"));
        assert_eq!(decide(Game::Valorant, 3, false, Some(3), &only_big), None);
    }
}

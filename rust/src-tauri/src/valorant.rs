//! VALORANT kills from the kill feed on screen (VALORANT exposes no kill events).
//!
//! While VALORANT runs and auto clips are on, a small second capture grabs only the kill
//! feed area (top right of the game window, 4 frames/s) and Windows' built-in text
//! recognition reads it. A row with the player's Riot name on the left is a kill, on the
//! right a death. The end of a round comes from VALORANT's own log ("OnRoundEnded", and
//! "Match Ended" for the last round).
//! Nothing touches the game process or its memory. Streamer mode must be off (it hides names).

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

use crate::events::{self, ActiveFn, Game};
use crate::util::{kill_with_app, low_command};

/// Kill feed area as part of the game window: left, top, right, bottom.
const AREA: (f64, f64, f64, f64) = (0.60, 0.05, 0.995, 0.36);
/// Time between the round end (or the player's death) and deciding the clip.
const GRACE: Duration = Duration::from_secs(2);
/// A row stays in the kill feed for a few seconds; the same victim within this time is one kill.
const SAME_ROW: Duration = Duration::from_secs(10);

pub type WindowFn = Arc<dyn Fn() -> Option<isize> + Send + Sync>;
pub type NameFn = Arc<dyn Fn() -> String + Send + Sync>;
pub type PathFn = Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>;

#[derive(Clone, Debug)]
pub struct Word {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// A name in the kill feed: words close together on one line.
struct Seg {
    text: String,
    x: f32,
    end: f32,
    cy: f32,
    h: f32,
}

/// Group recognized words into kill feed rows (killer, victim), top row first.
///
/// Killer and victim are separated by the weapon and headshot icons, much wider than a space.
/// In some frames (the picture moving) OCR places the right column a little higher or lower
/// than the left one, by the same amount in every row: that offset is found first, then each
/// name on the left is paired with the next name to its right at that offset.
/// A kill feed row and the box of the killer's name (for the row's color).
pub struct Pair {
    pub left: String,
    pub right: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub fn pairs(words: &[Word]) -> Vec<Pair> {
    // Without the multikill count and marks from icons: they are no names and would be read
    // as the killer ("111 -> Luna" looked like the player's death).
    let mut ws: Vec<&Word> = words.iter().filter(|w| !junk(&w.text) && numeral(&w.text).is_none()).collect();
    ws.sort_by(|a, b| a.x.total_cmp(&b.x));
    let mut segs: Vec<Seg> = Vec::new();
    for w in ws {
        let cy = w.y + w.h / 2.0;
        let h = w.h.max(1.0);
        let near = segs.iter_mut().find(|s| {
            let gap = w.x - s.end;
            (cy - s.cy).abs() < s.h.max(h) * 0.5 && gap > -s.h.max(h) * 0.5 && gap < s.h.max(h) * 1.5
        });
        match near {
            Some(s) => {
                s.text.push(' ');
                s.text.push_str(&w.text);
                s.end = s.end.max(w.x + w.w);
                s.h = s.h.max(h);
            }
            None => segs.push(Seg { text: w.text.clone(), x: w.x, end: w.x + w.w, cy, h }),
        }
    }
    // b lies to the right of a, beyond the icons.
    let right_of = |a: &Seg, b: &Seg| b.x - a.end >= a.h.max(b.h) * 1.5;
    let mut offsets = Vec::new();
    for a in &segs {
        for b in &segs {
            if right_of(a, b) && (b.cy - a.cy).abs() <= a.h.max(b.h) * 2.5 {
                offsets.push(b.cy - a.cy);
            }
        }
    }
    let fits = |a: &Seg, b: &Seg, d: f32| right_of(a, b) && (b.cy - a.cy - d).abs() < a.h.max(b.h) * 0.5;
    // The offset that pairs the most names; on a tie the smallest one.
    let mut best: Option<(usize, f32)> = None;
    for &d in &offsets {
        let score = segs.iter().filter(|a| segs.iter().any(|b| fits(a, b, d))).count();
        let better = match best {
            None => true,
            Some((s, bd)) => score > s || (score == s && d.abs() < bd.abs()),
        };
        if better {
            best = Some((score, d));
        }
    }
    let Some((_, d)) = best else { return Vec::new() };
    let mut order: Vec<usize> = (0..segs.len()).collect();
    order.sort_by(|&i, &j| segs[i].x.total_cmp(&segs[j].x));
    let mut used = vec![false; segs.len()];
    let mut out: Vec<Pair> = Vec::new();
    for &i in &order {
        if used[i] {
            continue;
        }
        let partner = (0..segs.len())
            .filter(|&j| j != i && !used[j] && fits(&segs[i], &segs[j], d))
            .min_by(|&j, &k| segs[j].x.total_cmp(&segs[k].x));
        if let Some(j) = partner {
            used[i] = true;
            used[j] = true;
            let a = &segs[i];
            out.push(Pair { left: a.text.clone(), right: segs[j].text.clone(), x: a.x, y: a.cy - a.h / 2.0, w: a.end - a.x, h: a.h });
        }
    }
    out.sort_by(|a, b| a.y.total_cmp(&b.y));
    out
}

/// A frame of the kill feed without what only looks like one.
pub struct View {
    pub pairs: Vec<Pair>,
    /// VALORANT names the player's killer ("KILLED BY <agent>"): the player died.
    pub died: bool,
}

/// Words of VALORANT's own screens that pair up like names (the menu, the combat report).
const UI_WORDS: &[&str] = &["voicechat", "textchat", "pings", "communications", "allowcommunications", "teamvoicevolume", "combatreport",
                            "outgoing", "creds", "killedby"];

/// Letters and digits only, small, without the corrections for names.
fn plain(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

/// The rows of a frame that are the kill feed. Not: the panel about the player's own death below it (its
/// killer and an icon pair up like a row, and would count as a death on the player's team), VALORANT's
/// menus over the game (in rows of "VOICE CHAT ... TEXT CHAT" they looked like kills).
pub fn view(words: &[Word]) -> View {
    let caps = |t: &str| t.starts_with('K') && t.chars().filter(|c| c.is_alphabetic()).all(|c| c.is_uppercase() || c == 'l');
    let killed_by = words.iter().filter(|w| {
        let t = normalize(&w.text);
        caps(&w.text) && (t.starts_with("kiiiedby")
            || (t == "kiiied" && words.iter().any(|v| {
                v.x > w.x && v.x - (w.x + w.w) < w.h * 2.0 && (v.y - w.y).abs() < w.h.max(v.h) * 0.6 && plain(&v.text).starts_with("by")
            })))
    }).map(|w| w.y).reduce(f32::min);
    let mut ps = pairs(words);
    if let Some(y) = killed_by {
        ps.retain(|p| p.y + p.h <= y);
    }
    ps.retain(|p| !UI_WORDS.contains(&plain(&p.left).as_str()) && !UI_WORDS.contains(&plain(&p.right).as_str()));
    // A menu or the scoreboard: the same row twice, or more rows than the kill feed shows.
    let mut seen = std::collections::HashSet::new();
    if ps.len() > 6 || ps.iter().any(|p| !seen.insert((normalize(&p.left), normalize(&p.right)))) {
        ps.clear();
    }
    View { pairs: ps, died: killed_by.is_some() }
}

/// (killer, victim) of each row, top row first.
#[cfg(test)]
pub fn rows(words: &[Word]) -> Vec<(String, String)> {
    pairs(words).into_iter().map(|p| (p.left, p.right)).collect()
}

fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .map(|c| match c {
            '0' => 'o',
            '1' | 'l' | '|' => 'i',
            '5' => 's',
            '8' => 'b',
            _ => c,
        })
        .collect()
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + (ca != cb) as usize).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// The multikill count VALORANT shows next to the player's own kills (II, III, IV, V; OCR
/// reads them as 11, 111, lV …). Not a name.
pub fn numeral(text: &str) -> Option<u32> {
    let t: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    if t.is_empty() || t.len() > 4 {
        return None;
    }
    let roman: String = t
        .iter()
        .map(|c| match c {
            'I' | 'i' | 'l' | '1' | '|' | '!' => 'I',
            'V' | 'v' => 'V',
            'X' | 'x' => 'X',
            _ => '?',
        })
        .collect();
    let n = match roman.as_str() {
        "I" => 1,
        "II" => 2,
        "III" => 3,
        "IV" => 4,
        "V" => 5,
        "VI" => 6,
        "VII" => 7,
        "VIII" => 8,
        "IX" => 9,
        "X" => 10,
        _ => return None,
    };
    Some(n)
}

/// Marks read from icons ("-", "_") and numbers (an FPS counter on screen): no letters.
fn junk(text: &str) -> bool {
    !text.chars().any(|c| c.is_alphabetic())
}

/// Is `text` (one side of a kill feed row) the player's name `name`? Stray words from icons
/// next to the name are skipped, up to two stray characters may stick to it, and in longer
/// names a letter may be misread. Short names must match exactly ("Luna" is not "Lunatic").
pub fn is_name(text: &str, name: &str) -> bool {
    let want: Vec<char> = normalize(name).chars().collect();
    if want.len() < 2 {
        return false;
    }
    let want_s: String = want.iter().collect();
    let words: Vec<String> = text.split_whitespace().map(normalize).filter(|w| !w.is_empty()).collect();
    for i in 0..words.len() {
        let mut span = String::new();
        for w in &words[i..] {
            span.push_str(w);
            let sc: Vec<char> = span.chars().collect();
            if sc.len() > want.len() + 4 {
                break;
            }
            if span == want_s {
                return true;
            }
            if want.len() >= 4 && sc.len() <= want.len() + 2 && span.contains(&want_s) {
                return true;
            }
            let allowed = if want.len() >= 10 { 2 } else { 1 };
            if want.len() >= 6 && levenshtein(&sc, &want) <= allowed {
                return true;
            }
        }
    }
    false
}

/// Same victim in two frames, for sure? Only one misread letter in longer names.
fn same_victim(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (ca, cb): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    ca.len().min(cb.len()) >= 6 && levenshtein(&ca, &cb) <= 1
}

/// Could two reads be the same name? OCR reads names with other alphabets differently in
/// every frame ("AinZ 世界は跪" -> "AinZ", "Ainz t*liåt", ...): a common start, one name inside
/// the other, mostly the same letters, or too little readable to tell them apart.
fn maybe_same(a: &str, b: &str) -> bool {
    let (ca, cb): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let short = ca.len().min(cb.len());
    if short < 3 {
        return true;
    }
    let prefix = ca.iter().zip(&cb).take_while(|(x, y)| x == y).count();
    if prefix >= 4 || (prefix >= 3 && short <= 4) || a.contains(b) || b.contains(a) {
        return true;
    }
    // The start of one inside the other (a stray letter in front: "eAinz").
    let head = |c: &[char]| c.iter().take(4).collect::<String>();
    if short >= 4 && (b.contains(&head(&ca)) || a.contains(&head(&cb))) {
        return true;
    }
    1.0 - levenshtein(&ca, &cb) as f32 / ca.len().max(cb.len()) as f32 >= 0.6
}

/// What the kill feed showed since the last frame.
#[derive(Debug, PartialEq)]
pub enum Seen {
    Kill,
    Death,
}

/// A row of the player's own kills, followed over the frames it is on screen.
struct Track {
    victim: String,
    first: Instant,
    last: Instant,
    reads: u32,
    counted: bool,
}

/// A row read within this time is still on screen (OCR misses it in some frames).
const VISIBLE: Duration = Duration::from_secs(3);
/// A row counts once it was read in a second frame within this time: a single frame may be
/// caught mid-animation and pair the wrong names.
const CONFIRM: Duration = Duration::from_millis(1500);

/// Turns kill feed rows into kills and deaths, each counted once.
#[derive(Default)]
pub struct Feed {
    tracks: Vec<Track>,
    /// Death row read once, waiting for a second read.
    death_seen: Option<Instant>,
    death: Option<Instant>,
    /// The panel about the player's death: when last seen, and in how many frames in a row.
    panel: Option<(Instant, u32)>,
}

impl Feed {
    /// `died`: VALORANT shows who killed the player.
    pub fn update(&mut self, rows: &[(String, String)], me: &str, now: Instant, died: bool) -> Vec<Seen> {
        self.tracks.retain(|t| {
            now.duration_since(t.last) < SAME_ROW && (t.counted || now.duration_since(t.first) <= CONFIRM)
        });
        let mut out = Vec::new();
        let mut mine = Vec::new();
        // The panel: a death once it was read in a second frame, and only once while it is shown.
        if died {
            let reads = match self.panel {
                Some((t, n)) if now.duration_since(t) <= VISIBLE => n + 1,
                _ => 1,
            };
            self.panel = Some((now, reads));
            if reads == 2 && self.death.map_or(true, |d| now.duration_since(d) > SAME_ROW) {
                self.death = Some(now);
                out.push(Seen::Death);
            }
        }
        let mut died = false;
        for (left, right) in rows {
            let (me_left, me_right) = (is_name(left, me), is_name(right, me));
            if me_left && !me_right {
                mine.push(normalize(right));
            } else if me_right && !me_left && left.chars().filter(|c| c.is_alphanumeric()).count() >= 2 {
                // A real killer name (Riot names have at least 3 characters), not a stray mark.
                died = true;
            }
        }
        // Each row belongs to at most one track: sure matches first, then likely ones.
        let mut used = vec![false; self.tracks.len()];
        let mut open: Vec<&String> = Vec::new();
        for v in &mine {
            let hit = (0..self.tracks.len()).find(|&i| !used[i] && same_victim(&self.tracks[i].victim, v));
            match hit {
                Some(i) => used[i] = true,
                None => open.push(v),
            }
            if let Some(i) = hit {
                self.read(i, now, &mut out);
            }
        }
        for v in open {
            let hit = (0..self.tracks.len())
                .filter(|&i| !used[i] && now.duration_since(self.tracks[i].last) <= VISIBLE && maybe_same(&self.tracks[i].victim, v))
                .max_by_key(|&i| self.tracks[i].last);
            match hit {
                Some(i) => {
                    used[i] = true;
                    self.read(i, now, &mut out);
                }
                None => {
                    self.tracks.push(Track { victim: v.clone(), first: now, last: now, reads: 1, counted: false });
                    used.push(true);
                }
            }
        }
        if died {
            match self.death_seen {
                Some(t) if now.duration_since(t) <= CONFIRM => {
                    self.death_seen = None;
                    if self.death.map_or(true, |d| now.duration_since(d) > SAME_ROW) {
                        self.death = Some(now);
                        out.push(Seen::Death);
                    }
                }
                _ => self.death_seen = Some(now),
            }
        }
        out
    }

    fn read(&mut self, i: usize, now: Instant, out: &mut Vec<Seen>) {
        let t = &mut self.tracks[i];
        t.last = now;
        t.reads += 1;
        if !t.counted && t.reads >= 2 {
            t.counted = true;
            out.push(Seen::Kill);
        }
    }
}

// ---------------------------------------------------------------- clutches
/// Team of a kill feed row's killer, from the row's color (green: the player's team, red: the
/// other team).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Team {
    Ally,
    Enemy,
}

/// A kill feed row with the killer's team where its color could be read.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub left: String,
    pub right: String,
    pub team: Option<Team>,
}

/// Color behind the killer's name: the pixels of its box without the white letters and dark
/// edges. `frame`: BGRA, `width` pixels per line.
pub fn team_at(frame: &[u8], width: u32, x: f32, y: f32, w: f32, h: f32) -> Option<Team> {
    // The rows are see-through: over the game the colors are muted (green ~ 76,102,92,
    // red ~ 122,75,69 in real frames).
    let (r, g, b) = avg_color(frame, width, x, y, w, h)?;
    if g > r + 15 && g + 15 >= b {
        Some(Team::Ally)
    } else if r > g + 30 && r > b + 25 {
        Some(Team::Enemy)
    } else {
        None
    }
}

/// Average color of a box without white letters and dark edges (None: too few such pixels).
pub fn avg_color(frame: &[u8], width: u32, x: f32, y: f32, w: f32, h: f32) -> Option<(i64, i64, i64)> {
    let height = frame.len() / (width as usize * 4).max(1);
    let (x0, x1) = (x.max(0.0) as usize, ((x + w) as usize).min(width as usize));
    let (y0, y1) = (y.max(0.0) as usize, ((y + h) as usize).min(height));
    let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
    for yy in y0..y1 {
        for xx in x0..x1 {
            let i = (yy * width as usize + xx) * 4;
            let (pb, pg, pr) = (frame[i] as u64, frame[i + 1] as u64, frame[i + 2] as u64);
            if pr.min(pg).min(pb) > 170 || pr.max(pg).max(pb) < 40 {
                continue;
            }
            r += pr;
            g += pg;
            b += pb;
            n += 1;
        }
    }
    if n < 20 {
        return None;
    }
    Some(((r / n) as i64, (g / n) as i64, (b / n) as i64))
}

/// A death in the current round, followed over the frames like the player's kills.
struct RoundDeath {
    victim: String,
    team: Team,
    /// The player's name was read as the killer (in any of the frames: once may be misread).
    by_me: bool,
    first: Instant,
    reads: u32,
    /// Its place in `Round::counted`.
    slot: Option<usize>,
}

/// Deaths per team in the current round, to see a clutch: the player is the last of the team, against
/// `n`, and kills all `n`. Counts only what was read in two frames; anything uncertain (a row missed, a
/// color not read, an enemy that died by somebody else's hand) leaves a clutch out rather than inventing one.
#[derive(Default)]
pub struct Round {
    deaths: Vec<RoundDeath>,
    /// Counted deaths: (team, the player's own kill, when first seen).
    counted: Vec<(Team, bool, Instant)>,
    allies_dead: u32,
    enemies_dead: u32,
    me_dead: bool,
    /// Enemies alive when the player became the last of the team.
    alone_vs: Option<u32>,
    /// Since when it looks won, and against how many (the player could still be traded).
    won_since: Option<(Instant, u32)>,
    won: bool,
}

/// Players per team in VALORANT's spike modes.
const TEAM: u32 = 5;
/// So long the player has to live after the last kill (a trade is no clutch), and once the round is over: so
/// long a death row or the panel needs for its second read.
const SURVIVE: Duration = Duration::from_secs(2);
const SURVIVE_OVER: Duration = Duration::from_millis(750);

impl Round {
    /// The player died (also when the kill feed row was not read: VALORANT named the killer).
    pub fn player_died(&mut self) {
        self.me_dead = true;
    }

    /// Returns Some(n) once, when a 1 v n clutch is won. `over`: VALORANT logged the end of the round (its
    /// last kill may still be read afterwards); the player lives through it, there is no need to wait.
    pub fn update(&mut self, rows: &[Row], me: &str, now: Instant, over: bool) -> Option<u32> {
        self.deaths.retain(|d| d.slot.is_some() || now.duration_since(d.first) <= CONFIRM);
        let mut used = vec![false; self.deaths.len()];
        for row in rows {
            // The player's own kills: the player's team, whatever the color looks like.
            let by_me = is_name(&row.left, me);
            let killer_team = if by_me { Some(Team::Ally) } else { row.team };
            let Some(killer_team) = killer_team else { continue };
            let victim = normalize(&row.right);
            if victim.is_empty() {
                continue;
            }
            let me_victim = is_name(&row.right, me);
            // The victim is on the other team, unless the killer is the victim (fall, own ability).
            let team = if me_victim {
                Team::Ally
            } else if same_victim(&normalize(&row.left), &victim) && !by_me {
                killer_team
            } else if killer_team == Team::Ally {
                Team::Enemy
            } else {
                Team::Ally
            };
            let hit = (0..self.deaths.len()).find(|&i| !used[i] && self.deaths[i].team == team && maybe_same(&self.deaths[i].victim, &victim));
            match hit {
                Some(i) => {
                    used[i] = true;
                    let d = &mut self.deaths[i];
                    d.reads += 1;
                    d.by_me |= by_me;
                    match d.slot {
                        Some(k) if k < self.counted.len() => self.counted[k].1 |= d.by_me && d.team == Team::Enemy,
                        Some(_) => {}
                        None if d.reads >= 2 => {
                            let (team, mine, first) = (d.team, d.by_me && !me_victim, d.first);
                            match (team, me_victim) {
                                (_, true) => self.me_dead = true,
                                (Team::Ally, false) => self.allies_dead += 1,
                                (Team::Enemy, false) => self.enemies_dead += 1,
                            }
                            // (The player's own death has no place among the team's.)
                            d.slot = Some(if me_victim { usize::MAX } else { self.counted.len() });
                            if !me_victim {
                                self.counted.push((team, mine, first));
                            }
                        }
                        None => {}
                    }
                }
                None => {
                    self.deaths.push(RoundDeath { victim, team, by_me, first: now, reads: 1, slot: None });
                    used.push(true);
                }
            }
        }
        if self.won || self.me_dead {
            self.won_since = None;
            return None;
        }
        // In the order they happened (a row may be counted a moment after a later one). Not the player.
        let mut order = self.counted.clone();
        order.sort_by_key(|d| d.2);
        let (mut allies, mut enemies, mut alone, mut mine_after, mut others_after) = (0, 0, None, 0, 0);
        for (team, by_me, _) in order {
            match team {
                Team::Ally => {
                    allies += 1;
                    if allies == TEAM - 1 {
                        alone = Some(TEAM - enemies.min(TEAM));
                    }
                }
                Team::Enemy if alone.is_some() && by_me => mine_after += 1,
                Team::Enemy if alone.is_some() => others_after += 1,
                Team::Enemy => enemies += 1,
            }
        }
        self.alone_vs = alone;
        // Five of the player's team dead: one of them was the player, read wrong.
        let clutch = alone.filter(|&n| n > 0 && allies < TEAM && others_after == 0 && mine_after >= n);
        let Some(n) = clutch else {
            self.won_since = None;
            return None;
        };
        let since = self.won_since.get_or_insert((now, n)).0;
        if now.duration_since(since) < if over { SURVIVE_OVER } else { SURVIVE } {
            return None;
        }
        self.won = true;
        Some(n)
    }
}

/// Rounds of the running match (VALORANT's log, "OnRoundEnded") and whether it is a mode with
/// rounds of 5 against 5 and a spike ("BombGameMode": competitive, unrated, swiftplay, spike
/// rush). Clutches only there: deathmatch modes have respawns.
static ROUND: AtomicU64 = AtomicU64::new(0);
static BOMB_MODE: AtomicBool = AtomicBool::new(false);
/// When the game logged the end of the last round.
static ROUND_END: Mutex<Option<Instant>> = Mutex::new(None);
/// A kill read this soon after the game logged the end of the round happened before it.
const LATE: Duration = Duration::from_secs(5);

/// Time between the end of a round and deciding the clip: the last kill of the round is read from the feed a
/// moment after the game logs the round's end (and, in rounds of 5 against 5, it may be a clutch).
fn round_grace() -> Duration {
    GRACE + if BOMB_MODE.load(Ordering::SeqCst) { Duration::from_secs(1) } else { Duration::ZERO }
}

/// A kill read at `now`, after the round's end (`ended`) or the player's death (`died`): it happened before
/// them, there is nothing more to wait for. (The round's only kill, read after the end was logged, found no
/// group to end then, and waited a minute into the next round.)
fn late_kill(now: Instant, ended: Option<Instant>, died: Option<Instant>) -> bool {
    ended.is_some_and(|t| now.saturating_duration_since(t) <= LATE) || died.is_some_and(|d| now.saturating_duration_since(d) <= GRACE)
}

/// Game mode from a log line ("/Game/GameModes/Bomb/BombGameMode..." -> "Bomb").
fn mode_of(line: &str) -> Option<&str> {
    let i = line.find("/Game/GameModes/")?;
    let mode = line[i + 16..].split('/').next()?;
    (!mode.is_empty() && !mode.starts_with('_')).then_some(mode)
}

// --------------------------------------------------------------------- OCR
fn ocr_engine() -> windows::core::Result<OcrEngine> {
    // English first: player names are Latin letters in most cases.
    Language::CreateLanguage(&HSTRING::from("en-US"))
        .and_then(|l| OcrEngine::TryCreateFromLanguage(&l))
        .or_else(|_| OcrEngine::TryCreateFromUserProfileLanguages())
}

/// Longest side of a picture Windows' text recognition reads. (Unknown: no limit, as before. Never below
/// what a 1440p window needs: that reads well as it is.)
fn ocr_max() -> u32 {
    OcrEngine::MaxImageDimension().map_or(u32::MAX, |m| m.max(2048))
}

/// The kill feed in a window of `w` x `h`: what to cut off (left, top, right, bottom), and the size of the
/// picture for the text recognition, at most `max` on each side.
fn feed_area(w: u32, h: u32, max: u32) -> ((u32, u32, u32, u32), (u32, u32)) {
    let (l, t) = ((w as f64 * AREA.0) as u32, (h as f64 * AREA.1) as u32);
    let (r, b) = ((w as f64 * (1.0 - AREA.2)) as u32, (h as f64 * (1.0 - AREA.3)) as u32);
    let (rw, rh) = (w - l - r, h - t - b);
    // Small text reads better a bit enlarged; in a very wide window (ultrawide) only as far as the recognition
    // takes it (a bigger picture it does not read at all).
    let mut scale = if h <= 1440 { 2.0 } else { 1.0 };
    let side = rw.max(rh).max(1) as f64;
    if side * scale > max as f64 {
        scale = max as f64 / side;
    }
    ((l, t, r, b), (((rw as f64 * scale) as u32).min(max) & !1, ((rh as f64 * scale) as u32).min(max) & !1))
}

fn recognize(engine: &OcrEngine, bgra: &[u8], width: u32, height: u32) -> windows::core::Result<Vec<Word>> {
    let writer = DataWriter::new()?;
    writer.WriteBytes(bgra)?;
    let buffer = writer.DetachBuffer()?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer, BitmapPixelFormat::Bgra8, width as i32, height as i32, BitmapAlphaMode::Premultiplied)?;
    let result = engine.RecognizeAsync(&bitmap)?.get()?;
    let mut words = Vec::new();
    for line in result.Lines()? {
        for w in line.Words()? {
            let r = w.BoundingRect()?;
            words.push(Word { text: w.Text()?.to_string(), x: r.X, y: r.Y, w: r.Width, h: r.Height });
        }
    }
    Ok(words)
}

// ------------------------------------------------------------- round ends
fn log_path() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join(r"VALORANT\Saved\Logs\ShooterGame.log")
}

/// The last game mode named in a log so far (a match that already runs). Line by line: the log of a
/// long evening is big.
fn last_mode(f: &mut std::fs::File) -> Option<String> {
    f.seek(SeekFrom::Start(0)).ok()?;
    let mut reader = BufReader::with_capacity(256 * 1024, f);
    let (mut raw, mut mode) = (Vec::new(), None);
    while reader.read_until(b'\n', &mut raw).unwrap_or(0) > 0 {
        if let Some(m) = mode_of(&String::from_utf8_lossy(&raw)) {
            mode = Some(m.to_string());
        }
        raw.clear();
    }
    mode
}

/// Follow VALORANT's log while it runs and end the kill group when a round ends.
fn round_watch(active: ActiveFn, window: WindowFn) {
    let mut pos: u64 = 0;
    let mut follows = false;
    // The game mode last written to our log: a match start names it several times.
    let mut told_mode = String::new();
    loop {
        std::thread::sleep(Duration::from_millis(500));
        if window().is_none() {
            follows = false;
            std::thread::sleep(Duration::from_millis(1500));
            continue;
        }
        let Ok(mut f) = std::fs::File::open(log_path()) else { continue };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if !follows {
            follows = true;
            if let Some(mode) = last_mode(&mut f) {
                BOMB_MODE.store(mode == "Bomb", Ordering::SeqCst);
            }
            pos = len;
        }
        if len < pos {
            pos = 0; // new game session, new log
            BOMB_MODE.store(false, Ordering::SeqCst);
        }
        if len == pos || f.seek(SeekFrom::Start(pos)).is_err() {
            continue;
        }
        let mut reader = BufReader::new(&mut f);
        let mut raw = Vec::new();
        while reader.read_until(b'\n', &mut raw).unwrap_or(0) > 0 {
            if raw.last() != Some(&b'\n') {
                break; // a line that is still being written: with the next look
            }
            pos += raw.len() as u64;
            let line = String::from_utf8_lossy(&raw);
            if let Some(mode) = mode_of(&line) {
                if mode != told_mode {
                    log::info!("valorant: game mode {mode}");
                    told_mode = mode.to_string();
                }
                BOMB_MODE.store(mode == "Bomb", Ordering::SeqCst);
            }
            // The last round of a match is logged as the end of the match, not of the round. (Twice in the same moment,
            // in two lines of the game's log: one end.)
            let again = ROUND_END.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|t| t.elapsed() < Duration::from_secs(1));
            if (line.contains("OnRoundEnded") || line.contains("Match Ended:")) && !again {
                ROUND.fetch_add(1, Ordering::SeqCst);
                *ROUND_END.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                if active() {
                    log::info!("valorant: round ended");
                    events::finish_in(Game::Valorant, round_grace());
                }
            }
            raw.clear();
        }
    }
}

// ----------------------------------------------------------------- capture
/// Read the kill feed of VALORANT's window until it closes or auto clips stop.
/// `feed`: kept over the sessions (a row still on screen when the reading starts again is no new kill).
fn session(hwnd: isize, ffmpeg: PathBuf, me: &NameFn, window: &WindowFn, active: &ActiveFn, feed: &mut Feed) -> Result<(), String> {
    let (w, h) = crate::display::window_size(hwnd).ok_or("no window")?;
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    let engine = ocr_engine().map_err(|e| format!("OCR: {e}"))?;
    let ((l, t, r, b), (ow, oh)) = feed_area(w, h, ocr_max());
    let src = format!("gfxcapture=hwnd={hwnd}:max_framerate=4:capture_cursor=0:crop_left={l}:crop_top={t}:crop_right={r}:crop_bottom={b}");
    // (Four small pictures a second: one thread is plenty, and the game comes first.)
    let mut child = low_command(&ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-filter_threads", "1", "-filter_complex_threads", "1", "-threads", "1", "-f", "lavfi", "-i", &src, "-vf",
               &format!("hwdownload,format=bgra,scale={ow}:{oh}:flags=bicubic"),
               // Real frames only: after a pause (game in the background) ffmpeg would fill the gap with thousands of old ones.
               "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "bgra", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    kill_with_app(&child);
    let mut out = child.stdout.take().ok_or("no pipe")?;
    // While the game shows nothing (minimized, or it blocks the capture), no picture comes: somebody else
    // has to notice that it is over, or that the window has another size.
    let child = Arc::new(Mutex::new(child));
    // `stopped`: the guard ended it.
    let (over, stopped) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let guard = std::thread::spawn({
        let (child, over, stopped, window, active) = (child.clone(), over.clone(), stopped.clone(), window.clone(), active.clone());
        move || {
            let mut other = 0;
            while !over.load(Ordering::SeqCst) {
                std::thread::park_timeout(Duration::from_secs(1));
                use crate::display::{in_front, minimized, resized, window_size};
                let resized = !minimized(hwnd) && in_front(hwnd) && window_size(hwnd).is_some_and(|s| resized(s, (w, h)));
                other = if resized { other + 1 } else { 0 };
                if other >= 3 || !active() || window() != Some(hwnd) {
                    stopped.store(true, Ordering::SeqCst);
                    let _ = child.lock().unwrap().kill();
                    return;
                }
            }
        }
    });
    log::info!("valorant: reading kill feed ({ow}x{oh})");
    let mut frame = vec![0u8; (ow * oh * 4) as usize];
    let mut round = Round::default();
    let (mut round_no, mut round_change) = (ROUND.load(Ordering::SeqCst), None::<Instant>);
    let mut pictures = false;
    let result = loop {
        if out.read_exact(&mut frame).is_err() {
            // Over before the first picture, and not because it was ended here: the capture does not work (not
            // tried again every 2 s, without a word).
            break if !pictures && !stopped.load(Ordering::SeqCst) { Err("the capture ended without a picture".to_string()) } else { Ok(()) };
        }
        pictures = true;
        if !active() || window() != Some(hwnd) {
            break Ok(());
        }
        let name = me();
        if name.trim().is_empty() {
            continue;
        }
        let Ok(words) = recognize(&engine, &frame, ow, oh) else { continue };
        let now = Instant::now();
        let View { pairs: found, died } = view(&words);
        let rows: Vec<(String, String)> = found.iter().map(|p| (p.left.clone(), p.right.clone())).collect();
        for seen in feed.update(&rows, &name, now, died) {
            match seen {
                // Kills of a round belong together: the group ends with the round or the death,
                // the long wait only covers a missed round end.
                Seen::Kill => {
                    events::kill(Game::Valorant, None, false, Duration::from_secs(60));
                    if late_kill(now, *ROUND_END.lock().unwrap_or_else(|e| e.into_inner()), feed.death) {
                        // (Decided a moment after it, also if the round's end planned that sooner: a clutch it
                        // makes is seen only then.)
                        events::decide_in(Game::Valorant, round_grace());
                    }
                }
                Seen::Death => {
                    log::info!("valorant: death");
                    round.player_died();
                    events::finish_in(Game::Valorant, GRACE);
                }
            }
        }
        // A new round a few seconds after the game logged it (the last kills are still read).
        let r = ROUND.load(Ordering::SeqCst);
        if r != round_no {
            match round_change {
                None => round_change = Some(now),
                Some(t) if now.duration_since(t) >= Duration::from_secs(3) => {
                    round = Round::default();
                    round_no = r;
                    round_change = None;
                }
                _ => {}
            }
        }
        if BOMB_MODE.load(Ordering::SeqCst) {
            let teams: Vec<Row> = found
                .iter()
                .map(|p| Row { left: p.left.clone(), right: p.right.clone(), team: team_at(&frame, ow, p.x, p.y, p.w, p.h) })
                .collect();
            // (Until the new round begins: the last kill is often read after the round's end.)
            if let Some(n) = round.update(&teams, &name, now, round_change.is_some()) {
                events::clutch(Game::Valorant, n);
            }
        }
    };
    over.store(true, Ordering::SeqCst);
    guard.thread().unpark();
    let _ = guard.join();
    let mut child = child.lock().unwrap();
    let _ = child.kill();
    let _ = child.wait();
    result
}

pub fn start(active: ActiveFn, window: WindowFn, me: NameFn, ffmpeg: PathFn) {
    let (a, w) = (active.clone(), window.clone());
    std::thread::spawn(move || round_watch(a, w));
    std::thread::spawn(move || {
        let mut feed = Feed::default();
        // The window whose failure was told (once per window), and the pause after failures (longer while they go on).
        let (mut told, mut pause) = (None, Duration::ZERO);
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let (Some(hwnd), Some(ff)) = (window(), ffmpeg()) else { continue };
            if !active() || me().trim().is_empty() {
                continue;
            }
            // Minimized, or closing (the process still runs a moment): nothing to read, and nothing to tell.
            if crate::display::minimized(hwnd) || crate::display::window_size(hwnd).is_none() {
                continue;
            }
            match session(hwnd, ff, &me, &window, &active, &mut feed) {
                Ok(()) => pause = Duration::ZERO,
                Err(e) => {
                    if told != Some(hwnd) {
                        told = Some(hwnd);
                        pause = Duration::ZERO;
                        log::warn!("valorant kill feed: {e}");
                    }
                    pause = (pause * 2).clamp(Duration::from_secs(5), Duration::from_secs(60));
                    std::thread::sleep(pause);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, x: f32, y: f32) -> Word {
        Word { text: text.into(), x, y, w: text.len() as f32 * 9.0, h: 18.0 }
    }

    #[test]
    fn rows_split_killer_and_victim() {
        let words = vec![
            word("Test", 10.0, 10.0), word("Player", 50.0, 11.0), word("Bot", 260.0, 9.0), word("A", 290.0, 10.0),
            word("Enemy", 30.0, 52.0), word("TestPlayer", 240.0, 51.0),
            word("lonely", 100.0, 95.0),
        ];
        let r = rows(&words);
        assert_eq!(r, vec![("Test Player".into(), "Bot A".into()), ("Enemy".into(), "TestPlayer".into())]);
    }

    #[test]
    fn names_tolerate_ocr_mistakes() {
        assert!(is_name("TestPIayer", "TestPlayer"));
        assert!(is_name("Test Player", "TestPlayer"));
        assert!(is_name("Ka1zen", "Kaizen"));
        assert!(!is_name("Enemy", "TestPlayer"));
        assert!(!is_name("Bo", "Bob"));
        // Short names exactly; stray words from icons next to it do not matter.
        assert!(is_name("Luna", "Luna") && is_name("h Luna", "Luna") && is_name("hLuna", "Luna"));
        assert!(!is_name("Lunatic", "Luna") && !is_name("Lina", "Luna") && !is_name("Leloch", "Luna"));
        // The multikill count is no name.
        assert_eq!((numeral("111"), numeral("11"), numeral("lV"), numeral("V"), numeral("Luna")), (Some(3), Some(2), Some(4), Some(5), None));
    }

    #[test]
    fn feed_counts_each_kill_once() {
        let mut f = Feed::default();
        let t0 = Instant::now();
        let me = "TestPlayer";
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let row = |l: &str, r: &str| (l.to_string(), r.to_string());
        // A row counts once it is read in a second frame, and only once.
        let one = vec![row("TestPlayer", "BotA")];
        assert_eq!(f.update(&one, me, ms(0), false), vec![]);
        assert_eq!(f.update(&one, me, ms(250), false), vec![Seen::Kill]);
        assert_eq!(f.update(&one, me, ms(500), false), vec![]);
        let two = vec![one[0].clone(), row("TestPIayer", "BotB")];
        assert_eq!(f.update(&two, me, ms(1000), false), vec![]);
        assert_eq!(f.update(&two, me, ms(1250), false), vec![Seen::Kill]);
        assert_eq!(f.update(&two, me, ms(4000), false), vec![]);
        // A name in another alphabet, read differently in every frame, is one kill.
        for (i, v) in ["AinZ t*liåt", "AinZ", "_ - Ainz t!$liåt", "Ainz", "e Ainz"].iter().enumerate() {
            let k = f.update(&[row("TestPlayer", v)], me, ms(5000 + 250 * i as u64), false);
            assert_eq!(k, if i == 1 { vec![Seen::Kill] } else { vec![] }, "{v}");
        }
        // A wrong pair from a single frame (caught mid-animation) does not count.
        assert_eq!(f.update(&[row("TestPlayer", "Hush")], me, ms(7000), false), vec![]);
        assert_eq!(f.update(&[], me, ms(7250), false), vec![]);
        assert_eq!(f.update(&[], me, ms(9000), false), vec![]);
        // Death: also read twice.
        let dead = vec![row("Enemy", "TestPlayer")];
        assert_eq!(f.update(&dead, me, ms(9250), false), vec![]);
        assert_eq!(f.update(&dead, me, ms(9500), false), vec![Seen::Death]);
        assert_eq!(f.update(&dead, me, ms(10000), false), vec![]);
    }

    #[test]
    fn clutch_one_against_three() {
        let me = "Luna";
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let row = |l: &str, r: &str, team: Team| Row { left: l.into(), right: r.into(), team: Some(team) };
        let mut round = Round::default();
        let mut t = 0;
        // Each row is read twice (two frames), like on screen.
        let mut feed = |round: &mut Round, rows: Vec<Row>| {
            let a = round.update(&rows, me, ms(t), false);
            let b = round.update(&rows, me, ms(t + 250), false);
            t += 1000;
            a.or(b)
        };
        // Two enemies die, then all four teammates: Luna alone against three.
        assert_eq!(feed(&mut round, vec![row("Vulpes", "Hush", Team::Ally), row("Chamber", "Leloch", Team::Ally)]), None);
        for ally in ["Vulpes", "Chamber", "Nakumotte", "Ahri"] {
            assert_eq!(feed(&mut round, vec![row("AinZ", ally, Team::Enemy)]), None);
        }
        assert_eq!(round.alone_vs, Some(3));
        assert_eq!(feed(&mut round, vec![row("Luna", "AinZ", Team::Ally)]), None);
        assert_eq!(feed(&mut round, vec![row("Luna", "skiper", Team::Ally)]), None);
        assert_eq!(feed(&mut round, vec![row("Luna", "Niedzwiedzica", Team::Ally)]), None, "she could still be traded");
        assert_eq!(feed(&mut round, vec![row("Luna", "Niedzwiedzica", Team::Ally)]), None);
        assert_eq!(feed(&mut round, vec![]), Some(3), "alive two seconds after the last kill");
        assert_eq!(feed(&mut round, vec![row("Luna", "Niedzwiedzica", Team::Ally)]), None, "only once");
        let alone = |round: &mut Round, feed: &mut dyn FnMut(&mut Round, Vec<Row>) -> Option<u32>| {
            for ally in ["Vulpes", "Chamber", "Nakumotte", "Ahri"] {
                assert_eq!(feed(round, vec![row("AinZ", ally, Team::Enemy)]), None);
            }
        };
        // The last enemy dies by somebody else's hand (a teammate's ability, the spike, a menu read as a row): no clutch.
        let mut round = Round::default();
        alone(&mut round, &mut feed);
        for (killer, enemy) in [("Luna", "AinZ"), ("Luna", "skiper"), ("Luna", "Leloch"), ("Luna", "Hush"), ("Vulpes", "Niedzwiedzica")] {
            feed(&mut round, vec![row(killer, enemy, Team::Ally)]);
        }
        for _ in 0..4 {
            assert_eq!(feed(&mut round, vec![]), None);
        }
        // The round ends right after the last kill: no need to wait.
        let mut round = Round::default();
        alone(&mut round, &mut feed);
        for enemy in ["AinZ", "skiper", "Leloch", "Hush"] {
            feed(&mut round, vec![row("Luna", enemy, Team::Ally)]);
        }
        assert_eq!(feed(&mut round, vec![row("Luna", "Niedzwiedzica", Team::Ally)]), None);
        assert_eq!(round.update(&[], me, ms(5_000_000), true), Some(5));
        assert_eq!(round.update(&[], me, ms(5_000_250), true), None, "only once");
        assert_eq!(feed(&mut round, vec![]), None, "only once");
        // The round is over, the last kill counted just now: a moment for a death read late (a trade).
        // (Four enemies and four teammates die, then the player is alone against one.)
        let at = |n: u64| ms(3_000_000 + n);
        let one_left = |round: &mut Round| {
            for (i, (killer, victim, team)) in [("Vulpes", "skiper", Team::Ally), ("Vulpes", "Leloch", Team::Ally), ("Vulpes", "Hush", Team::Ally),
                                                ("Vulpes", "Niedzwiedzica", Team::Ally), ("AinZ", "Vulpes", Team::Enemy), ("AinZ", "Chamber", Team::Enemy),
                                                ("AinZ", "Nakumotte", Team::Enemy), ("AinZ", "Ahri", Team::Enemy)].into_iter().enumerate() {
                round.update(&[row(killer, victim, team)], me, at(500 * i as u64), false);
                round.update(&[row(killer, victim, team)], me, at(500 * i as u64 + 250), false);
            }
        };
        let mut round = Round::default();
        one_left(&mut round);
        assert_eq!(round.alone_vs, Some(1));
        round.update(&[row("Luna", "AinZ", Team::Ally)], me, at(5000), true);
        assert_eq!(round.update(&[row("Luna", "AinZ", Team::Ally)], me, at(5250), true), None);
        assert_eq!(round.update(&[row("Luna", "AinZ", Team::Ally)], me, at(6000), true), Some(1), "a moment later");
        let mut round = Round::default();
        one_left(&mut round);
        round.update(&[row("Luna", "AinZ", Team::Ally)], me, at(5000), true);
        round.update(&[row("Luna", "AinZ", Team::Ally), row("Hush", "Luna", Team::Enemy)], me, at(5250), true);
        assert_eq!(round.update(&[row("Hush", "Luna", Team::Enemy)], me, at(5500), true), None, "traded");
        assert_eq!(round.update(&[], me, at(7000), true), None);
        // Not if the round ends without it (or with the player dead).
        let mut round = Round::default();
        alone(&mut round, &mut feed);
        assert_eq!(round.update(&[], me, ms(6_000_000), true), None);
        // The player's name misread in one of the frames of a kill: still the player's kill.
        let mut round = Round::default();
        let at = |n: u64| ms(2_000_000 + n);
        for (i, ally) in ["Vulpes", "Chamber", "Nakumotte", "Ahri"].into_iter().enumerate() {
            round.update(&[row("AinZ", ally, Team::Enemy)], me, at(1000 * i as u64), false);
            round.update(&[row("AinZ", ally, Team::Enemy)], me, at(1000 * i as u64 + 250), false);
        }
        round.update(&[row("Lun4", "AinZ", Team::Ally)], me, at(5000), false);
        round.update(&[row("Luna", "AinZ", Team::Ally)], me, at(5250), false);
        for (i, enemy) in ["skiper", "Leloch", "Hush", "Niedzwiedzica"].into_iter().enumerate() {
            round.update(&[row("Luna", enemy, Team::Ally)], me, at(6000 + 1000 * i as u64), false);
            round.update(&[row("Luna", enemy, Team::Ally)], me, at(6250 + 1000 * i as u64), false);
        }
        assert_eq!(round.update(&[], me, at(10_500), true), Some(5));
        // Traded: the player dies right after the last kill.
        let mut round = Round::default();
        alone(&mut round, &mut feed);
        for enemy in ["AinZ", "skiper", "Leloch", "Hush", "Niedzwiedzica"] {
            feed(&mut round, vec![row("Luna", enemy, Team::Ally)]);
        }
        round.player_died();
        for _ in 0..4 {
            assert_eq!(feed(&mut round, vec![]), None);
        }
        // Five of the team dead: one of them was the player (her name read wrong).
        let mut round = Round::default();
        alone(&mut round, &mut feed);
        feed(&mut round, vec![row("Chicao", "Liar", Team::Enemy)]);
        for enemy in ["AinZ", "skiper", "Leloch", "Hush", "Niedzwiedzica"] {
            feed(&mut round, vec![row("Luna", enemy, Team::Ally)]);
        }
        for _ in 0..4 {
            assert_eq!(feed(&mut round, vec![]), None);
        }
        // An enemy that died before the player was alone, but was counted a moment later (read in fewer frames).
        let mut round = Round::default();
        let at = |n: u64| ms(1_000_000 + n);
        for (i, ally) in ["Vulpes", "Chamber", "Nakumotte"].into_iter().enumerate() {
            round.update(&[row("AinZ", ally, Team::Enemy)], me, at(1000 * i as u64), false);
            round.update(&[row("AinZ", ally, Team::Enemy)], me, at(1000 * i as u64 + 250), false);
        }
        round.update(&[row("Ahri", "Hush", Team::Ally)], me, at(5000), false);
        round.update(&[row("AinZ", "Ahri", Team::Enemy)], me, at(5100), false);
        round.update(&[row("AinZ", "Ahri", Team::Enemy)], me, at(5350), false);
        round.update(&[row("Ahri", "Hush", Team::Ally)], me, at(6000), false);
        assert_eq!(round.alone_vs, Some(4));

        // The player dies: no clutch, even if the team wins.
        let mut round = Round::default();
        for ally in ["Vulpes", "Chamber", "Nakumotte", "Ahri"] {
            feed(&mut round, vec![row("AinZ", ally, Team::Enemy)]);
        }
        feed(&mut round, vec![row("Hush", "Luna", Team::Enemy)]);
        for enemy in ["AinZ", "skiper", "Leloch", "Hush", "Niedzwiedzica"] {
            assert_eq!(feed(&mut round, vec![row("Vulpes", enemy, Team::Ally)]), None);
        }
        // A row read in one frame only, or without a color, counts nothing.
        let mut round = Round::default();
        for ally in ["Vulpes", "Chamber", "Nakumotte", "Ahri"] {
            round.update(&[row("AinZ", ally, Team::Enemy)], me, ms(t), false);
            t += 3000;
        }
        round.update(&[Row { left: "AinZ".into(), right: "Vulpes".into(), team: None }], me, ms(t), false);
        assert_eq!((round.allies_dead, round.alone_vs), (0, None));
    }

    #[test]
    fn team_from_row_color() {
        // 40 x 20 pixels: teal background with white letters, and red.
        let frame = |bg: [u8; 3]| {
            let mut f = Vec::new();
            for y in 0..20 {
                for x in 0..40 {
                    let text = (x % 7 == 0) && (5..15).contains(&y);
                    let [r, g, b] = if text { [250, 250, 250] } else { bg };
                    f.extend_from_slice(&[b, g, r, 255]);
                }
            }
            f
        };
        assert_eq!(team_at(&frame([70, 165, 140]), 40, 0.0, 0.0, 40.0, 20.0), Some(Team::Ally));
        assert_eq!(team_at(&frame([215, 80, 90]), 40, 0.0, 0.0, 40.0, 20.0), Some(Team::Enemy));
        assert_eq!(team_at(&frame([120, 120, 120]), 40, 0.0, 0.0, 40.0, 20.0), None);
        assert_eq!(mode_of("[x]LogGameFlow: /Game/GameModes/Bomb/BombGameMode.BombGameMode_C"), Some("Bomb"));
        assert_eq!(mode_of("/Game/GameModes/_Development/Swiftplay_EoRCredits_GameMode"), None);
        assert_eq!(mode_of("/Game/GameModes/Deathmatch/DeathmatchGameMode.X"), Some("Deathmatch"));
    }

    #[test]
    fn menus_and_the_death_panel_are_no_kill_feed() {
        let w = |text: &str, x: f32, y: f32| Word { text: text.into(), x, y, w: text.len() as f32 * 11.0, h: 20.0 };
        // VALORANT's menu over the game (from a real frame).
        let menu: Vec<Word> = [56.0, 140.0, 226.0].iter().flat_map(|&y| [w("VOICE", 56.0, y), w("CHAT", 114.0, y), w("TEXTCHAT", 300.0, y), w("PINGS", 564.0, y)])
            .chain([w("ALLOW", 188.0, 10.0), w("COMMUNICATIONS", 277.0, 10.0), w("TEAM", 841.0, 10.0), w("VOICE", 911.0, 10.0), w("VOLUME", 981.0, 10.0)])
            .collect();
        assert!(!pairs(&menu).is_empty());
        assert!(view(&menu).pairs.is_empty() && !view(&menu).died, "{:?}", view(&menu).pairs.iter().map(|p| (p.left.clone(), p.right.clone(), p.y)).collect::<Vec<_>>());
        // The player's death: the panel below the kill feed is no row, the row above it stays.
        let dead = vec![w("Chicao", 888.0, 108.0), w("Luna", 1293.0, 108.0), w("KILLED", 1001.0, 344.0), w("BY", 1079.0, 344.0), w("CHAMBER", 1114.0, 344.0),
                        w("Chicao", 728.0, 585.0), w("Liar", 1449.0, 587.0)];
        let v = view(&dead);
        assert!(v.died);
        assert_eq!(v.pairs.iter().map(|p| (p.left.as_str(), p.right.as_str())).collect::<Vec<_>>(), [("Chicao", "Luna")]);
        assert!(view(&[w("KILLEDBY", 1001.0, 344.0), w("CHAMBER", 1114.0, 344.0)]).died);
        assert!(view(&[w("KILLED", 1001.0, 344.0), w("BYEHAMBER", 1079.0, 344.0)]).died);
        // Rows of the combat report.
        assert!(view(&[w("OUTGOING", 100.0, 50.0), w("COMBAT REPORT", 400.0, 50.0), w("CREDS", 100.0, 120.0), w("PING", 400.0, 120.0)]).pairs.is_empty());
        // The kill feed itself, also a player who is called like a word ("Killer").
        let feed = vec![w("Killer", 700.0, 100.0), w("Luna", 1000.0, 100.0), w("Luna", 700.0, 140.0), w("Bot", 1000.0, 140.0)];
        let v = view(&feed);
        assert!(!v.died && v.pairs.len() == 2);
        let mut f = Feed::default();
        let t0 = Instant::now();
        assert!(f.update(&[], "Luna", t0, true).is_empty() && f.update(&[], "Luna", t0 + Duration::from_millis(250), true) == [Seen::Death]);
        // However long it is shown: one death. The next one is a new death.
        for i in 2..80 {
            assert!(f.update(&[], "Luna", t0 + Duration::from_millis(250 * i), true).is_empty());
        }
        let later = t0 + Duration::from_secs(60);
        assert!(f.update(&[], "Luna", later, true).is_empty() && f.update(&[], "Luna", later + Duration::from_millis(250), true) == [Seen::Death]);
        // A player called like the panel is no death.
        assert!(!view(&[w("KilledByLuna", 700.0, 100.0), w("Bot", 1000.0, 100.0)]).died);
        assert!(view(&[w("KIILED", 1001.0, 344.0), w("BY", 1079.0, 344.0)]).died && view(&[w("KIlLED", 1001.0, 344.0), w("BY", 1079.0, 344.0)]).died);
    }

    #[test]
    fn multikill_count_is_no_killer() {
        // "III" next to the player's own kill, read as "111" and a bit higher than the names:
        // it must not turn into "111 killed TestPlayer".
        let words = vec![word("111", 702.0, 123.0), word("TestPlayer", 873.0, 116.0), word("-", 1100.0, 120.0)];
        assert!(rows(&words).is_empty());
        let words = vec![word("111", 702.0, 123.0), word("TestPlayer", 873.0, 118.0), word("Bot", 1258.0, 120.0)];
        assert_eq!(rows(&words), vec![("TestPlayer".to_string(), "Bot".to_string())]);
    }

    #[test]
    fn a_kill_read_after_the_round_or_the_death_ends_the_group() {
        let (t0, s) = (Instant::now(), Duration::from_secs);
        // Nothing ended: the round goes on.
        assert!(!late_kill(t0 + s(30), None, None));
        // Read a moment after the end was logged, or after the player's death: it happened before them.
        assert!(late_kill(t0 + s(3), Some(t0), None) && late_kill(t0 + s(1), None, Some(t0)));
        // In the next round, or long after the death (revived): a kill of its own.
        assert!(!late_kill(t0 + s(30), Some(t0), Some(t0)) && !late_kill(t0 + s(3), None, Some(t0)));
    }

    #[test]
    fn feed_area_fits_the_text_recognition() {
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }
        println!("OcrEngine::MaxImageDimension() = {:?}", OcrEngine::MaxImageDimension());
        let max = ocr_max();
        // As it always was: crop and picture size.
        let old = |w: u32, h: u32| {
            let (l, t) = ((w as f64 * AREA.0) as u32, (h as f64 * AREA.1) as u32);
            let (r, b) = ((w as f64 * (1.0 - AREA.2)) as u32, (h as f64 * (1.0 - AREA.3)) as u32);
            let (rw, rh) = (w - l - r, h - t - b);
            let scale = if h <= 1440 { 2.0 } else { 1.0 };
            ((l, t, r, b), (((rw as f64 * scale) as u32) & !1, ((rh as f64 * scale) as u32) & !1))
        };
        // 1080p and 1440p (and whatever fits): not a pixel different.
        assert_eq!(feed_area(1920, 1080, max), ((1152, 54, 9, 691), (1518, 670)));
        assert_eq!(feed_area(2560, 1440, max), ((1536, 72, 12, 921), (2024, 894)));
        for (w, h) in [(1920, 1080), (2560, 1440), (1280, 720), (1600, 900), (1680, 1050), (1920, 1200), (3840, 2160), (2560, 1600)] {
            assert_eq!(feed_area(w, h, max), old(w, h), "{w}x{h}");
        }
        // Ultrawide: the same part of the window, the picture never bigger than the recognition reads.
        for (w, h) in [(2560, 1080), (3440, 1440), (3840, 1600), (5120, 1440), (5120, 2160), (7680, 2160)] {
            for m in [max, 2048] {
                let (crop, (ow, oh)) = feed_area(w, h, m);
                assert!(crop == old(w, h).0 && ow > 0 && oh > 0 && ow <= m && oh <= m && ow % 2 == 0 && oh % 2 == 0, "{w}x{h} max {m}: {ow}x{oh}");
                println!("{w}x{h}, max {m}: {ow}x{oh} (before {:?})", old(w, h).1);
            }
        }
        // Smaller, in the same shape.
        let (_, (ow, oh)) = feed_area(3440, 1440, 2000);
        assert!((1996..=2000).contains(&ow) && (oh as f64 - 447.0 * ow as f64 / 1359.0).abs() <= 3.0, "{ow}x{oh}");
    }

    /// A recorded VALORANT clip through the same capture size, OCR and feed as in the game.
    /// Not part of the normal run (needs a clip):
    /// CLIPTOOL_VALO_CLIP=<mp4> CLIPTOOL_VALO_NAME=<riot name> cargo test --release real_clip -- --ignored --nocapture
    /// Optional CLIPTOOL_VALO_KILLS=<n> checks the count.
    #[test]
    #[ignore]
    fn real_clip() {
        let (Ok(clip), Ok(name)) = (std::env::var("CLIPTOOL_VALO_CLIP"), std::env::var("CLIPTOOL_VALO_NAME")) else { return };
        let ff = crate::util::find_ffmpeg("").unwrap();
        let p = crate::exports::probe(&ff, std::path::Path::new(&clip)).unwrap();
        let (w, h) = (p.width, p.height);
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }
        let ((l, t, r, b), (ow, oh)) = feed_area(w, h, ocr_max());
        let (rw, rh) = (w - l - r, h - t - b);
        let raw = crate::util::hidden_command(&ff)
            .args(["-v", "error", "-i", &clip, "-vf",
                   &format!("fps=4,crop={rw}:{rh}:{l}:{t},scale={ow}:{oh}:flags=bicubic,format=bgra"), "-f", "rawvideo", "pipe:1"])
            .output()
            .unwrap()
            .stdout;
        let engine = ocr_engine().unwrap();
        let size = (ow * oh * 4) as usize;
        let t0 = Instant::now();
        let mut feed = Feed::default();
        let mut round = Round::default();
        let mut kills = 0;
        for (i, frame) in raw.chunks_exact(size).enumerate() {
            let words = recognize(&engine, frame, ow, oh).unwrap();
            let rs: Vec<(String, String)> = view(&words).pairs.into_iter().map(|p| (p.left, p.right)).collect();
            let at = i as f64 / 4.0;
            if std::env::var("CLIPTOOL_VALO_WORDS").ok().and_then(|v| v.split_once('-').map(|(x, y)| (x.parse::<f64>().unwrap(), y.parse::<f64>().unwrap())))
                .map_or(false, |(x, y)| at >= x && at <= y) {
                let ws: Vec<String> = words.iter().map(|w| format!("{}@{:.0},{:.0} w{:.0} h{:.0}", w.text, w.x, w.y, w.w, w.h)).collect();
                println!("{at:6.2} s words: {}", ws.join(" | "));
                println!("{at:6.2} s rows: {rs:?}");
            }
            let now = t0 + Duration::from_millis(250 * i as u64);
            let teams: Vec<Row> = view(&words).pairs.iter()
                .map(|p| Row { left: p.left.clone(), right: p.right.clone(), team: team_at(frame, ow, p.x, p.y, p.w, p.h) })
                .collect();
            if std::env::var_os("CLIPTOOL_VALO_TEAMS").is_some() && !teams.is_empty() {
                let cs: Vec<String> = pairs(&words).iter().map(|p| format!("{}->{} {:?} {:?}", p.left, p.right, avg_color(frame, ow, p.x, p.y, p.w, p.h), team_at(frame, ow, p.x, p.y, p.w, p.h))).collect();
                println!("{at:6.2} s teams: {cs:?}");
            }
            if let Some(n) = round.update(&teams, &name, now, false) {
                println!("{at:6.2} s  CLUTCH 1v{n}");
            }
            let died = view(&words).died;
            for seen in feed.update(&rs, &name, now, died) {
                if seen == Seen::Kill {
                    kills += 1;
                } else {
                    round.player_died();
                }
                println!("{:6.2} s  {seen:?}  rows: {rs:?}", i as f64 / 4.0);
            }
        }
        println!("{clip}: {kills} kills; round: {} allies dead, {} enemies dead, alone vs {:?}, player dead {}",
                 round.allies_dead, round.enemies_dead, round.alone_vs, round.me_dead);
        if let Ok(want) = std::env::var("CLIPTOOL_VALO_KILLS") {
            assert_eq!(kills, want.parse::<u32>().unwrap(), "{clip}");
        }
    }
}

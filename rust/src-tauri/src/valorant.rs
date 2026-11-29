//! VALORANT kills from the kill feed on screen (VALORANT exposes no kill events).
//!
//! While VALORANT runs and auto clips are on, a small second capture grabs only the kill
//! feed area (top right of the game window, 4 frames/s) and Windows' built-in text
//! recognition reads it. A row with the player's Riot name on the left is a kill, on the
//! right a death. The end of a round comes from VALORANT's own log ("OnRoundEnded").
//! Nothing touches the game process or its memory. Streamer mode must be off (it hides names).

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

use crate::events::{self, ActiveFn, Game};
use crate::util::{hidden_command, kill_with_app};

/// Kill feed area as part of the game window: left, top, right, bottom.
const AREA: (f64, f64, f64, f64) = (0.60, 0.05, 0.995, 0.36);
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

/// Group recognized words into kill feed rows and split each row into (left, right)
/// at its widest gap (the weapon icon sits between killer and victim).
pub fn rows(words: &[Word]) -> Vec<(String, String)> {
    let mut sorted: Vec<&Word> = words.iter().filter(|w| !w.text.trim().is_empty()).collect();
    sorted.sort_by(|a, b| (a.y + a.h / 2.0).total_cmp(&(b.y + b.h / 2.0)));
    let mut groups: Vec<Vec<&Word>> = Vec::new();
    for w in sorted {
        let cy = w.y + w.h / 2.0;
        match groups.last_mut() {
            Some(g) if {
                let r = g[0];
                (cy - (r.y + r.h / 2.0)).abs() < r.h.max(w.h) * 0.6
            } => g.push(w),
            _ => groups.push(vec![w]),
        }
    }
    let mut out = Vec::new();
    for mut g in groups {
        g.sort_by(|a, b| a.x.total_cmp(&b.x));
        let h = g.iter().map(|w| w.h).fold(0.0f32, f32::max).max(1.0);
        let mut best = (0.0f32, 0usize);
        for i in 1..g.len() {
            let gap = g[i].x - (g[i - 1].x + g[i - 1].w);
            if gap > best.0 {
                best = (gap, i);
            }
        }
        // Killer and victim are separated by icons, much wider than a space between words.
        if best.1 == 0 || best.0 < h * 1.5 {
            continue;
        }
        let join = |ws: &[&Word]| ws.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
        out.push((join(&g[..best.1]), join(&g[best.1..])));
    }
    out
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

/// OCR-tolerant name comparison (a letter or two may be misread).
pub fn same_name(read: &str, name: &str) -> bool {
    let (a, b) = (normalize(read), normalize(name));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b || (b.len() >= 4 && a.contains(&b)) {
        return true;
    }
    let (ca, cb): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let dist = levenshtein(&ca, &cb) as f32;
    b.len() >= 4 && 1.0 - dist / ca.len().max(cb.len()) as f32 >= 0.75
}

/// Same victim in two frames? Stricter than `same_name`: different players often have
/// similar names ("Bot A" / "Bot B"), so only one misread letter in longer names is allowed.
fn same_victim(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (ca, cb): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    ca.len().min(cb.len()) >= 6 && levenshtein(&ca, &cb) <= 1
}

/// What the kill feed showed since the last frame.
#[derive(Debug, PartialEq)]
pub enum Seen {
    Kill,
    Death,
}

/// Remembers recent rows so a row seen in many frames counts once.
#[derive(Default)]
pub struct Feed {
    kills: Vec<(String, Instant)>,
    death: Option<Instant>,
}

impl Feed {
    pub fn update(&mut self, rows: &[(String, String)], me: &str, now: Instant) -> Vec<Seen> {
        self.kills.retain(|(_, t)| now.duration_since(*t) < SAME_ROW);
        let mut out = Vec::new();
        for (left, right) in rows {
            if same_name(left, me) && !same_name(right, me) {
                let victim = normalize(right);
                let known = self.kills.iter_mut().find(|(v, _)| same_victim(v, &victim));
                match known {
                    Some(k) => k.1 = now,
                    None => {
                        self.kills.push((victim, now));
                        out.push(Seen::Kill);
                    }
                }
            } else if same_name(right, me) && self.death.map_or(true, |t| now.duration_since(t) > SAME_ROW) {
                self.death = Some(now);
                out.push(Seen::Death);
            }
        }
        out
    }
}

// --------------------------------------------------------------------- OCR
fn ocr_engine() -> windows::core::Result<OcrEngine> {
    // English first: player names are Latin letters in most cases.
    Language::CreateLanguage(&HSTRING::from("en-US"))
        .and_then(|l| OcrEngine::TryCreateFromLanguage(&l))
        .or_else(|_| OcrEngine::TryCreateFromUserProfileLanguages())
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

/// Follow VALORANT's log and end the kill group when a round ends.
fn round_watch(active: ActiveFn) {
    let mut pos: u64 = std::fs::metadata(log_path()).map(|m| m.len()).unwrap_or(0);
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let Ok(mut f) = std::fs::File::open(log_path()) else { continue };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if len < pos {
            pos = 0; // new game session, new log
        }
        if len == pos || f.seek(SeekFrom::Start(pos)).is_err() {
            continue;
        }
        let mut reader = BufReader::new(&mut f);
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap_or(0) > 0 {
            if line.contains("OnRoundEnded") && active() {
                log::info!("valorant: round ended");
                events::finish(Game::Valorant);
            }
            line.clear();
        }
        pos = len;
    }
}

// ----------------------------------------------------------------- capture
/// Read the kill feed of VALORANT's window until it closes or auto clips stop.
fn session(hwnd: isize, ffmpeg: PathBuf, me: &NameFn, window: &WindowFn, active: &ActiveFn) -> Result<(), String> {
    let (w, h) = crate::display::window_size(hwnd).ok_or("no window")?;
    let (l, t) = ((w as f64 * AREA.0) as u32, (h as f64 * AREA.1) as u32);
    let (r, b) = ((w as f64 * (1.0 - AREA.2)) as u32, (h as f64 * (1.0 - AREA.3)) as u32);
    let (rw, rh) = (w - l - r, h - t - b);
    // Small text reads better a bit enlarged.
    let scale = if h <= 1440 { 2.0 } else { 1.0 };
    let (ow, oh) = (((rw as f64 * scale) as u32) & !1, ((rh as f64 * scale) as u32) & !1);
    let src = format!("gfxcapture=hwnd={hwnd}:max_framerate=4:capture_cursor=0:crop_left={l}:crop_top={t}:crop_right={r}:crop_bottom={b}");
    let mut child = hidden_command(&ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", &src, "-vf",
               &format!("hwdownload,format=bgra,scale={ow}:{oh}:flags=bicubic"), "-f", "rawvideo", "-pix_fmt", "bgra", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    kill_with_app(&child);
    let mut out = child.stdout.take().ok_or("no pipe")?;
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    let engine = ocr_engine().map_err(|e| format!("OCR: {e}"))?;
    log::info!("valorant: reading kill feed ({ow}x{oh})");
    let mut frame = vec![0u8; (ow * oh * 4) as usize];
    let mut feed = Feed::default();
    let result = loop {
        if out.read_exact(&mut frame).is_err() {
            break Ok(());
        }
        if !active() || window() != Some(hwnd) {
            break Ok(());
        }
        let name = me();
        if name.trim().is_empty() {
            continue;
        }
        let Ok(words) = recognize(&engine, &frame, ow, oh) else { continue };
        for seen in feed.update(&rows(&words), &name, Instant::now()) {
            match seen {
                Seen::Kill => events::kill(Game::Valorant, None, false, Duration::from_secs(25)),
                Seen::Death => {
                    log::info!("valorant: death");
                    events::finish(Game::Valorant);
                }
            }
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    result
}

pub fn start(active: ActiveFn, window: WindowFn, me: NameFn, ffmpeg: PathFn) {
    let a = active.clone();
    std::thread::spawn(move || round_watch(a));
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(2));
        let (Some(hwnd), Some(ff)) = (window(), ffmpeg()) else { continue };
        if !active() || me().trim().is_empty() {
            continue;
        }
        if let Err(e) = session(hwnd, ff, &me, &window, &active) {
            log::warn!("valorant kill feed: {e}");
            std::thread::sleep(Duration::from_secs(5));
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
        assert!(same_name("TestPIayer", "TestPlayer"));
        assert!(same_name("Test Player", "TestPlayer"));
        assert!(same_name("Ka1zen", "Kaizen"));
        assert!(!same_name("Enemy", "TestPlayer"));
        assert!(!same_name("Bo", "Bob"));
    }

    #[test]
    fn feed_counts_each_kill_once() {
        let mut f = Feed::default();
        let t0 = Instant::now();
        let me = "TestPlayer";
        let one = vec![("TestPlayer".to_string(), "BotA".to_string())];
        assert_eq!(f.update(&one, me, t0), vec![Seen::Kill]);
        assert_eq!(f.update(&one, me, t0 + Duration::from_millis(250)), vec![]);
        let two = vec![one[0].clone(), ("TestPIayer".to_string(), "BotB".to_string())];
        assert_eq!(f.update(&two, me, t0 + Duration::from_secs(1)), vec![Seen::Kill]);
        let dead = vec![("Enemy".to_string(), "TestPlayer".to_string())];
        assert_eq!(f.update(&dead, me, t0 + Duration::from_secs(2)), vec![Seen::Death]);
        assert_eq!(f.update(&dead, me, t0 + Duration::from_secs(3)), vec![]);
    }
}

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
pub fn rows(words: &[Word]) -> Vec<(String, String)> {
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
    let mut out: Vec<(f32, String, String)> = Vec::new();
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
            out.push((segs[i].cy, segs[i].text.clone(), segs[j].text.clone()));
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.into_iter().map(|(_, l, r)| (l, r)).collect()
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
}

impl Feed {
    pub fn update(&mut self, rows: &[(String, String)], me: &str, now: Instant) -> Vec<Seen> {
        self.tracks.retain(|t| {
            now.duration_since(t.last) < SAME_ROW && (t.counted || now.duration_since(t.first) <= CONFIRM)
        });
        let mut out = Vec::new();
        let mut mine = Vec::new();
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
                // Kills of a round belong together: the group ends with the round or the death,
                // the long wait only covers a missed round end.
                Seen::Kill => events::kill(Game::Valorant, None, false, Duration::from_secs(60)),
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
        assert_eq!(f.update(&one, me, ms(0)), vec![]);
        assert_eq!(f.update(&one, me, ms(250)), vec![Seen::Kill]);
        assert_eq!(f.update(&one, me, ms(500)), vec![]);
        let two = vec![one[0].clone(), row("TestPIayer", "BotB")];
        assert_eq!(f.update(&two, me, ms(1000)), vec![]);
        assert_eq!(f.update(&two, me, ms(1250)), vec![Seen::Kill]);
        assert_eq!(f.update(&two, me, ms(4000)), vec![]);
        // A name in another alphabet, read differently in every frame, is one kill.
        for (i, v) in ["AinZ t*liåt", "AinZ", "_ - Ainz t!$liåt", "Ainz", "e Ainz"].iter().enumerate() {
            let k = f.update(&[row("TestPlayer", v)], me, ms(5000 + 250 * i as u64));
            assert_eq!(k, if i == 1 { vec![Seen::Kill] } else { vec![] }, "{v}");
        }
        // A wrong pair from a single frame (caught mid-animation) does not count.
        assert_eq!(f.update(&[row("TestPlayer", "Hush")], me, ms(7000)), vec![]);
        assert_eq!(f.update(&[], me, ms(7250)), vec![]);
        assert_eq!(f.update(&[], me, ms(9000)), vec![]);
        // Death: also read twice.
        let dead = vec![row("Enemy", "TestPlayer")];
        assert_eq!(f.update(&dead, me, ms(9250)), vec![]);
        assert_eq!(f.update(&dead, me, ms(9500)), vec![Seen::Death]);
        assert_eq!(f.update(&dead, me, ms(10000)), vec![]);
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
        let (l, t) = ((w as f64 * AREA.0) as u32, (h as f64 * AREA.1) as u32);
        let (r, b) = ((w as f64 * (1.0 - AREA.2)) as u32, (h as f64 * (1.0 - AREA.3)) as u32);
        let (rw, rh) = (w - l - r, h - t - b);
        let scale = if h <= 1440 { 2.0 } else { 1.0 };
        let (ow, oh) = (((rw as f64 * scale) as u32) & !1, ((rh as f64 * scale) as u32) & !1);
        let raw = hidden_command(&ff)
            .args(["-v", "error", "-i", &clip, "-vf",
                   &format!("fps=4,crop={rw}:{rh}:{l}:{t},scale={ow}:{oh}:flags=bicubic,format=bgra"), "-f", "rawvideo", "pipe:1"])
            .output()
            .unwrap()
            .stdout;
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }
        let engine = ocr_engine().unwrap();
        let size = (ow * oh * 4) as usize;
        let t0 = Instant::now();
        let mut feed = Feed::default();
        let mut kills = 0;
        for (i, frame) in raw.chunks_exact(size).enumerate() {
            let words = recognize(&engine, frame, ow, oh).unwrap();
            let rs = rows(&words);
            let at = i as f64 / 4.0;
            if std::env::var("CLIPTOOL_VALO_WORDS").ok().and_then(|v| v.split_once('-').map(|(x, y)| (x.parse::<f64>().unwrap(), y.parse::<f64>().unwrap())))
                .map_or(false, |(x, y)| at >= x && at <= y) {
                let ws: Vec<String> = words.iter().map(|w| format!("{}@{:.0},{:.0} w{:.0} h{:.0}", w.text, w.x, w.y, w.w, w.h)).collect();
                println!("{at:6.2} s words: {}", ws.join(" | "));
                println!("{at:6.2} s rows: {rs:?}");
            }
            let now = t0 + Duration::from_millis(250 * i as u64);
            for seen in feed.update(&rs, &name, now) {
                if seen == Seen::Kill {
                    kills += 1;
                }
                println!("{:6.2} s  {seen:?}  rows: {rs:?}", i as f64 / 4.0);
            }
        }
        println!("{clip}: {kills} kills");
        if let Ok(want) = std::env::var("CLIPTOOL_VALO_KILLS") {
            assert_eq!(kills, want.parse::<u32>().unwrap(), "{clip}");
        }
    }
}

//! Saving space: clips older than a few days are encoded again with AV1 (or HEVC on graphics
//! cards without AV1), which keeps the picture and takes far less space. Sound tracks, their
//! names and the file date stay. The new file replaces the old one only after it was checked
//! (same length, same number of pictures, same streams, no error). Runs only while no game runs; a
//! game stops it right away.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use crate::util::background_command;

/// Encoder for the archive: (ffmpeg encoder, its options for `quality` = the CQ of the settings).
fn encoder_args(enc: &str, quality: u32) -> Vec<String> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let av1 = (quality + 9).clamp(20, 42).to_string();
    let hevc = (quality + 3).clamp(16, 36).to_string();
    match enc {
        "av1_nvenc" => s(&["-c:v", enc, "-preset", "p6", "-tune", "hq", "-rc", "vbr", "-cq", &av1, "-b:v", "0", "-multipass", "qres"]),
        "hevc_nvenc" => s(&["-c:v", enc, "-preset", "p6", "-tune", "hq", "-rc", "vbr", "-cq", &hevc, "-b:v", "0"]),
        "av1_amf" | "hevc_amf" => s(&["-c:v", enc, "-quality", "quality", "-rc", "qvbr", "-qvbr_quality_level", if enc.starts_with("av1") { &av1 } else { &hevc }]),
        "av1_qsv" | "hevc_qsv" => s(&["-c:v", enc, "-preset", "slower", "-global_quality", if enc.starts_with("av1") { &av1 } else { &hevc }]),
        _ => s(&["-c:v", "libsvtav1", "-preset", "8", "-crf", &(quality + 12).clamp(20, 50).to_string()]),
    }
}

static ENCODER: Mutex<Option<String>> = Mutex::new(None);

/// The best encoder this PC has: AV1 on the graphics card, else HEVC on it, else AV1 on the
/// processor (slow, but runs only while no game runs).
pub fn pick_encoder(ffmpeg: &Path) -> String {
    if let Some(e) = ENCODER.lock().unwrap().clone() {
        return e;
    }
    let works = |enc: &str| {
        background_command(ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30:d=0.5", "-c:v", enc, "-f", "null", "-"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    let enc = ["av1_nvenc", "av1_amf", "av1_qsv", "hevc_nvenc", "hevc_amf", "hevc_qsv"]
        .into_iter()
        .find(|e| works(e))
        .unwrap_or("libsvtav1")
        .to_string();
    log::info!("archive encoder: {enc}");
    *ENCODER.lock().unwrap() = Some(enc.clone());
    enc
}

/// What ffmpeg says about a file.
#[derive(Clone, Debug, PartialEq)]
struct Info {
    codec: String,
    secs: f64,
    audio: usize,
    width: f64,
    height: f64,
    fps: f64,
}

impl Info {
    /// Bits per pixel of a file of `size` bytes.
    fn density(&self, size: u64) -> f64 {
        size as f64 * 8.0 / (self.secs * self.width * self.height * self.fps).max(1.0)
    }
}

fn parse_info(text: &str) -> Option<Info> {
    let video = text.lines().find_map(|l| l.split(": Video: ").nth(1))?;
    let codec = video.split([' ', ',']).next().unwrap_or("").to_string();
    let secs = text.lines().find_map(|l| l.trim().strip_prefix("Duration: ")).and_then(|d| {
        let t = d.split(',').next()?;
        let mut parts = t.split(':');
        let (h, m, s) = (parts.next()?.parse::<f64>().ok()?, parts.next()?.parse::<f64>().ok()?, parts.next()?.parse::<f64>().ok()?);
        Some(h * 3600.0 + m * 60.0 + s)
    })?;
    // "..., 1920x1080 [SAR 1:1 DAR 16:9], 60000 kb/s, 60 fps, ..."
    let parts: Vec<&str> = video.split(", ").collect();
    let size = parts.iter().find_map(|p| {
        let (w, h) = p.split_whitespace().next()?.split_once('x')?;
        Some((w.parse::<f64>().ok()?, h.parse::<f64>().ok()?))
    });
    let fps = parts.iter().find_map(|p| p.trim().strip_suffix(" fps")?.parse::<f64>().ok());
    let (width, height) = size.unwrap_or((1920.0, 1080.0));
    Some(Info { codec, secs, audio: text.matches(": Audio: ").count(), width, height, fps: fps.unwrap_or(60.0) })
}

fn info(ffmpeg: &Path, p: &Path) -> Option<Info> {
    let out = crate::util::run(background_command(ffmpeg).arg("-hide_banner").args(crate::util::input(p))).ok()?;
    parse_info(&String::from_utf8_lossy(&out.stderr))
}

/// Number of pictures in a file (read, not decoded).
fn pictures(ffmpeg: &Path, p: &Path) -> Option<u64> {
    let out = crate::util::run(background_command(ffmpeg).args(["-hide_banner", "-nostdin", "-loglevel", "error", "-stats"]).args(crate::util::input(p))
        .args(["-map", "0:v:0", "-c", "copy", "-f", "null", "-"])).ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    let last = text.rsplit("frame=").next().filter(|_| text.contains("frame="))?;
    last.split_whitespace().next()?.parse().ok()
}

/// Worth it? AV1 is as small as it gets; HEVC only if it was recorded with much more than it needs (or
/// cannot be made AV1 here).
fn worth(i: &Info, size: u64, enc: &str) -> bool {
    match i.codec.as_str() {
        "av1" => false,
        "hevc" => i.density(size) > if enc.starts_with("hevc") { 0.12 } else { 0.06 },
        _ => true,
    }
}

/// Clips that were looked at: (size, date) they had then. Not again while they stay like that.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Seen {
    clips: HashMap<String, (u64, u64)>,
}

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

fn seen_file() -> PathBuf {
    crate::config::local_dir().join("archive.json")
}

fn stamp(p: &Path) -> Option<(u64, u64)> {
    let m = p.metadata().ok()?;
    let t = m.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs();
    Some((m.len(), t))
}

fn with_seen<T>(f: impl FnOnce(&mut Seen) -> T) -> T {
    let mut s = SEEN.lock().unwrap();
    let seen = s.get_or_insert_with(|| match crate::util::load_json(&seen_file()) {
        crate::util::Loaded::Good(v) => v,
        _ => Seen::default(),
    });
    f(seen)
}

fn remember(p: &Path) {
    let Some(st) = stamp(p) else { return };
    with_seen(|s| {
        s.clips.insert(p.to_string_lossy().into_owned(), st);
        let _ = std::fs::create_dir_all(crate::config::local_dir());
        let _ = crate::util::write_atomic(&seen_file(), serde_json::to_string(s).unwrap_or_default().as_bytes());
    });
}

/// Made by the app from clips: exports (Discord, vertical), trims and edits, montages, best-ofs and recaps.
/// They stay as they are: the exports are H.264 on purpose (phones and Discord play that everywhere), and
/// each of them was encoded once already from the clip.
fn made_by_app(p: &Path) -> bool {
    let stem = p.file_stem().unwrap_or_default().to_string_lossy();
    // (The game is the part of the name before the date, see `describe` in main.rs; these names have none
    // with "_" in it.)
    crate::bestof::is_derived(&stem) || stem.split('_').next().is_some_and(crate::bestof::is_made_by_app_game)
}

/// Clips that are due: videos older than `age` (by their date) that were not looked at yet, not a
/// favorite unless `favorites`, not made by the app.
pub fn due(root: &Path, age: Duration, favorites: bool, is_favorite: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
    let now = SystemTime::now();
    let mut out: Vec<PathBuf> = crate::library::files(root).into_iter().map(|f| f.0)
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mp4")) && !made_by_app(p))
        .filter(|p| {
            let old = p.metadata().and_then(|m| m.modified()).ok().and_then(|t| now.duration_since(t).ok()).is_some_and(|a| a > age);
            let st = stamp(p);
            old && (favorites || !is_favorite(p)) && with_seen(|s| s.clips.get(&*p.to_string_lossy()).copied() != st)
        })
        .collect();
    // (Entries of clips that are gone.)
    with_seen(|s| s.clips.retain(|p, _| Path::new(p).parent() != Some(root) || Path::new(p).exists()));
    out.sort();
    out
}

/// What a run that was cut off left behind: an original that was moved aside comes back.
pub fn clean(root: &Path) {
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(inner) = name.strip_prefix('.') else { continue };
        if let Some(clip) = inner.strip_suffix(".archive-old") {
            let back = root.join(clip);
            if back.exists() {
                let _ = std::fs::remove_file(e.path());
            } else {
                log::warn!("archive: {clip} is back");
                let _ = std::fs::rename(e.path(), back);
            }
        } else if inner.ends_with(".archive.mp4") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Result of one clip.
#[derive(Debug, PartialEq)]
pub enum Done {
    /// Bytes saved.
    Saved(u64),
    /// Already AV1/HEVC, or the new file would not be smaller: left as it is.
    Skipped,
}

/// Encode `src` again and replace it. `stop`: a game started; the half-done file is removed.
pub fn convert(ffmpeg: &Path, enc: &str, quality: u32, src: &Path, stop: &AtomicBool) -> Result<Done, String> {
    let before = info(ffmpeg, src).ok_or("not a video")?;
    let meta = std::fs::metadata(src).map_err(|e| e.to_string())?;
    let (size, mtime) = (meta.len(), meta.modified().ok());
    if !worth(&before, size, enc) {
        return Ok(Done::Skipped);
    }
    // A clip another program holds open (a player, an upload) cannot be replaced at the end: found out now,
    // not after the whole encoding and the checks.
    replaceable(src).map_err(|e| format!("in use: {e}"))?;
    let name = src.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let tmp = src.with_file_name(format!(".{name}.archive.mp4"));
    // On the graphics card from beginning to end where that works (a 240 FPS clip keeps the processor
    // busy otherwise), else the usual way.
    let mut made = Err(String::new());
    for card in [true, false] {
        if card && !enc.ends_with("_nvenc") {
            continue;
        }
        made = encode(ffmpeg, enc, quality, src, &tmp, card, stop);
        match &made {
            Ok(()) => break,
            Err(e) if e == "stopped" => break,
            Err(e) => log::info!("archive {name} ({}): {e}", if card { "on the graphics card" } else { "usual way" }),
        }
    }
    // Checked before anything is replaced: as long as the original, as many pictures, the same sound tracks.
    let made = made.and_then(|_| {
        let after = info(ffmpeg, &tmp).ok_or("check failed")?;
        let (a, b) = (pictures(ffmpeg, src), pictures(ffmpeg, &tmp));
        let same = (after.secs - before.secs).abs() < 0.5 && after.audio == before.audio && a.is_some() && a == b;
        if same { Ok(()) } else { Err(format!("check failed: {} s and {a:?} pictures, {} s and {b:?}", before.secs, after.secs)) }
    });
    if let Err(e) = made {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    let new_size = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(u64::MAX);
    if new_size >= size * 95 / 100 {
        let _ = std::fs::remove_file(&tmp);
        return Ok(Done::Skipped);
    }
    // Keep the date: the clip list sorts and names by it.
    if let (Some(t), Ok(f)) = (mtime, std::fs::File::options().write(true).open(&tmp)) {
        let _ = f.set_modified(t);
        // On the disk for good before the original goes (a power cut a moment later).
        if let Err(e) = f.sync_all() {
            drop(f);
            let _ = std::fs::remove_file(&tmp);
            return Err(e.to_string());
        }
    }
    // The original is moved aside first, so it can come back if the swap fails (file in use).
    let old = src.with_file_name(format!(".{name}.archive-old"));
    if let Err(e) = std::fs::rename(src, &old) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("in use: {e}"));
    }
    if let Err(e) = std::fs::rename(&tmp, src) {
        let _ = std::fs::rename(&old, src);
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    let _ = std::fs::remove_file(&old);
    log::info!("archived {name}: {} MB -> {} MB", size / 1_000_000, new_size / 1_000_000);
    Ok(Done::Saved(size - new_size))
}

/// Can `p` be moved aside right now? Opened for deleting while sharing everything, which Windows refuses
/// while another program has it open without allowing that (as the swap would be refused). The handle is
/// closed again at once.
fn replaceable(p: &Path) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE: u32 = 0x0001_0000;
    const SHARE_ALL: u32 = 0x1 | 0x2 | 0x4; // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
    std::fs::OpenOptions::new().access_mode(DELETE).share_mode(SHARE_ALL).open(p).map(drop)
}

/// Encode `src` to `tmp`. `card`: decode on the graphics card as well.
fn encode(ffmpeg: &Path, enc: &str, quality: u32, src: &Path, tmp: &Path, card: bool, stop: &AtomicBool) -> Result<(), String> {
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-nostdin", "-y"].map(String::from).to_vec();
    if card {
        args.extend(["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"].map(String::from));
    }
    args.extend(crate::util::input(src));
    // All streams with their names (game, microphone, voice chat); sound is copied as it is. Every picture
    // once, and not one that cannot be read (ffmpeg would let two thirds of them go).
    args.extend(["-map", "0", "-map_metadata", "0", "-c:a", "copy", "-c:s", "copy", "-fps_mode", "passthrough", "-max_error_rate", "0"].map(String::from));
    args.extend(encoder_args(enc, quality));
    args.extend(["-movflags", "+faststart"].map(String::from));
    args.push(tmp.to_string_lossy().into_owned());
    let mut child = background_command(ffmpeg).args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    crate::util::kill_with_app(&child);
    // (Read all the time: ffmpeg would wait for that.)
    let err = child.stderr.take();
    let said = std::thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(e) = err {
            let mut e = e.take(64 * 1024);
            let _ = e.read_to_end(&mut v);
            let _ = std::io::copy(&mut e.into_inner(), &mut std::io::sink());
        }
        String::from_utf8_lossy(&v).into_owned()
    });
    let status = loop {
        if stop.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("stopped".into());
        }
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        }
    };
    let said = said.join().unwrap_or_default();
    let last = said.lines().rev().find(|l| !l.trim().is_empty());
    // Any error counts, also one ffmpeg went on after.
    match last {
        Some(l) => Err(l.to_string()),
        None if !status.success() => Err("ffmpeg".into()),
        None => Ok(()),
    }
}

/// Files that failed (broken): not tried again in this run of the app.
static FAILED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
/// Files that were in use, and since when: not tried again before `IN_USE_WAIT` (a clip open in a player
/// mostly stays open for a while, and the background check comes every few minutes).
static IN_USE: Mutex<Option<HashMap<PathBuf, Instant>>> = Mutex::new(None);
const IN_USE_WAIT: Duration = Duration::from_secs(3600);
pub static BUSY: AtomicBool = AtomicBool::new(false);

/// Was `p` in use less than `IN_USE_WAIT` ago? (Forgets the older ones.)
fn in_use_lately(p: &Path) -> bool {
    let mut m = IN_USE.lock().unwrap();
    let m = m.get_or_insert_with(HashMap::new);
    m.retain(|_, t| t.elapsed() < IN_USE_WAIT);
    m.contains_key(p)
}

/// Files kept for a clip under names made from its size (its thumbnail, its length, its phone version):
/// the same list, in the same order, for the clip before and after it was replaced.
pub type CachesFn<'a> = dyn Fn(&Path) -> Vec<PathBuf> + 'a;

/// After `p` was replaced: what was kept for it under the names `before` goes to the names it has now. Its
/// pictures and sound are the same, so they still fit, and the clip list does not read every archived clip
/// again with ffmpeg.
fn move_caches(p: &Path, before: &[PathBuf], caches: &CachesFn<'_>) {
    let after = caches(p);
    if after.len() != before.len() {
        return;
    }
    for (old, new) in before.iter().zip(&after) {
        if old != new && old.exists() {
            let _ = std::fs::rename(old, new);
        }
    }
}

/// Progress for the settings page: (done, total, bytes saved, clips really converted). `done` counts the
/// skipped and failed ones as well. (It may borrow.)
pub type CountedProgressFn<'a> = dyn Fn(usize, usize, u64, usize) + Send + Sync + 'a;
/// Error of `try_run` while a run is going on already. The settings page knows it: it says so instead of
/// "nothing to do" (and the progress of that run shows there anyway).
pub const RUNNING: &str = "archive-running";

/// Convert all due clips one after another. Returns (converted, bytes saved), or `Err(RUNNING)` while a run
/// is going on already. `caches`: see `CachesFn`.
pub fn try_run(ffmpeg: &Path, quality: u32, list: Vec<PathBuf>, stop: &AtomicBool, progress: &CountedProgressFn<'_>,
               caches: &CachesFn<'_>) -> Result<(usize, u64), String> {
    if BUSY.swap(true, Ordering::SeqCst) {
        return Err(RUNNING.into());
    }
    let list: Vec<PathBuf> = list.into_iter().filter(|p| !FAILED.lock().unwrap().contains(p) && !in_use_lately(p)).collect();
    let enc = if list.is_empty() { String::new() } else { pick_encoder(ffmpeg) };
    let (mut n, mut saved) = (0, 0u64);
    for (i, p) in list.iter().enumerate() {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        progress(i, list.len(), saved, n);
        // Gone since the list was made (the cleanup took it, or the user deleted it): nothing to do, and no failure.
        if !p.exists() {
            continue;
        }
        // (Their names before the size changes.)
        let kept = caches(p);
        match convert(ffmpeg, &enc, quality, p, stop) {
            Ok(Done::Saved(b)) => {
                move_caches(p, &kept, caches);
                remember(p);
                n += 1;
                saved += b;
            }
            Ok(Done::Skipped) => remember(p),
            Err(e) if e == "stopped" => break,
            Err(e) if e.starts_with("in use") => {
                log::info!("archive {}: {e}", p.display()); // later
                IN_USE.lock().unwrap().get_or_insert_with(HashMap::new).insert(p.clone(), Instant::now());
            }
            Err(e) => {
                log::warn!("archive {}: {e}", p.display());
                // A new file that does not pass the check would not pass it after the next start either (and
                // cost the whole encoding again): remembered like a done clip, so only a changed clip comes back.
                if e.starts_with("check failed") {
                    remember(p);
                }
                FAILED.lock().unwrap().push(p.clone());
            }
        }
    }
    progress(list.len(), list.len(), saved, n);
    BUSY.store(false, Ordering::SeqCst);
    Ok((n, saved))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::hidden_command;

    #[test]
    fn what_is_worth_it() {
        let text = "Input #0, mov,mp4,m4a, from 'x.mp4':\n  Duration: 00:00:45.02, start: 0.000000, bitrate: 120000 kb/s\n  Stream #0:0[0x1](und): Video: hevc (Main) (hvc1 / 0x31637668), yuv420p(tv, bt709), 1920x1080 [SAR 1:1 DAR 16:9], 119000 kb/s, 239.97 fps, 240 tbr (default)\n  Stream #0:1: Audio: aac\n  Stream #0:2: Audio: aac\n";
        let i = parse_info(text).unwrap();
        assert_eq!((i.codec.as_str(), i.secs, i.audio, i.width, i.height, i.fps), ("hevc", 45.02, 2, 1920.0, 1080.0, 239.97));
        let mb = |n: u64| n * 1_000_000;
        // 120 Mbit/s at 1080p240: yes; a small HEVC file: no; AV1 never; H.264 always.
        assert!(worth(&i, mb(675), "av1_nvenc") && worth(&i, mb(675), "hevc_nvenc"));
        assert!(!worth(&i, mb(100), "av1_nvenc") && !worth(&i, mb(300), "hevc_nvenc"));
        assert!(!worth(&Info { codec: "av1".into(), ..i.clone() }, mb(675), "av1_nvenc"));
        assert!(worth(&Info { codec: "h264".into(), ..i }, mb(20), "av1_nvenc"));
        assert!(parse_info("nothing").is_none());
    }

    #[test]
    fn an_interrupted_run_is_put_right() {
        let dir = std::env::temp_dir().join(format!("cliptool-archive-clean-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (n, d) in [(".a.mp4.archive-old", "a-old"), (".b.mp4.archive-old", "b-old"), ("b.mp4", "b-new"), (".b.mp4.archive.mp4", "half"), ("c.mp4", "c"), (".c.txt", "c")] {
            std::fs::write(dir.join(n), d).unwrap();
        }
        clean(&dir);
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, [".c.txt", "a.mp4", "b.mp4", "c.mp4"]);
        assert_eq!((std::fs::read(dir.join("a.mp4")).unwrap(), std::fs::read(dir.join("b.mp4")).unwrap()), (b"a-old".to_vec(), b"b-new".to_vec()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Exports, montages, best-ofs and recaps stay as they were made (H.264 for phones and Discord, encoded once).
    #[test]
    fn what_the_app_made_is_not_due() {
        let dir = std::env::temp_dir().join(format!("cliptool-archive-made-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = "VALORANT_2026-11-01_20-00-00_Ace.mp4";
        let made = ["VALORANT_2026-11-01_20-00-00_Ace_discord.mp4", "VALORANT_2026-11-01_20-00-00_Ace_discord2.mp4",
                    "VALORANT_2026-11-01_20-00-00_Ace_hochformat.mp4", "VALORANT_2026-11-01_20-00-00_Ace_vertical3.mp4",
                    "VALORANT_2026-11-01_20-00-00_Ace_schnitt.mp4", "VALORANT_2026-11-01_20-00-00_Ace_bearbeitet.mp4",
                    "Montage_2026-11-02_10-00-00.mp4", "Best-of_2026-11-30_10-15-00_Woche 47.mp4",
                    "Rückblick_2026-11-02_10-00-00_VALORANT.mp4", "Recap_2026-11-02_10-00-00.mp4"];
        let old = SystemTime::now() - Duration::from_secs(40 * 86_400);
        for name in made.iter().chain([&clip]) {
            std::fs::write(dir.join(name), b"x").unwrap();
            std::fs::File::options().write(true).open(dir.join(name)).unwrap().set_modified(old).unwrap();
        }
        assert_eq!(due(&dir, Duration::from_secs(86_400), true, &|_| false), vec![dir.join(clip)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A clip another program holds open without letting it be deleted waits an hour; one that is only read
    /// (as by most players, which let it be deleted) does not.
    #[test]
    fn a_clip_held_open_waits() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("cliptool-archive-held-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("Game_2026-11-01_20-00-00.mp4");
        std::fs::write(&clip, b"x").unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(0x1).open(&clip).unwrap();
        assert!(replaceable(&clip).is_err());
        drop(held);
        assert!(replaceable(&clip).is_ok());
        let shared = std::fs::File::open(&clip).unwrap();
        assert!(replaceable(&clip).is_ok());
        drop(shared);
        assert_eq!(std::fs::read(&clip).unwrap(), b"x", "untouched");
        // Left out for an hour after it was in use, then tried again.
        let other = dir.join("Other_2026-11-01_20-00-00.mp4");
        assert!(!in_use_lately(&clip) && !in_use_lately(&other));
        IN_USE.lock().unwrap().get_or_insert_with(HashMap::new).insert(clip.clone(), Instant::now());
        assert!(in_use_lately(&clip) && !in_use_lately(&other));
        if let Some(then) = Instant::now().checked_sub(IN_USE_WAIT + Duration::from_secs(1)) {
            IN_USE.lock().unwrap().get_or_insert_with(HashMap::new).insert(clip.clone(), then);
            assert!(!in_use_lately(&clip));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What was kept under the name made from the old size goes to the new one; the rest stays.
    #[test]
    fn kept_files_follow_the_new_size() {
        let dir = std::env::temp_dir().join(format!("cliptool-archive-kept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("Game_2026-11-01_20-00-00.mp4");
        std::fs::write(&clip, b"a large clip").unwrap();
        let caches = |p: &Path| {
            let len = p.metadata().map(|m| m.len()).unwrap_or(0);
            vec![dir.join(format!("{len}.jpg")), dir.join(format!("{len}.txt"))]
        };
        let kept = caches(&clip);
        std::fs::write(&kept[0], b"thumb").unwrap();
        std::fs::write(&clip, b"small").unwrap();
        move_caches(&clip, &kept, &caches);
        assert_eq!(std::fs::read(dir.join("5.jpg")).unwrap(), b"thumb");
        assert!(!kept[0].exists() && !dir.join("5.txt").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A clip held open is found before it is encoded (that would be for nothing). Skipped without ffmpeg.
    #[test]
    fn a_clip_in_use_is_not_encoded() {
        use std::os::windows::fs::OpenOptionsExt;
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-archive-inuse-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("Game_2026-11-01_20-00-00.mp4");
        assert!(hidden_command(&ff)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=2", "-c:v", "libx264", "-preset", "ultrafast", "-b:v", "8M"])
            .arg(&clip).status().unwrap().success());
        let data = std::fs::read(&clip).unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(0x1 | 0x2).open(&clip).unwrap();
        let r = convert(&ff, "libsvtav1", 23, &clip, &AtomicBool::new(false));
        assert!(r.as_ref().is_err_and(|e| e.starts_with("in use")), "{r:?}");
        drop(held);
        assert!(std::fs::read(&clip).unwrap() == data, "untouched");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no leftovers");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A clip with a hole in the middle is not replaced by what could be read of it.
    #[test]
    fn a_damaged_clip_stays() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-archive-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("Game_2026-11-01_20-00-00.mp4");
        assert!(hidden_command(&ff)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=6", "-c:v", "libx264", "-preset", "ultrafast", "-b:v", "8M", "-g", "30"])
            .arg(&clip).status().unwrap().success());
        let mut data = std::fs::read(&clip).unwrap();
        let (a, b) = (data.len() * 2 / 5, data.len() * 3 / 5);
        data[a..b].iter_mut().enumerate().for_each(|(i, x)| *x = (i * 37 % 251) as u8);
        std::fs::write(&clip, &data).unwrap();
        let r = convert(&ff, "libsvtav1", 23, &clip, &AtomicBool::new(false));
        assert!(r.is_err(), "{r:?}");
        assert!(std::fs::read(&clip).unwrap() == data, "untouched");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no leftovers");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A real conversion: smaller, same length and sound tracks with their names, same date,
    /// skipped the second time. Skipped without ffmpeg.
    #[test]
    fn converts_and_keeps_everything() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-archive-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Screenshots")).unwrap();
        let clip = dir.join("VALORANT_2026-11-01_20-00-00_Ace.mp4");
        // Like a recording: high bitrate H.264, mix + game + mic tracks with names.
        let ok = hidden_command(&ff)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1920x1080:r=60:d=4", "-f", "lavfi", "-i", "sine=f=440:d=4",
                   "-f", "lavfi", "-i", "sine=f=550:d=4", "-f", "lavfi", "-i", "sine=f=660:d=4", "-map", "0:v", "-map", "1:a", "-map", "2:a",
                   "-map", "3:a", "-metadata:s:a:0", "title=Mix", "-metadata:s:a:1", "title=Game", "-metadata:s:a:2", "title=Mic",
                   "-c:v", "libx264", "-preset", "ultrafast", "-b:v", "60M", "-c:a", "aac"])
            .arg(&clip)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let old = SystemTime::now() - Duration::from_secs(40 * 86_400);
        std::fs::File::options().write(true).open(&clip).unwrap().set_modified(old).unwrap();
        std::fs::write(dir.join("Screenshots").join("shot.png"), b"x").unwrap();
        // Due after 30 days, not after 60; favorites only when asked.
        let days = |n: u64| Duration::from_secs(n * 86_400);
        assert_eq!(due(&dir, days(30), false, &|_| false), vec![clip.clone()]);
        assert!(due(&dir, days(60), false, &|_| false).is_empty());
        assert!(due(&dir, days(30), false, &|_| true).is_empty());
        assert_eq!(due(&dir, days(30), true, &|_| true).len(), 1);
        std::fs::create_dir_all(dir.join("other")).unwrap();
        std::fs::copy(&clip, dir.join("other").join("not ours.mp4")).unwrap();
        assert_eq!(due(&dir, days(0), true, &|_| false).len(), 1, "only what the app shows");
        std::fs::remove_dir_all(dir.join("other")).unwrap();

        let before = std::fs::metadata(&clip).unwrap().len();
        let date = std::fs::metadata(&clip).unwrap().modified().unwrap();
        let names = |p: &Path| {
            let t = String::from_utf8_lossy(&hidden_command(&ff).arg("-i").arg(p).output().unwrap().stderr).to_string();
            t.lines().filter(|l| l.contains("title") || l.contains("handler_name")).map(|l| l.trim().to_string()).collect::<Vec<_>>()
        };
        let names_before = names(&clip);
        let enc = pick_encoder(&ff);
        let stop = AtomicBool::new(false);
        let r = convert(&ff, &enc, 20, &clip, &stop).unwrap();
        let after = std::fs::metadata(&clip).unwrap();
        let Info { codec, secs: dur, audio, .. } = info(&ff, &clip).unwrap();
        println!("{enc}: {before} -> {} bytes ({codec})", after.len());
        assert_eq!(pictures(&ff, &clip), Some(240));
        assert!(matches!(r, Done::Saved(b) if b == before - after.len()));
        assert!(after.len() < before / 2, "much smaller");
        assert!(codec == "av1" || codec == "hevc", "{codec}");
        assert!((dur - 4.0).abs() < 0.2 && audio == 3, "{dur} {audio}");
        assert_eq!(names(&clip), names_before, "stream names kept");
        assert!(after.modified().unwrap().duration_since(old).unwrap_or_default() < Duration::from_secs(2), "date kept");
        // (To the last digit: the names of the thumbnail and the length are made from it.)
        assert_eq!(after.modified().unwrap(), date, "the very same date");
        assert!(!std::fs::read_dir(&dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with('.')), "no leftovers");
        // Second time: nothing to do.
        assert_eq!(convert(&ff, &enc, 20, &clip, &stop).unwrap(), Done::Skipped);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A run while one is going on does nothing and says so; the progress counts only the clips really
    /// converted. Skipped without ffmpeg.
    #[test]
    fn says_what_it_did() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let calls = Mutex::new(Vec::new());
        let note = |done: usize, total: usize, saved: u64, converted: usize| calls.lock().unwrap().push((done, total, saved, converted));
        let go = AtomicBool::new(false);
        BUSY.store(true, Ordering::SeqCst);
        let none = |_: &Path| Vec::new();
        assert_eq!(try_run(&ff, 23, vec![PathBuf::from("x.mp4")], &go, &note, &none), Err(RUNNING.to_string()));
        assert!(calls.lock().unwrap().is_empty());
        BUSY.store(false, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("cliptool-archive-count-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("Game_2026-11-01_20-00-00.mp4");
        std::fs::write(&bad, b"not a video at all").unwrap();
        assert_eq!(try_run(&ff, 23, vec![bad], &go, &note, &none), Ok((0, 0)));
        assert_eq!(*calls.lock().unwrap(), [(0, 1, 0, 0), (1, 1, 0, 0)], "looked at one, converted none");
        assert!(!BUSY.load(Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A game starts: the conversion stops and the original stays untouched.
    #[test]
    fn stops_for_a_game() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-archive-stop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("Game_2026-11-01_20-00-00.mp4");
        assert!(hidden_command(&ff)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1920x1080:r=60:d=20", "-c:v", "libx264", "-preset", "ultrafast", "-b:v", "40M"])
            .arg(&clip).status().unwrap().success());
        let before = std::fs::read(&clip).unwrap().len();
        let stop = AtomicBool::new(false);
        let r = std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(400));
                stop.store(true, Ordering::SeqCst);
            });
            convert(&ff, "libsvtav1", 20, &clip, &stop)
        });
        assert_eq!(r, Err("stopped".into()));
        assert_eq!(std::fs::read(&clip).unwrap().len(), before);
        assert!(!std::fs::read_dir(&dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with('.')));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

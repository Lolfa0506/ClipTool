//! Saving space: clips older than a few days are encoded again with AV1 (or HEVC on graphics
//! cards without AV1), which keeps the picture and takes far less space. Sound tracks, their
//! names and the file date stay. The new file replaces the old one only after it was checked
//! (same length, same streams). Runs only while no game runs; a game stops it right away.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use crate::util::hidden_command;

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
        hidden_command(ffmpeg)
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

/// Video codec, duration and number of audio streams of a file.
fn info(ffmpeg: &Path, p: &Path) -> Option<(String, f64, usize)> {
    let out = hidden_command(ffmpeg).args(["-hide_banner", "-i"]).arg(p).output().ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    let codec = text.lines().find_map(|l| l.split(": Video: ").nth(1)).map(|v| v.split([' ', ',']).next().unwrap_or("").to_string())?;
    let dur = text.lines().find_map(|l| l.trim().strip_prefix("Duration: ")).and_then(|d| {
        let t = d.split(',').next()?;
        let mut parts = t.split(':');
        let (h, m, s) = (parts.next()?.parse::<f64>().ok()?, parts.next()?.parse::<f64>().ok()?, parts.next()?.parse::<f64>().ok()?);
        Some(h * 3600.0 + m * 60.0 + s)
    })?;
    Some((codec, dur, text.matches(": Audio: ").count()))
}

/// Clips that are due: videos older than `days` (by their date), not yet AV1/HEVC, not a
/// favorite unless `favorites`.
pub fn due(root: &Path, days: u32, favorites: bool, is_favorite: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
    if days == 0 {
        return Vec::new();
    }
    let limit = SystemTime::now() - Duration::from_secs(days as u64 * 86_400);
    let mut out = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(d) = dirs.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if p.is_dir() {
                if d == root && !name.eq_ignore_ascii_case("Screenshots") {
                    dirs.push(p);
                }
                continue;
            }
            let old = e.metadata().and_then(|m| m.modified()).map(|t| t < limit).unwrap_or(false);
            let video = p.extension().map(|x| x.eq_ignore_ascii_case("mp4")).unwrap_or(false);
            if video && old && (favorites || !is_favorite(&p)) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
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
    let (codec, dur, audio) = info(ffmpeg, src).ok_or("not a video")?;
    if matches!(codec.as_str(), "av1" | "hevc") {
        return Ok(Done::Skipped);
    }
    let meta = std::fs::metadata(src).map_err(|e| e.to_string())?;
    let (size, mtime) = (meta.len(), meta.modified().ok());
    let name = src.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let tmp = src.with_file_name(format!(".{name}.archive.mp4"));
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y", "-i"].map(String::from).to_vec();
    args.push(src.to_string_lossy().into_owned());
    // All streams with their names (game, microphone, voice chat); sound is copied as it is.
    args.extend(["-map", "0", "-map_metadata", "0", "-c:a", "copy", "-c:s", "copy"].map(String::from));
    args.extend(encoder_args(enc, quality));
    args.extend(["-movflags", "+faststart"].map(String::from));
    args.push(tmp.to_string_lossy().into_owned());
    let mut child = hidden_command(ffmpeg).args(&args).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    crate::util::kill_with_app(&child);
    lower_priority(&child);
    loop {
        if stop.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&tmp);
            return Err("stopped".into());
        }
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp);
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("ffmpeg").to_string());
    }
    // Checked before anything is replaced: as long as the original, the same sound tracks.
    let ok = info(ffmpeg, &tmp).map(|(_, d, a)| (d - dur).abs() < 0.5 && a == audio).unwrap_or(false);
    let new_size = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(u64::MAX);
    if !ok {
        let _ = std::fs::remove_file(&tmp);
        return Err("check failed".into());
    }
    if new_size >= size * 95 / 100 {
        let _ = std::fs::remove_file(&tmp);
        return Ok(Done::Skipped);
    }
    // Keep the date: the clip list sorts and names by it.
    if let (Some(t), Ok(f)) = (mtime, std::fs::File::options().write(true).open(&tmp)) {
        let _ = f.set_modified(t);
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

/// Below normal priority: the game and the recording come first.
fn lower_priority(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Threading::{SetPriorityClass, BELOW_NORMAL_PRIORITY_CLASS};
    unsafe {
        let _ = SetPriorityClass(HANDLE(child.as_raw_handle()), BELOW_NORMAL_PRIORITY_CLASS);
    }
}

/// Files that failed (in use, broken): not tried again in this run of the app.
static FAILED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
pub static BUSY: AtomicBool = AtomicBool::new(false);

/// Progress for the settings page: (done, total, bytes saved).
pub type ProgressFn = dyn Fn(usize, usize, u64) + Send + Sync;

/// Convert all due clips one after another. Returns (converted, bytes saved).
pub fn run(ffmpeg: &Path, quality: u32, list: Vec<PathBuf>, stop: &AtomicBool, progress: &ProgressFn) -> (usize, u64) {
    if BUSY.swap(true, Ordering::SeqCst) {
        return (0, 0);
    }
    let list: Vec<PathBuf> = list.into_iter().filter(|p| !FAILED.lock().unwrap().contains(p)).collect();
    let enc = if list.is_empty() { String::new() } else { pick_encoder(ffmpeg) };
    let (mut n, mut saved) = (0, 0u64);
    for (i, p) in list.iter().enumerate() {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        progress(i, list.len(), saved);
        match convert(ffmpeg, &enc, quality, p, stop) {
            Ok(Done::Saved(b)) => {
                n += 1;
                saved += b;
            }
            Ok(Done::Skipped) => {}
            Err(e) if e == "stopped" => break,
            Err(e) => {
                log::warn!("archive {}: {e}", p.display());
                FAILED.lock().unwrap().push(p.clone());
            }
        }
    }
    progress(list.len(), list.len(), saved);
    BUSY.store(false, Ordering::SeqCst);
    (n, saved)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(due(&dir, 30, false, &|_| false), vec![clip.clone()]);
        assert!(due(&dir, 60, false, &|_| false).is_empty());
        assert!(due(&dir, 30, false, &|_| true).is_empty());
        assert_eq!(due(&dir, 30, true, &|_| true).len(), 1);
        assert!(due(&dir, 0, true, &|_| false).is_empty());

        let before = std::fs::metadata(&clip).unwrap().len();
        let names = |p: &Path| {
            let t = String::from_utf8_lossy(&hidden_command(&ff).arg("-i").arg(p).output().unwrap().stderr).to_string();
            t.lines().filter(|l| l.contains("title") || l.contains("handler_name")).map(|l| l.trim().to_string()).collect::<Vec<_>>()
        };
        let names_before = names(&clip);
        let enc = pick_encoder(&ff);
        let stop = AtomicBool::new(false);
        let r = convert(&ff, &enc, 20, &clip, &stop).unwrap();
        let after = std::fs::metadata(&clip).unwrap();
        let (codec, dur, audio) = info(&ff, &clip).unwrap();
        println!("{enc}: {before} -> {} bytes ({codec})", after.len());
        assert!(matches!(r, Done::Saved(b) if b == before - after.len()));
        assert!(after.len() < before / 2, "much smaller");
        assert!(codec == "av1" || codec == "hevc", "{codec}");
        assert!((dur - 4.0).abs() < 0.2 && audio == 3, "{dur} {audio}");
        assert_eq!(names(&clip), names_before, "stream names kept");
        assert!(after.modified().unwrap().duration_since(old).unwrap_or_default() < Duration::from_secs(2), "date kept");
        assert!(!std::fs::read_dir(&dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with('.')), "no leftovers");
        // Second time: nothing to do.
        assert_eq!(convert(&ff, &enc, 20, &clip, &stop).unwrap(), Done::Skipped);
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

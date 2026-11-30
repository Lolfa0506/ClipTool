//! Phone versions of clips: H.264 in 720p at about 3 Mbit/s, made once and kept for a while.
//! On the go they start fast, use less mobile data and play on every phone (also clips that
//! "Save space" turned into AV1). The newest ones are kept up to 2 GB.

use crate::util::hidden_command;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const KEEP_BYTES: u64 = 2_000_000_000;

pub fn cache_dir() -> PathBuf {
    crate::config::local_dir().join("phone")
}

/// Name of the phone version of `src`: changes when the clip does (size, time).
fn key(src: &Path) -> Option<String> {
    let m = std::fs::metadata(src).ok()?;
    let mtime = m.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs();
    Some(format!("{:x}", md5::compute(format!("{}|{}|{mtime}", src.to_string_lossy(), m.len()))))
}

/// The phone version of `src` in `dir`, if made already.
pub fn cached_in(dir: &Path, src: &Path) -> Option<PathBuf> {
    let p = dir.join(format!("{}.mp4", key(src)?));
    p.is_file().then_some(p)
}

fn video_args(family: &str) -> Vec<&'static str> {
    let rate = ["-b:v", "3M", "-maxrate", "4500k", "-bufsize", "6M"];
    let mut v: Vec<&str> = match family {
        "nvenc" | "nvenc-dl" => vec!["-c:v", "h264_nvenc", "-preset", "p4", "-rc", "vbr", "-profile:v", "high"],
        "amf" => vec!["-c:v", "h264_amf", "-rc", "vbr_peak"],
        "qsv" => vec!["-c:v", "h264_qsv"],
        _ => vec!["-c:v", "libx264", "-preset", "veryfast", "-profile:v", "high"],
    };
    v.extend(rate);
    v
}

fn encode(ffmpeg: &Path, family: &str, src: &Path, dst: &Path) -> Result<(), String> {
    let out = hidden_command(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(crate::util::input(src))
        // Picture and the first sound track (the mix, when a clip has several).
        .args(["-map", "0:v:0", "-map", "0:a:0?", "-vf", "scale=-2:'min(720,ih)',format=yuv420p"])
        .args(video_args(family))
        .args(["-c:a", "aac", "-b:a", "128k", "-ac", "2", "-movflags", "+faststart", "-f", "mp4"])
        .arg(dst)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() && dst.metadata().map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(());
    }
    Err(String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("ffmpeg").to_string())
}

/// The phone version of `src` (made if missing). `family`: the PC's video encoder (nvenc, amf,
/// qsv, cpu); without one that works, the processor makes it.
pub fn make_in(dir: &Path, ffmpeg: &Path, family: &str, src: &Path) -> Result<PathBuf, String> {
    let name = key(src).ok_or("clip not found")?;
    let dst = dir.join(format!("{name}.mp4"));
    if dst.is_file() {
        // Used again: stays longer.
        if let Ok(f) = std::fs::File::options().append(true).open(&dst) {
            let _ = f.set_modified(SystemTime::now());
        }
        return Ok(dst);
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let part = dir.join(format!("{name}.part"));
    let made = encode(ffmpeg, family, src, &part).or_else(|e| {
        if family == "cpu" {
            return Err(e);
        }
        log::info!("phone version with {family} failed ({e}), now with the processor");
        encode(ffmpeg, "cpu", src, &part)
    });
    if let Err(e) = made {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    std::fs::rename(&part, &dst).map_err(|e| e.to_string())?;
    prune(dir, &dst, KEEP_BYTES);
    Ok(dst)
}

/// Only the newest versions up to `keep_bytes` (never `keep`); leftovers of broken runs go.
fn prune(dir: &Path, keep: &Path, keep_bytes: u64) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        let Ok(m) = e.metadata() else { continue };
        let t = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        match p.extension().and_then(|x| x.to_str()) {
            Some("mp4") => files.push((t, m.len(), p)),
            Some("part") if t.elapsed().unwrap_or_default() > Duration::from_secs(3600) => {
                let _ = std::fs::remove_file(&p);
            }
            _ => {}
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    let mut total = 0u64;
    for (_, len, p) in files {
        total += len;
        if total > keep_bytes && p != keep {
            let _ = std::fs::remove_file(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(ff: &Path, p: &Path) -> String {
        let out = hidden_command(ff).arg("-hide_banner").arg("-i").arg(p).output().unwrap();
        String::from_utf8_lossy(&out.stderr).to_string()
    }

    /// A 1080p clip with two sound tracks becomes 720p H.264 with one track; made once.
    #[test]
    fn phone_version() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-mobile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("clip.mp4");
        let ok = hidden_command(&ff)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1920x1080:r=30:d=3", "-f", "lavfi", "-i",
                   "sine=f=440:d=3", "-f", "lavfi", "-i", "sine=f=880:d=3", "-map", "0", "-map", "1", "-map", "2",
                   "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac", "-shortest"])
            .arg(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let cache = dir.join("phone");
        assert!(cached_in(&cache, &src).is_none());
        let out = make_in(&cache, &ff, "cpu", &src).unwrap();
        let info = probe(&ff, &out);
        assert!(info.contains("h264") && info.contains("1280x720"), "{info}");
        assert_eq!(info.matches("Audio:").count(), 1, "{info}");
        assert_eq!(cached_in(&cache, &src), Some(out.clone()));
        let again = make_in(&cache, &ff, "cpu", &src).unwrap();
        assert_eq!(again, out);
        // A changed clip gets a new version.
        std::fs::OpenOptions::new().append(true).open(&src).unwrap().write_all(b"x").unwrap();
        assert!(cached_in(&cache, &src).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keeps_the_newest() {
        let dir = std::env::temp_dir().join(format!("cliptool-mobile-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = SystemTime::now();
        for (i, age) in [(0, 30), (1, 20), (2, 10)] {
            let p = dir.join(format!("{i}.mp4"));
            std::fs::write(&p, vec![0u8; 100]).unwrap();
            std::fs::File::options().append(true).open(&p).unwrap().set_modified(now - Duration::from_secs(age)).unwrap();
        }
        // 250 bytes: the newest two stay, and "0" (the oldest) also when it is the one in use.
        prune(&dir, &dir.join("0.mp4"), 250);
        assert!(dir.join("0.mp4").exists() && dir.join("1.mp4").exists() && dir.join("2.mp4").exists());
        prune(&dir, &dir.join("2.mp4"), 250);
        assert!(!dir.join("0.mp4").exists() && dir.join("1.mp4").exists() && dir.join("2.mp4").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    use std::io::Write;
}

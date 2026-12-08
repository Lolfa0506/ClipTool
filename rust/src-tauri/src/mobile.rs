//! Phone versions of clips: H.264 in 720p at about 3 Mbit/s, made once and kept for a while.
//! On the go they start fast, use less mobile data and play on every phone (also clips that
//! "Save space" turned into AV1). The newest ones are kept up to 2 GB.

use crate::util::{background_command, run};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const KEEP_BYTES: u64 = 2_000_000_000;
/// Longer clips (whole sessions) get no phone version: the PC would work on it for very long, maybe
/// next to a game. 15 minutes, and a little more: clips are never exactly as long as they were set.
pub const MAX_SECONDS: f64 = 15.0 * 60.0 + 5.0;

/// What the phone shows then (it plays the original).
pub fn too_long() -> String {
    if crate::i18n::current() == "de" {
        "Zu lang für eine Handy-Fassung (höchstens 15 Minuten).".into()
    } else {
        "Too long for a phone version (15 minutes at most).".into()
    }
}

pub fn cache_dir() -> PathBuf {
    crate::config::local_dir().join("phone")
}

/// Name of the phone version of `src`: changes when the clip does (size, time).
pub fn key(src: &Path) -> Option<String> {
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
        _ => vec!["-c:v", "libx264", "-preset", "veryfast", "-profile:v", "high", "-threads", "4"],
    };
    v.extend(rate);
    v
}

/// `gpu`: the graphics card reads the clip. What it cannot read, ffmpeg gives to the processor
/// ("auto"), which has the game to run: two threads only.
fn encode(ffmpeg: &Path, family: &str, gpu: bool, src: &Path, dst: &Path) -> std::io::Result<()> {
    let mut cmd = background_command(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-filter_threads", "2", "-threads", "2"]);
    if gpu {
        cmd.args(["-hwaccel", "auto"]);
    }
    cmd.args(crate::util::input(src))
        // Picture and the first sound track (the mix, when a clip has several).
        .args(["-map", "0:v:0", "-map", "0:a:0?", "-vf", "scale=-2:'min(720,ih)',format=yuv420p"])
        .args(video_args(family))
        // (Beside a game fewer threads, see `game_threads`; the last -threads counts.)
        .args(crate::exports::game_threads(crate::util::GAME_RUNS.load(std::sync::atomic::Ordering::SeqCst), crate::recorder::cpu_threads())
            .filter(|_| video_args(family).contains(&"libx264"))
            .map(|n| vec!["-threads".to_string(), n])
            .unwrap_or_default())
        .args(["-c:a", "aac", "-b:a", "128k", "-ac", "2", "-movflags", "+faststart", "-f", "mp4"])
        .arg(dst);
    let out = run(&mut cmd)?;
    if out.status.success() && dst.metadata().map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(());
    }
    Err(std::io::Error::other(String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("ffmpeg").to_string()))
}

/// A file that is being made: it goes again, unless it was moved to its place.
struct Part(PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        // (A virus scanner, or a program that was just ended, may have it open for a moment.)
        for _ in 0..20 {
            match std::fs::remove_file(&self.0) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(50)),
                _ => break,
            }
        }
    }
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
    if crate::media::probe_duration(ffmpeg, src).is_some_and(|d| d > MAX_SECONDS) {
        return Err(too_long());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let part = Part(dir.join(format!("{name}.part")));
    let mut tries = vec![("cpu", false)];
    if family != "cpu" {
        tries.splice(0..0, [(family, true), (family, false)]);
    }
    let mut made = Ok(());
    for (with, gpu) in tries {
        made = encode(ffmpeg, with, gpu, src, &part.0);
        match &made {
            Err(e) if e.kind() != std::io::ErrorKind::Interrupted => log::info!("phone version with {with} failed ({e})"),
            _ => break, // done, or not wanted any more
        }
    }
    made.map_err(|e| e.to_string())?;
    std::fs::rename(&part.0, &dst).map_err(|e| e.to_string())?;
    prune(dir, &dst, KEEP_BYTES, Duration::from_secs(3600));
    Ok(dst)
}

/// Clears up `dir` while no phone version is being made: what a crash left behind, and too many.
pub fn tidy(dir: &Path) {
    prune(dir, Path::new(""), KEEP_BYTES, Duration::ZERO);
}

/// Only the newest versions up to `keep_bytes` (never `keep`); leftovers of broken runs, not touched
/// for `part_age`, go.
fn prune(dir: &Path, keep: &Path, keep_bytes: u64, part_age: Duration) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        let Ok(m) = e.metadata() else { continue };
        let t = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        match p.extension().and_then(|x| x.to_str()) {
            Some("mp4") => files.push((t, m.len(), p)),
            Some("part") if t.elapsed().unwrap_or_default() >= part_age => {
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
    use crate::util::hidden_command;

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
        let hour = Duration::from_secs(3600);
        prune(&dir, &dir.join("0.mp4"), 250, hour);
        assert!(dir.join("0.mp4").exists() && dir.join("1.mp4").exists() && dir.join("2.mp4").exists());
        prune(&dir, &dir.join("2.mp4"), 250, hour);
        assert!(!dir.join("0.mp4").exists() && dir.join("1.mp4").exists() && dir.join("2.mp4").exists());
        // Half a version: it may still be growing. When the phone app starts, none does.
        std::fs::write(dir.join("3.part"), "x").unwrap();
        prune(&dir, &dir.join("2.mp4"), 250, hour);
        assert!(dir.join("3.part").exists());
        tidy(&dir);
        assert!(!dir.join("3.part").exists() && dir.join("1.mp4").exists() && dir.join("2.mp4").exists());
        tidy(&dir.join("none"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// No phone version: too long, stopped, or not a video. Nothing of it stays behind.
    #[test]
    fn no_phone_version() {
        use std::sync::atomic::AtomicBool;
        static STOP: AtomicBool = AtomicBool::new(true);
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-mobile-none-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = dir.join("phone");
        std::fs::create_dir_all(&cache).unwrap();
        let make = |name: &str, secs: &str| {
            let p = dir.join(name);
            let ok = hidden_command(&ff)
                .args(["-v", "error", "-y", "-f", "lavfi", "-i", &format!("color=c=red:s=64x64:r=1:d={secs}"), "-c:v", "libx264", "-preset", "ultrafast"])
                .arg(&p)
                .status()
                .unwrap()
                .success();
            assert!(ok);
            p
        };
        let left = |src: &Path| {
            let part = cache.join(format!("{}.part", key(src).unwrap()));
            std::fs::write(&part, "half").unwrap();
            part
        };
        let session = make("session.mp4", "960");
        assert_eq!(make_in(&cache, &ff, "cpu", &session), Err(too_long()));

        let clip = make("clip.mp4", "20");
        let part = left(&clip);
        let r = crate::util::stoppable(&STOP, || make_in(&cache, &ff, "cpu", &clip));
        assert!(r.is_err() && !part.exists() && cached_in(&cache, &clip).is_none(), "{r:?}");

        let text = dir.join("text.mp4");
        std::fs::write(&text, "no video").unwrap();
        let part = left(&text);
        assert!(make_in(&cache, &ff, "cpu", &text).is_err() && !part.exists());
        // Without all that it works, and the part becomes the version.
        let part = left(&clip);
        assert_eq!(make_in(&cache, &ff, "cpu", &clip).ok(), cached_in(&cache, &clip));
        assert!(cached_in(&cache, &clip).is_some() && !part.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With the graphics card reading the clip (the processor still writes it): what it cannot read,
    /// the processor does, so this works on every PC. Short: somebody may be playing.
    #[test]
    fn read_by_the_graphics_card() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-mobile-gpu-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (src, dst) = (dir.join("clip.mp4"), dir.join("out.mp4"));
        // (High 4:4:4 as well: no graphics card decodes that in H.264.)
        for pix in ["yuv420p", "yuv444p"] {
            let ok = hidden_command(&ff)
                .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30:d=0.5", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", pix])
                .arg(&src)
                .status()
                .unwrap()
                .success();
            assert!(ok);
            encode(&ff, "cpu", true, &src, &dst).unwrap();
            let info = probe(&ff, &dst);
            assert!(info.contains("h264") && info.contains("1280x720") && info.contains("yuv420p"), "{info}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    use std::io::Write;
}

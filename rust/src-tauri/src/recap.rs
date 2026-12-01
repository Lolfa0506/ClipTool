//! Session recap: when a game ends, its best moments become one short video in 9:16, ready
//! for TikTok, Shorts and Reels. From every clip of the session its best moment is taken
//! (around a marker, else the loudest part, else its end, where the kill usually is), the
//! best ones fill up to a minute, in the order they happened.

use std::path::{Path, PathBuf};

use crate::bestof::Candidate;
use crate::exports::{self, MontageOpts};

/// Longest recap and the length of one moment.
pub const MAX_LEN: f64 = 60.0;
const BEFORE: f64 = 5.0;
const AFTER: f64 = 3.0;

/// A moment of a clip for the recap.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub path: PathBuf,
    pub start: f64,
    pub end: f64,
    pub date: i64,
    pub score: u32,
}

/// The moment of a clip `dur` seconds long: around the first marker, else around the loudest
/// part (`peak`), else its last seconds.
pub fn moment(dur: f64, marker: Option<f64>, peak: Option<f64>) -> (f64, f64) {
    let at = marker.or(peak).unwrap_or(dur - 1.0 - AFTER).clamp(0.0, dur);
    let mut start = (at - BEFORE).max(0.0);
    let end = (start + BEFORE + AFTER).min(dur);
    if end - start < BEFORE + AFTER {
        start = (end - BEFORE - AFTER).max(0.0);
    }
    (start, end)
}

/// The best moments that fit into `max_len` (with `overlap` seconds lost at every transition),
/// in the order they happened. None with fewer than two.
pub fn choose(mut all: Vec<(Candidate, f64, f64)>, max_len: f64, overlap: f64) -> Option<Vec<Piece>> {
    all.sort_by(|a, b| b.0.score.cmp(&a.0.score).then(a.0.date.cmp(&b.0.date)));
    let mut picked: Vec<Piece> = Vec::new();
    let mut len = 0.0;
    for (c, start, end) in all {
        let d = end - start;
        if d < 2.0 {
            continue;
        }
        let add = if picked.is_empty() { d } else { d - overlap };
        if len + add > max_len {
            continue;
        }
        len += add;
        picked.push(Piece { path: c.path, start, end, date: c.date, score: c.score });
    }
    if picked.len() < 2 {
        return None;
    }
    picked.sort_by(|a, b| a.date.cmp(&b.date).then(a.start.total_cmp(&b.start)));
    Some(picked)
}

/// Cut each moment out in 9:16 (in `work`), then join them like a montage (transitions, music,
/// watermark from `opts`; its size is set to 1080 x 1920 here).
pub fn render(ffmpeg: &Path, video_args: &[String], pieces: &[Piece], dst: &Path, opts: MontageOpts, work: &Path) -> Result<(), String> {
    std::fs::create_dir_all(work).map_err(|e| e.to_string())?;
    let parts: Vec<PathBuf> = (0..pieces.len()).map(|i| work.join(format!("part{i}.mp4"))).collect();
    // (Also before: the folder is ours, but one of a ClipTool that was killed may have had the same name.)
    let clean = || parts.iter().for_each(|p| { let _ = std::fs::remove_file(p); });
    clean();
    let r = (|| {
        for (p, out) in pieces.iter().zip(&parts) {
            exports::vertical_part(ffmpeg, video_args, &p.path, out, p.start, p.end, 0.5)?;
        }
        let opts = MontageOpts { size: (1080, 1920), ..opts };
        exports::montage(ffmpeg, video_args, &parts, dst, &opts)
    })();
    clean();
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(name: &str, date: i64, score: u32) -> Candidate {
        Candidate { path: PathBuf::from(name), date, score, duration: 30.0 }
    }

    #[test]
    fn moments() {
        assert_eq!(moment(30.0, Some(12.0), Some(20.0)), (7.0, 15.0), "marker first");
        assert_eq!(moment(30.0, None, Some(20.0)), (15.0, 23.0));
        assert_eq!(moment(30.0, None, None), (21.0, 29.0), "the end of an auto clip");
        assert_eq!(moment(30.0, Some(2.0), None), (0.0, 8.0), "not before the start");
        assert_eq!(moment(30.0, Some(29.5), None), (22.0, 30.0), "not after the end");
        assert_eq!(moment(5.0, None, None), (0.0, 5.0), "short clip");
    }

    #[test]
    fn picks_best_in_order() {
        let all: Vec<(Candidate, f64, f64)> = (0..12).map(|i| (cand(&format!("c{i}"), 100 + i, (i * 7 % 50) as u32), 0.0, 8.0)).collect();
        let p = choose(all, MAX_LEN, 0.5).unwrap();
        let len: f64 = p.iter().map(|x| x.end - x.start).sum::<f64>() - 0.5 * (p.len() - 1) as f64;
        assert!(len <= MAX_LEN && p.len() == 7, "{} pieces, {len} s", p.len());
        assert!(p.windows(2).all(|w| w[0].date <= w[1].date), "in the order they happened");
        let min_picked = p.iter().map(|x| x.score).min().unwrap();
        assert!(min_picked >= 14, "the best ones: {min_picked}");
        assert_eq!(choose(vec![(cand("one", 1, 50), 0.0, 8.0)], MAX_LEN, 0.5), None);
    }

    /// A real recap from three test clips: 9:16, the right length. Skipped without ffmpeg.
    #[test]
    fn renders_vertical() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-recap-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut pieces = Vec::new();
        for i in 0..3 {
            let p = dir.join(format!("Game_{i}.mp4"));
            assert!(crate::util::hidden_command(&ff)
                .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1920x1080:r=60:d=12", "-f", "lavfi", "-i", "sine=f=440:d=12",
                       "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac", "-shortest"])
                .arg(&p).status().unwrap().success());
            let (start, end) = moment(12.0, None, None);
            pieces.push(Piece { path: p, start, end, date: i, score: 10 });
        }
        let args: Vec<String> = ["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"].map(String::from).to_vec();
        let dst = dir.join("recap.mp4");
        render(&ff, &args, &pieces, &dst, MontageOpts::default(), &dir.join("work")).unwrap();
        let p = crate::exports::probe(&ff, &dst).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((p.width, p.height), (1080, 1920));
        assert!((p.duration - (3.0 * 8.0 - 2.0 * 0.5)).abs() < 0.3, "{}", p.duration);
        assert!(p.audio);
    }
}

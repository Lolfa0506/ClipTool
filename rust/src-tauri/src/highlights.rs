//! Loud moments in a clip (shouting, explosions, a crowd of shots): suggested as short clips.
//!
//! The sound is measured in 0.1 s steps. A moment is loud when it is clearly above the clip's
//! usual level, so it works in every game, quiet or noisy.

use std::io::Read;
use std::path::Path;

use serde::Serialize;

use crate::exports::output;
use crate::util::background_command;
use crate::watermark::Work;

/// Length of one measuring step in seconds.
pub const STEP: f64 = 0.1;
/// Most suggestions per clip.
const MAX_MOMENTS: usize = 8;
/// How much louder than the usual level counts as loud (dB).
const ABOVE: f64 = 12.0;
/// Quieter than this is never a highlight (dBFS).
const FLOOR: f64 = -32.0;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Moment {
    pub start: f64,
    pub end: f64,
    /// Where the loudest part is.
    pub peak: f64,
    /// How much louder than usual, in dB.
    pub score: f64,
}

/// Samples per second that are measured.
const RATE: usize = 8000;

/// Level of every 0.1 s step (dBFS) of the first audio track.
pub fn levels(ffmpeg: &Path, src: &Path) -> Result<Vec<f64>, String> {
    // Through a small file (1 MB per minute): the sound of a long session would fill the memory, and what
    // `util::run` waits for ends with ClipTool and when it is told to.
    let work = Work::new("Levels")?;
    let raw = work.0.join("sound.raw");
    let out = output(
        background_command(ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-threads", "1"])
            .args(crate::util::input(src))
            .args(["-map", "0:a:0", "-vn", "-ac", "1", "-ar", &RATE.to_string(), "-f", "s16le"])
            .arg(&raw),
    )?;
    if !out.status.success() {
        return Err(crate::i18n::t("hl_no_audio").into());
    }
    std::fs::File::open(&raw).and_then(levels_of).map_err(|e| e.to_string())
}

/// The levels of 16 bit samples, which are read one step at a time.
fn levels_of(mut sound: impl Read) -> std::io::Result<Vec<f64>> {
    let n = (RATE as f64 * STEP) as usize;
    let mut step = Vec::with_capacity(n * 2);
    let mut out = Vec::new();
    loop {
        step.clear();
        sound.by_ref().take(n as u64 * 2).read_to_end(&mut step)?;
        let c: Vec<f64> = step.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f64 / 32768.0).collect();
        if c.len() * 2 >= n {
            let rms = (c.iter().map(|v| v * v).sum::<f64>() / c.len() as f64).sqrt();
            out.push((20.0 * rms.max(1e-6).log10()).max(-120.0));
        }
        if step.len() < n * 2 {
            return Ok(out);
        }
    }
}

/// Loud moments from the step levels: groups of loud steps, padded so the build-up is in the
/// clip (3 s before, 2 s after), 5 to 20 s long, the loudest ones first, at most 8, in time order.
pub fn detect(db: &[f64]) -> Vec<Moment> {
    if db.len() < 30 {
        return Vec::new();
    }
    let dur = db.len() as f64 * STEP;
    let mut sorted = db.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let usual = sorted[sorted.len() / 2];
    let threshold = (usual + ABOVE).max(FLOOR);
    // Groups of loud steps less than 2 s apart.
    let mut groups: Vec<(usize, usize, usize, f64)> = Vec::new(); // first, last, peak step, peak dB
    for (i, &v) in db.iter().enumerate() {
        if v < threshold {
            continue;
        }
        match groups.last_mut() {
            Some(g) if i - g.1 <= 20 => {
                g.1 = i;
                if v > g.3 {
                    g.2 = i;
                    g.3 = v;
                }
            }
            _ => groups.push((i, i, i, v)),
        }
    }
    let mut out: Vec<Moment> = Vec::new();
    for (first, last, peak_i, peak_db) in groups {
        let loud_steps = db[first..=last].iter().filter(|&&v| v >= threshold).count();
        if loud_steps < 2 && peak_db < threshold + 6.0 {
            continue; // a single click
        }
        let peak = (peak_i as f64 + 0.5) * STEP;
        let mut start = (first as f64 * STEP - 3.0).max(0.0);
        let mut end = ((last + 1) as f64 * STEP + 2.0).min(dur);
        if end - start > 20.0 {
            start = start.max(peak - 12.0);
            end = end.min(start + 20.0);
        }
        if end - start < 5.0 {
            end = (start + 5.0).min(dur);
            start = (end - 5.0).max(0.0);
        }
        let m = Moment { start: round(start), end: round(end), peak: round(peak), score: round(peak_db - usual) };
        match out.last_mut() {
            // Overlapping after the padding: one moment.
            Some(prev) if m.start <= prev.end => {
                prev.end = prev.end.max(m.end);
                if m.score > prev.score {
                    prev.score = m.score;
                    prev.peak = m.peak;
                }
            }
            _ => out.push(m),
        }
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out.truncate(MAX_MOMENTS);
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

fn round(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

pub fn find(ffmpeg: &Path, src: &Path) -> Result<Vec<Moment>, String> {
    let m = detect(&levels(ffmpeg, src)?);
    log::info!("highlights in {}: {}", src.display(), m.len());
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::hidden_command;

    fn quiet_with(loud: &[(f64, f64, f64)], len: f64) -> Vec<f64> {
        (0..(len / STEP) as usize)
            .map(|i| {
                let t = i as f64 * STEP;
                loud.iter().find(|(a, b, _)| t >= *a && t < *b).map(|l| l.2).unwrap_or(-40.0 + (i % 7) as f64 * 0.5)
            })
            .collect()
    }

    #[test]
    fn finds_loud_parts() {
        let m = detect(&quiet_with(&[(10.0, 11.0, -12.0), (40.0, 43.0, -8.0)], 60.0));
        assert_eq!(m.len(), 2, "{m:?}");
        assert_eq!((m[0].start, m[0].end), (7.0, 13.0));
        assert_eq!((m[1].start, m[1].end), (37.0, 45.0));
        assert!(m[1].score > m[0].score && m[0].score > 20.0);
        assert!((m[1].peak - 40.05).abs() < 0.01);
    }

    #[test]
    fn ignores_clicks_quiet_and_flat() {
        // One loud step only a little above the threshold: a click.
        assert!(detect(&quiet_with(&[(20.0, 20.1, -26.0)], 60.0)).is_empty());
        // Everything quiet, or everything equally loud: nothing stands out.
        assert!(detect(&vec![-70.0; 600]).is_empty());
        assert!(detect(&vec![-10.0; 600]).is_empty());
        // Too short to judge.
        assert!(detect(&[-5.0; 10]).is_empty());
    }

    #[test]
    fn merges_and_limits() {
        // Two bursts 3 s apart become one moment after padding.
        let m = detect(&quiet_with(&[(10.0, 10.5, -10.0), (13.0, 13.5, -10.0)], 40.0));
        assert_eq!(m.len(), 1, "{m:?}");
        assert_eq!((m[0].start, m[0].end), (7.0, 15.5));
        // A long loud stretch is cut to 20 s around its peak; at most 8 moments.
        let mut db = quiet_with(&[(5.0, 45.0, -15.0)], 300.0);
        db[300] = -5.0;
        let bursts: Vec<(f64, f64, f64)> = (0..12).map(|k| (60.0 + k as f64 * 20.0, 61.0 + k as f64 * 20.0, -10.0)).collect();
        for (a, b, v) in &bursts {
            for i in (*a / STEP) as usize..(*b / STEP) as usize {
                db[i] = *v;
            }
        }
        let m = detect(&db);
        assert_eq!(m.len(), 8);
        let long = m.iter().find(|x| x.start < 30.0).expect("long stretch kept as the loudest");
        assert!(long.end - long.start <= 20.0 + 1e-9 && (long.peak - 30.05).abs() < 0.01, "{long:?}");
    }

    /// Real clip: quiet tone with a loud burst at 6-7 s (skipped if ffmpeg is not installed).
    #[test]
    fn finds_burst_in_file() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-hl-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("burst.mp4");
        let ok = hidden_command(&ff)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "color=c=black:s=320x180:r=30:d=15", "-f", "lavfi", "-i",
                   "sine=f=300:r=48000:d=15,volume='if(between(t,6,7),1,0.01)':eval=frame", "-shortest",
                   "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac"])
            .arg(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let m = find(&ff, &src).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(m.len(), 1, "{m:?}");
        assert!(m[0].start <= 6.0 && m[0].end >= 7.0 && (m[0].peak - 6.5).abs() < 0.6, "{m:?}");
    }

    /// What `levels` did before: all samples in memory.
    fn levels_at_once(bytes: &[u8]) -> Vec<f64> {
        let samples: Vec<f64> = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f64 / 32768.0).collect();
        let n = (RATE as f64 * STEP) as usize;
        samples
            .chunks(n)
            .filter(|c| c.len() * 2 >= n)
            .map(|c| {
                let rms = (c.iter().map(|v| v * v).sum::<f64>() / c.len() as f64).sqrt();
                (20.0 * rms.max(1e-6).log10()).max(-120.0)
            })
            .collect()
    }

    /// A reader that gives only a few bytes at a time, like a pipe.
    struct Drops<'a>(&'a [u8], usize);

    impl Read for Drops<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.1 = self.1 % 977 + 13;
            let n = self.1.min(buf.len()).min(self.0.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    #[test]
    fn levels_step_by_step_are_the_same() {
        let sound: Vec<u8> = (0..81_000u32).flat_map(|i| (((i.wrapping_mul(2_654_435_761) >> 17) as i16 as f64 * (i as f64 / 9000.0).sin()) as i16).to_le_bytes()).collect();
        // Ends on a step, in the middle of one, just before and after its half, in the middle of a sample.
        for len in [0, 1, 2, 798, 799, 800, 801, 1599, 1600, 1601, 2400, 160_000, 161_999, 162_000] {
            let all = levels_at_once(&sound[..len]);
            assert_eq!(levels_of(&sound[..len]).unwrap(), all, "{len}");
            assert_eq!(levels_of(Drops(&sound[..len], 0)).unwrap(), all, "{len}");
        }
    }

    /// The same on the sound of a file, as ffmpeg gives it, and it can be stopped. Skipped without ffmpeg.
    #[test]
    fn levels_of_a_file_are_the_same() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = Work::new("hl-same-test").unwrap();
        let src = dir.0.join("a.m4a");
        assert!(hidden_command(&ff).args(["-v", "error", "-y", "-f", "lavfi", "-i", "anoisesrc=d=47.37:c=pink:r=48000:seed=7,volume='0.5+0.5*sin(t)':eval=frame",
                                         "-c:a", "aac"]).arg(&src).status().unwrap().success());
        let all = hidden_command(&ff).args(["-hide_banner", "-loglevel", "error"]).args(crate::util::input(&src))
            .args(["-map", "0:a:0", "-vn", "-ac", "1", "-ar", "8000", "-f", "s16le", "-"]).output().unwrap().stdout;
        let got = levels(&ff, &src).unwrap();
        assert!(got.len() > 470);
        assert_eq!(got, levels_at_once(&all));
        static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
        assert_eq!(crate::util::stoppable(&STOP, || levels(&ff, &src)), Err("stopped".to_string()));
    }
}

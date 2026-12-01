//! ffmpeg helpers for finished clips: duration, thumbnail, frame-accurate trim.

use std::path::Path;
use std::process::Stdio;

use crate::util::{hidden_command, input};

/// Seconds, read from `ffmpeg -i` (no ffprobe needed).
pub fn probe_duration(ffmpeg: &Path, path: &Path) -> Option<f64> {
    let out = hidden_command(ffmpeg).arg("-hide_banner").args(input(path)).stdout(Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&out.stderr);
    let re = regex::Regex::new(r"Duration: (\d+):(\d+):(\d+(?:\.\d+)?)").unwrap();
    let c = re.captures(&text)?;
    Some(c[1].parse::<f64>().ok()? * 3600.0 + c[2].parse::<f64>().ok()? * 60.0 + c[3].parse::<f64>().ok()?)
}

pub fn make_thumbnail(ffmpeg: &Path, path: &Path, out: &Path) -> bool {
    if let Some(dir) = out.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let image = path.extension().map(|x| x.eq_ignore_ascii_case("png")).unwrap_or(false);
    for &seek in if image { &["0"][..] } else { &["1", "0"] } {
        let _ = hidden_command(ffmpeg)
            .args(["-v", "error", "-y", "-ss", seek])
            .args(input(path))
            .args(["-frames:v", "1", "-vf", "scale=640:-2", "-q:v", "3"])
            .arg(out)
            .output();
        if out.metadata().map(|m| m.len() > 0).unwrap_or(false) {
            return true;
        }
    }
    false
}

pub fn encode_args(family: &str, encoder: &str, quality: u32) -> Vec<String> {
    let q = quality.to_string();
    let v: Vec<&str> = match family {
        "nvenc" | "nvenc-dl" => vec!["-c:v", encoder, "-preset", "p5", "-tune", "hq", "-rc", "vbr", "-cq", &q, "-b:v", "0"],
        "amf" => vec!["-c:v", encoder, "-rc", "qvbr", "-qvbr_quality_level", &q],
        "qsv" => vec!["-c:v", encoder, "-global_quality", &q],
        _ => vec!["-c:v", encoder, "-preset", if encoder == "libsvtav1" { "8" } else { "veryfast" }, "-crf", &q],
    };
    let mut a: Vec<String> = v.into_iter().map(String::from).collect();
    a.extend(["-pix_fmt".to_string(), "yuv420p".to_string()]);
    a
}

/// Cut [start, end] seconds out of src. Re-encodes so the cut is exact to the frame.
/// All audio tracks are kept; `mark` adds the watermark.
pub fn export_trim(ffmpeg: &Path, src: &Path, dst: &Path, start: f64, end: f64, video_args: &[String],
                   mark: Option<&crate::watermark::Mark>) -> Result<(), String> {
    let work = crate::watermark::Work::new("Trim")?;
    let mut cmd = hidden_command(ffmpeg);
    cmd.current_dir(&work.0)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-ss", &format!("{start:.3}")])
        .args(input(src))
        .args(["-t", &format!("{:.3}", (end - start).max(0.1))]);
    match mark {
        Some(m) => {
            let p = crate::exports::probe(ffmpeg, src)?;
            let graph = crate::watermark::complex(Some(m), &work.0, "", p.width, p.height)?;
            cmd.args(["-filter_complex", &graph, "-map", "[vout]", "-map", "0:a?"]);
        }
        None => {
            cmd.args(["-map", "0:v:0", "-map", "0:a?"]);
        }
    }
    let out = cmd
        .args(video_args)
        .args(["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"])
        .arg(dst)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() && dst.exists() {
        Ok(())
    } else {
        let _ = std::fs::remove_file(dst);
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        Err(if err.is_empty() { crate::i18n::t("ffmpeg_error").into() } else { err })
    }
}

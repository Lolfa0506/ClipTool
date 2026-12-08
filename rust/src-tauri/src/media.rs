//! ffmpeg helpers for finished clips: duration, thumbnail, frame-accurate trim.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::exports::{finish, output};
use crate::util::{background_command, input};

/// Seconds, read from `ffmpeg -i` (no ffprobe needed).
pub fn probe_duration(ffmpeg: &Path, path: &Path) -> Option<f64> {
    let out = output(background_command(ffmpeg).arg("-hide_banner").args(input(path))).ok()?;
    duration_in(&String::from_utf8_lossy(&out.stderr))
}

/// The duration in what `ffmpeg -i` says about a file.
pub(crate) fn duration_in(text: &str) -> Option<f64> {
    let re = regex::Regex::new(r"Duration: (\d+):(\d+):(\d+(?:\.\d+)?)").unwrap();
    let c = re.captures(text)?;
    Some(c[1].parse::<f64>().ok()? * 3600.0 + c[2].parse::<f64>().ok()? * 60.0 + c[3].parse::<f64>().ok()?)
}

/// The preview picture `out` of a clip or screenshot. It is there completely or not at all: a file that
/// exists counts as done for ever.
pub fn make_thumbnail(ffmpeg: &Path, path: &Path, out: &Path) -> bool {
    if let Some(dir) = out.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // (A name of its own: the window and the phone may ask for the same clip at the same time.)
    static N: AtomicU32 = AtomicU32::new(0);
    let tmp: PathBuf = out.with_file_name(format!(".{}-{}-{}.jpg", out.file_stem().unwrap_or_default().to_string_lossy(),
                                                  std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let image = path.extension().map(|x| x.eq_ignore_ascii_case("png")).unwrap_or(false);
    // Only keyframes (every 2 s in a recording), the first one after the first second: nothing else has to
    // be decoded. A clip without one there shows its first picture.
    let tries: &[&[&str]] =
        if image { &[&[]] } else { &[&["-skip_frame", "nokey", "-ss", "1", "-t", "8"], &["-skip_frame", "nokey"], &[]] };
    let made = tries.iter().any(|how| {
        let ok = output(
            background_command(ffmpeg)
                .args(["-v", "error", "-y", "-filter_threads", "1", "-threads", "1"])
                .args(*how)
                .args(input(path))
                .args(["-map", "0:v:0", "-frames:v", "1", "-vf", "scale=640:-2", "-q:v", "3", "-threads", "1"])
                .arg(&tmp),
        )
        .is_ok_and(|o| o.status.success());
        ok && tmp.metadata().is_ok_and(|m| m.len() > 0)
    });
    // (The other call may have been faster, and the window may have its picture open.)
    let there = made && (std::fs::rename(&tmp, out).is_ok() || out.metadata().is_ok_and(|m| m.len() > 0));
    let _ = std::fs::remove_file(&tmp);
    there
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
    let mut cmd = background_command(ffmpeg);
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
    finish(dst, |tmp| {
        let out = output(cmd.args(crate::exports::calm(video_args)).args(["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]).arg(tmp))?;
        if out.status.success() {
            return Ok(());
        }
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        Err(if err.is_empty() { crate::i18n::t("ffmpeg_error").into() } else { err })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::{hidden_command, stoppable};
    use crate::watermark::Work;
    use std::sync::atomic::AtomicBool;

    fn make(ff: &Path, out: &Path, args: &[&str]) {
        let o = hidden_command(ff).args(["-v", "error", "-y"]).args(args).arg(out).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    /// Mean red, green and blue of a picture.
    fn color(ff: &Path, p: &Path) -> Vec<u8> {
        hidden_command(ff).args(["-v", "error", "-i"]).arg(p).args(["-vf", "scale=1:1:flags=area", "-pix_fmt", "rgb24", "-f", "rawvideo", "-"])
            .output().unwrap().stdout
    }

    #[test]
    fn reads_the_duration() {
        assert_eq!(duration_in("  Duration: 01:02:03.50, start: 0.000000, bitrate: 1 kb/s"), Some(3723.5));
        assert_eq!(duration_in("  Duration: N/A, bitrate: N/A"), None);
    }

    /// Previews of all kinds of files; complete or not there at all. Skipped without ffmpeg.
    #[test]
    fn previews() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = Work::new("thumb-test").unwrap();
        let thumbs = dir.0.join("thumbs");
        // Red for 0.9 s (a fade or a loading screen), then green.
        let src = "color=c=red:s=320x180:r=30:d=0.9[a];color=c=lime:s=320x180:r=30:d=5.1[b];[a][b]concat=n=2:v=1:a=0";
        let x264 = ["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"];
        let x265 = ["-c:v", "libx265", "-preset", "ultrafast", "-x265-params", "log-level=none", "-pix_fmt", "yuv420p"];
        let av1 = ["-c:v", "libsvtav1", "-preset", "12", "-svtav1-params", "lp=2", "-pix_fmt", "yuv420p"];
        for (name, codec, gop, want) in [
            ("a.mp4", &x264[..], "60", [0, 255]), ("b.mp4", &x265[..], "60", [0, 255]), ("c.mp4", &av1[..], "60", [0, 255]),
            // One keyframe only: its picture.
            ("d.mp4", &x264[..], "9999", [255, 0]),
        ] {
            let p = dir.0.join(name);
            let mut args = vec!["-f", "lavfi", "-i", src, "-g", gop];
            args.extend(codec);
            make(&ff, &p, &args);
            let out = thumbs.join(name).with_extension("jpg");
            assert!(make_thumbnail(&ff, &p, &out), "{name}");
            let c = color(&ff, &out);
            assert!((c[0] as i32 - want[0]).abs() < 12 && (c[1] as i32 - want[1]).abs() < 12, "{name}: {c:?}");
        }
        // Shorter than a second, and a screenshot.
        make(&ff, &dir.0.join("e.mp4"), &["-f", "lavfi", "-i", "color=c=blue:s=320x180:r=30:d=0.4", "-c:v", "libx264", "-pix_fmt", "yuv420p"]);
        make(&ff, &dir.0.join("f.png"), &["-f", "lavfi", "-i", "color=c=blue:s=320x180", "-frames:v", "1"]);
        for name in ["e.mp4", "f.png"] {
            let out = thumbs.join(name).with_extension("jpg");
            assert!(make_thumbnail(&ff, &dir.0.join(name), &out) && color(&ff, &out)[2] > 240, "{name}");
        }
        // Nothing to see: no file at all.
        std::fs::write(dir.0.join("g.mp4"), [0u8; 5000]).unwrap();
        make(&ff, &dir.0.join("h.mp4"), &["-f", "lavfi", "-i", "sine=d=2", "-c:a", "aac"]);
        for name in ["g.mp4", "h.mp4", "missing.mp4"] {
            assert!(!make_thumbnail(&ff, &dir.0.join(name), &thumbs.join(name).with_extension("jpg")), "{name}");
        }
        // Told to stop.
        static STOP: AtomicBool = AtomicBool::new(true);
        assert!(!stoppable(&STOP, || make_thumbnail(&ff, &dir.0.join("a.mp4"), &thumbs.join("stopped.jpg"))));
        // Several for the same clip at once.
        let (a, t) = (dir.0.join("a.mp4"), thumbs.join("same.jpg"));
        std::thread::scope(|s| {
            let all: Vec<_> = (0..4).map(|_| s.spawn(|| make_thumbnail(&ff, &a, &t))).collect();
            assert!(all.into_iter().all(|h| h.join().unwrap()));
        });
        assert!(color(&ff, &t)[1] > 240);
        assert_eq!(names(&thumbs), ["a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg", "f.jpg", "same.jpg"]);
    }

    /// A trim that fails or is stopped leaves nothing behind, and no trim replaces a file. Skipped without ffmpeg.
    #[test]
    fn trims_completely_or_not_at_all() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        static STOP: AtomicBool = AtomicBool::new(true);
        let dir = Work::new("trim-test").unwrap();
        let src = dir.0.join("a.mp4");
        make(&ff, &src, &["-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=4", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"]);
        let args: Vec<String> = ["-c:v", "libx264", "-preset", "ultrafast"].map(String::from).to_vec();
        let dst = dir.0.join("a_schnitt.mp4");
        assert!(export_trim(&ff, &src, &dst, 1.0, 3.0, &["-c:v".into(), "nonsense".into()], None).is_err());
        assert!(export_trim(&ff, &dir.0.join("missing.mp4"), &dst, 1.0, 3.0, &args, None).is_err());
        assert_eq!(stoppable(&STOP, || export_trim(&ff, &src, &dst, 1.0, 3.0, &args, None)), Err("stopped".to_string()));
        assert_eq!(names(&dir.0), ["a.mp4"]);
        export_trim(&ff, &src, &dst, 1.0, 3.0, &args, None).unwrap();
        assert!((probe_duration(&ff, &dst).unwrap() - 2.0).abs() < 0.1);
        let size = dst.metadata().unwrap().len();
        assert_eq!(export_trim(&ff, &src, &dst, 1.0, 1.5, &args, None), Err(crate::i18n::t("name_exists").to_string()));
        assert_eq!(dst.metadata().unwrap().len(), size);
        assert_eq!(names(&dir.0), ["a.mp4", "a_schnitt.mp4"]);
    }
}

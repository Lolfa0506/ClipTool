//! Effects on a finished clip: slow motion, zoom and text (titles and subtitles).
//!
//! Everything is rendered in one ffmpeg run. The clip is cut into segments at the borders
//! of the slow-motion and zoom effects; every segment is its own seeked input (so nothing
//! is buffered in memory), gets its zoom and speed, and the segments are joined again.
//! Texts are drawn on the joined video, at the times they end up at after the slow motion.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::exports::{probe, Probe};
use crate::watermark::Mark;
use crate::i18n::t;
use crate::util::hidden_command;

pub const MAX_EFFECTS: usize = 40;
const MAX_TEXT: usize = 300;
/// Shortest effect and shortest segment, in seconds.
const MIN_LEN: f64 = 0.1;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Effect {
    /// Slower playback, `speed` from 0.25 to 1. The sound gets slower and deeper.
    Slow { start: f64, end: f64, speed: f64 },
    /// Zoom in by `factor`. `x`/`y` (0..1) place the zoomed frame like a crop position:
    /// 0 = left/top edge, 1 = right/bottom edge. Eases in and out.
    Zoom { start: f64, end: f64, factor: f64, x: f64, y: f64 },
    /// Text on top of the video. `pos`: "top", "middle" or "bottom"; `size`: "s", "m" or "l".
    Text { start: f64, end: f64, text: String, pos: String, size: String },
}

impl Effect {
    fn range(&self) -> (f64, f64) {
        match self {
            Effect::Slow { start, end, .. } | Effect::Zoom { start, end, .. } | Effect::Text { start, end, .. } => {
                (*start, *end)
            }
        }
    }
}

/// Own levels for game sound and microphone (clips with separate audio tracks: 1 = game, 2 = mic).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct AudioMix {
    pub game: f64,
    pub mic: f64,
}

impl AudioMix {
    /// Levels from 0 to 2; None if nothing changes.
    pub fn clean(self) -> Option<AudioMix> {
        let m = AudioMix { game: num(self.game, 0.0, 2.0, 1.0), mic: num(self.mic, 0.0, 2.0, 1.0) };
        ((m.game - 1.0).abs() > 0.004 || (m.mic - 1.0).abs() > 0.004).then_some(m)
    }
}

/// One piece of the clip with the same speed and zoom all the way through.
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub speed: f64,
    /// (start, end, factor, x, y) of the zoom effect covering this piece.
    pub zoom: Option<(f64, f64, f64, f64, f64)>,
}

fn num(v: f64, lo: f64, hi: f64, default: f64) -> f64 {
    if v.is_finite() { v.clamp(lo, hi) } else { default }
}

/// Valid effects only, clamped to the clip: ranges inside [0, dur], sane factors, short texts.
pub fn sanitize(effects: &[Effect], dur: f64) -> Vec<Effect> {
    let mut out = Vec::new();
    for e in effects.iter().take(MAX_EFFECTS) {
        let (a, b) = e.range();
        let (start, end) = (num(a, 0.0, dur, 0.0), num(b, 0.0, dur, 0.0));
        if end - start < MIN_LEN {
            continue;
        }
        match e {
            Effect::Slow { speed, .. } => {
                let speed = num(*speed, 0.25, 1.0, 1.0);
                if speed < 0.99 {
                    out.push(Effect::Slow { start, end, speed });
                }
            }
            Effect::Zoom { factor, x, y, .. } => {
                let factor = num(*factor, 1.0, 4.0, 1.0);
                if factor >= 1.05 {
                    out.push(Effect::Zoom { start, end, factor, x: num(*x, 0.0, 1.0, 0.5), y: num(*y, 0.0, 1.0, 0.5) });
                }
            }
            Effect::Text { text, pos, size, .. } => {
                let text: String = text.replace('\r', "").trim().chars().take(MAX_TEXT).collect();
                if text.is_empty() {
                    continue;
                }
                let pos = if ["top", "middle", "bottom"].contains(&pos.as_str()) { pos.clone() } else { "bottom".into() };
                let size = if ["s", "m", "l"].contains(&size.as_str()) { size.clone() } else { "m".into() };
                out.push(Effect::Text { start, end, text, pos, size });
            }
        }
    }
    out
}

/// Cut [0, dur] at every slow-motion and zoom border. Overlapping slow motions use the slowest
/// speed, overlapping zooms the first one. Neighbours with the same settings are merged.
pub fn segments(effects: &[Effect], dur: f64) -> Vec<Segment> {
    let mut cuts = vec![0.0, dur];
    for e in effects {
        if !matches!(e, Effect::Text { .. }) {
            let (a, b) = e.range();
            cuts.extend([a, b]);
        }
    }
    cuts.retain(|c| c.is_finite() && *c >= 0.0 && *c <= dur);
    cuts.sort_by(|a, b| a.total_cmp(b));
    cuts.dedup_by(|later, earlier| *later - *earlier < 0.02);
    if let Some(last) = cuts.last_mut() {
        *last = dur; // a cut just before the end was merged into the end
    }
    let mut out: Vec<Segment> = Vec::new();
    for w in cuts.windows(2) {
        let (start, end) = (w[0], w[1]);
        let mid = (start + end) / 2.0;
        let covers = |e: &Effect| {
            let (a, b) = e.range();
            a <= mid && mid < b
        };
        let speed = effects.iter().filter(|e| covers(e)).fold(1.0f64, |m, e| match e {
            Effect::Slow { speed, .. } => m.min(*speed),
            _ => m,
        });
        let zoom = effects.iter().filter(|e| covers(e)).find_map(|e| match e {
            Effect::Zoom { start, end, factor, x, y } => Some((*start, *end, *factor, *x, *y)),
            _ => None,
        });
        match out.last_mut() {
            Some(prev) if prev.speed == speed && prev.zoom == zoom => prev.end = end,
            _ => out.push(Segment { start, end, speed, zoom }),
        }
    }
    out
}

/// Where time `t` of the original clip lands in the result (slow motion makes it longer).
pub fn out_time(segs: &[Segment], t: f64) -> f64 {
    segs.iter()
        .map(|s| {
            if t >= s.end {
                (s.end - s.start) / s.speed
            } else if t > s.start {
                (t - s.start) / s.speed
            } else {
                0.0
            }
        })
        .sum()
}

/// The filter graph. Inputs 0..n are the segments; text k is read from "t{k}.txt" and drawn
/// with `font` (both relative to ffmpeg's working folder, so no path needs escaping).
pub(crate) fn graph(p: &Probe, segs: &[Segment], effects: &[Effect], font: &str, mix: Option<AudioMix>, mark: Option<&Mark>) -> String {
    let fps = &p.fps;
    let fpsv: f64 = fps.parse().unwrap_or(60.0);
    let mut f = String::new();
    for (i, s) in segs.iter().enumerate() {
        f += &format!("[{i}:v:0]setpts=PTS-STARTPTS,format=yuv420p");
        if let Some((zs, ze, factor, x, y)) = s.zoom {
            // Ramp 0..1 over the first and last `r` seconds of the zoom (smoothstep), in clip time.
            let r = ((ze - zs) / 3.0).clamp(0.01, 0.3);
            let tt = format!("({:.4}+on/{fpsv})", s.start);
            // zoompan passes the input timestamps through: give it frame numbers at the clip's
            // rate before, and count the frames again after it.
            f += &format!(
                ",fps={fps},zoompan=z='st(0,clip(min(({tt}-{zs:.4})/{r:.4},({ze:.4}-{tt})/{r:.4}),0,1));1+{:.4}*ld(0)*ld(0)*(3-2*ld(0))'\
                 :x='(iw-iw/zoom)*{x:.4}':y='(ih-ih/zoom)*{y:.4}':d=1:s={}x{}:fps={fps},setpts=N/({fpsv}*TB)",
                factor - 1.0,
                p.width,
                p.height
            );
        }
        if s.speed < 0.999 {
            f += &format!(",setpts=PTS/{:.4}", s.speed);
        }
        f += &format!(",fps={fps},setsar=1[v{i}];");
        if p.audio {
            match mix.filter(|_| p.audio_tracks >= 3) {
                Some(m) => f += &format!(
                    "[{i}:a:1]asetpts=PTS-STARTPTS,aformat=sample_fmts=fltp:channel_layouts=stereo,volume={:.3}[g{i}];\
                     [{i}:a:2]asetpts=PTS-STARTPTS,aformat=sample_fmts=fltp:channel_layouts=stereo,volume={:.3}[m{i}];\
                     [g{i}][m{i}]amix=inputs=2:normalize=0:duration=longest,alimiter=limit=0.98:level=0,\
                     aformat=sample_fmts=fltp:channel_layouts=stereo",
                    m.game, m.mic
                ),
                None => f += &format!("[{i}:a:0]asetpts=PTS-STARTPTS,aformat=sample_fmts=fltp:channel_layouts=stereo"),
            }
            if s.speed < 0.999 {
                let sr = p.sample_rate;
                f += &format!(",asetrate={},aresample={sr}", (sr as f64 * s.speed).round() as u32);
            }
            f += &format!("[a{i}];");
        }
    }
    let n = segs.len();
    if n > 1 {
        for i in 0..n {
            f += &format!("[v{i}]");
            if p.audio {
                f += &format!("[a{i}]");
            }
        }
        f += &format!("concat=n={n}:v=1:a={}[vc]{};", p.audio as u8, if p.audio { "[aout]" } else { "" });
    } else {
        f += "[v0]null[vc];";
        if p.audio {
            f += "[a0]anull[aout];";
        }
    }
    let h = p.height as f64;
    let mut k = 0;
    let mut draw = Vec::new();
    for e in effects {
        let Effect::Text { start, end, pos, size, .. } = e else { continue };
        let (a, b) = (out_time(segs, *start), out_time(segs, *end));
        let fade = ((b - a) / 2.0).clamp(0.01, 0.2);
        let fs = (h * match size.as_str() { "s" => 0.045, "l" => 0.1, _ => 0.07 }).round().max(8.0);
        let border = (fs * 0.07).round().max(1.0);
        let y = match pos.as_str() {
            "top" => format!("{:.0}", h * 0.06),
            "middle" => "(h-text_h)/2".to_string(),
            _ => format!("{:.0}-text_h", h * 0.94),
        };
        draw.push(format!(
            "drawtext={font}:textfile=t{k}.txt:expansion=none:text_align=C:fontsize={fs}:fontcolor=white\
             :borderw={border}:bordercolor=black@0.85:shadowcolor=black@0.4:shadowx=0:shadowy={border}\
             :x=(w-text_w)/2:y={y}:alpha='clip(min((t-{a:.3})/{fade:.3},({b:.3}-t)/{fade:.3}),0,1)'\
             :enable='between(t,{a:.3},{b:.3})'"
        ));
        k += 1;
    }
    let last = if mark.is_some() { "[vt]" } else { "[vout]" };
    if draw.is_empty() {
        f += &format!("[vc]null{last}");
    } else {
        f += &format!("[vc]{}{last}", draw.join(","));
    }
    if let Some(m) = mark {
        f += ";";
        f += &m.filter("[vt]", "[vout]", p.width, p.height, font, "e");
    }
    f
}

/// Bold Windows font copied into the work folder: "fontfile=font.ttf" (or a font name).
pub(crate) fn copy_font(work: &Path) -> String {
    let fonts = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("Fonts");
    for name in ["segoeuib.ttf", "arialbd.ttf", "arial.ttf"] {
        if std::fs::copy(fonts.join(name), work.join("font.ttf")).is_ok() {
            return "fontfile=font.ttf".into();
        }
    }
    "font=Arial".into()
}

/// Render `src` with `effects` to `dst`. `video_args`: encoder settings; `mix`: own levels for game
/// and microphone (only clips with separate tracks); `mark`: watermark.
pub fn render(ffmpeg: &Path, video_args: &[String], src: &Path, dst: &Path, effects: &[Effect], mix: Option<AudioMix>,
              mark: Option<&Mark>) -> Result<(), String> {
    let p = probe(ffmpeg, src)?;
    let effects = sanitize(effects, p.duration);
    let mix = mix.and_then(AudioMix::clean).filter(|_| p.audio_tracks >= 3);
    if effects.is_empty() && mix.is_none() {
        return Err(t("fx_none").into());
    }
    let segs = segments(&effects, p.duration);
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let work = std::env::temp_dir().join(format!("ClipTool-Edit-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let result = (|| {
        let font = copy_font(&work);
        if let Some(m) = mark {
            m.prepare(&work)?;
        }
        let mut k = 0;
        for e in &effects {
            if let Effect::Text { text, .. } = e {
                std::fs::write(work.join(format!("t{k}.txt")), text.as_bytes()).map_err(|e| e.to_string())?;
                k += 1;
            }
        }
        let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y"].map(String::from).to_vec();
        for (i, s) in segs.iter().enumerate() {
            if s.start > 0.0005 {
                args.extend(["-ss".into(), format!("{:.3}", s.start)]);
            }
            if i + 1 < segs.len() {
                args.extend(["-t".into(), format!("{:.3}", s.end - s.start)]);
            }
            args.extend(["-i".into(), src.to_string_lossy().into_owned()]);
        }
        args.extend(["-filter_complex".into(), graph(&p, &segs, &effects, &font, mix, mark), "-map".into(), "[vout]".into()]);
        if p.audio {
            args.extend(["-map".into(), "[aout]".into(), "-c:a".into(), "aac".into(), "-b:a".into(), "192k".into()]);
        }
        args.extend(video_args.iter().cloned());
        args.extend(["-movflags".into(), "+faststart".into(), dst.to_string_lossy().into_owned()]);
        let out = hidden_command(ffmpeg).args(&args).current_dir(&work).output().map_err(|e| e.to_string())?;
        if out.status.success() && dst.metadata().map(|m| m.len() > 0).unwrap_or(false) {
            Ok(())
        } else {
            let _ = std::fs::remove_file(dst);
            let err = String::from_utf8_lossy(&out.stderr);
            log::warn!("edit render failed: {err}");
            Err(err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("ffmpeg").to_string())
        }
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slow(a: f64, b: f64, s: f64) -> Effect {
        Effect::Slow { start: a, end: b, speed: s }
    }
    fn zoom(a: f64, b: f64) -> Effect {
        Effect::Zoom { start: a, end: b, factor: 2.0, x: 0.3, y: 0.7 }
    }
    fn text(a: f64, b: f64, s: &str) -> Effect {
        Effect::Text { start: a, end: b, text: s.into(), pos: "bottom".into(), size: "m".into() }
    }

    #[test]
    fn sanitize_clamps_and_drops() {
        let e = sanitize(
            &[slow(-1.0, 2.0, 0.1), slow(3.0, 3.05, 0.5), slow(1.0, 2.0, 1.0), text(1.0, 99.0, "  "), text(4.0, 99.0, "Hi"),
              Effect::Zoom { start: 1.0, end: 2.0, factor: f64::NAN, x: 0.5, y: 0.5 }],
            6.0,
        );
        assert_eq!(e, vec![slow(0.0, 2.0, 0.25), text(4.0, 6.0, "Hi")]);
    }

    #[test]
    fn segments_split_at_borders() {
        let segs = segments(&[slow(1.0, 2.0, 0.5), zoom(3.0, 5.0), text(0.5, 4.0, "x")], 6.0);
        let bounds: Vec<(f64, f64, f64, bool)> = segs.iter().map(|s| (s.start, s.end, s.speed, s.zoom.is_some())).collect();
        assert_eq!(bounds, vec![(0.0, 1.0, 1.0, false), (1.0, 2.0, 0.5, false), (2.0, 3.0, 1.0, false),
                                (3.0, 5.0, 1.0, true), (5.0, 6.0, 1.0, false)]);
        assert_eq!(out_time(&segs, 2.0), 3.0);
        assert_eq!(out_time(&segs, 6.0), 7.0);
        // Overlaps: slowest speed wins, equal neighbours merge, a cut next to the end stays the end.
        let segs = segments(&[slow(0.0, 4.0, 0.5), slow(2.0, 5.99, 0.5)], 6.0);
        assert_eq!(segs.iter().map(|s| (s.start, s.end)).collect::<Vec<_>>(), vec![(0.0, 6.0)]);
    }

    /// Game and microphone with their own levels (skipped if ffmpeg is not installed).
    #[test]
    fn mixes_separate_tracks() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-mix-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("tracks.mp4");
        // Like a recording with separate tracks: 0 = mix, 1 = game, 2 = microphone.
        let ok = hidden_command(&ff)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=4",
                   "-f", "lavfi", "-i", "sine=f=660:r=48000:d=4", "-f", "lavfi", "-i", "sine=f=440:r=48000:d=4",
                   "-f", "lavfi", "-i", "sine=f=880:r=48000:d=4", "-map", "0:v", "-map", "1:a", "-map", "2:a", "-map", "3:a",
                   "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac"])
            .arg(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        assert_eq!(probe(&ff, &src).unwrap().audio_tracks, 3);
        let args: Vec<String> = ["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"].map(String::from).to_vec();
        let mean = |p: &Path| -> f64 {
            let out = hidden_command(&ff).args(["-hide_banner", "-i"]).arg(p).args(["-af", "volumedetect", "-f", "null", "-"])
                .output().unwrap();
            let text = String::from_utf8_lossy(&out.stderr).to_string();
            let re = regex::Regex::new(r"mean_volume: (-?[\d.]+) dB").unwrap();
            re.captures(&text).map(|c| c[1].parse().unwrap()).unwrap_or(-200.0)
        };
        // Nothing to do: both levels unchanged and no effects.
        assert!(render(&ff, &args, &src, &dir.join("same.mp4"), &[], Some(AudioMix { game: 1.0, mic: 1.0 }), None).is_err());
        let quiet = dir.join("quiet.mp4");
        render(&ff, &args, &src, &quiet, &[], Some(AudioMix { game: 0.0, mic: 0.0 }), None).unwrap();
        let loud = dir.join("loud.mp4");
        render(&ff, &args, &src, &loud, &[slow(1.0, 2.0, 0.5)], Some(AudioMix { game: 1.0, mic: 2.0 }), None).unwrap();
        let (q, l) = (mean(&quiet), mean(&loud));
        assert!(q < -80.0 && l > -30.0, "quiet {q} dB, loud {l} dB");
        assert!((probe(&ff, &loud).unwrap().duration - 5.0).abs() < 0.15);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Real render with ffmpeg (skipped if ffmpeg is not installed).
    #[test]
    fn renders_all_effects() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-edit-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.mp4");
        let ok = hidden_command(&ff)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=60:d=6", "-f", "lavfi", "-i",
                   "sine=f=440:r=48000:d=6", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac"])
            .arg(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let args: Vec<String> = ["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"].map(String::from).to_vec();
        for (name, effects, want) in [
            ("all.mp4", vec![slow(1.0, 2.0, 0.5), zoom(3.0, 5.0), text(0.5, 4.0, "Ace! Äöü ß\n'quote' %{n} : , ;")], 7.0),
            ("text.mp4", vec![text(0.0, 6.0, "Nur Text")], 6.0),
            ("zoom.mp4", vec![zoom(0.0, 6.0)], 6.0),
            ("slow.mp4", vec![slow(4.0, 6.0, 0.25)], 12.0),
        ] {
            let dst = dir.join(name);
            render(&ff, &args, &src, &dst, &effects, None, None).unwrap_or_else(|e| panic!("{name}: {e}"));
            let p = probe(&ff, &dst).unwrap();
            assert!((p.duration - want).abs() < 0.15, "{name}: {} s, want {want}", p.duration);
            assert!(p.audio && p.width == 1280 && p.height == 720, "{name}");
        }
        // Effects together with a watermark.
        let mark = Mark { kind: crate::watermark::Kind::Text("Player".into()), pos: "tl".into() };
        let dst = dir.join("mark.mp4");
        render(&ff, &args, &src, &dst, &[slow(1.0, 2.0, 0.5), text(0.0, 3.0, "Hi")], None, Some(&mark)).unwrap();
        assert!((probe(&ff, &dst).unwrap().duration - 7.0).abs() < 0.15);
        // CLIPTOOL_KEEP_TEST=1 keeps the videos for a look.
        if std::env::var_os("CLIPTOOL_KEEP_TEST").is_some() {
            println!("test videos in {}", dir.display());
        } else {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

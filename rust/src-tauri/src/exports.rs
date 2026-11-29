//! Exports of finished clips: Discord size, vertical 9:16, GIF and montage.
//! Every export can carry the watermark (see watermark.rs).

use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::i18n::{t, tf};
use crate::media;
use crate::util::hidden_command;
use crate::watermark::{self, Mark, Work};

pub(crate) struct Probe {
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub audio: bool,
    /// Number of audio tracks (3 = mix, game, microphone; see "separate_tracks").
    pub audio_tracks: u32,
    /// Frame rate as ffmpeg prints it, e.g. "60" or "59.94".
    pub fps: String,
    /// Sample rate of the first audio track.
    pub sample_rate: u32,
}

pub(crate) fn probe(ffmpeg: &Path, path: &Path) -> Result<Probe, String> {
    let out = hidden_command(ffmpeg).arg("-hide_banner").arg("-i").arg(path).stdout(Stdio::null()).output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stderr);
    let size = regex::Regex::new(r"Video: .*?, (\d{2,5})x(\d{2,5})").unwrap();
    let (width, height) = size
        .captures(&text)
        .map(|c| (c[1].parse().unwrap_or(1920), c[2].parse().unwrap_or(1080)))
        .unwrap_or((1920, 1080));
    let fps = regex::Regex::new(r"Video: .*?, (\d+(?:\.\d+)?) fps").unwrap()
        .captures(&text)
        .map(|c| c[1].to_string())
        .filter(|f| f.parse::<f64>().map(|v| v >= 1.0 && v <= 1000.0).unwrap_or(false))
        .unwrap_or_else(|| "60".into());
    let sample_rate = regex::Regex::new(r"Audio: .*?, (\d{4,6}) Hz").unwrap()
        .captures(&text)
        .and_then(|c| c[1].parse().ok())
        .unwrap_or(48000);
    let audio_tracks = regex::Regex::new(r"Stream #\d+:\d+(?:\[0x[0-9a-f]+\])?(?:\([^)]*\))?: Audio:").unwrap()
        .find_iter(&text)
        .count() as u32;
    Ok(Probe {
        duration: media::probe_duration(ffmpeg, path).ok_or_else(|| t("file_missing").to_string())?,
        width: width - width % 2,
        height: height - height % 2,
        audio: text.contains("Audio:"),
        audio_tracks,
        fps,
        sample_rate,
    })
}

pub(crate) fn run_in(ffmpeg: &Path, args: &[String], cwd: Option<&Path>) -> Result<(), String> {
    let mut cmd = hidden_command(ffmpeg);
    cmd.args(args);
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        log::warn!("ffmpeg failed: {}", err.chars().rev().take(600).collect::<String>().chars().rev().collect::<String>());
        Err(err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("ffmpeg").to_string())
    }
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

/// H.264 encoder of the same family as the recording (Discord and phones play H.264 everywhere).
pub(crate) fn h264(family: &str) -> &'static str {
    match family.trim_end_matches("-dl") {
        "nvenc" => "h264_nvenc",
        "amf" => "h264_amf",
        "qsv" => "h264_qsv",
        _ => "libx264",
    }
}

/// Fixed bitrate (kbit/s) settings, so the file size is predictable.
fn bitrate_args(family: &str, kbps: u32) -> Vec<String> {
    let (b, buf) = (format!("{kbps}k"), format!("{}k", kbps * 2));
    let enc = h264(family);
    let mut a = s(&["-c:v", enc]);
    match family.trim_end_matches("-dl") {
        "nvenc" => a.extend(s(&["-preset", "p6", "-rc", "cbr", "-b:v", &b, "-maxrate", &b, "-bufsize", &buf])),
        "amf" => a.extend(s(&["-rc", "cbr", "-b:v", &b, "-maxrate", &b, "-bufsize", &buf])),
        "qsv" => a.extend(s(&["-b:v", &b, "-maxrate", &b, "-bufsize", &buf])),
        _ => a.extend(s(&["-preset", "medium", "-b:v", &b, "-maxrate", &b, "-bufsize", &buf])),
    }
    a.extend(s(&["-pix_fmt", "yuv420p"]));
    a
}

/// Same file, next free name with `suffix` (e.g. "VALORANT_..._discord.mp4").
pub fn sibling(src: &Path, suffix: &str, ext: &str) -> PathBuf {
    let stem = src.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let mut dst = src.with_file_name(format!("{stem}_{suffix}.{ext}"));
    let mut i = 2;
    while dst.exists() {
        dst = src.with_file_name(format!("{stem}_{suffix}{i}.{ext}"));
        i += 1;
    }
    dst
}

fn path_arg(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Re-encode so the file stays below `limit` bytes (Discord: 10 MB). Lowers resolution and
/// frame rate for long clips, and retries with less bitrate if the result is still too big.
pub fn discord(ffmpeg: &Path, family: &str, src: &Path, dst: &Path, limit: u64, mark: Option<&Mark>) -> Result<(), String> {
    let p = probe(ffmpeg, src)?;
    let audio_k = 96.0;
    let total_k = limit as f64 * 8.0 * 0.94 / 1000.0 / p.duration.max(0.5);
    let mut video_k = total_k - if p.audio { audio_k } else { 0.0 };
    if video_k < 150.0 {
        return Err(tf("too_long_for_discord", &[("s", &format!("{:.0}", limit as f64 * 8.0 / 1000.0 / 250.0))]));
    }
    let work = Work::new("Export")?;
    for _ in 0..3 {
        let height = if video_k < 900.0 { 480 } else if video_k < 2500.0 { 720 } else { 1080 };
        let height = height.min(p.height - p.height % 2);
        let width = ((p.width as f64 * height as f64 / p.height.max(1) as f64).round() as u32 / 2 * 2).max(2);
        let fps = if video_k < 1500.0 { 30 } else { 60 };
        let graph = watermark::complex(mark, &work.0, &format!("scale=-2:{height},fps={fps}"), width, height)?;
        let mut args = s(&["-hide_banner", "-loglevel", "error", "-y", "-i"]);
        args.push(path_arg(src));
        args.extend(s(&["-filter_complex", &graph, "-map", "[vout]", "-map", "0:a:0?"]));
        args.extend(bitrate_args(family, video_k as u32));
        args.extend(s(&["-c:a", "aac", "-b:a", "96k", "-ac", "2", "-movflags", "+faststart"]));
        args.push(path_arg(dst));
        run_in(ffmpeg, &args, Some(&work.0))?;
        let size = dst.metadata().map(|m| m.len()).unwrap_or(u64::MAX);
        log::info!("discord export: {} kbit/s, {height}p{fps} -> {size} bytes", video_k as u32);
        if size <= limit {
            return Ok(());
        }
        video_k *= 0.85 * limit as f64 / size as f64;
    }
    let _ = std::fs::remove_file(dst);
    Err(t("discord_too_big").into())
}

/// 9:16 cut-out for TikTok / Shorts / Reels. `x` = horizontal position of the frame (0 = left, 1 = right).
pub fn vertical(ffmpeg: &Path, video_args: &[String], src: &Path, dst: &Path, start: f64, end: f64, x: f64,
                mark: Option<&Mark>) -> Result<(), String> {
    let p = probe(ffmpeg, src)?;
    let mut ch = p.height - p.height % 2;
    let mut cw = (ch as f64 * 9.0 / 16.0) as u32 / 2 * 2;
    if cw > p.width {
        cw = p.width - p.width % 2;
        ch = (cw as f64 * 16.0 / 9.0) as u32 / 2 * 2;
    }
    let left = (((p.width - cw) as f64 * x.clamp(0.0, 1.0)) as u32) / 2 * 2;
    let work = Work::new("Export")?;
    let graph = watermark::complex(mark, &work.0, &format!("crop={cw}:{ch}:{left}:0,scale=1080:1920:flags=lanczos,setsar=1"), 1080, 1920)?;
    let mut args = s(&["-hide_banner", "-loglevel", "error", "-y", "-ss", &format!("{start:.3}"), "-i"]);
    args.push(path_arg(src));
    args.extend(s(&["-t", &format!("{:.3}", (end - start).max(0.1)), "-filter_complex", &graph, "-map", "[vout]", "-map", "0:a:0?"]));
    args.extend(video_args.iter().cloned());
    args.extend(s(&["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]));
    args.push(path_arg(dst));
    run_in(ffmpeg, &args, Some(&work.0))
}

/// Animated GIF (15 fps, 480 px wide, own palette) of [start, end], at most 15 s.
pub fn gif(ffmpeg: &Path, src: &Path, dst: &Path, start: f64, end: f64, mark: Option<&Mark>) -> Result<(), String> {
    if end - start > 15.5 {
        return Err(t("gif_too_long").into());
    }
    let p = probe(ffmpeg, src)?;
    let w = p.width.min(480);
    let h = ((p.height as f64 * w as f64 / p.width.max(1) as f64).round() as u32).max(2);
    let work = Work::new("Export")?;
    let pre = watermark::complex(mark, &work.0, &format!("fps=15,scale={w}:{h}:flags=lanczos"), w, h)?;
    let graph = format!("{};[vout]split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=5[gif]", pre);
    let mut args = s(&["-hide_banner", "-loglevel", "error", "-y", "-ss", &format!("{start:.3}"), "-i"]);
    args.push(path_arg(src));
    args.extend(s(&["-t", &format!("{:.3}", (end - start).max(0.1)), "-filter_complex", &graph, "-map", "[gif]", "-loop", "0"]));
    args.push(path_arg(dst));
    run_in(ffmpeg, &args, Some(&work.0))
}

/// How the clips of a montage follow each other.
pub const TRANSITIONS: [&str; 7] = ["fade", "fadewhite", "zoomin", "slideleft", "circleopen", "mix", "cut"];

/// xfade name and length for the junction before clip `i` (1-based), or None for a hard cut.
pub fn transition_at(style: &str, i: usize) -> Option<(&'static str, f64)> {
    let pick = |name: &str| -> Option<(&'static str, f64)> {
        match name {
            "fade" => Some(("fade", 0.5)),
            "fadewhite" => Some(("fadewhite", 0.6)),
            "zoomin" => Some(("zoomin", 0.6)),
            "slideleft" => Some(("slideleft", 0.5)),
            "circleopen" => Some(("circleopen", 0.7)),
            _ => None,
        }
    };
    match style {
        "cut" => None,
        "mix" => pick(["fade", "fadewhite", "zoomin", "slideleft", "circleopen"][(i - 1) % 5]),
        other => pick(other).or(Some(("fade", 0.5))),
    }
}

pub struct MontageOpts<'a> {
    /// One of TRANSITIONS.
    pub transition: &'a str,
    /// Background music (looped if shorter than the montage).
    pub music: Option<PathBuf>,
    /// 0..1, 0.5 = about as loud as typical game sound.
    pub music_volume: f64,
    /// Game sound while the music plays, 0..1.
    pub game_volume: f64,
    pub mark: Option<&'a Mark>,
    /// Clips that already carry the watermark (by index): they get no second one.
    pub marked: Vec<bool>,
}

impl Default for MontageOpts<'_> {
    fn default() -> Self {
        MontageOpts { transition: "fade", music: None, music_volume: 0.5, game_volume: 0.8, mark: None, marked: Vec::new() }
    }
}

/// Filter graph of a montage of clips with these `durations` and audio flags (inputs 0..n,
/// music = input n). Returns (graph, length of the result in seconds).
pub(crate) fn montage_graph(durations: &[f64], audio: &[bool], opts: &MontageOpts, font: &str) -> (String, f64) {
    let n = durations.len();
    let mut f = String::new();
    for i in 0..n {
        let scaled = "scale=1920:1080:force_original_aspect_ratio=decrease,pad=1920:1080:(ow-iw)/2:(oh-ih)/2,setsar=1,fps=60,format=yuv420p,settb=AVTB";
        // The watermark goes on every clip that does not have it yet (not on the joined video,
        // which would put a second one on clips exported with it before).
        match opts.mark.filter(|_| !opts.marked.get(i).copied().unwrap_or(false)) {
            Some(m) => {
                f += &format!("[{i}:v:0]{scaled}[s{i}];");
                f += &m.filter(&format!("[s{i}]"), &format!(",format=yuv420p[v{i}];"), 1920, 1080, font, &i.to_string());
            }
            None => f += &format!("[{i}:v:0]{scaled}[v{i}];"),
        }
        if audio[i] {
            f += &format!("[{i}:a:0]aformat=sample_rates=48000:channel_layouts=stereo,asetpts=PTS-STARTPTS[a{i}];");
        } else {
            f += &format!("anullsrc=r=48000:cl=stereo,atrim=duration={:.3}[a{i}];", durations[i]);
        }
    }
    // Transitions need a little room on both sides; with very short clips every junction is a cut.
    let room = durations.iter().all(|d| *d > 1.6);
    let (mut v, mut a) = ("v0".to_string(), "a0".to_string());
    let mut len = durations[0];
    for i in 1..n {
        let (vo, ao) = (format!("vx{i}"), format!("ax{i}"));
        match transition_at(opts.transition, i).filter(|_| room) {
            Some((name, d)) => {
                f += &format!("[{v}][v{i}]xfade=transition={name}:duration={d}:offset={:.3}[{vo}];", len - d);
                f += &format!("[{a}][a{i}]acrossfade=d={d}[{ao}];");
                len += durations[i] - d;
            }
            None => {
                f += &format!("[{v}][v{i}]concat=n=2:v=1:a=0[{vo}];[{a}][a{i}]concat=n=2:v=0:a=1[{ao}];");
                len += durations[i];
            }
        }
        v = vo;
        a = ao;
    }
    f += &format!("[{v}]null[vout];");
    if opts.music.is_some() {
        let mv = (opts.music_volume.clamp(0.0, 1.0) * 2.0).max(0.0);
        let gv = opts.game_volume.clamp(0.0, 1.0);
        let fade_out = (len - 2.5).max(0.0);
        // Music: evened out to a fixed loudness first, so every song sits at the same level; it
        // dips under loud game moments (sidechain) so shots and kills still come through.
        f += &format!(
            "[{n}:a:0]aformat=sample_rates=48000:channel_layouts=stereo,atrim=0:{len:.3},asetpts=PTS-STARTPTS,\
             loudnorm=I=-23:TP=-2:LRA=11,aresample=48000,volume={mv:.3},afade=t=in:d=1,afade=t=out:st={fade_out:.3}:d=2.5[mus];\
             [{a}]volume={gv:.3},asplit=2[gmix][gkey];\
             [mus][gkey]sidechaincompress=threshold=0.04:ratio=5:attack=15:release=350[mduck];\
             [gmix][mduck]amix=inputs=2:duration=first:normalize=0,alimiter=limit=0.97:level=0[aout]"
        );
    } else {
        f += &format!("[{a}]anull[aout]");
    }
    (f, len)
}

/// Several clips in a row (transition, music and watermark from `opts`), as one 1080p60 video.
pub fn montage(ffmpeg: &Path, video_args: &[String], clips: &[PathBuf], dst: &Path, opts: &MontageOpts) -> Result<(), String> {
    if clips.len() < 2 {
        return Err(t("montage_need_two").into());
    }
    let probes: Vec<Probe> = clips.iter().map(|c| probe(ffmpeg, c)).collect::<Result<_, _>>()?;
    let work = Work::new("Montage")?;
    let font = match opts.mark {
        Some(m) => m.prepare(&work.0)?,
        None => String::new(),
    };
    let durations: Vec<f64> = probes.iter().map(|p| p.duration).collect();
    let audio: Vec<bool> = probes.iter().map(|p| p.audio).collect();
    let (graph, len) = montage_graph(&durations, &audio, opts, &font);
    let mut args = s(&["-hide_banner", "-loglevel", "error", "-y"]);
    for c in clips {
        args.push("-i".into());
        args.push(path_arg(c));
    }
    if let Some(m) = &opts.music {
        args.extend(s(&["-stream_loop", "-1", "-i"]));
        args.push(path_arg(m));
    }
    args.extend(s(&["-filter_complex", &graph, "-map", "[vout]", "-map", "[aout]", "-t", &format!("{len:.3}")]));
    args.extend(video_args.iter().cloned());
    args.extend(s(&["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]));
    args.push(path_arg(dst));
    run_in(ffmpeg, &args, Some(&work.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transitions_cycle_and_fall_back() {
        assert_eq!(transition_at("cut", 1), None);
        assert_eq!(transition_at("fadewhite", 3), Some(("fadewhite", 0.6)));
        assert_eq!(transition_at("nonsense", 1), Some(("fade", 0.5)));
        let mix: Vec<_> = (1..=6).map(|i| transition_at("mix", i).unwrap().0).collect();
        assert_eq!(mix, ["fade", "fadewhite", "zoomin", "slideleft", "circleopen", "fade"]);
    }

    #[test]
    fn montage_length() {
        let opts = MontageOpts { transition: "mix", ..Default::default() };
        let (g, len) = montage_graph(&[5.0, 4.0, 6.0], &[true, false, true], &opts, "");
        assert!((len - (15.0 - 0.5 - 0.6)).abs() < 1e-9, "{len}");
        assert!(g.contains("transition=fade:") && g.contains("transition=fadewhite:") && g.contains("anullsrc"), "{g}");
        let (_, len) = montage_graph(&[5.0, 1.0], &[true, true], &opts, "");
        assert_eq!(len, 6.0); // too short for a transition: hard cut
        let (_, len) = montage_graph(&[5.0, 4.0], &[true, true], &MontageOpts { transition: "cut", ..Default::default() }, "");
        assert_eq!(len, 9.0);
    }

    /// Real montage runs with every transition, music and watermark (skipped without ffmpeg).
    #[test]
    fn renders_montages() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = Work::new("montage-test").unwrap();
        let mk = |name: &str, src: &str, audio: bool| {
            let p = dir.0.join(name);
            let mut c = hidden_command(&ff);
            c.args(["-v", "error", "-y", "-f", "lavfi", "-i", src]);
            if audio {
                c.args(["-f", "lavfi", "-i", "sine=f=440:r=48000:d=4", "-shortest", "-c:a", "aac"]);
            }
            assert!(c.args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"]).arg(&p).status().unwrap().success());
            p
        };
        let a = mk("a.mp4", "testsrc2=s=1280x720:r=60:d=4", true);
        let b = mk("b.mp4", "testsrc2=s=1920x1080:r=30:d=3", false);
        let c = mk("c.mp4", "testsrc2=s=1080x1920:r=60:d=4", true);
        let music = dir.0.join("music.mp3");
        assert!(hidden_command(&ff).args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=f=220:r=44100:d=3", "-c:a", "libmp3lame"])
            .arg(&music).status().unwrap().success());
        let args: Vec<String> = s(&["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"]);
        let mark = Mark { kind: crate::watermark::Kind::Text("Player".into()), pos: "br".into() };
        let logo = dir.0.join("logo.png");
        assert!(hidden_command(&ff).args(["-v", "error", "-y", "-f", "lavfi", "-i", "color=c=red:s=200x100", "-frames:v", "1"])
            .arg(&logo).status().unwrap().success());
        let picture = Mark { kind: crate::watermark::Kind::Image(logo), pos: "tl".into() };
        for style in TRANSITIONS {
            let with_music = style == "mix" || style == "cut";
            let opts = MontageOpts {
                transition: style,
                music: with_music.then(|| music.clone()),
                // Text on all clips; a picture on two of them (the first already has one), so
                // the picture filter appears twice in one graph.
                mark: match style {
                    "fadewhite" => Some(&mark),
                    "zoomin" => Some(&picture),
                    _ => None,
                },
                marked: if style == "zoomin" { vec![true, false, false] } else { Vec::new() },
                ..Default::default()
            };
            let dst = dir.0.join(format!("m-{style}.mp4"));
            montage(&ff, &args, &[a.clone(), b.clone(), c.clone()], &dst, &opts).unwrap_or_else(|e| panic!("{style}: {e}"));
            let p = probe(&ff, &dst).unwrap();
            let (_, want) = montage_graph(&[4.0, 3.0, 4.0], &[true, false, true], &opts, "");
            assert!((p.duration - want).abs() < 0.15, "{style}: {} s, want {want}", p.duration);
            assert!(p.audio && p.width == 1920 && p.height == 1080, "{style}");
        }
    }
}

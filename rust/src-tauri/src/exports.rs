//! Exports of finished clips: Discord size, vertical 9:16, GIF and montage.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::i18n::{t, tf};
use crate::media;
use crate::util::hidden_command;

pub(crate) struct Probe {
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub audio: bool,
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
    Ok(Probe {
        duration: media::probe_duration(ffmpeg, path).ok_or_else(|| t("file_missing").to_string())?,
        width: width - width % 2,
        height: height - height % 2,
        audio: text.contains("Audio:"),
        fps,
        sample_rate,
    })
}

fn run(ffmpeg: &Path, args: &[String]) -> Result<(), String> {
    let out = hidden_command(ffmpeg).args(args).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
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

/// Re-encode so the file stays below `limit` bytes (Discord: 10 MB). Lowers resolution and
/// frame rate for long clips, and retries with less bitrate if the result is still too big.
pub fn discord(ffmpeg: &Path, family: &str, src: &Path, dst: &Path, limit: u64) -> Result<(), String> {
    let p = probe(ffmpeg, src)?;
    let audio_k = 96.0;
    let total_k = limit as f64 * 8.0 * 0.94 / 1000.0 / p.duration.max(0.5);
    let mut video_k = total_k - if p.audio { audio_k } else { 0.0 };
    if video_k < 150.0 {
        return Err(tf("too_long_for_discord", &[("s", &format!("{:.0}", limit as f64 * 8.0 / 1000.0 / 250.0))]));
    }
    for _ in 0..3 {
        let height = if video_k < 900.0 { 480 } else if video_k < 2500.0 { 720 } else { 1080 };
        let height = height.min(p.height - p.height % 2);
        let fps = if video_k < 1500.0 { 30 } else { 60 };
        let mut args = s(&["-hide_banner", "-loglevel", "error", "-y", "-i"]);
        args.push(src.to_string_lossy().into_owned());
        args.extend(s(&["-map", "0:v:0", "-map", "0:a:0?", "-vf", &format!("scale=-2:{height},fps={fps}")]));
        args.extend(bitrate_args(family, video_k as u32));
        args.extend(s(&["-c:a", "aac", "-b:a", "96k", "-ac", "2", "-movflags", "+faststart"]));
        args.push(dst.to_string_lossy().into_owned());
        run(ffmpeg, &args)?;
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
pub fn vertical(ffmpeg: &Path, video_args: &[String], src: &Path, dst: &Path, start: f64, end: f64, x: f64)
                -> Result<(), String> {
    let p = probe(ffmpeg, src)?;
    let mut ch = p.height - p.height % 2;
    let mut cw = (ch as f64 * 9.0 / 16.0) as u32 / 2 * 2;
    if cw > p.width {
        cw = p.width - p.width % 2;
        ch = (cw as f64 * 16.0 / 9.0) as u32 / 2 * 2;
    }
    let left = (((p.width - cw) as f64 * x.clamp(0.0, 1.0)) as u32) / 2 * 2;
    let mut args = s(&["-hide_banner", "-loglevel", "error", "-y", "-ss", &format!("{start:.3}"), "-i"]);
    args.push(src.to_string_lossy().into_owned());
    args.extend(s(&["-t", &format!("{:.3}", (end - start).max(0.1)), "-map", "0:v:0", "-map", "0:a:0?",
                    "-vf", &format!("crop={cw}:{ch}:{left}:0,scale=1080:1920:flags=lanczos,setsar=1")]));
    args.extend(video_args.iter().cloned());
    args.extend(s(&["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]));
    args.push(dst.to_string_lossy().into_owned());
    run(ffmpeg, &args)
}

/// Animated GIF (15 fps, 480 px wide, own palette) of [start, end], at most 15 s.
pub fn gif(ffmpeg: &Path, src: &Path, dst: &Path, start: f64, end: f64) -> Result<(), String> {
    if end - start > 15.5 {
        return Err(t("gif_too_long").into());
    }
    let mut args = s(&["-hide_banner", "-loglevel", "error", "-y", "-ss", &format!("{start:.3}"), "-i"]);
    args.push(src.to_string_lossy().into_owned());
    args.extend(s(&["-t", &format!("{:.3}", (end - start).max(0.1)), "-vf",
                    "fps=15,scale='min(480,iw)':-1:flags=lanczos,split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=5",
                    "-loop", "0"]));
    args.push(dst.to_string_lossy().into_owned());
    run(ffmpeg, &args)
}

/// Several clips in a row with short cross-fades, as one 1080p60 video.
pub fn montage(ffmpeg: &Path, video_args: &[String], clips: &[PathBuf], dst: &Path) -> Result<(), String> {
    if clips.len() < 2 {
        return Err(t("montage_need_two").into());
    }
    let probes: Vec<Probe> = clips.iter().map(|c| probe(ffmpeg, c)).collect::<Result<_, _>>()?;
    let fade = if probes.iter().all(|p| p.duration > 1.5) { 0.5 } else { 0.0 };
    let mut args = s(&["-hide_banner", "-loglevel", "error", "-y"]);
    for c in clips {
        args.push("-i".into());
        args.push(c.to_string_lossy().into_owned());
    }
    let mut f = String::new();
    for (i, p) in probes.iter().enumerate() {
        f += &format!("[{i}:v]scale=1920:1080:force_original_aspect_ratio=decrease,pad=1920:1080:(ow-iw)/2:(oh-ih)/2,setsar=1,fps=60,format=yuv420p[v{i}];");
        if p.audio {
            f += &format!("[{i}:a:0]aformat=sample_rates=48000:channel_layouts=stereo[a{i}];");
        } else {
            f += &format!("anullsrc=r=48000:cl=stereo,atrim=duration={:.3}[a{i}];", p.duration);
        }
    }
    let (mut v, mut a) = ("v0".to_string(), "a0".to_string());
    let mut offset = probes[0].duration - fade;
    for i in 1..probes.len() {
        let (vo, ao) = (format!("vx{i}"), format!("ax{i}"));
        if fade > 0.0 {
            f += &format!("[{v}][v{i}]xfade=transition=fade:duration={fade}:offset={offset:.3}[{vo}];");
            f += &format!("[{a}][a{i}]acrossfade=d={fade}[{ao}];");
        } else {
            f += &format!("[{v}][v{i}]concat=n=2:v=1:a=0[{vo}];[{a}][a{i}]concat=n=2:v=0:a=1[{ao}];");
        }
        offset += probes[i].duration - fade;
        v = vo;
        a = ao;
    }
    f.pop();
    args.extend(s(&["-filter_complex", &f, "-map", &format!("[{v}]"), "-map", &format!("[{a}]")]));
    args.extend(video_args.iter().cloned());
    args.extend(s(&["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]));
    args.push(dst.to_string_lossy().into_owned());
    run(ffmpeg, &args)
}

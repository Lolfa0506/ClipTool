//! Exports of finished clips: Discord size, vertical 9:16, GIF and montage.
//! Every export can carry the watermark (see watermark.rs).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Mutex;

use crate::i18n::{t, tf};
use crate::media;
use crate::util::{background_command, input, run};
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
    /// Codec of the pictures as ffmpeg names it: "h264", "hevc", "av1" ...
    pub codec: String,
}

/// What work ends with that was told to stop (`util::stoppable`). The callers look for exactly this text.
pub(crate) const STOPPED: &str = "stopped";

/// `util::run`, with its error as text.
pub(crate) fn output(cmd: &mut Command) -> Result<Output, String> {
    run(cmd).map_err(|e| if e.kind() == std::io::ErrorKind::Interrupted { STOPPED.into() } else { e.to_string() })
}

/// The name a result has while it is written: the dot in front keeps it out of the list of clips, and
/// `av1::clean` removes the ending at the next start (also for a GIF, therefore always ".mp4").
fn unfinished(dst: &Path, i: usize) -> PathBuf {
    let mut stem = dst.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    if stem.encode_utf16().count() > 220 {
        stem = stem.chars().take(100).collect(); // (a name has at most 255 characters)
    }
    dst.with_file_name(if i == 0 { format!(".{stem}.cliptool.mp4") } else { format!(".{stem}.{i}.cliptool.mp4") })
}

/// A file being written; gone when dropped.
struct Unfinished(PathBuf);

impl Unfinished {
    /// One for `dst` that nothing else writes to (two exports of one clip may run at the same time).
    fn new(dst: &Path) -> Result<Unfinished, String> {
        for i in 0..1000 {
            let p = unfinished(dst, i);
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
                Ok(_) => return Ok(Unfinished(p)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        Err(t("name_exists").into())
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Make `dst` with `work`, which writes to the file it is given: `dst` is there only when it is complete, and
/// nothing stays behind if that fails. A file that is already there is never replaced.
pub(crate) fn finish(dst: &Path, work: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
    static NAMING: Mutex<()> = Mutex::new(());
    let mut tmp = Unfinished::new(dst)?;
    work(&tmp.0)?;
    if !tmp.0.metadata().is_ok_and(|m| m.len() > 0) {
        return Err(t("ffmpeg_error").into());
    }
    let mut tries = 0;
    loop {
        let one = NAMING.lock().unwrap_or_else(|e| e.into_inner());
        if dst.exists() {
            return Err(t("name_exists").into());
        }
        match std::fs::rename(&tmp.0, dst) {
            Ok(()) => {
                tmp.0.clear(); // (that name is free again and may already be somebody else's)
                return Ok(());
            }
            // A virus scanner or the search index may have it open for a moment.
            Err(_) if tries < 20 => tries += 1,
            Err(e) => return Err(e.to_string()),
        }
        drop(one);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

pub(crate) fn probe(ffmpeg: &Path, path: &Path) -> Result<Probe, String> {
    let out = output(background_command(ffmpeg).arg("-hide_banner").args(input(path)))?;
    let text = String::from_utf8_lossy(&out.stderr);
    let size = regex::Regex::new(r"Video: .*?, (\d{2,5})x(\d{2,5})").unwrap();
    let (width, height) = size
        .captures(&text)
        .map(|c| (c[1].parse().unwrap_or(1920), c[2].parse().unwrap_or(1080)))
        .unwrap_or((1920, 1080));
    // A video from a phone may be stored lying on its side, with the angle to turn it by: ffmpeg turns its
    // pictures upright when it decodes them, so they are as wide as the stored ones are high.
    let rotation = text.split_once("Video: ").and_then(|(_, v)| {
        let stream = v.split("Stream #").next().unwrap_or(v);
        regex::Regex::new(r"(?i)display ?matrix: rotation of (-?\d+(?:\.\d+)?) degrees").unwrap().captures(stream)?[1].parse::<f64>().ok()
    });
    let (width, height) = if rotation.is_some_and(|r| (r / 90.0).round() as i64 % 2 != 0) { (height, width) } else { (width, height) };
    let codec = regex::Regex::new(r"Video: (\w+)").unwrap().captures(&text).map(|c| c[1].to_string()).unwrap_or_default();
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
        duration: media::duration_in(&text).ok_or_else(|| t("file_missing").to_string())?,
        width: width - width % 2,
        height: height - height % 2,
        audio: text.contains("Audio:"),
        audio_tracks,
        fps,
        sample_rate,
        codec,
    })
}

/// Threads for an encoder on the processor while a game runs: a quarter of them, at least two. Even at the lowest
/// priority, one on every core slowed the game, and a recording on the processor fell behind while a clip was exported
/// (the log of a user). None: no game, as many as ffmpeg likes.
pub(crate) fn game_threads(game: bool, threads: usize) -> Option<usize> {
    game.then(|| (threads / 4).max(2))
}

/// `game_threads` for this PC, now.
pub(crate) fn game_threads_now() -> Option<usize> {
    game_threads(crate::util::GAME_RUNS.load(std::sync::atomic::Ordering::SeqCst), crate::recorder::cpu_threads())
}

/// `args` with `-threads n` after every encoder on the processor (see `game_threads`).
fn calm_encoders(args: &[String], threads: Option<usize>) -> Vec<String> {
    let Some(n) = threads else { return args.to_vec() };
    let mut out = Vec::with_capacity(args.len() + 2);
    for (i, a) in args.iter().enumerate() {
        out.push(a.clone());
        if i > 0 && args[i - 1] == "-c:v" && a == "libx264" {
            out.extend(s(&["-threads", &n.to_string()]));
        }
    }
    out
}

/// `args` as they are run now: beside a game, fewer threads for an encoder on the processor (every run that
/// encodes a clip goes through here: exports, cuts, edits).
pub(crate) fn calm(args: &[String]) -> Vec<String> {
    calm_encoders(args, game_threads_now())
}

pub(crate) fn run_in(ffmpeg: &Path, args: &[String], cwd: Option<&Path>) -> Result<(), String> {
    let mut cmd = background_command(ffmpeg);
    cmd.args(calm(args));
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let out = output(&mut cmd)?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        log::warn!("ffmpeg failed: {}", err.chars().rev().take(600).collect::<String>().chars().rev().collect::<String>());
        Err(err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("ffmpeg").to_string())
    }
}

/// The filter graph for a run in the folder `work`. A long one goes there as a file: Windows allows 32767
/// characters for everything a program is started with.
pub(crate) fn graph_args(work: &Path, graph: &str) -> Result<Vec<String>, String> {
    if graph.len() < 8000 {
        return Ok(s(&["-filter_complex", graph]));
    }
    std::fs::write(work.join("graph.txt"), graph).map_err(|e| e.to_string())?;
    Ok(s(&["-/filter_complex", "graph.txt"]))
}

/// Has `p` more pictures per second than `fps`? Then it is brought down first: the others would be scaled
/// for nothing (the result is the same).
fn faster(p: &Probe, fps: f64) -> bool {
    p.fps.parse::<f64>().is_ok_and(|f| f > fps + 0.01)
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
    while dst.exists() || unfinished(&dst, 0).exists() {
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
    finish(dst, |tmp| discord_to(ffmpeg, family, src, tmp, limit, mark))
}

/// Picture size and frame rate (None: the one it has) of a Discord export with `video_k` kbit/s for its pictures.
fn discord_size(p: &Probe, video_k: f64) -> (u32, u32, Option<u32>) {
    // 480, 720 or 1080 on the short side, so a video in 9:16 gets as many pixels as one in 16:9; never more than it has.
    let short = if video_k < 900.0 { 480 } else if video_k < 2500.0 { 720 } else { 1080 };
    let short = short.min(p.width.min(p.height));
    let long = |side: u32, other: u32| ((side as f64 * short as f64 / other.max(1) as f64).round() as u32 / 2 * 2).max(2);
    let (width, height) = if p.width >= p.height { (long(p.width, p.height), short) } else { (short, long(p.height, p.width)) };
    // 30 or 60 pictures per second, but not more than it has (more would only repeat them, 24 or 25 would judder).
    let fps = if video_k < 1500.0 { 30 } else { 60 };
    (width.max(2), height.max(2), faster(p, fps as f64).then_some(fps))
}

/// Bit rate (kbit/s) of the sound of an export below a size, and the least one for its pictures.
const SMALL_AUDIO_K: f64 = 96.0;
const SMALL_MIN_VIDEO_K: f64 = 150.0;

/// All the kbit that fit into `limit` bytes (6 % stay free for the container).
fn small_kbit(limit: u64) -> f64 {
    limit as f64 * 8.0 * 0.94 / 1000.0
}

/// The longest clip that still fits into `limit` bytes with `SMALL_MIN_VIDEO_K` for its pictures.
fn small_max_secs(limit: u64, audio: bool) -> f64 {
    small_kbit(limit) / (SMALL_MIN_VIDEO_K + if audio { SMALL_AUDIO_K } else { 0.0 })
}

/// A size for the texts: "10" (MB) for Discord's 10 MiB, as the upload hosts count it.
fn size_mb(limit: u64) -> String {
    (limit / 1_000_000).to_string()
}

fn discord_to(ffmpeg: &Path, family: &str, src: &Path, dst: &Path, limit: u64, mark: Option<&Mark>) -> Result<(), String> {
    let p = probe(ffmpeg, src)?;
    let total_k = small_kbit(limit) / p.duration.max(0.5);
    let mut video_k = total_k - if p.audio { SMALL_AUDIO_K } else { 0.0 };
    if video_k < SMALL_MIN_VIDEO_K {
        let secs = small_max_secs(limit, p.audio).floor().to_string();
        return Err(tf("too_long_for_discord", &[("mb", &size_mb(limit)), ("s", &secs)]));
    }
    let work = Work::new("Export")?;
    for _ in 0..3 {
        let (width, height, fps) = discord_size(&p, video_k);
        let chain = match fps {
            Some(f) => format!("fps={f},scale={width}:{height}"),
            None => format!("scale={width}:{height}"),
        };
        let graph = watermark::complex(mark, &work.0, &chain, width, height)?;
        let mut args = s(&["-hide_banner", "-loglevel", "error", "-y"]);
        args.extend(input(src));
        args.extend(s(&["-filter_complex", &graph, "-map", "[vout]", "-map", "0:a:0?"]));
        args.extend(bitrate_args(family, video_k as u32));
        args.extend(s(&["-c:a", "aac", "-b:a", "96k", "-ac", "2", "-movflags", "+faststart"]));
        args.push(path_arg(dst));
        run_in(ffmpeg, &args, Some(&work.0))?;
        let size = dst.metadata().map(|m| m.len()).unwrap_or(u64::MAX);
        log::info!("discord export: {} kbit/s, {width}x{height}, {} fps -> {size} bytes", video_k as u32, fps.map_or(p.fps.clone(), |f| f.to_string()));
        if size <= limit {
            return Ok(());
        }
        video_k *= 0.85 * limit as f64 / size as f64;
    }
    Err(tf("discord_too_big", &[("mb", &size_mb(limit))]))
}

/// 9:16 cut-out for TikTok / Shorts / Reels. `x` = horizontal position of the frame (0 = left, 1 = right).
pub fn vertical(ffmpeg: &Path, video_args: &[String], src: &Path, dst: &Path, start: f64, end: f64, x: f64,
                mark: Option<&Mark>) -> Result<(), String> {
    finish(dst, |tmp| vertical_to(ffmpeg, video_args, src, tmp, start, end, x, mark, None))
}

/// `vertical` for a montage: it has no more than 60 pictures per second, and nobody waits for it. So
/// that is all that is made, by a few threads (more of them need more of the processor for the same work).
pub(crate) fn vertical_part(ffmpeg: &Path, video_args: &[String], src: &Path, dst: &Path, start: f64, end: f64, x: f64) -> Result<(), String> {
    finish(dst, |tmp| vertical_to(ffmpeg, video_args, src, tmp, start, end, x, None, Some(60)))
}

#[allow(clippy::too_many_arguments)]
fn vertical_to(ffmpeg: &Path, video_args: &[String], src: &Path, dst: &Path, start: f64, end: f64, x: f64, mark: Option<&Mark>,
               part_fps: Option<u32>) -> Result<(), String> {
    let p = probe(ffmpeg, src)?;
    let mut ch = p.height - p.height % 2;
    let mut cw = (ch as f64 * 9.0 / 16.0) as u32 / 2 * 2;
    if cw > p.width {
        cw = p.width - p.width % 2;
        ch = (cw as f64 * 16.0 / 9.0) as u32 / 2 * 2;
    }
    let left = (((p.width - cw) as f64 * x.clamp(0.0, 1.0)) as u32) / 2 * 2;
    let work = Work::new("Export")?;
    let rate = part_fps.filter(|f| faster(&p, *f as f64)).map(|f| format!("fps={f},")).unwrap_or_default();
    let graph = watermark::complex(mark, &work.0, &format!("{rate}crop={cw}:{ch}:{left}:0,scale=1080:1920:flags=lanczos,setsar=1"), 1080, 1920)?;
    let mut args = s(&["-hide_banner", "-loglevel", "error", "-y"]);
    if part_fps.is_some() {
        args.extend(s(&["-filter_complex_threads", "2", "-threads", "2"]));
    }
    args.extend(s(&["-ss", &format!("{start:.3}")]));
    args.extend(input(src));
    args.extend(s(&["-t", &format!("{:.3}", (end - start).max(0.1)), "-filter_complex", &graph, "-map", "[vout]", "-map", "0:a:0?"]));
    args.extend(video_args.iter().cloned());
    args.extend(s(&["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]));
    args.push(path_arg(dst));
    run_in(ffmpeg, &args, Some(&work.0))
}

/// Animated GIF (15 fps, 480 px wide, own palette) of [start, end], at most 15 s.
pub fn gif(ffmpeg: &Path, src: &Path, dst: &Path, start: f64, end: f64, mark: Option<&Mark>) -> Result<(), String> {
    finish(dst, |tmp| gif_to(ffmpeg, src, tmp, start, end, mark))
}

fn gif_to(ffmpeg: &Path, src: &Path, dst: &Path, start: f64, end: f64, mark: Option<&Mark>) -> Result<(), String> {
    if end - start > 15.5 {
        return Err(t("gif_too_long").into());
    }
    let p = probe(ffmpeg, src)?;
    let w = p.width.min(480);
    let h = ((p.height as f64 * w as f64 / p.width.max(1) as f64).round() as u32).max(2);
    let work = Work::new("Export")?;
    let pre = watermark::complex(mark, &work.0, &format!("fps=15,scale={w}:{h}:flags=lanczos"), w, h)?;
    let graph = format!("{};[vout]split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=5[gif]", pre);
    let mut args = s(&["-hide_banner", "-loglevel", "error", "-y", "-ss", &format!("{start:.3}")]);
    args.extend(input(src));
    args.extend(s(&["-t", &format!("{:.3}", (end - start).max(0.1)), "-filter_complex", &graph, "-map", "[gif]", "-loop", "0", "-f", "gif"]));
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
    /// Picture size: 1920 x 1080, or 1080 x 1920 for TikTok and Shorts.
    pub size: (u32, u32),
    /// Cut and zoom on the beat of the music.
    pub beat_sync: bool,
}

impl Default for MontageOpts<'_> {
    fn default() -> Self {
        MontageOpts { transition: "fade", music: None, music_volume: 0.5, game_volume: 0.8, mark: None, marked: Vec::new(),
                      size: (1920, 1080), beat_sync: false }
    }
}

/// On the beat: how much of each clip to show (its end, where the action is) so that every
/// transition starts on a beat of the music, a bar start if one fits. `overlaps[k]`: length
/// of the transition after clip k. A clip is shown at least `MIN_SHOW` seconds (or whole if
/// shorter); without a fitting beat it keeps its length.
pub(crate) fn beat_plan(durations: &[f64], overlaps: &[f64], beats: &[f64], downbeats: &[f64]) -> Vec<f64> {
    const MIN_SHOW: f64 = 2.0;
    let n = durations.len();
    let mut used = durations.to_vec();
    let mut start = 0.0;
    for k in 0..n.saturating_sub(1) {
        let d = overlaps.get(k).copied().unwrap_or(0.0);
        let lo = start + MIN_SHOW.min(durations[k]) - d;
        let hi = start + durations[k] - d;
        let best = |list: &[f64]| list.iter().copied().filter(|b| *b >= lo && *b <= hi).fold(None, |m: Option<f64>, b| Some(m.map_or(b, |m| m.max(b))));
        // The latest bar start in the last 60 % of the clip, else the latest beat.
        let bar = best(downbeats).filter(|b| *b >= start + (durations[k] - d) * 0.4);
        if let Some(j) = bar.or_else(|| best(beats)) {
            used[k] = j - start + d;
        }
        start += used[k] - d;
    }
    used
}

const MAX_PULSES: usize = 96;

/// Zoom pulse on strong beats (`pulses`, seconds into the montage): the picture grows around its middle, its
/// size stays. A filter chain with one input and one output (labels zm, zs, zz of its own).
fn zoom_pulses(pulses: &[f64]) -> Option<String> {
    if pulses.is_empty() {
        return None;
    }
    let terms: Vec<String> = pulses.iter().take(MAX_PULSES).map(|b| format!("if(between(t,{b:.3},{:.3}),exp(-(t-({b:.3}))*9),0)", b + 0.4)).collect();
    let grow = format!("0.06*({})", terms.join("+"));
    // The larger picture laid over the picture, its middle on the middle. (Not crop: before ffmpeg 9 it cuts
    // pictures larger than the first from the top left corner.) It grows by steps of 4 pixels: half of that is
    // even, and overlay puts a picture with half as many colour pixels at even places only.
    Some(format!("split[zm][zs];[zs]scale=w='iw+trunc(iw*{grow}/4)*4':h='ih+trunc(ih*{grow}/4)*4':eval=frame[zz];\
                  [zm][zz]overlay=x='(W-w)/2':y='(H-h)/2':eval=frame"))
}

/// A clip in the filter graph of a montage.
#[derive(Clone, Debug)]
struct Shot {
    /// How much of it is shown, in seconds.
    dur: f64,
    audio: bool,
    /// Carries the watermark already.
    marked: bool,
    /// More than 60 pictures per second.
    fast: bool,
}

/// Transitions need a little room on both sides; with very short clips every junction is a cut.
fn has_room(durations: &[f64]) -> bool {
    durations.iter().all(|d| *d > 1.6)
}

/// Filter graph of clips in a row: their pictures into [vout], their sound into the label it returns,
/// with the length in seconds. Inputs 0..n are the pictures, then one for the sound of each clip that has
/// some: read from one input, the sound would be ahead of the pictures (acrossfade wants the next clip
/// early), and some 150 uncompressed pictures of every clip would wait in memory.
/// `first`: how many clips of the montage come before. `room`: see `has_room`.
fn shots_graph(shots: &[Shot], first: usize, room: bool, opts: &MontageOpts, font: &str, pulses: &[f64]) -> (String, String, f64) {
    let n = shots.len();
    let mut f = String::new();
    let (w, h) = opts.size;
    let scaled = format!("scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1");
    let mut sound = n;
    for (i, shot) in shots.iter().enumerate() {
        let scaled = if shot.fast { format!("fps=60,{scaled},format=yuv420p,settb=AVTB") } else { format!("{scaled},fps=60,format=yuv420p,settb=AVTB") };
        // Exactly as long as its sound (see below): pictures that end before the sound, as they may in a recording,
        // would put the sound of every following clip late. The last picture stays for what is missing.
        let scaled = format!("{scaled},tpad=stop=-1:stop_mode=clone,trim=end={:.6}", shot.dur);
        // The watermark goes on every clip that does not have it yet (not on the joined video,
        // which would put a second one on clips exported with it before).
        match opts.mark.filter(|_| !shot.marked) {
            Some(m) => {
                f += &format!("[{i}:v:0]{scaled}[s{i}];");
                f += &m.filter(&format!("[s{i}]"), &format!(",format=yuv420p[v{i}];"), w, h, font, &i.to_string());
            }
            None => f += &format!("[{i}:v:0]{scaled}[v{i}];"),
        }
        // Exactly as long as the clip: the sound of every following clip would be off by what is missing.
        if shot.audio {
            f += &format!("[{sound}:a:0]aformat=sample_rates=48000:channel_layouts=stereo,asetpts=PTS-STARTPTS,apad,atrim=duration={:.6}[a{i}];", shot.dur);
            sound += 1;
        } else {
            f += &format!("anullsrc=r=48000:cl=stereo,atrim=duration={:.6}[a{i}];", shot.dur);
        }
    }
    let (mut v, mut a) = ("v0".to_string(), "a0".to_string());
    let mut len = shots[0].dur;
    for i in 1..n {
        let (vo, ao) = (format!("vx{i}"), format!("ax{i}"));
        match transition_at(opts.transition, first + i).filter(|_| room) {
            Some((name, d)) => {
                f += &format!("[{v}][v{i}]xfade=transition={name}:duration={d}:offset={:.3}[{vo}];", len - d);
                f += &format!("[{a}][a{i}]acrossfade=d={d}[{ao}];");
                len += shots[i].dur - d;
            }
            None => {
                f += &format!("[{v}][v{i}]concat=n=2:v=1:a=0[{vo}];[{a}][a{i}]concat=n=2:v=0:a=1[{ao}];");
                len += shots[i].dur;
            }
        }
        v = vo;
        a = ao;
    }
    match zoom_pulses(pulses) {
        Some(z) => f += &format!("[{v}]{z},setsar=1[vout];"),
        None => f += &format!("[{v}]null[vout];"),
    }
    (f, a, len)
}

/// The sound of a montage `len` seconds long: the sound of its clips (`game`, a label), with the music
/// (input `music`) if there is some, into [aout].
fn sound_graph(game: &str, music: usize, opts: &MontageOpts, len: f64) -> String {
    if opts.music.is_none() {
        return format!("[{game}]anull[aout]");
    }
    let mv = (opts.music_volume.clamp(0.0, 1.0) * 2.0).max(0.0);
    let gv = opts.game_volume.clamp(0.0, 1.0);
    let fade_out = (len - 2.5).max(0.0);
    // Music: evened out to a fixed loudness first, so every song sits at the same level; it
    // dips under loud game moments (sidechain) so shots and kills still come through.
    format!(
        "[{music}:a:0]aformat=sample_rates=48000:channel_layouts=stereo,atrim=0:{len:.3},asetpts=PTS-STARTPTS,\
         loudnorm=I=-23:TP=-2:LRA=11,aresample=48000,volume={mv:.3},afade=t=in:d=1,afade=t=out:st={fade_out:.3}:d=2.5[mus];\
         [{game}]volume={gv:.3},asplit=2[gmix][gkey];\
         [mus][gkey]sidechaincompress=threshold=0.04:ratio=5:attack=15:release=350[mduck];\
         [gmix][mduck]amix=inputs=2:duration=first:normalize=0,alimiter=limit=0.97:level=0[aout]"
    )
}

/// Most clips that one run of ffmpeg joins. Each of them is open, with pictures in memory, all the time.
const MAX_SHOTS: usize = 12;

/// Decoder threads for each of `n` videos that are open at the same time. By default every one of them gets
/// as many as the processor has, each with a picture of its own in memory, though only one or two are read.
pub(crate) fn decoder_args(n: usize) -> Vec<String> {
    match n {
        0..=2 => Vec::new(),
        3..=8 => s(&["-threads", "4"]),
        _ => s(&["-threads", "2"]),
    }
}

/// A part of a long montage: the clips `first`..=`last`, from `from` seconds into the first one on.
#[derive(Clone, Debug, PartialEq)]
struct Part {
    first: usize,
    last: usize,
    from: f64,
    /// Where it starts in the montage, and its pictures (60 per second).
    start: f64,
    frames: u64,
}

/// Parts of at most `MAX_SHOTS` clips. Two neighbours share a clip, the border is in the middle of what is
/// shown of it without a transition: every transition is inside one part. `overlaps[k]`: length of the
/// transition after clip k.
fn parts(durations: &[f64], overlaps: &[f64]) -> Vec<Part> {
    let n = durations.len();
    let before = |c: usize| if c == 0 { 0.0 } else { overlaps[c - 1] };
    let alone = |c: usize| durations[c] - before(c) - overlaps[c];
    let start_of = |c: usize| durations[..c].iter().sum::<f64>() - overlaps[..c].iter().sum::<f64>();
    let mut out = Vec::new();
    let (mut first, mut from, mut start) = (0, 0.0, 0u64);
    while n - first > MAX_SHOTS {
        // The one of the last few with the most room.
        let last = (first + MAX_SHOTS - 4..first + MAX_SHOTS).max_by(|a, b| alone(*a).total_cmp(&alone(*b))).unwrap_or(first + 1);
        let end = ((start_of(last) + before(last) + alone(last) / 2.0) * 60.0).round() as u64;
        out.push(Part { first, last, from, start: start as f64 / 60.0, frames: end - start });
        (first, from, start) = (last, end as f64 / 60.0 - start_of(last), end);
    }
    let end = (start_of(n - 1) + durations[n - 1]) * 60.0;
    out.push(Part { first, last: n - 1, from, start: start as f64 / 60.0, frames: (end.round() as u64).max(start + 1) - start });
    out
}

/// Several clips in a row (transition, music and watermark from `opts`), as one 1080p60 video.
pub fn montage(ffmpeg: &Path, video_args: &[String], clips: &[PathBuf], dst: &Path, opts: &MontageOpts) -> Result<(), String> {
    finish(dst, |tmp| montage_to(ffmpeg, video_args, clips, tmp, opts))
}

fn montage_to(ffmpeg: &Path, video_args: &[String], clips: &[PathBuf], dst: &Path, opts: &MontageOpts) -> Result<(), String> {
    if clips.len() < 2 {
        return Err(t("montage_need_two").into());
    }
    let probes: Vec<Probe> = clips.iter().map(|c| probe(ffmpeg, c)).collect::<Result<_, _>>()?;
    let work = Work::new("Montage")?;
    let font = match opts.mark {
        Some(m) => m.prepare(&work.0)?,
        None => String::new(),
    };
    let full: Vec<f64> = probes.iter().map(|p| p.duration).collect();
    // On the beat: each clip shortened at its start so the transitions land on beats.
    let (mut durations, mut pulses) = (full.clone(), Vec::new());
    let room = has_room(&full);
    let overlaps: Vec<f64> = (1..full.len()).map(|i| transition_at(opts.transition, i).filter(|_| room).map(|t| t.1).unwrap_or(0.0)).collect();
    if let (true, Some(m)) = (opts.beat_sync, &opts.music) {
        let total: f64 = full.iter().sum();
        // (Not much more of the music than the montage can use: all of a long file would be in memory at once.)
        match crate::beats::analyze_first(ffmpeg, m, (total + 2.0).max(60.0)) {
            Ok(b) if b.confidence >= crate::beats::MIN_CONFIDENCE => {
                // The music loops: its beats again after every round.
                let song = probe(ffmpeg, m).map(|p| p.duration).unwrap_or(total).max(1.0);
                let mut beats = Vec::new();
                let mut bars = Vec::new();
                let mut off = 0.0;
                while off < total + song {
                    beats.extend(b.beats.iter().map(|t| t + off));
                    bars.extend(b.downbeats.iter().map(|t| t + off));
                    off += song;
                }
                durations = beat_plan(&full, &overlaps, &beats, &bars);
                let len: f64 = durations.iter().sum::<f64>() - overlaps.iter().sum::<f64>();
                pulses = bars.into_iter().filter(|t| *t < len - 0.5).collect();
                log::info!("montage on the beat: {:.1} bpm", b.bpm);
            }
            Ok(b) => log::info!("montage: no clear beat (confidence {:.2})", b.confidence),
            Err(e) if e == STOPPED => return Err(e),
            Err(e) => log::warn!("montage beats: {e}"),
        }
    }
    // In whole pictures (60 per second), so that the pictures and the sound of every clip end at the same time.
    let shots: Vec<Shot> = probes.iter().enumerate()
        .map(|(i, p)| Shot { dur: ((durations[i] * 60.0).round() / 60.0).max(1.0 / 60.0), audio: p.audio,
                             marked: opts.marked.get(i).copied().unwrap_or(false), fast: faster(p, 60.0) })
        .collect();
    let skip: Vec<f64> = full.iter().zip(&durations).map(|(f, d)| f - d).collect();
    let plan = Plan { ffmpeg, video_args, clips, shots: &shots, skip: &skip, overlaps: &overlaps, opts, font: &font, pulses: &pulses, work: &work.0 };
    if clips.len() > MAX_SHOTS { plan.in_parts(dst) } else { plan.in_one(dst) }
}

/// A montage ready to be rendered.
struct Plan<'a> {
    ffmpeg: &'a Path,
    video_args: &'a [String],
    clips: &'a [PathBuf],
    shots: &'a [Shot],
    /// What is left out at the start of each clip, in seconds.
    skip: &'a [f64],
    /// Length of the transition after each clip (0: cut).
    overlaps: &'a [f64],
    opts: &'a MontageOpts<'a>,
    font: &'a str,
    pulses: &'a [f64],
    work: &'a Path,
}

/// The inputs of `shots_graph`: the pictures of every clip, then the sound of those that have some, both from
/// `skip` seconds on. Returns how many.
fn shots_input(args: &mut Vec<String>, clips: &[PathBuf], shots: &[Shot], skip: &[f64]) -> usize {
    let mut n = 0;
    for what in ["-an", "-vn"] {
        for (i, c) in clips.iter().enumerate() {
            if what == "-vn" && !shots[i].audio {
                continue;
            }
            if what == "-an" {
                args.extend(decoder_args(clips.len()));
            }
            args.push(what.into());
            if skip[i] > 0.01 {
                args.extend(["-ss".to_string(), format!("{:.6}", skip[i])]);
            }
            args.extend(input(c));
            n += 1;
        }
    }
    n
}

impl Plan<'_> {
    /// All of it in one run.
    fn in_one(&self, dst: &Path) -> Result<(), String> {
        let room = self.overlaps.iter().any(|d| *d > 0.0);
        let (graph, game, len) = shots_graph(self.shots, 0, room, self.opts, self.font, self.pulses);
        let mut args = s(&["-hide_banner", "-loglevel", "error", "-y", "-filter_complex_threads", "2"]);
        let music = shots_input(&mut args, self.clips, self.shots, self.skip);
        if let Some(m) = &self.opts.music {
            args.extend(s(&["-stream_loop", "-1"]));
            args.extend(input(m));
        }
        args.extend(graph_args(self.work, &format!("{graph}{}", sound_graph(&game, music, self.opts, len)))?);
        args.extend(s(&["-map", "[vout]", "-map", "[aout]", "-t", &format!("{len:.3}")]));
        args.extend(self.video_args.iter().cloned());
        args.extend(s(&["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]));
        args.push(path_arg(dst));
        run_in(self.ffmpeg, &args, Some(self.work))
    }

    /// Many clips: rendered in parts (see `parts`), which are joined without encoding them again, so it looks
    /// the same. One run for all of them would need gigabytes of memory, and at some point a longer command
    /// than Windows allows.
    fn in_parts(&self, dst: &Path) -> Result<(), String> {
        let durations: Vec<f64> = self.shots.iter().map(|s| s.dur).collect();
        let room = self.overlaps.iter().any(|d| *d > 0.0);
        let pulses = &self.pulses[..self.pulses.len().min(MAX_PULSES)];
        let mut made = Vec::new();
        let (mut pictures, mut sounds, mut frames) = (String::new(), String::new(), 0);
        for (k, part) in parts(&durations, self.overlaps).iter().enumerate() {
            let range = part.first..part.last + 1;
            let (mut shots, mut skip) = (self.shots[range.clone()].to_vec(), self.skip[range.clone()].to_vec());
            shots[0].dur -= part.from;
            skip[0] += part.from;
            let seconds = part.frames as f64 / 60.0;
            let here: Vec<f64> = pulses.iter().map(|p| p - part.start).filter(|p| *p > -0.4 && *p < seconds).collect();
            let (graph, game, _) = shots_graph(&shots, part.first, room, self.opts, self.font, &here);
            // Exactly its pictures, and as much sound (also if a clip is a little shorter than it says).
            let graph = graph.strip_suffix("[vout];").unwrap_or(&graph);
            let graph = format!("{graph},tpad=stop=-1:stop_mode=clone,trim=end_frame={}[vout];[{game}]apad,atrim=end_sample={}[aout]",
                                part.frames, part.frames * 800);
            let mut args = s(&["-hide_banner", "-loglevel", "error", "-y", "-filter_complex_threads", "2"]);
            shots_input(&mut args, &self.clips[range], &shots, &skip);
            args.extend(graph_args(self.work, &graph)?);
            args.extend(s(&["-map", "[vout]"]));
            args.extend(self.video_args.iter().cloned());
            // (Next to the result: that drive has to have the space for it anyway.)
            let file = Unfinished::new(dst)?;
            args.push(path_arg(&file.0));
            args.extend(s(&["-map", "[aout]", "-c:a", "pcm_s16le", &format!("part{k}.wav")]));
            run_in(self.ffmpeg, &args, Some(self.work))?;
            pictures += &format!("file '{}'\nduration {seconds:.6}\n", path_arg(&file.0).replace('\'', "'\\''"));
            sounds += &format!("file part{k}.wav\nduration {seconds:.6}\n");
            made.push(file);
            frames += part.frames;
        }
        let mut args = s(&["-hide_banner", "-loglevel", "error", "-y"]);
        for (name, list, formats) in [("pictures.txt", pictures, "concat,mov"), ("sounds.txt", sounds, "concat,wav")] {
            std::fs::write(self.work.join(name), list).map_err(|e| e.to_string())?;
            args.extend(s(&["-protocol_whitelist", "file", "-format_whitelist", formats, "-f", "concat", "-safe", "0", "-i", name]));
        }
        if let Some(m) = &self.opts.music {
            args.extend(s(&["-stream_loop", "-1"]));
            args.extend(input(m));
        }
        let len = frames as f64 / 60.0;
        args.extend(graph_args(self.work, &sound_graph("1:a:0", 2, self.opts, len))?);
        args.extend(s(&["-map", "0:v:0", "-map", "[aout]", "-t", &format!("{len:.3}"), "-c:v", "copy"]));
        args.extend(s(&["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]));
        args.push(path_arg(dst));
        run_in(self.ffmpeg, &args, Some(self.work))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::{hidden_command, stoppable};
    use std::sync::atomic::AtomicBool;

    /// The graph of a montage of clips with these `durations` and audio flags, and its length.
    fn montage_graph(durations: &[f64], audio: &[bool], opts: &MontageOpts, font: &str, pulses: &[f64]) -> (String, f64) {
        let shots: Vec<Shot> = durations.iter().zip(audio).map(|(d, a)| Shot { dur: *d, audio: *a, marked: false, fast: false }).collect();
        let (f, a, len) = shots_graph(&shots, 0, has_room(durations), opts, font, pulses);
        (format!("{f}{}", sound_graph(&a, 2 * durations.len(), opts, len)), len)
    }

    /// What is in a folder.
    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn fewer_threads_beside_a_game() {
        assert_eq!(game_threads(false, 16), None);
        assert_eq!(game_threads(true, 4), Some(2));
        assert_eq!(game_threads(true, 8), Some(2));
        assert_eq!(game_threads(true, 16), Some(4));
        assert_eq!(game_threads(true, 32), Some(8));
        let args = s(&["-i", "a.mp4", "-c:v", "libx264", "-preset", "medium", "-c:a", "aac", "out.mp4"]);
        assert_eq!(calm_encoders(&args, None), args);
        assert_eq!(calm_encoders(&args, Some(2)).join(" "), "-i a.mp4 -c:v libx264 -threads 2 -preset medium -c:a aac out.mp4");
        // The graphics card and copies keep theirs.
        for enc in ["h264_nvenc", "h264_amf", "copy"] {
            let args = s(&["-i", "a.mp4", "-c:v", enc, "out.mp4"]);
            assert_eq!(calm_encoders(&args, Some(2)), args, "{enc}");
        }
    }

    #[test]
    fn beat_plan_lands_on_beats() {
        // 120 bpm: a beat every 0.5 s, a bar every 2 s.
        let beats: Vec<f64> = (0..200).map(|i| i as f64 * 0.5).collect();
        let bars: Vec<f64> = (0..50).map(|i| i as f64 * 2.0).collect();
        let full = [7.3, 5.1, 9.0];
        let used = beat_plan(&full, &[0.5, 0.5], &beats, &bars);
        // Transitions start at 0 + 7.3 - 0.5 -> bar 6.0, then 6.0 + 5.1 - 0.5 -> bar 10.0.
        assert!((used[0] - 6.5).abs() < 1e-9 && (used[1] - 4.5).abs() < 1e-9, "{used:?}");
        assert_eq!(used[2], 9.0, "the last clip stays whole");
        assert!(used.iter().zip(&full).all(|(u, f)| u <= f));
        // Without beats nothing changes; a short clip is never cut below its own length.
        assert_eq!(beat_plan(&full, &[0.5, 0.5], &[], &[]), full.to_vec());
        let used = beat_plan(&[1.2, 4.0], &[0.0], &beats, &bars);
        assert!(used[0] <= 1.2 && used[0] >= 1.0, "{used:?}");
        let zoom = zoom_pulses(&[1.0, 3.0]).unwrap();
        assert!(zoom.contains("between(t,1.000,1.400)") && zoom.contains("between(t,3.000,3.400)") && zoom.ends_with("eval=frame"), "{zoom}");
        assert_eq!(zoom_pulses(&[]), None);
    }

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
        let (g, len) = montage_graph(&[5.0, 4.0, 6.0], &[true, false, true], &opts, "", &[]);
        assert!((len - (15.0 - 0.5 - 0.6)).abs() < 1e-9, "{len}");
        assert!(g.contains("transition=fade:") && g.contains("transition=fadewhite:") && g.contains("anullsrc"), "{g}");
        let (_, len) = montage_graph(&[5.0, 1.0], &[true, true], &opts, "", &[]);
        assert_eq!(len, 6.0); // too short for a transition: hard cut
        let (_, len) = montage_graph(&[5.0, 4.0], &[true, true], &MontageOpts { transition: "cut", ..Default::default() }, "", &[]);
        assert_eq!(len, 9.0);
    }

    /// A montage on the beat of a click track at 120 bpm, in 9:16: the planned length, cuts on
    /// bars, zoom pulses. Skipped without ffmpeg.
    #[test]
    fn renders_on_the_beat() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = Work::new("beat-test").unwrap();
        let mut clips = Vec::new();
        for (i, d) in [7.3, 5.1, 6.0].iter().enumerate() {
            let p = dir.0.join(format!("c{i}.mp4"));
            assert!(hidden_command(&ff).args(["-v", "error", "-y", "-f", "lavfi", "-i", &format!("testsrc2=s=1920x1080:r=60:d={d}"),
                "-f", "lavfi", "-i", &format!("sine=f=440:r=48000:d={d}"), "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
                "-c:a", "aac", "-shortest"]).arg(&p).status().unwrap().success());
            clips.push(p);
        }
        // Clicks every 0.5 s, every 4th one louder (bar start).
        let music = dir.0.join("clicks.mp3");
        assert!(hidden_command(&ff).args(["-v", "error", "-y", "-f", "lavfi", "-i",
            "aevalsrc='(if(lt(mod(t,2),0.03),0.9,0)+if(lt(mod(t,0.5),0.03),0.5,0))*sin(2*PI*1000*t)':s=44100:d=30", "-c:a", "libmp3lame"])
            .arg(&music).status().unwrap().success());
        let args: Vec<String> = s(&["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"]);
        let opts = MontageOpts { music: Some(music), beat_sync: true, size: (1080, 1920), ..Default::default() };
        let dst = dir.0.join("beat.mp4");
        montage(&ff, &args, &clips, &dst, &opts).unwrap();
        let p = probe(&ff, &dst).unwrap();
        assert_eq!((p.width, p.height), (1080, 1920));
        // Planned: 6.5 + 4.5 + 6.0 s, two 0.5 s transitions (on bars at 6 s and 10 s).
        assert!((p.duration - 16.0).abs() < 0.15, "{}", p.duration);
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
            let (_, want) = montage_graph(&[4.0, 3.0, 4.0], &[true, false, true], &opts, "", &[]);
            assert!((p.duration - want).abs() < 0.15, "{style}: {} s, want {want}", p.duration);
            assert!(p.audio && p.width == 1920 && p.height == 1080, "{style}");
        }
    }

    #[test]
    fn results_are_there_completely_or_not_at_all() {
        let dir = Work::new("finish-test").unwrap();
        let dst = dir.0.join("Game_schnitt.mp4");
        // While it is made: under a name that the app hides and that av1::clean removes.
        finish(&dst, |tmp| {
            let name = tmp.file_name().unwrap().to_string_lossy().into_owned();
            assert_eq!(name, ".Game_schnitt.cliptool.mp4");
            assert!(!dst.exists() && names(&dir.0) == [name]);
            // The same clip once more meanwhile: another name in the list, and another one while it is made.
            let src = dir.0.join("Game.mp4");
            assert_eq!(sibling(&src, "schnitt", "mp4"), dir.0.join("Game_schnitt2.mp4"));
            finish(&dst.with_extension("gif"), |other| {
                assert_eq!(other.file_name().unwrap(), ".Game_schnitt.1.cliptool.mp4");
                std::fs::write(other, "gif").map_err(|e| e.to_string())
            })?;
            std::fs::write(tmp, "new").map_err(|e| e.to_string())
        }).unwrap();
        assert_eq!(names(&dir.0), ["Game_schnitt.gif", "Game_schnitt.mp4"]);
        // Never over a file that is there; an error and an empty file leave nothing.
        assert_eq!(finish(&dst, |tmp| std::fs::write(tmp, "other").map_err(|e| e.to_string())), Err(t("name_exists").to_string()));
        assert_eq!(std::fs::read(&dst).unwrap(), b"new");
        let dst = dir.0.join("b.mp4");
        assert_eq!(finish(&dst, |tmp| std::fs::write(tmp, "half").map_err(|e| e.to_string()).and(Err("no".to_string()))), Err("no".to_string()));
        assert!(finish(&dst, |_| Ok(())).is_err());
        assert!(finish(&dir.0.join("missing").join("b.mp4"), |_| Ok(())).is_err());
        assert_eq!(names(&dir.0), ["Game_schnitt.gif", "Game_schnitt.mp4"]);
        // Names as long as they can be.
        let dst = dir.0.join(format!("{}.mp4", "ü".repeat(240)));
        finish(&dst, |tmp| std::fs::write(tmp, "x").map_err(|e| e.to_string())).unwrap();
        assert!(dst.exists());
        // One that a program has open for a moment.
        let dst = dir.0.join("c.mp4");
        finish(&dst, |tmp| {
            std::fs::write(tmp, "x").unwrap();
            use std::os::windows::fs::OpenOptionsExt;
            let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(tmp).unwrap();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(120));
                drop(held);
            });
            Ok(())
        }).unwrap();
        assert!(dst.exists());
    }

    fn make(ff: &Path, out: &Path, args: &[&str]) {
        let o = hidden_command(ff).args(["-v", "error", "-y"]).args(args).arg(out).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }

    /// Every export: a failure leaves nothing behind, being stopped says so and leaves nothing behind.
    /// Skipped without ffmpeg.
    #[test]
    fn exports_fail_and_stop_cleanly() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = Work::new("stop-test").unwrap();
        let src = dir.0.join("a.mp4");
        make(&ff, &src, &["-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=4", "-f", "lavfi", "-i", "sine=d=4", "-c:v", "libx264", "-preset", "ultrafast",
                          "-pix_fmt", "yuv420p", "-c:a", "aac"]);
        let bad = dir.0.join("bad.mp4");
        std::fs::write(&bad, [7u8; 3000]).unwrap();
        let args = s(&["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"]);
        let wrong = s(&["-c:v", "nonsense"]);
        let o = dir.0.join("out.mp4");
        let encoded = |from: &Path, args: &[String]| -> Vec<Result<(), String>> {
            vec![
                vertical(&ff, args, from, &o, 0.0, 3.0, 0.5, None),
                montage(&ff, args, &[from.to_path_buf(), from.to_path_buf()], &o, &MontageOpts::default()),
                crate::recap::render(&ff, args, &[0.0, 1.0].map(|t| crate::recap::Piece { path: from.to_path_buf(), start: t, end: t + 2.0, date: 0, score: 1 }),
                                     &o, MontageOpts::default(), &dir.0),
            ]
        };
        let all = |from: &Path, args: &[String]| {
            let mut r = encoded(from, args);
            r.push(discord(&ff, "cpu", from, &o, 1_000_000, None));
            r.push(gif(&ff, from, &o.with_extension("gif"), 0.0, 3.0, None));
            r
        };
        for r in all(&bad, &args).into_iter().chain(encoded(&src, &wrong)) {
            assert!(r.is_err());
        }
        assert_eq!(names(&dir.0), ["a.mp4", "bad.mp4"]);
        static STOP: AtomicBool = AtomicBool::new(true);
        for r in stoppable(&STOP, || all(&src, &args)) {
            assert_eq!(r, Err("stopped".to_string()));
        }
        assert_eq!(stoppable(&STOP, || probe(&ff, &src).err()), Some("stopped".to_string()));
        // In the middle of a run.
        static LATER: AtomicBool = AtomicBool::new(false);
        let slow = s(&["-c:v", "libx264", "-preset", "placebo", "-threads", "1"]);
        let t = std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(1200));
            LATER.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let begin = std::time::Instant::now();
        let many: Vec<PathBuf> = vec![src.clone(); 16];
        assert_eq!(stoppable(&LATER, || montage(&ff, &slow, &many, &o, &MontageOpts::default())), Err("stopped".to_string()));
        t.join().unwrap();
        assert!(begin.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(names(&dir.0), ["a.mp4", "bad.mp4"]);
        // A GIF is one, whatever it is called while it is made.
        gif(&ff, &src, &o.with_extension("gif"), 0.0, 1.0, None).unwrap();
        assert_eq!(&std::fs::read(o.with_extension("gif")).unwrap()[..4], b"GIF8");
        discord(&ff, "cpu", &src, &o, 1_000_000, None).unwrap();
        assert_eq!(names(&dir.0), ["a.mp4", "bad.mp4", "out.gif", "out.mp4"]);
    }

    #[test]
    fn one_look_at_a_file_is_enough() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = Work::new("probe-test").unwrap();
        let src = dir.0.join("a.mp4");
        make(&ff, &src, &["-f", "lavfi", "-i", "testsrc2=s=322x182:r=60000/1001:d=2.5", "-f", "lavfi", "-i", "sine=r=44100:d=2.5", "-map", "0:v", "-map", "1:a",
                          "-map", "1:a", "-map", "1:a", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac"]);
        let p = probe(&ff, &src).unwrap();
        assert_eq!((p.width, p.height, p.audio, p.audio_tracks, p.fps.as_str(), p.sample_rate, p.codec.as_str()),
                   (322, 182, true, 3, "59.94", 44100, "h264"));
        assert_eq!(Some(p.duration), media::probe_duration(&ff, &src));
        assert!((p.duration - 2.5).abs() < 0.1);
        assert!(probe(&ff, &dir.0.join("missing.mp4")).is_err());
        let hevc = dir.0.join("hevc.mp4");
        make(&ff, &hevc, &["-i", &src.to_string_lossy(), "-map", "0:v", "-c:v", "libx265", "-preset", "ultrafast", "-x265-params", "log-level=none"]);
        assert_eq!(probe(&ff, &hevc).unwrap().codec, "hevc");
        // Stored lying on its side, as phones do: as high as it is shown, and exported that way.
        for angle in ["90", "-90", "180"] {
            let turned = dir.0.join(format!("turned{angle}.mp4"));
            make(&ff, &turned, &["-display_rotation", angle, "-i", &src.to_string_lossy(), "-map", "0", "-c", "copy"]);
            let p = probe(&ff, &turned).unwrap();
            let want = if angle == "180" { (322, 182) } else { (182, 322) };
            assert_eq!((p.width, p.height), want, "{angle}");
            let out = dir.0.join(format!("discord{angle}.mp4"));
            discord(&ff, "cpu", &turned, &out, 1_000_000, None).unwrap();
            let q = probe(&ff, &out).unwrap();
            assert_eq!((q.width, q.height), want, "{angle}");
        }
    }

    #[test]
    fn discord_sizes() {
        let video = |width, height, fps: &str| Probe { duration: 30.0, width, height, audio: true, audio_tracks: 1, fps: fps.into(), sample_rate: 48000,
                                                       codec: "h264".into() };
        assert_eq!(discord_size(&video(1920, 1080, "60"), 3000.0), (1920, 1080, None));
        assert_eq!(discord_size(&video(2560, 1440, "144"), 2000.0), (1280, 720, Some(60)));
        assert_eq!(discord_size(&video(1920, 1080, "60"), 1000.0), (1280, 720, Some(30)));
        // In 9:16 as many pixels as in 16:9.
        assert_eq!(discord_size(&video(1080, 1920, "60"), 2000.0), (720, 1280, None));
        assert_eq!(discord_size(&video(1080, 1920, "60"), 800.0), (480, 852, Some(30)));
        // Never more pictures or pixels than it has.
        assert_eq!(discord_size(&video(1920, 1080, "30"), 1600.0), (1280, 720, None));
        assert_eq!(discord_size(&video(1920, 1080, "24"), 800.0), (852, 480, None));
        assert_eq!(discord_size(&video(320, 180, "59.94"), 3000.0), (320, 180, None));
    }

    /// "Too long" names the length where the export really stops (with and without sound) and the real size.
    #[test]
    fn too_long_says_what_fits() {
        let discord = 10 * 1024 * 1024;
        assert_eq!((small_max_secs(discord, true).floor(), small_max_secs(discord, false).floor()), (320.0, 525.0));
        for (limit, audio) in [(discord, true), (discord, false), (200_000_000, true), (1_000_000_000, false)] {
            let max = small_max_secs(limit, audio);
            // What `discord_to` leaves for the pictures of a clip that long.
            let video_k = |secs: f64| small_kbit(limit) / secs - if audio { SMALL_AUDIO_K } else { 0.0 };
            assert!(video_k(max - 0.01) >= SMALL_MIN_VIDEO_K && video_k(max + 0.01) < SMALL_MIN_VIDEO_K, "{limit} {audio}");
        }
        assert_eq!([size_mb(discord), size_mb(200_000_000), size_mb(1_000_000_000)], ["10", "200", "1000"]);
        let text = tf("too_long_for_discord", &[("mb", "200"), ("s", "6114")]);
        assert!(text.contains("200 MB") && text.contains("6114 s"), "{text}");
        assert!(tf("discord_too_big", &[("mb", "1000")]).contains("1000 MB"));
    }

    /// A zoom pulse makes the picture larger around its middle. Skipped without ffmpeg.
    #[test]
    fn zoom_pulses_keep_the_middle() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let (w, h) = (320usize, 180usize);
        let chain = zoom_pulses(&[1.0]).unwrap();
        // A white square around (49.5, 29.5) on black; picture 60 is the one at the pulse (336 x 188 instead of 320 x 180).
        let out = hidden_command(&ff).args(["-v", "error", "-f", "lavfi", "-i",
            &format!("color=c=black:s={w}x{h}:r=60:d=1.5,drawbox=x=40:y=20:w=20:h=20:color=white:t=fill,format=gray"),
            "-filter_complex", &format!("[0:v]{chain}[v]"), "-map", "[v]", "-f", "rawvideo", "-pix_fmt", "gray", "-"]).output().unwrap().stdout;
        assert_eq!(out.len(), 90 * w * h);
        let centre = |n: usize| {
            let lit: Vec<(f64, f64)> = out[n * w * h..(n + 1) * w * h].iter().enumerate().filter(|(_, v)| **v > 128)
                .map(|(i, _)| ((i % w) as f64, (i / w) as f64)).collect();
            (lit.iter().map(|p| p.0).sum::<f64>() / lit.len() as f64, lit.iter().map(|p| p.1).sum::<f64>() / lit.len() as f64)
        };
        assert_eq!(centre(0), (49.5, 29.5));
        // Around the middle (159.5, 89.5) it is at (44.0, 26.8); from the top left corner it would be at (52.0, 30.9).
        let (x, y) = centre(60);
        assert!((x - 44.0).abs() < 0.6 && (y - 26.8).abs() < 0.6, "({x}, {y})");
        // The pulse is over: as before.
        assert_eq!(centre(89), (49.5, 29.5));
    }

    /// Clips whose sound goes on a little longer than their pictures (as in a recording, here through MPEG-TS): the
    /// sound of every clip still starts with its pictures, after hard cuts too, and nothing ends early. Skipped without ffmpeg.
    #[test]
    fn montage_stays_in_sync() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = Work::new("sync-test").unwrap();
        // Dark and silent, or bright with a tone: 3 s of pictures, 3.3 s of sound.
        let clip = |name: &str, color: &str, sound: &str| {
            let ts = dir.0.join(format!("{name}.ts"));
            make(&ff, &ts, &["-f", "lavfi", "-i", &format!("color=c={color}:s=160x90:r=60:d=3"), "-f", "lavfi", "-i", &format!("{sound}:d=3.3"),
                             "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac", "-f", "mpegts"]);
            let p = dir.0.join(format!("{name}.mp4"));
            make(&ff, &p, &["-i", &ts.to_string_lossy(), "-map", "0", "-c", "copy"]);
            p
        };
        let (dark, bright) = (clip("dark", "black", "anullsrc=r=48000:cl=stereo"), clip("bright", "white", "sine=f=440:r=48000"));
        let args = s(&["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"]);
        for style in ["cut", "fade"] {
            let dst = dir.0.join(format!("{style}.mp4"));
            let clips = [dark.clone(), bright.clone(), dark.clone(), bright.clone()];
            montage(&ff, &args, &clips, &dst, &MontageOpts { transition: style, size: (160, 90), ..Default::default() }).unwrap();
            // For every 1/60 s: is the picture bright, is there sound.
            let raw = |a: &[&str]| hidden_command(&ff).args(["-v", "error", "-i"]).arg(&dst).args(a).output().unwrap().stdout;
            let pictures: Vec<bool> = raw(&["-map", "0:v", "-vf", "scale=8:8,format=gray", "-f", "rawvideo", "-"]).chunks(64)
                .map(|f| f.iter().map(|v| *v as u32).sum::<u32>() > 64 * 8).collect();
            let sound: Vec<bool> = raw(&["-map", "0:a", "-ac", "1", "-ar", "48000", "-f", "s16le", "-"]).chunks(1600)
                .map(|w| w.chunks_exact(2).any(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs() > 60)).collect();
            let starts = |v: &[bool]| -> Vec<usize> { (0..v.len()).filter(|&k| v[k] && (k == 0 || !v[k - 1])).collect() };
            let (seen, heard) = (starts(&pictures), starts(&sound));
            assert!(seen.len() == 2 && heard.len() == 2, "{style}: {seen:?} {heard:?}");
            for (a, b) in seen.iter().zip(&heard) {
                assert!(a.abs_diff(*b) <= 3, "{style}: pictures at {a}, sound at {b} (1/60 s)");
            }
            assert!(pictures.len().abs_diff(sound.len()) <= 3, "{style}: {} pictures, {} of sound", pictures.len(), sound.len());
        }
    }

    /// Bringing the frame rate down before scaling gives the same pictures as after it. Skipped without ffmpeg.
    #[test]
    fn rate_first_is_the_same() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        for (rate, to) in [("144", 60), ("60", 30), ("165", 60), ("240", 60)] {
            let sum = |chain: String| hidden_command(&ff).args(["-v", "error", "-f", "lavfi", "-i", &format!("testsrc2=s=320x180:r={rate}:d=2"),
                                                               "-vf", &chain, "-pix_fmt", "yuv420p", "-f", "framemd5", "-"]).output().unwrap().stdout;
            let a = sum(format!("scale=200:-2:flags=lanczos,fps={to}"));
            assert!(a.len() > 1000 && a == sum(format!("fps={to},scale=200:-2:flags=lanczos")), "{rate}");
        }
    }

    #[test]
    fn long_montages_are_cut_into_parts() {
        for (n, overlap, dur) in [(13, 0.5, 4.0), (30, 0.7, 1.7), (63, 0.0, 2.35), (100, 0.6, 20.0)] {
            let durations: Vec<f64> = (0..n).map(|i| dur + (i * 7 % 5) as f64 * 0.3).collect();
            let overlaps = vec![overlap; n - 1];
            let all = parts(&durations, &overlaps);
            assert_eq!((all[0].first, all[0].from, all[0].start, all.last().unwrap().last), (0, 0.0, 0.0, n - 1));
            let mut at = 0.0;
            for (k, p) in all.iter().enumerate() {
                assert!((2..=MAX_SHOTS).contains(&(p.last - p.first + 1)), "{p:?}");
                assert!((p.start - at).abs() < 1e-9, "{p:?}");
                at += p.frames as f64 / 60.0;
                // What the clips of the part give: up to the border, which is in the middle of its last clip.
                let clips: f64 = durations[p.first..=p.last].iter().sum::<f64>() - overlap * (p.last - p.first) as f64 - p.from;
                let rest = clips - p.frames as f64 / 60.0;
                match all.get(k + 1) {
                    Some(next) => {
                        assert_eq!(next.first, p.last);
                        assert!(rest > overlap && next.from > overlap, "no transition at the border: {p:?} {next:?}");
                        assert!((next.from + rest - durations[p.last]).abs() < 1e-6, "nothing lost, nothing twice: {p:?} {next:?}");
                    }
                    None => assert!(rest.abs() < 0.02, "{p:?}"),
                }
            }
            let len = durations.iter().sum::<f64>() - overlap * (n - 1) as f64;
            assert!((at - len).abs() < 0.02, "{at} {len}");
        }
    }

    /// 15 clips in parts look and sound like all in one run: same length, same pictures (but for the encoder), with
    /// transitions, zoom, watermark and music. Skipped without ffmpeg.
    #[test]
    fn parts_look_like_one_run() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = Work::new("parts'ü-test").unwrap(); // (the list of the parts has to quote that)
        let mut clips = Vec::new();
        for i in 0..15 {
            // Every clip has its colors and its tone; one is without sound.
            let p = dir.0.join(format!("c{i}.mp4"));
            let d = 2.2 + (i % 3) as f64 * 0.4;
            let (video, tone) = (format!("testsrc2=s=160x90:r=60:d={d},hue=h={}", i * 24), format!("sine=f={}:r=48000:d={d}", 200 + i * 60));
            let mut args = vec!["-f", "lavfi", "-i", &video];
            if i != 4 {
                args.extend(["-f", "lavfi", "-i", &tone, "-c:a", "aac"]);
            }
            args.extend(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"]);
            make(&ff, &p, &args);
            clips.push(p);
        }
        let music = dir.0.join("music.wav");
        make(&ff, &music, &["-f", "lavfi", "-i", "sine=f=100:r=48000:d=5"]);
        let mark = Mark { kind: crate::watermark::Kind::Text("Player".into()), pos: "br".into() };
        let args = s(&["-c:v", "libx264", "-preset", "veryfast", "-crf", "8", "-pix_fmt", "yuv420p"]);
        for (style, with) in [("mix", true), ("cut", false)] {
            let opts = MontageOpts { transition: style, music: with.then(|| music.clone()), mark: with.then_some(&mark), size: (160, 90), ..Default::default() };
            let (one, many) = (dir.0.join(format!("one-{style}.mp4")), dir.0.join(format!("many-{style}.mp4")));
            let probes: Vec<Probe> = clips.iter().map(|c| probe(&ff, c).unwrap()).collect();
            let shots: Vec<Shot> = probes.iter().enumerate().map(|(i, p)| Shot { dur: p.duration, audio: p.audio, marked: i == 2, fast: false }).collect();
            let overlaps: Vec<f64> = (1..15).map(|i| transition_at(style, i).map(|t| t.1).unwrap_or(0.0)).collect();
            let work = Work::new("parts-test").unwrap();
            let font = mark.prepare(&work.0).unwrap();
            let pulses: Vec<f64> = if with { (1..13).map(|i| i as f64 * 2.0).collect() } else { Vec::new() };
            let plan = Plan { ffmpeg: &ff, video_args: &args, clips: &clips, shots: &shots, skip: &vec![0.0; 15], overlaps: &overlaps, opts: &opts,
                              font: &font, pulses: &pulses, work: &work.0 };
            finish(&one, |t| plan.in_one(t)).unwrap();
            finish(&many, |t| plan.in_parts(t)).unwrap();
            let pictures = |p: &Path| hidden_command(&ff).args(["-v", "error", "-i"]).arg(p).args(["-map", "0:v", "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"])
                .output().unwrap().stdout;
            let (a, b) = (pictures(&one), pictures(&many));
            let size = 160 * 90 * 3 / 2;
            let (na, nb) = (a.len() / size, b.len() / size);
            assert!(na > 1500 && na.abs_diff(nb) <= 2, "{style}: {na} and {nb} pictures");
            // Pictures may be one earlier or later (times are rounded), and differ a little (encoder).
            let diff = |i: usize, j: usize| -> f64 {
                a[i * size..(i + 1) * size].iter().zip(&b[j * size..(j + 1) * size]).map(|(x, y)| x.abs_diff(*y) as f64).sum::<f64>() / size as f64
            };
            let n = na.min(nb);
            let worst = (2..n - 2).map(|i| (i, (i - 2..=i + 2).map(|j| diff(i, j)).fold(f64::MAX, f64::min))).max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
            assert!(worst.1 < 4.0, "{style}: picture {} differs by {:.1}", worst.0, worst.1);
            // Every picture has its time, 1/60 s after the last one.
            let list = hidden_command(&ff).args(["-v", "error", "-i"]).arg(&many).args(["-map", "0:v", "-c", "copy", "-f", "framecrc", "-"]).output().unwrap().stdout;
            let mut times: Vec<i64> = String::from_utf8_lossy(&list).lines().filter(|l| !l.starts_with('#')).map(|l| l.split(',').nth(2).unwrap().trim().parse().unwrap()).collect();
            times.sort();
            let step = times[1] - times[0];
            assert!(step > 0 && times.windows(2).all(|w| w[1] - w[0] == step), "{style}");
            // The sound: the same level everywhere (0.1 s steps; music and tones).
            let (x, y) = (crate::highlights::levels(&ff, &one).unwrap(), crate::highlights::levels(&ff, &many).unwrap());
            assert!(x.len().abs_diff(y.len()) <= 1, "{} {}", x.len(), y.len());
            let off = x.iter().zip(&y).filter(|(p, q)| (*p - *q).abs() > 1.5).count();
            assert!(off <= x.len() / 100, "{style}: {off} of {} steps sound different", x.len());
        }
        assert!(!names(&dir.0).iter().any(|n| n.starts_with('.')), "{:?}", names(&dir.0));
    }

    /// 30 clips with long paths, as they come from a deep folder: more than fits into a command if all of them
    /// were named in one. Skipped without ffmpeg.
    #[test]
    fn joins_many_clips() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = Work::new("many-test").unwrap();
        let folder = dir.0.join("a".repeat(100));
        std::fs::create_dir_all(&folder).unwrap();
        let first = folder.join(format!("{}.mp4", "c".repeat(60)));
        make(&ff, &first, &["-f", "lavfi", "-i", "testsrc2=s=64x36:r=30:d=2", "-f", "lavfi", "-i", "sine=f=440:r=48000:d=2", "-c:v", "libx264", "-preset", "ultrafast",
                            "-pix_fmt", "yuv420p", "-c:a", "aac"]);
        let clips: Vec<PathBuf> = (0..63).map(|i| {
            let p = folder.join(format!("{}-{i}.mp4", "c".repeat(60)));
            std::fs::copy(&first, &p).unwrap();
            p
        }).collect();
        let args = s(&["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"]);
        let dst = dir.0.join("out.mp4");
        montage(&ff, &args, &clips, &dst, &MontageOpts { size: (64, 36), ..Default::default() }).unwrap();
        let p = probe(&ff, &dst).unwrap();
        let d = probe(&ff, &first).unwrap().duration;
        assert!((p.duration - (63.0 * d - 62.0 * 0.5)).abs() < 0.1, "{}", p.duration);
        assert!(p.audio && (p.width, p.height) == (64, 36));
    }
}

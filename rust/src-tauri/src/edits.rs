//! Effects on a finished clip: speed (slow motion, faster, with ramps), backwards, zoom, text,
//! stickers and sound effects, plus own levels for the audio tracks.
//!
//! Everything is rendered in one ffmpeg run. The clip is cut into segments at the borders of
//! the speed, backwards and zoom effects; every segment is its own seeked input (so nothing is
//! buffered in memory), gets its zoom, speed and direction, and the segments are joined again.
//! Texts and stickers are drawn on the joined video, sound effects mixed into its sound, all at
//! the times they end up at after the speed changes. Pictures that play backwards are turned
//! round before, in short pieces: that takes every picture of a piece into memory.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::exports::{decoder_args, finish, graph_args, output, probe, Probe, STOPPED};
use crate::i18n::{t, tf};
use crate::util::{background_command, input};
use crate::watermark::{Mark, Work};

/// Most effects, not counting the texts.
pub const MAX_EFFECTS: usize = 60;
/// Most texts (subtitles).
pub const MAX_TEXTS: usize = 1000;
const MAX_TEXT: usize = 300;
const MAX_STICKERS: usize = 12;
const MAX_SOUNDS: usize = 24;
/// Longest stretch that plays backwards.
const MAX_REVERSE: f64 = 10.0;
/// It is turned round in pieces: at most this long, with pictures that take at most this much memory.
const MAX_PIECE: f64 = 0.5;
const MAX_PIECE_BYTES: f64 = 256e6;
/// Most characters that ffmpeg is started with (Windows allows 32767).
const MAX_COMMAND: usize = 30_000;
/// Shortest effect and shortest segment, in seconds.
const MIN_LEN: f64 = 0.1;

/// Built-in sound effects (synthesised, see `builtin_sound`).
pub const SOUNDS: [&str; 5] = ["hit", "airhorn", "boom", "whoosh", "ding"];

fn one() -> f64 {
    1.0
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Effect {
    /// Other speed, 0.25 to 4: slower sounds deeper (like slow motion), faster keeps the pitch.
    /// `ramp`: eases from normal speed into it and back out.
    Slow {
        start: f64,
        end: f64,
        speed: f64,
        #[serde(default)]
        ramp: bool,
    },
    /// Zoom in by `factor`. `x`/`y` (0..1) place the zoomed frame like a crop position:
    /// 0 = left/top edge, 1 = right/bottom edge. Eases in and out.
    Zoom { start: f64, end: f64, factor: f64, x: f64, y: f64 },
    /// Text on top of the video. `pos`: "top", "middle" or "bottom"; `size`: "s", "m" or "l".
    Text { start: f64, end: f64, text: String, pos: String, size: String },
    /// Plays backwards (at most 10 s).
    Reverse { start: f64, end: f64 },
    /// Picture (sticker, emoji) from the sticker folder, centred at `x`/`y` (0..1), `size` =
    /// height as a share of the video height. Fades in and out.
    Sticker { start: f64, end: f64, image: String, x: f64, y: f64, size: f64 },
    /// Sound effect from `at` on: one of SOUNDS or "file:<name>" from the sound folder.
    Sound {
        at: f64,
        sound: String,
        #[serde(default = "one")]
        volume: f64,
    },
}

impl Effect {
    fn range(&self) -> (f64, f64) {
        match self {
            Effect::Slow { start, end, .. }
            | Effect::Zoom { start, end, .. }
            | Effect::Text { start, end, .. }
            | Effect::Reverse { start, end }
            | Effect::Sticker { start, end, .. } => (*start, *end),
            Effect::Sound { at, .. } => (*at, *at),
        }
    }
}

/// Own levels for game sound, microphone and voice chat (clips with separate audio tracks:
/// 1 = game, 2 = microphone, 3 = voice chat).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct AudioMix {
    pub game: f64,
    pub mic: f64,
    #[serde(default = "one")]
    pub voice: f64,
}

impl AudioMix {
    /// Levels from 0 to 2; None if nothing changes.
    pub fn clean(self) -> Option<AudioMix> {
        let m = AudioMix { game: num(self.game, 0.0, 2.0, 1.0), mic: num(self.mic, 0.0, 2.0, 1.0), voice: num(self.voice, 0.0, 2.0, 1.0) };
        ((m.game - 1.0).abs() > 0.004 || (m.mic - 1.0).abs() > 0.004 || (m.voice - 1.0).abs() > 0.004).then_some(m)
    }
}

/// One piece of the clip with the same speed, direction and zoom all the way through.
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub speed: f64,
    pub reverse: bool,
    /// (start, end, factor, x, y) of the zoom effect covering this piece.
    pub zoom: Option<(f64, f64, f64, f64, f64)>,
}

fn num(v: f64, lo: f64, hi: f64, default: f64) -> f64 {
    if v.is_finite() { v.clamp(lo, hi) } else { default }
}

/// A file name of the sticker or sound folder (no path parts).
fn safe_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 80 && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) && !s.starts_with('.')
}

/// Err if there are more effects than can be rendered (nothing is left out silently).
fn check_count(effects: &[Effect]) -> Result<(), String> {
    let count = |f: &dyn Fn(&Effect) -> bool| effects.iter().filter(|e| f(e)).count();
    let texts = count(&|e| matches!(e, Effect::Text { .. }));
    let stickers = count(&|e| matches!(e, Effect::Sticker { .. }));
    let sounds = count(&|e| matches!(e, Effect::Sound { .. }));
    if texts > MAX_TEXTS || effects.len() - texts > MAX_EFFECTS || stickers > MAX_STICKERS || sounds > MAX_SOUNDS {
        return Err(tf("fx_too_many", &[("n", &MAX_EFFECTS.to_string()), ("s", &MAX_STICKERS.to_string()),
                                       ("a", &MAX_SOUNDS.to_string()), ("t", &MAX_TEXTS.to_string())]));
    }
    Ok(())
}

/// Valid effects only, clamped to the clip: ranges inside [0, dur], sane factors, short texts.
pub fn sanitize(effects: &[Effect], dur: f64) -> Vec<Effect> {
    let mut out = Vec::new();
    let (mut stickers, mut sounds) = (0, 0);
    for e in effects {
        if let Effect::Sound { at, sound, volume } = e {
            let ok = SOUNDS.contains(&sound.as_str()) || sound.strip_prefix("file:").map(safe_name).unwrap_or(false);
            if ok && at.is_finite() && *at >= 0.0 && *at < dur && sounds < MAX_SOUNDS {
                out.push(Effect::Sound { at: *at, sound: sound.clone(), volume: num(*volume, 0.0, 2.0, 1.0) });
                sounds += 1;
            }
            continue;
        }
        let (a, b) = e.range();
        let (start, end) = (num(a, 0.0, dur, 0.0), num(b, 0.0, dur, 0.0));
        if end - start < MIN_LEN {
            continue;
        }
        match e {
            Effect::Slow { speed, ramp, .. } => {
                let speed = num(*speed, 0.25, 4.0, 1.0);
                if (speed - 1.0).abs() > 0.01 {
                    out.push(Effect::Slow { start, end, speed, ramp: *ramp });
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
            Effect::Reverse { .. } => out.push(Effect::Reverse { start, end: end.min(start + MAX_REVERSE) }),
            Effect::Sticker { image, x, y, size, .. } => {
                if safe_name(image) && stickers < MAX_STICKERS {
                    out.push(Effect::Sticker {
                        start, end, image: image.clone(), x: num(*x, 0.0, 1.0, 0.5), y: num(*y, 0.0, 1.0, 0.5), size: num(*size, 0.05, 0.8, 0.25),
                    });
                    stickers += 1;
                }
            }
            Effect::Sound { .. } => {}
        }
    }
    out
}

/// Speed ramps as steps: into the speed over the first 0.6 s (or a quarter) and out again over
/// the last; the steps are short enough to look smooth.
fn expand_ramps(effects: &[Effect]) -> Vec<Effect> {
    let mut out = Vec::new();
    for e in effects {
        match e {
            Effect::Slow { start, end, speed, ramp: true } => {
                let r = ((end - start) / 4.0).min(0.6);
                let steps = 4;
                let step = |i: usize| 1.0 + (speed - 1.0) * (i as f64 + 1.0) / (steps as f64 + 1.0);
                for i in 0..steps {
                    let a = start + r * i as f64 / steps as f64;
                    out.push(Effect::Slow { start: a, end: a + r / steps as f64, speed: step(i), ramp: false });
                }
                out.push(Effect::Slow { start: start + r, end: end - r, speed: *speed, ramp: false });
                for i in 0..steps {
                    let a = end - r + r * i as f64 / steps as f64;
                    out.push(Effect::Slow { start: a, end: a + r / steps as f64, speed: step(steps - 1 - i), ramp: false });
                }
            }
            other => out.push(other.clone()),
        }
    }
    out
}

/// Cut [0, dur] at every speed, backwards and zoom border. Overlapping speed changes use the
/// slowest speed, overlapping zooms the first one. Neighbours with the same settings are merged.
pub fn segments(effects: &[Effect], dur: f64) -> Vec<Segment> {
    let effects = expand_ramps(effects);
    let mut cuts = vec![0.0, dur];
    for e in &effects {
        if matches!(e, Effect::Slow { .. } | Effect::Zoom { .. } | Effect::Reverse { .. }) {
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
        let speed = effects
            .iter()
            .filter(|e| covers(e))
            .filter_map(|e| match e {
                Effect::Slow { speed, .. } => Some(*speed),
                _ => None,
            })
            .fold(None, |m: Option<f64>, s| Some(m.map_or(s, |m| m.min(s))))
            .unwrap_or(1.0);
        let reverse = effects.iter().any(|e| matches!(e, Effect::Reverse { .. }) && covers(e));
        let zoom = effects.iter().filter(|e| covers(e)).find_map(|e| match e {
            Effect::Zoom { start, end, factor, x, y } => Some((*start, *end, *factor, *x, *y)),
            _ => None,
        });
        match out.last_mut() {
            Some(prev) if prev.speed == speed && prev.zoom == zoom && prev.reverse == reverse => prev.end = end,
            _ => out.push(Segment { start, end, speed, reverse, zoom }),
        }
    }
    out
}

/// Where time `t` of the original clip lands in the result (speed changes stretch or shorten).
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

/// Built-in sound effect `name` as a WAV file (synthesised: no recordings, no rights issues).
pub fn builtin_sound(ffmpeg: &Path, name: &str, out: &Path) -> Result<(), String> {
    let horn = |f: f64| format!("(sin(2*PI*{f}*t*(1+0.006*sin(2*PI*6*t)))+0.6*sin(4*PI*{f}*t)+0.4*sin(6*PI*{f}*t)+0.25*sin(8*PI*{f}*t))");
    let src = match name {
        "hit" => "aevalsrc='0.7*sin(2*PI*1900*t)*exp(-45*t)+0.4*sin(2*PI*3100*t)*exp(-70*t)':s=48000:d=0.15".to_string(),
        "ding" => "aevalsrc='0.45*sin(2*PI*1318.5*t)*exp(-4*t)+0.25*sin(2*PI*2637*t)*exp(-6*t)+0.1*sin(2*PI*3955.5*t)*exp(-9*t)':s=48000:d=1.4"
            .to_string(),
        "boom" => "aevalsrc='(0.9*sin(2*PI*(48*t-12*t*t))+0.35*(random(0)-0.5))*exp(-3.5*t)*min(1,t*200)':s=48000:d=1.4".to_string(),
        "airhorn" => format!(
            "aevalsrc='0.1*({}+{}+{})*min(1,t*25)*if(lt(t,0.9),1,exp(-10*(t-0.9)))':s=48000:d=1.3",
            horn(466.16), horn(587.33), horn(698.46)
        ),
        "whoosh" => "anoisesrc=d=0.9:c=pink:a=0.6:r=48000,highpass=f=300,lowpass=f=4000,afade=t=in:d=0.45:curve=tri,\
                     afade=t=out:st=0.45:d=0.45".to_string(),
        other => return Err(format!("unknown sound {other}")),
    };
    let made = output(
        background_command(ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", &src, "-ac", "2", "-c:a", "pcm_s16le", "-f", "wav"])
            .arg(out),
    )?;
    if made.status.success() { Ok(()) } else { Err(format!("sound {name} failed")) }
}

/// The file of a sound effect: built-in ones are made once into `assets`\sfx, own ones are there.
pub fn sound_file(ffmpeg: &Path, assets: &Path, sound: &str) -> Result<PathBuf, String> {
    let dir = assets.join("sfx");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    if let Some(name) = sound.strip_prefix("file:") {
        let p = dir.join(name);
        return if safe_name(name) && p.is_file() { Ok(p) } else { Err(t("file_missing").into()) };
    }
    let p = dir.join(format!("builtin-{sound}.wav"));
    if !p.is_file() {
        // (Two edits at once may both make it: the one that is later takes the other's.)
        finish(&p, |tmp| builtin_sound(ffmpeg, sound, tmp)).or_else(|e| if p.is_file() { Ok(()) } else { Err(e) })?;
    }
    Ok(p)
}

/// The times of the pictures from `from` (seconds) on, for about `len` seconds, as seen from there. Those of
/// the keyframe's pictures before it are negative. Nothing is decoded for that.
fn frame_times(ffmpeg: &Path, src: &Path, from: f64, len: f64) -> Result<Vec<f64>, String> {
    let out = output(
        background_command(ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-ss", &format!("{from:.3}"), "-t", &format!("{:.3}", len + 1.0)])
            .args(input(src))
            .args(["-map", "0:v:0", "-c", "copy", "-copypriorss", "1", "-f", "framecrc", "-"]),
    )?;
    let text = String::from_utf8_lossy(&out.stdout);
    let tb = text.lines().find_map(|l| l.strip_prefix("#tb 0: ")).and_then(|b| {
        let (a, b) = b.trim().split_once('/')?;
        Some(a.parse::<f64>().ok()? / b.parse::<f64>().ok()?)
    });
    let Some(tb) = tb.filter(|_| out.status.success()) else { return Ok(Vec::new()) };
    // "stream, dts, pts, duration, size, checksum"
    let mut times: Vec<f64> = text.lines().filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split(',').nth(2)?.trim().parse::<i64>().ok()).map(|t| t as f64 * tb).collect();
    times.sort_by(|a, b| a.total_cmp(b));
    Ok(times)
}

/// A piece of a stretch that plays backwards: where its pictures start and end in the clip.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Piece {
    start: f64,
    /// Counted from its first picture on (that is how ffmpeg counts `-t`).
    len: f64,
    /// How long it plays.
    shown: f64,
}

/// What a stretch that plays backwards looks like, turned round already.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Back {
    /// List of its pieces (for ffmpeg), in the working folder.
    list: String,
    /// The time of its last picture, from its start on.
    last: f64,
}

/// What is left of a time when it is written with three decimals, as for ffmpeg.
fn round_ms(t: f64) -> f64 {
    (t * 1000.0).round() / 1000.0
}

/// Where the input of segment `s` starts in the clip and how long it is, for ffmpeg ("-t" not for the `last`
/// one: it goes to the end). The borders are rounded, not the lengths: rounded each by itself, a segment could end
/// 1 ms before or after the next one starts, and a picture and 48 sound samples would be lost or there twice.
fn seek_args(s: &Segment, last: bool) -> Vec<String> {
    let (a, b) = (round_ms(s.start), round_ms(s.end));
    let mut args = Vec::new();
    if a > 0.0 {
        args.extend(["-ss".into(), format!("{a:.3}")]);
    }
    if !last {
        args.extend(["-t".into(), format!("{:.3}", b - a)]);
    }
    args
}

/// `s` in pieces of at most `size` pictures at the `times` (see `frame_times`), in the order they play, so the
/// last one first, and the time of its last picture. `open`: it lasts to the end of the clip, whatever that
/// is. The borders are between two pictures, so none is in two pieces or in none.
fn pieces(s: &Segment, times: &[f64], size: usize, open: bool) -> (Vec<Piece>, f64) {
    // What ffmpeg takes for "-ss start -t length": from the first picture on that is not before the start. (The
    // length as in `seek_args`, so backwards has the very pictures the segment has forwards.)
    let start = round_ms(s.start);
    let len = round_ms(s.end) - start;
    let Some(a) = times.iter().position(|t| *t >= -1e-6) else { return (Vec::new(), 0.0) };
    let n = times[a..].iter().take_while(|t| open || **t - times[a] < len - 1e-6).count();
    let count = n.div_ceil(size);
    let t = |i: usize| times.get(a + i).copied().unwrap_or(times[a + n - 1] + 1.0);
    let border = |i: usize| (times[a + i - 1] + t(i)) / 2.0;
    let out = (0..count).rev().map(|k| {
        let (i, j) = (n * k / count, n * (k + 1) / count);
        // The pictures change their order, the times they show at do not.
        let shown = t(n - i) - t(n - j);
        Piece { start: start + if k == 0 { 0.0 } else { border(i) }, len: border(j) - t(i), shown }
    }).collect();
    (out, times[a + n - 1] - times[a])
}

/// The memory that all pictures of `s` take at once.
fn whole_bytes(p: &Probe, s: &Segment) -> f64 {
    (s.end - s.start) * p.fps.parse::<f64>().unwrap_or(60.0) * p.width as f64 * p.height as f64 * 1.5
}

/// How many pictures of a video a piece has at most.
fn piece_size(p: &Probe) -> usize {
    let room = MAX_PIECE_BYTES / (p.width as f64 * p.height as f64 * 1.5).max(1.0);
    (p.fps.parse().unwrap_or(60.0) * MAX_PIECE).min(room).max(4.0) as usize
}

/// The pictures of every segment that plays backwards, turned round piece by piece, each by a run of its own, into
/// lossless files in `work`. (As pieces of the one run that makes the result, every one of them would keep some
/// pictures in memory from the beginning to its turn.) None: the segment is short, or this does not work here.
fn backwards(ffmpeg: &Path, src: &Path, p: &Probe, segs: &[Segment], work: &Path) -> Result<Vec<Option<Back>>, String> {
    segs.iter().enumerate().map(|(i, s)| {
        if !s.reverse {
            return Ok(None);
        }
        match turn_round(ffmpeg, src, p, s, i, i + 1 == segs.len(), work) {
            // (An ffmpeg without x264, a full drive.) Then all of it in memory, but only if that is not much:
            // 10 s of 1440p with 240 pictures per second would be some 13 GB.
            Err(e) if e != STOPPED => {
                log::warn!("edit: backwards in pieces failed ({e})");
                if whole_bytes(p, s) <= MAX_PIECE_BYTES { Ok(None) } else { Err(tf("fx_reverse_failed", &[("e", &e)])) }
            }
            r => r,
        }
    }).collect()
}

fn turn_round(ffmpeg: &Path, src: &Path, p: &Probe, s: &Segment, seg: usize, open: bool, work: &Path) -> Result<Option<Back>, String> {
    let (all, last) = pieces(s, &frame_times(ffmpeg, src, s.start, s.end - s.start)?, piece_size(p), open);
    if all.len() < 2 {
        return Ok(None);
    }
    let mut list = String::new();
    for (k, piece) in all.iter().enumerate() {
        let name = format!("back{seg}-{k}.mp4");
        let out = output(
            background_command(ffmpeg)
                .args(["-hide_banner", "-loglevel", "error", "-y", "-filter_threads", "2", "-threads", "2", "-an"])
                .args(["-ss", &format!("{:.6}", piece.start), "-t", &format!("{:.6}", piece.len)])
                .args(input(src))
                // Every picture with the time it has: nothing is rounded to a frame rate.
                .args(["-map", "0:v:0", "-vf", "setpts=PTS-STARTPTS,format=yuv420p,reverse", "-fps_mode", "passthrough", "-enc_time_base", "filter"])
                .args(["-c:v", "libx264", "-preset", "ultrafast", "-qp", "0", "-threads", "2", &name])
                .current_dir(work),
        )?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("ffmpeg").to_string());
        }
        list += &format!("file {name}\nduration {:.6}\n", piece.shown);
    }
    let name = format!("back{seg}.txt");
    std::fs::write(work.join(&name), list).map_err(|e| e.to_string())?;
    Ok(Some(Back { list: name, last }))
}

/// The filter graph. Inputs 0..n are the segments, then one per sticker (looped picture), then
/// one per sound, then one for each of `back` (the pictures of a segment, backwards).
/// Text k is read from "t{k}.txt" and drawn with `font` (both relative to
/// ffmpeg's working folder, so no path needs escaping).
pub(crate) fn graph(p: &Probe, segs: &[Segment], back: &[Option<Back>], effects: &[Effect], font: &str, mix: Option<AudioMix>, mark: Option<&Mark>) -> String {
    let fps = &p.fps;
    let fpsv: f64 = fps.parse().unwrap_or(60.0);
    let mut f = String::new();
    let mut turned = segs.len() + effects.iter().filter(|e| matches!(e, Effect::Sticker { .. } | Effect::Sound { .. })).count();
    for (i, s) in segs.iter().enumerate() {
        let back = back.get(i).and_then(Option::as_ref);
        f += &format!("[{}:v:0]setpts=PTS-STARTPTS,format=yuv420p", if back.is_some() { turned } else { i });
        turned += back.is_some() as usize;
        if let Some((zs, ze, factor, x, y)) = s.zoom {
            // Ramp 0..1 over the first and last `r` seconds of the zoom (smoothstep), in clip time.
            let r = ((ze - zs) / 3.0).clamp(0.01, 0.3);
            let tt = match back {
                Some(b) => format!("({:.4}+({}-on)/{fpsv})", s.start, (b.last * fpsv).round()),
                None => format!("({:.4}+on/{fpsv})", s.start),
            };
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
        if s.reverse && back.is_none() {
            f += ",reverse";
        }
        if (s.speed - 1.0).abs() > 0.001 {
            f += &format!(",setpts=PTS/{:.4}", s.speed);
        }
        f += &format!(",fps={fps},setsar=1[v{i}];");
        if p.audio {
            match mix.filter(|_| p.audio_tracks >= 3) {
                Some(m) => {
                    let tracks: Vec<(usize, f64)> = if p.audio_tracks >= 4 { vec![(1, m.game), (2, m.mic), (3, m.voice)] } else { vec![(1, m.game), (2, m.mic)] };
                    for (t, v) in &tracks {
                        f += &format!("[{i}:a:{t}]asetpts=PTS-STARTPTS,aformat=sample_fmts=fltp:channel_layouts=stereo,volume={v:.3}[m{i}x{t}];");
                    }
                    for (t, _) in &tracks {
                        f += &format!("[m{i}x{t}]");
                    }
                    f += &format!("amix=inputs={}:normalize=0:duration=longest,alimiter=limit=0.98:level=0,\
                                   aformat=sample_fmts=fltp:channel_layouts=stereo", tracks.len());
                }
                None => f += &format!("[{i}:a:0]asetpts=PTS-STARTPTS,aformat=sample_fmts=fltp:channel_layouts=stereo"),
            }
            if s.reverse {
                f += ",areverse";
            }
            if s.speed < 0.999 {
                let sr = p.sample_rate;
                f += &format!(",asetrate={},aresample={sr}", (sr as f64 * s.speed).round() as u32);
            } else if s.speed > 1.001 {
                f += &format!(",atempo={:.4}", s.speed);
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
        f += &format!("concat=n={n}:v=1:a={}[vc]{};", p.audio as u8, if p.audio { "[ac]" } else { "" });
    } else {
        f += "[v0]null[vc];";
        if p.audio {
            f += "[a0]anull[ac];";
        }
    }
    let (w, h) = (p.width as f64, p.height as f64);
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
    if draw.is_empty() {
        f += "[vc]null[vx0];";
    } else {
        f += &format!("[vc]{}[vx0];", draw.join(","));
    }
    // Stickers: looped pictures, faded in and out, laid over the video.
    let mut prev = "[vx0]".to_string();
    let mut input = n;
    for (j, e) in effects.iter().filter(|e| matches!(e, Effect::Sticker { .. })).enumerate() {
        let Effect::Sticker { start, end, x, y, size, .. } = e else { continue };
        let (a, b) = (out_time(segs, *start), out_time(segs, *end));
        let fd = ((b - a) / 3.0).clamp(0.01, 0.2);
        let px = ((h * size).round() as u32 / 2 * 2).max(8);
        f += &format!(
            "[{input}:v]format=rgba,scale=-2:{px},fade=t=in:st={a:.3}:d={fd:.3}:alpha=1,fade=t=out:st={:.3}:d={fd:.3}:alpha=1[st{j}];\
             {prev}[st{j}]overlay=x={:.1}-overlay_w/2:y={:.1}-overlay_h/2:enable='between(t,{a:.3},{b:.3})':shortest=1[vx{}];",
            (b - fd).max(a), w * x, h * y, j + 1
        );
        prev = format!("[vx{}]", j + 1);
        input += 1;
    }
    match mark {
        Some(m) => f += &m.filter(&prev, "[vout]", p.width, p.height, font, "e"),
        None => f += &format!("{prev}null[vout]"),
    }
    // Sound effects mixed over the clip's sound (or over silence if it has none).
    let sounds: Vec<(f64, f64)> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::Sound { at, volume, .. } => Some((out_time(segs, *at), *volume)),
            _ => None,
        })
        .collect();
    if p.audio || !sounds.is_empty() {
        f += ";";
        if !p.audio {
            f += &format!("anullsrc=r=48000:cl=stereo,atrim=duration={:.3}[ac];", out_time(segs, p.duration));
        }
        if sounds.is_empty() {
            f += "[ac]anull[aout]";
        } else {
            for (j, (at, vol)) in sounds.iter().enumerate() {
                f += &format!(
                    "[{}:a]aformat=sample_fmts=fltp:channel_layouts=stereo:sample_rates=48000,volume={vol:.3},adelay={}:all=1[x{j}];",
                    input + j,
                    (at * 1000.0).round() as u64
                );
            }
            f += "[ac]aresample=48000";
            f += "[acr];[acr]";
            for j in 0..sounds.len() {
                f += &format!("[x{j}]");
            }
            f += &format!("amix=inputs={}:duration=first:normalize=0,alimiter=limit=0.98:level=0[aout]", sounds.len() + 1);
        }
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

/// Render `src` with `effects` to `dst`. `video_args`: encoder settings; `mix`: own levels for the
/// audio tracks (only clips with separate tracks); `mark`: watermark; `assets`: folder with the
/// "stickers" and "sfx" folders.
#[allow(clippy::too_many_arguments)]
pub fn render(ffmpeg: &Path, video_args: &[String], src: &Path, dst: &Path, effects: &[Effect], mix: Option<AudioMix>,
              mark: Option<&Mark>, assets: &Path) -> Result<(), String> {
    render_as(ffmpeg, video_args, src, dst, effects, mix, mark, assets, true)
}

/// `in_pieces`: see `backwards` (without it, what plays backwards is in memory as a whole).
#[allow(clippy::too_many_arguments)]
fn render_as(ffmpeg: &Path, video_args: &[String], src: &Path, dst: &Path, effects: &[Effect], mix: Option<AudioMix>,
             mark: Option<&Mark>, assets: &Path, in_pieces: bool) -> Result<(), String> {
    check_count(effects)?;
    let p = probe(ffmpeg, src)?;
    let effects = sanitize(effects, p.duration);
    let mix = mix.and_then(AudioMix::clean).filter(|_| p.audio_tracks >= 3);
    if effects.is_empty() && mix.is_none() {
        return Err(t("fx_none").into());
    }
    let segs = segments(&effects, p.duration);
    let dir = Work::new("Edit")?;
    let work = dir.0.as_path();
    // (Turning round what plays backwards may take minutes: the name of the result is taken before, so another
    // edit of the same clip meanwhile gets another one.)
    finish(dst, |dst| {
        let back = if in_pieces { backwards(ffmpeg, src, &p, &segs, work)? } else { Vec::new() };
        let font = copy_font(work);
        if let Some(m) = mark {
            m.prepare(work)?;
        }
        let mut k = 0;
        for e in &effects {
            if let Effect::Text { text, .. } = e {
                std::fs::write(work.join(format!("t{k}.txt")), text.as_bytes()).map_err(|e| e.to_string())?;
                k += 1;
            }
        }
        let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y"].map(String::from).to_vec();
        let threads = decoder_args(segs.len());
        for (i, s) in segs.iter().enumerate() {
            args.extend(threads.iter().cloned());
            args.extend(seek_args(s, i + 1 == segs.len()));
            args.extend(input(src));
        }
        for (j, e) in effects.iter().filter(|e| matches!(e, Effect::Sticker { .. })).enumerate() {
            let Effect::Sticker { image, .. } = e else { continue };
            let from = assets.join("stickers").join(image);
            std::fs::copy(&from, work.join(format!("s{j}.png"))).map_err(|_| t("file_missing").to_string())?;
            args.extend(["-loop".into(), "1".into(), "-framerate".into(), p.fps.clone()]);
            args.extend(input(Path::new(&format!("s{j}.png"))));
        }
        for (j, e) in effects.iter().filter(|e| matches!(e, Effect::Sound { .. })).enumerate() {
            let Effect::Sound { sound, .. } = e else { continue };
            let from = sound_file(ffmpeg, assets, sound)?;
            let ext = from.extension().map(|x| x.to_string_lossy().into_owned()).unwrap_or_else(|| "wav".into());
            std::fs::copy(&from, work.join(format!("x{j}.{ext}"))).map_err(|e| e.to_string())?;
            args.extend(input(Path::new(&format!("x{j}.{ext}"))));
        }
        for b in back.iter().flatten() {
            args.extend(["-threads", "2", "-protocol_whitelist", "file", "-format_whitelist", "concat,mov", "-f", "concat", "-i", &b.list].map(String::from));
        }
        let has_audio = p.audio || effects.iter().any(|e| matches!(e, Effect::Sound { .. }));
        args.extend(graph_args(work, &graph(&p, &segs, &back, &effects, &font, mix, mark))?);
        args.extend(["-map".into(), "[vout]".into()]);
        if has_audio {
            args.extend(["-map".into(), "[aout]".into(), "-c:a".into(), "aac".into(), "-b:a".into(), "192k".into()]);
        }
        args.extend(video_args.iter().cloned());
        args.extend(["-movflags".into(), "+faststart".into(), dst.to_string_lossy().into_owned()]);
        // (Up to two quotes and a space go with each of them.)
        if args.iter().map(|a| a.encode_utf16().count() + 3).sum::<usize>() > MAX_COMMAND {
            return Err(t("fx_too_long").into());
        }
        let out = output(background_command(ffmpeg).args(crate::exports::calm(&args)).current_dir(work))?;
        if out.status.success() {
            Ok(())
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            log::warn!("edit render failed: {err}");
            Err(err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("ffmpeg").to_string())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::{hidden_command, stoppable};
    use std::sync::atomic::AtomicBool;

    fn slow(a: f64, b: f64, s: f64) -> Effect {
        Effect::Slow { start: a, end: b, speed: s, ramp: false }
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
              Effect::Zoom { start: 1.0, end: 2.0, factor: f64::NAN, x: 0.5, y: 0.5 },
              Effect::Reverse { start: 0.0, end: 30.0 },
              Effect::Sticker { start: 0.0, end: 1.0, image: "..\\evil.png".into(), x: 0.5, y: 0.5, size: 0.3 },
              Effect::Sound { at: 2.0, sound: "airhorn".into(), volume: 9.0 },
              Effect::Sound { at: 2.0, sound: "file:../x.wav".into(), volume: 1.0 },
              Effect::Sound { at: 99.0, sound: "hit".into(), volume: 1.0 }],
            6.0,
        );
        assert_eq!(e, vec![slow(0.0, 2.0, 0.25), text(4.0, 6.0, "Hi"), Effect::Reverse { start: 0.0, end: 6.0 },
                           Effect::Sound { at: 2.0, sound: "airhorn".into(), volume: 2.0 }]);
        // Faster up to 4x.
        assert_eq!(sanitize(&[slow(0.0, 1.0, 9.0)], 6.0), vec![slow(0.0, 1.0, 4.0)]);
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
        // Faster and backwards.
        let segs = segments(&[slow(0.0, 2.0, 2.0), Effect::Reverse { start: 4.0, end: 5.0 }], 6.0);
        assert_eq!(segs.iter().map(|s| (s.start, s.end, s.speed, s.reverse)).collect::<Vec<_>>(),
                   vec![(0.0, 2.0, 2.0, false), (2.0, 4.0, 1.0, false), (4.0, 5.0, 1.0, true), (5.0, 6.0, 1.0, false)]);
        assert_eq!(out_time(&segs, 6.0), 5.0);
    }

    #[test]
    fn ramps_step_in_and_out() {
        let segs = segments(&[Effect::Slow { start: 1.0, end: 5.0, speed: 0.5, ramp: true }], 6.0);
        let speeds: Vec<f64> = segs.iter().map(|s| (s.speed * 100.0).round() / 100.0).collect();
        assert_eq!(speeds, vec![1.0, 0.9, 0.8, 0.7, 0.6, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0]);
        // Ramps make the stretch shorter than a hard 0.5x but longer than none.
        let d = out_time(&segs, 6.0);
        assert!(d > 6.0 + 3.0 && d < 6.0 + 4.0, "{d}");
    }

    /// Game, microphone and voice chat with their own levels (skipped if ffmpeg is not installed).
    #[test]
    fn mixes_separate_tracks() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-mix-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("tracks.mp4");
        // Like a recording with separate tracks: 0 = mix, 1 = game, 2 = microphone, 3 = voice chat.
        let ok = hidden_command(&ff)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=4",
                   "-f", "lavfi", "-i", "sine=f=660:r=48000:d=4", "-f", "lavfi", "-i", "sine=f=440:r=48000:d=4",
                   "-f", "lavfi", "-i", "sine=f=880:r=48000:d=4", "-f", "lavfi", "-i", "sine=f=550:r=48000:d=4",
                   "-map", "0:v", "-map", "1:a", "-map", "2:a", "-map", "3:a", "-map", "4:a",
                   "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac"])
            .arg(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        assert_eq!(probe(&ff, &src).unwrap().audio_tracks, 4);
        let args: Vec<String> = ["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"].map(String::from).to_vec();
        let mean = |p: &Path| -> f64 {
            let out = hidden_command(&ff).args(["-hide_banner", "-i"]).arg(p).args(["-af", "volumedetect", "-f", "null", "-"])
                .output().unwrap();
            let text = String::from_utf8_lossy(&out.stderr).to_string();
            let re = regex::Regex::new(r"mean_volume: (-?[\d.]+) dB").unwrap();
            re.captures(&text).map(|c| c[1].parse().unwrap()).unwrap_or(-200.0)
        };
        let m = |game, mic, voice| Some(AudioMix { game, mic, voice });
        // Nothing to do: all levels unchanged and no effects.
        assert!(render(&ff, &args, &src, &dir.join("same.mp4"), &[], m(1.0, 1.0, 1.0), None, &dir).is_err());
        let quiet = dir.join("quiet.mp4");
        render(&ff, &args, &src, &quiet, &[], m(0.0, 0.0, 0.0), None, &dir).unwrap();
        let voice_only = dir.join("voice.mp4");
        render(&ff, &args, &src, &voice_only, &[], m(0.0, 0.0, 1.0), None, &dir).unwrap();
        let loud = dir.join("loud.mp4");
        render(&ff, &args, &src, &loud, &[slow(1.0, 2.0, 0.5)], m(1.0, 2.0, 1.0), None, &dir).unwrap();
        let (q, v, l) = (mean(&quiet), mean(&voice_only), mean(&loud));
        assert!(q < -80.0 && v > -40.0 && l > -30.0, "quiet {q} dB, voice {v} dB, loud {l} dB");
        assert!((probe(&ff, &loud).unwrap().duration - 5.0).abs() < 0.15);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Real render with ffmpeg (skipped if ffmpeg is not installed).
    #[test]
    fn renders_all_effects() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-edit-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("stickers")).unwrap();
        let src = dir.join("src.mp4");
        let ok = hidden_command(&ff)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=60:d=6", "-f", "lavfi", "-i",
                   "sine=f=440:r=48000:d=6", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac"])
            .arg(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        // A sticker: red square with a transparent border.
        assert!(hidden_command(&ff).args(["-v", "error", "-y", "-f", "lavfi", "-i", "color=c=red@1:s=200x200,format=rgba,pad=240:240:20:20:color=black@0",
                                         "-frames:v", "1"]).arg(dir.join("stickers").join("fire.png")).status().unwrap().success());
        let sticker = Effect::Sticker { start: 1.0, end: 3.0, image: "fire.png".into(), x: 0.25, y: 0.25, size: 0.3 };
        let args: Vec<String> = ["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"].map(String::from).to_vec();
        for (name, effects, want) in [
            ("all.mp4", vec![slow(1.0, 2.0, 0.5), zoom(3.0, 5.0), text(0.5, 4.0, "Ace! Äöü ß\n'quote' %{n} : , ;")], 7.0),
            ("text.mp4", vec![text(0.0, 6.0, "Nur Text")], 6.0),
            ("zoom.mp4", vec![zoom(0.0, 6.0)], 6.0),
            ("slow.mp4", vec![slow(4.0, 6.0, 0.25)], 12.0),
            ("fast.mp4", vec![slow(0.0, 4.0, 2.0)], 4.0),
            ("reverse.mp4", vec![Effect::Reverse { start: 1.0, end: 3.0 }], 6.0),
            ("extras.mp4", vec![Effect::Slow { start: 1.0, end: 5.0, speed: 0.5, ramp: true }, sticker.clone(),
                                Effect::Sound { at: 0.5, sound: "airhorn".into(), volume: 1.0 },
                                Effect::Sound { at: 2.0, sound: "hit".into(), volume: 0.8 }], 0.0),
        ] {
            let dst = dir.join(name);
            render(&ff, &args, &src, &dst, &effects, None, None, &dir).unwrap_or_else(|e| panic!("{name}: {e}"));
            let p = probe(&ff, &dst).unwrap();
            let want = if want == 0.0 { out_time(&segments(&effects, 6.0), 6.0) } else { want };
            assert!((p.duration - want).abs() < 0.15, "{name}: {} s, want {want}", p.duration);
            assert!(p.audio && p.width == 1280 && p.height == 720, "{name}");
        }
        // The sticker is in the picture (red at its place) while it shows, not before.
        let frame = |t: f64| hidden_command(&ff).args(["-v", "error", "-ss", &t.to_string(), "-i"]).arg(dir.join("extras.mp4"))
            .args(["-frames:v", "1", "-vf", "crop=2:2:320:180", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"]).output().unwrap().stdout;
        let during = out_time(&segments(&[Effect::Slow { start: 1.0, end: 5.0, speed: 0.5, ramp: true }], 6.0), 2.0);
        let (on, off) = (frame(during), frame(0.2));
        assert!(on[0] > 200 && on[1] < 60 && on[2] < 60, "sticker pixel {on:?}");
        assert!(!(off[0] > 200 && off[1] < 60 && off[2] < 60), "no sticker yet {off:?}");
        // Built-in sounds all render.
        for s in SOUNDS {
            let p = sound_file(&ff, &dir, s).unwrap();
            assert!(crate::media::probe_duration(&ff, &p).unwrap() > 0.1, "{s}");
        }
        // Effects together with a watermark.
        let mark = Mark { kind: crate::watermark::Kind::Text("Player".into()), pos: "tl".into() };
        let dst = dir.join("mark.mp4");
        render(&ff, &args, &src, &dst, &[slow(1.0, 2.0, 0.5), text(0.0, 3.0, "Hi"), sticker], None, Some(&mark), &dir).unwrap();
        assert!((probe(&ff, &dst).unwrap().duration - 7.0).abs() < 0.15);
        // CLIPTOOL_KEEP_TEST=1 keeps the videos for a look.
        if std::env::var_os("CLIPTOOL_KEEP_TEST").is_some() {
            println!("test videos in {}", dir.display());
        } else {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Every picture (time and checksum) and the sound (checksum) of a video.
    fn content(ff: &Path, p: &Path) -> (Vec<String>, String) {
        let run = |a: &[&str]| String::from_utf8_lossy(&hidden_command(ff).args(["-v", "error", "-i"]).arg(p).args(a).output().unwrap().stdout).to_string();
        let frames = run(&["-map", "0:v", "-f", "framemd5", "-"]).lines().filter(|l| !l.starts_with('#')).map(String::from).collect();
        (frames, run(&["-map", "0:a?", "-f", "md5", "-"]))
    }

    /// A test clip with B-frames, a keyframe every 2 s and a picture that is never the same twice.
    fn clip(ff: &Path, p: &Path, fps: &str, secs: &str, extra: &[&str]) {
        assert!(hidden_command(ff)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", &format!("testsrc2=s=320x180:r={fps}:d={secs}"), "-f", "lavfi", "-i",
                   &format!("aevalsrc='0.5*sin(2*PI*(200+60*t)*t)':s=48000:d={secs}"), "-c:v", "libx264", "-preset", "veryfast", "-force_key_frames",
                   "expr:gte(t,n_forced*2)", "-pix_fmt", "yuv420p", "-c:a", "aac"])
            .args(extra).arg(p).status().unwrap().success());
    }

    #[test]
    fn pieces_take_every_picture_once() {
        let seg = |start, end| Segment { start, end, speed: 1.0, reverse: true, zoom: None };
        // 60 pictures per second, the first one 5 ms after the start of the stretch; some before and after it.
        let times: Vec<f64> = (-30..330).map(|i| 0.005 + i as f64 / 60.0).collect();
        let (all, last) = pieces(&seg(1.0, 5.0), &times, 50, false);
        assert_eq!(all.len(), 5);
        assert!((last - 239.0 / 60.0).abs() < 1e-9, "{last}");
        assert!(all.windows(2).all(|w| w[0].start > w[1].start), "the last one first: {all:?}");
        assert_eq!(all[4].start, 1.0);
        let mut seen = Vec::new();
        for p in &all {
            let first = times.iter().position(|t| 1.0 + t >= p.start - 1e-9).unwrap();
            let taken = times[first..].iter().take_while(|t| **t - times[first] < p.len).count();
            assert_eq!(taken, 48, "{p:?}");
            assert!((p.shown - 0.8).abs() < 1e-9, "{p:?}");
            seen.extend(first..first + taken);
        }
        seen.sort();
        assert_eq!(seen, (30..270).collect::<Vec<_>>());
        // To the end of the clip: all there is, however long that is said to be.
        let (all, last) = pieces(&seg(1.0, 3.0), &times, 50, true);
        assert!((last - 329.0 / 60.0).abs() < 1e-9 && all[0].len > 0.8, "{all:?}");
        // Nothing known about the pictures; none there.
        assert!(pieces(&seg(1.0, 5.0), &[], 50, false).0.is_empty());
        assert!(pieces(&seg(1.0, 5.0), &times[..20], 50, false).0.is_empty());
        // Half a second, less of large pictures.
        let video = |width, height, fps: &str| Probe { duration: 9.0, width, height, audio: true, audio_tracks: 1, fps: fps.into(), sample_rate: 48000,
                                                       codec: "h264".into() };
        assert_eq!(piece_size(&video(1920, 1080, "60")), 30);
        assert_eq!(piece_size(&video(2560, 1440, "144")), 46);
        assert_eq!(piece_size(&video(3840, 2160, "60")), 20);
        assert_eq!(piece_size(&video(15360, 8640, "60")), 4);
        assert_eq!(piece_size(&video(0, 0, "x")), 30);
    }

    /// Every segment's input ends to the ms where the next one starts (no picture or sound lost or there twice),
    /// and one that plays backwards takes as long a stretch as forwards.
    #[test]
    fn segments_meet_to_the_ms() {
        let seg = |start, end| Segment { start, end, speed: 1.0, reverse: false, zoom: None };
        let borders = [0.0, 1.2344, 2.3456, 3.0005, 4.99951, 5.1116, 6.0];
        let segs: Vec<Segment> = borders.windows(2).map(|w| seg(w[0], w[1])).collect();
        let ms = |args: &[String], flag: &str| {
            args.iter().position(|a| a == flag).map(|i| (args[i + 1].parse::<f64>().unwrap() * 1000.0).round() as i64)
        };
        let mut at = 0;
        for (i, s) in segs.iter().enumerate() {
            let args = seek_args(s, i + 1 == segs.len());
            assert_eq!(ms(&args, "-ss").unwrap_or(0), at, "segment {i} starts where the one before ends: {args:?}");
            match ms(&args, "-t") {
                Some(t) => at += t,
                None => assert_eq!(i + 1, segs.len(), "only the last one goes to the end"),
            }
        }
        assert_eq!(at, 5112);
        // 1.234 to 2.346: a picture 1.1115 s after the first one is in it (rounded by itself, the length would be 1.111).
        let (_, last) = pieces(&Segment { reverse: true, ..seg(1.2344, 2.3456) }, &[0.0, 0.5, 1.1115, 1.5], 50, false);
        assert!((last - 1.1115).abs() < 1e-9, "{last}");
    }

    /// Backwards in pieces gives the same pictures, times and sound as all at once, also with odd times and
    /// frame rates, zoom, other speeds and at the end of the clip. Skipped without ffmpeg.
    #[test]
    fn backwards_in_pieces_is_the_same() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-back-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let args: Vec<String> = ["-c:v", "libx264", "-preset", "ultrafast", "-qp", "0", "-pix_fmt", "yuv420p"].map(String::from).to_vec();
        let back = |start, end| Effect::Reverse { start, end };
        for (fps, extra, which) in [
            ("60", &[][..], 0..4),
            ("60000/1001", &["-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709", "-color_range", "tv"], 1..3),
            ("144", &["-bf", "3"], 1..2),
            ("30", &["-bf", "0", "-output_ts_offset", "0.4", "-pix_fmt", "yuv420p10le"], 1..3),
            ("60", &["-c:v", "libsvtav1", "-preset", "12", "-svtav1-params", "lp=2"], 1..2),
        ] {
            let src = dir.join("src.mp4");
            let _ = std::fs::remove_file(&src);
            clip(&ff, &src, fps, "5.3", extra);
            for (i, effects) in [
                vec![back(1.0, 4.5)],
                vec![back(1.234, 4.177), zoom(2.0, 5.0)],
                vec![back(0.0, 2.2), back(3.013, 5.3), zoom(2.5, 5.3), text(1.0, 4.0, "Hi")],
                vec![back(0.517, 3.0), Effect::Slow { start: 1.5, end: 4.0, speed: 0.5, ramp: true }],
            ].into_iter().enumerate().filter(|e| which.contains(&e.0)) {
                let p = probe(&ff, &src).unwrap();
                let segs = segments(&sanitize(&effects, p.duration), p.duration);
                let work = Work::new("back-test").unwrap();
                let back = backwards(&ff, &src, &p, &segs, &work.0).unwrap();
                assert!(back.iter().zip(&segs).all(|(b, s)| b.is_some() == (s.reverse && s.end - s.start > 0.55)), "{fps} {i}: {back:?}");
                let (old, new) = (dir.join("old.mp4"), dir.join("new.mp4"));
                render_as(&ff, &args, &src, &old, &effects, None, None, &dir, false).unwrap();
                render(&ff, &args, &src, &new, &effects, None, None, &dir).unwrap();
                let (a, b) = (content(&ff, &old), content(&ff, &new));
                assert_eq!(a.0.len(), b.0.len(), "{fps} {i}: pictures");
                for (x, y) in a.0.iter().zip(&b.0) {
                    assert_eq!(x, y, "{fps} {i}");
                }
                assert!(!a.1.is_empty() && a.1 == b.1, "{fps} {i}: sound");
                std::fs::remove_file(old).unwrap();
                std::fs::remove_file(new).unwrap();
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// When turning round in pieces fails (here: there is no folder for them), what plays backwards is turned round in
    /// memory as a whole only if that takes little of it; else the edit fails and says why. Skipped without ffmpeg.
    #[test]
    fn backwards_in_memory_only_when_small() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = Work::new("back-fail-test").unwrap();
        let src = dir.0.join("src.mp4");
        clip(&ff, &src, "30", "6", &[]);
        let segs = segments(&[Effect::Reverse { start: 1.0, end: 5.0 }], 6.0);
        let gone = dir.0.join("missing");
        // 4 s of 320 x 180: some 10 MB.
        let p = probe(&ff, &src).unwrap();
        assert!(whole_bytes(&p, &segs[1]) < 20e6);
        assert_eq!(backwards(&ff, &src, &p, &segs, &gone), Ok(vec![None, None, None]));
        // The same in 4K: 1.5 GB.
        let big = Probe { width: 3840, height: 2160, ..p };
        assert!(backwards(&ff, &src, &big, &segs, &gone).is_err());
        static STOP: AtomicBool = AtomicBool::new(true);
        assert_eq!(stoppable(&STOP, || backwards(&ff, &src, &big, &segs, &gone)), Err(STOPPED.to_string()));
    }

    #[test]
    fn says_when_there_are_too_many() {
        let many = |n: usize, e: Effect| vec![e; n];
        let sticker = Effect::Sticker { start: 0.0, end: 1.0, image: "a.png".into(), x: 0.5, y: 0.5, size: 0.3 };
        let sound = Effect::Sound { at: 1.0, sound: "hit".into(), volume: 1.0 };
        for (n, e) in [(MAX_EFFECTS, zoom(0.0, 1.0)), (MAX_TEXTS, text(0.0, 1.0, "x")), (MAX_STICKERS, sticker), (MAX_SOUNDS, sound)] {
            assert_eq!(check_count(&many(n, e.clone())), Ok(()), "{e:?}");
            assert!(check_count(&many(n + 1, e.clone())).is_err(), "{e:?}");
        }
        // Texts do not count towards the effects, and none of them is left out.
        let mut all = many(200, text(0.0, 1.0, "x"));
        all.extend(many(MAX_EFFECTS, zoom(0.0, 1.0)));
        assert_eq!(check_count(&all), Ok(()));
        assert_eq!(sanitize(&all, 5.0).len(), 200 + MAX_EFFECTS);
        // Allowed, but more pieces than fit into a command: said in our own words, and nothing is left behind.
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-long-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.mp4");
        assert!(hidden_command(&ff).args(["-v", "error", "-y", "-f", "lavfi", "-i", "color=c=black:s=64x36:r=5:d=120", "-c:v", "libx264",
                                         "-preset", "ultrafast", "-pix_fmt", "yuv420p"]).arg(&src).status().unwrap().success());
        let ramps: Vec<Effect> = (0..MAX_EFFECTS).map(|i| Effect::Slow { start: i as f64 * 2.0, end: i as f64 * 2.0 + 1.5, speed: 0.5, ramp: true }).collect();
        let args = ["-c:v".to_string(), "libx264".to_string()];
        assert_eq!(render(&ff, &args, &src, &dir.join("out.mp4"), &ramps, None, None, &dir), Err(t("fx_too_long").to_string()));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// As many subtitles as a long clip has (their filter graph alone is too long for a command), all of them drawn.
    /// Nothing but the result stays behind. Skipped without ffmpeg.
    #[test]
    fn renders_many_texts() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-texts-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.mp4");
        assert!(hidden_command(&ff).args(["-v", "error", "-y", "-f", "lavfi", "-i", "color=c=black:s=160x90:r=10:d=40", "-c:v", "libx264",
                                         "-preset", "ultrafast", "-pix_fmt", "yuv420p"]).arg(&src).status().unwrap().success());
        let texts: Vec<Effect> = (0..200).map(|k| text(k as f64 * 0.2, k as f64 * 0.2 + 0.2, &format!("MMM {k}"))).collect();
        let p = probe(&ff, &src).unwrap();
        let g = graph(&p, &segments(&texts, p.duration), &[], &texts, "fontfile=font.ttf", None, None);
        assert!(g.len() > 40_000, "{}", g.len());
        let args: Vec<String> = ["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"].map(String::from).to_vec();
        let dst = dir.join("out.mp4");
        render(&ff, &args, &src, &dst, &texts, None, None, &dir).unwrap();
        // Text (bright) at the bottom in the middle of every one, in its second picture (it fades in).
        let out = hidden_command(&ff).args(["-v", "error", "-i"]).arg(&dst)
            .args(["-vf", "crop=100:20:30:68,format=gray", "-f", "rawvideo", "-"]).output().unwrap().stdout;
        let frames: Vec<&[u8]> = out.chunks_exact(2000).collect();
        assert_eq!(frames.len(), 400);
        let bare = frames.iter().skip(1).step_by(2).filter(|f| f.iter().filter(|v| **v > 120).count() < 20).count();
        assert_eq!(bare, 0, "pictures without text");
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["out.mp4", "src.mp4"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Told to stop: exactly that comes back, and no file stays behind.
    #[test]
    fn stops() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        static STOP: AtomicBool = AtomicBool::new(false);
        let dir = std::env::temp_dir().join(format!("cliptool-edit-stop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.mp4");
        clip(&ff, &src, "30", "6", &[]);
        let effects = [slow(0.0, 6.0, 0.25), Effect::Reverse { start: 1.0, end: 5.0 }];
        // Slow enough to be stopped in the middle.
        let args: Vec<String> = ["-c:v", "libx264", "-preset", "placebo", "-threads", "1"].map(String::from).to_vec();
        let t = std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(900));
            STOP.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let r = stoppable(&STOP, || render(&ff, &args, &src, &dir.join("out.mp4"), &effects, None, None, &dir));
        t.join().unwrap();
        assert_eq!(r, Err("stopped".to_string()));
        let left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left, ["src.mp4"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

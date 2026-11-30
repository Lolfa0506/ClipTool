//! Effects on a finished clip: speed (slow motion, faster, with ramps), backwards, zoom, text,
//! stickers and sound effects, plus own levels for the audio tracks.
//!
//! Everything is rendered in one ffmpeg run. The clip is cut into segments at the borders of
//! the speed, backwards and zoom effects; every segment is its own seeked input (so nothing is
//! buffered in memory), gets its zoom, speed and direction, and the segments are joined again.
//! Texts and stickers are drawn on the joined video, sound effects mixed into its sound, all at
//! the times they end up at after the speed changes.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::exports::{probe, Probe};
use crate::i18n::t;
use crate::util::{hidden_command, input};
use crate::watermark::Mark;

pub const MAX_EFFECTS: usize = 60;
const MAX_TEXT: usize = 300;
const MAX_STICKERS: usize = 12;
const MAX_SOUNDS: usize = 24;
/// Longest stretch that plays backwards (ffmpeg keeps it in memory).
const MAX_REVERSE: f64 = 10.0;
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

/// Valid effects only, clamped to the clip: ranges inside [0, dur], sane factors, short texts.
pub fn sanitize(effects: &[Effect], dur: f64) -> Vec<Effect> {
    let mut out = Vec::new();
    let (mut stickers, mut sounds) = (0, 0);
    for e in effects.iter().take(MAX_EFFECTS) {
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
    let ok = hidden_command(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", &src, "-ac", "2", "-c:a", "pcm_s16le"])
        .arg(out)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok { Ok(()) } else { Err(format!("sound {name} failed")) }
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
        builtin_sound(ffmpeg, sound, &p)?;
    }
    Ok(p)
}

/// The filter graph. Inputs 0..n are the segments, then one per sticker (looped picture), then
/// one per sound. Text k is read from "t{k}.txt" and drawn with `font` (both relative to
/// ffmpeg's working folder, so no path needs escaping).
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
        if s.reverse {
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
        let has_audio = p.audio || effects.iter().any(|e| matches!(e, Effect::Sound { .. }));
        args.extend(["-filter_complex".into(), graph(&p, &segs, &effects, &font, mix, mark), "-map".into(), "[vout]".into()]);
        if has_audio {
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
}

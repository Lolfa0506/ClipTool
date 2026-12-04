//! Beats of a music file, so montages can cut and zoom on the beat.
//!
//! The music is decoded to mono 22050 Hz. An onset envelope (how much louder a few frequency
//! bands get in each 10 ms step) gives the tempo by autocorrelation. The beats are then tracked
//! by dynamic programming (Ellis 2007): strong onsets, each about one beat after the last.

// Nothing in the app calls this module yet.
#![allow(dead_code)]

use std::f64::consts::PI;
use std::path::Path;

use crate::exports::output;
use crate::util::background_command;

/// Sample rate the music is decoded to.
const RATE: u32 = 22050;
/// Shorter music is not analysed (seconds).
const MIN_SECS: f64 = 3.0;
/// Tempo range searched (BPM).
const MIN_BPM: f64 = 70.0;
const MAX_BPM: f64 = 180.0;
/// Tempos in this range are preferred (typical montage music).
const PREF_LO: f64 = 90.0;
const PREF_HI: f64 = 160.0;
/// Band edges (Hz) of the onset envelope. The lowest two bands hold the kick drum.
const BANDS: [f64; 7] = [30.0, 150.0, 400.0, 1000.0, 2500.0, 6000.0, 11000.0];
/// Log compression: ln(1 + GAMMA * level).
const GAMMA: f64 = 100.0;
/// No band ever rises more than this (nats): no onsets at all, e.g. a steady tone.
const FLAT: f64 = 0.02;
/// How strictly the beat tracker keeps the tempo.
const TIGHTNESS: f64 = 100.0;
/// Longest lag of the autocorrelation (seconds).
const MAX_LAG: f64 = 6.0;
/// Shift from the onset frame to the hit (seconds), measured on click tracks.
const LATENCY: f64 = -0.012;
/// Below this confidence `cut_points` spaces the cuts evenly.
pub const MIN_CONFIDENCE: f32 = 0.3;

#[derive(Clone, Debug, PartialEq)]
pub struct Beats {
    pub bpm: f64,
    /// Beat times in seconds from the start of the file.
    pub beats: Vec<f64>,
    /// Every 4th beat at the most likely bar start (subset of `beats`).
    pub downbeats: Vec<f64>,
    /// Onset strength at each beat, 0..1 (for zooms on strong beats).
    pub strength: Vec<f32>,
    /// 0..1, how clearly the music has a steady beat.
    pub confidence: f32,
}

impl Beats {
    /// No beat found (bpm 0, no beats).
    fn none() -> Beats {
        Beats { bpm: 0.0, beats: Vec::new(), downbeats: Vec::new(), strength: Vec::new(), confidence: 0.0 }
    }
}

/// Decode `audio` (mp3/m4a/aac/wav/ogg/opus/flac) with ffmpeg to mono f32 (e.g. 22050 Hz) and analyse it.
pub fn analyze(ffmpeg: &Path, audio: &Path) -> Result<Beats, String> {
    analyze_first(ffmpeg, audio, f64::INFINITY)
}

/// `analyze` on the first `secs` seconds of `audio` only: all of a long file would be in memory at once
/// (some 300 MB an hour, twice while it is read).
pub fn analyze_first(ffmpeg: &Path, audio: &Path, secs: f64) -> Result<Beats, String> {
    let mut cmd = background_command(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error"]).args(crate::util::input(audio));
    if secs.is_finite() {
        cmd.args(["-t", &format!("{:.3}", secs.max(MIN_SECS))]);
    }
    let out = output(cmd.args(["-map", "0:a:0", "-vn", "-ac", "1", "-ar", &RATE.to_string(), "-f", "f32le", "-"]))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        log::warn!("beats: ffmpeg failed on {}: {}", audio.display(), err.trim());
        return Err(crate::i18n::t("music_invalid").into());
    }
    let bytes = out.stdout;
    let samples: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    drop(bytes);
    analyze_samples(&samples, RATE).ok_or_else(|| crate::i18n::t("music_invalid").to_string())
}

/// Same on samples already decoded (for tests). None if shorter than 3 s.
/// With no steady beat the confidence is low and the beats are guesses (or empty, bpm 0).
pub fn analyze_samples(samples: &[f32], rate: u32) -> Option<Beats> {
    if rate < 4000 || (samples.len() as f64) < rate as f64 * MIN_SECS {
        return None;
    }
    let (raw, raw_low, hop) = onsets(samples, rate);
    let fps = rate as f64 / hop as f64;
    if raw.iter().all(|&v| v < FLAT) {
        return Some(Beats::none());
    }
    let Some(env) = normalize(&detrend(&raw, fps)) else { return Some(Beats::none()) };
    let low = normalize(&detrend(&raw_low, fps)).unwrap_or_else(|| vec![0.0; env.len()]);

    // Smoothed (20 ms) so fast ripples (two close tones beating) do not look like a tempo.
    let acf = autocorr(&smooth(&env, 0.02 * fps), ((MAX_LAG * fps) as usize).min(env.len() * 2 / 3));
    let Some((period, strength_at_period)) = tempo(&acf, fps) else { return Some(Beats::none()) };
    let frames = track(&smooth(&env, period / 32.0), period);
    if frames.is_empty() {
        return Some(Beats::none());
    }

    // Onset strength near each beat.
    let near = |e: &[f64], f: usize| e[f.saturating_sub(2)..(f + 3).min(e.len())].iter().cloned().fold(0.0, f64::max);
    let raw_strength: Vec<f64> = frames.iter().map(|&f| near(&env, f)).collect();
    let mut sorted = raw_strength.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let top = sorted[((sorted.len() - 1) as f64 * 0.95) as usize];
    let strength: Vec<f32> =
        raw_strength.iter().map(|&s| if top > 0.0 { (s / top).min(1.0) as f32 } else { 0.0 }).collect();

    // Bar start: the phase whose beats are loudest, the low bands (kick drum) counted twice.
    let mut phase_score = [0.0f64; 4];
    let mut phase_count = [0usize; 4];
    for (i, &f) in frames.iter().enumerate() {
        phase_score[i % 4] += raw_strength[i] + near(&low, f);
        phase_count[i % 4] += 1;
    }
    let mean = |p: usize| if phase_count[p] > 0 { phase_score[p] / phase_count[p] as f64 } else { 0.0 };
    let phase = (0..4).fold(0, |best, p| if mean(p) > mean(best) + 1e-9 { p } else { best });

    let to_time = |f: usize| ((f as f64 - 0.5) * hop as f64 / rate as f64 + LATENCY).max(0.0);
    let beats: Vec<f64> = frames.iter().map(|&f| to_time(f)).collect();
    let downbeats = beats.iter().skip(phase).step_by(4).copied().collect();
    Some(Beats {
        bpm: 60.0 * fps / period,
        beats,
        downbeats,
        strength,
        confidence: confidence(strength_at_period),
    })
}

/// Cut times for a montage: starting after `from` seconds, `count` cut times on beats (prefer
/// downbeats, then strong beats) so that every piece between cuts lasts between `min_len` and
/// `max_len` seconds. Returns the times (ascending). Falls back to evenly spaced times if the
/// music has no clear beat (confidence low).
///
/// The first piece runs from `from` to the first cut. Half beats are used only when the
/// lengths leave no other choice; if even that fails (or the music ends) the cuts are evenly
/// spaced too.
pub fn cut_points(beats: &Beats, from: f64, min_len: f64, max_len: f64, count: usize) -> Vec<f64> {
    const EPS: f64 = 1e-9;
    if count == 0 {
        return Vec::new();
    }
    let lo = min_len.max(0.05);
    let hi = max_len.max(lo);
    let even: Vec<f64> = (1..=count).map(|i| from + i as f64 * (lo + hi) / 2.0).collect();
    if beats.confidence < MIN_CONFIDENCE || beats.beats.len() < 2 {
        return even;
    }

    // Candidates with a score: downbeat > middle of the bar > other beats. A half beat costs
    // more than all beats can win, so it is only used when nothing else fits.
    let half_beat = -4.0 * count as f64;
    let phase = beats.downbeats.first().and_then(|d| beats.beats.iter().position(|b| b == d)).unwrap_or(0) % 4;
    let end = from + count as f64 * hi + EPS;
    let mut cand: Vec<(f64, f64)> = Vec::new();
    for (i, &t) in beats.beats.iter().enumerate() {
        let bonus = if i % 4 == phase {
            2.0
        } else if i % 4 == (phase + 2) % 4 {
            0.75
        } else {
            0.0
        };
        cand.push((t, bonus + beats.strength.get(i).copied().unwrap_or(0.0) as f64));
        if let Some(&next) = beats.beats.get(i + 1) {
            cand.push(((t + next) / 2.0, half_beat));
        }
    }
    cand.retain(|c| c.0 > from + EPS && c.0 <= end);
    let n = cand.len();
    if n < count {
        return even;
    }

    // best[k][j]: best total score with cut k at candidate j.
    let fits = |d: f64| d >= lo - EPS && d <= hi + EPS;
    let mut best = vec![vec![f64::NEG_INFINITY; n]; count];
    let mut back = vec![vec![usize::MAX; n]; count];
    for j in 0..n {
        if fits(cand[j].0 - from) {
            best[0][j] = cand[j].1;
        }
    }
    for k in 1..count {
        for j in 0..n {
            let mut top = f64::NEG_INFINITY;
            for i in (0..j).rev() {
                let d = cand[j].0 - cand[i].0;
                if d > hi + EPS {
                    break;
                }
                if fits(d) && best[k - 1][i] > top {
                    top = best[k - 1][i];
                    back[k][j] = i;
                }
            }
            if top > f64::NEG_INFINITY {
                best[k][j] = top + cand[j].1;
            }
        }
    }
    let last = (0..n).fold(None, |b: Option<usize>, j| match b {
        Some(b) if best[count - 1][b] >= best[count - 1][j] => Some(b),
        _ if best[count - 1][j] > f64::NEG_INFINITY => Some(j),
        _ => b,
    });
    let Some(mut j) = last else { return even };
    let mut out = vec![0.0; count];
    for k in (0..count).rev() {
        out[k] = cand[j].0;
        j = back[k][j];
    }
    out
}

/// Onset envelope of all bands and of the low bands, one value per hop (~10 ms), and the hop.
/// Frame `f` ends at sample `f * hop`, so an onset right at the start is seen too.
fn onsets(samples: &[f32], rate: u32) -> (Vec<f64>, Vec<f64>, usize) {
    let hop = ((rate as f64 / 100.0).round() as usize).max(1);
    let size = ((rate as f64 * 0.046) as usize).next_power_of_two().max(64);
    let half = size / 2;
    let fft = Fft::new(size);
    let window: Vec<f32> = (0..size).map(|i| (0.5 - 0.5 * (2.0 * PI * i as f64 / size as f64).cos()) as f32).collect();

    // Bins of each band (bands above Nyquist are dropped).
    let bin = |hz: f64| ((hz * size as f64 / rate as f64).ceil() as usize).min(half);
    let bands: Vec<(usize, usize)> = BANDS
        .windows(2)
        .map(|w| (bin(w[0]).max(1), bin(w[1])))
        .filter(|(a, b)| b > a)
        .collect();
    let low_bands = 2.min(bands.len());

    let frames = samples.len() / hop + 1;
    // Windowed frame `f` (samples f * hop - size .. f * hop, silence before the start).
    let frame = |f: usize, out: &mut [f32]| {
        for (i, v) in out.iter_mut().enumerate() {
            *v = (f * hop + i).checked_sub(size).and_then(|j| samples.get(j)).map_or(0.0, |s| s * window[i]);
        }
    };
    // Amplitude scale: a full-scale sine gives 1.0 in its bin, then the music is brought to
    // the same loudness (RMS 0.1), so quiet and loud files are treated alike.
    let rms = (samples.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / samples.len().max(1) as f64).sqrt();
    let gain = if rms > 1e-5 { 0.1 / rms } else { 1.0 };
    let scale = (4.0 * gain / size as f64).powi(2);
    let mut levels = vec![0.0f64; frames * bands.len()];
    let mut re = vec![0.0f32; size];
    let mut im = vec![0.0f32; size];
    let mut power = vec![0.0f64; half + 1];
    let mut power2 = vec![0.0f64; half + 1];
    // Two real frames per complex FFT: one in the real part, one in the imaginary part.
    for pair in (0..frames).step_by(2) {
        frame(pair, &mut re);
        frame(pair + 1, &mut im);
        fft.run(&mut re, &mut im);
        for k in 0..=half {
            let m = (size - k) % size;
            let (ar, ai, br, bi) = (re[k] as f64, im[k] as f64, re[m] as f64, im[m] as f64);
            power[k] = ((ar + br).powi(2) + (ai - bi).powi(2)) / 4.0;
            power2[k] = ((ai + bi).powi(2) + (ar - br).powi(2)) / 4.0;
        }
        for (f, p) in [(pair, &power), (pair + 1, &power2)] {
            if f >= frames {
                continue;
            }
            for (b, &(lo, hi)) in bands.iter().enumerate() {
                let mean = p[lo..hi].iter().sum::<f64>() / (hi - lo) as f64;
                levels[f * bands.len() + b] = (1.0 + GAMMA * (mean * scale).sqrt()).ln();
            }
        }
    }

    // Rise of each band, summed over the bands.
    let nb = bands.len();
    let mut all = vec![0.0; frames];
    let mut low = vec![0.0; frames];
    for f in 1..frames {
        let (prev, cur) = (&levels[(f - 1) * nb..f * nb], &levels[f * nb..(f + 1) * nb]);
        let rise: Vec<f64> = cur.iter().zip(prev).map(|(c, p)| (c - p).max(0.0)).collect();
        all[f] = rise.iter().sum::<f64>() / nb as f64;
        low[f] = rise[..low_bands].iter().sum::<f64>() / low_bands as f64;
    }
    (all, low, hop)
}

/// Minus the local mean (1 s), negative parts cut off.
fn detrend(x: &[f64], fps: f64) -> Vec<f64> {
    let w = (fps * 0.5) as usize;
    let mut sum = vec![0.0; x.len() + 1];
    for (i, v) in x.iter().enumerate() {
        sum[i + 1] = sum[i] + v;
    }
    (0..x.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(w), (i + w + 1).min(x.len()));
            (x[i] - (sum[b] - sum[a]) / (b - a) as f64).max(0.0)
        })
        .collect()
}

/// Divided by the standard deviation; None if flat.
fn normalize(x: &[f64]) -> Option<Vec<f64>> {
    let mean = x.iter().sum::<f64>() / x.len() as f64;
    let sd = (x.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / x.len() as f64).sqrt();
    (sd > 1e-12).then(|| x.iter().map(|v| v / sd).collect())
}

/// Autocorrelation of the mean-free envelope for lags 0..=max_lag, 1.0 at lag 0.
fn autocorr(x: &[f64], max_lag: usize) -> Vec<f64> {
    let mean = x.iter().sum::<f64>() / x.len() as f64;
    let c: Vec<f64> = x.iter().map(|v| v - mean).collect();
    let n = c.len();
    let max_lag = max_lag.min(n - 1);
    let mut r: Vec<f64> = (0..=max_lag)
        .map(|l| c[..n - l].iter().zip(&c[l..]).map(|(a, b)| a * b).sum::<f64>() / (n - l) as f64)
        .collect();
    let r0 = r[0];
    if r0 > 0.0 {
        r.iter_mut().for_each(|v| *v /= r0);
    }
    r
}

/// Linear interpolation of `r` at a fractional lag.
fn at(r: &[f64], x: f64) -> Option<f64> {
    let i = x.floor() as usize;
    if x < 0.0 || i + 1 >= r.len() {
        return None;
    }
    let f = x - i as f64;
    Some(r[i] * (1.0 - f) + r[i + 1] * f)
}

/// Mean autocorrelation at the first `k` multiples of the period.
fn comb(r: &[f64], period: f64, k: usize) -> Option<f64> {
    let v: Vec<f64> = (1..=k).map_while(|i| at(r, period * i as f64)).collect();
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}

/// How much the autocorrelation peaks at 2 to 5 times the period, compared with a quarter
/// period to either side. Lag 1 is left out: broad bumps (slow attacks) also peak there.
fn pulse(r: &[f64], period: f64) -> Option<f64> {
    let v: Vec<f64> = (2..=5)
        .map_while(|k| {
            let x = period * k as f64;
            Some(at(r, x)? - 0.5 * (at(r, x - period / 4.0)? + at(r, x + period / 4.0)?))
        })
        .collect();
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}

/// Weight of a tempo: 1 in the preferred range, falling off outside.
fn prior(bpm: f64) -> f64 {
    let octaves = if bpm < PREF_LO {
        (PREF_LO / bpm).log2()
    } else if bpm > PREF_HI {
        (bpm / PREF_HI).log2()
    } else {
        0.0
    };
    (-0.5 * (octaves / 0.25).powi(2)).exp()
}

/// Beat period in frames and its pulse strength. The prior picks between octaves.
fn tempo(r: &[f64], fps: f64) -> Option<(f64, f64)> {
    let (shortest, longest) = (60.0 * fps / MAX_BPM, 60.0 * fps / MIN_BPM);
    let mut best: Option<(f64, f64)> = None;
    let mut p = shortest;
    while p <= longest {
        if let Some(c) = pulse(r, p) {
            let score = c.max(0.0) * prior(60.0 * fps / p);
            if best.map_or(true, |(_, s)| score > s) {
                best = Some((p, score));
            }
        }
        p += 0.05;
    }
    let (coarse, _) = best?;
    // Fine tune on all multiples that fit: a small error adds up over many beats.
    let k = ((r.len() - 1) as f64 / coarse).floor().clamp(1.0, 16.0) as usize;
    let fine = (-40..=40)
        .map(|i| coarse * (1.0 + i as f64 * 0.0005))
        .filter(|&p| p >= shortest && p <= longest)
        .filter_map(|p| comb(r, p, k).map(|c| (p, c)))
        .fold(None, |b: Option<(f64, f64)>, x| if b.map_or(true, |b| x.1 > b.1) { Some(x) } else { b })
        .map_or(coarse, |b| b.0);
    Some((fine, pulse(r, fine)?))
}

/// 0..1 from the pulse strength at the beat period.
fn confidence(pulse: f64) -> f32 {
    ((pulse - 0.1) / 0.4).clamp(0.0, 1.0) as f32
}

/// Gaussian smoothing (kernel not normalized, as in Ellis 2007).
fn smooth(x: &[f64], sigma: f64) -> Vec<f64> {
    let half = (3.0 * sigma).ceil().max(1.0) as usize;
    let kernel: Vec<f64> =
        (0..=2 * half).map(|i| (-0.5 * ((i as f64 - half as f64) / sigma).powi(2)).exp()).collect();
    (0..x.len())
        .map(|i| {
            kernel
                .iter()
                .enumerate()
                .filter_map(|(k, w)| (i + k).checked_sub(half).and_then(|j| x.get(j)).map(|v| v * w))
                .sum()
        })
        .collect()
}

/// Beat frames by dynamic programming: score = onset at the beat + best earlier chain, minus
/// a penalty for gaps that differ from the period. Weak beats at the start and end are dropped.
fn track(score: &[f64], period: f64) -> Vec<usize> {
    let n = score.len();
    let lo = (period * 0.5).round().max(1.0) as usize;
    let hi = (period * 2.0).round() as usize;
    let cost: Vec<f64> = (lo..=hi).map(|d| TIGHTNESS * (d as f64 / period).ln().powi(2)).collect();
    let mut total = vec![0.0; n];
    let mut back = vec![usize::MAX; n];
    for t in 0..n {
        let mut best = 0.0;
        for d in lo..=hi.min(t) {
            let v = total[t - d] - cost[d - lo];
            if v > best {
                best = v;
                back[t] = t - d;
            }
        }
        total[t] = score[t] + best;
    }
    let Some(mut t) = (n.saturating_sub(period.ceil() as usize)..n).max_by(|&a, &b| total[a].total_cmp(&total[b]))
    else {
        return Vec::new();
    };
    let mut beats = vec![t];
    while back[t] != usize::MAX {
        t = back[t];
        beats.push(t);
    }
    beats.reverse();
    let rms = (beats.iter().map(|&b| score[b].powi(2)).sum::<f64>() / beats.len() as f64).sqrt();
    let weak = |b: &usize| score[*b] < 0.5 * rms;
    let first = beats.iter().position(|b| !weak(b)).unwrap_or(beats.len());
    let last = beats.iter().rposition(|b| !weak(b)).map_or(first, |i| i + 1);
    beats[first..last.max(first)].to_vec()
}

/// In-place radix-2 complex FFT.
struct Fft {
    n: usize,
    rev: Vec<usize>,
    twiddle: Vec<(f32, f32)>,
}

impl Fft {
    fn new(n: usize) -> Fft {
        let bits = n.trailing_zeros();
        let rev = (0..n).map(|i| i.reverse_bits() >> (usize::BITS - bits)).collect();
        let twiddle = (0..n / 2)
            .map(|k| {
                let a = -2.0 * PI * k as f64 / n as f64;
                (a.cos() as f32, a.sin() as f32)
            })
            .collect();
        Fft { n, rev, twiddle }
    }

    fn run(&self, re: &mut [f32], im: &mut [f32]) {
        let n = self.n;
        for i in 0..n {
            let j = self.rev[i];
            if j > i {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= n {
            let half = len / 2;
            let step = n / len;
            for start in (0..n).step_by(len) {
                for k in 0..half {
                    let (wr, wi) = self.twiddle[k * step];
                    let (a, b) = (start + k, start + k + half);
                    let xr = re[b] * wr - im[b] * wi;
                    let xi = re[b] * wi + im[b] * wr;
                    re[b] = re[a] - xr;
                    im[b] = im[a] - xi;
                    re[a] += xr;
                    im[a] += xi;
                }
            }
            len *= 2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::hidden_command;

    const SR: u32 = 22050;

    /// Deterministic white noise in -1..1.
    struct Noise(u32);
    impl Noise {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
            (self.0 >> 8) as f32 / (1u32 << 23) as f32 - 1.0
        }
    }

    /// Adds `sound(t)` for `len` seconds at `at`.
    fn add(buf: &mut [f32], at: f64, len: f64, mut sound: impl FnMut(f64) -> f64) {
        let start = (at * SR as f64).round() as usize;
        for i in 0..(len * SR as f64) as usize {
            if let Some(s) = buf.get_mut(start + i) {
                *s += sound(i as f64 / SR as f64) as f32;
            }
        }
    }

    /// Click track, every 4th click louder. Returns the samples and the click times.
    fn clicks(bpm: f64, secs: f64) -> (Vec<f32>, Vec<f64>) {
        let mut buf = vec![0.0; (secs * SR as f64) as usize];
        let mut noise = Noise(7);
        let times: Vec<f64> = (0..).map(|i| 0.1 + i as f64 * 60.0 / bpm).take_while(|&t| t < secs - 0.1).collect();
        for (i, &t) in times.iter().enumerate() {
            let amp = if i % 4 == 0 { 0.9 } else { 0.35 };
            add(&mut buf, t, 0.05, |x| {
                amp * (-x / 0.008).exp() * (0.7 * (2.0 * PI * 1500.0 * x).sin() + 0.3 * noise.next() as f64)
            });
        }
        (buf, times)
    }

    /// Kick on 1 and 3, snare on 2 and 4, hi-hats on eighths, over steady noise.
    fn drums(bpm: f64, secs: f64) -> (Vec<f32>, Vec<f64>) {
        let mut buf = vec![0.0; (secs * SR as f64) as usize];
        let mut noise = Noise(11);
        for s in buf.iter_mut() {
            *s = 0.04 * noise.next();
        }
        let beat = 60.0 / bpm;
        let times: Vec<f64> = (0..).map(|i| 0.1 + i as f64 * beat).take_while(|&t| t < secs - 0.3).collect();
        for (i, &t) in times.iter().enumerate() {
            if i % 2 == 0 {
                add(&mut buf, t, 0.3, |x| {
                    let phase = 2.0 * PI * (50.0 * x + 100.0 * 0.03 * (1.0 - (-x / 0.03).exp()));
                    0.8 * (-x / 0.15).exp() * phase.sin()
                });
            } else {
                add(&mut buf, t, 0.25, |x| {
                    (-x / 0.08).exp() * (0.4 * noise.next() as f64 + 0.25 * (2.0 * PI * 190.0 * x).sin())
                });
            }
            for half in [0.0, 0.5] {
                let mut prev = 0.0;
                add(&mut buf, t + half * beat, 0.06, |x| {
                    let v = noise.next() as f64;
                    let hp = v - prev;
                    prev = v;
                    0.12 * (-x / 0.02).exp() * hp
                });
            }
        }
        (buf, times)
    }

    /// Inside `from..to`: largest and mean signed distance from a found beat to the nearest
    /// true beat, and the share of true beats with a found beat within `tol`.
    fn compare(found: &[f64], truth: &[f64], tol: f64, from: f64, to: f64) -> (f64, f64, f64) {
        let nearest = |t: f64, set: &[f64]| set.iter().map(|s| (s - t).abs()).fold(f64::MAX, f64::min);
        let inside = |t: &&f64| **t >= from && **t <= to;
        if truth.is_empty() {
            return (0.0, 0.0, 0.0);
        }
        let errs: Vec<f64> = found.iter().filter(inside).map(|&t| nearest(t, truth)).collect();
        let max = errs.iter().cloned().fold(0.0, f64::max);
        let mean_signed = found
            .iter()
            .filter(inside)
            .map(|&t| {
                let n = truth.iter().cloned().min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs())).unwrap();
                t - n
            })
            .sum::<f64>()
            / errs.len().max(1) as f64;
        let wanted: Vec<f64> = truth.iter().filter(inside).copied().collect();
        let hit = wanted.iter().filter(|&&t| nearest(t, found) <= tol).count();
        (max, mean_signed, hit as f64 / wanted.len().max(1) as f64)
    }

    fn check_downbeats(b: &Beats) {
        let idx: Vec<usize> =
            b.downbeats.iter().map(|d| b.beats.iter().position(|x| x == d).expect("downbeat is a beat")).collect();
        assert!(idx[0] < 4, "{idx:?}");
        assert!(idx.windows(2).all(|w| w[1] - w[0] == 4), "{idx:?}");
        assert_eq!(b.strength.len(), b.beats.len());
        assert!(b.strength.iter().all(|s| (0.0..=1.0).contains(s)));
    }

    #[test]
    fn click_tracks() {
        for bpm in [120.0, 95.0, 140.0] {
            let (samples, truth) = clicks(bpm, 30.0);
            let b = analyze_samples(&samples, SR).unwrap();
            let (max, mean, hit) = compare(&b.beats, &truth, 0.025, 0.5, 29.5);
            println!("clicks {bpm}: bpm {:.2} conf {:.2} max err {:.1} ms mean {:+.1} ms hit {:.0}%",
                     b.bpm, b.confidence, max * 1000.0, mean * 1000.0, hit * 100.0);
            assert!((b.bpm / bpm - 1.0).abs() < 0.01, "{bpm}: {}", b.bpm);
            assert!(max <= 0.025 && hit == 1.0, "{bpm}: {max} {hit}");
            assert!(b.confidence >= 0.8, "{bpm}: {}", b.confidence);
            check_downbeats(&b);
            // The loud clicks are the bar starts.
            let loud: Vec<f64> = truth.iter().step_by(4).copied().collect();
            let (dmax, _, dhit) = compare(&b.downbeats, &loud, 0.025, 0.5, 29.5);
            assert!(dmax <= 0.025 && dhit == 1.0, "{bpm}: downbeats {dmax} {dhit}");
        }
    }

    #[test]
    fn drum_pattern() {
        let (samples, truth) = drums(128.0, 30.0);
        let b = analyze_samples(&samples, SR).unwrap();
        let (max, mean, hit) = compare(&b.beats, &truth, 0.03, 0.5, 29.5);
        println!("drums 128: bpm {:.2} conf {:.2} max err {:.1} ms mean {:+.1} ms hit {:.0}%",
                 b.bpm, b.confidence, max * 1000.0, mean * 1000.0, hit * 100.0);
        assert!((b.bpm / 128.0 - 1.0).abs() < 0.01, "{}", b.bpm);
        assert!(max <= 0.03 && hit == 1.0, "{max} {hit}");
        assert!(b.confidence >= MIN_CONFIDENCE);
        check_downbeats(&b);
    }

    #[test]
    fn no_beat_in_tone_or_noise() {
        let tone: Vec<f32> =
            (0..20 * SR).map(|i| 0.5 * (2.0 * PI * 440.0 * i as f64 / SR as f64).sin() as f32).collect();
        let mut noise = Noise(3);
        let hiss: Vec<f32> = (0..20 * SR).map(|_| 0.3 * noise.next()).collect();
        for (name, samples) in [("tone", tone), ("noise", hiss)] {
            let b = analyze_samples(&samples, SR).unwrap();
            println!("{name}: bpm {:.2} conf {:.2} beats {}", b.bpm, b.confidence, b.beats.len());
            assert!(b.confidence < MIN_CONFIDENCE, "{name}: {}", b.confidence);
            assert_eq!(cut_points(&b, 3.0, 1.0, 2.0, 4), vec![4.5, 6.0, 7.5, 9.0], "{name}");
        }
        assert_eq!(analyze_samples(&[0.0; 1000], SR), None);
        let silence = analyze_samples(&vec![0.0; 10 * SR as usize], SR).unwrap();
        assert!(silence.confidence == 0.0 && silence.beats.is_empty(), "{silence:?}");
    }

    /// Steady 120 BPM grid, downbeats from beat 1, every 4th beat strong.
    fn grid(bpm: f64, n: usize) -> Beats {
        let beats: Vec<f64> = (0..n).map(|i| 0.25 + i as f64 * 60.0 / bpm).collect();
        Beats {
            bpm,
            downbeats: beats.iter().skip(1).step_by(4).copied().collect(),
            strength: (0..n).map(|i| if i % 4 == 1 { 1.0 } else { 0.4 }).collect(),
            beats,
            confidence: 1.0,
        }
    }

    fn check_cuts(cuts: &[f64], from: f64, lo: f64, hi: f64, count: usize) {
        assert_eq!(cuts.len(), count, "{cuts:?}");
        let mut prev = from;
        for &c in cuts {
            assert!(c - prev >= lo - 1e-9 && c - prev <= hi + 1e-9, "{prev} -> {c} in {cuts:?}");
            prev = c;
        }
    }

    #[test]
    fn cut_points_follow_beats() {
        let b = grid(120.0, 200);
        // Bars are 2 s: every cut can be a downbeat.
        let cuts = cut_points(&b, 1.0, 1.5, 2.5, 8);
        check_cuts(&cuts, 1.0, 1.5, 2.5, 8);
        assert!(cuts.iter().all(|c| b.downbeats.contains(c)), "{cuts:?}");
        // Short pieces: downbeats and the middle of the bar.
        let cuts = cut_points(&b, 0.0, 0.4, 1.2, 20);
        check_cuts(&cuts, 0.0, 0.4, 1.2, 20);
        assert!(cuts.iter().all(|c| b.beats.iter().position(|x| x == c).is_some_and(|i| i % 2 == 1)), "{cuts:?}");
        // 0.6..0.8 s only fits 1.5 beats: half beats are used.
        let cuts = cut_points(&b, 0.25, 0.6, 0.8, 10);
        check_cuts(&cuts, 0.25, 0.6, 0.8, 10);
        assert!(cuts.iter().any(|c| !b.beats.contains(c)), "{cuts:?}");
        // Past the last beat: even spacing.
        let cuts = cut_points(&b, 90.0, 1.0, 3.0, 10);
        assert_eq!(cuts, (1..=10).map(|i| 90.0 + 2.0 * i as f64).collect::<Vec<_>>());
        assert!(cut_points(&b, 0.0, 1.0, 2.0, 0).is_empty());
        // Low confidence: even spacing.
        let unsure = Beats { confidence: 0.1, ..b.clone() };
        assert_eq!(cut_points(&unsure, 2.0, 1.0, 1.0, 3), vec![3.0, 4.0, 5.0]);
    }

    /// Click track encoded to mp3 by ffmpeg (skipped if ffmpeg is not installed).
    #[test]
    fn analyze_mp3() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-beats-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("clicks.mp3");
        let ok = hidden_command(&ff)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i",
                   "aevalsrc='(0.3+0.6*eq(mod(floor(t/0.5),4),0))*sin(2*PI*1500*t)*exp(-mod(t,0.5)/0.008)':s=44100:d=20",
                   "-c:a", "libmp3lame", "-b:a", "192k"])
            .arg(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let b = analyze(&ff, &src);
        let first = analyze_first(&ff, &src, 8.0);
        let _ = std::fs::remove_dir_all(&dir);
        let b = b.unwrap();
        let truth: Vec<f64> = (0..40).map(|i| i as f64 * 0.5).collect();
        let (max, mean, hit) = compare(&b.beats, &truth, 0.025, 0.5, 19.5);
        println!("mp3 120: bpm {:.2} conf {:.2} max err {:.1} ms mean {:+.1} ms hit {:.0}%",
                 b.bpm, b.confidence, max * 1000.0, mean * 1000.0, hit * 100.0);
        assert!((b.bpm / 120.0 - 1.0).abs() < 0.01, "{}", b.bpm);
        assert!(max <= 0.025 && hit == 1.0, "{max} {hit}");
        check_downbeats(&b);
        // Only the start decoded: the same beats there, none later.
        let first = first.unwrap();
        assert!(first.beats.iter().all(|t| *t < 8.0) && b.beats.iter().any(|t| *t > 15.0), "{:?}", first.beats);
        let (max, _, hit) = compare(&first.beats, &truth, 0.025, 0.5, 7.0);
        assert!((first.bpm / 120.0 - 1.0).abs() < 0.01 && max <= 0.025 && hit == 1.0, "{} {max} {hit}", first.bpm);
    }

    /// Speed on 5 minutes of music (run with --ignored).
    #[test]
    #[ignore]
    fn five_minutes_speed() {
        let (samples, _) = drums(128.0, 300.0);
        let t = std::time::Instant::now();
        let b = analyze_samples(&samples, SR).unwrap();
        println!("5 min analyse: {:?}, bpm {:.2}, {} beats", t.elapsed(), b.bpm, b.beats.len());
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-beats-speed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("long.mp3");
        let ok = hidden_command(&ff)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i",
                   "aevalsrc='sin(2*PI*1500*t)*exp(-mod(t,0.46875)/0.008)+0.05*sin(2*PI*220*t)':s=44100:d=300",
                   "-c:a", "libmp3lame", "-b:a", "192k"])
            .arg(&src)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let t = std::time::Instant::now();
        let b = analyze(&ff, &src);
        println!("5 min mp3 decode + analyse: {:?}", t.elapsed());
        let _ = std::fs::remove_dir_all(&dir);
        assert!((b.unwrap().bpm / 128.0 - 1.0).abs() < 0.01);
    }
}

//! Sound of the recording: game, other apps (voice chat …) and microphone, mixed to one 48 kHz stream.
//!
//! Game sound comes either from the whole output device (WASAPI loopback: everything you hear)
//! or, with audio_source "apps", only from the game's processes and the apps of the settings
//! (process loopback, proc_audio.rs, `Config::sound_apps`): the other ones stay out of the clip. The microphone
//! can go through noise suppression (RNNoise, nnnoiseless).
//!
//! The mixer is driven by the wall clock: it always emits exactly 48000 frames per second, so
//! the stream stays continuous even when a source delivers nothing (loopback sends no packets
//! while it is silent).

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat};
use windows::Win32::Media::Audio::IMMDeviceEnumerator;

use crate::config::Config;
use crate::proc_audio::ProcessCapture;

pub const RATE: u32 = 48_000;
const MAX_BUFFER_FRAMES: usize = (RATE as usize) / 4; // drop old audio if a source runs ahead (drift)
const TRIM_TO_FRAMES: usize = (RATE as usize) * 8 / 100;
const STARTUP_SYNC: Duration = Duration::from_secs(4); // drop stale audio while ffmpeg starts up
const STALE: Duration = Duration::from_millis(50);
/// Pieces of sound (10 ms or a little more each) that wait for ffmpeg, 10 s at least (15 MB with four
/// tracks). While the game draws nothing, ffmpeg reads nothing.
const MAX_WAITING: usize = 1000;
/// A source that runs ahead of the clock is brought back little by little from here on (frames).
const AHEAD: usize = (RATE as usize) / 10;
/// So little missing is filled with the last value: a clock that is a little slow must not crackle.
const SHORT: usize = (RATE as usize) / 200;
/// A longer gap (the PC was asleep) is not mixed, only counted.
const MAX_STEP: usize = RATE as usize / 2;
/// How often it is checked whether a device is gone or back, and which apps of the settings run.
const CHECK: Duration = Duration::from_secs(2);
/// A device that cannot be opened is not tried again all the time.
const RETRY: Duration = Duration::from_secs(20);
const CHECK_APPS: Duration = Duration::from_secs(10);
/// What a source may keep waiting for good, and over how many frames the least that waited is measured
/// (see Level).
const LEVEL: usize = (RATE as usize) * 25 / 1000;
const WINDOW: usize = (RATE as usize) * 3;
/// Weight of the centre and rear speakers in a stereo downmix (-3 dB).
const SIDE: f32 = std::f32::consts::FRAC_1_SQRT_2;

enum Piece {
    Sound(Instant, Vec<u8>),
    /// So many bytes of sound that did not fit: silence, so the sound stays at its time.
    Silence(usize),
}

/// The sound on its way to ffmpeg. Takes as much as fits; what comes while it is full counts as
/// silence until half of it is gone.
struct Feed {
    tx: mpsc::SyncSender<Piece>,
    waiting: Arc<AtomicUsize>,
    max: usize,
    missing: usize,
}

struct Outlet {
    rx: mpsc::Receiver<Piece>,
    waiting: Arc<AtomicUsize>,
}

fn feed(max: usize) -> (Feed, Outlet) {
    let (tx, rx) = mpsc::sync_channel(max);
    let waiting = Arc::new(AtomicUsize::new(0));
    (Feed { tx, waiting: waiting.clone(), max, missing: 0 }, Outlet { rx, waiting })
}

impl Feed {
    /// So many bytes are missing: silence.
    fn skip(&mut self, bytes: usize) {
        self.missing += bytes;
    }

    /// False: ffmpeg is gone.
    fn push(&mut self, data: Vec<u8>) -> bool {
        if self.missing > 0 {
            if self.waiting.load(Ordering::SeqCst) > self.max / 2 {
                self.missing += data.len();
                return true;
            }
            if !self.send(Piece::Silence(self.missing)) {
                return false;
            }
            self.missing = 0;
        }
        if self.waiting.load(Ordering::SeqCst) >= self.max {
            self.missing = data.len();
            return true;
        }
        self.send(Piece::Sound(Instant::now(), data))
    }

    fn send(&self, p: Piece) -> bool {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        self.tx.send(p).is_ok()
    }
}

impl Outlet {
    /// Hand everything to `sink`. ffmpeg reads stdin only once its pipeline runs; sound queued
    /// before that would land at t=0 and play ahead of the picture, so what is stale is dropped
    /// during `startup`. After that nothing is dropped (keeps sync).
    fn run(self, startup: Duration, mut sink: Sink) -> io::Result<()> {
        let startup_end = Instant::now() + startup;
        while let Ok(p) = self.rx.recv() {
            self.waiting.fetch_sub(1, Ordering::SeqCst);
            match p {
                Piece::Sound(created, data) => {
                    if Instant::now() >= startup_end || created.elapsed() <= STALE {
                        sink(&data)?;
                    }
                }
                Piece::Silence(mut n) => {
                    let zeros = vec![0u8; n.min(1 << 16)];
                    while n > 0 {
                        let part = n.min(zeros.len());
                        sink(&zeros[..part])?;
                        n -= part;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Names of the outputs and inputs (Windows asked directly, see `endpoint_list`).
pub fn list_devices() -> (Vec<String>, Vec<String>) {
    let list = endpoint_list().unwrap_or_default();
    let names = |output: bool| list.iter().filter(|e| e.1 == output).filter_map(|e| e.0.clone()).collect();
    (names(true), names(false))
}

/// Linear resampler to 48 kHz that keeps its phase across callbacks.
struct Resampler {
    step: f64,
    pos: f64,
    prev: [f32; 2],
}

impl Resampler {
    fn new(in_rate: u32) -> Self {
        Self { step: in_rate as f64 / RATE as f64, pos: 0.0, prev: [0.0; 2] }
    }

    fn process(&mut self, input: &[[f32; 2]], out: &mut Vec<[f32; 2]>) {
        if (self.step - 1.0).abs() < 1e-9 {
            out.extend_from_slice(input);
            return;
        }
        let n = input.len();
        if n == 0 {
            return;
        }
        let get = |i: isize| if i < 0 { self.prev } else { input[i as usize] };
        while self.pos <= (n - 1) as f64 {
            let i = self.pos.floor() as isize;
            let f = (self.pos - i as f64) as f32;
            let a = get(i);
            let b = if f > 0.0 { get(i + 1) } else { a };
            out.push([a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f]);
            self.pos += self.step;
        }
        self.pos -= n as f64;
        self.prev = input[n - 1];
    }
}

/// Microphone noise suppression: RNNoise on 10 ms blocks of the mono signal. "strong" also
/// mutes what the voice detector does not take for speech (keyboard, breathing).
pub struct Denoiser {
    state: Box<nnnoiseless::DenoiseState<'static>>,
    strong: bool,
    input: Vec<f32>,
    output: VecDeque<f32>,
    gain: f32,
}

impl Denoiser {
    pub fn new(strong: bool) -> Self {
        Denoiser { state: nnnoiseless::DenoiseState::new(), strong, input: Vec::new(), output: VecDeque::new(), gain: 1.0 }
    }

    /// Feed stereo frames, get the cleaned frames that are ready (10 ms delay).
    pub fn process(&mut self, frames: &[[f32; 2]], out: &mut Vec<[f32; 2]>) {
        const N: usize = nnnoiseless::DenoiseState::FRAME_SIZE;
        for f in frames {
            self.input.push((f[0] + f[1]) * 0.5 * 32767.0);
            if self.input.len() == N {
                let mut clean = [0f32; N];
                let vad = self.state.process_frame(&mut clean, &self.input);
                self.input.clear();
                let target = if self.strong && vad < 0.5 { 0.05 } else { 1.0 };
                for s in clean {
                    // Smooth gate: opens within about 2 ms, closes over about 40 ms.
                    let k = if target > self.gain { 0.01 } else { 0.0005 };
                    self.gain += (target - self.gain) * k;
                    self.output.push_back(s / 32767.0 * self.gain);
                }
            }
        }
        while let Some(s) = self.output.pop_front() {
            out.push([s, s]);
        }
    }
}

type Ring = Arc<Mutex<VecDeque<[f32; 2]>>>;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Game,
    Voice,
    Mic,
}

struct Source {
    ring: Ring,
    kind: Kind,
    /// Exe file of an app of the settings (its volume, see Volumes).
    exe: String,
    /// The volume it had in the last block (a new one is faded to, see the mixer).
    gain: Option<f32>,
    /// Name of the device, and whether it failed (unplugged, say).
    device: String,
    broken: Arc<AtomicBool>,
    /// Windows' default device, and how many devices there were, when it was opened (see `right_device`).
    default_id: Option<String>,
    devices: Option<u32>,
    /// Process of the game or of an app of the settings.
    pid: u32,
    /// When it was opened.
    since: Instant,
    level: Level,
    _stream: Option<cpal::Stream>,
    _capture: Option<ProcessCapture>,
    _test: Option<Arc<AtomicBool>>,
}

impl Source {
    fn new(ring: Ring, kind: Kind) -> Self {
        Source {
            ring,
            kind,
            exe: String::new(),
            gain: None,
            device: String::new(),
            broken: Arc::default(),
            default_id: None,
            devices: None,
            pid: 0,
            since: Instant::now(),
            level: Level::default(),
            _stream: None,
            _capture: None,
            _test: None,
        }
    }

    /// A process capture that stopped by itself (the audio service restarted, say) while its process still
    /// runs: it is opened again. (Not one that was opened just now: that would only stop again.)
    fn stopped(&self) -> bool {
        self._capture.as_ref().is_some_and(|c| !c.alive())
            && self.since.elapsed() >= RETRY
            && crate::games::process_alive(self.pid)
    }
}

/// How much of a source keeps waiting. One that is ahead for good (it came back from a hiccup with all it
/// had, or its clock is a little fast) would be late by that much all the time: what waited even at the
/// least over WINDOW, above LEVEL, is dropped little by little (see `take`). Bursts (the big pieces of a
/// Bluetooth device, say) are not touched: between them little waits.
#[derive(Default)]
struct Level {
    /// The least that waited after a take in this window, and the frames taken in it.
    low: usize,
    taken: usize,
    /// Frames still to drop.
    drop: usize,
}

impl Level {
    /// `left` frames wait after `taken` were taken.
    fn note(&mut self, left: usize, taken: usize) {
        self.low = if self.taken == 0 { left } else { self.low.min(left) };
        self.taken += taken;
        if self.taken >= WINDOW {
            self.drop = self.low.saturating_sub(LEVEL);
            self.taken = 0;
        }
    }
}

/// Take `n` frames from the ring into `dst` (added). See AHEAD, Level and SHORT.
fn take(q: &mut VecDeque<[f32; 2]>, dst: &mut [[f32; 2]], volume: f32, level: &mut Level) {
    let n = dst.len().min(q.len());
    let (mid, last) = (n / 2, q.get(n.wrapping_sub(1)).copied());
    // One frame more than there is time for, as long as it is ahead: nobody hears that.
    // (And what waits for good, see Level: never below LEVEL.)
    let skip = (q.len() > dst.len() + AHEAD || (level.drop > 0 && q.len() > dst.len() + LEVEL)) && n > 2;
    for (i, m) in dst[..n].iter_mut().enumerate() {
        let mut f = q.pop_front().unwrap_or_default();
        if skip && i == mid {
            let g = q.pop_front().unwrap_or(f);
            f = [(f[0] + g[0]) * 0.5, (f[1] + g[1]) * 0.5];
        }
        m[0] += f[0] * volume;
        m[1] += f[1] * volume;
    }
    if skip {
        level.drop = level.drop.saturating_sub(1);
    }
    let missing = dst.len() - n;
    if let (Some(f), true) = (last, missing > 0 && missing <= SHORT) {
        for m in &mut dst[n..] {
            m[0] += f[0] * volume;
            m[1] += f[1] * volume;
        }
    }
    level.note(q.len(), dst.len());
}

fn push(ring: &Ring, frames: &[[f32; 2]]) {
    let mut q = ring.lock().unwrap();
    q.extend(frames.iter().map(|f| [finite(f[0]), finite(f[1])]));
    if q.len() > MAX_BUFFER_FRAMES {
        let drop = q.len() - TRIM_TO_FRAMES;
        q.drain(..drop);
    }
}

/// Stereo frames from a device's samples (`surround`: its loopback, see `stereo`).
fn to_stereo<T: Copy>(data: &[T], channels: usize, surround: bool, conv: impl Fn(T) -> f32) -> Vec<[f32; 2]> {
    let mut f = [0f32; 8];
    data.chunks_exact(channels.max(1))
        .map(|c| {
            // (More channels than 7.1 have no layout that is known: the first two.)
            let n = if c.len() > f.len() { 2 } else { c.len() };
            for (x, &y) in f.iter_mut().zip(&c[..n]) {
                *x = finite(conv(y));
            }
            stereo(&f[..n], surround)
        })
        .collect()
}

/// One frame of a device as stereo. The loopback of a surround device (Windows' order: front left and right,
/// centre, LFE, back left and right, side left and right; quad: front, back) keeps the centre and the rear,
/// each at -3 dB, but not the LFE. Sound only in front stays as loud as it was (music or a call on a headset
/// with 7.1 sound); where loud sound from all around adds up to more than full scale, it is bent smoothly
/// below it (see `soft`) instead of clipping. Microphones (arrays too) give their first two channels, and so
/// do layouts that are not clear (3, 5 or 7 channels).
fn stereo(c: &[f32], surround: bool) -> [f32; 2] {
    // What goes into each side besides its front channel.
    let (left, right): (&[usize], &[usize]) = match (surround, c.len()) {
        (true, 4) => (&[2], &[3]),
        (true, 6) => (&[2, 4], &[2, 5]),
        (true, 8) => (&[2, 4, 6], &[2, 5, 7]),
        (_, 0) => return [0.0; 2],
        (_, 1) => return [c[0]; 2],
        _ => return [c[0], c[1]],
    };
    let side = |front: f32, more: &[usize]| soft(front + SIDE * more.iter().map(|&i| c[i]).sum::<f32>());
    [side(c[0], left), side(c[1], right)]
}

/// Makes the current thread one that Windows schedules for sound (MMCSS "Audio"), as players and recorders do:
/// under a game's load a thread of normal priority comes too late now and then, and sound is lost. (cpal means
/// to do this itself, but hands Windows the thread's ID where it wants a handle, so nothing happens.)
pub(crate) fn audio_thread_priority() {
    use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
    let mut task = 0u32;
    if unsafe { AvSetMmThreadCharacteristicsW(windows::core::w!("Audio"), &mut task) }.is_err() {
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
    }
}

/// Keeps a stereo pair below full scale without cutting it flat: turned down at once where a peak would go
/// over, back up within about 150 ms after it. Sources that are loud together (game and voice chat at full
/// volume, a fader above 0 dB) would else be clipped, which crackles.
#[derive(Clone, Copy)]
struct Limiter {
    gain: f32,
}

impl Limiter {
    const CEIL: f32 = 0.98;
    const RELEASE: f32 = 1.0 / (0.15 * RATE as f32);

    fn new() -> Self {
        Limiter { gain: 1.0 }
    }

    fn apply(&mut self, l: f32, r: f32) -> [f32; 2] {
        let (l, r) = (finite(l), finite(r));
        let peak = l.abs().max(r.abs());
        let most = if peak > Self::CEIL { Self::CEIL / peak } else { 1.0 };
        self.gain = if most < self.gain { most } else { (self.gain + (1.0 - self.gain) * Self::RELEASE).min(most) };
        [l * self.gain, r * self.gain]
    }
}

/// Unchanged up to KNEE; above it bent smoothly towards full scale, never beyond it.
fn soft(x: f32) -> f32 {
    const KNEE: f32 = 0.9;
    let a = x.abs();
    if a <= KNEE {
        x
    } else {
        (KNEE + (1.0 - KNEE) * ((a - KNEE) / (1.0 - KNEE)).tanh()).copysign(x)
    }
}

/// A number that is none, or infinite (a broken driver or app): silence. ffmpeg's encoder would complain about
/// it for the rest of the recording, and the noise suppression would not get over it.
fn finite(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}

/// A microphone with two channels of which only one has sound (an audio interface with the microphone on its
/// first input, say) would be heard on one side only, and with noise suppression at half the level: then that
/// channel goes to both sides. The other one counts as without sound while it stays 40 dB below it.
struct Pick {
    /// Mean level of each channel, over about the last half second.
    level: [f32; 2],
    k: f32,
    /// The channel that alone has sound.
    only: Option<usize>,
}

impl Pick {
    /// From here on it is sound, not only the noise of an input with nothing on it (about -50 dBFS).
    const SOUND: f32 = 0.003;

    fn new(rate: u32) -> Self {
        Pick { level: [0.0; 2], k: 2.0 / rate.max(1) as f32, only: None }
    }

    fn apply(&mut self, frames: &mut [[f32; 2]]) {
        for f in frames.iter() {
            for (l, x) in self.level.iter_mut().zip(f) {
                *l += (x.abs() - *l) * self.k;
            }
        }
        let [a, b] = self.level;
        self.only = match self.only {
            // The other one has sound of its own (less than 20 dB below): both again.
            Some(i) if self.level[1 - i] > Self::SOUND && self.level[1 - i] * 10.0 > self.level[i] => None,
            None if a > Self::SOUND && b * 100.0 < a => Some(0),
            None if b > Self::SOUND && a * 100.0 < b => Some(1),
            only => only,
        };
        if let Some(i) = self.only {
            for f in frames.iter_mut() {
                f[1 - i] = f[i];
            }
        }
    }
}

fn new_ring() -> Ring {
    Arc::new(Mutex::new(VecDeque::with_capacity(RATE as usize)))
}

/// A cpal device: output (loopback) or input (microphone, optionally denoised). `name`: its name as
/// `find_device` found it (cpal's `name()` may end the app, see `endpoint_list`).
fn open_device(device: &Device, name: String, loopback: bool, kind: Kind, denoise: Option<bool>) -> Result<Source, String> {
    let cfg = if loopback { device.default_output_config() } else { device.default_input_config() }
        .map_err(|e| e.to_string())?;
    let channels = cfg.channels() as usize;
    let rate = cfg.sample_rate().0;
    let ring = new_ring();
    let broken = Arc::new(AtomicBool::new(false));
    let build = |buffer_size: cpal::BufferSize| {
        let r = ring.clone();
        let mut rs = Resampler::new(rate);
        let mut dn = denoise.map(Denoiser::new);
        let mut pick = (!loopback && channels > 1).then(|| Pick::new(rate));
        let mut boosted = false;
        let mut handle = move |mut frames: Vec<[f32; 2]>| {
            if !boosted {
                boosted = true;
                audio_thread_priority();
            }
            if let Some(p) = pick.as_mut() {
                p.apply(&mut frames);
            }
            let mut out = Vec::with_capacity(frames.len() * 2);
            rs.process(&frames, &mut out);
            if let Some(d) = dn.as_mut() {
                let mut clean = Vec::with_capacity(out.len() + 480);
                d.process(&out, &mut clean);
                out = clean;
            }
            push(&r, &out);
        };
        let stream_cfg = cpal::StreamConfig { buffer_size, ..cfg.clone().into() };
        let b = broken.clone();
        let err = move |e| {
            // (Only the first one: a device that is gone says so again and again.)
            if !b.swap(true, Ordering::SeqCst) {
                log::warn!("audio stream error: {e}");
            }
        };
        match cfg.sample_format() {
            SampleFormat::F32 => device.build_input_stream(
                &stream_cfg, move |d: &[f32], _: &_| handle(to_stereo(d, channels, loopback, |x| x)), err, None),
            SampleFormat::I16 => device.build_input_stream(
                &stream_cfg, move |d: &[i16], _: &_| handle(to_stereo(d, channels, loopback, |x| x as f32 / 32768.0)), err, None),
            SampleFormat::I32 => device.build_input_stream(
                &stream_cfg, move |d: &[i32], _: &_| handle(to_stereo(d, channels, loopback, |x| x as f32 / 2_147_483_648.0)), err, None),
            _ => Err(cpal::BuildStreamError::StreamConfigNotSupported),
        }
    };
    if !matches!(cfg.sample_format(), SampleFormat::F32 | SampleFormat::I16 | SampleFormat::I32) {
        return Err(format!("sample format {:?} not supported", cfg.sample_format()));
    }
    // Room for 100 ms in Windows' buffer: with the default one (about 20 ms) sound is lost whenever a game keeps
    // the PC so busy that this thread comes that late. (It still gets the sound every 10 ms.)
    let stream = match build(cpal::BufferSize::Fixed(rate / 10)) {
        Ok(s) => s,
        Err(first) => {
            // (Said only if the default one works: a device that cannot be opened at all, a microphone that Windows
            // keeps from ClipTool say, is tried again every RETRY and reported once.)
            let s = build(cpal::BufferSize::Default).map_err(|e| e.to_string())?;
            log::info!("audio buffer of 100 ms: {first}; with the default one");
            s
        }
    };
    stream.play().map_err(|e| e.to_string())?;
    log::info!("audio source {kind:?}: {name} ({channels} ch, {rate} Hz){}", if denoise.is_some() { ", noise suppression" } else { "" });
    Ok(Source {
        device: name,
        broken,
        default_id: default_id(loopback),
        devices: device_count(),
        _stream: Some(stream),
        ..Source::new(ring, kind)
    })
}

/// The sound of one process tree (game or app of the settings).
fn open_process(pid: u32, exe: String, kind: Kind) -> Result<Source, String> {
    capture_process(pid, kind).map(|(ring, cap)| process_source(pid, exe, kind, ring, cap))
}

fn capture_process(pid: u32, kind: Kind) -> Result<(Ring, ProcessCapture), String> {
    let ring = new_ring();
    let r = ring.clone();
    let cap = ProcessCapture::start(pid, Box::new(move |frames: &[[f32; 2]]| push(&r, frames)))?;
    log::info!("audio source {kind:?}: process {pid}");
    Ok((ring, cap))
}

fn process_source(pid: u32, exe: String, kind: Kind, ring: Ring, cap: ProcessCapture) -> Source {
    Source { pid, exe, _capture: Some(cap), ..Source::new(ring, kind) }
}

/// Test tone instead of a device (CLIPTOOL_TEST_AUDIO): game 440 Hz, voice 550 Hz, mic 660 Hz.
fn open_test(kind: Kind) -> Source {
    let ring = new_ring();
    let r = ring.clone();
    let run = Arc::new(AtomicBool::new(true));
    let go = run.clone();
    let freq = match kind { Kind::Game => 440.0, Kind::Voice => 550.0, Kind::Mic => 660.0 };
    std::thread::spawn(move || {
        let start = Instant::now();
        let mut n: u64 = 0;
        while go.load(Ordering::Relaxed) {
            let target = (start.elapsed().as_secs_f64() * RATE as f64) as u64;
            let frames: Vec<[f32; 2]> = (n..target)
                .map(|i| {
                    let v = (i as f64 / RATE as f64 * freq * std::f64::consts::TAU).sin() as f32 * 0.1;
                    [v, v]
                })
                .collect();
            n = target;
            push(&r, &frames);
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    Source { _test: Some(run), ..Source::new(ring, kind) }
}

/// The device of the settings (the one with that name, or the first whose name starts with it), else Windows'
/// default one; with its name.
fn find_device(name: &str, output: bool) -> Option<(Device, String)> {
    let host = cpal::default_host();
    if !name.is_empty() {
        // (By the name first, asked from Windows directly; the device itself is the one at the same place in cpal's
        // list, which asks Windows the same way. Asking every device what it can do, as cpal's lists of outputs and
        // inputs do, takes long, and the sound that is being recorded would wait for it.)
        for _ in 0..3 {
            let (Some(list), Ok(devices)) = (endpoint_list(), host.devices()) else { break };
            let devices: Vec<Device> = devices.collect();
            // (A device came or went in between: the places would not match. Also one that went while another came.)
            if devices.len() != list.len() || endpoint_list().as_ref() != Some(&list) {
                continue;
            }
            let fits = |(n, out): &(Option<String>, bool)| *out == output && n.as_deref().is_some_and(|n| n == name || n.starts_with(name));
            let found = list.into_iter().zip(devices).find(|(e, d)| {
                fits(e) && if output { d.default_output_config().is_ok() } else { d.default_input_config().is_ok() }
            });
            if let Some(((n, _), d)) = found {
                return Some((d, n.unwrap_or_default()));
            }
            break;
        }
        log::info!("audio device not found: {name}, using default");
    }
    let device = if output { host.default_output_device() } else { host.default_input_device() }?;
    Some((device, default_name(output).unwrap_or_default()))
}

/// Windows' audio endpoints that are plugged in and switched on, in the order in which cpal lists its devices
/// (`devices()` asks Windows the same way): name and whether it is an output. The name is None where Windows
/// cannot open the device's properties (some virtual or half-installed drivers): cpal's `name()` ends the app
/// there (`expect`, and panic = abort), so it is never asked.
fn endpoint_list() -> Option<Vec<(Option<String>, bool)>> {
    use windows::core::Interface;
    use windows::Win32::Media::Audio::{eAll, eRender, IMMEndpoint, DEVICE_STATE_ACTIVE};
    endpoints(|e| unsafe {
        let all = e.EnumAudioEndpoints(eAll, DEVICE_STATE_ACTIVE)?;
        let mut list = Vec::new();
        for i in 0..all.GetCount()? {
            let device = all.Item(i)?;
            let output = device.cast::<IMMEndpoint>().and_then(|p| p.GetDataFlow()).is_ok_and(|f| f == eRender);
            list.push((endpoint_name(&device), output));
        }
        Ok(list)
    })
}

/// The name Windows shows for an audio endpoint ("Speakers (Realtek Audio)").
fn endpoint_name(device: &windows::Win32::Media::Audio::IMMDevice) -> Option<String> {
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::System::Com::STGM_READ;
    let name = unsafe { device.OpenPropertyStore(STGM_READ).ok()?.GetValue(&PKEY_Device_FriendlyName).ok()? }.to_string();
    (!name.is_empty()).then_some(name)
}

/// Name of Windows' default device for output or input.
fn default_name(output: bool) -> Option<String> {
    use windows::Win32::Media::Audio::{eCapture, eConsole, eRender};
    endpoints(|e| unsafe { Ok(endpoint_name(&e.GetDefaultAudioEndpoint(if output { eRender } else { eCapture }, eConsole)?)) })
        .flatten()
}

/// Windows' audio endpoints, asked directly: cpal only tells names, and asking for those may end the app (see
/// `right_device`). COM as cpal sets it up on this thread, and given back again.
fn endpoints<T>(ask: impl FnOnce(&IMMDeviceEnumerator) -> windows::core::Result<T>) -> Option<T> {
    use windows::Win32::Media::Audio::MMDeviceEnumerator;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED};
    unsafe {
        // (A thread with the other kind of COM says RPC_E_CHANGED_MODE: usable all the same.)
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let answer = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL).and_then(|e| ask(&e));
        if com.is_ok() {
            CoUninitialize();
        }
        answer.ok()
    }
}

/// Endpoint ID of Windows' default device for output or input (None: there is none).
fn default_id(output: bool) -> Option<String> {
    use windows::Win32::Media::Audio::{eCapture, eConsole, eRender};
    use windows::Win32::System::Com::CoTaskMemFree;
    endpoints(|e| unsafe {
        let id = e.GetDefaultAudioEndpoint(if output { eRender } else { eCapture }, eConsole)?.GetId()?;
        let text = id.to_string().ok();
        CoTaskMemFree(Some(id.0 as *const std::ffi::c_void));
        Ok(text)
    })
    .flatten()
}

/// How many devices there are (outputs and inputs that are plugged in and switched on).
fn device_count() -> Option<u32> {
    use windows::Win32::Media::Audio::{eAll, DEVICE_STATE_ACTIVE};
    endpoints(|e| unsafe { e.EnumAudioEndpoints(eAll, DEVICE_STATE_ACTIVE)?.GetCount() })
}

/// Is the source on the device that should be used now? (`wanted`: the one from the settings, "" = the default
/// one of Windows.) Asked every 2 s, so without cpal's names: its `name()` ends the app when Windows cannot open
/// a device's properties (panic = abort), and asking each device takes long. Whether the default device is
/// another one now, its endpoint ID says; whether the one from the settings is back is asked (by name) only
/// when devices came or went.
fn right_device(s: &mut Source, wanted: &str, output: bool) -> bool {
    let fits = |n: &str| n == wanted || n.starts_with(wanted);
    if !wanted.is_empty() && fits(&s.device) {
        return true;
    }
    // On the default device (none is wanted, or the wanted one was not there): still the default one?
    if let Some(now) = default_id(output) {
        if s.default_id.as_deref() != Some(now.as_str()) {
            return false;
        }
    }
    if wanted.is_empty() {
        return true;
    }
    let count = device_count();
    if count == s.devices {
        return true;
    }
    s.devices = count;
    !endpoint_list().is_some_and(|l| l.iter().any(|(n, out)| *out == output && n.as_deref().is_some_and(|n| fits(n))))
}

/// The sound sources of a recording: opened, and opened again when a device was unplugged or another
/// one is the default one now. On the mixer's thread.
struct Sources {
    cfg: Config,
    apps: bool,
    game_pid: Option<u32>,
    list: Vec<Source>,
    /// Apps of the settings (`set_mix`) that were opened meanwhile (opening takes a moment, the sound must not wait):
    /// process, exe file.
    voices: (mpsc::Sender<(u32, String, Ring, ProcessCapture)>, mpsc::Receiver<(u32, String, Ring, ProcessCapture)>),
    /// Their processes, also those that could not be opened.
    tried: Vec<u32>,
    checked: Instant,
    checked_apps: Instant,
    /// When game sound and microphone could last not be opened.
    failed: [Option<Instant>; 2],
    /// What is missing was reported.
    told: bool,
}

impl Sources {
    fn open(cfg: Config, game_pid: Option<u32>, test: bool) -> Self {
        let apps = app_sound(&cfg);
        let now = Instant::now();
        let mut s = Sources { cfg, apps, game_pid, list: Vec::new(), voices: mpsc::channel(), tried: Vec::new(), checked: now, checked_apps: now, failed: [None; 2], told: false };
        if test {
            if s.cfg.game_audio {
                s.list.push(open_test(Kind::Game));
                if apps {
                    s.list.push(Source { exe: "test.exe".into(), ..open_test(Kind::Voice) });
                }
            }
            if s.cfg.mic {
                s.list.push(open_test(Kind::Mic));
            }
            return s;
        }
        s.open_game();
        s.open_mic();
        if s.wants_voices() {
            for (pid, exe) in app_roots(s.game_pid) {
                s.tried.push(pid);
                match open_process(pid, exe, Kind::Voice) {
                    Ok(v) => s.list.push(v),
                    Err(e) => log::warn!("app process {pid}: {e}"),
                }
            }
        }
        s
    }

    fn open_game(&mut self) {
        if !self.cfg.game_audio {
            return;
        }
        let game = match (self.apps, self.game_pid) {
            (true, Some(pid)) => open_process(pid, String::new(), Kind::Game)
                .map_err(|e| log::warn!("game sound of process {pid}: {e}; using the whole device"))
                .ok(),
            _ => None,
        };
        // Without a detected game (or if that failed): everything you hear.
        let game = game.or_else(|| {
            find_device(&self.cfg.game_audio_device, true)
                .ok_or_else(|| "no output device".to_string())
                .and_then(|(d, name)| open_device(&d, name, true, Kind::Game, None))
                .map_err(|e| self.report("game audio", &e))
                .ok()
        });
        self.list.extend(game);
    }

    fn open_mic(&mut self) {
        if !self.cfg.mic {
            return;
        }
        let denoise = match self.cfg.mic_denoise.as_str() { "strong" => Some(true), "normal" => Some(false), _ => None };
        let mic = find_device(&self.cfg.mic_device, false)
            .ok_or_else(|| "no microphone".to_string())
            .and_then(|(d, name)| open_device(&d, name, false, Kind::Mic, denoise))
            .map_err(|e| match crate::mic::access() {
                crate::mic::Access::Allowed => self.report("mic", &e),
                // (The page shows what to do about it.)
                a => self.report("mic", &format!("{e} (Windows privacy settings: microphone {})", a.name())),
            })
            .ok();
        self.list.extend(mic);
    }

    fn report(&self, what: &str, e: &str) {
        if !self.told {
            log::error!("{what}: {e}");
        }
    }

    /// The apps only next to a game's own sound (the device loopback has them already).
    fn wants_voices(&self) -> bool {
        self.apps && self.list.iter().any(|s| s.kind == Kind::Game && s._capture.is_some())
    }

    /// Every now and then: is everything still there?
    fn check(&mut self) {
        while let Ok((pid, exe, ring, cap)) = self.voices.1.try_recv() {
            // (Not if the game's own sound gave way to the whole device's meanwhile: that has the apps. And not
            // if the app was taken off the list or ended meanwhile.)
            if self.wants_voices() && self.tried.contains(&pid) {
                self.list.push(process_source(pid, exe, Kind::Voice, ring, cap));
            }
        }
        if self.checked.elapsed() < CHECK {
            return;
        }
        self.checked = Instant::now();
        self.told = true;
        for (i, kind, on) in [(0, Kind::Game, self.cfg.game_audio), (1, Kind::Mic, self.cfg.mic)] {
            if !on || self.failed[i].is_some_and(|t| t.elapsed() < RETRY) {
                continue;
            }
            let (wanted, output) = match kind {
                Kind::Mic => (self.cfg.mic_device.clone(), false),
                _ => (self.cfg.game_audio_device.clone(), true),
            };
            let fine = self.list.iter_mut().find(|s| s.kind == kind).is_some_and(|s| {
                if s._capture.is_some() {
                    !s.stopped()
                } else {
                    !s.broken.load(Ordering::SeqCst) && right_device(s, &wanted, output)
                }
            });
            if !fine {
                let there = self.list.len();
                self.list.retain(|s| s.kind != kind);
                if there != self.list.len() {
                    log::info!("audio source {kind:?}: another device, or it is gone");
                }
                if kind == Kind::Mic { self.open_mic() } else { self.open_game() }
                self.failed[i] = (!self.list.iter().any(|s| s.kind == kind)).then(Instant::now);
            }
        }
        if !self.wants_voices() {
            // (The game's own sound could not be opened again, and the whole device has the apps already.)
            self.list.retain(|s| s.kind != Kind::Voice);
            self.tried.clear();
        } else if self.checked_apps.elapsed() >= CHECK_APPS {
            self.checked_apps = Instant::now();
            let roots = app_roots(self.game_pid);
            let now: Vec<u32> = roots.iter().map(|r| r.0).collect();
            // A capture that stopped by itself is opened again, as long as its app runs.
            let stopped: Vec<u32> = self.list.iter().filter(|s| s.kind == Kind::Voice && s.stopped()).map(|s| s.pid).collect();
            for pid in &stopped {
                log::info!("app process {pid}: its sound stopped, opening it again");
            }
            self.list.retain(|s| s.kind != Kind::Voice || (now.contains(&s.pid) && !stopped.contains(&s.pid)));
            self.tried.retain(|p| now.contains(p) && !stopped.contains(p));
            for (pid, exe) in roots {
                if self.tried.contains(&pid) {
                    continue;
                }
                self.tried.push(pid);
                let tx = self.voices.0.clone();
                std::thread::spawn(move || match capture_process(pid, Kind::Voice) {
                    Ok((ring, cap)) => {
                        let _ = tx.send((pid, exe, ring, cap));
                    }
                    Err(e) => log::warn!("app process {pid}: {e}"),
                });
            }
        }
    }
}

/// The programs whose sound is in the clip besides the game (Config::sound_apps). The settings change it while a
/// recording runs: it takes the new ones within CHECK_APPS.
static SOUND_APPS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// How loud game, microphone and each app are in the clip (1.0: as they play).
#[derive(Clone, Debug, PartialEq)]
struct Volumes {
    game: f32,
    mic: f32,
    apps: Vec<(String, f32)>,
}

impl Volumes {
    fn of(cfg: &Config) -> Self {
        let apps = crate::config::clean_sound_volumes(&cfg.sound_volumes).into_iter().collect();
        let fine = |v: f32| if v.is_finite() { v.clamp(0.0, 4.0) } else { 1.0 };
        Volumes { game: fine(cfg.game_volume), mic: fine(cfg.mic_volume), apps }
    }

    fn get(&self, kind: Kind, exe: &str) -> f32 {
        match kind {
            Kind::Game => self.game,
            Kind::Mic => self.mic,
            Kind::Voice => self.apps.iter().find(|(e, _)| e == exe).map_or(1.0, |a| a.1),
        }
    }
}

/// The volumes of the settings, and how often they were set: a recording takes new ones at once (a fader is not
/// worth a restart, it would throw away the buffer).
static VOLUMES: Mutex<Volumes> = Mutex::new(Volumes { game: 1.0, mic: 1.0, apps: Vec::new() });
static VOLUMES_SET: AtomicUsize = AtomicUsize::new(0);

/// The apps in the clip and the volumes of the settings, for the recordings now and later.
pub fn set_mix(cfg: &Config) {
    *SOUND_APPS.lock().unwrap() = crate::config::clean_sound_apps(&cfg.sound_apps);
    *VOLUMES.lock().unwrap() = Volumes::of(cfg);
    VOLUMES_SET.fetch_add(1, Ordering::SeqCst);
}

/// All processes: (id, parent, exe file in lower case).
pub fn processes() -> Vec<(u32, u32, String)> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut list: Vec<(u32, u32, String)> = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return Vec::new() };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                list.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..len]).to_lowercase()));
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    list
}

/// The apps of the settings that run (`game`: the game's process): their root processes (the child processes
/// that play the sound are part of the captured tree). Not ClipTool, not the game, and not a program the game
/// was started from (a launcher): the game's sound is in its tree, it would be there twice.
/// With their exe files.
fn app_roots(game: Option<u32>) -> Vec<(u32, String)> {
    let apps = SOUND_APPS.lock().unwrap().clone();
    if apps.is_empty() {
        return Vec::new();
    }
    let list = processes();
    roots(&list, &apps, game, started)
        .into_iter()
        .map(|pid| (pid, list.iter().find(|e| e.0 == pid).map(|e| e.2.clone()).unwrap_or_default()))
        .collect()
}

/// When process `pid` started (FILETIME), 0 if Windows does not say.
fn started(pid: u32) -> u64 {
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return 0 };
        let (mut created, mut exited, mut kernel, mut user) =
            (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let ok = GetProcessTimes(h, &mut created, &mut exited, &mut kernel, &mut user).is_ok();
        let _ = CloseHandle(h);
        if ok {
            (created.dwHighDateTime as u64) << 32 | created.dwLowDateTime as u64
        } else {
            0
        }
    }
}

/// `born`: when a process started (0: not known).
fn roots(list: &[(u32, u32, String)], apps: &[String], game: Option<u32>, born: impl Fn(u32) -> u64) -> Vec<u32> {
    let is_app = |name: &str| apps.iter().any(|a| a == name);
    let entry = |pid: u32| list.iter().find(|(p, _, _)| *p == pid);
    // `pid` and the processes above it (at most 64: ids are used again, parents can form a loop). Windows gives an
    // ended process's id to new processes: a "parent" that started after its child is another process, the chain
    // ends there (or a program whose starter has ended would count as a child of an unrelated one).
    let chain = |pid: u32| {
        let mut up = vec![pid];
        while up.len() < 64 {
            let child = up[up.len() - 1];
            let Some(&(_, parent, _)) = entry(child) else { break };
            if parent == 0 || up.contains(&parent) || entry(parent).is_none() {
                break;
            }
            let (b_child, b_parent) = (born(child), born(parent));
            if b_child != 0 && b_parent != 0 && b_parent > b_child {
                break;
            }
            up.push(parent);
        }
        up
    };
    // The game and the processes above it.
    let above: Vec<u32> = game.filter(|g| *g != 0).map(&chain).unwrap_or_default();
    let me = std::process::id();
    let captured = |pid: u32, name: &str| is_app(name) && pid != me && !above.contains(&pid);
    list.iter()
        .filter(|(pid, _, name)| {
            // (Not below one that is captured, even through other programs: it is in that tree. A launcher of the
            // game is not captured.)
            captured(*pid, name)
                && !chain(*pid)[1..].iter().any(|p| entry(*p).is_some_and(|(_, _, n)| captured(*p, n)))
        })
        .map(|(pid, _, _)| *pid)
        .collect()
}

/// Programs that have sound open on an output device now (playing it or ready to): the settings page offers them
/// for the clip. Exe files in lower case, without ClipTool, parts of Windows and the process `game` (its sound
/// is in the clip anyway).
pub fn playing_apps(game: Option<u32>) -> Vec<String> {
    use windows::core::Interface;
    use windows::Win32::Media::Audio::{eRender, IAudioSessionControl2, IAudioSessionManager2, DEVICE_STATE_ACTIVE};
    use windows::Win32::System::Com::CLSCTX_ALL;
    let pids: Vec<u32> = endpoints(|e| unsafe {
        let mut pids = Vec::new();
        let devices = e.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..devices.GetCount()? {
            let Ok(manager) = devices.Item(i).and_then(|d| d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)) else { continue };
            let Ok(sessions) = manager.GetSessionEnumerator() else { continue };
            for j in 0..sessions.GetCount().unwrap_or(0) {
                let pid = sessions.GetSession(j).and_then(|s| s.cast::<IAudioSessionControl2>()).and_then(|s| s.GetProcessId());
                pids.extend(pid.ok());
            }
        }
        Ok(pids)
    })
    .unwrap_or_default();
    let list = processes();
    let me = std::process::id();
    const NOT: [&str; 6] = ["cliptool.exe", "msedgewebview2.exe", "ffmpeg.exe", "svchost.exe", "audiodg.exe", "explorer.exe"];
    let mut out: Vec<String> = Vec::new();
    for pid in pids.into_iter().filter(|p| *p != 0 && *p != me && Some(*p) != game) {
        if let Some((_, _, name)) = list.iter().find(|(p, _, _)| *p == pid) {
            if !NOT.contains(&name.as_str()) && !out.contains(name) {
                out.push(name.clone());
            }
        }
    }
    out.sort();
    out
}

/// The highest level of each channel (0 to 1).
fn peak(frames: &[[f32; 2]]) -> [f32; 2] {
    frames.iter().fold([0f32; 2], |p, f| [p[0].max(finite(f[0]).abs()), p[1].max(finite(f[1]).abs())])
}

/// Levels of the running recording since the page last asked (see `levels`).
struct Live {
    at: Option<Instant>,
    game: [f32; 2],
    mic: [f32; 2],
    apps: Vec<(String, [f32; 2])>,
}

impl Live {
    fn note(&mut self, kind: Kind, exe: &str, p: [f32; 2]) {
        let up = |a: &mut [f32; 2]| *a = [a[0].max(p[0]), a[1].max(p[1])];
        match kind {
            Kind::Game => up(&mut self.game),
            Kind::Mic => up(&mut self.mic),
            Kind::Voice => match self.apps.iter_mut().find(|(e, _)| e == exe) {
                Some((_, a)) => up(a),
                None => self.apps.push((exe.to_string(), p)),
            },
        }
    }
}

static LIVE: Mutex<Live> = Mutex::new(Live { at: None, game: [0.0; 2], mic: [0.0; 2], apps: Vec::new() });
/// When the page last asked for the levels (ms after CLOCK, 0: never): only then the recording notes them.
static WATCHED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CLOCK: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

fn clock_ms() -> u64 {
    CLOCK.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

fn watched() -> bool {
    let w = WATCHED.load(Ordering::Relaxed);
    w != 0 && clock_ms().saturating_sub(w) < 2000
}

/// Levels for the mixer of the settings page, each [left, right] from 0 to 1, before the volume.
#[derive(serde::Serialize, Debug, Default)]
pub struct Levels {
    /// From the running recording (what goes into the clip), else from Windows' meters of the apps.
    pub live: bool,
    /// None: not known now (the microphone is only measured while recording).
    pub game: Option<[f32; 2]>,
    pub mic: Option<[f32; 2]>,
    /// By exe file.
    pub apps: std::collections::BTreeMap<String, [f32; 2]>,
}

/// `game`: process of the detected game; `whole`: the game's sound is everything you hear (audio_source "system", or
/// no game detected).
pub fn levels(game: Option<u32>, whole: bool) -> Levels {
    WATCHED.store(clock_ms(), Ordering::Relaxed);
    let mut out = Levels::default();
    {
        let mut l = LIVE.lock().unwrap();
        if l.at.is_some_and(|t| t.elapsed() < Duration::from_millis(400)) {
            out.live = true;
            out.game = Some(std::mem::take(&mut l.game));
            out.mic = Some(std::mem::take(&mut l.mic));
            out.apps = std::mem::take(&mut l.apps).into_iter().collect();
        } else {
            *l = Live { at: None, game: [0.0; 2], mic: [0.0; 2], apps: Vec::new() };
        }
    }
    // The apps that are not recorded (not in the clip, or no recording), and the game without a recording.
    let sessions = session_peaks();
    let list = cached_processes();
    let name = |pid: u32| list.iter().find(|e| e.0 == pid).map(|e| e.2.as_str());
    let me = std::process::id();
    let mut game_peak: Option<[f32; 2]> = None;
    for (pid, p) in sessions {
        if pid == 0 || pid == me {
            continue;
        }
        if whole || game.is_some_and(|g| in_tree(&list, pid, g)) {
            let g = game_peak.get_or_insert([0.0; 2]);
            *g = [g[0].max(p[0]), g[1].max(p[1])];
        }
        if let Some(exe) = name(pid) {
            if !out.live || !out.apps.contains_key(exe) {
                let a = out.apps.entry(exe.to_string()).or_insert([0.0; 2]);
                *a = [a[0].max(p[0]), a[1].max(p[1])];
            }
        }
    }
    if !out.live {
        out.game = game_peak.or((whole || game.is_some()).then_some([0.0; 2]));
    }
    out
}

/// Is `pid` the process `root` or started by it (also through others)?
fn in_tree(list: &[(u32, u32, String)], pid: u32, root: u32) -> bool {
    let mut p = pid;
    for _ in 0..64 {
        if p == root {
            return true;
        }
        match list.iter().find(|e| e.0 == p) {
            Some(&(_, parent, _)) if parent != 0 && parent != p => p = parent,
            _ => return false,
        }
    }
    false
}

/// The process list, at most 2 s old (the page asks for levels many times a second).
fn cached_processes() -> Vec<(u32, u32, String)> {
    static CACHE: Mutex<Option<(Instant, Vec<(u32, u32, String)>)>> = Mutex::new(None);
    let mut c = CACHE.lock().unwrap();
    if !c.as_ref().is_some_and(|(t, _)| t.elapsed() < Duration::from_secs(2)) {
        *c = Some((Instant::now(), processes()));
    }
    c.as_ref().map(|(_, l)| l.clone()).unwrap_or_default()
}

/// Windows' meter of every sound session on an output device: (process, [left, right] 0 to 1). Read by a thread of
/// its own while the page asks for them (see `meter_thread`); the first answer is empty.
fn session_peaks() -> Vec<(u32, [f32; 2])> {
    if !METER_THREAD.swap(true, Ordering::SeqCst)
        && std::thread::Builder::new().name("audio-meters".into()).spawn(meter_thread).is_err()
    {
        METER_THREAD.store(false, Ordering::SeqCst);
    }
    PEAKS.lock().unwrap().clone()
}

/// The meters' last values (see `meter_thread`).
static PEAKS: Mutex<Vec<(u32, [f32; 2])>> = Mutex::new(Vec::new());
/// `meter_thread` runs.
static METER_THREAD: AtomicBool = AtomicBool::new(false);

/// Reads the sessions' meters every 50 ms while the page shows the mixer, and ends 2 s after it stopped asking.
/// The devices and their sessions are listed anew only every 2 s: doing that for every answer, many times a
/// second, kept Windows' sound service busy.
fn meter_thread() {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    {
        let mut meters = Vec::new();
        let mut listed: Option<Instant> = None;
        while watched() {
            if !listed.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
                meters = session_meters();
                listed = Some(Instant::now());
            }
            let peaks = meters.iter().map(|(pid, m)| (*pid, meter_peak(m))).collect();
            *PEAKS.lock().unwrap() = peaks;
            std::thread::sleep(Duration::from_millis(50));
        }
        PEAKS.lock().unwrap().clear();
    }
    if com.is_ok() {
        unsafe { CoUninitialize() };
    }
    METER_THREAD.store(false, Ordering::SeqCst);
}

/// The meters of the sound sessions on the output devices, with their processes.
fn session_meters() -> Vec<(u32, windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation)> {
    use windows::core::Interface;
    use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
    use windows::Win32::Media::Audio::{eRender, IAudioSessionControl2, IAudioSessionManager2, DEVICE_STATE_ACTIVE};
    use windows::Win32::System::Com::CLSCTX_ALL;
    endpoints(|e| unsafe {
        let mut out = Vec::new();
        let devices = e.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..devices.GetCount()? {
            let Ok(manager) = devices.Item(i).and_then(|d| d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)) else { continue };
            let Ok(sessions) = manager.GetSessionEnumerator() else { continue };
            for j in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(session) = sessions.GetSession(j) else { continue };
                let Ok(pid) = session.cast::<IAudioSessionControl2>().and_then(|s| s.GetProcessId()) else { continue };
                let Ok(meter) = session.cast::<IAudioMeterInformation>() else { continue };
                out.push((pid, meter));
            }
        }
        Ok(out)
    })
    .unwrap_or_default()
}

/// [left, right] of a session's meter, 0 to 1.
fn meter_peak(meter: &windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation) -> [f32; 2] {
    unsafe {
        let count = meter.GetMeteringChannelCount().unwrap_or(0) as usize;
        let mut values = vec![0f32; count.clamp(1, 32)];
        let p = if count >= 1 && meter.GetChannelsPeakValues(&mut values).is_ok() {
            [values[0], values[count.min(2) - 1]]
        } else {
            let v = meter.GetPeakValue().unwrap_or(0.0);
            [v, v]
        };
        [finite(p[0]).clamp(0.0, 1.0), finite(p[1]).clamp(0.0, 1.0)]
    }
}

pub fn enabled(cfg: &Config) -> bool {
    cfg.game_audio || cfg.mic
}

/// Game sound only from the game's processes (and the apps of the settings apart), not the whole device.
pub fn app_sound(cfg: &Config) -> bool {
    cfg.game_audio && cfg.audio_source == "apps" && crate::proc_audio::supported()
}

/// Extra tracks for game sound and microphone only make sense when both are recorded.
pub fn separate_tracks(cfg: &Config) -> bool {
    cfg.separate_tracks && cfg.game_audio && cfg.mic
}

/// Channels sent to ffmpeg: 2 (mix), 6 (mix, game, mic) or 8 (mix, game, mic, apps).
pub fn channels(cfg: &Config) -> u32 {
    match (separate_tracks(cfg), app_sound(cfg)) {
        (false, _) => 2,
        (true, false) => 6,
        (true, true) => 8,
    }
}

pub type Sink = Box<dyn FnMut(&[u8]) -> io::Result<()> + Send>;

/// Captures the configured sources and hands PCM (f32le, 48 kHz) to a sink: the stereo mix,
/// followed by game, microphone and voice chat as their own stereo pairs (see `channels`).
pub struct AudioMixer {
    running: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl AudioMixer {
    /// `game_pid`: process of the detected game (its sound only, with audio_source "apps").
    pub fn start(cfg: &Config, game_pid: Option<u32>, sink: Sink) -> Self {
        let running = Arc::new(AtomicBool::new(true));
        let (mut feed, outlet) = feed(MAX_WAITING);
        let cfg = cfg.clone();
        let test = crate::util::test_env("CLIPTOOL_TEST_AUDIO").is_some();

        // Sources are created and kept on this thread.
        let run = running.clone();
        let mix = std::thread::Builder::new()
            .name("audio-mix".into())
            .spawn(move || {
                let channels = channels(&cfg) as usize;
                // (Set again by the settings while it runs. Also the first time: they may have been set after `cfg` was
                // read, while the recording started. Not set at all in unit tests.)
                let mut set = 0;
                let mut volumes = Volumes::of(&cfg);
                let mut sources = Sources::open(cfg, game_pid, test);
                // What the sources caught while the others were being opened is from before the start: it would
                // stay late by that much.
                for s in &sources.list {
                    s.ring.lock().unwrap().clear();
                }
                let start = Instant::now();
                let mut produced: u64 = 0;
                let (mut game, mut voice, mut mic, mut one) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
                // The mix, then game, microphone and voice chat on their own.
                let mut limits = [Limiter::new(); 4];
                // (Late by more than MAX_STEP, sound would be skipped. The work is small.)
                unsafe {
                    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
                }
                while run.load(Ordering::Relaxed) {
                    let target = (start.elapsed().as_secs_f64() * RATE as f64) as u64;
                    let mut n = (target - produced) as usize;
                    if n < (RATE / 100) as usize {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    if n > MAX_STEP {
                        feed.skip((n - MAX_STEP) * channels * 4);
                        produced += (n - MAX_STEP) as u64;
                        n = MAX_STEP;
                    }
                    for v in [&mut game, &mut voice, &mut mic] {
                        v.clear();
                        v.resize(n, [0f32; 2]);
                    }
                    if VOLUMES_SET.load(Ordering::SeqCst) != set {
                        set = VOLUMES_SET.load(Ordering::SeqCst);
                        volumes = VOLUMES.lock().unwrap().clone();
                    }
                    // The levels as the sources deliver them (before the volume: the page shows its faders on them).
                    let mut live = watched().then(|| LIVE.lock().unwrap());
                    for s in &mut sources.list {
                        let dst = match s.kind { Kind::Game => &mut game, Kind::Voice => &mut voice, Kind::Mic => &mut mic };
                        one.clear();
                        one.resize(n, [0f32; 2]);
                        take(&mut s.ring.lock().unwrap(), &mut one, 1.0, &mut s.level);
                        // A new volume is faded to over the block: a jump would click.
                        let volume = volumes.get(s.kind, &s.exe);
                        let from = s.gain.unwrap_or(volume);
                        s.gain = Some(volume);
                        let step = (volume - from) / n as f32;
                        for (i, (d, f)) in dst.iter_mut().zip(&one).enumerate() {
                            let g = from + step * (i + 1) as f32;
                            d[0] += f[0] * g;
                            d[1] += f[1] * g;
                        }
                        if let Some(l) = live.as_mut() {
                            l.note(s.kind, &s.exe, peak(&one));
                        }
                    }
                    if let Some(l) = live.as_mut() {
                        l.at = Some(Instant::now());
                    }
                    drop(live);
                    let mut bytes = Vec::with_capacity(n * channels * 4);
                    let mut put = |v: [f32; 2]| {
                        for x in v {
                            bytes.extend_from_slice(&x.clamp(-1.0, 1.0).to_le_bytes());
                        }
                    };
                    for i in 0..n {
                        put(limits[0].apply(game[i][0] + voice[i][0] + mic[i][0], game[i][1] + voice[i][1] + mic[i][1]));
                        if channels >= 6 {
                            put(limits[1].apply(game[i][0], game[i][1]));
                            put(limits[2].apply(mic[i][0], mic[i][1]));
                        }
                        if channels == 8 {
                            put(limits[3].apply(voice[i][0], voice[i][1]));
                        }
                    }
                    if !feed.push(bytes) {
                        break;
                    }
                    produced += n as u64;
                    if !test {
                        sources.check();
                    }
                }
                for s in &sources.list {
                    if let Some(t) = &s._test {
                        t.store(false, Ordering::Relaxed);
                    }
                }
            })
            .expect("spawn audio thread");

        let run = running.clone();
        let write = std::thread::Builder::new()
            .name("audio-write".into())
            .spawn(move || {
                if outlet.run(STARTUP_SYNC, sink).is_err() {
                    // (After `halt`, ffmpeg was ended on purpose.)
                    if run.swap(false, Ordering::Relaxed) {
                        log::warn!("audio sink closed");
                    } else {
                        log::debug!("audio sink closed after halt");
                    }
                }
            })
            .expect("spawn audio writer");

        Self { running, threads: vec![mix, write] }
    }

    /// Let the threads end, without waiting for them: before ffmpeg is ended on purpose, so that its closed
    /// input does not count as an error. `stop` waits for them.
    pub fn halt(&self) {
        self.running.store(false, Ordering::Relaxed);
    }

    pub fn stop(mut self) {
        self.halt();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mixer's volumes and levels.
    #[test]
    fn volumes_and_levels() {
        let cfg = Config {
            game_volume: 0.5,
            mic_volume: f32::NAN,
            sound_volumes: [("discord.exe".to_string(), 0.25), ("loud.exe".to_string(), 7.0)].into_iter().collect(),
            ..Config::default()
        };
        let v = Volumes::of(&cfg);
        assert_eq!((v.get(Kind::Game, ""), v.get(Kind::Mic, "")), (0.5, 1.0));
        assert_eq!((v.get(Kind::Voice, "discord.exe"), v.get(Kind::Voice, "loud.exe")), (0.25, 2.0));
        assert_eq!(v.get(Kind::Voice, "spotify.exe"), 1.0, "an app without a volume: as it plays");
        assert_eq!(peak(&[[0.5, -0.25], [-0.75, 0.1], [f32::NAN, 0.0]]), [0.75, 0.25]);
        let mut l = Live { at: None, game: [0.0; 2], mic: [0.0; 2], apps: Vec::new() };
        l.note(Kind::Voice, "a.exe", [0.1, 0.2]);
        l.note(Kind::Voice, "a.exe", [0.3, 0.1]);
        l.note(Kind::Game, "", [0.4, 0.4]);
        assert_eq!((l.apps, l.game, l.mic), (vec![("a.exe".to_string(), [0.3, 0.2])], [0.4, 0.4], [0.0; 2]));
        let list = vec![p3(10, 1, "game.exe"), p3(11, 10, "helper.exe"), p3(12, 1, "x.exe"), p3(13, 13, "self.exe")];
        assert!(in_tree(&list, 10, 10) && in_tree(&list, 11, 10) && !in_tree(&list, 12, 10) && !in_tree(&list, 13, 10));
        // Asking Windows: the game's level is known (everything you hear), the microphone's only while recording.
        let lv = levels(None, true);
        assert!(lv.game.is_some() && (lv.live || lv.mic.is_none()));
    }

    fn p3(pid: u32, parent: u32, name: &str) -> (u32, u32, String) {
        (pid, parent, name.to_string())
    }

    /// Which processes of the apps of the settings are captured.
    #[test]
    fn apps_of_the_settings() {
        let apps: Vec<String> = ["discord.exe", "spotify.exe", "launcher.exe"].map(String::from).to_vec();
        let p = |pid: u32, parent: u32, name: &str| (pid, parent, name.to_string());
        let list = vec![
            p(10, 1, "discord.exe"), p(11, 10, "discord.exe"), p(12, 10, "discord.exe"), p(20, 1, "spotify.exe"),
            p(30, 1, "launcher.exe"), p(31, 30, "game.exe"), p(40, 1, "chrome.exe"), p(std::process::id(), 1, "spotify.exe"),
        ];
        let sorted = |mut v: Vec<u32>| { v.sort(); v };
        let roots = |list: &[(u32, u32, String)], apps: &[String], game: Option<u32>| roots(list, apps, game, |_| 0);
        // Not the child processes (in the captured tree already), not the game's launcher, not ClipTool itself.
        assert_eq!(sorted(roots(&list, &apps, Some(31))), vec![10, 20]);
        assert_eq!(sorted(roots(&list, &apps, None)), vec![10, 20, 30]);
        assert!(roots(&list, &[], None).is_empty());
        // A listed child of the game's launcher: the launcher is not captured, so the child is.
        let steam = vec![p(50, 1, "steam.exe"), p(51, 50, "steamwebhelper.exe"), p(52, 50, "game.exe")];
        let both: Vec<String> = ["steam.exe", "steamwebhelper.exe"].map(String::from).to_vec();
        assert_eq!(roots(&steam, &both, Some(52)), vec![51]);
        // Parents in a loop (process ids are used again) end all the same.
        let looped = vec![p(5, 6, "a.exe"), p(6, 5, "b.exe")];
        assert!(roots(&looped, &["a.exe".to_string()], Some(6)).is_empty());
        // Below a captured one through a program that is not listed: in its tree already.
        let deep = vec![p(60, 1, "discord.exe"), p(61, 60, "helper.exe"), p(62, 61, "spotify.exe")];
        assert_eq!(roots(&deep, &apps, None), vec![60]);
        // Windows gives ended processes' ids to new ones. Discord's starter (100) has ended, its id now belongs to
        // a child of Discord (200): Discord is still captured, not taken for a child of its own child.
        let times = |list: Vec<(u32, u32, String, u64)>| {
            let born: Vec<(u32, u64)> = list.iter().map(|e| (e.0, e.3)).collect();
            let list: Vec<(u32, u32, String)> = list.into_iter().map(|e| (e.0, e.1, e.2)).collect();
            (list, move |pid: u32| born.iter().find(|b| b.0 == pid).map_or(0, |b| b.1))
        };
        let (list, born) = times(vec![(200, 100, "discord.exe".into(), 50), (100, 200, "discord.exe".into(), 60), (201, 200, "discord.exe".into(), 70)]);
        assert_eq!(super::roots(&list, &apps, None, &born), vec![200]);
        // The same for the game's ended starter: its id on a child of Discord does not make Discord a launcher.
        let (list, born) = times(vec![
            (10, 1, "discord.exe".into(), 5), (99, 10, "discord.exe".into(), 150), (31, 99, "game.exe".into(), 100),
        ]);
        assert_eq!(super::roots(&list, &apps, Some(31), &born), vec![10]);
        // Not known when they started: as before.
        assert!(super::roots(&list, &apps, Some(31), |_| 0).is_empty());
        // Asking Windows: this process started before now, 0 for one that is not there.
        assert!(started(std::process::id()) > 0 && started(0) == 0);
        // Asking Windows works (what plays depends on the PC).
        let playing = playing_apps(None);
        assert!(playing.iter().all(|a| a == &a.to_lowercase() && a != "cliptool.exe"), "{playing:?}");
    }

    fn rms(v: &[[f32; 2]]) -> f32 {
        (v.iter().map(|f| f[0] * f[0]).sum::<f32>() / v.len().max(1) as f32).sqrt()
    }

    /// Steady background noise (fan, hum, room: falls off towards high frequencies, like the
    /// noise here) is taken out almost completely.
    /// ffmpeg does not read for a while: what fits waits, the rest becomes silence, and every
    /// piece that was kept comes out at its time.
    #[test]
    fn sound_keeps_its_time_through_a_pause() {
        let (mut feed, outlet) = feed(8);
        let open = Arc::new(AtomicBool::new(false));
        let got: Arc<Mutex<Vec<u8>>> = Arc::default();
        let (o, g) = (open.clone(), got.clone());
        let t = std::thread::spawn(move || {
            outlet.run(Duration::ZERO, Box::new(move |d: &[u8]| {
                while !o.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                g.lock().unwrap().extend_from_slice(d);
                Ok(())
            }))
        });
        let piece = |n: u32| n.to_le_bytes().repeat(5); // piece n is full of its number, 1 and up
        for n in 1..=100_000 {
            assert!(feed.push(piece(n)));
        }
        assert!(feed.missing > 99_000 * 20, "nearly all of it did not fit: {}", feed.missing);
        assert!(feed.waiting.load(Ordering::SeqCst) <= 8);
        open.store(true, Ordering::SeqCst);
        for n in 100_001..=100_300 {
            std::thread::sleep(Duration::from_micros(300));
            assert!(feed.push(piece(n)));
        }
        drop(feed);
        t.join().unwrap().unwrap();
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 100_300 * 20, "not a byte more or less");
        let mut kept = 0;
        for (i, p) in got.chunks(20).enumerate() {
            let n = u32::from_le_bytes(p[..4].try_into().unwrap());
            assert!(n == 0 || n == i as u32 + 1, "piece {} at the place of {}", n, i + 1);
            kept += (n != 0) as usize;
            assert!(p.chunks(4).all(|x| x == &p[..4]));
        }
        assert!(kept > 250, "{kept} pieces");
        assert!(got[got.len() - 20..].iter().any(|b| *b != 0), "the newest sound is there");
    }

    /// A device's clock is never exactly the PC's: no crackling, and it does not drift away.
    #[test]
    fn clocks_that_differ() {
        // `ppm`: how much faster the device is. Ten minutes in steps of 10 ms.
        let drift = |ppm: f64, start: usize| {
            let mut q: VecDeque<[f32; 2]> = (0..start).map(|_| [0.5; 2]).collect();
            let mut level = Level::default();
            let (mut given, mut zeros, mut most) = (0u64, 0usize, 0usize);
            for step in 1..=60_000u64 {
                let due = (step as f64 * 480.0 * (1.0 + ppm / 1e6)) as u64;
                for _ in given..due {
                    q.push_back([0.5; 2]);
                }
                given = due;
                let mut dst = vec![[0f32; 2]; 480];
                take(&mut q, &mut dst, 1.0, &mut level);
                zeros += dst.iter().filter(|f| f[0] != 0.5).count();
                most = most.max(q.len());
            }
            (zeros, most)
        };
        assert_eq!(drift(0.0, 0).0, 0);
        assert_eq!(drift(-50.0, 0).0, 0, "no gaps with a slow clock");
        let (zeros, most) = drift(50.0, 0);
        assert!(zeros == 0 && most < AHEAD + 600, "{zeros} {most}");
        let (zeros, most) = drift(500.0, 11_000);
        assert!(zeros == 0 && most <= 11_100, "{zeros} {most}");
        // A source that says nothing is silent.
        let mut dst = vec![[0f32; 2]; 480];
        take(&mut VecDeque::new(), &mut dst, 1.0, &mut Level::default());
        assert!(dst.iter().all(|f| *f == [0.0; 2]));
        // It stopped in the middle: the rest is silence, not a tone that stays.
        let mut q: VecDeque<[f32; 2]> = vec![[0.5; 2]; 100].into();
        take(&mut q, &mut dst, 1.0, &mut Level::default());
        assert!(dst[99] == [0.5; 2] && dst[100] == [0.0; 2]);
        // The volume counts, and what is there already stays.
        let mut dst = vec![[0.25f32; 2]; 4];
        take(&mut vec![[0.5; 2]; 4].into(), &mut dst, 0.5, &mut Level::default());
        assert_eq!(dst, vec![[0.5; 2]; 4]);
    }

    /// A source that waits for good (it came back from a hiccup with all it had) comes back to LEVEL, little by
    /// little and without a gap; a device that delivers 100 ms at once loses nothing.
    #[test]
    fn a_source_that_waits_for_good_comes_back() {
        // A minute in steps of 10 ms; every `every` steps the source delivers what is due. The frames carry their
        // number (from 1): silence shows as 0, a dropped frame as a step of more than 1.
        let run = |start: usize, every: usize| {
            let mut q: VecDeque<[f32; 2]> = (1..=start).map(|i| [i as f32; 2]).collect();
            let (mut next, mut level, mut out) = (start as f32 + 1.0, Level::default(), Vec::new());
            for step in 0..6000 {
                if step % every == 0 {
                    for _ in 0..480 * every {
                        q.push_back([next; 2]);
                        next += 1.0;
                    }
                }
                let mut dst = vec![[0f32; 2]; 480];
                take(&mut q, &mut dst, 1.0, &mut level);
                out.extend(dst.iter().map(|f| f[0]));
            }
            let gaps = out.iter().filter(|v| **v == 0.0).count();
            assert!(out.windows(2).all(|w| w[1] > w[0]), "in order");
            let dropped = (next as usize - 1 - q.len()) - out.len();
            (q.len(), gaps, dropped)
        };
        // 80 ms ahead for good: back to LEVEL, without a gap.
        assert_eq!(run(3840, 1), (LEVEL, 0, 3840 - LEVEL));
        // 100 ms at once (a Bluetooth device, say): nothing is dropped.
        assert_eq!(run(0, 10), (0, 0, 0));
    }

    /// The loopback of a surround device keeps the centre (voices) and the rear, not the LFE; sound only in front
    /// stays as loud as it was, and nothing goes beyond full scale. Microphones give their first two channels, as
    /// before.
    #[test]
    fn surround_into_stereo() {
        let near = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6;
        // 5.1: front left and right, centre, LFE, back left and right.
        assert!(near(stereo(&[0.0, 0.0, 1.0, 0.0, 0.0, 0.0], true), [SIDE, SIDE]), "the centre on both sides");
        assert_eq!(stereo(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0], true), [0.0, 0.0], "no LFE");
        assert!(near(stereo(&[0.0, 0.0, 0.0, 0.0, 0.0, 1.0], true), [0.0, SIDE]), "back right stays right");
        // Only in front (music or a call): as loud as before, up to full scale.
        for n in [4, 6, 8] {
            let mut c = vec![0.0; n];
            (c[0], c[1]) = (0.8, -0.6);
            assert_eq!(stereo(&c, true), [0.8, -0.6], "{n} channels");
            (c[0], c[1]) = (1.0, -1.0);
            assert!(stereo(&c, true).iter().all(|x| (x.abs() - 1.0).abs() < 0.03), "{n} channels at full scale");
        }
        let mut seed = 7u32;
        for n in [4, 6, 8] {
            // All channels at full scale: just below full scale, not more.
            assert!(stereo(&vec![1.0; n], true).iter().all(|x| *x > 0.97 && *x <= 1.0), "{n} channels");
            for _ in 0..1000 {
                let c: Vec<f32> = (0..n)
                    .map(|_| {
                        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                        (seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
                    })
                    .collect();
                let [l, r] = stereo(&c, true);
                assert!(l.abs() <= 1.0 && r.abs() <= 1.0, "{c:?}");
            }
        }
        // Smooth: up to the knee the sum itself; above it rising more and more slowly, never beyond full scale.
        assert_eq!((soft(0.9), soft(-0.5), soft(0.0)), (0.9, -0.5, 0.0));
        let bent: Vec<f32> = (90..=300).map(|i| soft(i as f32 / 100.0)).collect();
        assert!(bent.windows(2).all(|w| w[1] >= w[0] && w[1] - w[0] <= 0.01 + 1e-6) && bent.iter().all(|x| *x <= 1.0));
        assert!(bent[..30].windows(2).all(|w| w[1] > w[0]), "still rising above the knee");
        assert_eq!(soft(-2.0), -soft(2.0));
        // 7.1 as 16 bit from the device: front left at half, the LFE at full scale.
        let s = to_stereo(&[16384i16, 0, 0, 32767, 0, 0, 0, 0], 8, true, |x| x as f32 / 32768.0);
        assert_eq!(s.len(), 1);
        assert!(near(s[0], [0.5, 0.0]), "{s:?}");
        // Microphones (arrays too) and layouts that are not clear: the first two channels.
        assert_eq!(stereo(&[0.1, 0.2, 0.3, 0.4], false), [0.1, 0.2]);
        assert_eq!(stereo(&[0.1, 0.2, 0.3], true), [0.1, 0.2]);
        assert_eq!(stereo(&[0.5], true), [0.5, 0.5]);
        assert_eq!(to_stereo(&[0.1f32, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0], 10, true, |x| x), vec![[0.1, 0.2]]);
        assert_eq!(to_stereo(&[0.1f32, 0.2, 0.3, 0.4], 1, false, |x| x), vec![[0.1; 2], [0.2; 2], [0.3; 2], [0.4; 2]]);
    }

    /// Numbers that are none (a broken driver or app) become silence: before the noise suppression, and in the
    /// recording.
    #[test]
    fn broken_numbers_become_silence() {
        assert_eq!(to_stereo(&[f32::NAN, 0.5, f32::INFINITY, -0.25], 2, false, |x| x), vec![[0.0, 0.5], [0.0, -0.25]]);
        let ring = new_ring();
        push(&ring, &[[f32::NAN, f32::NEG_INFINITY], [0.1, 0.2]]);
        assert_eq!(ring.lock().unwrap().iter().copied().collect::<Vec<_>>(), vec![[0.0, 0.0], [0.1, 0.2]]);
        assert_eq!((finite(f32::NAN), finite(-0.5)), (0.0, -0.5));
    }

    /// A microphone whose second channel has nothing on it is heard on both sides; a stereo one stays stereo.
    #[test]
    fn a_microphone_with_one_live_channel() {
        let tone = |i: usize| (i as f32 * 0.05).sin() * 0.1;
        // A second in blocks of 10 ms, the channels at these levels; gives the last block.
        let second = |p: &mut Pick, l: f32, r: f32| {
            let mut last = Vec::new();
            for b in 0..100 {
                last = (0..480).map(|j| [tone(b * 480 + j) * l, tone(b * 480 + j) * r]).collect::<Vec<[f32; 2]>>();
                p.apply(&mut last);
            }
            last
        };
        let both = |v: &[[f32; 2]]| v.iter().all(|f| f[0] == f[1]) && rms(v) > 0.05;
        let mut p = Pick::new(48_000);
        assert!(both(&second(&mut p, 1.0, 0.001)), "the left one on both sides");
        // The right one gets sound of its own: stereo again.
        assert!(second(&mut p, 1.0, 0.5).iter().all(|f| f[1] == f[0] * 0.5));
        let mut p = Pick::new(48_000);
        assert!(both(&second(&mut p, 0.0, 1.0)), "the right one on both sides");
        let mut p = Pick::new(48_000);
        assert!(second(&mut p, 1.0, 0.7).iter().all(|f| f[1] == f[0] * 0.7), "a stereo microphone stays stereo");
        let mut p = Pick::new(48_000);
        assert!(second(&mut p, 0.01, 0.0).iter().all(|f| f[1] == 0.0), "too quiet to tell");
    }

    /// Windows' own answer about the default devices, also on a thread with the other kind of COM.
    #[test]
    fn default_devices_by_id() {
        fn ask() {
            // (Where cpal sees a default device, Windows' own answer has one too.)
            let host = cpal::default_host();
            assert_eq!(default_id(true).is_some(), host.default_output_device().is_some());
            assert_eq!(default_id(false).is_some(), host.default_input_device().is_some());
            for (output, start) in [(true, "{0.0.0."), (false, "{0.0.1.")] {
                if let Some(id) = default_id(output) {
                    assert!(id.starts_with(start), "{id}");
                    assert_eq!(default_id(output).as_deref(), Some(id.as_str()), "the same each time");
                    assert!(device_count().is_some_and(|n| n >= 1));
                }
            }
        }
        ask();
        std::thread::spawn(|| {
            use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            ask();
            if com.is_ok() {
                unsafe { CoUninitialize() };
            }
        })
        .join()
        .unwrap();
    }

    /// Whether a source is on the device that should be used: by Windows' endpoint IDs; names only when devices
    /// came or went.
    #[test]
    fn the_right_device() {
        let mut s = Source::new(new_ring(), Kind::Game);
        s.device = "Headset (USB)".into();
        assert!(right_device(&mut s, "Headset", true), "the one from the settings");
        let Some(id) = default_id(true) else {
            assert!(cpal::default_host().default_output_device().is_none());
            return;
        };
        s.device = "Speakers".into();
        s.default_id = Some(id.clone());
        assert!(right_device(&mut s, "", true), "still the default one");
        s.devices = device_count();
        assert!(right_device(&mut s, "No such device here", true), "no device came or went: not asked");
        s.devices = None;
        assert!(right_device(&mut s, "No such device here", true), "asked by name: not there");
        assert_eq!(s.devices, device_count(), "until devices come or go again");
        s.default_id = Some("{0.0.0.00000000}.{gone}".into());
        assert!(!right_device(&mut s, "", true), "the default device is another one now");
    }

    /// Windows' endpoints asked directly: as many as cpal lists, in the same order and with the same names (cpal's
    /// `name()` is asked here only where the properties could be opened: elsewhere it would end the test).
    #[test]
    fn endpoints_as_cpal_lists_them() {
        let Some(list) = endpoint_list() else { return };
        let devices: Vec<Device> = cpal::default_host().devices().unwrap().collect();
        assert_eq!(list.len(), devices.len());
        for ((name, _), d) in list.iter().zip(&devices) {
            if let Some(n) = name {
                assert_eq!(d.name().ok().as_deref(), Some(n.as_str()));
            }
        }
        let (outs, ins) = list_devices();
        assert_eq!(outs.len() + ins.len(), list.iter().filter(|e| e.0.is_some()).count());
        if let Some(first) = outs.first() {
            let (d, got) = find_device(first, true).expect("found by its name");
            assert!(got.starts_with(first.as_str()));
            assert_eq!(d.name().ok(), Some(got));
        }
        if let Some((d, got)) = find_device("", true) {
            assert_eq!(default_name(true).unwrap_or_default(), got);
            assert!(got.is_empty() || d.name().ok() == Some(got));
        }
        assert!(find_device("No such device here", false).is_none() == cpal::default_host().default_input_device().is_none());
    }

    /// The limiter: quiet sound unchanged, peaks never above its ceiling, back to full level after a peak.
    #[test]
    fn limiter_keeps_below_full_scale() {
        let mut l = Limiter::new();
        assert_eq!(l.apply(0.5, -0.25), [0.5, -0.25]);
        for i in 0..4800 {
            let x = 1.6 * (i as f32 * 0.07).sin();
            let [a, b] = l.apply(x, -x);
            assert!(a.abs() <= Limiter::CEIL + 1e-6 && b.abs() <= Limiter::CEIL + 1e-6, "{a} {b}");
        }
        assert!(l.gain < 0.7);
        for _ in 0..RATE {
            l.apply(0.1, 0.1);
        }
        assert!(l.gain > 0.999, "{}", l.gain);
        assert_eq!(l.apply(f32::NAN, f32::INFINITY), [0.0, 0.0]);
    }

    /// `halt` lets the threads end (before ffmpeg is ended on purpose), `stop` waits for them.
    #[test]
    fn halt_then_stop() {
        let cfg = Config { game_audio: false, mic: false, ..Config::default() };
        let got = Arc::new(AtomicUsize::new(0));
        let g = got.clone();
        let m = AudioMixer::start(&cfg, None, Box::new(move |d: &[u8]| {
            g.fetch_add(d.len(), Ordering::SeqCst);
            Ok(())
        }));
        std::thread::sleep(Duration::from_millis(300));
        m.halt();
        let t = Instant::now();
        m.stop();
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
        assert!(got.load(Ordering::SeqCst) > 0, "silence was written");
    }

    #[test]
    fn sound_before_the_picture_is_dropped() {
        let (mut feed, outlet) = feed(100);
        let got: Arc<Mutex<Vec<u8>>> = Arc::default();
        let g = got.clone();
        feed.push(vec![1; 4]);
        std::thread::sleep(STALE + Duration::from_millis(30));
        feed.push(vec![2; 4]);
        let t = std::thread::spawn(move || {
            outlet.run(Duration::from_secs(5), Box::new(move |d: &[u8]| {
                g.lock().unwrap().extend_from_slice(d);
                Ok(())
            }))
        });
        std::thread::sleep(Duration::from_millis(20));
        drop(feed);
        t.join().unwrap().unwrap();
        assert_eq!(*got.lock().unwrap(), vec![2; 4]);
        // ffmpeg ended: the mixer notices.
        let (mut feed, outlet) = super::feed(4);
        let t = std::thread::spawn(move || outlet.run(Duration::ZERO, Box::new(|_: &[u8]| Err(io::ErrorKind::BrokenPipe.into()))));
        feed.push(vec![1; 4]);
        assert!(t.join().unwrap().is_err());
        assert!(!feed.push(vec![2; 4]));
    }

    #[test]
    fn denoiser_removes_noise() {
        let mut seed = 12345u32;
        let mut acc = 0f32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            acc = acc * 0.98 + ((seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5) * 0.05;
            acc * 0.2
        };
        let input: Vec<[f32; 2]> = (0..RATE as usize * 2).map(|_| { let v = noise(); [v, v] }).collect();
        for (strong, max) in [(false, 0.05), (true, 0.05)] {
            let mut d = Denoiser::new(strong);
            let mut out = Vec::new();
            d.process(&input, &mut out);
            assert!(out.len() >= input.len() - 960, "{} of {}", out.len(), input.len());
            let (a, b) = (rms(&input[RATE as usize..]), rms(&out[RATE as usize..]));
            assert!(b < a * max, "strong {strong}: noise {a} -> {b}");
        }
    }

    #[test]
    fn channel_layouts() {
        let mut c = Config { game_audio: true, mic: true, separate_tracks: true, audio_source: "system".into(), ..Config::default() };
        assert_eq!(channels(&c), 6);
        c.audio_source = "apps".into();
        assert_eq!(channels(&c), if crate::proc_audio::supported() { 8 } else { 6 });
        c.separate_tracks = false;
        assert_eq!(channels(&c), 2);
    }
}

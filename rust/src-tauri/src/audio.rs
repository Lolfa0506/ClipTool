//! Sound of the recording: game, voice chat and microphone, mixed to one 48 kHz stream.
//!
//! Game sound comes either from the whole output device (WASAPI loopback: everything you hear)
//! or, with audio_source "apps", only from the game's processes and the voice chat apps
//! (process loopback, proc_audio.rs): music and browser stay out of the clip. The microphone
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
/// How often it is checked whether a device is gone or back, and which voice chat apps run.
const CHECK: Duration = Duration::from_secs(2);
/// A device that cannot be opened is not tried again all the time.
const RETRY: Duration = Duration::from_secs(20);
const CHECK_APPS: Duration = Duration::from_secs(10);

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

pub fn list_devices() -> (Vec<String>, Vec<String>) {
    let host = cpal::default_host();
    let outs = host.output_devices().map(|ds| ds.filter_map(|d| d.name().ok()).collect()).unwrap_or_default();
    let ins = host.input_devices().map(|ds| ds.filter_map(|d| d.name().ok()).collect()).unwrap_or_default();
    (outs, ins)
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
    volume: f32,
    kind: Kind,
    /// Name of the device, and whether it failed (unplugged, say).
    device: String,
    broken: Arc<AtomicBool>,
    /// Process of a voice chat app.
    pid: u32,
    _stream: Option<cpal::Stream>,
    _capture: Option<ProcessCapture>,
    _test: Option<Arc<AtomicBool>>,
}

/// Take `n` frames from the ring into `dst` (added). See AHEAD and SHORT.
fn take(q: &mut VecDeque<[f32; 2]>, dst: &mut [[f32; 2]], volume: f32) {
    let n = dst.len().min(q.len());
    let (mid, last) = (n / 2, q.get(n.wrapping_sub(1)).copied());
    // One frame more than there is time for, as long as it is ahead: nobody hears that.
    let skip = q.len() > dst.len() + AHEAD && n > 2;
    for (i, m) in dst[..n].iter_mut().enumerate() {
        let mut f = q.pop_front().unwrap_or_default();
        if skip && i == mid {
            let g = q.pop_front().unwrap_or(f);
            f = [(f[0] + g[0]) * 0.5, (f[1] + g[1]) * 0.5];
        }
        m[0] += f[0] * volume;
        m[1] += f[1] * volume;
    }
    let missing = dst.len() - n;
    if let (Some(f), true) = (last, missing > 0 && missing <= SHORT) {
        for m in &mut dst[n..] {
            m[0] += f[0] * volume;
            m[1] += f[1] * volume;
        }
    }
}

fn push(ring: &Ring, frames: &[[f32; 2]]) {
    let mut q = ring.lock().unwrap();
    q.extend(frames.iter().copied());
    if q.len() > MAX_BUFFER_FRAMES {
        let drop = q.len() - TRIM_TO_FRAMES;
        q.drain(..drop);
    }
}

fn to_stereo<T: Copy>(data: &[T], channels: usize, conv: impl Fn(T) -> f32) -> Vec<[f32; 2]> {
    data.chunks_exact(channels.max(1))
        .map(|c| if channels == 1 { [conv(c[0]); 2] } else { [conv(c[0]), conv(c[1])] })
        .collect()
}

fn new_ring() -> Ring {
    Arc::new(Mutex::new(VecDeque::with_capacity(RATE as usize)))
}

/// A cpal device: output (loopback) or input (microphone, optionally denoised).
fn open_device(device: &Device, loopback: bool, volume: f32, kind: Kind, denoise: Option<bool>) -> Result<Source, String> {
    let cfg = if loopback { device.default_output_config() } else { device.default_input_config() }
        .map_err(|e| e.to_string())?;
    let channels = cfg.channels() as usize;
    let rate = cfg.sample_rate().0;
    let ring = new_ring();
    let r = ring.clone();
    let mut rs = Resampler::new(rate);
    let mut dn = denoise.map(Denoiser::new);
    let mut handle = move |frames: Vec<[f32; 2]>| {
        let mut out = Vec::with_capacity(frames.len() * 2);
        rs.process(&frames, &mut out);
        if let Some(d) = dn.as_mut() {
            let mut clean = Vec::with_capacity(out.len() + 480);
            d.process(&out, &mut clean);
            out = clean;
        }
        push(&r, &out);
    };
    let stream_cfg: cpal::StreamConfig = cfg.clone().into();
    let broken = Arc::new(AtomicBool::new(false));
    let b = broken.clone();
    let err = move |e| {
        // (Only the first one: a device that is gone says so again and again.)
        if !b.swap(true, Ordering::SeqCst) {
            log::warn!("audio stream error: {e}");
        }
    };
    let stream = match cfg.sample_format() {
        SampleFormat::F32 => device.build_input_stream(&stream_cfg, move |d: &[f32], _: &_| handle(to_stereo(d, channels, |x| x)), err, None),
        SampleFormat::I16 => device.build_input_stream(
            &stream_cfg, move |d: &[i16], _: &_| handle(to_stereo(d, channels, |x| x as f32 / 32768.0)), err, None),
        SampleFormat::I32 => device.build_input_stream(
            &stream_cfg, move |d: &[i32], _: &_| handle(to_stereo(d, channels, |x| x as f32 / 2_147_483_648.0)), err, None),
        other => return Err(format!("sample format {other:?} not supported")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    log::info!("audio source {kind:?}: {} ({channels} ch, {rate} Hz){}", device.name().unwrap_or_default(),
               if denoise.is_some() { ", noise suppression" } else { "" });
    Ok(Source { ring, volume, kind, device: device.name().unwrap_or_default(), broken, pid: 0, _stream: Some(stream), _capture: None, _test: None })
}

/// The sound of one process tree (game or voice chat app).
fn open_process(pid: u32, volume: f32, kind: Kind) -> Result<Source, String> {
    capture_process(pid, kind).map(|(ring, cap)| process_source(pid, volume, kind, ring, cap))
}

fn capture_process(pid: u32, kind: Kind) -> Result<(Ring, ProcessCapture), String> {
    let ring = new_ring();
    let r = ring.clone();
    let cap = ProcessCapture::start(pid, Box::new(move |frames: &[[f32; 2]]| push(&r, frames)))?;
    log::info!("audio source {kind:?}: process {pid}");
    Ok((ring, cap))
}

fn process_source(pid: u32, volume: f32, kind: Kind, ring: Ring, cap: ProcessCapture) -> Source {
    Source { ring, volume, kind, device: String::new(), broken: Arc::default(), pid, _stream: None, _capture: Some(cap), _test: None }
}

/// Test tone instead of a device (CLIPTOOL_TEST_AUDIO): game 440 Hz, voice 550 Hz, mic 660 Hz.
fn open_test(kind: Kind, volume: f32) -> Source {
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
    Source { ring, volume, kind, device: String::new(), broken: Arc::default(), pid: 0, _stream: None, _capture: None, _test: Some(run) }
}

fn find_device(name: &str, output: bool) -> Option<Device> {
    let host = cpal::default_host();
    if !name.is_empty() {
        // (By the name first. Asking every device what it can do, as the lists of outputs and inputs do, takes
        // long, and the sound that is being recorded would wait for it.)
        let fits = |d: &Device| d.name().is_ok_and(|n| n == name || n.starts_with(name))
            && if output { d.default_output_config().is_ok() } else { d.default_input_config().is_ok() };
        if let Some(d) = host.devices().ok().and_then(|mut ds| ds.find(fits)) {
            return Some(d);
        }
        log::info!("audio device not found: {name}, using default");
    }
    if output { host.default_output_device() } else { host.default_input_device() }
}

/// Is `name` the device that should be used now? (`wanted`: the one from the settings, "" = the
/// default one of Windows.)
fn right_device(name: &str, wanted: &str, output: bool) -> bool {
    let host = cpal::default_host();
    let fits = |n: &str| n == wanted || n.starts_with(wanted);
    if !wanted.is_empty() {
        if fits(name) {
            return true;
        }
        // Not the one from the settings: is that one back? (Only names: asking each device what it can do takes long.)
        let back = host.devices().is_ok_and(|mut ds| ds.any(|d| d.name().is_ok_and(|n| fits(&n))));
        if back {
            return false;
        }
    }
    let now = if output { host.default_output_device() } else { host.default_input_device() };
    now.and_then(|d| d.name().ok()).is_none_or(|n| n == name)
}

/// The sound sources of a recording: opened, and opened again when a device was unplugged or another
/// one is the default one now. On the mixer's thread.
struct Sources {
    cfg: Config,
    apps: bool,
    game_pid: Option<u32>,
    list: Vec<Source>,
    /// Voice chat apps that were opened meanwhile (opening takes a moment, the sound must not wait).
    voices: (mpsc::Sender<(u32, Ring, ProcessCapture)>, mpsc::Receiver<(u32, Ring, ProcessCapture)>),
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
                s.list.push(open_test(Kind::Game, s.cfg.game_volume));
                if apps {
                    s.list.push(open_test(Kind::Voice, s.cfg.game_volume));
                }
            }
            if s.cfg.mic {
                s.list.push(open_test(Kind::Mic, s.cfg.mic_volume));
            }
            return s;
        }
        s.open_game();
        s.open_mic();
        if s.wants_voices() {
            for pid in voice_app_pids() {
                s.tried.push(pid);
                match open_process(pid, s.cfg.game_volume, Kind::Voice) {
                    Ok(v) => s.list.push(v),
                    Err(e) => log::warn!("voice chat process {pid}: {e}"),
                }
            }
        }
        s
    }

    fn open_game(&mut self) {
        if !self.cfg.game_audio {
            return;
        }
        let volume = self.cfg.game_volume;
        let game = match (self.apps, self.game_pid) {
            (true, Some(pid)) => open_process(pid, volume, Kind::Game)
                .map_err(|e| log::warn!("game sound of process {pid}: {e}; using the whole device"))
                .ok(),
            _ => None,
        };
        // Without a detected game (or if that failed): everything you hear.
        let game = game.or_else(|| {
            find_device(&self.cfg.game_audio_device, true)
                .ok_or_else(|| "no output device".to_string())
                .and_then(|d| open_device(&d, true, volume, Kind::Game, None))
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
            .and_then(|d| open_device(&d, false, self.cfg.mic_volume, Kind::Mic, denoise))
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

    /// Voice chat apps only next to a game's own sound (the device loopback has them already).
    fn wants_voices(&self) -> bool {
        self.apps && self.list.iter().any(|s| s.kind == Kind::Game && s._capture.is_some())
    }

    /// Every now and then: is everything still there?
    fn check(&mut self) {
        while let Ok((pid, ring, cap)) = self.voices.1.try_recv() {
            self.list.push(process_source(pid, self.cfg.game_volume, Kind::Voice, ring, cap));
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
            let fine = self.list.iter().find(|s| s.kind == kind).is_some_and(|s| {
                s._capture.is_some() || (!s.broken.load(Ordering::SeqCst) && right_device(&s.device, &wanted, output))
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
        if self.checked_apps.elapsed() >= CHECK_APPS && self.wants_voices() {
            self.checked_apps = Instant::now();
            let now = voice_app_pids();
            self.list.retain(|s| s.kind != Kind::Voice || now.contains(&s.pid));
            self.tried.retain(|p| now.contains(p));
            for pid in now {
                if self.tried.contains(&pid) {
                    continue;
                }
                self.tried.push(pid);
                let tx = self.voices.0.clone();
                std::thread::spawn(move || match capture_process(pid, Kind::Voice) {
                    Ok((ring, cap)) => {
                        let _ = tx.send((pid, ring, cap));
                    }
                    Err(e) => log::warn!("voice chat process {pid}: {e}"),
                });
            }
        }
    }
}

/// Voice chat apps whose sound counts as voice chat: their root processes (the child processes
/// that play the sound are part of the captured tree).
pub fn voice_app_pids() -> Vec<u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    const APPS: [&str; 7] = ["discord.exe", "discordptb.exe", "discordcanary.exe", "ts3client_win64.exe", "teamspeak.exe", "mumble.exe", "guilded.exe"];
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
    let is_app = |name: &str| APPS.contains(&name);
    list.iter()
        .filter(|(_, parent, name)| is_app(name) && !list.iter().any(|(p, _, n)| p == parent && is_app(n)))
        .map(|(pid, _, _)| *pid)
        .collect()
}

pub fn enabled(cfg: &Config) -> bool {
    cfg.game_audio || cfg.mic
}

/// Game sound only from the game's processes (and voice chat apart), not the whole device.
pub fn app_sound(cfg: &Config) -> bool {
    cfg.game_audio && cfg.audio_source == "apps" && crate::proc_audio::supported()
}

/// Extra tracks for game sound and microphone only make sense when both are recorded.
pub fn separate_tracks(cfg: &Config) -> bool {
    cfg.separate_tracks && cfg.game_audio && cfg.mic
}

/// Channels sent to ffmpeg: 2 (mix), 6 (mix, game, mic) or 8 (mix, game, mic, voice chat).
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
                let mut sources = Sources::open(cfg, game_pid, test);
                let start = Instant::now();
                let mut produced: u64 = 0;
                let (mut game, mut voice, mut mic) = (Vec::new(), Vec::new(), Vec::new());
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
                    for s in &sources.list {
                        let dst = match s.kind { Kind::Game => &mut game, Kind::Voice => &mut voice, Kind::Mic => &mut mic };
                        take(&mut s.ring.lock().unwrap(), dst, s.volume);
                    }
                    let mut bytes = Vec::with_capacity(n * channels * 4);
                    let mut put = |v: f32| bytes.extend_from_slice(&v.clamp(-1.0, 1.0).to_le_bytes());
                    for i in 0..n {
                        put(game[i][0] + voice[i][0] + mic[i][0]);
                        put(game[i][1] + voice[i][1] + mic[i][1]);
                        if channels >= 6 {
                            put(game[i][0]);
                            put(game[i][1]);
                            put(mic[i][0]);
                            put(mic[i][1]);
                        }
                        if channels == 8 {
                            put(voice[i][0]);
                            put(voice[i][1]);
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
                    log::warn!("audio sink closed");
                    run.store(false, Ordering::Relaxed);
                }
            })
            .expect("spawn audio writer");

        Self { running, threads: vec![mix, write] }
    }

    pub fn stop(mut self) {
        self.running.store(false, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            let (mut given, mut zeros, mut most) = (0u64, 0usize, 0usize);
            for step in 1..=60_000u64 {
                let due = (step as f64 * 480.0 * (1.0 + ppm / 1e6)) as u64;
                for _ in given..due {
                    q.push_back([0.5; 2]);
                }
                given = due;
                let mut dst = vec![[0f32; 2]; 480];
                take(&mut q, &mut dst, 1.0);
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
        take(&mut VecDeque::new(), &mut dst, 1.0);
        assert!(dst.iter().all(|f| *f == [0.0; 2]));
        // It stopped in the middle: the rest is silence, not a tone that stays.
        let mut q: VecDeque<[f32; 2]> = vec![[0.5; 2]; 100].into();
        take(&mut q, &mut dst, 1.0);
        assert!(dst[99] == [0.5; 2] && dst[100] == [0.0; 2]);
        // The volume counts, and what is there already stays.
        let mut dst = vec![[0.25f32; 2]; 4];
        take(&mut vec![[0.5; 2]; 4].into(), &mut dst, 0.5);
        assert_eq!(dst, vec![[0.5; 2]; 4]);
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

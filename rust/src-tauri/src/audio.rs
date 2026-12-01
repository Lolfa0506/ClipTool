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
/// Pieces of sound (10 ms or a little more each) that wait for ffmpeg, 40 s at least. While the
/// game draws nothing, ffmpeg reads nothing.
const MAX_WAITING: usize = 4096;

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
    _stream: Option<cpal::Stream>,
    _capture: Option<ProcessCapture>,
    _test: Option<Arc<AtomicBool>>,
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
    let err = |e| log::warn!("audio stream error: {e}");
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
    Ok(Source { ring, volume, kind, _stream: Some(stream), _capture: None, _test: None })
}

/// The sound of one process tree (game or voice chat app).
fn open_process(pid: u32, volume: f32, kind: Kind) -> Result<Source, String> {
    let ring = new_ring();
    let r = ring.clone();
    let cap = ProcessCapture::start(pid, Box::new(move |frames: &[[f32; 2]]| push(&r, frames)))?;
    log::info!("audio source {kind:?}: process {pid}");
    Ok(Source { ring, volume, kind, _stream: None, _capture: Some(cap), _test: None })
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
    Source { ring, volume, kind, _stream: None, _capture: None, _test: Some(run) }
}

fn find_device(name: &str, output: bool) -> Option<Device> {
    let host = cpal::default_host();
    if !name.is_empty() {
        let devs = if output { host.output_devices() } else { host.input_devices() };
        if let Ok(mut devs) = devs {
            if let Some(d) = devs.find(|d| d.name().map(|n| n == name || n.starts_with(name)).unwrap_or(false)) {
                return Some(d);
            }
        }
        log::warn!("audio device not found: {name}, using default");
    }
    if output { host.default_output_device() } else { host.default_input_device() }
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
                let apps = app_sound(&cfg);
                let mut sources: Vec<Source> = Vec::new();
                if cfg.game_audio {
                    if test {
                        sources.push(open_test(Kind::Game, cfg.game_volume));
                        if apps {
                            sources.push(open_test(Kind::Voice, cfg.game_volume));
                        }
                    } else {
                        let game = match (apps, game_pid) {
                            (true, Some(pid)) => open_process(pid, cfg.game_volume, Kind::Game)
                                .map_err(|e| log::warn!("game sound of process {pid}: {e}; using the whole device"))
                                .ok(),
                            _ => None,
                        };
                        // Without a detected game (or if that failed): everything you hear.
                        let game = game.or_else(|| {
                            find_device(&cfg.game_audio_device, true)
                                .ok_or_else(|| "no output device".to_string())
                                .and_then(|d| open_device(&d, true, cfg.game_volume, Kind::Game, None))
                                .map_err(|e| log::error!("game audio: {e}"))
                                .ok()
                        });
                        let whole_device = game.as_ref().map(|g| g._stream.is_some()).unwrap_or(false);
                        sources.extend(game);
                        // Voice chat apps only next to a game's own sound (the device loopback has them already).
                        if apps && !whole_device {
                            for pid in voice_app_pids() {
                                match open_process(pid, cfg.game_volume, Kind::Voice) {
                                    Ok(s) => sources.push(s),
                                    Err(e) => log::warn!("voice chat process {pid}: {e}"),
                                }
                            }
                        }
                    }
                }
                if cfg.mic {
                    if test {
                        sources.push(open_test(Kind::Mic, cfg.mic_volume));
                    } else {
                        let denoise = match cfg.mic_denoise.as_str() { "strong" => Some(true), "normal" => Some(false), _ => None };
                        match find_device(&cfg.mic_device, false)
                            .ok_or_else(|| "no microphone".to_string())
                            .and_then(|d| open_device(&d, false, cfg.mic_volume, Kind::Mic, denoise))
                        {
                            Ok(s) => sources.push(s),
                            Err(e) => log::error!("mic: {e}"),
                        }
                    }
                }
                let channels = channels(&cfg) as usize;
                let start = Instant::now();
                let mut produced: u64 = 0;
                while run.load(Ordering::Relaxed) {
                    let target = (start.elapsed().as_secs_f64() * RATE as f64) as u64;
                    let n = (target - produced) as usize;
                    if n < (RATE / 100) as usize {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    let mut game = vec![[0f32; 2]; n];
                    let mut voice = vec![[0f32; 2]; n];
                    let mut mic = vec![[0f32; 2]; n];
                    for s in &sources {
                        let dst = match s.kind { Kind::Game => &mut game, Kind::Voice => &mut voice, Kind::Mic => &mut mic };
                        let mut q = s.ring.lock().unwrap();
                        let take = n.min(q.len());
                        for (m, f) in dst.iter_mut().zip(q.drain(..take)) {
                            m[0] += f[0] * s.volume;
                            m[1] += f[1] * s.volume;
                        }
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
                }
                for s in &sources {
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

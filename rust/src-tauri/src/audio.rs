//! Game audio (WASAPI loopback) + microphone capture, mixed to one 48 kHz stereo stream.
//!
//! The mixer is driven by the wall clock: it always emits exactly 48000 frames per
//! second, so the stream stays continuous even when a device delivers nothing
//! (WASAPI loopback sends no packets while the game is silent).

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat};

use crate::config::Config;

pub const RATE: u32 = 48_000;
const MAX_BUFFER_FRAMES: usize = (RATE as usize) / 4; // drop old audio if a source runs ahead (drift)
const TRIM_TO_FRAMES: usize = (RATE as usize) * 8 / 100;
const STARTUP_SYNC: Duration = Duration::from_secs(4); // drop stale audio while ffmpeg starts up
const STALE: Duration = Duration::from_millis(50);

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

type Ring = Arc<Mutex<VecDeque<[f32; 2]>>>;

struct Source {
    ring: Ring,
    volume: f32,
    is_mic: bool,
    _stream: cpal::Stream,
}

fn push(ring: &Ring, rs: &mut Resampler, frames: &[[f32; 2]]) {
    let mut out = Vec::with_capacity(frames.len() * 2);
    rs.process(frames, &mut out);
    let mut q = ring.lock().unwrap();
    q.extend(out);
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

fn open_source(device: &Device, loopback: bool, volume: f32, label: &str) -> Result<Source, String> {
    let cfg = if loopback { device.default_output_config() } else { device.default_input_config() }
        .map_err(|e| e.to_string())?;
    let channels = cfg.channels() as usize;
    let rate = cfg.sample_rate().0;
    let ring: Ring = Arc::new(Mutex::new(VecDeque::with_capacity(RATE as usize)));
    let r = ring.clone();
    let mut rs = Resampler::new(rate);
    let stream_cfg: cpal::StreamConfig = cfg.clone().into();
    let err = |e| log::warn!("audio stream error: {e}");
    let stream = match cfg.sample_format() {
        SampleFormat::F32 => device.build_input_stream(
            &stream_cfg,
            move |d: &[f32], _: &_| push(&r, &mut rs, &to_stereo(d, channels, |x| x)),
            err,
            None,
        ),
        SampleFormat::I16 => device.build_input_stream(
            &stream_cfg,
            move |d: &[i16], _: &_| push(&r, &mut rs, &to_stereo(d, channels, |x| x as f32 / 32768.0)),
            err,
            None,
        ),
        SampleFormat::I32 => device.build_input_stream(
            &stream_cfg,
            move |d: &[i32], _: &_| push(&r, &mut rs, &to_stereo(d, channels, |x| x as f32 / 2_147_483_648.0)),
            err,
            None,
        ),
        other => return Err(format!("Sample-Format {other:?} nicht unterstützt")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    log::info!(
        "audio source {label}: {} ({channels} ch, {rate} Hz)",
        device.name().unwrap_or_default()
    );
    Ok(Source { ring, volume, is_mic: label == "mic", _stream: stream })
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

pub fn enabled(cfg: &Config) -> bool {
    cfg.game_audio || cfg.mic
}

/// Extra tracks for game sound and microphone only make sense when both are recorded.
pub fn separate_tracks(cfg: &Config) -> bool {
    cfg.separate_tracks && cfg.game_audio && cfg.mic
}

/// Channels sent to ffmpeg: 2 (mix) or 6 (mix L/R, game L/R, mic L/R).
pub fn channels(cfg: &Config) -> u32 {
    if separate_tracks(cfg) { 6 } else { 2 }
}

pub type Sink = Box<dyn FnMut(&[u8]) -> io::Result<()> + Send>;

/// Captures the configured sources and hands PCM (f32le, 48 kHz) to a sink: the stereo mix,
/// followed by game and microphone as their own stereo pairs when `separate_tracks` is on.
pub struct AudioMixer {
    running: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl AudioMixer {
    pub fn start(cfg: &Config, mut sink: Sink) -> Self {
        let running = Arc::new(AtomicBool::new(true));
        let (tx, rx) = mpsc::channel::<(Instant, Vec<u8>)>();
        let cfg = cfg.clone();

        // cpal streams are created and kept on this thread.
        let run = running.clone();
        let mix = std::thread::Builder::new()
            .name("audio-mix".into())
            .spawn(move || {
                let mut sources = Vec::new();
                if cfg.game_audio {
                    match find_device(&cfg.game_audio_device, true)
                        .ok_or_else(|| "kein Ausgabegerät".to_string())
                        .and_then(|d| open_source(&d, true, cfg.game_volume, "game"))
                    {
                        Ok(s) => sources.push(s),
                        Err(e) => log::error!("game audio: {e}"),
                    }
                }
                if cfg.mic {
                    match find_device(&cfg.mic_device, false)
                        .ok_or_else(|| "kein Mikrofon".to_string())
                        .and_then(|d| open_source(&d, false, cfg.mic_volume, "mic"))
                    {
                        Ok(s) => sources.push(s),
                        Err(e) => log::error!("mic: {e}"),
                    }
                }
                let separate = separate_tracks(&cfg);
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
                    let mut mic = vec![[0f32; 2]; n];
                    for s in &sources {
                        let dst = if s.is_mic { &mut mic } else { &mut game };
                        let mut q = s.ring.lock().unwrap();
                        let take = n.min(q.len());
                        for (m, f) in dst.iter_mut().zip(q.drain(..take)) {
                            m[0] += f[0] * s.volume;
                            m[1] += f[1] * s.volume;
                        }
                    }
                    let mut bytes = Vec::with_capacity(n * if separate { 24 } else { 8 });
                    let mut put = |v: f32| bytes.extend_from_slice(&v.clamp(-1.0, 1.0).to_le_bytes());
                    for i in 0..n {
                        put(game[i][0] + mic[i][0]);
                        put(game[i][1] + mic[i][1]);
                        if separate {
                            put(game[i][0]);
                            put(game[i][1]);
                            put(mic[i][0]);
                            put(mic[i][1]);
                        }
                    }
                    if tx.send((Instant::now(), bytes)).is_err() {
                        break;
                    }
                    produced += n as u64;
                }
            })
            .expect("spawn audio thread");

        // ffmpeg reads stdin only once its pipeline runs. Audio queued before that would
        // land at t=0 and play ahead of the picture, so stale chunks are dropped during
        // start-up. After that nothing is dropped (keeps sync).
        let run = running.clone();
        let write = std::thread::Builder::new()
            .name("audio-write".into())
            .spawn(move || {
                let startup_end = Instant::now() + STARTUP_SYNC;
                while let Ok((created, data)) = rx.recv() {
                    if Instant::now() < startup_end && created.elapsed() > STALE {
                        continue;
                    }
                    if sink(&data).is_err() {
                        log::warn!("audio sink closed");
                        run.store(false, Ordering::Relaxed);
                        break;
                    }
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

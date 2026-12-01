//! Replay buffer: ffmpeg encodes the screen (and the audio from audio.rs) all the time. The
//! newest minutes are kept either in memory (buffer.rs: one MPEG-TS stream cut at keyframes,
//! no writes to the SSD) or as 2-second .ts files on the disk. Saving a clip joins the newest
//! chunks into one MP4 without re-encoding (about a second). The same chunks feed session
//! recordings; a second output can stream live to Twitch or YouTube.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use crate::audio::{self, AudioMixer, RATE};
use crate::av1::{self, Src};
use crate::buffer::{self, Ring, Splitter};
use crate::config::{self, Config, MAX_MBPS};
use crate::display;
use crate::games;
use crate::i18n::{t, tf};
use crate::util::{find_ffmpeg, foreground_app_name, hidden_command, kill_with_app};

pub const SEGMENT_S: u32 = 2; // keyframe interval = segment length

pub type StatusFn = Arc<dyn Fn(&str, &str) + Send + Sync>; // (state, message) state: running|stopped|error

/// Things the app shows the user that happen inside the recorder.
pub enum RecEvent {
    SessionSaved(PathBuf),
    SessionFailed(String),
    StreamFailed(String),
}
pub type EventFn = Arc<dyn Fn(RecEvent) + Send + Sync>;

/// Session files being finished right now (quitting waits for them).
static FINISHING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// What went wrong with the stream, from ffmpeg's log line.
fn stream_reason(line: &str) -> String {
    let l = line.to_lowercase();
    if l.contains("-138") || l.contains("-10061") || l.contains("refused") || l.contains("failed to connect") {
        return t("stream_unreachable").to_string();
    }
    if l.contains("reset") || l.contains("broken pipe") || l.contains("-10054") || l.contains("number -32 ") {
        return t("stream_dropped").to_string();
    }
    // "[tee @ 000001...] Slave muxer #0 failed: ..." without the part for developers.
    let text = match line.find("] ") {
        Some(i) if line.starts_with('[') => &line[i + 2..],
        _ => line,
    };
    text.chars().take(200).collect()
}

/// Copy ffmpeg's messages to its log with the stream address (and the key alone) replaced.
fn mask_log(err: impl Read, mut logf: std::fs::File, url: &str) {
    use std::io::BufRead;
    let key = url.rsplit('/').next().unwrap_or("").to_string();
    for line in std::io::BufReader::new(err).split(b'\n') {
        let Ok(line) = line else { break };
        let mut text = String::from_utf8_lossy(&line).replace(url, "[stream]");
        if key.len() >= 8 {
            text = text.replace(&key, "[key]");
        }
        if logf.write_all(text.as_bytes()).and_then(|_| logf.write_all(b"\n")).is_err() {
            break;
        }
    }
}

/// Wait until all session files are finished, at most `max`.
pub fn wait_finishing(max: Duration) {
    let until = Instant::now() + max;
    while FINISHING.load(Ordering::SeqCst) > 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Live stream: full RTMP address (server + key), bitrate, picture height and frame rate.
#[derive(Clone, Debug, PartialEq)]
pub struct StreamTarget {
    pub url: String,
    pub bitrate_k: u32,
    pub height: u32,
    pub fps: u32,
}

/// A bitrate (Mbit/s) every encoder takes.
const SAFE_MBPS: u32 = 200;

/// A window that draws nothing (a game in the background, minimized) pauses the recording. When it
/// draws again, ffmpeg fills the gap with copies of the last frame. That is usually quick; after a
/// long pause at a high frame rate it takes minutes, and all that time clips would show the wrong
/// moment. This notices that: then the recording has to start again.
struct Pace {
    start: Instant,
    /// The first chunk seen and when.
    first: Option<(u64, Instant)>,
    /// The newest chunk and since when.
    newest: (u64, Instant),
    /// Since when chunks arrive again after a pause, and how far behind (s) the recording was then.
    back: Option<(Instant, f64)>,
    /// The first chunk took so long (nothing to see yet) that sound and picture do not fit together.
    late: bool,
}

impl Pace {
    /// So long after the start the first chunk is late. (The sound waits for the picture for 4 s.)
    const LATE: f64 = 10.0;
    /// So long without a new chunk is a pause.
    const GAP: f64 = 8.0;
    /// Normal: the chunk being written is at most 2 s old, and an encoder may need a moment.
    const NORMAL: f64 = 4.0;
    /// How long after a pause it is watched how fast the recording catches up, and how long
    /// that may take.
    const LOOK: f64 = 2.5;
    const MAX: f64 = 20.0;

    fn new(now: Instant) -> Self {
        Pace { start: now, first: None, newest: (0, now), back: None, late: false }
    }

    /// `newest`: number of the chunk being written. True: start again.
    fn lost(&mut self, newest: Option<u64>, now: Instant) -> bool {
        let Some(n) = newest else { return self.late };
        let Some((first, t0)) = self.first else {
            self.first = Some((n, now));
            self.newest = (n, now);
            self.late = now.duration_since(self.start).as_secs_f64() > Self::LATE;
            return self.late;
        };
        let secs = |from: Instant| now.duration_since(from).as_secs_f64();
        // How old the picture being written is: every chunk is 2 s long.
        let behind = secs(t0) - (n.saturating_sub(first) * SEGMENT_S as u64) as f64;
        let arrived = n > self.newest.0;
        if arrived {
            if secs(self.newest.1) > Self::GAP {
                self.back = Some((now, behind));
            }
            self.newest = (n, now);
        }
        if self.late {
            return true;
        }
        let Some((since, at)) = self.back else { return false };
        if behind < Self::NORMAL {
            self.back = None;
            return false;
        }
        // Without a new chunk it may be paused again: decided when it draws again.
        if !arrived || secs(since) < Self::LOOK {
            return false;
        }
        let speed = (at - behind) / secs(since);
        speed <= 0.0 || behind / speed > Self::MAX
    }
}

/// Counts something that is going on (clips being saved: their chunks are still needed).
struct Busy<'a>(&'a AtomicU32);

impl<'a> Busy<'a> {
    fn new(n: &'a AtomicU32) -> Self {
        n.fetch_add(1, Ordering::SeqCst);
        Busy(n)
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// HDR screens: 10-bit HDR10 frames, tone mapped on the GPU (libplacebo) to normal video.
const HDR_TONEMAP: &str = "setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=gbr,\
    libplacebo=tonemapping=bt.2390:colorspace=bt709:color_primaries=bt709:color_trc=bt709:range=tv:format=yuv420p";

/// Encoder families: nvenc, nvenc-dl (NVENC fed through RAM, for laptops whose screen hangs
/// on another GPU), amf, qsv, cpu.
fn encoder_for(family: &str, codec: &str) -> &'static str {
    let family = family.trim_end_matches("-dl");
    match (family, codec) {
        ("nvenc", "hevc") => "hevc_nvenc",
        ("nvenc", "av1") => "av1_nvenc",
        ("nvenc", _) => "h264_nvenc",
        ("amf", "hevc") => "hevc_amf",
        ("amf", "av1") => "av1_amf",
        ("amf", _) => "h264_amf",
        ("qsv", "hevc") => "hevc_qsv",
        ("qsv", "av1") => "av1_qsv",
        ("qsv", _) => "h264_qsv",
        (_, "hevc") => "libx265",
        (_, "av1") => "libsvtav1",
        _ => "libx264",
    }
}

/// What the capture source delivers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Frames {
    /// D3D11 textures from ddagrab / gfxcapture (normal case).
    D3d11,
    /// 10-bit HDR10 textures from ddagrab (HDR screen).
    Hdr,
    /// Frames in memory (test source).
    Soft,
    /// 10-bit HDR10 frames in memory (HDR test source).
    SoftHdr,
}

/// The chunks of a running recording kept in memory.
struct MemState {
    ring: Ring,
    header: Vec<u8>,
    current: Option<(u64, SystemTime)>,
}

/// One file of a session recording (a new part starts when the recording restarts).
struct Part {
    ts: PathBuf,
    file: std::fs::File,
    first: Option<u64>,
    markers: Vec<f64>,
}

struct Session {
    name: String,
    stamp: String,
    part: u32,
    /// First chunk that belongs to the session (chunk numbers start again after a restart).
    from: u64,
    current: Option<Part>,
    started: Instant,
    bytes: u64,
}

#[derive(Default)]
struct Inner {
    child: Option<Child>,
    mixer: Option<AudioMixer>,
    reader: Option<JoinHandle<()>>,
}

pub struct Recorder {
    cfg: Arc<Mutex<Config>>,
    on_status: StatusFn,
    inner: Mutex<Inner>,
    running: AtomicBool,
    stopping: AtomicBool,
    gen: AtomicU64,
    protected: Mutex<HashSet<u64>>,
    encoder_cache: Mutex<HashMap<(String, String), String>>,
    pub encoder_name: Mutex<String>,
    ffmpeg: Mutex<Option<PathBuf>>,
    /// Monitor chosen by game detection (used when monitor_auto is on).
    pub monitor_override: Mutex<Option<u32>>,
    /// Monitor of the running recording.
    pub current_monitor: Mutex<Option<u32>>,
    /// Name of the detected game, used for clip file names.
    pub game_name: Mutex<Option<String>>,
    /// Process of the detected game (its sound only, see audio.rs).
    pub game_pid: Mutex<Option<u32>>,
    /// Window of the detected game (recorded alone when capture_window is on).
    pub window_override: Mutex<Option<isize>>,
    /// Upper limit of the bitrate for this recording (see start).
    rate_limit: AtomicU32,
    /// The captured window was minimized when the recording started.
    started_minimized: AtomicBool,
    /// How often the recording was stopped (not restarted).
    stops: AtomicU64,
    /// Clips being saved.
    saving: AtomicU32,
    /// Restarts going on.
    restarting: AtomicU32,
    /// When the recording restarted itself.
    restarts: Mutex<Vec<Instant>>,
    /// Window of the running recording (None = whole monitor).
    pub current_window: Mutex<Option<isize>>,
    /// Window whose capture failed (recorded as monitor instead; not retried).
    pub window_failed: Mutex<Option<isize>>,
    /// Markers of this recording: (chunk number, seconds into that chunk).
    markers: Mutex<Vec<(u64, f64)>>,
    /// Chunks in memory (RAM buffer); None while the buffer is on the disk.
    mem: Arc<Mutex<Option<MemState>>>,
    ram_mode: AtomicBool,
    /// HDR tone mapping failed on this PC (libplacebo/Vulkan): record without it.
    hdr_failed: AtomicBool,
    /// The running recording converts HDR.
    pub hdr_active: AtomicBool,
    session: Mutex<Option<Session>>,
    /// Disk buffer: last segment handed to the session.
    last_emitted: Mutex<Option<u64>>,
    stream: Mutex<Option<StreamTarget>>,
    stream_since: Mutex<Option<Instant>>,
    pub stream_error: Mutex<Option<String>>,
    events: Mutex<Option<EventFn>>,
    /// FPS, CPU and GPU while recording: (monitor, game, sampler). Goes on through restarts.
    perf: Mutex<Option<(u32, Option<u32>, crate::perf::PerfSampler)>>,
}

impl Recorder {
    pub fn new(cfg: Arc<Mutex<Config>>, on_status: StatusFn) -> Arc<Self> {
        Arc::new(Self {
            cfg,
            on_status,
            inner: Mutex::new(Inner::default()),
            running: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            gen: AtomicU64::new(0),
            protected: Mutex::new(HashSet::new()),
            encoder_cache: Mutex::new(HashMap::new()),
            encoder_name: Mutex::new(String::new()),
            ffmpeg: Mutex::new(None),
            monitor_override: Mutex::new(None),
            current_monitor: Mutex::new(None),
            game_name: Mutex::new(None),
            game_pid: Mutex::new(None),
            window_override: Mutex::new(None),
            rate_limit: AtomicU32::new(MAX_MBPS),
            started_minimized: AtomicBool::new(false),
            stops: AtomicU64::new(0),
            saving: AtomicU32::new(0),
            restarting: AtomicU32::new(0),
            restarts: Mutex::new(Vec::new()),
            current_window: Mutex::new(None),
            window_failed: Mutex::new(None),
            markers: Mutex::new(Vec::new()),
            mem: Arc::new(Mutex::new(None)),
            ram_mode: AtomicBool::new(false),
            hdr_failed: AtomicBool::new(false),
            hdr_active: AtomicBool::new(false),
            session: Mutex::new(None),
            last_emitted: Mutex::new(None),
            stream: Mutex::new(None),
            stream_since: Mutex::new(None),
            stream_error: Mutex::new(None),
            events: Mutex::new(None),
            perf: Mutex::new(None),
        })
    }

    /// Where session results and stream errors are reported.
    pub fn set_events(&self, f: EventFn) {
        *self.events.lock().unwrap() = Some(f);
    }

    fn event(&self, e: RecEvent) {
        let f = self.events.lock().unwrap().clone();
        if let Some(f) = f {
            f(e);
        }
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// The buffer of the running recording is in memory.
    pub fn in_ram(&self) -> bool {
        self.ram_mode.load(Ordering::SeqCst)
    }

    fn cfg(&self) -> Config {
        self.cfg.lock().unwrap().clone()
    }

    pub fn ensure_ffmpeg(&self) -> Result<PathBuf, String> {
        let mut f = self.ffmpeg.lock().unwrap();
        if f.is_none() {
            *f = Some(find_ffmpeg(&self.cfg().ffmpeg_path)?);
        }
        Ok(f.clone().unwrap())
    }

    // ------------------------------------------------------------- encoder
    fn encoder_works(ffmpeg: &Path, enc: &str) -> bool {
        hidden_command(ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "color=black:s=640x360:r=30:d=0.3",
                   "-pix_fmt", "nv12", "-c:v", enc, "-f", "null", "-"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    fn cache_file() -> PathBuf {
        config::local_dir().join("encoders.json")
    }

    /// Returns (family, ffmpeg encoder). Testing encoders takes seconds, so the result is kept on disk.
    pub fn pick_encoder(&self) -> Result<(String, String), String> {
        let ffmpeg = self.ensure_ffmpeg()?;
        let cfg = self.cfg();
        let key = (cfg.encoder.clone(), cfg.codec.clone());
        if let Some(fam) = self.encoder_cache.lock().unwrap().get(&key) {
            return Ok((fam.clone(), encoder_for(fam, &cfg.codec).into()));
        }
        let disk_key = format!("{}|{}|{}", ffmpeg.display(), cfg.encoder, cfg.codec);
        let mut saved: HashMap<String, String> = std::fs::read_to_string(Self::cache_file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if let Some(fam) = saved.get(&disk_key) {
            self.encoder_cache.lock().unwrap().insert(key, fam.clone());
            return Ok((fam.clone(), encoder_for(fam, &cfg.codec).into()));
        }
        let order: Vec<&str> =
            if cfg.encoder == "auto" { vec!["nvenc", "amf", "qsv", "cpu"] } else { vec![cfg.encoder.as_str()] };
        for fam in order {
            let enc = encoder_for(fam, &cfg.codec);
            if Self::encoder_works(&ffmpeg, enc) {
                self.encoder_cache.lock().unwrap().insert(key, fam.to_string());
                saved.insert(disk_key, fam.to_string());
                let _ = std::fs::create_dir_all(config::local_dir());
                let _ = std::fs::write(Self::cache_file(), serde_json::to_string(&saved).unwrap_or_default());
                return Ok((fam.to_string(), enc.to_string()));
            }
        }
        Err(if cfg.encoder == "auto" {
            t("no_encoder").into()
        } else {
            tf("encoder_broken", &[("enc", encoder_for(&cfg.encoder, &cfg.codec))])
        })
    }

    /// Store `family` as the choice for the current encoder/codec settings.
    fn remember_family(&self, family: &str) {
        let Ok(ffmpeg) = self.ensure_ffmpeg() else { return };
        let cfg = self.cfg();
        self.encoder_cache.lock().unwrap().insert((cfg.encoder.clone(), cfg.codec.clone()), family.into());
        let mut saved: HashMap<String, String> = std::fs::read_to_string(Self::cache_file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        saved.insert(format!("{}|{}|{}", ffmpeg.display(), cfg.encoder, cfg.codec), family.into());
        let _ = std::fs::write(Self::cache_file(), serde_json::to_string(&saved).unwrap_or_default());
    }

    /// Drop cached encoder choices (e.g. after the graphics card changed).
    pub fn forget_encoder(&self) {
        self.encoder_cache.lock().unwrap().clear();
        let _ = std::fs::remove_file(Self::cache_file());
    }

    /// Video filter in front of the encoder: frames from the GPU to memory where the encoder
    /// needs that, HDR tone mapping. None = the encoder takes the frames as they are.
    fn video_filter(fam: &str, frames: Frames) -> Option<String> {
        match frames {
            Frames::Hdr => Some(format!("hwdownload,format=x2bgr10le,{HDR_TONEMAP}")),
            Frames::SoftHdr => Some(HDR_TONEMAP.into()),
            Frames::Soft => (fam != "nvenc").then(|| "format=nv12".into()),
            Frames::D3d11 => (fam != "nvenc").then(|| "hwdownload,format=bgra,format=nv12".into()),
        }
    }

    /// Encoder settings of the recording. `profile`: "performance", "balanced" or "quality".
    pub fn video_args(cfg: &Config, fam: &str, enc: &str, bitrate: u32, frames: Frames) -> Vec<String> {
        let q = cfg.quality.to_string();
        let bitrate = if enc == "libsvtav1" { bitrate.min(100) } else { bitrate }; // it takes no more
        let maxrate = format!("{bitrate}M");
        let bufsize = format!("{}M", bitrate * 2);
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let profile = cfg.perf_profile.as_str();
        let mut a: Vec<String> = Vec::new();
        if let Some(f) = Self::video_filter(fam, frames) {
            a.extend(s(&["-vf", &f]));
        }
        a.extend(s(&["-c:v", enc]));
        match fam.trim_end_matches("-dl") {
            "nvenc" => {
                // p2 leaves the most GPU time to the game, p7 gives the best picture per bit.
                let preset = match profile { "performance" => "p2", "quality" => "p7", _ => "p5" };
                a.extend(s(&["-preset", preset, "-tune", "hq", "-rc", "vbr", "-cq", &q, "-b:v", "0",
                             "-maxrate", &maxrate, "-bufsize", &bufsize, "-forced-idr", "1"]));
            }
            "amf" => {
                let quality = match profile { "performance" => "speed", "quality" => "quality", _ => "balanced" };
                a.extend(s(&["-quality", quality, "-rc", "qvbr", "-qvbr_quality_level", &q, "-maxrate", &maxrate, "-bufsize", &bufsize]));
                if enc == "av1_amf" {
                    a.extend(s(&["-header_insertion_mode", "gop"])); // a clip may begin with any keyframe
                }
            }
            "qsv" => {
                let preset = match profile { "performance" => "veryfast", "quality" => "slower", _ => "medium" };
                a.extend(s(&["-preset", preset, "-global_quality", &q, "-maxrate", &maxrate, "-bufsize", &bufsize]));
            }
            _ => {
                let preset = if enc == "libsvtav1" {
                    match profile { "performance" => "10", "quality" => "7", _ => "8" }
                } else {
                    match profile { "performance" => "superfast", "quality" => "faster", _ => "veryfast" }
                };
                a.extend(s(&["-preset", preset, "-crf", &q, "-maxrate", &maxrate, "-bufsize", &bufsize]));
                // A keyframe begins a chunk, and chunks are 2 s long: none of its own at a change of scene.
                match enc {
                    "libx264" => a.extend(s(&["-sc_threshold", "0"])),
                    "libx265" => a.extend(s(&["-x265-params", "scenecut=0"])),
                    _ => {}
                }
            }
        }
        a.extend(s(&["-g", &(cfg.fps * SEGMENT_S).to_string(), "-force_key_frames",
                     &format!("expr:gte(t,n_forced*{SEGMENT_S})")]));
        a
    }

    /// The live stream output: H.264 at a fixed bitrate (what Twitch and YouTube expect),
    /// scaled to the stream height. `w`/`h`: size of the captured picture.
    /// Encoder settings of the stream. `overlay`: drawtext filters (chat, alerts, own text) on
    /// the stream picture; they need the frames in memory.
    pub fn stream_args(fam: &str, frames: Frames, w: u32, h: u32, fps: u32, st: &StreamTarget, overlay: Option<&str>) -> Vec<String> {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let height = st.height.min(h).max(240) / 2 * 2;
        let width = ((w as f64 * height as f64 / h.max(1) as f64).round() as u32 / 2 * 2).max(2);
        let sfps = st.fps.clamp(10, 240).min(fps);
        let mut chain: Vec<String> = Vec::new();
        if sfps < fps {
            chain.push(format!("fps={sfps}"));
        }
        let gpu_frames = matches!(frames, Frames::D3d11) && fam == "nvenc";
        if gpu_frames {
            if height != h {
                chain.push(format!("scale_d3d11=width={width}:height={height}"));
            }
            if overlay.is_some() {
                chain.push("hwdownload,format=bgra".into());
            }
        } else {
            if let Some(f) = Self::video_filter(fam, frames) {
                chain.push(f);
            }
            if height != h {
                chain.push(format!("scale={width}:{height}:flags=bicubic"));
            }
        }
        if let Some(o) = overlay {
            chain.push(o.to_string());
        }
        let mut a = Vec::new();
        if !chain.is_empty() {
            a.extend(s(&["-vf", &chain.join(",")]));
        }
        let k = format!("{}k", st.bitrate_k);
        let buf = format!("{}k", st.bitrate_k * 2);
        let gop = (sfps * 2).to_string();
        let enc = encoder_for(fam, "h264");
        a.extend(s(&["-c:v", enc]));
        match fam.trim_end_matches("-dl") {
            "nvenc" => {
                // Above 1080p120 (a server of one's own) the fastest preset: the encoder has to keep up.
                let preset = if width * height * sfps > 1920 * 1080 * 120 { "p1" } else { "p4" };
                a.extend(s(&["-preset", preset, "-tune", "ll", "-rc", "cbr", "-b:v", &k, "-maxrate", &k, "-bufsize", &buf,
                             "-profile:v", "high", "-bf", "2"]));
            }
            "amf" => a.extend(s(&["-usage", "lowlatency", "-rc", "cbr", "-b:v", &k, "-maxrate", &k, "-bufsize", &buf])),
            "qsv" => a.extend(s(&["-preset", "veryfast", "-b:v", &k, "-maxrate", &k, "-bufsize", &buf])),
            _ => a.extend(s(&["-preset", "veryfast", "-tune", "zerolatency", "-b:v", &k, "-maxrate", &k, "-bufsize", &buf])),
        }
        a.extend(s(&["-g", &gop, "-keyint_min", &gop, "-r", &sfps.to_string()]));
        a
    }

    // ---------------------------------------------------------- start/stop
    pub fn start(self: &Arc<Self>) {
        self.begin(self.stops.load(Ordering::SeqCst));
    }

    /// `stops`: not if someone stopped the recording since it was this number.
    fn begin(self: &Arc<Self>, stops: u64) {
        // A clip that is being saved still needs the old chunks.
        let until = Instant::now() + Duration::from_secs(15);
        while self.saving.load(Ordering::SeqCst) > 0 && !self.running() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        let mut inner = self.inner.lock().unwrap();
        if self.running() {
            return;
        }
        if self.stops.load(Ordering::SeqCst) != stops {
            drop(inner);
            (self.on_status)("stopped", t("status_off"));
            return;
        }
        self.stopping.store(false, Ordering::SeqCst);
        self.rate_limit.store(MAX_MBPS, Ordering::SeqCst);
        let mut result = self.start_locked(&mut inner, true);
        let cfg = self.cfg();
        let much = !cfg.bitrate_auto && cfg.max_bitrate_mbps > SAFE_MBPS;
        if result.is_err() && much {
            // Not every encoder takes that much in every format and size.
            log::warn!("start failed, retrying with {SAFE_MBPS} Mbit/s");
            Self::cleanup(&mut inner);
            self.rate_limit.store(SAFE_MBPS, Ordering::SeqCst);
            result = self.start_locked(&mut inner, true);
            if result.is_err() {
                self.rate_limit.store(MAX_MBPS, Ordering::SeqCst); // that was not the reason
            }
        }
        if result.is_err() && self.hdr_active.load(Ordering::SeqCst) {
            // libplacebo needs Vulkan; without it record without the HDR conversion.
            log::warn!("HDR tone mapping failed, recording without it");
            self.hdr_failed.store(true, Ordering::SeqCst);
            Self::cleanup(&mut inner);
            result = self.start_locked(&mut inner, true);
        }
        if result.is_err() && self.current_window.lock().unwrap().is_some() {
            log::warn!("window capture failed, recording the monitor instead");
            *self.window_failed.lock().unwrap() = *self.current_window.lock().unwrap();
            Self::cleanup(&mut inner);
            result = self.start_locked(&mut inner, false);
        }
        if result.is_err() && self.pick_encoder().map(|(f, _)| f == "nvenc").unwrap_or(false) {
            // Typical for laptops: the screen hangs on the Intel/AMD iGPU, so NVENC cannot
            // take the frames directly. Retry with a copy through RAM and keep that choice.
            log::warn!("NVENC direct failed, retrying with frame copy");
            Self::cleanup(&mut inner);
            self.remember_family("nvenc-dl");
            result = self.start_locked(&mut inner, false);
        }
        if result.is_err() && much {
            // That and one of the reasons above.
            Self::cleanup(&mut inner);
            self.rate_limit.store(SAFE_MBPS, Ordering::SeqCst);
            result = self.start_locked(&mut inner, false);
        }
        if let Err(e) = result {
            log::error!("start failed: {e}");
            Self::cleanup(&mut inner);
            self.forget_encoder(); // next start tests the encoders again
            drop(inner);
            (self.on_status)("error", &e);
            return;
        }
        self.running.store(true, Ordering::SeqCst);
        let gen = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
        drop(inner);
        let cfg = self.cfg();
        self.report_running();

        self.start_perf(&cfg);
        let me = self.clone();
        std::thread::spawn(move || me.watch(gen));
        let me = self.clone();
        std::thread::spawn(move || me.cleanup_loop(gen));
        if self.stream.lock().unwrap().is_some() {
            *self.stream_since.lock().unwrap() = Some(Instant::now());
            *self.stream_error.lock().unwrap() = None;
            let me = self.clone();
            std::thread::spawn(move || me.stream_watch(gen));
        }
    }

    /// Restart (new settings, other window, stream on/off). A running session goes on in a new part.
    pub fn restart(self: &Arc<Self>) {
        self.restart_if(None);
    }

    /// Restart, with `gen` only if that recording still runs. False if there is nothing to restart.
    fn restart_if(self: &Arc<Self>, gen: Option<u64>) -> bool {
        let _restarting = Busy::new(&self.restarting);
        let stops = self.stops.load(Ordering::SeqCst);
        let gone = || gen.is_some_and(|g| g != self.gen.load(Ordering::SeqCst) || self.stopping.load(Ordering::SeqCst));
        if gone() {
            return false;
        }
        // First the status: the game detection starts a recording that does not run.
        (self.on_status)("starting", t("status_restarting"));
        if self.halt(true, gen) != Some(true) {
            // It is stopped, or someone else restarts it right now.
            if self.running() {
                self.report_running();
            } else if self.restarting.load(Ordering::SeqCst) == 1 {
                (self.on_status)("stopped", t("status_off"));
            }
            return false;
        }
        self.begin(stops);
        true
    }

    fn report_running(&self) {
        let where_ = if self.in_ram() { t("buffer_ram") } else { t("buffer_disk") };
        (self.on_status)("running", &format!("{} FPS · {} · {where_}", self.cfg().fps, self.encoder_name.lock().unwrap()));
    }

    /// Test source instead of the screen (CLIPTOOL_TEST_SOURCE=1, "hdr" for 10-bit HDR10 frames, "late" for
    /// a window that shows one frame and then draws nothing for 14 s): lets automated tests run the
    /// whole recorder without capturing anything.
    fn test_source(fps: u32) -> Option<(String, Frames)> {
        let v = crate::util::test_env("CLIPTOOL_TEST_SOURCE")?;
        let hdr = v == "hdr";
        let fmt = if hdr { "x2bgr10le" } else { "bgra" };
        let pause = if v == "late" { "setpts='PTS+gte(N,1)*14/TB',realtime=limit=30" } else { "realtime" };
        Some((format!("testsrc2=s=1280x720:r={fps},format={fmt},{pause}"), if hdr { Frames::SoftHdr } else { Frames::Soft }))
    }

    fn start_locked(self: &Arc<Self>, inner: &mut Inner, allow_window: bool) -> Result<(), String> {
        let ffmpeg = self.ensure_ffmpeg()?;
        let (fam, enc) = self.pick_encoder()?;
        *self.encoder_name.lock().unwrap() = enc.clone();
        let cfg = self.cfg();
        let buf = config::buffer_dir();
        // Chunk numbers start again with the new recording: old markers no longer fit.
        self.markers.lock().unwrap().clear();
        *self.last_emitted.lock().unwrap() = None;
        let _ = std::fs::remove_dir_all(&buf);

        // Monitor: the game's (detection), else the primary one in auto mode, else the chosen one.
        let monitor = if cfg.monitor_auto {
            self.monitor_override.lock().unwrap().or_else(display::primary_output).unwrap_or(cfg.monitor)
        } else {
            cfg.monitor
        };
        *self.current_monitor.lock().unwrap() = Some(monitor);
        // HDR screen: the monitor in 10 bit, tone mapped (window capture has no HDR10 path).
        let hdr = cfg.hdr_tonemap && !self.hdr_failed.load(Ordering::SeqCst) && display::is_hdr(monitor);
        // Only the game window (Windows Graphics Capture): notifications and other windows stay out.
        let window = if allow_window && cfg.capture_window && !hdr {
            self.window_override.lock().unwrap().filter(|h| display::window_alive(*h))
        } else {
            None
        };
        self.started_minimized.store(window.is_some_and(display::minimized), Ordering::SeqCst);
        *self.current_window.lock().unwrap() = window;
        let cursor = if cfg.draw_mouse { 1 } else { 0 };
        let (grab, (w, h), frames) = match (Self::test_source(cfg.fps), window) {
            (Some((src, frames)), _) => (src, (1280, 720), frames),
            (None, Some(hwnd)) => (
                format!("gfxcapture=hwnd={hwnd}:max_framerate={}:capture_cursor={cursor}:width=-2:height=-2", cfg.fps),
                display::window_size(hwnd).unwrap_or_else(|| display::size_of(monitor)),
                Frames::D3d11,
            ),
            (None, None) => (
                format!("ddagrab=output_idx={monitor}:framerate={}:draw_mouse={cursor}{}", cfg.fps,
                        if hdr { ":output_fmt=10bit" } else { "" }),
                display::size_of(monitor),
                if hdr { Frames::Hdr } else { Frames::D3d11 },
            ),
        };
        self.hdr_active.store(matches!(frames, Frames::Hdr | Frames::SoftHdr), Ordering::SeqCst);
        let (w, h) = (w - w % 2, h - h % 2);
        let bitrate = if cfg.bitrate_auto { display::auto_bitrate(cfg.fps, w, h) } else { cfg.max_bitrate_mbps.min(MAX_MBPS) };
        let bitrate = bitrate.min(self.rate_limit.load(Ordering::SeqCst));
        let ram = buffer::use_ram(&cfg.buffer_mode, cfg.buffer_seconds, bitrate, buffer::total_ram());
        self.ram_mode.store(ram, Ordering::SeqCst);
        let stream = self.stream.lock().unwrap().clone();
        log::info!("recording {} ({w}x{h}{}), bitrate cap {bitrate} Mbit/s, buffer in {}{}",
                   if window.is_some() { "game window".to_string() } else { format!("monitor {monitor}") },
                   if self.hdr_active.load(Ordering::SeqCst) { ", HDR" } else { "" },
                   if ram { "memory" } else { "files" },
                   if stream.is_some() { ", streaming" } else { "" });
        if !ram {
            std::fs::create_dir_all(&buf).map_err(|e| e.to_string())?;
        }

        let use_audio = audio::enabled(&cfg);
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        let mut args = s(&["-hide_banner", "-loglevel", "warning", "-nostats", "-y", "-f", "lavfi", "-i"]);
        args.push(grab);
        let channels = audio::channels(&cfg);
        if use_audio {
            let layout = match channels { 8 => "octagonal", 6 => "6.0", _ => "stereo" };
            args.extend(s(&["-probesize", "32", "-analyzeduration", "0", "-f", "f32le", "-ar", &RATE.to_string(),
                            "-ac", &channels.to_string(), "-ch_layout", layout, "-i", "pipe:0"]));
        }
        // Audio tracks: 1 = mix (what players play); with separate tracks also game, microphone
        // and (8 channels) voice chat, each a stereo pair of the input. The stream gets a mix of its own.
        let names = ["Mix", "Game", "Mic", "Voice"];
        let tracks = (channels / 2) as usize;
        let split = use_audio && tracks > 1;
        let mut audio_maps: Vec<String> = Vec::new();
        let mut stream_audio = "1:a".to_string();
        if split {
            let outs = tracks + stream.is_some() as usize;
            let mut f = format!("[1:a]asplit={outs}");
            for i in 0..outs {
                f += &format!("[s{i}]");
            }
            f += ";";
            for i in 0..tracks {
                f += &format!("[s{i}]pan=stereo|c0=c{}|c1=c{}[t{i}];", 2 * i, 2 * i + 1);
                audio_maps.extend([format!("-map"), format!("[t{i}]")]);
            }
            if stream.is_some() {
                f += &format!("[s{tracks}]pan=stereo|c0=c0|c1=c1[smix];");
                stream_audio = "[smix]".into();
            }
            f.pop();
            args.extend(s(&["-filter_complex", &f]));
        } else if use_audio {
            audio_maps.extend(s(&["-map", "1:a"]));
        }
        // Output 1: the buffer.
        args.extend(s(&["-map", "0:v"]));
        args.extend(audio_maps);
        if use_audio {
            if split {
                for i in 0..tracks {
                    args.extend([format!("-metadata:s:a:{i}"), format!("title={}", names[i])]);
                }
            }
            args.extend(s(&["-c:a", "aac", "-b:a", &format!("{}k", cfg.audio_bitrate_kbps)]));
        }
        args.extend(Self::video_args(&cfg, &fam, &enc, bitrate, frames));
        args.extend(s(&["-fps_mode", "cfr", "-r", &cfg.fps.to_string()]));
        if ram {
            args.extend(s(&["-f", "mpegts", "-mpegts_start_pid", "256", "pipe:1"]));
        } else {
            args.extend(s(&["-f", "segment", "-segment_time", &SEGMENT_S.to_string(), "-segment_format", "mpegts",
                            "-reset_timestamps", "0"]));
            args.push(buf.join("seg_%06d.ts").to_string_lossy().into_owned());
        }
        // Output 2: the live stream. Through "tee" with onfail=ignore, so a dropped connection
        // does not end the recording (the null slave keeps the tee alive).
        let mut overlay_dir = None;
        if let Some(st) = &stream {
            args.extend(s(&["-map", "0:v"]));
            if use_audio {
                args.extend(["-map".to_string(), stream_audio.clone()]);
                args.extend(s(&["-c:a", "aac", "-b:a", "160k", "-ar", "48000", "-ac", "2"]));
            }
            // Chat, alerts and own text: ffmpeg runs in the overlay folder, so the filter names
            // its files without paths. Without the files the stream goes on without overlays.
            let height = st.height.min(h).max(240) / 2 * 2;
            let overlay = match crate::chat::prepare(&cfg) {
                Ok(()) => crate::chat::filter(&cfg, st.height, height),
                Err(e) => {
                    log::warn!("stream overlay: {e}");
                    None
                }
            };
            if overlay.is_some() {
                overlay_dir = Some(crate::chat::dir());
            }
            args.extend(Self::stream_args(&fam, frames, w, h, cfg.fps, st, overlay.as_deref()));
            args.extend(s(&["-f", "tee", "-flags", "+global_header"]));
            args.push(format!("[f=flv:onfail=ignore:flvflags=no_duration_filesize]{}|[f=null]-", st.url.replace('|', "%7C")));
        }

        std::fs::create_dir_all(config::app_dir()).map_err(|e| e.to_string())?;
        let mut logf = std::fs::File::create(config::ffmpeg_log()).map_err(|e| e.to_string())?;
        let shown: Vec<String> = args.iter().map(|a| match &stream {
            Some(st) if a.contains(&st.url) => "[stream]".to_string(), // the key stays out of the logs
            _ => a.clone(),
        }).collect();
        let _ = writeln!(logf, "{} {}\n", ffmpeg.display(), shown.join(" "));
        log::info!("starting ffmpeg: {} {}", ffmpeg.display(), shown.join(" "));
        // While streaming, ffmpeg's messages go through a filter: its errors name the stream
        // address, and with it the key.
        let (err_out, mask) = match &stream {
            Some(st) => (Stdio::piped(), Some((logf, st.url.clone()))),
            None => (Stdio::from(logf), None),
        };

        let mut cmd = hidden_command(&ffmpeg);
        if let Some(d) = &overlay_dir {
            cmd.current_dir(d);
        }
        let mut child = cmd
            .args(&args)
            .stdin(if use_audio { Stdio::piped() } else { Stdio::null() })
            .stdout(if ram { Stdio::piped() } else { Stdio::null() })
            .stderr(err_out)
            .spawn()
            .map_err(|e| tf("ffmpeg_start", &[("e", &e.to_string())]))?;
        kill_with_app(&child);
        if let (Some((logf, url)), Some(err)) = (mask, child.stderr.take()) {
            std::thread::spawn(move || mask_log(err, logf, &url));
        }
        if ram {
            let keep = (cfg.buffer_seconds as f64 / SEGMENT_S as f64).ceil() as usize + 2;
            let max = (buffer::estimate_bytes(cfg.buffer_seconds, bitrate) as usize).max(64 << 20) * 2;
            *self.mem.lock().unwrap() = Some(MemState { ring: Ring::new(keep, max), header: Vec::new(), current: None });
            if let Some(out) = child.stdout.take() {
                let mem = self.mem.clone();
                let me = self.clone();
                inner.reader = Some(std::thread::Builder::new().name("buffer-read".into())
                    .spawn(move || Self::read_stream(&me, out, mem))
                    .map_err(|e| e.to_string())?);
            }
        } else {
            *self.mem.lock().unwrap() = None;
        }
        if use_audio {
            let stdin: Arc<Mutex<Option<ChildStdin>>> = Arc::new(Mutex::new(child.stdin.take()));
            let sink: audio::Sink = Box::new(move |data: &[u8]| {
                let mut s = stdin.lock().unwrap();
                match s.as_mut() {
                    Some(pipe) => pipe.write_all(data),
                    None => Err(std::io::ErrorKind::BrokenPipe.into()),
                }
            });
            let pid = *self.game_pid.lock().unwrap();
            inner.mixer = Some(AudioMixer::start(&cfg, pid, sink));
        }
        inner.child = Some(child);

        // Fail fast if ffmpeg dies right away (wrong monitor, encoder error, ...).
        std::thread::sleep(Duration::from_millis(1500));
        if let Some(Ok(Some(_))) = inner.child.as_mut().map(|c| c.try_wait()) {
            return Err(tf("ffmpeg_died", &[("e", &Self::last_ffmpeg_error())]));
        }
        Ok(())
    }

    /// RAM buffer: read ffmpeg's stream, cut it into chunks, keep the newest.
    fn read_stream(rec: &Recorder, mut out: impl Read, mem: Arc<Mutex<Option<MemState>>>) {
        let mut splitter = Splitter::new();
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = match out.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let done = splitter.feed(&buf[..n], SystemTime::now());
            let header = splitter.header();
            {
                let mut m = mem.lock().unwrap();
                let Some(st) = m.as_mut() else { break };
                if st.header.is_empty() && !header.is_empty() {
                    st.header = header.clone();
                }
                for c in &done {
                    st.ring.push(c.clone());
                }
                st.current = splitter.current();
            }
            for c in done {
                rec.chunk_done(c.num, &c.data, &header);
            }
        }
        // ffmpeg ended: the last chunk is complete as far as it goes.
        if let Some(c) = splitter.finish() {
            let header = splitter.header();
            if let Some(st) = mem.lock().unwrap().as_mut() {
                st.ring.push(c.clone());
                st.current = None;
            }
            rec.chunk_done(c.num, &c.data, &header);
        }
    }

    fn last_ffmpeg_error() -> String {
        std::fs::read_to_string(config::ffmpeg_log())
            .ok()
            .and_then(|s| {
                let lines: Vec<&str> = s.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
                if lines.len() > 1 { lines.last().map(|l| l.to_string()) } else { None }
            })
            .unwrap_or_else(|| t("unknown_error").into())
    }

    fn watch(self: Arc<Self>, gen: u64) {
        let mut pace = Some(Pace::new(Instant::now()));
        // Minimized when the recording started: ffmpeg took the size of the minimized window.
        let shrunk = if self.started_minimized.load(Ordering::SeqCst) { *self.current_window.lock().unwrap() } else { None };
        let restored = || shrunk.is_some_and(|h| display::window_alive(h) && !display::minimized(h));
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let back = restored();
            let newest = self.newest_chunk();
            let lost = pace.as_mut().is_some_and(|p| p.lost(newest, Instant::now()));
            // A clip that is being saved keeps its chunks.
            if (back || lost) && self.saving.load(Ordering::SeqCst) == 0 {
                if back || self.may_restart() {
                    log::info!("{}, restarting recording", if back { "the window is there again" } else { "nothing to record for a while" });
                    self.restart_if(Some(gen));
                    return;
                }
                log::warn!("too many restarts, the recording goes on as it is");
                pace = None;
            }
            let mut inner = self.inner.lock().unwrap();
            // Stopped on purpose, or replaced by a restart: nothing to report.
            if self.stopping.load(Ordering::SeqCst) || gen != self.gen.load(Ordering::SeqCst) {
                return;
            }
            let exited = match inner.child.as_mut() {
                Some(c) => matches!(c.try_wait(), Ok(Some(_))),
                None => return,
            };
            if exited && restored() {
                drop(inner); // it did not survive the window's change of size
                log::info!("the window is there again, restarting recording");
                self.restart_if(Some(gen));
                return;
            }
            if exited {
                let err = Self::last_ffmpeg_error();
                log::error!("ffmpeg exited: {err}");
                Self::cleanup(&mut inner);
                self.running.store(false, Ordering::SeqCst);
                drop(inner);
                self.end_session_part(false);
                (self.on_status)("error", &tf("rec_aborted", &[("e", &err)]));
                return;
            }
        }
    }

    pub fn stop(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
        self.stopping.store(true, Ordering::SeqCst);
        self.halt(false, None);
    }

    /// `goes_on`: for a restart. `gen`: only that recording (None if it is no longer there).
    /// Returns whether it was running.
    fn halt(&self, goes_on: bool, gen: Option<u64>) -> Option<bool> {
        let mut inner = self.inner.lock().unwrap();
        if gen.is_some_and(|g| g != self.gen.load(Ordering::SeqCst) || self.stopping.load(Ordering::SeqCst)) {
            return None;
        }
        self.stopping.store(true, Ordering::SeqCst);
        let was = self.running.swap(false, Ordering::SeqCst);
        Self::cleanup(&mut inner);
        drop(inner);
        // Session: the current part is done; it goes on after a restart, ends otherwise.
        if !goes_on {
            if let Some((_, _, p)) = self.perf.lock().unwrap().take() {
                p.stop();
            }
        }
        self.end_session_part(goes_on);
        *self.stream_since.lock().unwrap() = None;
        if !goes_on {
            *self.stream.lock().unwrap() = None; // the stream ends with the recording
        }
        if was {
            log::info!("buffer stopped");
        }
        if !goes_on {
            (self.on_status)("stopped", t("status_off"));
        }
        Some(was)
    }

    /// The recording restarts itself at most three times in five minutes.
    fn may_restart(&self) -> bool {
        let mut r = self.restarts.lock().unwrap();
        r.retain(|t| t.elapsed() < Duration::from_secs(300));
        r.push(Instant::now());
        r.len() <= 3
    }

    fn cleanup(inner: &mut Inner) {
        // Kill ffmpeg first: a blocked audio write then fails and the mixer can exit.
        if let Some(mut c) = inner.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(m) = inner.mixer.take() {
            m.stop();
        }
        if let Some(r) = inner.reader.take() {
            let _ = r.join();
        }
    }

    /// Measure FPS, CPU and GPU of the recorded monitor and game (setting "perf_data").
    fn start_perf(&self, cfg: &Config) {
        let mut p = self.perf.lock().unwrap();
        // Not with the test picture, unless a test wants it (CLIPTOOL_TEST_PERF; counts screen updates only).
        let test = Self::test_source(cfg.fps).is_some() && crate::util::test_env("CLIPTOOL_TEST_PERF").is_none();
        if !cfg.perf_data || test {
            if let Some((_, _, old)) = p.take() {
                old.stop();
            }
            return;
        }
        let monitor = self.current_monitor.lock().unwrap().or_else(crate::display::primary_output).unwrap_or(0);
        let pid = *self.game_pid.lock().unwrap();
        if p.as_ref().map(|(m, g, _)| *m == monitor && *g == pid).unwrap_or(false) {
            return;
        }
        if let Some((_, _, old)) = p.take() {
            old.stop();
        }
        *p = Some((monitor, pid, crate::perf::PerfSampler::start(monitor, pid)));
    }

    /// Keep the performance data of the chunks `nums` for the clip `key`.
    fn save_perf(&self, key: &str, nums: &[u64]) {
        let (Some(first), Some(last)) = (nums.first(), nums.last()) else { return };
        let index = self.chunk_index();
        let Some(start) = index.iter().find(|c| c.0 == *first).map(|c| c.1) else { return };
        let end = index.iter().find(|c| c.0 == last + 1).map(|c| c.1).unwrap_or_else(SystemTime::now);
        let samples = match self.perf.lock().unwrap().as_ref() {
            Some((_, _, p)) => p.since(start),
            None => return,
        };
        if let Some(d) = crate::perflog::build(&samples, start, end) {
            crate::perflog::save(key, &d);
        }
    }

    // -------------------------------------------------------------- buffer
    fn segments() -> Vec<(u64, PathBuf)> {
        let mut v: Vec<(u64, PathBuf)> = std::fs::read_dir(config::buffer_dir())
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        let num = name.strip_prefix("seg_")?.strip_suffix(".ts")?.parse().ok()?;
                        Some((num, e.path()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    /// (number, start) of the chunks there are, oldest first. The last one is still being written.
    fn chunk_index(&self) -> Vec<(u64, SystemTime)> {
        if self.in_ram() {
            let m = self.mem.lock().unwrap();
            let Some(st) = m.as_ref() else { return Vec::new() };
            let mut v: Vec<(u64, SystemTime)> = st.ring.chunks.iter().map(|c| (c.num, c.start)).collect();
            if let Some(cur) = st.current {
                v.push(cur);
            }
            v
        } else {
            Self::segments()
                .into_iter()
                .map(|(n, p)| (n, p.metadata().and_then(|m| m.created()).unwrap_or(SystemTime::UNIX_EPOCH)))
                .collect()
        }
    }

    /// Number of the chunk being written.
    fn newest_chunk(&self) -> Option<u64> {
        if self.in_ram() {
            let m = self.mem.lock().unwrap();
            let st = m.as_ref()?;
            st.current.map(|c| c.0).or_else(|| st.ring.chunks.back().map(|c| c.num))
        } else {
            Self::segments().last().map(|s| s.0)
        }
    }

    fn cleanup_loop(self: Arc<Self>, gen: u64) {
        loop {
            std::thread::sleep(Duration::from_millis(500));
            if self.stopping.load(Ordering::SeqCst) || gen != self.gen.load(Ordering::SeqCst) {
                return;
            }
            if self.in_ram() {
                continue; // the ring drops old chunks itself
            }
            let segs = Self::segments();
            // Hand finished segments to a running session.
            if let Some((last, _)) = segs.last() {
                let from = *self.last_emitted.lock().unwrap();
                for (num, path) in segs.iter().filter(|(n, _)| n < last && from.map_or(true, |f| *n > f)) {
                    if self.session.lock().unwrap().is_some() {
                        if let Ok(data) = std::fs::read(path) {
                            self.chunk_done(*num, &data, &[]);
                        }
                    }
                    *self.last_emitted.lock().unwrap() = Some(*num);
                }
            }
            let keep = (self.cfg().buffer_seconds as f64 / SEGMENT_S as f64).ceil() as usize + 2;
            if segs.len() > keep {
                let protected = self.protected.lock().unwrap().clone();
                let emitted = self.last_emitted.lock().unwrap().unwrap_or(0);
                for (num, path) in &segs[..segs.len() - keep] {
                    if !protected.contains(num) && *num <= emitted {
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
        }
    }

    pub fn buffered_seconds(&self) -> u32 {
        (self.chunk_index().len().saturating_sub(1) as u32) * SEGMENT_S
    }

    /// Memory the buffer uses right now (0 for the disk buffer).
    pub fn buffer_bytes(&self) -> usize {
        self.mem.lock().unwrap().as_ref().map(|m| m.ring.bytes()).unwrap_or(0)
    }

    // ------------------------------------------------------------- markers
    /// Mark this moment. The next clip that covers it shows the marker in its player.
    pub fn add_marker(&self) -> Result<(), String> {
        if !self.running() {
            return Err(t("no_clip").into());
        }
        let (num, start) = self.chunk_index().pop().ok_or_else(|| t("buffer_empty").to_string())?;
        // The chunk began with its keyframe at `start`.
        let into = SystemTime::now().duration_since(start).map(|d| d.as_secs_f64()).unwrap_or(0.0).clamp(0.0, SEGMENT_S as f64);
        let mut m = self.markers.lock().unwrap();
        let oldest = self.chunk_index().first().map(|s| s.0).unwrap_or(0);
        m.retain(|x| x.0 >= oldest);
        m.push((num, into));
        drop(m);
        if let Some(sess) = self.session.lock().unwrap().as_mut() {
            if num >= sess.from {
                let first = sess.current.as_ref().and_then(|p| p.first).unwrap_or(sess.from);
                let t = (num.saturating_sub(first)) as f64 * SEGMENT_S as f64 + into;
                if let Some(p) = sess.current.as_mut() {
                    p.markers.push(t);
                } else {
                    // The part file opens with its first chunk; keep the marker until then.
                    self.markers.lock().unwrap().push((u64::MAX - num, t));
                }
            }
        }
        log::info!("marker at chunk {num} + {into:.2} s");
        Ok(())
    }

    // ---------------------------------------------------------------- clip
    /// Join chunks `nums` into an MP4 at `out` (stream copy, no re-encode).
    fn write_chunks(&self, ffmpeg: &Path, nums: &[u64], out: &Path) -> Result<(), String> {
        // The chunk data first (memory: cheap shared copies; disk: the files are read while writing).
        let src = if self.in_ram() {
            let m = self.mem.lock().unwrap();
            let st = m.as_ref().ok_or_else(|| t("buffer_empty").to_string())?;
            let data: Vec<Arc<Vec<u8>>> = st.ring.chunks.iter().filter(|c| nums.contains(&c.num)).map(|c| c.data.clone()).collect();
            Src::Mem(st.header.clone(), data)
        } else {
            let segs = Self::segments();
            Src::Files(segs.into_iter().filter(|(n, _)| nums.contains(n)).map(|(_, p)| p).collect())
        };
        if av1::is_av1(&src) {
            return av1::save(ffmpeg, &src, None, out).map_err(|e| tf("save_failed", &[("e", &e)]));
        }
        let mut last_err = String::new();
        // Second try without audio: if the audio feed died, the audio track has no packets and
        // the MP4 muxer refuses it.
        for maps in [&["-map", "0:v", "-map", "0:a?"][..], &["-map", "0:v"][..]] {
            let mut child = hidden_command(ffmpeg)
                .args(["-hide_banner", "-loglevel", "error", "-y"])
                .args(buffer::TS_INPUT)
                .args(["-i", "pipe:0"])
                .args(maps)
                .args(["-c", "copy", "-movflags", "+faststart"])
                .arg(out)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| e.to_string())?;
            let mut stdin = child.stdin.take().ok_or("no stdin")?;
            let feed: Result<(), std::io::Error> = (|| {
                match &src {
                    Src::Mem(header, data) => {
                        stdin.write_all(header)?;
                        for d in data {
                            stdin.write_all(d)?;
                        }
                    }
                    Src::Files(paths) => {
                        for p in paths {
                            stdin.write_all(&std::fs::read(p)?)?;
                        }
                    }
                }
                Ok(())
            })();
            drop(stdin);
            let r = child.wait_with_output().map_err(|e| e.to_string())?;
            if feed.is_ok() && r.status.success() && out.exists() {
                return Ok(());
            }
            last_err = String::from_utf8_lossy(&r.stderr).chars().rev().take(300).collect::<String>().chars().rev().collect();
            if let Err(e) = feed {
                last_err = format!("{e} {last_err}");
            }
            log::warn!("joining chunks failed ({maps:?}): {last_err}");
            let _ = std::fs::remove_file(out);
        }
        Err(tf("save_failed", &[("e", &last_err)]))
    }

    /// The last `seconds` before this call into `out`. Returns the chunk numbers used.
    fn save_range(&self, seconds: u32, out: &Path) -> Result<Vec<u64>, String> {
        let _saving = Busy::new(&self.saving);
        let ffmpeg = self.ensure_ffmpeg()?;
        let current = self.newest_chunk().ok_or_else(|| t("buffer_empty").to_string())?;
        // Wait until the chunk that contains "now" is closed, so the moment the hotkey was
        // pressed is in the clip.
        let deadline = Instant::now() + Duration::from_millis(SEGMENT_S as u64 * 1000 + 2500);
        while self.running()
            && Instant::now() < deadline
            && self.newest_chunk().unwrap_or(0) <= current
        {
            std::thread::sleep(Duration::from_millis(50));
        }
        let count = (seconds as f64 / SEGMENT_S as f64).ceil() as usize;
        // If ffmpeg stopped meanwhile, the last chunk may be cut short; still usable.
        let all: Vec<u64> = self.chunk_index().into_iter().map(|s| s.0).filter(|n| *n <= current).collect();
        let chosen = all[all.len().saturating_sub(count)..].to_vec();
        if chosen.is_empty() {
            return Err(t("buffer_empty").into());
        }
        self.protected.lock().unwrap().extend(chosen.iter().copied());
        let r = self.write_chunks(&ffmpeg, &chosen, out);
        let mut p = self.protected.lock().unwrap();
        for n in &chosen {
            p.remove(n);
        }
        r.map(|_| chosen)
    }

    /// Save the last `clip_seconds` (or `seconds`) before this call as MP4. Blocks ~0-2 s.
    /// `label`: appended to the file name (e.g. "Ace").
    pub fn save_clip(&self, seconds: Option<u32>, label: Option<&str>) -> Result<PathBuf, String> {
        let _saving = Busy::new(&self.saving);
        let cfg = self.cfg();
        let name = self.clip_name();
        let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string();
        let out_dir = PathBuf::from(&cfg.output_dir);
        std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
        let base = match label { Some(l) => format!("{name}_{stamp}_{l}"), None => format!("{name}_{stamp}") };
        let mut out = out_dir.join(format!("{base}.mp4"));
        let mut i = 2;
        while out.exists() {
            out = out_dir.join(format!("{base}_{i}.mp4"));
            i += 1;
        }
        let nums = self.save_range(seconds.unwrap_or(cfg.clip_seconds), &out)?;
        log::info!("clip saved: {} ({} chunks)", out.display(), nums.len());
        self.save_perf(&crate::library::key(&out_dir, &out), &nums);
        if let (Some(first), Some(last)) = (nums.first(), nums.last()) {
            let times = marker_times(&self.markers.lock().unwrap(), *first, *last);
            if !times.is_empty() {
                crate::library::set_markers(&crate::library::key(&out_dir, &out), times);
            }
        }
        Ok(out)
    }

    /// The last `seconds` into a temporary file (instant replay over the game).
    pub fn save_temp(&self, seconds: u32) -> Result<PathBuf, String> {
        let dir = std::env::temp_dir().join(if cfg!(test) { "ClipTool-Replay-Test" } else { "ClipTool-Replay" });
        let _ = std::fs::create_dir_all(&dir);
        let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        // Older replays go (one may still be playing: it is removed next time).
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let _ = std::fs::remove_file(e.path());
            }
        }
        let out = dir.join(format!("replay-{stamp}.mp4"));
        self.save_range(seconds, &out)?;
        Ok(out)
    }

    fn clip_name(&self) -> String {
        self.game_name.lock().unwrap().clone()
            .or_else(|| games::foreground_game().map(|g| g.name))
            .unwrap_or_else(foreground_app_name)
    }

    // ------------------------------------------------------------- session
    /// Record everything from now on until stop_session (or the recording ends).
    pub fn start_session(&self) -> Result<(), String> {
        if !self.running() {
            return Err(t("no_clip").into());
        }
        let mut s = self.session.lock().unwrap();
        if s.is_some() {
            return Ok(());
        }
        let from = self.chunk_index().last().map(|c| c.0).unwrap_or(0);
        *s = Some(Session {
            name: crate::util::safe_filename(&self.clip_name()),
            stamp: chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string(),
            part: 1,
            from,
            current: None,
            started: Instant::now(),
            bytes: 0,
        });
        drop(s);
        if !self.in_ram() {
            // Disk buffer: segments before the current one are not part of the session.
            if let Some(prev) = from.checked_sub(1) {
                *self.last_emitted.lock().unwrap() = Some(prev);
            }
        }
        log::info!("session started at chunk {from}");
        Ok(())
    }

    /// Stop the session: its file is finished in the background (RecEvent::SessionSaved).
    pub fn stop_session(&self) {
        self.end_session_part(false);
    }

    /// (seconds, bytes) of the running session.
    pub fn session_info(&self) -> Option<(u64, u64)> {
        self.session.lock().unwrap().as_ref().map(|s| (s.started.elapsed().as_secs(), s.bytes))
    }

    /// A finished chunk: into the session file, if one runs.
    fn chunk_done(&self, num: u64, data: &[u8], header: &[u8]) {
        let mut s = self.session.lock().unwrap();
        let Some(sess) = s.as_mut() else { return };
        if num < sess.from {
            return;
        }
        if sess.current.is_none() {
            let dir = PathBuf::from(&self.cfg().output_dir);
            let _ = std::fs::create_dir_all(&dir);
            let ts = dir.join(format!(".{}_{}_session{}.ts", sess.name, sess.stamp, sess.part));
            match std::fs::File::create(&ts) {
                Ok(mut file) => {
                    let _ = file.write_all(header);
                    // Markers set before the first chunk arrived.
                    let mut early = Vec::new();
                    self.markers.lock().unwrap().retain(|(k, t)| {
                        if *k > u64::MAX / 2 {
                            early.push(*t);
                            false
                        } else {
                            true
                        }
                    });
                    sess.current = Some(Part { ts, file, first: Some(num), markers: early });
                }
                Err(e) => {
                    log::error!("session file: {e}");
                    *s = None;
                    drop(s);
                    // In its own thread: it may wait for the main thread, which waits for this one when ClipTool quits.
                    let (f, e) = (self.events.lock().unwrap().clone(), e.to_string());
                    if let Some(f) = f {
                        std::thread::spawn(move || f(RecEvent::SessionFailed(e)));
                    }
                    return;
                }
            }
        }
        if let Some(p) = sess.current.as_mut() {
            if let Err(e) = p.file.write_all(data) {
                log::error!("session write: {e}");
            }
            sess.bytes += data.len() as u64;
        }
    }

    /// Close the current part (it becomes an MP4 in the background). `goes_on`: the recording
    /// restarts and the session continues in a new part.
    fn end_session_part(&self, goes_on: bool) {
        let mut s = self.session.lock().unwrap();
        let Some(sess) = s.as_mut() else { return };
        let part = sess.current.take();
        let (name, stamp, no) = (sess.name.clone(), sess.stamp.clone(), sess.part);
        if goes_on {
            sess.part += 1;
            sess.from = 0; // chunk numbers start again
        } else {
            *s = None;
            log::info!("session stopped");
        }
        let Some(p) = part else { return };
        FINISHING.fetch_add(1, Ordering::SeqCst); // before anyone sees that the session is over: quitting waits for this
        drop(s);
        let Ok(ffmpeg) = self.ensure_ffmpeg() else {
            FINISHING.fetch_sub(1, Ordering::SeqCst);
            return;
        };
        let dir = PathBuf::from(&self.cfg().output_dir);
        let events = self.events.lock().unwrap().clone();
        std::thread::spawn(move || {
            drop(p.file);
            let base = if no > 1 { format!("{name}_{stamp}_Session_{}{no}", t("part_suffix")) } else { format!("{name}_{stamp}_Session") };
            let mut out = dir.join(format!("{base}.mp4"));
            let mut i = 2;
            while out.exists() {
                out = dir.join(format!("{base}_{i}.mp4"));
                i += 1;
            }
            let src = Src::Files(vec![p.ts.clone()]);
            let ok = if av1::is_av1(&src) {
                av1::save(&ffmpeg, &src, Some(&dir), &out).is_ok()
            } else {
                hidden_command(&ffmpeg)
                    .args(["-hide_banner", "-loglevel", "error", "-y"])
                    .args(buffer::TS_INPUT)
                    .arg("-i")
                    .arg(&p.ts)
                    .args(["-map", "0:v", "-map", "0:a?", "-c", "copy", "-movflags", "+faststart"])
                    .arg(&out)
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false)
            };
            let ev = if ok && out.exists() {
                let _ = std::fs::remove_file(&p.ts);
                if !p.markers.is_empty() {
                    let mut m = p.markers.clone();
                    m.sort_by(|a, b| a.total_cmp(b));
                    crate::library::set_markers(&crate::library::key(&dir, &out), m);
                }
                log::info!("session saved: {}", out.display());
                RecEvent::SessionSaved(out)
            } else {
                // Keep the raw file: it plays in most players and nothing is lost.
                log::error!("session remux failed, kept {}", p.ts.display());
                RecEvent::SessionFailed(p.ts.display().to_string())
            };
            FINISHING.fetch_sub(1, Ordering::SeqCst);
            if let Some(f) = events {
                f(ev);
            }
        });
    }

    // -------------------------------------------------------------- stream
    /// Start (Some) or stop (None) the live stream. The recording restarts for it.
    pub fn set_stream(self: &Arc<Self>, target: Option<StreamTarget>) {
        *self.stream.lock().unwrap() = target;
        *self.stream_error.lock().unwrap() = None;
        if self.running() {
            self.restart();
        }
    }

    pub fn streaming(&self) -> bool {
        self.stream.lock().unwrap().is_some()
    }

    /// Seconds the stream has been live (None if not streaming).
    pub fn stream_seconds(&self) -> Option<u64> {
        self.stream_since.lock().unwrap().map(|t| t.elapsed().as_secs())
    }

    /// While streaming: a failed connection shows up in ffmpeg's log (the recording goes on).
    fn stream_watch(self: Arc<Self>, gen: u64) {
        let pats = ["slave muxer", "connection refused", "connection reset", "failed to connect", "rtmp", "broken pipe",
                    "error writing", "server returned"];
        loop {
            std::thread::sleep(Duration::from_secs(2));
            if self.stopping.load(Ordering::SeqCst) || gen != self.gen.load(Ordering::SeqCst) || !self.streaming() {
                return;
            }
            let log = std::fs::read_to_string(config::ffmpeg_log()).unwrap_or_default();
            let hit = log.lines().skip(1).map(str::trim).find(|l| {
                let l = l.to_lowercase();
                pats.iter().any(|p| l.contains(p)) && (l.contains("fail") || l.contains("error") || l.contains("refused")
                    || l.contains("reset") || l.contains("returned"))
            });
            if let Some(line) = hit {
                let msg = stream_reason(line);
                log::warn!("stream failed: {msg}");
                *self.stream_error.lock().unwrap() = Some(msg.clone());
                *self.stream_since.lock().unwrap() = None;
                self.event(RecEvent::StreamFailed(msg));
                return;
            }
        }
    }

    // ---------------------------------------------------------- screenshot
    /// Screenshot of the game window (or the recorded monitor) to <output_dir>\Screenshots.
    pub fn screenshot(&self) -> Result<PathBuf, String> {
        let ffmpeg = self.ensure_ffmpeg()?;
        let cfg = self.cfg();
        let name = self.clip_name();
        let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string();
        let dir = PathBuf::from(&cfg.output_dir).join("Screenshots");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut out = dir.join(format!("{name}_{stamp}.png"));
        let mut i = 2;
        while out.exists() {
            out = dir.join(format!("{name}_{stamp}_{i}.png"));
            i += 1;
        }
        let window = if cfg.capture_window {
            self.window_override.lock().unwrap().filter(|h| display::window_alive(*h))
        } else {
            None
        };
        let monitor = self.current_monitor.lock().unwrap()
            .or(*self.monitor_override.lock().unwrap())
            .or_else(display::primary_output)
            .unwrap_or(cfg.monitor);
        let mut sources = Vec::new();
        if let Some(hwnd) = window {
            sources.push(format!("gfxcapture=hwnd={hwnd}:max_framerate=10:capture_cursor=0"));
        }
        sources.push(format!("ddagrab=output_idx={monitor}:framerate=10:draw_mouse=0"));
        for src in sources {
            let ok = hidden_command(&ffmpeg)
                .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", &src,
                       "-vf", "hwdownload,format=bgra", "-frames:v", "1"])
                .arg(&out)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if ok && out.exists() {
                log::info!("screenshot saved: {}", out.display());
                return Ok(out);
            }
        }
        Err(t("screenshot_failed").into())
    }

    // ------------------------------------------------------------- preview
    /// Single screenshot of a monitor (to check the monitor index).
    pub fn grab_preview(&self, monitor: u32, out_png: &Path) -> Result<(), String> {
        let ffmpeg = self.ensure_ffmpeg()?;
        let ok = hidden_command(ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i",
                   &format!("ddagrab=output_idx={monitor}:framerate=5"),
                   "-vf", "hwdownload,format=bgra,scale=640:-2", "-frames:v", "1"])
            .arg(out_png)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok { Ok(()) } else { Err(tf("monitor_missing", &[("n", &monitor.to_string())])) }
    }
}

/// Clip times of the markers that fall into chunks first..=last (the chunks of a clip).
pub fn marker_times(markers: &[(u64, f64)], first: u64, last: u64) -> Vec<f64> {
    let mut v: Vec<f64> = markers
        .iter()
        .filter(|(seg, _)| *seg >= first && *seg <= last)
        .map(|(seg, into)| (((seg - first) as f64 * SEGMENT_S as f64 + into) * 100.0).round() / 100.0)
        .collect();
    v.sort_by(|a, b| a.total_cmp(b));
    v.dedup_by(|b, a| *b - *a < 0.3);
    v
}

#[cfg(test)]
mod marker_tests {
    use super::*;

    /// A recording second by second: `chunk(t)` is the chunk being written. When does it have to start again?
    fn lost_at(secs: u32, chunk: impl Fn(f64) -> Option<u64>) -> Option<f64> {
        let t0 = Instant::now();
        let mut p = Pace::new(t0);
        (0..secs * 2).map(|i| (i + 1) as f64 * 0.5).find(|t| p.lost(chunk(*t), t0 + Duration::from_secs_f64(*t)))
    }

    #[test]
    fn pace_of_the_recording() {
        // Chunks at their time, the first one after 1 s: nothing to do, for hours.
        let normal = |t: f64| (t >= 1.0).then(|| ((t - 1.0) / 2.0) as u64);
        assert_eq!(lost_at(7200, normal), None);
        // Away from 20 s on, for `away` seconds; then it makes up `speed` seconds in a second.
        let pause = |away: f64, speed: f64| move |t: f64| {
            let at = if t < 20.0 { t } else if t < 20.0 + away { 20.0 } else { t.min(20.0 + (t - 20.0 - away) * speed) };
            (at >= 1.0).then(|| ((at - 1.0) / 2.0) as u64)
        };
        // While it lasts nothing happens, however long.
        assert_eq!(lost_at(3600, pause(1e9, 1.0)), None);
        // A light recording makes up for it at once: nothing is lost.
        for (away, speed) in [(5.0, 2.0), (9.0, 2.0), (34.0, 8.0), (60.0, 10.0), (1320.0, 150.0)] {
            assert_eq!(lost_at(2000, pause(away, speed)), None, "{away} s, {speed}x");
        }
        // A heavy one would be behind for long: it starts again soon after the return.
        for (away, speed) in [(60.0, 2.0), (60.0, 1.0), (300.0, 4.0), (1320.0, 3.0), (30.0, 1.0)] {
            let at = lost_at(2000, pause(away, speed)).unwrap_or(0.0);
            assert!((20.0 + away + 2.0..=20.0 + away + 5.0).contains(&at), "{away} s, {speed}x: {at}");
        }
        // Away again while it makes up for it: decided after the second return.
        let twice = |t: f64| {
            let at = if t < 20.0 { t } else if t < 80.0 { 20.0 } else if t < 81.0 { 20.0 + (t - 80.0) * 2.0 } else if t < 181.0 { 22.0 }
                     else { 22.0 + (t - 181.0) * 2.0 };
            (at >= 1.0).then(|| ((at - 1.0) / 2.0) as u64)
        };
        let at = lost_at(1000, twice).unwrap();
        assert!((183.0..=186.0).contains(&at), "{at}");
        // Nothing to see at the start: sound and picture would not fit together. It stays so until it is restarted.
        let late = |t: f64| (t >= 12.0).then(|| ((t - 12.0) / 2.0) as u64);
        assert_eq!(lost_at(100, late), Some(12.0));
        let t0 = Instant::now();
        let mut p = Pace::new(t0);
        assert!(p.lost(Some(0), t0 + Duration::from_secs(12)) && p.lost(Some(40), t0 + Duration::from_secs(90)) && p.lost(None, t0 + Duration::from_secs(91)));
        // A slow start is none.
        assert_eq!(lost_at(100, |t| (t >= 4.5).then(|| ((t - 4.5) / 2.0) as u64)), None);
        // The list of chunks cannot be read for a moment.
        assert_eq!(lost_at(100, |t| if (30.0..45.0).contains(&t) { None } else { normal(t) }), None);
        // More chunks than time (an encoder that sets keyframes of its own) is no reason either.
        assert_eq!(lost_at(100, |t| Some((t * 2.0) as u64)), None);
    }

    #[test]
    fn restarts_itself_only_a_few_times() {
        let r = Recorder::new(Arc::new(Mutex::new(Config::default())), Arc::new(|_: &str, _: &str| {}));
        assert_eq!((0..5).map(|_| r.may_restart()).collect::<Vec<_>>(), vec![true, true, true, false, false]);
        *r.restarts.lock().unwrap() = vec![Instant::now() - Duration::from_secs(301); 9];
        assert!(r.may_restart());
    }

    #[test]
    fn processor_encoders() {
        let cfg = Config::default();
        let a = |enc: &str, rate: u32| Recorder::video_args(&cfg, "cpu", enc, rate, Frames::Soft).join(" ");
        assert!(a("libsvtav1", 400).contains("-maxrate 100M -bufsize 200M") && a("libsvtav1", 60).contains("-maxrate 60M"), "SVT-AV1 takes no more than 100");
        assert!(a("libx264", 400).contains("-maxrate 400M -bufsize 800M") && a("libx264", 400).contains("-sc_threshold 0"));
        assert!(a("libx265", 400).contains("scenecut=0"));
        assert!(Recorder::video_args(&cfg, "amf", "av1_amf", 50, Frames::D3d11).join(" ").contains("-header_insertion_mode gop"));
        assert!(!Recorder::video_args(&cfg, "amf", "hevc_amf", 50, Frames::D3d11).join(" ").contains("header_insertion"));
    }

    #[test]
    fn markers_in_clip() {
        let m = [(3, 0.5), (10, 1.25), (12, 0.0), (12, 0.1), (20, 1.0)];
        // Clip of chunks 10..=15: starts at chunk 10.
        assert_eq!(marker_times(&m, 10, 15), vec![1.25, 4.0]);
        assert_eq!(marker_times(&m, 0, 3), vec![6.5]);
        assert!(marker_times(&m, 21, 30).is_empty());
    }

    #[test]
    fn stream_output_args() {
        let st = StreamTarget { url: "rtmp://x/app/key".into(), bitrate_k: 6000, height: 1080, fps: 60 };
        let a = Recorder::stream_args("nvenc", Frames::D3d11, 2560, 1440, 60, &st, None).join(" ");
        assert!(a.contains("scale_d3d11=width=1920:height=1080") && a.contains("-b:v 6000k") && a.contains("-g 120"), "{a}");
        let a = Recorder::stream_args("amf", Frames::D3d11, 1920, 1080, 144, &StreamTarget { fps: 60, ..st.clone() }, None).join(" ");
        assert!(a.starts_with("-vf fps=60,hwdownload") && !a.contains("scale=") && a.contains("-r 60"), "{a}");
        let a = Recorder::stream_args("nvenc", Frames::Hdr, 3840, 2160, 60, &st, None).join(" ");
        assert!(a.contains("libplacebo") && a.contains("scale=1920:1080"), "{a}");
        // A server of one's own: as much as the recording has, never more.
        let own = StreamTarget { fps: 240, height: 2160, bitrate_k: 500_000, ..st.clone() };
        let a = Recorder::stream_args("nvenc", Frames::D3d11, 3840, 2160, 240, &own, None).join(" ");
        assert!(a.contains("-b:v 500000k -maxrate 500000k -bufsize 1000000k") && a.contains("-r 240") && a.contains("-g 480") && a.contains("-preset p1")
                && !a.contains("-vf"), "{a}");
        let a = Recorder::stream_args("nvenc", Frames::D3d11, 1920, 1080, 60, &own, None).join(" ");
        assert!(a.contains("-r 60") && a.contains("-preset p4") && !a.contains("-vf"), "{a}");
        let a = Recorder::stream_args("nvenc", Frames::D3d11, 3840, 2160, 240, &StreamTarget { fps: 144, height: 1440, ..own }, None).join(" ");
        assert!(a.starts_with("-vf fps=144,scale_d3d11=width=2560:height=1440") && a.contains("-r 144"), "{a}");
        // Overlays need the frames in memory: after the GPU scaling.
        let a = Recorder::stream_args("nvenc", Frames::D3d11, 2560, 1440, 60, &st, Some("drawtext=textfile=chat.txt")).join(" ");
        assert!(a.contains("scale_d3d11=width=1920:height=1080,hwdownload,format=bgra,drawtext=textfile=chat.txt"), "{a}");
        let a = Recorder::stream_args("amf", Frames::D3d11, 1920, 1080, 60, &st, Some("drawtext=x")).join(" ");
        assert!(a.contains("hwdownload,format=bgra,format=nv12,drawtext=x"), "{a}");
    }

    #[test]
    fn stream_errors_and_key() {
        crate::i18n::set("de");
        let refused = "[tee @ 0000013] Slave muxer #0 failed: Error number -138 occurred, continuing with 1/2 slaves.";
        assert_eq!(stream_reason(refused), t("stream_unreachable"));
        assert_eq!(stream_reason("[flv @ 0001] Failed to update header with correct duration: Error number -32 occurred"),
                   t("stream_dropped"));
        assert_eq!(stream_reason("[tee @ 0001] Slave muxer #0 failed: Something else"), "Slave muxer #0 failed: Something else");
        // ffmpeg's messages reach the log without the address or the key.
        let path = std::env::temp_dir().join(format!("cliptool-mask-test-{}.log", std::process::id()));
        let url = "rtmp://live.twitch.tv/app/live_123456_secretkey";
        let input = format!("[tee] Slave '[f=flv]{url}': error opening\nrtmp: failed for live_123456_secretkey\nother line\n");
        mask_log(input.as_bytes(), std::fs::File::create(&path).unwrap(), url);
        let out = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(!out.contains("secretkey") && out.contains("[stream]") && out.contains("[key]") && out.contains("other line"), "{out}");
    }

    /// These tests set environment variables: one at a time.
    static ENV: Mutex<()> = Mutex::new(());

    struct Env(Vec<(&'static str, Option<std::ffi::OsString>)>);

    impl Env {
        fn set(root: &Path) -> Env {
            let names = ["LOCALAPPDATA", "APPDATA", "CLIPTOOL_TEST_SOURCE", "CLIPTOOL_TEST_AUDIO"];
            let old = Env(names.iter().map(|n| (*n, std::env::var_os(n))).collect());
            std::env::set_var("LOCALAPPDATA", root.join("local"));
            std::env::set_var("APPDATA", root.join("roaming"));
            std::env::set_var("CLIPTOOL_TEST_SOURCE", "1");
            std::env::set_var("CLIPTOOL_TEST_AUDIO", "1");
            old
        }
    }

    impl Drop for Env {
        fn drop(&mut self) {
            for (k, v) in &self.0 {
                match v {
                    Some(v) => std::env::set_var(k, v),
                    None => std::env::remove_var(k),
                }
            }
        }
    }

    /// Nothing to see after the start: the recording starts again when it comes, but not while a
    /// clip is being saved. And a recording that was stopped stays stopped, whatever restarts it.
    #[test]
    fn restarts_itself_and_stays_stopped() {
        let Ok(ff) = find_ffmpeg("") else { return };
        let _one = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("cliptool-restart-test-{}", std::process::id()));
        let env = Env::set(&root);
        let status: Arc<Mutex<Vec<String>>> = Arc::default();
        let st = status.clone();
        let cfg = Config {
            output_dir: root.join("clips").to_string_lossy().into_owned(), buffer_mode: "ram".into(), fps: 30, buffer_seconds: 30,
            mic: true, game_audio: true, ffmpeg_path: ff.to_string_lossy().into_owned(), ..Config::default()
        };
        let rec = Recorder::new(Arc::new(Mutex::new(cfg)), Arc::new(move |s: &str, _: &str| st.lock().unwrap().push(s.into())));
        let wait = |secs: f64, f: &dyn Fn() -> bool| -> bool {
            let until = Instant::now() + Duration::from_secs_f64(secs);
            while !f() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(20));
            }
            f()
        };
        rec.pick_encoder().unwrap();
        std::env::set_var("CLIPTOOL_TEST_SOURCE", "late");
        rec.start();
        std::env::set_var("CLIPTOOL_TEST_SOURCE", "1");
        let gen = rec.gen.load(Ordering::SeqCst);
        assert!(rec.running() && rec.newest_chunk().is_none(), "no picture yet");
        let saving = Busy::new(&rec.saving);
        assert!(wait(20.0, &|| rec.newest_chunk().is_some()), "the picture comes");
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(rec.gen.load(Ordering::SeqCst), gen, "not while a clip is being saved");
        drop(saving);
        assert!(wait(6.0, &|| rec.gen.load(Ordering::SeqCst) == gen + 1 && rec.running()), "starts again");
        assert!(wait(5.0, &|| rec.newest_chunk().is_some()));
        std::thread::sleep(Duration::from_millis(2500));
        assert_eq!(rec.gen.load(Ordering::SeqCst), gen + 1, "once");
        assert_eq!(*status.lock().unwrap(), ["running", "starting", "running"], "never reported as stopped");
        // A clip being saved keeps the chunks: a restart waits for it.
        let saving = Busy::new(&rec.saving);
        let r = rec.clone();
        let t = std::thread::spawn(move || r.restart());
        std::thread::sleep(Duration::from_millis(1200));
        assert!(!rec.running() && rec.newest_chunk().is_some(), "waits, and the chunks are still there");
        drop(saving);
        t.join().unwrap();
        assert!(rec.running());
        // Stopped while it restarts.
        for ms in [0, 1, 5, 15, 40, 90, 200, 900] {
            rec.start();
            assert!(rec.running());
            let (a, b) = (rec.clone(), rec.clone());
            let gen = rec.gen.load(Ordering::SeqCst);
            let t = std::thread::spawn(move || if ms % 2 == 0 { a.restart() } else { a.restart_if(Some(gen)); });
            std::thread::sleep(Duration::from_millis(ms));
            b.stop();
            t.join().unwrap();
            assert!(!rec.running() && rec.inner.lock().unwrap().child.is_none(), "stopped after {ms} ms: it stays so");
            assert_eq!(status.lock().unwrap().last().unwrap(), "stopped", "{ms} ms");
            std::thread::sleep(Duration::from_millis(700)); // (an old watch would show itself)
            assert!(!rec.running(), "{ms} ms");
        }
        // Restarting a recording that is no longer the same one: nothing happens.
        rec.start();
        let gen = rec.gen.load(Ordering::SeqCst);
        assert!(!rec.restart_if(Some(gen - 1)) && rec.running() && rec.gen.load(Ordering::SeqCst) == gen);
        rec.stop();
        assert!(!rec.restart_if(Some(gen)) && !rec.running());
        drop(env);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The whole recorder on the test source: memory buffer, clip, marker, session, replay; then
    /// the disk buffer the same way; all of it in H.264 and in AV1. No screen is captured.
    /// Skipped without ffmpeg.
    #[test]
    fn records_from_test_source() {
        let Ok(ff) = find_ffmpeg("") else { return };
        let _one = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("cliptool-rec-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let env = Env::set(&root);
        let clips = root.join("clips");
        for (mode, codec) in [("ram", "h264"), ("disk", "h264"), ("ram", "av1"), ("disk", "av1")] {
            let cfg = Config {
                codec: codec.into(), output_dir: clips.to_string_lossy().into_owned(), buffer_mode: mode.into(), fps: 30, clip_seconds: 4,
                buffer_seconds: 30, mic: true, game_audio: true, separate_tracks: true, ffmpeg_path: ff.to_string_lossy().into_owned(),
                ..Config::default()
            };
            let rec = Recorder::new(Arc::new(Mutex::new(cfg)), Arc::new(|_: &str, _: &str| {}));
            let saved_sessions: Arc<Mutex<Vec<PathBuf>>> = Arc::new(Mutex::new(Vec::new()));
            let ss = saved_sessions.clone();
            rec.set_events(Arc::new(move |e| if let RecEvent::SessionSaved(p) = e { ss.lock().unwrap().push(p) }));
            rec.start();
            assert!(rec.running(), "{mode}: {}", Recorder::last_ffmpeg_error());
            assert_eq!(rec.in_ram(), mode == "ram");
            std::thread::sleep(Duration::from_millis(1500));
            rec.start_session().unwrap();
            std::thread::sleep(Duration::from_secs(5));
            rec.add_marker().unwrap();
            let clip = rec.save_clip(None, Some("Test")).unwrap();
            let replay = rec.save_temp(3).unwrap();
            std::thread::sleep(Duration::from_secs(3));
            rec.stop();
            for _ in 0..40 {
                if !saved_sessions.lock().unwrap().is_empty() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            let p = crate::exports::probe(&ff, &clip).unwrap();
            let info = hidden_command(&ff).arg("-hide_banner").arg("-i").arg(&clip).output().unwrap();
            assert!(String::from_utf8_lossy(&info.stderr).contains(&format!("Video: {codec}")), "{mode}: the clip is {codec}");
            let tracks = crate::audio::channels(&rec.cfg()) / 2;
            assert!(p.duration >= 3.5 && p.duration <= 6.5 && p.audio_tracks == tracks, "{mode} clip: {} s, {} tracks", p.duration, p.audio_tracks);
            let marks = crate::library::markers(&crate::library::key(&clips, &clip));
            assert_eq!(marks.len(), 1, "{mode}: {marks:?}");
            assert!(crate::media::probe_duration(&ff, &replay).unwrap() >= 2.0, "{mode} replay");
            let sessions = saved_sessions.lock().unwrap().clone();
            assert_eq!(sessions.len(), 1, "{mode} session");
            let d = crate::media::probe_duration(&ff, &sessions[0]).unwrap();
            assert!(d >= 7.0 && d <= 16.0, "{mode} session {d} s");
            assert!(!crate::library::markers(&crate::library::key(&clips, &sessions[0])).is_empty(), "{mode} session marker");
            if mode == "ram" {
                assert!(!config::buffer_dir().exists() || Recorder::segments().is_empty(), "nothing on the disk");
            }
        }
        drop(env);
        let _ = std::fs::remove_dir_all(&root);
    }
}

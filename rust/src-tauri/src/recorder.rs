//! Replay buffer: ffmpeg records the screen into short .ts segments; saving a clip
//! joins the newest segments into one MP4 (no re-encode, takes about a second).

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::audio::{self, AudioMixer, RATE};
use crate::config::{self, Config};
use crate::i18n::{t, tf};
use crate::display;
use crate::games;
use crate::util::{find_ffmpeg, foreground_app_name, hidden_command, kill_with_app};

pub const SEGMENT_S: u32 = 2; // keyframe interval = segment length

pub type StatusFn = Arc<dyn Fn(&str, &str) + Send + Sync>; // (state, message) state: running|stopped|error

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

#[derive(Default)]
struct Inner {
    child: Option<Child>,
    mixer: Option<AudioMixer>,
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
    /// Window of the detected game (recorded alone when capture_window is on).
    pub window_override: Mutex<Option<isize>>,
    /// Window of the running recording (None = whole monitor).
    pub current_window: Mutex<Option<isize>>,
    /// Window whose capture failed (recorded as monitor instead; not retried).
    pub window_failed: Mutex<Option<isize>>,
    /// Markers of this recording: (segment number, seconds into that segment).
    markers: Mutex<Vec<(u64, f64)>>,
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
            window_override: Mutex::new(None),
            current_window: Mutex::new(None),
            window_failed: Mutex::new(None),
            markers: Mutex::new(Vec::new()),
        })
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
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

    fn video_args(cfg: &Config, fam: &str, enc: &str, bitrate: u32) -> Vec<String> {
        let q = cfg.quality.to_string();
        let maxrate = format!("{bitrate}M");
        let bufsize = format!("{}M", bitrate * 2);
        let mut a: Vec<String> = Vec::new();
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        if fam == "nvenc" || fam == "nvenc-dl" {
            // ddagrab delivers D3D11 frames; NVENC takes them without a copy to RAM,
            // unless the screen is driven by another GPU (nvenc-dl).
            if fam == "nvenc-dl" {
                a.extend(s(&["-vf", "hwdownload,format=bgra,format=nv12"]));
            }
            a.extend(s(&["-c:v", enc, "-preset", "p5", "-tune", "hq", "-rc", "vbr", "-cq", &q, "-b:v", "0",
                         "-maxrate", &maxrate, "-bufsize", &bufsize, "-forced-idr", "1"]));
        } else {
            a.extend(s(&["-vf", "hwdownload,format=bgra,format=nv12", "-c:v", enc]));
            match fam {
                "amf" => a.extend(s(&["-rc", "qvbr", "-qvbr_quality_level", &q])),
                "qsv" => a.extend(s(&["-global_quality", &q])),
                _ => a.extend(s(&["-preset", if enc == "libsvtav1" { "8" } else { "veryfast" }, "-crf", &q])),
            }
            a.extend(s(&["-maxrate", &maxrate, "-bufsize", &bufsize]));
        }
        a.extend(s(&["-g", &(cfg.fps * SEGMENT_S).to_string(), "-force_key_frames",
                     &format!("expr:gte(t,n_forced*{SEGMENT_S})")]));
        a
    }

    // ---------------------------------------------------------- start/stop
    pub fn start(self: &Arc<Self>) {
        let mut inner = self.inner.lock().unwrap();
        if self.running() {
            return;
        }
        self.stopping.store(false, Ordering::SeqCst);
        let mut result = self.start_locked(&mut inner, true);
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
        (self.on_status)("running", &format!("{} FPS · {}", cfg.fps, self.encoder_name.lock().unwrap()));

        let me = self.clone();
        std::thread::spawn(move || me.watch(gen));
        let me = self.clone();
        std::thread::spawn(move || me.cleanup_loop(gen));
    }

    fn start_locked(&self, inner: &mut Inner, allow_window: bool) -> Result<(), String> {
        let ffmpeg = self.ensure_ffmpeg()?;
        let (fam, enc) = self.pick_encoder()?;
        *self.encoder_name.lock().unwrap() = enc.clone();
        let cfg = self.cfg();
        let buf = config::buffer_dir();
        // Segment numbers start again with the new recording: old markers no longer fit.
        self.markers.lock().unwrap().clear();
        let _ = std::fs::remove_dir_all(&buf);
        std::fs::create_dir_all(&buf).map_err(|e| e.to_string())?;

        // Monitor: the game's (detection), else the primary one in auto mode, else the chosen one.
        let monitor = if cfg.monitor_auto {
            self.monitor_override.lock().unwrap().or_else(display::primary_output).unwrap_or(cfg.monitor)
        } else {
            cfg.monitor
        };
        *self.current_monitor.lock().unwrap() = Some(monitor);
        // Only the game window (Windows Graphics Capture): notifications and other windows stay out.
        let window = if allow_window && cfg.capture_window {
            self.window_override.lock().unwrap().filter(|h| display::window_alive(*h))
        } else {
            None
        };
        *self.current_window.lock().unwrap() = window;
        let cursor = if cfg.draw_mouse { 1 } else { 0 };
        let (grab, (w, h)) = match window {
            Some(hwnd) => (
                format!("gfxcapture=hwnd={hwnd}:max_framerate={}:capture_cursor={cursor}:width=-2:height=-2", cfg.fps),
                display::window_size(hwnd).unwrap_or_else(|| display::size_of(monitor)),
            ),
            None => (
                format!("ddagrab=output_idx={monitor}:framerate={}:draw_mouse={cursor}", cfg.fps),
                display::size_of(monitor),
            ),
        };
        let bitrate = if cfg.bitrate_auto { display::auto_bitrate(cfg.fps, w, h) } else { cfg.max_bitrate_mbps };
        log::info!("recording {} ({w}x{h}), bitrate cap {bitrate} Mbit/s",
                   if window.is_some() { "game window".to_string() } else { format!("monitor {monitor}") });
        let use_audio = audio::enabled(&cfg);
        let mut args: Vec<String> = ["-hide_banner", "-loglevel", "warning", "-nostats", "-y", "-f", "lavfi", "-i"]
            .iter().map(|s| s.to_string()).collect();
        args.push(grab);
        let channels = audio::channels(&cfg);
        if use_audio {
            let layout = if channels == 6 { "6.0" } else { "stereo" };
            args.extend(["-probesize", "32", "-analyzeduration", "0", "-f", "f32le", "-ar", &RATE.to_string(),
                         "-ac", &channels.to_string(), "-ch_layout", layout, "-i", "pipe:0"].iter().map(|s| s.to_string()));
        }
        args.extend(["-map", "0:v"].iter().map(|s| s.to_string()));
        if use_audio {
            if channels == 6 {
                // Track 1 = mix (what players play), track 2 = game only, track 3 = microphone only.
                args.extend(["-filter_complex",
                             "[1:a]asplit=3[a][b][c];[a]pan=stereo|c0=c0|c1=c1[mix];[b]pan=stereo|c0=c2|c1=c3[game];[c]pan=stereo|c0=c4|c1=c5[mic]",
                             "-map", "[mix]", "-map", "[game]", "-map", "[mic]",
                             "-metadata:s:a:0", "title=Mix", "-metadata:s:a:1", "title=Game", "-metadata:s:a:2", "title=Mic"]
                    .iter().map(|s| s.to_string()));
            } else {
                args.extend(["-map", "1:a"].iter().map(|s| s.to_string()));
            }
            args.extend(["-c:a", "aac", "-b:a", &format!("{}k", cfg.audio_bitrate_kbps)].iter().map(|s| s.to_string()));
        }
        args.extend(Self::video_args(&cfg, &fam, &enc, bitrate));
        args.extend(["-fps_mode", "cfr", "-r", &cfg.fps.to_string(), "-f", "segment", "-segment_time",
                     &SEGMENT_S.to_string(), "-segment_format", "mpegts", "-reset_timestamps", "0"]
            .iter().map(|s| s.to_string()));
        args.push(buf.join("seg_%06d.ts").to_string_lossy().into_owned());

        std::fs::create_dir_all(config::app_dir()).map_err(|e| e.to_string())?;
        let mut logf = std::fs::File::create(config::ffmpeg_log()).map_err(|e| e.to_string())?;
        let _ = writeln!(logf, "{} {}\n", ffmpeg.display(), args.join(" "));
        log::info!("starting ffmpeg: {} {}", ffmpeg.display(), args.join(" "));

        let mut child = hidden_command(&ffmpeg)
            .args(&args)
            .stdin(if use_audio { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::null())
            .stderr(Stdio::from(logf))
            .spawn()
            .map_err(|e| tf("ffmpeg_start", &[("e", &e.to_string())]))?;
        kill_with_app(&child);
        if use_audio {
            let stdin: Arc<Mutex<Option<ChildStdin>>> = Arc::new(Mutex::new(child.stdin.take()));
            let sink: audio::Sink = Box::new(move |data: &[u8]| {
                let mut s = stdin.lock().unwrap();
                match s.as_mut() {
                    Some(pipe) => pipe.write_all(data),
                    None => Err(std::io::ErrorKind::BrokenPipe.into()),
                }
            });
            inner.mixer = Some(AudioMixer::start(&cfg, sink));
        }
        inner.child = Some(child);

        // Fail fast if ffmpeg dies right away (wrong monitor, encoder error, ...).
        std::thread::sleep(Duration::from_millis(1500));
        if let Some(Ok(Some(_))) = inner.child.as_mut().map(|c| c.try_wait()) {
            return Err(tf("ffmpeg_died", &[("e", &Self::last_ffmpeg_error())]));
        }
        Ok(())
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
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let mut inner = self.inner.lock().unwrap();
            // Stopped on purpose, or replaced by a restart: nothing to report.
            if self.stopping.load(Ordering::SeqCst) || gen != self.gen.load(Ordering::SeqCst) {
                return;
            }
            let exited = match inner.child.as_mut() {
                Some(c) => matches!(c.try_wait(), Ok(Some(_))),
                None => return,
            };
            if exited {
                let err = Self::last_ffmpeg_error();
                log::error!("ffmpeg exited: {err}");
                Self::cleanup(&mut inner);
                self.running.store(false, Ordering::SeqCst);
                drop(inner);
                (self.on_status)("error", &tf("rec_aborted", &[("e", &err)]));
                return;
            }
        }
    }

    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let mut inner = self.inner.lock().unwrap();
        let was = self.running.swap(false, Ordering::SeqCst);
        Self::cleanup(&mut inner);
        drop(inner);
        if was {
            log::info!("buffer stopped");
        }
        (self.on_status)("stopped", t("status_off"));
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

    fn cleanup_loop(self: Arc<Self>, gen: u64) {
        loop {
            std::thread::sleep(Duration::from_secs(SEGMENT_S as u64));
            if self.stopping.load(Ordering::SeqCst) || gen != self.gen.load(Ordering::SeqCst) {
                return;
            }
            let keep = (self.cfg().buffer_seconds as f64 / SEGMENT_S as f64).ceil() as usize + 2;
            let segs = Self::segments();
            if segs.len() > keep {
                let protected = self.protected.lock().unwrap().clone();
                for (num, path) in &segs[..segs.len() - keep] {
                    if !protected.contains(num) {
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
        }
    }

    pub fn buffered_seconds(&self) -> u32 {
        (Self::segments().len().saturating_sub(1) as u32) * SEGMENT_S
    }

    // ------------------------------------------------------------- markers
    /// Mark this moment. The next clip that covers it shows the marker in its player.
    pub fn add_marker(&self) -> Result<(), String> {
        if !self.running() {
            return Err(t("no_clip").into());
        }
        let (num, path) = Self::segments().pop().ok_or_else(|| t("buffer_empty").to_string())?;
        // The segment file is created when its 2 seconds begin.
        let into = path.metadata().and_then(|m| m.created()).ok()
            .and_then(|c| std::time::SystemTime::now().duration_since(c).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0)
            .clamp(0.0, SEGMENT_S as f64);
        let mut m = self.markers.lock().unwrap();
        let oldest = Self::segments().first().map(|s| s.0).unwrap_or(0);
        m.retain(|x| x.0 >= oldest);
        m.push((num, into));
        log::info!("marker at segment {num} + {into:.2} s");
        Ok(())
    }

    // ---------------------------------------------------------------- clip
    /// Save the last `clip_seconds` before this call as MP4. Blocks ~0-2 s.
    /// `seconds`: clip length (default: clip_seconds); `label`: appended to the file name (e.g. "Ace").
    pub fn save_clip(&self, seconds: Option<u32>, label: Option<&str>) -> Result<PathBuf, String> {
        let cfg = self.cfg();
        let name = self.game_name.lock().unwrap().clone()
            .or_else(|| games::foreground_game().map(|g| g.name))
            .unwrap_or_else(foreground_app_name);
        let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string();
        let ffmpeg = self.ensure_ffmpeg()?;

        let current = Self::segments().last().map(|s| s.0).ok_or_else(|| t("buffer_empty").to_string())?;
        // Wait until the segment that contains "now" is closed, so the moment the
        // hotkey was pressed is in the clip.
        let deadline = Instant::now() + Duration::from_millis(SEGMENT_S as u64 * 1000 + 2500);
        while self.running()
            && Instant::now() < deadline
            && Self::segments().last().map(|s| s.0).unwrap_or(0) <= current
        {
            std::thread::sleep(Duration::from_millis(50));
        }
        let count = (seconds.unwrap_or(cfg.clip_seconds) as f64 / SEGMENT_S as f64).ceil() as usize;
        // If ffmpeg stopped meanwhile, the last segment may be cut short; still usable.
        let all: Vec<(u64, PathBuf)> = Self::segments().into_iter().filter(|s| s.0 <= current).collect();
        let chosen = all[all.len().saturating_sub(count)..].to_vec();
        let nums: Vec<u64> = chosen.iter().map(|s| s.0).collect();
        self.protected.lock().unwrap().extend(nums.iter().copied());
        let result = (|| {
            let out_dir = PathBuf::from(&cfg.output_dir);
            std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
            let base = match label { Some(l) => format!("{name}_{stamp}_{l}"), None => format!("{name}_{stamp}") };
            let mut out = out_dir.join(format!("{base}.mp4"));
            let mut i = 2;
            while out.exists() {
                out = out_dir.join(format!("{base}_{i}.mp4"));
                i += 1;
            }
            let concat = format!(
                "concat:{}",
                chosen.iter().map(|(_, p)| p.file_name().unwrap().to_string_lossy().into_owned())
                    .collect::<Vec<_>>().join("|")
            );
            // Second try without audio: if the audio feed died, the audio track has
            // no packets and the MP4 muxer refuses it.
            let mut last_err = String::new();
            for maps in [&["-map", "0:v", "-map", "0:a?"][..], &["-map", "0:v"][..]] {
                let r = hidden_command(&ffmpeg)
                    .current_dir(config::buffer_dir())
                    .args(["-hide_banner", "-loglevel", "error", "-y", "-i", &concat])
                    .args(maps)
                    .args(["-c", "copy", "-movflags", "+faststart"])
                    .arg(&out)
                    .output()
                    .map_err(|e| e.to_string())?;
                if r.status.success() && out.exists() {
                    log::info!("clip saved: {} ({} segments)", out.display(), chosen.len());
                    if let (Some(first), Some(last)) = (nums.first(), nums.last()) {
                        let times = marker_times(&self.markers.lock().unwrap(), *first, *last);
                        if !times.is_empty() {
                            crate::library::set_markers(&crate::library::key(&out_dir, &out), times);
                        }
                    }
                    return Ok(out);
                }
                last_err = String::from_utf8_lossy(&r.stderr).chars().rev().take(300).collect::<String>()
                    .chars().rev().collect();
                log::warn!("concat failed ({maps:?}): {last_err}");
                let _ = std::fs::remove_file(&out);
            }
            Err(tf("save_failed", &[("e", &last_err)]))
        })();
        let mut p = self.protected.lock().unwrap();
        for n in nums {
            p.remove(&n);
        }
        result
    }

    /// Screenshot of the game window (or the recorded monitor) to <output_dir>\Screenshots.
    pub fn screenshot(&self) -> Result<PathBuf, String> {
        let ffmpeg = self.ensure_ffmpeg()?;
        let cfg = self.cfg();
        let name = self.game_name.lock().unwrap().clone()
            .or_else(|| games::foreground_game().map(|g| g.name))
            .unwrap_or_else(foreground_app_name);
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

/// Clip times of the markers that fall into segments first..=last (the segments of a clip).
pub fn marker_times(markers: &[(u64, f64)], first: u64, last: u64) -> Vec<f64> {
    let mut v: Vec<f64> = markers
        .iter()
        .filter(|(seg, _)| *seg >= first && *seg <= last)
        .map(|(seg, into)| ((seg - first) as f64 * SEGMENT_S as f64 + into).round_to(2))
        .collect();
    v.sort_by(|a, b| a.total_cmp(b));
    v.dedup_by(|b, a| *b - *a < 0.3);
    v
}

trait Round2 {
    fn round_to(self, digits: i32) -> f64;
}
impl Round2 for f64 {
    fn round_to(self, digits: i32) -> f64 {
        let f = 10f64.powi(digits);
        (self * f).round() / f
    }
}

#[cfg(test)]
mod marker_tests {
    use super::*;

    #[test]
    fn markers_in_clip() {
        let m = [(3, 0.5), (10, 1.25), (12, 0.0), (12, 0.1), (20, 1.0)];
        // Clip of segments 10..=15: starts at segment 10.
        assert_eq!(marker_times(&m, 10, 15), vec![1.25, 4.0]);
        assert_eq!(marker_times(&m, 0, 3), vec![6.5]);
        assert!(marker_times(&m, 21, 30).is_empty());
    }

    /// Marker -> saved clip -> marker time in the library, with real buffer segments (no screen
    /// capture: the segments are made from a test picture). Skipped if ffmpeg is not installed.
    #[test]
    fn marker_lands_in_saved_clip() {
        let Ok(ff) = find_ffmpeg("") else { return };
        let root = std::env::temp_dir().join(format!("cliptool-marker-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let saved = (std::env::var_os("LOCALAPPDATA"), std::env::var_os("APPDATA"));
        std::env::set_var("LOCALAPPDATA", root.join("local"));
        std::env::set_var("APPDATA", root.join("roaming"));
        let buf = config::buffer_dir();
        std::fs::create_dir_all(&buf).unwrap();
        // 12 s of video in 2 s segments, the way the recorder writes them.
        let ok = hidden_command(&ff)
            .current_dir(&buf)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=12", "-c:v", "libx264", "-preset",
                   "ultrafast", "-g", "60", "-keyint_min", "60", "-sc_threshold", "0", "-f", "segment", "-segment_time", "2",
                   "-segment_format", "mpegts", "-reset_timestamps", "0", "seg_%06d.ts"])
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let clips = root.join("clips");
        let cfg = Config { output_dir: clips.to_string_lossy().into_owned(), clip_seconds: 6, ..Config::default() };
        let rec = Recorder::new(Arc::new(Mutex::new(cfg)), Arc::new(|_: &str, _: &str| {}));
        rec.running.store(true, Ordering::SeqCst);
        rec.add_marker().unwrap();
        rec.running.store(false, Ordering::SeqCst);
        assert!(rec.add_marker().is_err(), "no marker without a recording");
        let out = rec.save_clip(None, Some("Test")).unwrap();
        let marks = crate::library::markers(&crate::library::key(&clips, &out));
        // The marker sits in the newest segment, the last of the clip's three: 4 to 6 s in.
        assert_eq!(marks.len(), 1, "{marks:?}");
        assert!(marks[0] >= 4.0 && marks[0] <= 6.0, "{marks:?}");
        let _ = std::fs::remove_dir_all(&root);
        for (k, v) in [("LOCALAPPDATA", saved.0), ("APPDATA", saved.1)] {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }
}

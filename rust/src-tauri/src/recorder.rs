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
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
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
use crate::perf::{FrameFeed, PerfSampler};
use crate::util::{background_command, find_ffmpeg, foreground_app_name, hidden_command, kill_with_app, recording_command};

pub const SEGMENT_S: u32 = 2; // keyframe interval = segment length

pub type StatusFn = Arc<dyn Fn(&str, &str) + Send + Sync>; // (state, message) state: running|stopped|error

/// Things the app shows the user that happen inside the recorder.
pub enum RecEvent {
    SessionSaved(PathBuf),
    SessionFailed(String),
    /// A part of a session that goes on (the recording started again): saved at `0`, or the reason it failed. The user
    /// hears of the session when it ends, not of every part (a game that paused often made dozens of them).
    SessionPart(Result<PathBuf, String>),
    /// The session ended by itself, for this reason (its drive nearly full, or gone): what there is, is being saved.
    SessionEnded(String),
    /// No room on the drive for the MP4 of a session, which needs `need` bytes free: its raw file stays, at `path`.
    SessionRaw { path: PathBuf, need: u64 },
    StreamFailed(String),
    /// The clip folder cannot be used: the clip is in this one.
    OtherFolder(PathBuf),
    /// No encoder of the graphics card works: the processor encodes, at `fps` pictures per second instead
    /// of `wanted` (see `recording_fps`). `driver`: the NVIDIA driver is too old for NVENC, this version or a
    /// newer one would do (see `nvidia_driver_needed`).
    CpuEncoder { wanted: u32, fps: u32, driver: Option<String> },
    /// The encoder chosen in the settings does not work on this PC: `used`, another one of the graphics card,
    /// records instead (until ClipTool starts again, which tries the chosen one first again).
    EncoderFallback { wanted: String, used: String },
}
pub type EventFn = Arc<dyn Fn(RecEvent) + Send + Sync>;

/// Session files being finished right now (quitting waits for them).
static FINISHING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The most pictures per second and lines of the picture when the processor encodes because no encoder of the graphics
/// card works (`way_out_cpu`), by the threads the processor has. At 240 FPS libx264 took the processor from the game,
/// could not keep up, and the clips were full of copies of the same picture. With fewer pixels it keeps up and leaves
/// more of itself to the game: an old processor with four threads or fewer only keeps up with 30 pictures per second
/// beside a game.
fn cpu_limits(threads: usize) -> (u32, u32) {
    match threads {
        0..=4 => (30, 720),
        5..=8 => (60, 720),
        _ => (60, 1080),
    }
}

/// Threads of this processor (CLIPTOOL_TEST_THREADS: as many as a test says).
pub(crate) fn cpu_threads() -> usize {
    crate::util::test_env("CLIPTOOL_TEST_THREADS")
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()))
}

/// The processor encodes only as a way out: no encoder of the graphics card works, and the user did not choose the
/// processor (who did keeps what he set).
fn way_out_cpu(encoder: &str, family: &str) -> bool {
    family == "cpu" && encoder != "cpu"
}

/// The encoder for the setting `encoder`, `family` and `codec`: as a way out the processor always takes H.264. HEVC and
/// AV1 take it many times as long there (a codec the graphics card cannot do, AV1 on a GTX 10 or HEVC on an old Intel
/// graphics, went to libsvtav1 or libx265). The clips find their codec in the stream: nothing else needs to know.
fn recording_encoder(encoder: &str, family: &str, codec: &str) -> &'static str {
    if way_out_cpu(encoder, family) { "libx264" } else { encoder_for(family, codec) }
}

/// The user was told once (per run of ClipTool) that the processor records with fewer pictures.
static CPU_TOLD: AtomicBool = AtomicBool::new(false);

/// The user was told once (per run of ClipTool) that the chosen encoder does not work and which one records instead.
static FALLBACK_TOLD: AtomicBool = AtomicBool::new(false);

/// NVENC did not work because the NVIDIA driver is too old: the version it needs at least (from the last test of
/// the encoders).
static NVIDIA_DRIVER_NEEDED: Mutex<Option<String>> = Mutex::new(None);

/// The frame rate to record at: `fps` as set, unless the processor encodes as a way out (`way_out_cpu`), with a
/// processor of `threads` threads (`cpu_limits`).
fn recording_fps(encoder: &str, family: &str, fps: u32, threads: usize) -> u32 {
    if way_out_cpu(encoder, family) {
        fps.min(cpu_limits(threads).0)
    } else {
        fps
    }
}

/// Size of the pictures `(w, h)` to record: as they are, unless the processor encodes as a way out (as in
/// `recording_fps`) and their short side is longer than it takes (`cpu_limits`: lines of a picture lying on its
/// side, so a monitor turned upright is not made tiny). Then that long, of the same shape (even sizes).
fn recording_size(encoder: &str, family: &str, (w, h): (u32, u32), threads: usize) -> (u32, u32) {
    let lines = cpu_limits(threads).1;
    if !way_out_cpu(encoder, family) || w.min(h) <= lines {
        return (w, h);
    }
    let other = |long: u32, short: u32| {
        let v = ((long as u64 * lines as u64 + short as u64 / 2) / short as u64) as u32;
        v - v % 2
    };
    if h <= w { (other(w, h), lines) } else { (lines, other(h, w)) }
}

/// The log of the ffmpeg before stays as "ffmpeg.1.log" (that one as "ffmpeg.2.log") when ffmpeg said more in it than
/// how it was started: a restart must not wipe the warnings of a recording that lagged (the log of a user had only the
/// last start left).
fn keep_ffmpeg_log(log: &Path) {
    let said = std::fs::read_to_string(log).is_ok_and(|s| s.lines().skip(1).any(|l| !l.trim().is_empty()));
    if said {
        let old = |n: u32| log.with_file_name(format!("ffmpeg.{n}.log"));
        let _ = std::fs::rename(old(1), old(2));
        let _ = std::fs::rename(log, old(1));
    }
}

/// NVENC failed (ffmpeg's messages `why`) because the NVIDIA driver is older than the NVENC of this ffmpeg needs:
/// the driver version it names. None for any other reason.
fn nvidia_driver_needed(why: &str) -> Option<String> {
    let re = regex::Regex::new(r"(?i)minimum required nvidia driver for nvenc is ([0-9]+(?:\.[0-9]+)*)").ok()?;
    re.captures(why).map(|c| c[1].to_string())
}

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

/// A line of the "metadata" filter (see `frame_filter`): the time of a frame in µs.
fn frame_time(line: &[u8]) -> Option<i64> {
    let rest = line.strip_prefix(b"frame:")?;
    let at = rest.windows(4).position(|w| w == b"pts:")? + 4;
    let digits = std::str::from_utf8(&rest[at..]).ok()?.split_whitespace().next()?;
    digits.parse().ok()
}

/// Makes ffmpeg tell the time of every new picture of the game (for the frame rate, see perf.rs).
fn frame_filter() -> &'static str {
    "settb=1/1000000,metadata=mode=add:key=f:value=1,metadata=mode=print:file='pipe\\:2':direct=1"
}

/// How many pictures per second are taken from a window at most: more than any monitor shows, so none is
/// left out, and the most ffmpeg takes. Asked for no more than are recorded, Windows leaves out every one
/// that comes a moment too early: at 240 FPS a third of all pictures was missing and another one there
/// twice, a recording of 60 FPS of a game with 90 had every tenth twice. (Which of them are recorded,
/// ffmpeg decides by the clock.)
const CAPTURE_RATE: u32 = 1000;

/// One picture for each place in the recording, the others go: before they are copied into memory, which
/// takes the processor a while. The places are counted (variable 1: the next one) like ffmpeg does that for
/// a constant frame rate: a picture may be nearly a place early. (Pictures come now a moment before, now
/// after the border of two places: with a rule for the distance, some were missing and others there twice.)
fn thin_out(fps: u32) -> String {
    format!("select='if(gte(t*{fps},ld(1)-1),st(1,max(ld(1)+1,floor(t*{fps})))+1,0)'")
}

/// Read what ffmpeg says: its messages go into its log, with the stream address (`url`) and the key
/// alone replaced; the times of the frames to the performance data.
fn read_messages(err: impl Read, mut logf: std::fs::File, url: Option<&str>, frames: &Mutex<Option<FrameFeed>>) {
    use std::io::BufRead;
    let key = url.map(|u| u.rsplit('/').next().unwrap_or("").to_string()).unwrap_or_default();
    let mut written = 0usize;
    let mut reader = std::io::BufReader::new(err);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if let Some(t) = frame_time(&line) {
            if let Some(f) = frames.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                f.frame(t);
            }
            continue;
        }
        if line.starts_with(b"f=1") {
            continue;
        }
        // (Read on in any case: ffmpeg must not wait for this. A message repeated for ever must not fill the disk.)
        if written > 4_000_000 {
            continue;
        }
        let mut text = String::from_utf8_lossy(&line).into_owned();
        if let Some(u) = url {
            text = text.replace(u, "[stream]");
            if key.len() >= 8 {
                text = text.replace(&key, "[key]");
            }
        }
        written += text.len();
        let _ = logf.write_all(text.as_bytes());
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
    /// Why `lost` said to start again, for the log.
    why: String,
    /// `lost` said so because it caught up too slowly, not because it stood still.
    catching: bool,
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
        Pace { start: now, first: None, newest: (0, now), back: None, late: false, why: String::new(), catching: false }
    }

    /// `newest`: number of the chunk being written. True: start again.
    fn lost(&mut self, newest: Option<u64>, now: Instant) -> bool {
        let Some(n) = newest else { return self.late };
        let Some((first, t0)) = self.first else {
            self.first = Some((n, now));
            self.newest = (n, now);
            let wait = now.duration_since(self.start).as_secs_f64();
            self.late = wait > Self::LATE;
            if self.late {
                self.why = format!("the first picture came {wait:.0} s after the start");
            }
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
        let lost = speed <= 0.0 || behind / speed > Self::MAX;
        self.catching = lost && speed > 0.0;
        if lost {
            self.why = format!("after a pause of the pictures {behind:.0} s behind, catching up {speed:.2} s a second");
        }
        lost
    }
}

/// Notices that a capture no longer brings anything although nothing ends: ffmpeg goes on with the
/// sound alone.
struct CaptureWatch {
    window: Option<isize>,
    size: Option<(u32, u32)>,
    newest: Option<(u64, Instant)>,
    /// The last look (a long gap: the PC was asleep).
    last: Option<(Instant, SystemTime)>,
    /// Since when the window is gone, and since when it has another size: (size, since).
    gone: Option<Instant>,
    other: Option<((u32, u32), Instant)>,
    /// Since when it is in front with the size of the recording; false until it has been for a while. Till
    /// then every pixel counts: the recording may have started while another program was in front.
    same: Option<Instant>,
    settled: bool,
    /// Since when there should be a first picture.
    blind: Option<Instant>,
}

impl CaptureWatch {
    /// A monitor is recorded without a break: so long without a new chunk, and it is broken.
    const STALL: f64 = 12.0;
    /// So long a window is gone (its game may just be closing, which ends the recording).
    const GONE: f64 = 8.0;
    /// So long the first picture of a window takes at most.
    const BLIND: f64 = 20.0;
    /// So long a window has its new size.
    const SIZE: f64 = 2.5;
    /// From this chunk on (30 s) the buffer is worth more than a few pixels of the size of the start: a recording
    /// that started while another program was in front (VALORANT is 2 pixels lower then) goes on as it is.
    const KEEP: u64 = 15;
    /// The PC was asleep.
    const SLEPT: f64 = 15.0;

    fn new(window: Option<isize>, size: Option<(u32, u32)>) -> Self {
        CaptureWatch { window, size, newest: None, last: None, gone: None, other: None, same: None, settled: false, blind: None }
    }

    /// Why the recording has to start again, if it has to.
    fn look(&mut self, newest: Option<u64>, now: Instant, clock: SystemTime) -> Option<&'static str> {
        let unseen = |h| display::minimized(h) || !display::visible(h) || display::capture_blocked(h);
        // (What its size is while another program is in front says nothing: it changes back.)
        let size = |h| display::window_size(h).filter(|_| display::in_front(h));
        let state = self.window.map(|h| (display::window_alive(h), unseen(h), size(h)));
        self.judge(newest, now, clock, state)
    }

    /// `window`: (is there, cannot be seen, size if it is in front).
    fn judge(&mut self, newest: Option<u64>, now: Instant, clock: SystemTime, window: Option<(bool, bool, Option<(u32, u32)>)>) -> Option<&'static str> {
        let secs = |t: Instant| now.duration_since(t).as_secs_f64();
        if let Some((t, c)) = self.last.replace((now, clock)) {
            let gap = secs(t).max(clock.duration_since(c).map_or(0.0, |d| d.as_secs_f64()));
            if gap > Self::SLEPT {
                return Some("the PC was asleep");
            }
        }
        match window {
            None => {
                match (self.newest, newest) {
                    (Some((n, _)), Some(m)) if n == m => {}
                    (_, Some(m)) => self.newest = Some((m, now)),
                    (None, None) => self.newest = Some((u64::MAX, now)),
                    _ => {}
                }
                self.newest.is_some_and(|(_, t)| secs(t) > Self::STALL).then_some(NO_PICTURES)
            }
            Some((false, _, _)) => (secs(*self.gone.get_or_insert(now)) > Self::GONE).then_some(GONE_WINDOW),
            Some((true, hidden, size)) => {
                self.gone = None;
                // It can be seen, but not one picture came.
                if newest.is_some() || hidden {
                    self.blind = None;
                } else if secs(*self.blind.get_or_insert(now)) > Self::BLIND {
                    return Some("the window brings no pictures");
                }
                let size = size.filter(|_| !hidden);
                let settled = self.settled;
                let changed = size.filter(|s| self.size.is_some_and(|o| if settled { display::resized(*s, o) } else { *s != o }));
                match (changed, self.other) {
                    (Some(s), Some((o, t))) if s == o => {
                        if secs(t) <= Self::SIZE {
                            None
                        } else if settled {
                            Some(OTHER_SIZE)
                        } else if self.size.is_some_and(|o| !display::resized(s, o)) && newest.is_some_and(|n| n >= Self::KEEP) {
                            // Only a few pixels, and the buffer holds a while already: it stays (the picture is
                            // scaled by those pixels), and from now on the size counts as it does once settled.
                            log::info!("the window is {}x{} now, {}x{} are recorded: the recording goes on as it is", s.0, s.1,
                                       self.size.map_or(0, |o| o.0), self.size.map_or(0, |o| o.1));
                            (self.settled, self.other) = (true, None);
                            None
                        } else {
                            Some(NOT_YET_THAT_SIZE)
                        }
                    }
                    (Some(s), _) => {
                        (self.other, self.same) = (Some((s, now)), None);
                        None
                    }
                    (None, _) => {
                        self.other = None;
                        if size.is_none() {
                            self.same = None;
                        } else if secs(*self.same.get_or_insert(now)) > Self::SIZE {
                            self.settled = true;
                        }
                        None
                    }
                }
            }
        }
    }
}

/// So many more segments stay while a clip is being saved.
const SPARE: usize = 15;

/// Seconds of segments the disk buffer keeps on top of its length at most (see `cleanup_loop`: two more, those that
/// stay while a clip is being saved, and one for the rounding).
const DISK_EXTRA_S: u32 = (3 + SPARE as u32) * SEGMENT_S;

const GONE_WINDOW: &str = "the window is gone";
const NO_PICTURES: &str = "the screen brings no pictures";
const OTHER_SIZE: &str = "the window has another size";
const NOT_YET_THAT_SIZE: &str = "the window has another size than at the start";

/// Part of the name of a session's raw file, with the number of the part behind it.
const SESSION: &str = "_session";
/// A raw session file smaller than this has nothing in it worth keeping (a part that ended at once).
const SESSION_EMPTY: u64 = 100_000;
/// Bitstream filter that leaves out AAC packets of 7 bytes or fewer: an ADTS header without sound, cut off when ffmpeg
/// ended (see `finish_session`). (The comma is escaped: it would separate two filters.)
const DROP_EMPTY_AAC: &str = "noise=drop=lte(size\\,7)";

/// A session records only while its drive keeps this much free beside the `written` bytes of its raw file: the MP4
/// made of it at the end needs as much again, and Windows and the game need room meanwhile.
fn session_has_room(free: u64, written: u64) -> bool {
    free >= written.saturating_add(buffer::DISK_RESERVE)
}

/// A session starts only with room for this much of it.
const SESSION_MIN: u64 = 1 << 30;

/// Free space the MP4 of a session's raw file of `bytes` needs: as much again, its index, and some to spare.
fn room_to_finish(bytes: u64) -> u64 {
    bytes.saturating_add(1 << 30)
}

/// Why a session's raw file is not written on (only in the log).
const NO_ROOM: &str = "the drive has no room for more of the session";

/// Bytes the MP4s of sessions being made right now may still write: the room checks count them as taken.
static FINISHING_BYTES: AtomicU64 = AtomicU64::new(0);

/// The bytes of one such MP4, counted in FINISHING_BYTES while this lives.
struct Pending(u64);

impl Pending {
    /// Counts `n`; and how many were counted before (those of the others).
    fn count(n: u64) -> (Pending, u64) {
        let others = FINISHING_BYTES.fetch_add(n, Ordering::SeqCst);
        (Pending(n), others)
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        FINISHING_BYTES.fetch_sub(self.0, Ordering::SeqCst);
    }
}

/// Bytes free on the drive of `dir`, as far as a session may use them: without those that MP4s being made need
/// (tests pretend a number with CLIPTOOL_TEST_FREE).
fn session_free(dir: &Path) -> Option<u64> {
    free_on(dir).map(|free| free.saturating_sub(FINISHING_BYTES.load(Ordering::SeqCst)))
}

/// Bytes free on the drive of `dir`. (A folder that is not there yet: the drive it will be on. A share wants the
/// separator at the end.)
fn free_on(dir: &Path) -> Option<u64> {
    #[cfg(test)]
    if let Some(n) = std::env::var("CLIPTOOL_TEST_FREE").ok().and_then(|v| v.parse().ok()) {
        return Some(n);
    }
    let there = dir.ancestors().find(|d| d.is_dir())?;
    buffer::free_space(&there.join(""))
}

/// The name of a new file that nobody else takes until this goes: the file itself is there only later.
struct Reserved<'a>(PathBuf, &'a Mutex<HashSet<PathBuf>>);

impl<'a> Reserved<'a> {
    fn new(taken: &'a Mutex<HashSet<PathBuf>>, dir: &Path, base: &str, ext: &str) -> Self {
        let mut t = taken.lock().unwrap();
        let mut out = dir.join(format!("{base}.{ext}"));
        let mut i = 2;
        while out.exists() || t.contains(&out) {
            out = dir.join(format!("{base}_{i}.{ext}"));
            i += 1;
        }
        t.insert(out.clone());
        drop(t);
        Reserved(out, taken)
    }
}

impl Drop for Reserved<'_> {
    fn drop(&mut self) {
        self.1.lock().unwrap().remove(&self.0);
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

/// A clip that is about to be saved, counted until this goes (see `Recorder::begin_save`).
pub struct Saving(Arc<Recorder>);

impl Drop for Saving {
    fn drop(&mut self) {
        self.0.saving.fetch_sub(1, Ordering::SeqCst);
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

/// The encoder families to try, in this order, for the setting `encoder`: "auto" takes the first of the graphics card
/// that works, else the processor; one that was chosen comes first, then the others as with "auto". `only`: tests
/// (CLIPTOOL_TEST_ENCODERS) have only these of the others.
fn encoder_order<'a>(encoder: &'a str, only: Option<&str>) -> Vec<&'a str> {
    const AUTO: [&str; 4] = ["nvenc", "amf", "qsv", "cpu"];
    let chosen = (encoder != "auto").then_some(encoder);
    chosen
        .into_iter()
        .chain(AUTO.into_iter().filter(|f| Some(*f) != chosen && only.is_none_or(|o| o.split(',').any(|x| x == *f))))
        .collect()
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
    /// `Recorder::epoch` of this recording.
    epoch: u64,
}

/// One file of a session recording (a new part starts when the recording restarts). A thread of its
/// own writes it: a slow drive must not hold up the recording.
struct Part {
    ts: PathBuf,
    tx: SyncSender<Arc<Vec<u8>>>,
    writer: JoinHandle<std::io::Result<()>>,
    first: Option<u64>,
    markers: Vec<f64>,
}

impl Part {
    /// How many chunks may wait to be written, and how long one waits for its place.
    const WAITING: usize = 8;
    const PATIENCE: Duration = Duration::from_millis(1500);
    /// How often the writer looks whether the drive still has room for the session (see `session_has_room`).
    const LOOK_EVERY: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 5 });

    /// The writer makes the folder and the file, too: a drive that has to wake up first must not hold up
    /// the recording, which hands the first chunk over. If that fails, the writes fail. They fail as well
    /// (ErrorKind::StorageFull) once the drive has no room left for the MP4 of what is written.
    fn create(ts: PathBuf, header: &[u8], first: u64, markers: Vec<f64>) -> std::io::Result<Part> {
        let (tx, rx) = sync_channel::<Arc<Vec<u8>>>(Self::WAITING);
        let (path, header) = (ts.clone(), header.to_vec());
        let writer = std::thread::Builder::new().name("session-write".into()).spawn(move || {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let mut file = std::fs::File::create(&path)?;
            file.write_all(&header)?;
            let mut written = header.len() as u64;
            let mut looked: Option<Instant> = None;
            while let Ok(data) = rx.recv() {
                // (Here, not where the chunks come from: a drive that is slow to answer must not hold up the recording.
                // Not before the first chunk: a part without one could not become an MP4. The start of the session
                // looked already, and one chunk more fits into the reserve.)
                if written > header.len() as u64 && looked.is_none_or(|t| t.elapsed() >= Self::LOOK_EVERY) {
                    looked = Some(Instant::now());
                    let more = written + data.len() as u64;
                    if path.parent().and_then(session_free).is_some_and(|free| !session_has_room(free, more)) {
                        return Err(std::io::Error::new(std::io::ErrorKind::StorageFull, NO_ROOM));
                    }
                }
                file.write_all(&data)?;
                written += data.len() as u64;
            }
            file.flush()
        })?;
        Ok(Part { ts, tx, writer, first: Some(first), markers })
    }

    /// False: the drive is full, gone or far too slow.
    fn write(&self, data: Arc<Vec<u8>>) -> bool {
        let until = Instant::now() + Self::PATIENCE;
        let mut data = data;
        loop {
            match self.tx.try_send(data) {
                Ok(()) => return true,
                Err(TrySendError::Disconnected(_)) => return false,
                Err(TrySendError::Full(d)) => {
                    if Instant::now() > until {
                        return false;
                    }
                    data = d;
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }

    /// Everything is in the file. (file, markers, an error while writing)
    fn close(self) -> (PathBuf, Vec<f64>, Option<std::io::Error>) {
        drop(self.tx);
        let err = match self.writer.join() {
            Ok(r) => r.err(),
            Err(_) => Some(std::io::ErrorKind::Other.into()),
        };
        (self.ts, self.markers, err)
    }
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

/// The chunks of a clip, taken out of the buffer (see `Recorder::take`).
struct Taken {
    nums: Vec<u64>,
    src: Src,
    /// Clip times of the markers in them.
    markers: Vec<f64>,
    /// When the first one began and the one after the last (for the performance data).
    span: Option<(SystemTime, SystemTime)>,
}

#[derive(Default)]
struct Inner {
    child: Option<Child>,
    mixer: Option<AudioMixer>,
    reader: Option<JoinHandle<()>>,
    /// Reads ffmpeg's messages.
    messages: Option<JoinHandle<()>>,
    /// When ffmpeg was started: `Pace` counts from there, not from the end of the wait in `start_locked`.
    spawned: Option<Instant>,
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
    /// Pictures per second of the running recording (see `recording_fps`).
    fps_now: AtomicU32,
    ffmpeg: Mutex<Option<PathBuf>>,
    /// Monitor chosen by game detection (used when monitor_auto is on).
    pub monitor_override: Mutex<Option<u32>>,
    /// Monitor of the running recording.
    pub current_monitor: Mutex<Option<u32>>,
    /// Name of the detected game, used for clip file names.
    pub game_name: Mutex<Option<String>>,
    /// Process of the detected game (its sound only, see audio.rs), and that of the running recording.
    pub game_pid: Mutex<Option<u32>>,
    pub current_pid: Mutex<Option<u32>>,
    /// Size of the recorded window when the recording started.
    started_size: Mutex<Option<(u32, u32)>>,
    /// Clips being written: their names are taken, although the files are not there yet.
    reserved: Mutex<HashSet<PathBuf>>,
    /// Upper limit of the bitrate (Mbit/s) of the running recording.
    bitrate: AtomicU32,
    /// Where the frames of the recorded window are counted.
    frames: Arc<Mutex<Option<FrameFeed>>>,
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
    restarts: Mutex<Vec<(Instant, bool)>>,
    /// Window of the running recording (None = whole monitor).
    pub current_window: Mutex<Option<isize>>,
    /// The running recording is of a window and began while Windows did not let ClipTool switch off the yellow
    /// border around it (see border.rs): it has the border until it starts again.
    pub bordered: AtomicBool,
    /// Window whose capture failed (recorded as monitor instead; not retried).
    pub window_failed: Mutex<Option<isize>>,
    /// Markers of this recording: (chunk number, seconds into that chunk).
    markers: Mutex<Vec<(u64, f64)>>,
    /// Chunks in memory (RAM buffer); None while the buffer is on the disk.
    mem: Arc<Mutex<Option<MemState>>>,
    ram_mode: AtomicBool,
    /// Seconds the disk buffer of the running recording may keep at most: what fit on its drive at the start.
    disk_seconds: AtomicU32,
    /// HDR tone mapping failed on this PC (libplacebo/Vulkan): record without it.
    hdr_failed: AtomicBool,
    /// The running recording converts HDR.
    pub hdr_active: AtomicBool,
    session: Mutex<Option<Session>>,
    /// Disk buffer: last segment handed to the session.
    last_emitted: Mutex<Option<u64>>,
    handing: Mutex<()>,
    /// Goes up whenever a start empties the buffer: chunk numbers begin again then, and a clip chosen
    /// before must not take chunks of the new recording (see `mark`).
    epoch: AtomicU64,
    stream: Mutex<Option<StreamTarget>>,
    stream_since: Mutex<Option<Instant>>,
    pub stream_error: Mutex<Option<String>>,
    events: Mutex<Option<EventFn>>,
    /// FPS, CPU and GPU while recording: (monitor if that is recorded, game, sampler). Goes on through restarts.
    perf: Mutex<Option<(Option<u32>, Option<u32>, PerfSampler)>>,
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
            fps_now: AtomicU32::new(0),
            ffmpeg: Mutex::new(None),
            monitor_override: Mutex::new(None),
            current_monitor: Mutex::new(None),
            game_name: Mutex::new(None),
            game_pid: Mutex::new(None),
            current_pid: Mutex::new(None),
            started_size: Mutex::new(None),
            reserved: Mutex::new(HashSet::new()),
            bitrate: AtomicU32::new(0),
            frames: Arc::new(Mutex::new(None)),
            window_override: Mutex::new(None),
            rate_limit: AtomicU32::new(MAX_MBPS),
            started_minimized: AtomicBool::new(false),
            stops: AtomicU64::new(0),
            saving: AtomicU32::new(0),
            restarting: AtomicU32::new(0),
            restarts: Mutex::new(Vec::new()),
            current_window: Mutex::new(None),
            bordered: AtomicBool::new(false),
            window_failed: Mutex::new(None),
            markers: Mutex::new(Vec::new()),
            mem: Arc::new(Mutex::new(None)),
            ram_mode: AtomicBool::new(false),
            disk_seconds: AtomicU32::new(u32::MAX),
            hdr_failed: AtomicBool::new(false),
            hdr_active: AtomicBool::new(false),
            session: Mutex::new(None),
            last_emitted: Mutex::new(None),
            handing: Mutex::new(()),
            epoch: AtomicU64::new(0),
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
    /// Whether `enc` works on this PC, else what ffmpeg said (for the log: an old driver, no encoder at all).
    /// (Not longer than 10 s: a driver that hangs while it starts its encoder would hold up the start, and with it
    /// stopping and quitting, for ever.)
    fn encoder_works(ffmpeg: &Path, enc: &str) -> Result<(), String> {
        let mut cmd = hidden_command(ffmpeg);
        cmd.args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "color=black:s=640x360:r=30:d=0.3",
                  "-pix_fmt", "nv12", "-c:v", enc, "-f", "null", "-"]);
        run_with_reason(&mut cmd, Duration::from_secs(10))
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
            return Ok((fam.clone(), recording_encoder(&cfg.encoder, fam, &cfg.codec).into()));
        }
        let disk_key = format!("{}|{}|{}", ffmpeg.display(), cfg.encoder, cfg.codec);
        let mut saved: HashMap<String, String> = std::fs::read_to_string(Self::cache_file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // Tests: only these families of "auto" are there (CLIPTOOL_TEST_ENCODERS=cpu: a PC without a graphics card
        // that encodes).
        let only = crate::util::test_env("CLIPTOOL_TEST_ENCODERS");
        // (What was only a way out counts until ClipTool ends: the graphics card may just have been busy.)
        if let Some(fam) = saved.get(&disk_key).filter(|f| only.is_none() && (cfg.encoder != "auto" || !Self::way_out(f))) {
            self.encoder_cache.lock().unwrap().insert(key, fam.clone());
            return Ok((fam.clone(), recording_encoder(&cfg.encoder, fam, &cfg.codec).into()));
        }
        // A chosen encoder first; if it does not work here (no such graphics card, a driver too old), the others as
        // with "auto": a recording that never starts is worse than one with another encoder. (The friend of a user
        // had chosen NVENC with a driver too old for it, and nothing was recorded for an hour and a half.)
        let order = encoder_order(&cfg.encoder, only.as_deref());
        let mut driver = None;
        // ffmpeg.exe is big and compressed on the disk: on a slow drive, or while a virus scanner looks at it for the
        // first time, loading it alone may take longer than a test may. Once loaded, it stays in memory.
        static LOADED: AtomicBool = AtomicBool::new(false);
        if !LOADED.swap(true, Ordering::SeqCst) {
            let _ = run_with_reason(hidden_command(&ffmpeg).args(["-hide_banner", "-version"]), Duration::from_secs(60));
        }
        // A family before the one that works gave no answer in time: it may only have been slow, so the choice is not
        // kept on the disk (the next start of ClipTool tests again), or a laptop would keep the weaker one for ever.
        let mut slow = false;
        for fam in order {
            let enc = recording_encoder(&cfg.encoder, fam, &cfg.codec);
            match Self::encoder_works(&ffmpeg, enc) {
                Ok(()) => {
                    *NVIDIA_DRIVER_NEEDED.lock().unwrap() = driver;
                    self.encoder_cache.lock().unwrap().insert(key, fam.to_string());
                    let fallback = cfg.encoder != "auto" && fam != cfg.encoder;
                    if fallback {
                        log::warn!("the chosen encoder {} does not work here, recording with {enc}", encoder_for(&cfg.encoder, &cfg.codec));
                    }
                    // (Not one that only stands in for the chosen one: the next start of ClipTool tries that again.)
                    if !Self::way_out(fam) && !fallback && !slow {
                        saved.insert(disk_key, fam.to_string());
                        let _ = std::fs::create_dir_all(config::local_dir());
                        let _ = crate::util::write_atomic(&Self::cache_file(), serde_json::to_string(&saved).unwrap_or_default().as_bytes());
                    }
                    log::info!("encoder: {enc}");
                    return Ok((fam.to_string(), enc.to_string()));
                }
                Err(why) => {
                    if fam == "nvenc" {
                        driver = nvidia_driver_needed(&why);
                    }
                    slow |= why.starts_with("no answer within");
                    log::warn!("encoder {enc} does not work here: {why}");
                }
            }
        }
        *NVIDIA_DRIVER_NEEDED.lock().unwrap() = driver;
        // (The chosen one and all the others were tried.)
        Err(t("no_encoder").into())
    }

    /// Not what the graphics card can do at its best: the processor, or frames copied through memory.
    fn way_out(family: &str) -> bool {
        family == "cpu" || family.ends_with("-dl")
    }

    /// Take `family` for the current encoder/codec settings, until ClipTool ends.
    fn remember_family(&self, family: &str) {
        let cfg = self.cfg();
        self.encoder_cache.lock().unwrap().insert((cfg.encoder.clone(), cfg.codec.clone()), family.into());
    }

    /// The family picked for the current encoder/codec settings, if one was. (Unlike `pick_encoder` it tests none:
    /// that takes seconds.)
    fn picked(&self) -> Option<String> {
        let cfg = self.cfg();
        self.encoder_cache.lock().unwrap().get(&(cfg.encoder.clone(), cfg.codec.clone())).cloned()
    }

    /// A new game: what did not work for the one before may work now.
    pub fn forget_failures(&self) {
        self.hdr_failed.store(false, Ordering::SeqCst);
        *self.window_failed.lock().unwrap() = None;
        // An encoder that only stood in for the chosen one: the chosen one is tried again. It may just have been
        // busy (all NVENC sessions taken by another program, a driver slow to answer while a game starts).
        self.encoder_cache.lock().unwrap().retain(|(encoder, _), f| encoder == "auto" || f.trim_end_matches("-dl") == encoder);
    }

    /// Drop cached encoder choices (e.g. after the graphics card changed). The test of all encoders takes
    /// seconds: at most every ten minutes.
    pub fn forget_encoder(&self) {
        static LAST: Mutex<Option<Instant>> = Mutex::new(None);
        let mut last = LAST.lock().unwrap();
        if last.is_some_and(|t| t.elapsed() < Duration::from_secs(600)) {
            return;
        }
        *last = Some(Instant::now());
        self.encoder_cache.lock().unwrap().clear();
        let _ = std::fs::remove_file(Self::cache_file());
    }

    /// Video filter in front of the encoder: frames from the GPU to memory where the encoder
    /// needs that, HDR tone mapping. None = the encoder takes the frames as they are.
    /// `shrink`: the size the processor encodes (see `recording_size`), scaled once the frames are in memory.
    fn video_filter(fam: &str, frames: Frames, shrink: Option<(u32, u32)>) -> Option<String> {
        let scale = shrink.map(|(w, h)| format!(",scale={w}:{h}:flags=bilinear")).unwrap_or_default();
        match frames {
            // (libplacebo makes the smaller picture itself, on the graphics card: not the processor from a 4K one.)
            Frames::Hdr => Some(format!("hwdownload,format=x2bgr10le,{HDR_TONEMAP}{}", shrink.map(|(w, h)| format!(":w={w}:h={h}")).unwrap_or_default())),
            Frames::SoftHdr => Some(HDR_TONEMAP.into()),
            Frames::Soft => (fam != "nvenc").then(|| "format=nv12".into()),
            // (One step: swscale makes the smaller picture in the encoder's format straight away.)
            Frames::D3d11 => (fam != "nvenc").then(|| format!("hwdownload,format=bgra{scale},format=nv12")),
        }
    }

    /// Encoder settings of the recording. `profile`: "performance", "balanced" or "quality".
    /// `first`: filters for the pictures as they come from the capture. `shrink`: see `video_filter`.
    pub fn video_args(cfg: &Config, fam: &str, enc: &str, bitrate: u32, frames: Frames, first: &[String],
                      shrink: Option<(u32, u32)>) -> Vec<String> {
        let q = cfg.quality.to_string();
        let bitrate = if enc == "libsvtav1" { bitrate.min(100) } else { bitrate }; // it takes no more
        let maxrate = format!("{bitrate}M");
        let bufsize = format!("{}M", bitrate * 2);
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let profile = cfg.perf_profile.as_str();
        let mut a: Vec<String> = Vec::new();
        let chain: Vec<String> = first.iter().cloned().chain(Self::video_filter(fam, frames, shrink)).collect();
        if !chain.is_empty() {
            a.extend(s(&["-vf", &chain.join(",")]));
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
                // Only a way out (no encoder of the graphics card works, see `recording_fps`): the game needs the
                // processor more than the clip needs its best picture, one step faster than chosen. An old one with
                // four threads or fewer gets the fastest there is.
                let way_out = way_out_cpu(&cfg.encoder, fam);
                let profile = if way_out && cpu_threads() <= 4 { "performance" } else { profile };
                let preset = match (enc == "libsvtav1", way_out, profile) {
                    (true, false, "performance") => "10",
                    (true, false, "quality") => "7",
                    (true, false, _) => "8",
                    (true, true, "performance") => "12",
                    (true, true, "quality") => "8",
                    (true, true, _) => "10",
                    (false, false, "performance") => "superfast",
                    (false, false, "quality") => "faster",
                    (false, false, _) => "veryfast",
                    (false, true, "performance") => "ultrafast",
                    (false, true, "quality") => "veryfast",
                    (false, true, _) => "superfast",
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
    /// `rate`: pictures per second that come from the capture (at most).
    #[allow(clippy::too_many_arguments)]
    pub fn stream_args(fam: &str, frames: Frames, w: u32, h: u32, fps: u32, rate: u32, st: &StreamTarget, overlay: Option<&str>) -> Vec<String> {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let height = st.height.min(h).max(240) / 2 * 2;
        let width = ((w as f64 * height as f64 / h.max(1) as f64).round() as u32 / 2 * 2).max(2);
        let sfps = st.fps.clamp(10, 240).min(fps);
        let mut chain: Vec<String> = Vec::new();
        // (Not the filter "fps": with it and sound from a pipe, ffmpeg sometimes never begins.)
        if sfps < rate {
            chain.push(thin_out(sfps));
        }
        let gpu_frames = matches!(frames, Frames::D3d11) && fam == "nvenc";
        if gpu_frames {
            // (scale_d3d11 does not take these frames since ffmpeg 9.)
            if overlay.is_some() || height != h {
                chain.push("hwdownload,format=bgra".into());
            }
            if height != h {
                chain.push(format!("scale={width}:{height}:flags=bicubic"));
            }
        } else {
            if let Some(f) = Self::video_filter(fam, frames, None) {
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
            drop(inner);
            self.report_running(); // (somebody else was quicker; the status says "starting")
            return;
        }
        // Every way out below takes seconds, and stopping waits for `inner` meanwhile: none after a stop.
        let stopped = || self.stops.load(Ordering::SeqCst) != stops;
        if stopped() {
            drop(inner);
            self.give_up(None);
            (self.on_status)("stopped", t("status_off"));
            return;
        }
        // No encoder at all, not even the processor's: every way out below would only test them all again, up to 10 s
        // each, and blame the window for it (seen in the log of a user).
        if let Err(e) = self.pick_encoder() {
            drop(inner);
            if stopped() {
                self.give_up(None);
                (self.on_status)("stopped", t("status_off"));
            } else {
                log::error!("start failed: {e}");
                self.give_up(Some(&e));
                (self.on_status)("error", &e);
            }
            return;
        }
        self.stopping.store(false, Ordering::SeqCst);
        self.rate_limit.store(MAX_MBPS, Ordering::SeqCst);
        let (hdr_failed, window_failed) = (self.hdr_failed.load(Ordering::SeqCst), *self.window_failed.lock().unwrap());
        let mut result = self.start_locked(&mut inner, true);
        let cfg = self.cfg();
        let much = !cfg.bitrate_auto && cfg.max_bitrate_mbps > SAFE_MBPS;
        if result.is_err() && much && !stopped() {
            // Not every encoder takes that much in every format and size.
            log::warn!("start failed, retrying with {SAFE_MBPS} Mbit/s");
            Self::cleanup(&mut inner);
            self.rate_limit.store(SAFE_MBPS, Ordering::SeqCst);
            result = self.start_locked(&mut inner, true);
            if result.is_err() {
                self.rate_limit.store(MAX_MBPS, Ordering::SeqCst); // that was not the reason
            }
        }
        if result.is_err() && self.hdr_active.load(Ordering::SeqCst) && !stopped() {
            // libplacebo needs Vulkan; without it record without the HDR conversion.
            log::warn!("HDR tone mapping failed, recording without it");
            self.hdr_failed.store(true, Ordering::SeqCst);
            Self::cleanup(&mut inner);
            result = self.start_locked(&mut inner, true);
        }
        let nvenc = || self.picked().as_deref() == Some("nvenc");
        // (Not for a window that is gone meanwhile: the monitor would be recorded with the copy, which it may not need.)
        let window = self.current_window.lock().unwrap().is_some_and(display::window_alive);
        if result.is_err() && window && !stopped() {
            // A window that was only just being made or sized at the first try (ETS2 was 116x0 when it was found):
            // once more as it was, whatever the encoder. Only what fails twice speaks for the copy below, which is kept
            // as long as ClipTool runs, or for the monitor.
            log::warn!("window capture failed, trying it once more");
            Self::cleanup(&mut inner);
            result = self.start_locked(&mut inner, true);
        }
        if result.is_err() && window && nvenc() && !stopped() {
            // A laptop whose screen hangs on the other GPU (see below) records the game window, too, with a copy
            // through RAM. Tried before the window is given up: the monitor would show everything on it, in every
            // clip, as long as the game runs.
            log::warn!("NVENC direct failed on the window, retrying with frame copy");
            Self::cleanup(&mut inner);
            self.remember_family("nvenc-dl");
            result = self.start_locked(&mut inner, true);
            if result.is_err() {
                self.remember_family("nvenc"); // that was not the reason: the window is, for the steps below
            }
        }
        if result.is_err() && self.current_window.lock().unwrap().is_some() && !stopped() {
            log::warn!("window capture failed, recording the monitor instead");
            *self.window_failed.lock().unwrap() = *self.current_window.lock().unwrap();
            Self::cleanup(&mut inner);
            result = self.start_locked(&mut inner, false);
        }
        if result.is_err() && nvenc() && !stopped() {
            // Typical for laptops: the screen hangs on the Intel/AMD iGPU, so NVENC cannot
            // take the frames directly. Retry with a copy through RAM and keep that choice.
            log::warn!("NVENC direct failed, retrying with frame copy");
            Self::cleanup(&mut inner);
            self.remember_family("nvenc-dl");
            result = self.start_locked(&mut inner, false);
        }
        if result.is_err() && much && !stopped() {
            // That and one of the reasons above.
            Self::cleanup(&mut inner);
            self.rate_limit.store(SAFE_MBPS, Ordering::SeqCst);
            result = self.start_locked(&mut inner, false);
        }
        if let Err(e) = result {
            Self::cleanup(&mut inner);
            // None of the ways out helped: none of them counts.
            // (Nor one that only stood in for a chosen encoder.)
            self.encoder_cache.lock().unwrap().retain(|(encoder, _), f| {
                !f.ends_with("-dl") && if encoder == "auto" { !Self::way_out(f) } else { f == encoder }
            });
            (self.hdr_failed.store(hdr_failed, Ordering::SeqCst), *self.window_failed.lock().unwrap() = window_failed);
            if stopped() {
                // Stopped before every way was tried: nothing to report, and nothing says the encoders are broken.
                log::warn!("start failed ({e}), stopped meanwhile");
                drop(inner);
                self.give_up(None);
                (self.on_status)("stopped", t("status_off"));
                return;
            }
            log::error!("start failed: {e}");
            self.forget_encoder(); // next start tests the encoders again
            drop(inner);
            self.give_up(Some(&e));
            (self.on_status)("error", &e);
            return;
        }
        self.running.store(true, Ordering::SeqCst);
        let gen = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
        drop(inner);
        let cfg = self.cfg();
        self.report_running();

        self.start_perf(&cfg);
        if self.stops.load(Ordering::SeqCst) != stops && !self.running() {
            // Stopped in the meantime.
            self.stop_perf();
            (self.on_status)("stopped", t("status_off"));
            return;
        }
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

    /// The recording is over and does not go on: nothing may go on as if it did. (`error`: why; the
    /// next game must not go live unasked.)
    fn give_up(self: &Arc<Self>, error: Option<&str>) {
        self.stop_perf();
        let streamed = self.stream.lock().unwrap().take().is_some();
        *self.stream_since.lock().unwrap() = None;
        self.end_session_part(false);
        if let (true, Some(e)) = (streamed, error) {
            *self.stream_error.lock().unwrap() = Some(e.to_string());
            self.event(RecEvent::StreamFailed(e.to_string()));
        }
        self.free_buffer();
    }

    /// The buffer of a recording that ended takes no memory and no space on the disk. (A clip that is
    /// being saved still needs it.)
    fn free_buffer(self: &Arc<Self>) {
        let me = self.clone();
        let dir = config::buffer_dir(); // (now: where it is may change meanwhile, in tests)
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500)); // a hotkey pressed right before
            // (A clip that takes longer, on a slow drive, is waited for again: the buffer may be half the memory.)
            loop {
                me.wait_saved(Duration::from_secs(120));
                let inner = me.inner.lock().unwrap();
                if me.running() || inner.child.is_some() {
                    return; // recording again: the buffer is that one's
                }
                if me.saving.load(Ordering::SeqCst) == 0 {
                    *me.mem.lock().unwrap() = None;
                    Self::remove_buffer(&dir);
                    return;
                }
            }
        });
    }

    /// Remove the files of the disk buffer.
    pub fn clean_buffer() {
        Self::remove_buffer(&config::buffer_dir());
    }

    fn remove_buffer(dir: &Path) {
        if dir.exists() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// A clip is about to be saved in a thread of its own: counted from now on, not only once that thread has begun.
    /// Whoever stops the recording right after (the end of a game, quitting) waits for it (`wait_saved`).
    pub fn begin_save(self: &Arc<Self>) -> Saving {
        self.saving.fetch_add(1, Ordering::SeqCst);
        Saving(self.clone())
    }

    /// Wait until no clip is being saved, at most `max`.
    pub fn wait_saved(&self, max: Duration) {
        let until = Instant::now() + max;
        while self.saving.load(Ordering::SeqCst) > 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The buffer is about to be emptied: what was about to become a clip is saved first.
    fn save_pending(&self) {
        if self.running() && crate::events::flush(false) {
            std::thread::sleep(Duration::from_millis(300));
            self.wait_saved(Duration::from_secs(20));
        }
    }

    /// Restart (new settings, other window, stream on/off). A running session goes on in a new part.
    pub fn restart(self: &Arc<Self>) {
        self.save_pending();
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
        let fps = match self.fps_now.load(Ordering::SeqCst) {
            0 => self.cfg().fps,
            f => f,
        };
        (self.on_status)("running", &format!("{fps} FPS · {} · {where_}", self.encoder_name.lock().unwrap()));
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
        let mut cfg = self.cfg();
        let wanted = cfg.fps;
        let threads = cpu_threads();
        cfg.fps = recording_fps(&cfg.encoder, &fam, wanted, threads);
        self.fps_now.store(cfg.fps, Ordering::SeqCst);
        // In its own thread: telling the user may wait for the main thread, which may wait for the recording.
        let tell = |e: RecEvent| {
            if let Some(f) = self.events.lock().unwrap().clone() {
                std::thread::spawn(move || f(e));
            }
        };
        if way_out_cpu(&cfg.encoder, &fam) {
            let driver = NVIDIA_DRIVER_NEEDED.lock().unwrap().clone();
            log::warn!("no encoder of the graphics card works: {} FPS instead of {wanted} with {enc}, at most {} lines ({threads} threads){}",
                       cfg.fps, cpu_limits(threads).1,
                       driver.as_deref().map(|d| format!(" (the NVIDIA driver is too old for NVENC, {d} or newer would do)")).unwrap_or_default());
            if !CPU_TOLD.swap(true, Ordering::SeqCst) {
                tell(RecEvent::CpuEncoder { wanted, fps: cfg.fps, driver });
            }
        } else if cfg.encoder != "auto" && fam.trim_end_matches("-dl") != cfg.encoder && !FALLBACK_TOLD.swap(true, Ordering::SeqCst) {
            tell(RecEvent::EncoderFallback { wanted: encoder_for(&cfg.encoder, &cfg.codec).into(), used: enc.clone() });
        }
        let buf = config::buffer_dir();
        {
            // Chunk numbers start again with the new recording: old markers no longer fit, and a clip chosen
            // before takes none of its chunks (`epoch`). Under `handing`: a hand-over of the recording before
            // (its cleanup may still run) never sees its segments without `last_emitted`.
            let _one = self.handing.lock().unwrap();
            self.epoch.fetch_add(1, Ordering::SeqCst);
            self.markers.lock().unwrap().clear();
            let _ = std::fs::remove_dir_all(&buf);
            *self.last_emitted.lock().unwrap() = None;
        }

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
        let window = if allow_window && cfg.capture_window && !hdr && display::window_capture_works() {
            self.window_override.lock().unwrap().filter(|h| display::window_alive(*h))
        } else {
            None
        };
        self.started_minimized.store(window.is_some_and(display::minimized), Ordering::SeqCst);
        *self.started_size.lock().unwrap() = window.and_then(display::window_size);
        *self.current_window.lock().unwrap() = window;
        self.bordered.store(window.is_some() && crate::border::access() != crate::border::Access::Allowed, Ordering::SeqCst);
        *self.current_pid.lock().unwrap() = *self.game_pid.lock().unwrap();
        let cursor = if cfg.draw_mouse { 1 } else { 0 };
        let source = Self::test_source(cfg.fps).is_some();
        let rate = match window {
            Some(_) if !source => CAPTURE_RATE,
            _ => cfg.fps,
        };
        // `shrink`: the size the processor gets (`recording_size`) where the capture itself cannot make it smaller.
        let ((grab, (w, h), frames), shrink) = match (Self::test_source(cfg.fps), window) {
            (Some((src, frames)), _) => ((src, (1280, 720), frames), None),
            (None, Some(hwnd)) => {
                let size = display::window_size(hwnd).unwrap_or_else(|| display::size_of(monitor));
                // The processor gets fewer lines (`recording_size`), scaled down on the graphics card.
                let fit = recording_size(&cfg.encoder, &fam, size, threads);
                let dims = if fit == size { "width=-2:height=-2".to_string() } else { format!("width={}:height={}", fit.0, fit.1) };
                ((
                    // (scale_aspect: a window that changes its size is seen as a whole until the recording starts again.)
                    format!("gfxcapture=hwnd={hwnd}:max_framerate={rate}:capture_cursor={cursor}:{dims}:resize_mode=scale_aspect"),
                    fit,
                    Frames::D3d11,
                ), None)
            }
            (None, None) => {
                // The whole monitor: scaled down once its pictures are in memory (scale_d3d11 takes no pictures of
                // ddagrab), which costs the processor less than encoding all of them.
                let size = display::size_of(monitor);
                let fit = recording_size(&cfg.encoder, &fam, (size.0 - size.0 % 2, size.1 - size.1 % 2), threads);
                ((
                    format!("ddagrab=output_idx={monitor}:framerate={}:draw_mouse={cursor}{}", cfg.fps,
                            if hdr { ":output_fmt=10bit" } else { "" }),
                    size,
                    if hdr { Frames::Hdr } else { Frames::D3d11 },
                ), (fit.1 < size.1).then_some(fit))
            }
        };
        self.hdr_active.store(matches!(frames, Frames::Hdr | Frames::SoftHdr), Ordering::SeqCst);
        let (w, h) = (w - w % 2, h - h % 2);
        // (What is recorded: the stream below still starts from the capture.)
        let (rw, rh) = shrink.unwrap_or((w, h));
        let bitrate = if cfg.bitrate_auto { display::auto_bitrate(cfg.fps, rw, rh) } else { cfg.max_bitrate_mbps.min(MAX_MBPS) };
        let bitrate = bitrate.min(self.rate_limit.load(Ordering::SeqCst));
        self.bitrate.store(bitrate, Ordering::SeqCst);
        let ram = buffer::use_ram(&cfg.buffer_mode, cfg.buffer_seconds, bitrate, buffer::total_ram());
        self.ram_mode.store(ram, Ordering::SeqCst);
        let stream = self.stream.lock().unwrap().clone();
        log::info!("recording {} ({rw}x{rh}{}), bitrate cap {bitrate} Mbit/s, buffer in {}{}",
                   if window.is_some() { "game window".to_string() } else { format!("monitor {monitor}") },
                   if self.hdr_active.load(Ordering::SeqCst) { ", HDR" } else { "" },
                   if ram { "memory" } else { "files" },
                   if stream.is_some() { ", streaming" } else { "" });
        let mut fits = u32::MAX;
        if !ram {
            std::fs::create_dir_all(&buf).map_err(|e| e.to_string())?;
            // The buffer must not fill its drive: ffmpeg would end, and the recording start again and fill it again. It
            // keeps only what fits beside a reserve, the chunks `cleanup_loop` keeps on top of its length included.
            if let Some(free) = buffer::free_space(&buf) {
                fits = buffer::disk_seconds(DISK_EXTRA_S, bitrate, free);
                if fits < cfg.buffer_seconds {
                    log::warn!("only {fits} s of the buffer fit on its drive ({} MB free), keeping that much instead of {} s",
                               free >> 20, cfg.buffer_seconds);
                }
            }
        }
        self.disk_seconds.store(fits, Ordering::SeqCst);

        let use_audio = audio::enabled(&cfg);
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        let mut args = s(&["-hide_banner", "-loglevel", "warning", "-nostats", "-y"]);
        // Nothing to calculate on the processor: one thread instead of one per core, each with its own memory.
        if frames == Frames::D3d11 && fam == "nvenc" && stream.is_none() {
            args.extend(s(&["-filter_threads", "1"]));
        }
        args.extend(s(&["-filter_complex_threads", "1", "-f", "lavfi", "-i"]));
        args.push(grab);
        // The times of all pictures of the game, not only of those that are recorded.
        let mut first = Vec::new();
        if window.is_some() && !source && cfg.perf_data {
            first.push(frame_filter().to_string());
        }
        if rate > cfg.fps && fam != "nvenc" {
            first.push(thin_out(cfg.fps));
        }
        let channels = audio::channels(&cfg);
        if use_audio {
            let layout = match channels { 8 => "octagonal", 6 => "6.0", _ => "stereo" };
            args.extend(s(&["-probesize", "32", "-analyzeduration", "0", "-f", "f32le", "-ar", &RATE.to_string(),
                            "-ac", &channels.to_string(), "-ch_layout", layout, "-i", "pipe:0"]));
        }
        // Audio tracks: 1 = mix (what players play); with separate tracks also game, microphone
        // and (8 channels) the other apps, each a stereo pair of the input. The stream gets a mix of its own.
        let names = ["Mix", "Game", "Mic", "Apps"];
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
        args.extend(Self::video_args(&cfg, &fam, &enc, bitrate, frames, &first, shrink));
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
            args.extend(Self::stream_args(&fam, frames, w, h, cfg.fps, rate, st, overlay.as_deref()));
            args.extend(s(&["-f", "tee", "-flags", "+global_header"]));
            args.push(format!("[f=flv:onfail=ignore:flvflags=no_duration_filesize]{}|[f=null]-", st.url.replace('|', "%7C")));
        }

        std::fs::create_dir_all(config::app_dir()).map_err(|e| e.to_string())?;
        keep_ffmpeg_log(&config::ffmpeg_log());
        let mut logf = std::fs::File::create(config::ffmpeg_log()).map_err(|e| e.to_string())?;
        let shown: Vec<String> = args.iter().map(|a| match &stream {
            Some(st) if a.contains(&st.url) => "[stream]".to_string(), // the key stays out of the logs
            _ => a.clone(),
        }).collect();
        let _ = writeln!(logf, "{} {}\n", ffmpeg.display(), shown.join(" "));
        log::info!("starting ffmpeg: {} {}", ffmpeg.display(), shown.join(" "));
        let mut cmd = recording_command(&ffmpeg, fam != "cpu");
        if let Some(d) = &overlay_dir {
            cmd.current_dir(d);
        }
        let mut child = cmd
            .args(&args)
            .stdin(if use_audio { Stdio::piped() } else { Stdio::null() })
            .stdout(if ram { Stdio::piped() } else { Stdio::null() })
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| tf("ffmpeg_start", &[("e", &e.to_string())]))?;
        kill_with_app(&child);
        // (While streaming, its errors name the stream address, and with it the key.)
        if let Some(err) = child.stderr.take() {
            let (url, frames) = (stream.as_ref().map(|st| st.url.clone()), self.frames.clone());
            inner.messages = std::thread::Builder::new().name("ffmpeg-log".into())
                .spawn(move || {
                    crate::util::raise_reader_thread();
                    read_messages(err, logf, url.as_deref(), &frames)
                }).ok();
            if inner.messages.is_none() {
                let _ = child.kill(); // nobody would read them, and ffmpeg would wait for that
            }
        }
        if ram {
            let (keep, max) = Self::ring_size(&cfg, bitrate);
            let epoch = self.epoch.load(Ordering::SeqCst);
            *self.mem.lock().unwrap() = Some(MemState { ring: Ring::new(keep, max), header: Vec::new(), current: None, epoch });
            if let Some(out) = child.stdout.take() {
                let mem = self.mem.clone();
                let me = self.clone();
                inner.reader = Some(std::thread::Builder::new().name("buffer-read".into())
                    .spawn(move || {
                        crate::util::raise_reader_thread();
                        Self::read_stream(&me, out, mem)
                    })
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
        inner.spawned = Some(Instant::now());

        // Fail fast if ffmpeg dies right away (wrong monitor, encoder error, ...). On a slow PC (a hard disk, a virus
        // scanner looking at ffmpeg) that may take longer: until the first chunk is there, up to 6 s, an end still
        // counts as a start that failed, and the ways out of `begin` are tried (not an error seconds later).
        let started = Instant::now();
        std::thread::sleep(Duration::from_millis(1500));
        loop {
            if let Some(Ok(Some(_))) = inner.child.as_mut().map(|c| c.try_wait()) {
                inner.messages.take().map(|m| m.join()); // all it said is in the log
                return Err(tf("ffmpeg_died", &[("e", &Self::last_ffmpeg_error())]));
            }
            if self.newest_chunk().is_some() || started.elapsed() >= Duration::from_secs(6) || self.stopping.load(Ordering::SeqCst) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// How many chunks and bytes the buffer in memory holds.
    fn ring_size(cfg: &Config, bitrate: u32) -> (usize, usize) {
        let keep = (cfg.buffer_seconds as f64 / SEGMENT_S as f64).ceil() as usize + 2;
        let bytes = buffer::estimate_bytes(cfg.buffer_seconds, bitrate).max(64 << 20) * 2;
        let half = match buffer::total_ram() { 0 => u64::MAX, n => n / 2 };
        (keep, bytes.min(half) as usize)
    }

    /// Another buffer length: at once, with what is in it. (The disk buffer looks at the settings.)
    /// False: that is too much for the memory, the recording has to start again with files.
    pub fn resize_buffer(&self, cfg: &Config) -> bool {
        if let Some((_, _, p)) = self.perf.lock().unwrap().as_ref() {
            p.keep_seconds(cfg.buffer_seconds);
        }
        if self.in_ram() && self.running()
            && !buffer::use_ram(&cfg.buffer_mode, cfg.buffer_seconds, self.bitrate.load(Ordering::SeqCst), buffer::total_ram()) {
            return false;
        }
        if let Some(st) = self.mem.lock().unwrap().as_mut() {
            (st.ring.keep, st.ring.max_bytes) = Self::ring_size(cfg, self.bitrate.load(Ordering::SeqCst));
        }
        true
    }

    /// RAM buffer: read ffmpeg's stream, cut it into chunks, keep the newest.
    fn read_stream(rec: &Arc<Recorder>, mut out: impl Read, mem: Arc<Mutex<Option<MemState>>>) {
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
                st.ring.spare = if rec.saving.load(Ordering::SeqCst) > 0 { SPARE } else { 0 };
                for c in &done {
                    st.ring.push(c.clone());
                }
                st.current = splitter.current();
            }
            for c in done {
                rec.chunk_done(c.num, c.data, &header);
            }
        }
        // ffmpeg ended: the last chunk is complete as far as it goes.
        if let Some(c) = splitter.finish() {
            let header = splitter.header();
            if let Some(st) = mem.lock().unwrap().as_mut() {
                st.ring.push(c.clone());
                st.current = None;
            }
            rec.chunk_done(c.num, c.data, &header);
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
        // (From the start of ffmpeg: `start_locked` may have waited for the first chunk, which is what `late` looks at.)
        let spawned = self.inner.lock().unwrap().spawned;
        let mut pace = Pace::new(spawned.unwrap_or_else(Instant::now));
        let mut rest = None::<Instant>;
        // Minimized when the recording started: ffmpeg took the size of the minimized window.
        let shrunk = if self.started_minimized.load(Ordering::SeqCst) { *self.current_window.lock().unwrap() } else { None };
        let restored = || shrunk.is_some_and(|h| display::window_alive(h) && !display::minimized(h));
        let mut capture = CaptureWatch::new(*self.current_window.lock().unwrap(), *self.started_size.lock().unwrap());
        // (The test picture may pause as it likes.)
        let screen = Self::test_source(30).is_none();
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let back = restored();
            let newest = self.newest_chunk();
            let lost = pace.lost(newest, Instant::now());
            let broken = if screen { capture.look(newest, Instant::now(), SystemTime::now()) } else { None };
            // Too many restarts: it is asked again later.
            let (back, lost, broken) = if rest.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) { (false, false, None) } else { (back, lost, broken) };
            // A clip that is being saved keeps its chunks.
            if (back || lost || broken.is_some()) && self.saving.load(Ordering::SeqCst) == 0 {
                // Without any picture there is nothing to lose, and the size of the start is put right once: these
                // are only not done in a row. The others at most now and then.
                // (A recording that catches up, only slowly, after the game showed nothing for a while (a loading
                // screen, a cutscene): every restart empties the buffer and begins a new part of a session. One of a
                // user started again 138 times in an afternoon.)
                let few = match broken {
                    Some(GONE_WINDOW | NO_PICTURES | NOT_YET_THAT_SIZE) => false,
                    Some(_) => true,
                    None => pace.late || pace.catching,
                };
                // (Nothing ever came: not every few seconds.)
                let apart = if broken == Some(NO_PICTURES) && newest.is_none() { 60 } else { 15 };
                if back || self.may_restart(few, apart) {
                    self.save_pending();
                    let why = if pace.why.is_empty() { String::new() } else { format!(" ({})", pace.why) };
                    log::info!("{}, restarting recording", if back { "the window is there again".to_string() } else if let Some(b) = broken { b.to_string() } else { format!("nothing to record for a while{why}") });
                    self.heal(gen);
                    return;
                }
                if rest.is_none() {
                    log::warn!("{}, the recording goes on as it is for a while",
                               if few { "too many restarts" } else { "it started again only a moment ago" });
                }
                rest = Some(Instant::now());
            }
            let mut inner = self.inner.lock().unwrap();
            let stops = self.stops.load(Ordering::SeqCst); // (before `stopping`: `stop` sets that one first)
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
                self.save_pending();
                self.heal(gen);
                return;
            }
            if exited {
                crate::events::flush(false); // (while it counts as running: what was about to become a clip)
                Self::cleanup(&mut inner); // (and with it, all that ffmpeg said is in its log)
                let err = Self::last_ffmpeg_error();
                log::error!("ffmpeg exited: {err}");
                self.running.store(false, Ordering::SeqCst);
                self.hand_over(true);
                drop(inner);
                let err = tf("rec_aborted", &[("e", &err)]);
                self.give_up(Some(&err));
                (self.on_status)("error", &err);
                // (The graphics driver started again, the screen was gone.)
                if screen && self.may_restart(true, 15) {
                    self.revive(stops);
                }
                return;
            }
        }
    }

    /// Restart a recording that no longer works. If that fails (the screen is locked, the graphics driver
    /// starts again), it is tried again for a while.
    fn heal(self: &Arc<Self>, gen: u64) {
        let stops = self.stops.load(Ordering::SeqCst);
        if self.restart_if(Some(gen)) {
            self.revive(stops);
        }
    }

    /// As long as nothing is recorded and nobody stops it: start it again, now and then, for an hour.
    fn revive(self: &Arc<Self>, stops: u64) {
        for wait in [10, 20, 30].into_iter().chain(std::iter::repeat(60)).take(60) {
            for _ in 0..wait * 2 {
                if self.running() || self.stops.load(Ordering::SeqCst) != stops {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            if self.running() || self.stops.load(Ordering::SeqCst) != stops {
                return;
            }
            // (Then the game detection does that.)
            if self.cfg().auto_game && crate::util::GAME_RUNS.load(Ordering::SeqCst) {
                continue;
            }
            (self.on_status)("starting", t("status_restarting"));
            self.begin(stops);
        }
    }

    pub fn stop(self: &Arc<Self>) {
        self.stopping.store(true, Ordering::SeqCst);
        self.stops.fetch_add(1, Ordering::SeqCst);
        self.halt(false, None);
    }

    /// `goes_on`: for a restart. `gen`: only that recording (None if it is no longer there).
    /// Returns whether it was running.
    fn halt(self: &Arc<Self>, goes_on: bool, gen: Option<u64>) -> Option<bool> {
        let mut inner = self.inner.lock().unwrap();
        if gen.is_some_and(|g| g != self.gen.load(Ordering::SeqCst) || self.stopping.load(Ordering::SeqCst)) {
            return None;
        }
        self.stopping.store(true, Ordering::SeqCst);
        let was = self.running.swap(false, Ordering::SeqCst);
        Self::cleanup(&mut inner);
        self.hand_over(true); // the last seconds of the disk buffer belong to the session, too
        drop(inner);
        *self.frames.lock().unwrap() = None;
        // Session: the current part is done; it goes on after a restart, ends otherwise.
        if !goes_on {
            self.stop_perf();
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
            self.free_buffer();
        }
        Some(was)
    }

    /// The recording restarts itself, but not all the time: a capture that does not work at most three times
    /// in five minutes; after pauses of the window (it is behind then, every clip would show the wrong
    /// moment) as often as they come, with some time in between.
    fn may_restart(&self, few: bool, apart: u64) -> bool {
        let mut r = self.restarts.lock().unwrap();
        r.retain(|(t, _)| t.elapsed() < Duration::from_secs(300));
        let ok = if few { r.iter().filter(|(_, b)| *b).count() < 3 } else { r.last().is_none_or(|(t, _)| t.elapsed() >= Duration::from_secs(apart)) };
        if ok {
            r.push((Instant::now(), few));
        }
        ok
    }

    fn cleanup(inner: &mut Inner) {
        // Kill ffmpeg first: a blocked audio write then fails and the mixer can exit.
        if let Some(m) = inner.mixer.as_ref() {
            m.halt(); // (ffmpeg is ended on purpose: its closed input is no error)
        }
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
        if let Some(m) = inner.messages.take() {
            let _ = m.join();
        }
    }

    fn stop_perf(&self) {
        *self.frames.lock().unwrap() = None;
        let old = self.perf.lock().unwrap().take();
        if let Some((_, _, p)) = old {
            p.stop();
        }
    }

    /// Measure FPS, CPU and GPU of the recorded game (setting "perf_data").
    fn start_perf(&self, cfg: &Config) {
        // Not with the test picture, unless a test wants it (CLIPTOOL_TEST_PERF; counts screen updates only).
        let test = Self::test_source(cfg.fps).is_some() && crate::util::test_env("CLIPTOOL_TEST_PERF").is_none();
        if !cfg.perf_data || test {
            return self.stop_perf();
        }
        // The frames of a window come from the recording, those of a monitor have to be counted.
        let monitor = match *self.current_window.lock().unwrap() {
            Some(_) => None,
            None => Some(self.current_monitor.lock().unwrap().or_else(display::primary_output).unwrap_or(0)),
        };
        let pid = *self.game_pid.lock().unwrap();
        let same = self.perf.lock().unwrap().as_ref().is_some_and(|(m, g, _)| *m == monitor && *g == pid);
        if !same {
            self.stop_perf();
            *self.perf.lock().unwrap() = Some((monitor, pid, PerfSampler::start(monitor, pid, cfg.buffer_seconds)));
        }
        if monitor.is_none() {
            let feed = self.perf.lock().unwrap().as_ref().map(|(_, _, p)| p.feed());
            *self.frames.lock().unwrap() = feed;
        }
    }

    /// When chunk `first` began and the one after `last` (now if that one is not there yet).
    fn span(&self, first: u64, last: u64) -> Option<(SystemTime, SystemTime)> {
        let index = self.chunk_index();
        let start = index.iter().find(|c| c.0 == first)?.1;
        let end = index.iter().find(|c| c.0 == last + 1).map(|c| c.1).unwrap_or_else(SystemTime::now);
        Some((start, end))
    }

    /// Keep the performance data of the time `span` (see `span`) for the clip `key`.
    fn save_perf(&self, key: &str, span: Option<(SystemTime, SystemTime)>) {
        let Some((start, end)) = span else { return };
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

    /// Where the buffer is now: (`epoch`, number of the chunk being written).
    fn mark(&self) -> Option<(u64, u64)> {
        if self.in_ram() {
            let m = self.mem.lock().unwrap();
            let st = m.as_ref()?;
            Some((st.epoch, st.current.map(|c| c.0).or_else(|| st.ring.chunks.back().map(|c| c.num))?))
        } else {
            let _one = self.handing.lock().unwrap(); // (a start empties the buffer under it)
            Some((self.epoch.load(Ordering::SeqCst), Self::segments().last()?.0))
        }
    }

    fn cleanup_loop(self: Arc<Self>, gen: u64) {
        loop {
            std::thread::sleep(Duration::from_millis(500));
            // (Over with the recording: the start of the next one would empty the buffer under its hands.)
            if self.stopping.load(Ordering::SeqCst) || !self.running() || gen != self.gen.load(Ordering::SeqCst) {
                return;
            }
            if self.in_ram() {
                return; // the ring drops old chunks itself
            }
            let segs = self.hand_over(false);
            let spare = if self.saving.load(Ordering::SeqCst) > 0 { SPARE } else { 0 };
            // (Not more than fit on the drive: see start_locked.)
            let seconds = self.cfg().buffer_seconds.min(self.disk_seconds.load(Ordering::SeqCst));
            let keep = (seconds as f64 / SEGMENT_S as f64).ceil() as usize + 2 + spare;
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

    /// Disk buffer: finished segments go to a running session (`all`: the one being written as well,
    /// ffmpeg has ended). Returns the segments there are.
    fn hand_over(self: &Arc<Self>, all: bool) -> Vec<(u64, PathBuf)> {
        if self.in_ram() {
            return Vec::new();
        }
        let _one = self.handing.lock().unwrap(); // (the loop and the end of a recording: no segment twice)
        let segs = Self::segments();
        if let Some((last, _)) = segs.last() {
            let from = *self.last_emitted.lock().unwrap();
            for (num, path) in segs.iter().filter(|(n, _)| (all || n < last) && from.map_or(true, |f| *n > f)) {
                if self.session.lock().unwrap().is_some() {
                    if let Ok(data) = std::fs::read(path) {
                        self.chunk_done(*num, Arc::new(data), &[]);
                    }
                }
                *self.last_emitted.lock().unwrap() = Some(*num);
            }
        }
        segs
    }

    pub fn buffered_seconds(&self) -> u32 {
        // (Asked every second by the page: without looking at every file.)
        let chunks = if self.in_ram() { self.chunk_index().len() } else { Self::segments().len() };
        (chunks.saturating_sub(1) as u32) * SEGMENT_S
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
    /// The newest `count` chunks up to `last` of the buffer as it was at `mark`, taken out of it at once:
    /// what happens to the buffer afterwards (a restart empties it) no longer touches them. Memory: shared
    /// copies (the chunk still being written is not there yet). Disk: the files are opened, and an open
    /// file stays readable when it is deleted. Returns the numbers of the chunks and their data.
    fn take(&self, (epoch, last): (u64, u64), count: usize) -> Result<(Vec<u64>, Src), String> {
        // The recording started again since `mark`: its chunks are gone, and new ones have the same numbers.
        let restarted = || tf("save_failed", &[("e", t("status_restarting"))]);
        if self.in_ram() {
            let m = self.mem.lock().unwrap();
            let st = m.as_ref().ok_or_else(|| t("buffer_empty").to_string())?;
            if st.epoch != epoch {
                return Err(restarted());
            }
            let all: Vec<&buffer::Chunk> = st.ring.chunks.iter().filter(|c| c.num <= last).collect();
            let chosen = &all[all.len().saturating_sub(count)..];
            if chosen.is_empty() {
                return Err(t("buffer_empty").into());
            }
            let data = chosen.iter().map(|c| c.data.clone()).collect();
            return Ok((chosen.iter().map(|c| c.num).collect(), Src::Mem(st.header.clone(), data)));
        }
        let _one = self.handing.lock().unwrap();
        if self.epoch.load(Ordering::SeqCst) != epoch {
            return Err(restarted());
        }
        let all: Vec<(u64, PathBuf)> = Self::segments().into_iter().filter(|(n, _)| *n <= last).collect();
        let (mut nums, mut files) = (Vec::new(), Vec::new());
        for (n, path) in &all[all.len().saturating_sub(count)..] {
            // (One the cleanup has just removed is missing from the clip, not the clip.)
            if let Ok(f) = std::fs::File::open(path) {
                nums.push(*n);
                files.push(f);
            }
        }
        if files.is_empty() {
            return Err(t("buffer_empty").into());
        }
        Ok((nums, Src::Open(files)))
    }

    /// The last `seconds` before `mark` (now if None), taken out of the buffer (see `take`).
    fn take_last(&self, seconds: u32, mark: Option<(u64, u64)>) -> Result<Taken, String> {
        let (epoch, current) = mark.or_else(|| self.mark()).ok_or_else(|| t("buffer_empty").to_string())?;
        // Wait until the chunk that contains that moment is closed, so the moment the hotkey was pressed
        // is in the clip. (Not if the recording started again: then it is gone.)
        let count = (seconds as f64 / SEGMENT_S as f64).ceil() as usize;
        // Held already now: if the recording starts again while we wait, the clip still has what was there.
        let early = self.take((epoch, current), count).ok();
        let deadline = Instant::now() + Duration::from_millis(SEGMENT_S as u64 * 1000 + 2500);
        let closed = || self.mark().is_some_and(|(e, n)| e != epoch || n > current);
        while self.running() && Instant::now() < deadline && !closed() {
            std::thread::sleep(Duration::from_millis(50));
        }
        if !self.running() {
            drop(self.inner.lock().unwrap()); // stopped meanwhile: its last chunk is there as soon as that is done
        }
        // If ffmpeg stopped meanwhile, the last chunk may be cut short; still usable.
        let (nums, src) = match self.take((epoch, current), count) {
            Ok(got) => got,
            Err(e) => {
                // Started again meanwhile: markers and chunk times are those of the new recording now.
                let (nums, src) = early.ok_or(e)?;
                return Ok(Taken { markers: Vec::new(), span: None, nums, src });
            }
        };
        drop(early);
        let (first, last) = (nums[0], nums[nums.len() - 1]);
        // (Now: a restart clears the markers, and the next recording has chunks with the same numbers.)
        let markers = marker_times(&self.markers.lock().unwrap(), first, last);
        Ok(Taken { markers, span: self.span(first, last), nums, src })
    }

    /// The chunks `taken` as an MP4 at `out` (stream copy, no re-encode).
    fn write_chunks(&self, ffmpeg: &Path, taken: &Taken, out: &Path) -> Result<(), String> {
        // (The cleanup of the disk buffer leaves them alone meanwhile.)
        self.protected.lock().unwrap().extend(taken.nums.iter().copied());
        let index = av1::index_size(taken.nums.len() as f64 * SEGMENT_S as f64, self.cfg().fps);
        let r = av1::finish(out, |tmp| {
            if av1::is_av1(&taken.src) {
                return av1::write(ffmpeg, &taken.src, None, tmp, index);
            }
            Self::join(ffmpeg, &taken.src, tmp, index)
        })
        .map_err(|e| tf("save_failed", &[("e", &e)]));
        let mut p = self.protected.lock().unwrap();
        for n in &taken.nums {
            p.remove(n);
        }
        r
    }

    /// The stream as MP4. `index`: space to keep free for the index of the file at its front.
    fn join(ffmpeg: &Path, src: &Src, out: &Path, index: u64) -> Result<(), String> {
        let hevc = av1::picture_type(src) == Some(av1::HEVC_TYPE);
        let mut last_err = String::new();
        // Second try without audio: if the audio feed died, the audio track has no packets and
        // the MP4 muxer refuses it. And the index may need more space than thought.
        for (maps, index) in [(&["-map", "0:v", "-map", "0:a?"][..], Some(index)), (&["-map", "0:v", "-map", "0:a?"], None), (&["-map", "0:v"], None)] {
            let mut cmd = hidden_command(ffmpeg);
            cmd.args(["-hide_banner", "-loglevel", "error", "-y"]).args(buffer::TS_INPUT).args(["-i", "pipe:0"]).args(maps)
                .args(["-c", "copy"]);
            if hevc {
                cmd.args(["-tag:v", "hvc1"]); // (ffmpeg's own tag is hev1, which Apple's players do not play)
            }
            cmd.args(av1::index_args(index)).arg(out);
            // The chunks could not be read (and not: ffmpeg stopped reading them): another try would not help.
            let mut unread = None;
            let (ok, said) = av1::run_with(&mut cmd, |mut stdin| {
                src.copy_to(&mut stdin).inspect_err(|e| {
                    if e.kind() != std::io::ErrorKind::BrokenPipe {
                        unread = Some(e.to_string());
                    }
                })
            })?;
            if ok && out.exists() {
                return Ok(());
            }
            log::warn!("joining chunks failed ({maps:?}, index {index:?}): {said}");
            last_err = said;
            let _ = std::fs::remove_file(out);
            if let Some(e) = unread {
                return Err(e);
            }
        }
        Err(last_err)
    }

    /// The last `seconds` before this call into `out`. Returns the chunk numbers used.
    fn save_range(&self, seconds: u32, out: &Path) -> Result<Vec<u64>, String> {
        let _saving = Busy::new(&self.saving);
        let ffmpeg = self.ensure_ffmpeg()?;
        let taken = self.take_last(seconds, None)?;
        self.write_chunks(&ffmpeg, &taken, out)?;
        Ok(taken.nums)
    }

    /// Save the last `clip_seconds` (or `seconds`) before this call as MP4. Blocks ~0-2 s.
    /// `label`: appended to the file name (e.g. "Ace").
    pub fn save_clip(&self, seconds: Option<u32>, label: Option<&str>) -> Result<PathBuf, String> {
        let _saving = Busy::new(&self.saving);
        let cfg = self.cfg();
        let name = self.clip_name();
        let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string();
        let mark = self.mark();
        let ffmpeg = self.ensure_ffmpeg()?;
        // Before the folder is looked at: its drive may have to wake up first.
        let taken = self.take_last(seconds.unwrap_or(cfg.clip_seconds), mark)?;
        let out_dir = self.clip_folder(&cfg)?;
        let base = match label { Some(l) => format!("{name}_{stamp}_{l}"), None => format!("{name}_{stamp}") };
        let name = Reserved::new(&self.reserved, &out_dir, &base, "mp4");
        let out = name.0.clone();
        self.write_chunks(&ffmpeg, &taken, &out)?;
        log::info!("clip saved: {} ({} chunks)", out.display(), taken.nums.len());
        let key = crate::library::key(&out_dir, &out);
        self.save_perf(&key, taken.span);
        if !taken.markers.is_empty() {
            crate::library::set_markers(&key, taken.markers);
        }
        Ok(out)
    }

    /// The clip folder. If it cannot be used (its drive is gone, say), the usual one: a clip in another
    /// folder is better than none.
    fn clip_folder(&self, cfg: &Config) -> Result<PathBuf, String> {
        let dir = PathBuf::from(&cfg.output_dir);
        let Err(e) = std::fs::create_dir_all(&dir) else { return Ok(dir) };
        let usual = PathBuf::from(Config::default().output_dir);
        if usual == dir || std::fs::create_dir_all(&usual).is_err() {
            return Err(e.to_string());
        }
        log::warn!("clip folder {}: {e}; saving to {}", dir.display(), usual.display());
        self.event(RecEvent::OtherFolder(usual.clone()));
        Ok(usual)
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
        // (Before the locks: a drive that has to wake up first takes a moment to answer.)
        let dir = PathBuf::from(&self.cfg().output_dir);
        if let Some(free) = session_free(&dir).filter(|&free| !session_has_room(free, SESSION_MIN)) {
            let gb = format!("{:.1}", free as f64 / 1e9);
            let gb = if crate::i18n::current() == "de" { gb.replace('.', ",") } else { gb };
            return Err(tf("session_start_no_room", &[("gb", &gb)]));
        }
        // (`handing` first, as hand_over takes them: none of its hand-overs comes between the session and
        // `last_emitted`, so no segment goes in twice.)
        let _one = self.handing.lock().unwrap();
        let mut s = self.session.lock().unwrap();
        if s.is_some() {
            return Ok(());
        }
        let from = self.chunk_index().last().map(|c| c.0).unwrap_or(0);
        if !self.in_ram() {
            // Disk buffer: segments before the current one are not part of the session.
            if let Some(prev) = from.checked_sub(1) {
                *self.last_emitted.lock().unwrap() = Some(prev);
            }
        }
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
        log::info!("session started at chunk {from}");
        Ok(())
    }

    /// Stop the session: its file is finished in the background (RecEvent::SessionSaved).
    pub fn stop_session(self: &Arc<Self>) {
        self.end_session_part(false);
    }

    /// (seconds, bytes) of the running session.
    pub fn session_info(&self) -> Option<(u64, u64)> {
        self.session.lock().unwrap().as_ref().map(|s| (s.started.elapsed().as_secs(), s.bytes))
    }

    /// A finished chunk: into the session file, if one runs.
    fn chunk_done(self: &Arc<Self>, num: u64, data: Arc<Vec<u8>>, header: &[u8]) {
        let mut s = self.session.lock().unwrap();
        let Some(sess) = s.as_mut() else { return };
        if num < sess.from {
            return;
        }
        if sess.current.is_none() {
            let ts = PathBuf::from(&self.cfg().output_dir).join(format!(".{}_{}{SESSION}{}.ts", sess.name, sess.stamp, sess.part));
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
            match Part::create(ts, header, num, early) {
                Ok(p) => sess.current = Some(p),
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
        if let Some(p) = sess.current.as_ref() {
            let size = data.len() as u64;
            if p.write(data) {
                sess.bytes += size;
            } else {
                // The drive is full, gone or too slow: what there is becomes the file, and the user hears of it.
                log::error!("the session cannot be written, it ends here");
                let me = self.clone();
                std::thread::spawn(move || me.close_session_part(false, true));
            }
        }
    }

    /// Close the current part (it becomes an MP4 in the background). `goes_on`: the recording
    /// restarts and the session continues in a new part.
    fn end_session_part(self: &Arc<Self>, goes_on: bool) {
        self.close_session_part(goes_on, false);
    }

    /// `end_session_part`; `cut`: the drive took no more of it (full, gone or too slow), the user hears why.
    fn close_session_part(self: &Arc<Self>, goes_on: bool, cut: bool) {
        let mut s = self.session.lock().unwrap();
        let Some(sess) = s.as_mut() else { return };
        let part = sess.current.take();
        let (name, stamp, no, secs) = (sess.name.clone(), sess.stamp.clone(), sess.part, sess.started.elapsed().as_secs_f64());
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
        let me = self.clone();
        std::thread::spawn(move || {
            let (ts, markers, err) = p.close();
            let ev = match err {
                // (The file could not even be made: nothing to finish.)
                Some(e) if !ts.exists() => {
                    log::error!("session write: {e}");
                    RecEvent::SessionFailed(e.to_string())
                }
                // The session ended by itself (its drive nearly full, or gone): the user hears why, and gets what there
                // is. (With `goes_on` it ended not: a new part begins, and looks again.)
                Some(e) => {
                    log::error!("session write: {e}");
                    if !goes_on {
                        let full = e.kind() == std::io::ErrorKind::StorageFull;
                        me.event(RecEvent::SessionEnded(if full { t("session_no_room").to_string() } else { e.to_string() }));
                    }
                    me.finish_session(&ts, &format!("{name}_{stamp}"), no, secs, markers)
                }
                None => {
                    // (Written all the same, but too slowly: the recording did not wait for the drive.)
                    if cut {
                        me.event(RecEvent::SessionEnded(t("session_too_slow").to_string()));
                    }
                    me.finish_session(&ts, &format!("{name}_{stamp}"), no, secs, markers)
                }
            };
            FINISHING.fetch_sub(1, Ordering::SeqCst);
            me.event(match ev {
                RecEvent::SessionSaved(p) if goes_on => RecEvent::SessionPart(Ok(p)),
                RecEvent::SessionFailed(e) if goes_on => RecEvent::SessionPart(Err(e)),
                ev => ev,
            });
        });
    }

    /// The raw file `ts` of a session as MP4 next to it (without room for that: the raw file under a name of its own).
    fn finish_session(&self, ts: &Path, base: &str, part: u32, secs: f64, mut markers: Vec<f64>) -> RecEvent {
        let dir = ts.parent().map(Path::to_path_buf).unwrap_or_default();
        let base = if part > 1 { format!("{base}_Session_{}{part}", t("part_suffix")) } else { format!("{base}_Session") };
        // No room for the MP4, which needs as much again: it is not even tried (that would fill the drive, and fail).
        // The raw file stays, under a name of its own: it plays in most players, and is not tried again at the next start.
        // (Counted before the look: two sessions made into MP4s at the same time see each other.)
        let size = ts.metadata().map(|m| m.len()).unwrap_or(0);
        let need = room_to_finish(size);
        let (_pending, others) = Pending::count(size);
        if free_on(&dir).is_some_and(|free| free.saturating_sub(others) < need) {
            let raw = Reserved::new(&self.reserved, &dir, &base, "ts");
            let path = if std::fs::rename(ts, &raw.0).is_ok() { raw.0.clone() } else { ts.to_path_buf() };
            log::warn!("no room for the MP4 of the session ({} MB needed), kept {}", need >> 20, path.display());
            return RecEvent::SessionRaw { path, need };
        }
        let name = Reserved::new(&self.reserved, &dir, &base, "mp4");
        let out = name.0.clone();
        let done = self.ensure_ffmpeg().and_then(|ffmpeg| {
            let src = Src::Files(vec![ts.to_path_buf()]);
            let index = av1::index_size(secs + 10.0, self.cfg().fps);
            av1::finish(&out, |tmp| {
                if av1::is_av1(&src) {
                    return av1::write(&ffmpeg, &src, Some(&dir), tmp, index);
                }
                let hevc = av1::picture_type(&src) == Some(av1::HEVC_TYPE);
                let mut last_err = String::new();
                // The last way: without packets of sound that are nothing but their header. ffmpeg ends in the middle
                // of writing when a recording stops, and the MP4 muxer refused the whole session for such a packet
                // ("Input packet too small"; seen in a test, it may cut any session). Only then: an ffmpeg chosen by
                // the user may be older than this filter (5.1).
                for (index, headers_only) in [(Some(index), false), (None, false), (None, true)] {
                    let mut cmd = background_command(&ffmpeg);
                    cmd.args(["-hide_banner", "-loglevel", "error", "-y"]).args(buffer::TS_INPUT).arg("-i").arg(ts)
                        .args(["-map", "0:v", "-map", "0:a?", "-c", "copy"]);
                    if hevc {
                        cmd.args(["-tag:v", "hvc1"]); // (see join)
                    }
                    if headers_only {
                        cmd.args(["-bsf:a", DROP_EMPTY_AAC]);
                    }
                    cmd.args(av1::index_args(index)).arg(tmp);
                    match crate::util::run(&mut cmd) {
                        Ok(o) if o.status.success() && tmp.exists() => return Ok(()),
                        Ok(o) => last_err = String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or_default().to_string(),
                        Err(e) => last_err = e.to_string(),
                    }
                    let _ = std::fs::remove_file(tmp);
                }
                Err(last_err)
            })
        });
        match done {
            Ok(()) => {
                let _ = std::fs::remove_file(ts);
                if !markers.is_empty() {
                    markers.sort_by(|a, b| a.total_cmp(b));
                    crate::library::set_markers(&crate::library::key(&dir, &out), markers);
                }
                log::info!("session saved: {}", out.display());
                RecEvent::SessionSaved(out)
            }
            Err(e) if size < SESSION_EMPTY => {
                // Nothing in it (the recording started again at once): nothing to keep either.
                let _ = std::fs::remove_file(ts);
                log::info!("session part {part} was empty ({e}), removed");
                RecEvent::SessionPart(Err(String::new()))
            }
            Err(e) => {
                // Keep the raw file: it plays in most players and nothing is lost. Under a name of its own, which is
                // not tried again at the next start (one that cannot be made into an MP4 was, at every start).
                let raw = Reserved::new(&self.reserved, &dir, &base, "ts");
                let path = if std::fs::rename(ts, &raw.0).is_ok() { raw.0.clone() } else { ts.to_path_buf() };
                log::error!("session remux failed ({e}), kept {}", path.display());
                RecEvent::SessionFailed(path.display().to_string())
            }
        }
    }

    /// At start: sessions whose file was not finished (ClipTool or Windows ended in the middle of it).
    /// Waits while a game runs.
    /// `since`: when ClipTool started (what was made later is being recorded right now).
    pub fn recover_sessions(self: &Arc<Self>, dir: &Path, since: SystemTime) {
        let mut found: Vec<(PathBuf, String, u32)> = Vec::new();
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let file = e.file_name().to_string_lossy().into_owned();
            let parts = file.strip_prefix('.').and_then(|f| f.strip_suffix(".ts")).and_then(|f| f.rsplit_once(SESSION));
            let before = e.metadata().and_then(|m| m.created()).is_ok_and(|t| t < since);
            if let (Some((base, Ok(no))), true) = (parts.map(|(b, n)| (b, n.parse::<u32>())), before) {
                found.push((e.path(), base.to_string(), no));
            }
        }
        for (ts, base, no) in found {
            std::thread::sleep(Duration::from_secs(if cfg!(test) { 0 } else { 45 }));
            while crate::util::GAME_RUNS.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_secs(10));
            }
            // Somebody else is recording it right now (the folder is shared by two PCs or two users).
            use std::os::windows::fs::OpenOptionsExt;
            if std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&ts).is_err() {
                log::info!("session {} is in use", ts.display());
                continue;
            }
            let size = ts.metadata().map(|m| m.len()).unwrap_or(0);
            if size < SESSION_EMPTY {
                let _ = std::fs::remove_file(&ts); // nothing was recorded yet
                continue;
            }
            log::info!("finishing the session {}", ts.display());
            // (How long it is, is not known: enough space for the index of two hours.)
            let ev = self.finish_session(&ts, &base, no, 7200.0, Vec::new());
            if matches!(ev, RecEvent::SessionSaved(_) | RecEvent::SessionRaw { .. }) {
                self.event(ev);
            }
        }
    }

    // -------------------------------------------------------------- stream
    /// Start (Some) or stop (None) the live stream. The recording restarts for it.
    pub fn set_stream(self: &Arc<Self>, target: Option<StreamTarget>) {
        let ends = target.is_none();
        *self.stream.lock().unwrap() = target;
        *self.stream_error.lock().unwrap() = None;
        if self.running() && ends {
            self.restart_if(None); // (a stream that is stopped ends at once)
        } else if self.running() {
            self.restart();
        }
    }

    /// The stream is about to start.
    pub fn note_stream(&self, target: StreamTarget) {
        *self.stream.lock().unwrap() = Some(target);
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
        let dir = self.clip_folder(&cfg)?.join("Screenshots");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let taken = Reserved::new(&self.reserved, &dir, &format!("{name}_{stamp}"), "png");
        let out = taken.0.clone();
        // (A minimized window brings no picture: ffmpeg would wait for one until its time is up. The monitor at once.)
        let window = if cfg.capture_window && display::window_capture_works() {
            self.window_override.lock().unwrap().filter(|h| display::window_alive(*h) && !display::minimized(*h))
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
            let mut cmd = hidden_command(&ffmpeg);
            cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", &src,
                      "-vf", "hwdownload,format=bgra", "-frames:v", "1"])
                .arg(&out);
            // (A window that brings no picture all the same: then the monitor.)
            if run_for(&mut cmd, Duration::from_secs(6)) && out.exists() {
                log::info!("screenshot saved: {}", out.display());
                return Ok(out);
            }
            let _ = std::fs::remove_file(&out); // (what an ffmpeg that was ended may have left)
        }
        Err(t("screenshot_failed").into())
    }

    // ------------------------------------------------------------- preview
    /// Single screenshot of a monitor (to check the monitor index).
    pub fn grab_preview(&self, monitor: u32, out_png: &Path) -> Result<(), String> {
        let ffmpeg = self.ensure_ffmpeg()?;
        let mut cmd = hidden_command(ffmpeg);
        cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i",
                  &format!("ddagrab=output_idx={monitor}:framerate=5"),
                  "-vf", "hwdownload,format=bgra,scale=640:-2", "-frames:v", "1"])
            .arg(out_png);
        if run_for(&mut cmd, Duration::from_secs(10)) { Ok(()) } else { Err(tf("monitor_missing", &[("n", &monitor.to_string())])) }
    }
}

/// Run `cmd` (what it says is not needed), but not longer than `max`: a capture that never brings a
/// picture would wait for ever. It ends together with ClipTool. True if it worked.
fn run_for(cmd: &mut std::process::Command, max: Duration) -> bool {
    let Ok(mut child) = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
    kill_with_app(&child);
    let until = Instant::now() + max;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                log::warn!("ffmpeg took too long, ended");
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Like `run_for`, with why it did not work: what the program wrote to stderr (its lines joined, the first
/// 400 characters: ffmpeg names the cause first, its last line only says that it could not open the encoder),
/// the exit code, or that it took too long.
fn run_with_reason(cmd: &mut std::process::Command, max: Duration) -> Result<(), String> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    kill_with_app(&child);
    // (Read in a thread of its own: a full pipe would hold the program up.)
    let reader = child.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            // (Not read_to_string: Windows' own messages in it need not be UTF-8, and then it would give nothing.)
            let mut bytes = Vec::new();
            let _ = err.read_to_end(&mut bytes);
            String::from_utf8_lossy(&bytes).into_owned()
        })
    });
    let said = |reader: Option<JoinHandle<String>>| {
        let text = reader.and_then(|r| r.join().ok()).unwrap_or_default();
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        (!lines.is_empty()).then(|| lines.join(" | ").chars().take(400).collect::<String>())
    };
    let until = Instant::now() + max;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(said(reader).unwrap_or_else(|| format!("exit code {}", status.code().unwrap_or(-1))));
            }
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("no answer within {} s", max.as_secs()));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        }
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
    fn processor_limits_by_threads() {
        // Old processors with four threads or fewer: 30 pictures per second, 720 lines; up to eight: 60 and 720.
        assert_eq!(cpu_limits(2), (30, 720));
        assert_eq!(cpu_limits(4), (30, 720));
        assert_eq!(cpu_limits(6), (60, 720));
        assert_eq!(cpu_limits(8), (60, 720));
        assert_eq!(cpu_limits(12), (60, 1080));
        assert_eq!(cpu_limits(32), (60, 1080));
        assert!(cpu_threads() >= 1);
    }

    #[test]
    fn processor_records_fewer_pictures() {
        // No encoder of the graphics card: the processor at most at 60 FPS (30 with four threads or fewer).
        assert_eq!(recording_fps("auto", "cpu", 240, 16), 60);
        assert_eq!(recording_fps("auto", "cpu", 144, 16), 60);
        assert_eq!(recording_fps("auto", "cpu", 30, 16), 30, "fewer stay");
        assert_eq!(recording_fps("auto", "cpu", 60, 16), 60);
        assert_eq!(recording_fps("auto", "cpu", 240, 4), 30);
        assert_eq!(recording_fps("auto", "cpu", 60, 4), 30);
        assert_eq!(recording_fps("auto", "cpu", 240, 8), 60);
        // A chosen encoder of the graphics card that does not work: the processor is a way out as well.
        assert_eq!(recording_fps("nvenc", "cpu", 240, 16), 60);
        // The processor chosen by the user, and every graphics card, keep what is set.
        assert_eq!(recording_fps("cpu", "cpu", 240, 4), 240);
        for fam in ["nvenc", "nvenc-dl", "amf", "qsv"] {
            assert_eq!(recording_fps("auto", fam, 240, 4), 240, "{fam}");
        }
    }

    #[test]
    fn processor_records_fewer_lines() {
        // No encoder of the graphics card: at most 1080 lines, of the same shape, an even width.
        assert_eq!(recording_size("auto", "cpu", (2560, 1440), 16), (1920, 1080));
        assert_eq!(recording_size("auto", "cpu", (3840, 2160), 16), (1920, 1080));
        assert_eq!(recording_size("auto", "cpu", (3440, 1440), 16), (2580, 1080));
        assert_eq!(recording_size("auto", "cpu", (1858, 1281), 16), (1566, 1080), "rounded, even");
        assert_eq!(recording_size("auto", "cpu", (1920, 1080), 16), (1920, 1080), "fewer stay");
        assert_eq!(recording_size("auto", "cpu", (1280, 720), 16), (1280, 720));
        // Eight threads or fewer: at most 720 lines.
        assert_eq!(recording_size("auto", "cpu", (1920, 1080), 8), (1280, 720));
        assert_eq!(recording_size("auto", "cpu", (2560, 1440), 4), (1280, 720));
        assert_eq!(recording_size("auto", "cpu", (1280, 720), 4), (1280, 720));
        assert_eq!(recording_size("auto", "cpu", (1366, 768), 4), (1280, 720), "rounded, even");
        // A monitor or window standing upright: its short side counts, it is not made tiny.
        assert_eq!(recording_size("auto", "cpu", (1080, 1920), 8), (720, 1280));
        assert_eq!(recording_size("auto", "cpu", (1440, 2560), 16), (1080, 1920));
        assert_eq!(recording_size("auto", "cpu", (1081, 1921), 8), (720, 1278), "rounded, even");
        assert_eq!(recording_size("auto", "cpu", (720, 1280), 4), (720, 1280), "fewer stay");
        assert_eq!(recording_size("auto", "cpu", (1500, 1500), 8), (720, 720));
        // The processor chosen by the user, and every graphics card, keep what there is.
        assert_eq!(recording_size("cpu", "cpu", (2560, 1440), 4), (2560, 1440));
        for fam in ["nvenc", "nvenc-dl", "amf", "qsv"] {
            assert_eq!(recording_size("auto", fam, (2560, 1440), 4), (2560, 1440), "{fam}");
        }
    }

    #[test]
    fn processor_as_way_out_records_h264() {
        for codec in ["h264", "hevc", "av1"] {
            assert_eq!(recording_encoder("auto", "cpu", codec), "libx264", "{codec}");
            assert_eq!(recording_encoder("nvenc", "cpu", codec), "libx264", "{codec}");
        }
        // Chosen by the user: what was chosen.
        assert_eq!(recording_encoder("cpu", "cpu", "hevc"), "libx265");
        assert_eq!(recording_encoder("cpu", "cpu", "av1"), "libsvtav1");
        // The graphics card: the codec of the setting.
        assert_eq!(recording_encoder("auto", "nvenc", "av1"), "av1_nvenc");
        assert_eq!(recording_encoder("auto", "nvenc-dl", "hevc"), "hevc_nvenc");
        assert_eq!(recording_encoder("nvenc", "qsv", "hevc"), "hevc_qsv");
    }

    #[test]
    fn chosen_encoder_first_then_the_others() {
        assert_eq!(encoder_order("auto", None), ["nvenc", "amf", "qsv", "cpu"]);
        // A chosen one that does not work: the others of the graphics card, the processor last.
        assert_eq!(encoder_order("qsv", None), ["qsv", "nvenc", "amf", "cpu"]);
        assert_eq!(encoder_order("amf", None), ["amf", "nvenc", "qsv", "cpu"]);
        assert_eq!(encoder_order("cpu", None), ["cpu", "nvenc", "amf", "qsv"]);
        // A test that allows only some of them.
        assert_eq!(encoder_order("auto", Some("cpu")), ["cpu"]);
        assert_eq!(encoder_order("nvenc", Some("cpu")), ["nvenc", "cpu"]);
        assert_eq!(encoder_order("auto", Some("amf,cpu")), ["amf", "cpu"]);
    }

    #[test]
    fn processor_gets_a_smaller_monitor() {
        let cfg = Config { encoder: "auto".into(), ..Config::default() };
        let vf = |frames: Frames, shrink: Option<(u32, u32)>| {
            let a = Recorder::video_args(&cfg, "cpu", "libx264", 50, frames, &[], shrink);
            a[a.iter().position(|x| x == "-vf").unwrap() + 1].clone()
        };
        assert_eq!(vf(Frames::D3d11, Some((1280, 720))), "hwdownload,format=bgra,scale=1280:720:flags=bilinear,format=nv12");
        assert_eq!(vf(Frames::D3d11, None), "hwdownload,format=bgra,format=nv12");
        // HDR: libplacebo makes it smaller on the graphics card, nothing is scaled after it.
        assert!(vf(Frames::Hdr, Some((1920, 1080))).ends_with(":format=yuv420p:w=1920:h=1080"));
        assert!(!vf(Frames::Hdr, Some((1920, 1080))).contains("scale="));
        assert!(vf(Frames::Hdr, None).ends_with(":format=yuv420p"));
    }

    #[test]
    fn ffmpeg_log_with_warnings_is_kept() {
        let d = std::env::temp_dir().join(format!("cliptool-fflog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let log = d.join("ffmpeg.log");
        let read = |n: &str| std::fs::read_to_string(d.join(n)).ok();
        // Only how it was started: nothing to keep.
        std::fs::write(&log, "ffmpeg -i x\n\n").unwrap();
        keep_ffmpeg_log(&log);
        assert!(read("ffmpeg.1.log").is_none() && log.exists());
        // Warnings: kept, and the one before them one further.
        std::fs::write(&log, "ffmpeg -i a\n\nMore than 1000 frames duplicated\n").unwrap();
        keep_ffmpeg_log(&log);
        assert!(read("ffmpeg.1.log").unwrap().contains("-i a") && !log.exists());
        std::fs::write(&log, "ffmpeg -i b\n\nerror\n").unwrap();
        keep_ffmpeg_log(&log);
        assert!(read("ffmpeg.1.log").unwrap().contains("-i b") && read("ffmpeg.2.log").unwrap().contains("-i a"));
        // None there yet.
        keep_ffmpeg_log(&d.join("none.log"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn nvidia_driver_too_old() {
        // What ffmpeg says when the driver is older than its NVENC needs (from a log of a user).
        let why = "[h264_nvenc @ 000001b1cd1f5f80] Driver does not support the required nvenc API version. Required: 13.1 Found: 13.0 | \
                   [h264_nvenc @ 000001b1cd1f5f80] The minimum required Nvidia driver for nvenc is 610.00 or newer | \
                   [vost#0:0/h264_nvenc @ 000001b1cd1f5d00] [enc:h264_nvenc @ 000001b1cd1cb140] Error while opening encoder";
        assert_eq!(nvidia_driver_needed(why).as_deref(), Some("610.00"));
        assert_eq!(nvidia_driver_needed("The minimum required Nvidia driver for nvenc is 570.0 or newer").as_deref(), Some("570.0"));
        // Other reasons: no NVIDIA card, a card without NVENC, a busy one.
        for other in ["Cannot load nvcuda.dll", "No capable devices found", "OpenEncodeSessionEx failed: out of memory (10)", "no answer within 10 s"] {
            assert_eq!(nvidia_driver_needed(other), None, "{other}");
        }
    }

    #[test]
    fn processor_as_way_out_is_faster() {
        let preset = |encoder: &str, profile: &str, enc: &str| {
            let cfg = Config { encoder: encoder.into(), perf_profile: profile.into(), ..Config::default() };
            let a = Recorder::video_args(&cfg, "cpu", enc, 50, Frames::Soft, &[], None);
            a[a.iter().position(|x| x == "-preset").unwrap() + 1].clone()
        };
        // Chosen by the user: as before.
        assert_eq!(preset("cpu", "balanced", "libx264"), "veryfast");
        assert_eq!(preset("cpu", "performance", "libx264"), "superfast");
        assert_eq!(preset("cpu", "quality", "libx264"), "faster");
        assert_eq!(preset("cpu", "balanced", "libsvtav1"), "8");
        // Only a way out: one step faster; on an old processor (four threads or fewer, as CLIPTOOL_TEST_THREADS
        // may say) the fastest there is.
        let old = cpu_threads() <= 4;
        assert_eq!(preset("auto", "balanced", "libx264"), if old { "ultrafast" } else { "superfast" });
        assert_eq!(preset("auto", "performance", "libx264"), "ultrafast");
        assert_eq!(preset("auto", "quality", "libx264"), if old { "ultrafast" } else { "veryfast" });
        assert_eq!(preset("auto", "balanced", "libx265"), if old { "ultrafast" } else { "superfast" });
        assert_eq!(preset("auto", "balanced", "libsvtav1"), if old { "12" } else { "10" });
        assert_eq!(preset("auto", "performance", "libsvtav1"), "12");
        // A chosen encoder of the graphics card that does not work: the processor is a way out as well.
        assert_eq!(preset("nvenc", "performance", "libx264"), "ultrafast");
        // Every preset is one the encoder knows.
        if let Ok(ff) = find_ffmpeg("") {
            for (enc, p) in [("libx264", "ultrafast"), ("libx264", "superfast"), ("libx265", "ultrafast"), ("libsvtav1", "12")] {
                let o = hidden_command(&ff)
                    .args(["-hide_banner", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=0.2", "-pix_fmt", "yuv420p",
                           "-c:v", enc, "-preset", p, "-f", "null", "-"])
                    .output()
                    .unwrap();
                assert!(o.status.success(), "{enc} {p}: {}", String::from_utf8_lossy(&o.stderr));
            }
        }
    }

    #[test]
    fn encoder_test_says_why() {
        let Ok(ff) = find_ffmpeg("") else { return };
        assert_eq!(Recorder::encoder_works(&ff, "libx264"), Ok(()));
        let why = Recorder::encoder_works(&ff, "h264_nothing").unwrap_err();
        assert!(why.contains("h264_nothing"), "names the encoder: {why}");
        // A program that cannot start, and one that writes nothing.
        assert!(run_with_reason(&mut std::process::Command::new("C:\\no\\such\\program.exe"), Duration::from_secs(5)).is_err());
        let mut quiet = hidden_command("cmd");
        quiet.args(["/c", "exit", "3"]);
        assert_eq!(run_with_reason(&mut quiet, Duration::from_secs(5)), Err("exit code 3".into()));
        let mut slow = hidden_command("ping");
        slow.args(["-n", "30", "127.0.0.1"]);
        let t0 = Instant::now();
        assert_eq!(run_with_reason(&mut slow, Duration::from_secs(1)), Err("no answer within 1 s".into()));
        assert!(t0.elapsed() < Duration::from_secs(10), "ended in time");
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
        assert_eq!((0..5).map(|_| r.may_restart(true, 15)).collect::<Vec<_>>(), vec![true, true, true, false, false]);
        assert!(!r.may_restart(false, 15), "not right after another one");
        // (The clock of a PC that has just started does not go back that far.)
        let Some(long_ago) = Instant::now().checked_sub(Duration::from_secs(301)) else { return };
        *r.restarts.lock().unwrap() = vec![(long_ago, true); 9];
        assert!(r.may_restart(true, 15));
        // After pauses: as often as they come.
        for ago in [200, 150, 100, 60, 20] {
            r.restarts.lock().unwrap().push((Instant::now() - Duration::from_secs(ago), false));
        }
        assert!(r.may_restart(false, 15) && !r.may_restart(false, 15) && r.may_restart(true, 15));
    }

    #[test]
    fn notices_a_capture_that_is_over() {
        let (t0, c0) = (Instant::now(), SystemTime::now());
        let at = |s: f64| (t0 + Duration::from_secs_f64(s), c0 + Duration::from_secs_f64(s));
        // When does it say something? `f`: time -> (chunk, window).
        type W = Option<(bool, bool, Option<(u32, u32)>)>;
        let said = |window: Option<isize>, size, f: &dyn Fn(f64) -> (Option<u64>, W)| {
            let mut w = CaptureWatch::new(window, size);
            (1..1200).map(|i| i as f64 * 0.5).find_map(|s| {
                let ((now, clock), (n, win)) = (at(s), f(s));
                w.judge(n, now, clock, win).map(|why| (s, why))
            })
        };
        let chunk = |s: f64| Some((s / 2.0) as u64);
        let full = Some((1920, 1080));
        // A monitor: fine, stalls from 30 s on, never begins.
        assert_eq!(said(None, None, &|s| (chunk(s), None)), None);
        assert_eq!(said(None, None, &|s| (chunk(s.min(30.0)), None)).map(|x| x.0), Some(42.5));
        assert_eq!(said(None, None, &|_| (None, None)).map(|x| x.0), Some(13.0));
        // A window that can be seen and never brings a picture (one that is hidden may).
        assert_eq!(said(Some(1), full, &|_| (None, Some((true, false, full)))).map(|x| x.0), Some(21.0));
        assert_eq!(said(Some(1), full, &|_| (None, Some((true, true, full)))), None);
        // A window may pause as long as it likes, be minimized or hidden.
        assert_eq!(said(Some(1), full, &|_| (Some(3), Some((true, false, full)))), None);
        assert_eq!(said(Some(1), full, &|s| (chunk(s), Some((true, s > 20.0, if s > 20.0 { Some((160, 28)) } else { full })))), None);
        // It is gone, or has another size for good.
        assert_eq!(said(Some(1), full, &|s| (chunk(s), Some((s < 10.0, false, full)))).map(|x| x.0), Some(18.5));
        assert_eq!(said(Some(1), full, &|s| (chunk(s), Some((true, false, if s < 10.0 { full } else { Some((1280, 720)) })))).map(|x| x.0), Some(13.0));
        // Two pixels lower as long as another program is in front (VALORANT), from then on, or now and then.
        for low in [1078, 1079, 1076] {
            assert_eq!(said(Some(1), full, &|s| (chunk(s), Some((true, false, Some((1920, if s < 10.0 { 1080 } else { low })))))), None);
            assert_eq!(said(Some(1), full, &|s| (chunk(s), Some((true, false, Some((1920, if s % 20.0 < 10.0 { 1080 } else { low })))))), None);
            // But it starts again if the recording itself started while it was lower: once it is in front for a while.
            let start = |s: f64| if s < 10.0 { None } else { full };
            assert_eq!(said(Some(1), Some((1920, low)), &|s| (chunk(s), Some((true, false, start(s))))), Some((13.0, NOT_YET_THAT_SIZE)));
            // Not once the buffer holds 30 s: that is worth more than those pixels (a log of a user: 2 minutes gone).
            let late = |s: f64| if s < 30.0 { None } else { full };
            assert_eq!(said(Some(1), Some((1920, low)), &|s| (chunk(s), Some((true, false, late(s))))), None);
            // From then on it is as settled: the size of the start now and then is fine as well.
            let both = |s: f64| if s < 30.0 { None } else if s % 20.0 < 10.0 { full } else { Some((1920, low)) };
            assert_eq!(said(Some(1), Some((1920, low)), &|s| (chunk(s), Some((true, false, both(s))))), None);
        }
        // Really another size: it starts again however long the buffer is.
        let big = |s: f64| if s < 60.0 { None } else { full };
        assert_eq!(said(Some(1), Some((1280, 720)), &|s| (chunk(s), Some((true, false, big(s))))), Some((63.0, NOT_YET_THAT_SIZE)));
        // In front for a moment only, hidden meanwhile, then for good with the size of the start: fine, from then on as above.
        let moment = |s: f64| if (4.0..6.0).contains(&s) { Some((1920, 1078)) } else if (6.0..9.0).contains(&s) { None } else if s < 40.0 { full } else { Some((1920, 1078)) };
        assert_eq!(said(Some(1), full, &|s| (chunk(s), Some((true, false, if s < 4.0 { None } else { moment(s) })))), None);
        assert_eq!(said(Some(1), full, &|s| (chunk(s), Some((true, s < 20.0, Some((1920, 1078)))))), Some((23.0, NOT_YET_THAT_SIZE)));
        // 1366 x 768 and 1360 x 768 are two sizes.
        assert!(display::resized((1366, 768), (1360, 768)) && !display::resized((2560, 1440), (2560, 1438)) && !display::resized((1280, 720), (1280, 718)));
        // Another size behind another program: only once it is in front with it.
        let behind = |s: f64| if s < 10.0 { full } else if s < 30.0 { None } else { Some((1280, 720)) };
        assert_eq!(said(Some(1), full, &|s| (chunk(s), Some((true, false, behind(s))))).map(|x| x.0), Some(33.0));
        let back = |s: f64| if !(10.0..30.0).contains(&s) { full } else { None };
        assert_eq!(said(Some(1), full, &|s| (chunk(s), Some((true, false, back(s))))), None);
        // Being dragged: not yet. (Every half second another size.)
        assert_eq!(said(Some(1), full, &|s| (chunk(s), Some((true, false, Some((800 + (s * 2.0) as u32, 600)))))), None);
        // For a moment only.
        assert_eq!(said(Some(1), full, &|s| (chunk(s), Some((true, false, if (10.0..11.0).contains(&s) { None } else { full })))), None);
        // Asleep: either of the clocks may show it.
        let mut w = CaptureWatch::new(None, None);
        let ((a, b), (c, d)) = (at(1.0), at(2.0));
        assert_eq!(w.judge(Some(1), a, b, None), None);
        assert_eq!(w.judge(Some(1), c, d + Duration::from_secs(3600), None), Some("the PC was asleep"));
        let mut w = CaptureWatch::new(None, None);
        assert_eq!((w.judge(Some(1), a, b, None), w.judge(Some(1), a + Duration::from_secs(20), b, None)), (None, Some("the PC was asleep")));
    }

    /// A clip is counted from before the thread that saves it starts: a stop right after waits for it.
    #[test]
    fn a_clip_counts_before_its_thread_starts() {
        let r = Recorder::new(Arc::new(Mutex::new(Config::default())), Arc::new(|_: &str, _: &str| {}));
        let saving = r.begin_save();
        let inner = Busy::new(&r.saving); // (save_clip counts it once more meanwhile)
        drop(inner);
        assert_eq!(r.saving.load(Ordering::SeqCst), 1);
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(saving);
        });
        let at = Instant::now();
        r.wait_saved(Duration::from_secs(10));
        assert!(at.elapsed() >= Duration::from_millis(250), "waited for it");
        assert_eq!(r.saving.load(Ordering::SeqCst), 0);
        t.join().unwrap();
    }

    #[test]
    fn names_are_taken_until_the_file_is_there() {
        let dir = std::env::temp_dir().join(format!("cliptool-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let taken = Mutex::new(HashSet::new());
        let a = Reserved::new(&taken, &dir, "Game_2026", "mp4");
        let b = Reserved::new(&taken, &dir, "Game_2026", "mp4");
        assert_eq!((a.0.file_name().unwrap(), b.0.file_name().unwrap()), ("Game_2026.mp4".as_ref(), "Game_2026_2.mp4".as_ref()));
        std::fs::write(&a.0, b"x").unwrap();
        drop(a);
        let c = Reserved::new(&taken, &dir, "Game_2026", "mp4");
        assert_eq!(c.0.file_name().unwrap(), "Game_2026_3.mp4");
        drop(b);
        assert_eq!(Reserved::new(&taken, &dir, "Game_2026", "mp4").0.file_name().unwrap(), "Game_2026_2.mp4");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pictures_of_the_capture() {
        // ffmpeg takes it (beyond its limit, no window could be recorded at all).
        if let Ok(ff) = find_ffmpeg("") {
            let try_rate = |rate: u32| {
                let source = format!("gfxcapture=hwnd=1:max_framerate={rate}");
                let o = hidden_command(&ff).args(["-hide_banner", "-v", "error", "-f", "lavfi", "-i", &source, "-frames:v", "1", "-f", "null", "-"]).output().unwrap();
                String::from_utf8_lossy(&o.stderr).into_owned()
            };
            let (good, bad) = (try_rate(CAPTURE_RATE), try_rate(1_000_000));
            assert!(!good.contains("out of range"), "{good}");
            assert!(bad.contains("out of range") || bad.contains("No such filter"), "{bad}");
        }
        let cfg = Config::default();
        let first = [frame_filter().to_string(), thin_out(60)];
        let a = Recorder::video_args(&cfg, "amf", "h264_amf", 50, Frames::D3d11, &first, None);
        let vf = &a[a.iter().position(|x| x == "-vf").unwrap() + 1];
        assert!(vf.starts_with("settb=") && vf.ends_with("floor(t*60)))+1,0)',hwdownload,format=bgra,format=nv12"), "{vf}");
        assert!(!Recorder::video_args(&cfg, "nvenc", "h264_nvenc", 50, Frames::D3d11, &[], None).contains(&"-vf".to_string()));
    }

    #[test]
    fn processor_encoders() {
        let cfg = Config::default();
        let a = |enc: &str, rate: u32| Recorder::video_args(&cfg, "cpu", enc, rate, Frames::Soft, &[], None).join(" ");
        assert!(a("libsvtav1", 400).contains("-maxrate 100M -bufsize 200M") && a("libsvtav1", 60).contains("-maxrate 60M"), "SVT-AV1 takes no more than 100");
        assert!(a("libx264", 400).contains("-maxrate 400M -bufsize 800M") && a("libx264", 400).contains("-sc_threshold 0"));
        assert!(a("libx265", 400).contains("scenecut=0"));
        assert!(Recorder::video_args(&cfg, "amf", "av1_amf", 50, Frames::D3d11, &[], None).join(" ").contains("-header_insertion_mode gop"));
        assert!(!Recorder::video_args(&cfg, "amf", "hevc_amf", 50, Frames::D3d11, &[], None).join(" ").contains("header_insertion"));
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
        let a = Recorder::stream_args("nvenc", Frames::D3d11, 2560, 1440, 60, 60, &st, None).join(" ");
        assert!(a.contains("hwdownload,format=bgra,scale=1920:1080:flags=bicubic") && a.contains("-b:v 6000k") && a.contains("-g 120"), "{a}");
        let a = Recorder::stream_args("amf", Frames::D3d11, 1920, 1080, 144, 144, &StreamTarget { fps: 60, ..st.clone() }, None).join(" ");
        assert!(a.starts_with(&format!("-vf {},hwdownload", thin_out(60))) && !a.contains("scale=") && a.contains("-r 60"), "{a}");
        let a = Recorder::stream_args("nvenc", Frames::Hdr, 3840, 2160, 60, 60, &st, None).join(" ");
        assert!(a.contains("libplacebo") && a.contains("scale=1920:1080"), "{a}");
        // A server of one's own: as much as the recording has, never more.
        let own = StreamTarget { fps: 240, height: 2160, bitrate_k: 500_000, ..st.clone() };
        let a = Recorder::stream_args("nvenc", Frames::D3d11, 3840, 2160, 240, 240, &own, None).join(" ");
        assert!(a.contains("-b:v 500000k -maxrate 500000k -bufsize 1000000k") && a.contains("-r 240") && a.contains("-g 480") && a.contains("-preset p1")
                && !a.contains("-vf"), "{a}");
        let a = Recorder::stream_args("nvenc", Frames::D3d11, 1920, 1080, 60, 60, &own, None).join(" ");
        assert!(a.contains("-r 60") && a.contains("-preset p4") && !a.contains("-vf"), "{a}");
        let a = Recorder::stream_args("nvenc", Frames::D3d11, 3840, 2160, 240, 240, &StreamTarget { fps: 144, height: 1440, ..own }, None).join(" ");
        assert!(a.starts_with(&format!("-vf {},hwdownload,format=bgra,scale=2560:1440", thin_out(144))) && a.contains("-r 144"), "{a}");
        // More pictures come than are sent (see CAPTURE_RATE): only those are scaled.
        let a = Recorder::stream_args("amf", Frames::D3d11, 1920, 1080, 60, 288, &st, None).join(" ");
        assert!(a.starts_with(&format!("-vf {},hwdownload", thin_out(60))) && !a.contains("fps="), "{a}");
        // Overlays need the frames in memory: after the GPU scaling.
        let a = Recorder::stream_args("nvenc", Frames::D3d11, 2560, 1440, 60, 60, &st, Some("drawtext=textfile=chat.txt")).join(" ");
        assert!(a.contains("-vf hwdownload,format=bgra,scale=1920:1080:flags=bicubic,drawtext=textfile=chat.txt"), "{a}");
        let a = Recorder::stream_args("amf", Frames::D3d11, 1920, 1080, 60, 60, &st, Some("drawtext=x")).join(" ");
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
        let none = Mutex::new(None);
        read_messages(input.as_bytes(), std::fs::File::create(&path).unwrap(), Some(url), &none);
        let out = std::fs::read_to_string(&path).unwrap();
        assert!(!out.contains("secretkey") && out.contains("[stream]") && out.contains("[key]") && out.contains("other line"), "{out}");
        // The times of the frames do not land there.
        assert_eq!(frame_time(b"frame:12   pts:208333  pts_time:0.208333\r\n"), Some(208_333));
        assert_eq!((frame_time(b"frame:x"), frame_time(b"f=1\n"), frame_time(b"[tee] pts:5")), (None, None, None));
        let times = "frame:0    pts:0       pts_time:0\nf=1\nother line\nframe:1    pts:16667   pts_time:0.016667\nf=1\n";
        read_messages(times.as_bytes(), std::fs::File::create(&path).unwrap(), None, &none);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "other line\n");
        let _ = std::fs::remove_file(&path);
    }

    /// These tests set environment variables: one at a time.
    static ENV: Mutex<()> = Mutex::new(());

    struct Env(Vec<(&'static str, Option<std::ffi::OsString>)>);

    impl Env {
        fn set(root: &Path) -> Env {
            let names = ["LOCALAPPDATA", "APPDATA", "CLIPTOOL_TEST_SOURCE", "CLIPTOOL_TEST_AUDIO", "CLIPTOOL_TEST_FREE"];
            let old = Env(names.iter().map(|n| (*n, std::env::var_os(n))).collect());
            std::env::set_var("LOCALAPPDATA", root.join("local"));
            std::env::set_var("APPDATA", root.join("roaming"));
            std::env::set_var("CLIPTOOL_TEST_SOURCE", "1");
            std::env::set_var("CLIPTOOL_TEST_AUDIO", "1");
            std::env::set_var("CLIPTOOL_TEST_FREE", (1u64 << 40).to_string()); // (sessions do not depend on the real drive)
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

    /// Chunks taken out of the buffer become a whole clip, although the recording starts again meanwhile and
    /// empties the buffer. A clip of a moment before the restart fails clearly instead of taking chunks of the
    /// new recording, which have the same numbers.
    #[test]
    fn clip_survives_a_restart() {
        let Ok(ff) = find_ffmpeg("") else { return };
        let _one = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("cliptool-restart-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let env = Env::set(&root);
        // (Disk first: what a stopped recording leaves is removed a moment later, the disk buffer with it.)
        for mode in ["disk", "ram"] {
            let cfg = Config {
                codec: "h264".into(), output_dir: root.join("clips").to_string_lossy().into_owned(), buffer_mode: mode.into(),
                fps: 30, buffer_seconds: 30, mic: true, game_audio: true, ffmpeg_path: ff.to_string_lossy().into_owned(),
                ..Config::default()
            };
            let rec = Recorder::new(Arc::new(Mutex::new(cfg)), Arc::new(|_: &str, _: &str| {}));
            rec.start();
            assert!(rec.running(), "{mode}: {}", Recorder::last_ffmpeg_error());
            std::thread::sleep(Duration::from_secs(7));
            let taken = rec.take_last(6, rec.mark()).unwrap();
            assert_eq!(taken.nums.len(), 3, "{mode}: {:?}", taken.nums);
            let before = rec.mark().unwrap();
            let last_file = Recorder::segments().last().map(|s| s.1.clone());
            rec.restart();
            assert!(rec.running() && rec.mark().is_none_or(|m| m.0 != before.0), "{mode}: a new recording");
            if mode == "disk" {
                assert!(last_file.is_some_and(|f| !f.exists()), "the old files are gone");
            }
            let out = root.join(format!("{mode}.mp4"));
            rec.write_chunks(&ff, &taken, &out).unwrap();
            let p = crate::exports::probe(&ff, &out).unwrap();
            assert!(p.duration >= 5.0 && p.duration <= 7.0, "{mode}: {} s", p.duration);
            // The new recording has chunks with the numbers of the old one by now.
            std::thread::sleep(Duration::from_secs(3));
            let e = rec.take_last(4, Some(before)).err().unwrap_or_default();
            assert!(e.contains(t("status_restarting")), "{mode}: {e}");
            assert!(rec.save_clip(Some(4), None).is_ok(), "{mode}: the new recording saves clips");
            // A restart while the clip waits for the chunk of the moment: the clip has what was there before.
            std::thread::sleep(Duration::from_secs(3));
            let mark = rec.mark();
            let other = rec.clone();
            let restart = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                other.restart();
            });
            let taken = rec.take_last(4, mark);
            restart.join().unwrap();
            let taken = taken.unwrap_or_else(|e| panic!("{mode}: {e}"));
            let out = root.join(format!("{mode}-during.mp4"));
            rec.write_chunks(&ff, &taken, &out).unwrap();
            assert!(crate::exports::probe(&ff, &out).unwrap().duration >= 1.5, "{mode}");
            rec.stop();
        }
        drop(env);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The whole recorder on the test source: memory buffer, clip, marker, session, replay; then
    /// the disk buffer the same way; all of it in H.264 and in AV1, and HEVC. No screen is captured.
    /// Skipped without ffmpeg.
    #[test]
    fn records_from_test_source() {
        let Ok(ff) = find_ffmpeg("") else { return };
        let _one = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("cliptool-rec-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let env = Env::set(&root);
        let clips = root.join("clips");
        for (mode, codec) in [("ram", "h264"), ("disk", "h264"), ("ram", "av1"), ("disk", "av1"), ("disk", "hevc")] {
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
            // (The processor as a way out records H.264 whatever the setting, see `recording_encoder`.)
            let codec = if rec.picked().as_deref() == Some("cpu") { "h264" } else { codec };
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
            // HEVC with the tag Apple's players want, in clips and sessions.
            let tag = |f: &Path| String::from_utf8_lossy(&hidden_command(&ff).arg("-hide_banner").arg("-i").arg(f).output().unwrap().stderr).contains("hvc1");
            assert_eq!(tag(&clip), codec == "hevc", "{mode} {codec}: tag of the clip");
            let tracks = crate::audio::channels(&rec.cfg()) / 2;
            assert!(p.duration >= 3.5 && p.duration <= 6.5 && p.audio_tracks == tracks, "{mode} clip: {} s, {} tracks", p.duration, p.audio_tracks);
            let marks = crate::library::markers(&crate::library::key(&clips, &clip));
            assert_eq!(marks.len(), 1, "{mode}: {marks:?}");
            assert!(crate::media::probe_duration(&ff, &replay).unwrap() >= 2.0, "{mode} replay");
            let sessions = saved_sessions.lock().unwrap().clone();
            assert_eq!(sessions.len(), 1, "{mode} session");
            let d = crate::media::probe_duration(&ff, &sessions[0]).unwrap();
            assert!(d >= 7.0 && d <= 16.0, "{mode} session {d} s");
            assert_eq!(tag(&sessions[0]), codec == "hevc", "{mode} {codec}: tag of the session");
            assert!(!crate::library::markers(&crate::library::key(&clips, &sessions[0])).is_empty(), "{mode} session marker");
            if mode == "ram" {
                assert!(!config::buffer_dir().exists() || Recorder::segments().is_empty(), "nothing on the disk");
            }
        }
        drop(env);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_session_leaves_room_for_its_mp4() {
        let reserve = buffer::DISK_RESERVE;
        assert!(session_has_room(reserve + 5, 5) && !session_has_room(reserve + 4, 5));
        assert_eq!(room_to_finish(10), 10 + (1 << 30));
        // Where a session stops, there is room to finish it.
        for written in [0, 1 << 20, 7 << 30, 60 << 30] {
            assert!(written + reserve >= room_to_finish(written));
        }
        // A session begins only with room for some of it.
        assert!(!session_has_room(reserve, SESSION_MIN) && session_has_room(reserve + SESSION_MIN, SESSION_MIN));
    }

    /// A session whose drive is nearly full ends while its MP4 can still be made, and the user hears why. Without room
    /// for the MP4, the raw file stays under a name of its own. And without room for some of it, no session begins.
    #[test]
    fn session_ends_before_its_drive_is_full() {
        let Ok(ff) = find_ffmpeg("") else { return };
        let _one = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("cliptool-session-room-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let env = Env::set(&root);
        let clips = root.join("clips");
        // (The processor encodes: a game on the graphics card must not hold up the chunks this waits for.)
        let cfg = Config {
            codec: "h264".into(), encoder: "cpu".into(), output_dir: clips.to_string_lossy().into_owned(), buffer_mode: "ram".into(),
            fps: 30, buffer_seconds: 30, mic: true, game_audio: true, ffmpeg_path: ff.to_string_lossy().into_owned(), ..Config::default()
        };
        let rec = Recorder::new(Arc::new(Mutex::new(cfg)), Arc::new(|_: &str, _: &str| {}));
        let events: Arc<Mutex<Vec<String>>> = Arc::default();
        let ev = events.clone();
        rec.set_events(Arc::new(move |e| ev.lock().unwrap().push(match e {
            RecEvent::SessionSaved(p) => format!("saved {}", p.display()),
            RecEvent::SessionEnded(why) => format!("ended {why}"),
            RecEvent::SessionRaw { path, need } => format!("raw {need} {}", path.display()),
            RecEvent::SessionFailed(e) => format!("failed {e}"),
            _ => "other".into(),
        })));
        let wait = |n: usize| {
            for _ in 0..160 {
                if events.lock().unwrap().len() >= n {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            std::mem::take(&mut *events.lock().unwrap())
        };
        let big = (1u64 << 40).to_string();
        std::env::set_var("CLIPTOOL_TEST_FREE", &big);
        rec.start();
        assert!(rec.running(), "{}", Recorder::last_ffmpeg_error());
        std::thread::sleep(Duration::from_millis(1500));
        // Room for the MP4 still, but no more for the session.
        rec.start_session().unwrap();
        std::thread::sleep(Duration::from_secs(5));
        std::env::set_var("CLIPTOOL_TEST_FREE", (buffer::DISK_RESERVE + 1000).to_string());
        let got = wait(2);
        assert!(got.len() == 2 && got[0] == format!("ended {}", t("session_no_room")) && got[1].starts_with("saved "), "{got:?}");
        assert!(rec.session_info().is_none() && rec.running(), "the session is over, the recording goes on");
        let mp4 = PathBuf::from(got[1].strip_prefix("saved ").unwrap());
        assert!(crate::media::probe_duration(&ff, &mp4).unwrap() >= 2.0, "{}", mp4.display());
        // Not even room for the MP4: the raw file stays, where one sees it, and plays.
        std::env::set_var("CLIPTOOL_TEST_FREE", &big);
        rec.start_session().unwrap();
        std::thread::sleep(Duration::from_secs(4));
        std::env::set_var("CLIPTOOL_TEST_FREE", "0");
        let got = wait(2);
        assert!(got.len() == 2 && got[0].starts_with("ended ") && got[1].starts_with("raw "), "{got:?}");
        let mut words = got[1].splitn(3, ' ').skip(1);
        let (need, raw) = (words.next().unwrap().parse::<u64>().unwrap(), PathBuf::from(words.next().unwrap()));
        let name = raw.file_name().unwrap().to_string_lossy().into_owned();
        assert!(raw.exists() && !name.starts_with('.') && name.ends_with("_Session.ts"), "{name}");
        assert_eq!(need, room_to_finish(raw.metadata().unwrap().len()));
        assert!(crate::media::probe_duration(&ff, &raw).unwrap() >= 1.0, "it plays");
        let hidden = std::fs::read_dir(&clips).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with('.') && n.ends_with(".ts")).collect::<Vec<_>>();
        assert!(hidden.is_empty(), "{hidden:?}");
        // Without room for some of it, no session begins.
        std::env::set_var("CLIPTOOL_TEST_FREE", buffer::DISK_RESERVE.to_string());
        assert!(rec.start_session().is_err() && rec.session_info().is_none());
        rec.stop();
        drop(env);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// At the start, the raw file of a session without room for its MP4 stays, where one sees it: the user hears of it
    /// once, and it is not tried again.
    #[test]
    fn unfinished_session_without_room_stays() {
        let _one = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("cliptool-session-recover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let env = Env::set(&root);
        let dir = root.join("clips");
        std::fs::create_dir_all(&dir).unwrap();
        let ts = dir.join(format!(".Game_2026-12-06_10-00-00{SESSION}1.ts"));
        std::fs::write(&ts, vec![0u8; 200_000]).unwrap();
        let cfg = Config { output_dir: dir.to_string_lossy().into_owned(), ..Config::default() };
        let rec = Recorder::new(Arc::new(Mutex::new(cfg)), Arc::new(|_: &str, _: &str| {}));
        let events: Arc<Mutex<Vec<(PathBuf, u64)>>> = Arc::default();
        let ev = events.clone();
        rec.set_events(Arc::new(move |e| if let RecEvent::SessionRaw { path, need } = e { ev.lock().unwrap().push((path, need)) }));
        std::env::set_var("CLIPTOOL_TEST_FREE", (1u64 << 30).to_string());
        let later = SystemTime::now() + Duration::from_secs(60);
        rec.recover_sessions(&dir, later);
        let kept = dir.join("Game_2026-12-06_10-00-00_Session.ts");
        assert_eq!(*events.lock().unwrap(), [(kept.clone(), room_to_finish(200_000))]);
        assert!(kept.exists() && !ts.exists());
        rec.recover_sessions(&dir, later);
        assert_eq!(events.lock().unwrap().len(), 1, "once");
        // Room for it alone, but not beside the MP4 of another session being made right now: it stays as well.
        let ts2 = dir.join(format!(".Other_2026-12-06_11-00-00{SESSION}1.ts"));
        std::fs::write(&ts2, vec![0u8; 200_000]).unwrap();
        std::env::set_var("CLIPTOOL_TEST_FREE", (room_to_finish(200_000) + 100_000).to_string());
        let other = Pending::count(150_000).0;
        rec.recover_sessions(&dir, later);
        drop(other);
        assert!(dir.join("Other_2026-12-06_11-00-00_Session.ts").exists() && !ts2.exists());
        assert_eq!(events.lock().unwrap().len(), 2);
        drop(env);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The end of a session that was cut while ffmpeg wrote a packet of sound: only its ADTS header made it. The MP4 is
    /// made all the same (it was not: "Input packet too small"). Skipped without ffmpeg.
    #[test]
    fn session_with_a_cut_sound_packet() {
        let Ok(ff) = find_ffmpeg("") else { return };
        let _one = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("cliptool-session-cut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let env = Env::set(&root);
        let dir = root.join("clips");
        std::fs::create_dir_all(&dir).unwrap();
        let ts = dir.join(format!(".Game_2026-12-09_10-00-00{SESSION}1.ts"));
        let made = hidden_command(&ff)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=2"])
            .args(["-f", "lavfi", "-i", "sine=d=2:sample_rate=48000", "-c:v", "libx264", "-b:v", "2M", "-c:a", "aac"])
            .args(["-mpegts_start_pid", "256", "-f", "mpegts"])
            .arg(&ts)
            .status()
            .unwrap();
        assert!(made.success());
        // One TS packet more, on the PID of the sound (256 + 1): a PES with an ADTS header and nothing after it.
        let pts: u64 = 90_000 * 3;
        let mut pes: Vec<u8> = vec![0, 0, 1, 0xC0, 0, 15, 0x80, 0x80, 5];
        pes.extend([
            0x21 | ((pts >> 29) & 0x0E) as u8,
            (pts >> 22) as u8,
            0x01 | ((pts >> 14) & 0xFE) as u8,
            (pts >> 7) as u8,
            0x01 | ((pts << 1) & 0xFE) as u8,
        ]);
        pes.extend([0xFF, 0xF1, 0x4C, 0x40, 0x00, 0xFF, 0xFC]); // (AAC LC, 48 kHz, mono, a frame of 7 bytes)
        let stuffing = 188 - 5 - pes.len();
        let mut packet: Vec<u8> = vec![0x47, 0x41, 0x01, 0x3F, stuffing as u8, 0x00];
        packet.extend(vec![0xFFu8; stuffing - 1]);
        packet.extend(pes);
        assert_eq!(packet.len(), 188);
        let mut data = std::fs::read(&ts).unwrap();
        assert!(data.len() as u64 >= SESSION_EMPTY);
        data.extend(packet);
        std::fs::write(&ts, data).unwrap();
        let cfg = Config {
            output_dir: dir.to_string_lossy().into_owned(), ffmpeg_path: ff.to_string_lossy().into_owned(), ..Config::default()
        };
        let rec = Recorder::new(Arc::new(Mutex::new(cfg)), Arc::new(|_: &str, _: &str| {}));
        let saved: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
        let s = saved.clone();
        rec.set_events(Arc::new(move |e| if let RecEvent::SessionSaved(p) = e { s.lock().unwrap().push(p) }));
        std::env::set_var("CLIPTOOL_TEST_FREE", (1u64 << 40).to_string());
        rec.recover_sessions(&dir, SystemTime::now() + Duration::from_secs(60));
        std::env::remove_var("CLIPTOOL_TEST_FREE");
        let saved = saved.lock().unwrap().clone();
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(saved.len(), 1, "{names:?}");
        assert!(crate::media::probe_duration(&ff, &saved[0]).unwrap() >= 1.5);
        assert!(!ts.exists(), "{names:?}");
        drop(env);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A clip folder that is not there yet: the free space of the drive it will be on.
    #[test]
    fn free_space_of_a_folder_still_to_come() {
        let _one = ENV.lock().unwrap_or_else(|e| e.into_inner());
        std::env::remove_var("CLIPTOOL_TEST_FREE");
        let missing = std::env::temp_dir().join(format!("cliptool-not-there-{}", std::process::id())).join("deeper");
        assert!(!missing.exists() && free_on(&missing).is_some_and(|free| free > 0));
    }
}

//! Performance data while a game is recorded: frame rate and frame times, CPU and GPU load, video
//! memory and GPU temperature. Sampled every 500 ms in the background; what the replay buffer
//! covers is kept, so a clip can show a graph of its own time range.
//!
//! The frame rate of a recorded game window comes from the recording itself: it knows when the game
//! drew a new picture (`FrameFeed`). Only where a whole monitor is recorded, DXGI Desktop Duplication
//! tells when the image on it changed (it takes the driver's memory and a second capture; the image
//! itself is never mapped, copied or stored).

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use windows::core::{w, Interface, PCWSTR};
use windows::Wdk::Graphics::Direct3D::{
    D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo, D3DKMT_ADAPTER_PERFDATA, D3DKMT_CLOSEADAPTER,
    D3DKMT_OPENADAPTERFROMLUID, D3DKMT_QUERYADAPTERINFO, KMTQAITYPE_ADAPTERPERFDATA,
};
use windows::Win32::Foundation::{CloseHandle, E_FAIL, FILETIME, HANDLE, HMODULE};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_FLAG, D3D11_SDK_VERSION};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_NOT_FOUND, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    QueryPerformanceFrequency, PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W,
    PDH_FMT_DOUBLE, PDH_MORE_DATA,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, GetProcessTimes, GetSystemTimes, OpenProcess, SetThreadPriority, PROCESS_QUERY_LIMITED_INFORMATION,
    THREAD_PRIORITY_ABOVE_NORMAL,
};

const INTERVAL: Duration = Duration::from_millis(500);
/// Samples per second, and how much longer than the buffer they are kept.
const PER_SECOND: usize = 2;
const SPARE_SECONDS: usize = 30;
/// Wait slice for a new screen image, so stop() reacts quickly.
const ACQUIRE_TIMEOUT_MS: u32 = 100;
/// A longer pause between two screen updates is an idle screen, not a slow frame.
const MAX_FRAME_MS: f32 = 2000.0;
/// Back-off for re-creating the desktop duplication (doubles while it keeps failing). Each attempt creates a D3D11
/// device: when duplication is refused for good (another program holds it, protected content, the output is gone),
/// that happens only once a minute.
const RETRY_MIN: Duration = Duration::from_millis(250);
const RETRY_MAX: Duration = Duration::from_secs(60);
/// Pause after the duplication ended with another error than a lost access.
const RETRY_ERROR: Duration = Duration::from_secs(3);
/// A duplication that worked this long was a success: the back-off starts over.
const DUPLICATION_STABLE: Duration = Duration::from_secs(10);
/// Wildcard counters only know the instances that existed when they were added.
const PDH_REFRESH: Duration = Duration::from_secs(10);
const PROCESS_RETRY: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Serialize)]
pub struct Sample {
    /// New pictures per second of the game window (or the recorded monitor) in this interval: 0 when
    /// nothing changed, None when it was not measured the whole interval.
    pub fps: Option<f32>,
    /// Average and worst time between two screen updates in this interval, milliseconds.
    /// None when there was no update. Pauses over 2 s count for fps but not as frame times.
    pub frametime_ms: Option<f32>,
    pub frametime_max_ms: Option<f32>,
    /// Whole CPU load in % (0..100) and the game's share of all logical CPUs (if a pid is given).
    pub cpu: f32,
    pub game_cpu: Option<f32>,
    /// GPU 3D engine load in %: the busiest 3D engine of all GPUs, and the game's part of it.
    pub gpu: Option<f32>,
    pub game_gpu: Option<f32>,
    /// Dedicated video memory in use (MB): the GPU using the most, and the game's own.
    pub vram_mb: Option<f32>,
    pub game_vram_mb: Option<f32>,
    /// GPU temperature (°C).
    pub gpu_temp: Option<f32>,
    /// Every frame time of the interval (ms), for the 1 % low in `summary`. Not serialized.
    #[serde(skip)]
    pub frames_ms: Arc<[f32]>,
}

/// Key figures over a range of samples.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Summary {
    /// Average of the samples' fps (static screen intervals count as 0).
    pub avg_fps: Option<f32>,
    /// Average frame time of the slowest 1 % of all frames, as fps.
    pub one_percent_low_fps: Option<f32>,
    pub worst_frametime_ms: Option<f32>,
    pub avg_cpu: Option<f32>,
    pub avg_game_cpu: Option<f32>,
    pub avg_gpu: Option<f32>,
    pub avg_game_gpu: Option<f32>,
    pub max_vram_mb: Option<f32>,
    pub max_gpu_temp: Option<f32>,
}

pub struct PerfSampler {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl PerfSampler {
    /// Starts background threads sampling every 500 ms, and optionally the game process `game_pid`.
    /// `output`: count the frames of this DXGI output (outputs of all adapters counted in order, so
    /// the outputs of adapter 0 have the same numbers as in display.rs); None: they come from `feed`.
    /// `seconds`: how long samples are kept. Never fails: parts that do not work give None.
    pub fn start(output: Option<u32>, game_pid: Option<u32>, seconds: u32) -> PerfSampler {
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            keep: AtomicUsize::new(0),
            samples: Mutex::new(VecDeque::new()),
            frames: Mutex::new(FrameWindow::default()),
        });
        shared.keep_seconds(seconds);
        let mut threads = Vec::new();
        let s = shared.clone();
        match std::thread::Builder::new().name("perf-sampler".into()).spawn(move || sampler_thread(game_pid, &s)) {
            Ok(t) => threads.push(t),
            Err(e) => log::warn!("perf: sampler thread not started: {e}"),
        }
        // Without the sampler nobody would take the counted frames.
        if let (Some(index), false) = (output, threads.is_empty()) {
            let s = shared.clone();
            match std::thread::Builder::new().name("perf-frames".into()).spawn(move || duplication_thread(index, &s)) {
                Ok(t) => threads.push(t),
                Err(e) => log::warn!("perf: frame thread not started: {e}"),
            }
        }
        PerfSampler { shared, threads }
    }

    /// Samples taken at or after `from` (each with its wall-clock time), oldest first.
    /// A sample's time is the end of the 500 ms interval it describes.
    pub fn since(&self, from: SystemTime) -> Vec<(SystemTime, Sample)> {
        let samples = self.shared.samples.lock().unwrap_or_else(|e| e.into_inner());
        samples.iter().filter(|(t, _)| *t >= from).cloned().collect()
    }

    /// Stops sampling and joins the threads (Drop does the same).
    pub fn stop(self) {
        drop(self);
    }

    /// Where the recording tells its frames.
    pub fn feed(&self) -> FrameFeed {
        FrameFeed { shared: self.shared.clone(), last: None }
    }

    pub fn keep_seconds(&self, seconds: u32) {
        self.shared.keep_seconds(seconds);
    }
}

/// The frames of the recorded window, as the recording sees them.
pub struct FrameFeed {
    shared: Arc<Shared>,
    /// Time of the frame before (µs).
    last: Option<i64>,
}

impl FrameFeed {
    /// A new picture, at `at` µs of the recording.
    pub fn frame(&mut self, at: i64) {
        let Some(last) = self.last.replace(at) else {
            self.shared.set_counting(true);
            return;
        };
        if at <= last {
            return;
        }
        let ms = (at - last) as f32 / 1000.0;
        let mut w = self.shared.window();
        w.frames += 1;
        if ms <= MAX_FRAME_MS {
            w.times.push(ms);
        }
    }
}

impl Drop for FrameFeed {
    fn drop(&mut self) {
        if self.last.is_some() {
            self.shared.set_counting(false);
        }
    }
}

impl Drop for PerfSampler {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        for t in &self.threads {
            t.thread().unpark();
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// avg fps, 1 % low fps, worst frame time, avg cpu, avg gpu, max gpu temp over samples.
pub fn summary(samples: &[Sample]) -> Summary {
    let mut frames: Vec<f32> = samples.iter().flat_map(|s| s.frames_ms.iter().copied()).collect();
    Summary {
        avg_fps: mean(samples.iter().filter_map(|s| s.fps)),
        one_percent_low_fps: low_fps(&mut frames),
        worst_frametime_ms: max(samples.iter().filter_map(|s| s.frametime_max_ms)),
        avg_cpu: mean(samples.iter().map(|s| s.cpu)),
        avg_game_cpu: mean(samples.iter().filter_map(|s| s.game_cpu)),
        avg_gpu: mean(samples.iter().filter_map(|s| s.gpu)),
        avg_game_gpu: mean(samples.iter().filter_map(|s| s.game_gpu)),
        max_vram_mb: max(samples.iter().filter_map(|s| s.vram_mb)),
        max_gpu_temp: max(samples.iter().filter_map(|s| s.gpu_temp)),
    }
}

fn mean(values: impl Iterator<Item = f32>) -> Option<f32> {
    let (sum, n) = values.fold((0.0f64, 0u32), |(s, n), v| (s + v as f64, n + 1));
    (n > 0).then(|| (sum / n as f64) as f32)
}

fn max(values: impl Iterator<Item = f32>) -> Option<f32> {
    values.reduce(f32::max)
}

/// "1 % low": average of the slowest 1 % of the frame times (at least one frame), as fps.
/// Reorders `frames`.
fn low_fps(frames: &mut [f32]) -> Option<f32> {
    if frames.is_empty() {
        return None;
    }
    let k = frames.len().div_ceil(100);
    // The k largest frame times end up in front.
    frames.select_nth_unstable_by(k - 1, |a, b| b.total_cmp(a));
    let avg = mean(frames[..k].iter().copied())?;
    (avg > 0.0).then(|| 1000.0 / avg)
}

/// fps, average and worst frame time of one interval: `frames` screen updates in `secs` seconds
/// with frame times `times` (ms).
fn interval_stats(frames: u32, secs: f64, times: &[f32]) -> (f32, Option<f32>, Option<f32>) {
    let fps = if secs > 0.0 { (frames as f64 / secs) as f32 } else { 0.0 };
    (fps, mean(times.iter().copied()), max(times.iter().copied()))
}

/// Turns desktop duplication frame infos into frame times.
struct FrameClock {
    /// QPC ticks per second.
    freq: i64,
    /// LastPresentTime of the previous screen update.
    last: Option<i64>,
}

impl FrameClock {
    fn new(freq: i64) -> FrameClock {
        FrameClock { freq: freq.max(1), last: None }
    }

    /// One acquired frame with its LastPresentTime (QPC) and AccumulatedFrames. Returns the number
    /// of new screen updates and pushes their frame times (ms) to `out`; the time since the previous
    /// update is split evenly over the accumulated frames. The first update only sets the start.
    fn frame(&mut self, present: i64, accumulated: u32, out: &mut Vec<f32>) -> u32 {
        // Only the mouse pointer changed.
        if present == 0 || accumulated == 0 {
            return 0;
        }
        let Some(last) = self.last else {
            self.last = Some(present);
            return 0;
        };
        if present <= last {
            return 0;
        }
        self.last = Some(present);
        let each = ((present - last) as f64 * 1000.0 / self.freq as f64 / accumulated as f64) as f32;
        if each <= MAX_FRAME_MS {
            out.extend(std::iter::repeat(each).take(accumulated as usize));
        }
        accumulated
    }
}

/// Screen updates since the last sample, filled by the duplication thread.
#[derive(Default)]
struct FrameWindow {
    /// Frames are being counted.
    active: bool,
    /// It started or stopped during the current interval.
    changed: bool,
    frames: u32,
    times: Vec<f32>,
}

struct Shared {
    stop: AtomicBool,
    /// How many samples are kept.
    keep: AtomicUsize,
    samples: Mutex<VecDeque<(SystemTime, Sample)>>,
    frames: Mutex<FrameWindow>,
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Sleeps until `end` or stop; false when stopped.
    fn sleep_until(&self, end: Instant) -> bool {
        loop {
            if self.stopped() {
                return false;
            }
            let now = Instant::now();
            if now >= end {
                return true;
            }
            std::thread::park_timeout(end - now);
        }
    }

    fn window(&self) -> std::sync::MutexGuard<'_, FrameWindow> {
        self.frames.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn keep_seconds(&self, seconds: u32) {
        self.keep.store((seconds as usize + SPARE_SECONDS) * PER_SECOND, Ordering::SeqCst);
    }

    fn set_counting(&self, active: bool) {
        let mut w = self.window();
        w.active = active;
        w.changed = true;
    }

    /// Takes the screen updates of the interval that just ended. None if duplication did not
    /// run the whole interval.
    fn take_frames(&self) -> Option<(u32, Vec<f32>)> {
        let mut w = self.window();
        let ok = w.active && !w.changed;
        w.changed = false;
        let frames = std::mem::take(&mut w.frames);
        let times = std::mem::take(&mut w.times);
        ok.then_some((frames, times))
    }

    fn push(&self, sample: Sample) {
        let mut samples = self.samples.lock().unwrap_or_else(|e| e.into_inner());
        let keep = self.keep.load(Ordering::SeqCst);
        while samples.len() >= keep.max(1) {
            samples.pop_front();
        }
        samples.push_back((SystemTime::now(), sample));
    }
}

/// The threads do little work, but should keep their pace while a game loads every core.
fn raise_priority() {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

fn qpc_frequency() -> i64 {
    let mut f = 0i64;
    unsafe {
        let _ = QueryPerformanceFrequency(&mut f);
    }
    f
}

/// Desktop duplication of output `index` (counted over all adapters), with a D3D11 device on
/// the output's own adapter.
unsafe fn duplicate(index: u32) -> windows::core::Result<(ID3D11Device, IDXGIOutputDuplication)> {
    let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
    let mut n = 0;
    let mut a = 0;
    while let Ok(adapter) = factory.EnumAdapters1(a) {
        let mut o = 0;
        while let Ok(output) = adapter.EnumOutputs(o) {
            if n == index {
                let mut device = None;
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_FLAG(0),
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    None,
                )?;
                let device: ID3D11Device = device.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
                let dup = output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?;
                return Ok((device, dup));
            }
            n += 1;
            o += 1;
        }
        a += 1;
    }
    Err(DXGI_ERROR_NOT_FOUND.into())
}

/// Counts screen updates of one output until stop. Re-creates the duplication when it is lost
/// (mode change, UAC prompt, fullscreen switch).
fn duplication_thread(index: u32, shared: &Shared) {
    raise_priority();
    let freq = qpc_frequency();
    let mut retry = Duration::ZERO;
    let mut last_error = None;
    while !shared.stopped() {
        if !retry.is_zero() && !shared.sleep_until(Instant::now() + retry) {
            break;
        }
        let (_device, dup) = match unsafe { duplicate(index) } {
            Ok(d) => d,
            Err(e) => {
                if last_error != Some(e.code()) {
                    log::warn!("perf: desktop duplication of output {index} failed: {e}");
                    last_error = Some(e.code());
                }
                retry = next_retry(retry, None);
                continue;
            }
        };
        last_error = None;
        shared.set_counting(true);
        let started = Instant::now();
        let lost = watch(&dup, &mut FrameClock::new(freq), shared);
        shared.set_counting(false);
        retry = next_retry(retry, Some((started.elapsed(), lost)));
    }
}

/// Pause before the next attempt to duplicate the output, after a pause of `prev` before this one. `worked`: how
/// long the duplication ran and whether it ended by a lost access (a mode change, a UAC prompt: re-created soon);
/// None if it could not be created. One that ends right after it was created (access lost again and again) counts
/// as a failure: the pause keeps doubling, up to RETRY_MAX. (A sampler for another output has a thread of its own,
/// which starts from the beginning.)
fn next_retry(prev: Duration, worked: Option<(Duration, bool)>) -> Duration {
    let first = match worked {
        Some((_, false)) => RETRY_ERROR,
        _ => RETRY_MIN,
    };
    match worked {
        Some((ran, _)) if ran >= DUPLICATION_STABLE => first,
        _ => (prev * 2).clamp(first, RETRY_MAX),
    }
}

/// Acquires and at once releases every new screen image. True if access was lost (re-create
/// right away), false on stop or another error.
fn watch(dup: &IDXGIOutputDuplication, clock: &mut FrameClock, shared: &Shared) -> bool {
    let mut times = Vec::new();
    while !shared.stopped() {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        match unsafe { dup.AcquireNextFrame(ACQUIRE_TIMEOUT_MS, &mut info, &mut resource) } {
            Ok(()) => {
                // The image itself is never looked at.
                drop(resource);
                let released = unsafe { dup.ReleaseFrame() };
                let n = clock.frame(info.LastPresentTime, info.AccumulatedFrames, &mut times);
                if n > 0 {
                    let mut w = shared.window();
                    w.frames += n;
                    w.times.append(&mut times);
                }
                if let Err(e) = released {
                    return e.code() == DXGI_ERROR_ACCESS_LOST;
                }
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
            Err(e) => {
                if e.code() != DXGI_ERROR_ACCESS_LOST {
                    log::warn!("perf: AcquireNextFrame failed: {e}");
                }
                return e.code() == DXGI_ERROR_ACCESS_LOST;
            }
        }
    }
    false
}

fn filetime(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

/// CPU time summed over all logical CPUs (100 ns units).
#[derive(Clone, Copy, Debug)]
struct CpuTimes {
    idle: u64,
    /// Kernel + user time (kernel time includes idle time).
    total: u64,
}

fn cpu_times() -> Option<CpuTimes> {
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetSystemTimes(Some(&mut idle as *mut _), Some(&mut kernel as *mut _), Some(&mut user as *mut _)).ok()? };
    Some(CpuTimes { idle: filetime(idle), total: filetime(kernel) + filetime(user) })
}

/// Whole CPU load in % between two readings.
fn cpu_load(prev: CpuTimes, now: CpuTimes) -> Option<f32> {
    let total = now.total.checked_sub(prev.total).filter(|t| *t > 0)?;
    let idle = now.idle.saturating_sub(prev.idle).min(total);
    Some(((total - idle) as f64 * 100.0 / total as f64) as f32)
}

/// A process's share in % of all logical CPUs: its CPU time over the time of all CPUs together
/// (that is wall time * number of logical CPUs).
fn cpu_share(process: u64, total: u64) -> Option<f32> {
    (total > 0).then(|| ((process as f64 * 100.0 / total as f64) as f32).min(100.0))
}

/// Handle of the game process.
struct Process(HANDLE);

impl Process {
    fn open(pid: u32) -> Option<Process> {
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok().map(Process)
    }

    /// Kernel + user time used so far (100 ns units), None once it has exited.
    fn cpu_time(&self) -> Option<u64> {
        let (mut created, mut exited, mut kernel, mut user) =
            (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        unsafe { GetProcessTimes(self.0, &mut created, &mut exited, &mut kernel, &mut user).ok()? };
        (filetime(exited) == 0).then(|| filetime(kernel) + filetime(user))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Engine part of a GPU Engine instance name:
/// "pid_1234_luid_0x0_0xC2B4_phys_0_eng_0_engtype_3D" -> "luid_0x0_0xC2B4_phys_0_eng_0".
fn engine_key(name: &str) -> &str {
    let start = name.find("luid_").unwrap_or(0);
    let end = name.rfind("_engtype").filter(|e| *e >= start).unwrap_or(name.len());
    &name[start..end]
}

fn of_pid(name: &str, pid: u32) -> bool {
    name.strip_prefix("pid_").and_then(|r| r.strip_prefix(pid.to_string().as_str())).is_some_and(|r| r.starts_with('_'))
}

/// Load in % of the busiest engine: the instances of one engine (one per process) add up.
/// With `pid`, only that process's instances count.
fn engine_load(items: &[(String, f64)], pid: Option<u32>) -> f32 {
    let mut engines: HashMap<&str, f64> = HashMap::new();
    for (name, value) in items {
        if pid.is_some_and(|p| !of_pid(name, p)) {
            continue;
        }
        *engines.entry(engine_key(name)).or_default() += value.max(0.0);
    }
    engines.values().copied().fold(0.0, f64::max).min(100.0) as f32
}

const MB: f64 = 1024.0 * 1024.0;

/// PDH query for GPU load and video memory.
struct GpuQuery {
    query: isize,
    engines: Option<isize>,
    adapter_memory: Option<isize>,
    process_memory: Option<isize>,
}

struct GpuValues {
    gpu: Option<f32>,
    game_gpu: Option<f32>,
    vram_mb: Option<f32>,
    game_vram_mb: Option<f32>,
}

impl GpuQuery {
    /// Opens the query and collects once, so the next read has a rate.
    fn open(with_processes: bool) -> Option<GpuQuery> {
        unsafe {
            let mut query = 0isize;
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let add = |path: PCWSTR| {
                let mut counter = 0isize;
                (PdhAddEnglishCounterW(query, path, 0, &mut counter) == 0).then_some(counter)
            };
            let q = GpuQuery {
                query,
                engines: add(w!("\\GPU Engine(*engtype_3D)\\Utilization Percentage")),
                adapter_memory: add(w!("\\GPU Adapter Memory(*)\\Dedicated Usage")),
                process_memory: if with_processes { add(w!("\\GPU Process Memory(*)\\Dedicated Usage")) } else { None },
            };
            if q.engines.is_none() && q.adapter_memory.is_none() {
                return None;
            }
            PdhCollectQueryData(query);
            Some(q)
        }
    }

    fn read(&self, pid: Option<u32>) -> GpuValues {
        let collected = unsafe { PdhCollectQueryData(self.query) } == 0;
        let array = |c: Option<isize>| if collected { c.and_then(|c| unsafe { counter_array(c) }) } else { None };
        let engines = array(self.engines);
        let adapters = array(self.adapter_memory);
        let processes = array(self.process_memory);
        GpuValues {
            gpu: engines.as_ref().map(|e| engine_load(e, None)),
            game_gpu: pid.and(engines.as_ref()).map(|e| engine_load(e, pid)),
            vram_mb: adapters.map(|a| (a.iter().map(|(_, v)| *v).fold(0.0, f64::max) / MB) as f32),
            game_vram_mb: pid.and_then(|p| {
                let sum: f64 = processes?.iter().filter(|(n, _)| of_pid(n, p)).map(|(_, v)| *v).sum();
                Some((sum / MB) as f32)
            }),
        }
    }
}

impl Drop for GpuQuery {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

/// Current values of a wildcard counter as (instance name, value).
unsafe fn counter_array(counter: isize) -> Option<Vec<(String, f64)>> {
    let (mut size, mut count) = (0u32, 0u32);
    let r = PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, None);
    if r == 0 {
        return Some(Vec::new());
    }
    if r != PDH_MORE_DATA {
        return None;
    }
    // u64 for the alignment of the items; the names follow them in the same buffer.
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
    if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) != 0 {
        return None;
    }
    let items = std::slice::from_raw_parts(items, count as usize);
    Some(
        items
            .iter()
            .filter(|i| i.FmtValue.CStatus == PDH_CSTATUS_VALID_DATA || i.FmtValue.CStatus == PDH_CSTATUS_NEW_DATA)
            .map(|i| (i.szName.to_string().unwrap_or_default(), i.FmtValue.Anonymous.doubleValue))
            .collect(),
    )
}

/// Temperature of the first graphics card, as Windows' own task manager reads it. (Not through the
/// card maker's library: NVIDIA's takes 20 MB, which stay for ever.)
struct GpuTemp(u32);

impl GpuTemp {
    fn open() -> Option<GpuTemp> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            let luid = factory.EnumAdapters1(0).ok()?.GetDesc1().ok()?.AdapterLuid;
            let mut o = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: luid, hAdapter: 0 };
            if D3DKMTOpenAdapterFromLuid(&mut o).is_err() || o.hAdapter == 0 {
                return None;
            }
            let t = GpuTemp(o.hAdapter);
            t.read().is_some().then_some(t)
        }
    }

    /// °C
    fn read(&self) -> Option<f32> {
        let mut data = D3DKMT_ADAPTER_PERFDATA::default();
        let mut q = D3DKMT_QUERYADAPTERINFO {
            hAdapter: self.0,
            Type: KMTQAITYPE_ADAPTERPERFDATA,
            pPrivateDriverData: &mut data as *mut _ as *mut c_void,
            PrivateDriverDataSize: std::mem::size_of::<D3DKMT_ADAPTER_PERFDATA>() as u32,
        };
        // In tenths of a degree; 0 if the card does not tell.
        let ok = unsafe { D3DKMTQueryAdapterInfo(&mut q) }.is_ok();
        (ok && data.Temperature > 0 && data.Temperature < 2000).then(|| data.Temperature as f32 / 10.0)
    }
}

impl Drop for GpuTemp {
    fn drop(&mut self) {
        unsafe {
            let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: self.0 });
        }
    }
}

/// Takes one sample every 500 ms until stop.
fn sampler_thread(pid: Option<u32>, shared: &Shared) {
    raise_priority();
    // The first use of PDH in a process takes about 0.5 s; later queries open in ~1 ms.
    let mut process = pid.and_then(Process::open);
    let mut process_tried = Instant::now();
    let mut gpu = GpuQuery::open(pid.is_some());
    let mut gpu_opened = Instant::now();
    let temp = GpuTemp::open();
    if gpu.is_none() {
        log::info!("perf: GPU performance counters not available");
    }
    if temp.is_none() {
        log::info!("perf: no GPU temperature");
    }

    let mut cpu_prev = cpu_times();
    let mut game_prev = process.as_ref().and_then(Process::cpu_time);
    let mut last = Instant::now();
    let mut next = last + INTERVAL;
    while shared.sleep_until(next) {
        let now = Instant::now();
        next = (next + INTERVAL).max(now + INTERVAL / 2);
        let secs = (now - last).as_secs_f64();
        last = now;

        let (fps, frametime_ms, frametime_max_ms, frames_ms) = match shared.take_frames() {
            Some((frames, times)) => {
                let (fps, avg, max) = interval_stats(frames, secs, &times);
                (Some(fps), avg, max, times)
            }
            None => (None, None, None, Vec::new()),
        };

        let cpu_now = cpu_times();
        let cpu_total = cpu_prev.zip(cpu_now).and_then(|(a, b)| b.total.checked_sub(a.total));
        let cpu = cpu_prev.zip(cpu_now).and_then(|(a, b)| cpu_load(a, b)).unwrap_or(0.0);
        cpu_prev = cpu_now;

        if pid.is_some() && process.is_none() && process_tried.elapsed() >= PROCESS_RETRY {
            process = pid.and_then(Process::open);
            process_tried = Instant::now();
        }
        let game_now = process.as_ref().and_then(Process::cpu_time);
        let game_cpu = match (game_prev, game_now, cpu_total) {
            (Some(a), Some(b), Some(total)) => cpu_share(b.saturating_sub(a), total),
            _ => None,
        };
        game_prev = game_now;
        // The game has exited: no game values from now on.
        let game_pid = if process.is_some() && game_now.is_none() { None } else { pid };

        let values = gpu.as_ref().map(|g| g.read(game_pid));
        if gpu_opened.elapsed() >= PDH_REFRESH {
            // A fresh query picks up processes and GPUs that appeared since.
            if let Some(fresh) = GpuQuery::open(pid.is_some()) {
                gpu = Some(fresh);
            }
            gpu_opened = Instant::now();
        }

        shared.push(Sample {
            fps,
            frametime_ms,
            frametime_max_ms,
            cpu,
            game_cpu,
            gpu: values.as_ref().and_then(|v| v.gpu),
            game_gpu: values.as_ref().and_then(|v| v.game_gpu),
            vram_mb: values.as_ref().and_then(|v| v.vram_mb),
            game_vram_mb: values.as_ref().and_then(|v| v.game_vram_mb),
            gpu_temp: temp.as_ref().and_then(GpuTemp::read),
            frames_ms: frames_ms.into(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FREQ: i64 = 10_000_000;

    fn sample(fps: Option<f32>, frames: &[f32]) -> Sample {
        Sample {
            fps,
            frametime_ms: mean(frames.iter().copied()),
            frametime_max_ms: max(frames.iter().copied()),
            cpu: 50.0,
            game_cpu: Some(10.0),
            gpu: Some(80.0),
            game_gpu: None,
            vram_mb: Some(4000.0),
            game_vram_mb: None,
            gpu_temp: Some(60.0),
            frames_ms: frames.into(),
        }
    }

    #[test]
    fn first_frame_only_sets_the_start() {
        let mut clock = FrameClock::new(FREQ);
        let mut out = Vec::new();
        assert_eq!(clock.frame(1_000_000, 1, &mut out), 0);
        assert!(out.is_empty());
        // 60 Hz: 166_667 ticks apart.
        assert_eq!(clock.frame(1_166_667, 1, &mut out), 1);
        assert_eq!(clock.frame(1_333_334, 1, &mut out), 1);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|t| (t - 16.6667).abs() < 0.001), "{out:?}");
    }

    #[test]
    fn accumulated_frames_split_the_interval() {
        let mut clock = FrameClock::new(FREQ);
        let mut out = Vec::new();
        clock.frame(5_000_000, 1, &mut out);
        // 3 updates within 30 ms: 10 ms each.
        assert_eq!(clock.frame(5_300_000, 3, &mut out), 3);
        assert_eq!(out, vec![10.0, 10.0, 10.0]);
    }

    #[test]
    fn pointer_updates_and_old_times_are_ignored() {
        let mut clock = FrameClock::new(FREQ);
        let mut out = Vec::new();
        clock.frame(5_000_000, 1, &mut out);
        assert_eq!(clock.frame(0, 0, &mut out), 0);
        assert_eq!(clock.frame(5_000_000, 1, &mut out), 0);
        assert_eq!(clock.frame(4_000_000, 1, &mut out), 0);
        assert!(out.is_empty());
        assert_eq!(clock.frame(5_100_000, 1, &mut out), 1);
        assert_eq!(out, vec![10.0]);
    }

    #[test]
    fn long_pause_counts_as_frame_but_not_as_frame_time() {
        let mut clock = FrameClock::new(FREQ);
        let mut out = Vec::new();
        clock.frame(0x1_0000_0000, 1, &mut out);
        // 5 s of static screen.
        assert_eq!(clock.frame(0x1_0000_0000 + 5 * FREQ, 1, &mut out), 1);
        assert!(out.is_empty());
        // A 1.5 s hitch is still a frame time.
        assert_eq!(clock.frame(0x1_0000_0000 + 5 * FREQ + 15_000_000, 1, &mut out), 1);
        assert_eq!(out, vec![1500.0]);
    }

    #[test]
    fn duplication_backs_off_while_it_keeps_failing() {
        let ms = Duration::from_millis;
        // Refused again and again: 0.25 s, 0.5 s, 1 s ... up to a minute, then once a minute.
        let mut retry = Duration::ZERO;
        let mut pauses = Vec::new();
        for _ in 0..12 {
            retry = next_retry(retry, None);
            pauses.push(retry.as_millis());
        }
        assert_eq!(pauses, [250, 500, 1000, 2000, 4000, 8000, 16000, 32000, 60000, 60000, 60000, 60000]);
        // A duplication that worked a while starts over: soon after a lost access, a few seconds after another error.
        assert_eq!(next_retry(RETRY_MAX, Some((Duration::from_secs(600), true))), RETRY_MIN);
        assert_eq!(next_retry(RETRY_MAX, Some((DUPLICATION_STABLE, false))), RETRY_ERROR);
        // One lost right after it was created is no success.
        assert_eq!(next_retry(ms(250), Some((ms(50), true))), ms(500));
        assert_eq!(next_retry(ms(250), Some((ms(50), false))), RETRY_ERROR);
        assert_eq!(next_retry(Duration::from_secs(40), Some((ms(50), true))), RETRY_MAX);
    }

    #[test]
    fn interval_math() {
        let times = vec![16.0, 17.0, 18.0, 16.0, 33.0];
        let (fps, avg, max) = interval_stats(30, 0.5, &times);
        assert_eq!(fps, 60.0);
        assert_eq!(avg, Some(20.0));
        assert_eq!(max, Some(33.0));
        assert_eq!(interval_stats(0, 0.5, &[]), (0.0, None, None));
        assert_eq!(interval_stats(5, 0.0, &[]).0, 0.0);
    }

    #[test]
    fn one_percent_low() {
        assert_eq!(low_fps(&mut []), None);
        // 99 frames at 10 ms, 1 at 50 ms: the slowest 1 % is that one frame.
        let mut f: Vec<f32> = std::iter::repeat(10.0).take(99).chain([50.0]).collect();
        assert_eq!(low_fps(&mut f), Some(20.0));
        // 250 frames: the slowest 3 (ceil of 2.5) average 40 ms.
        let mut f: Vec<f32> = [30.0, 50.0, 40.0].into_iter().chain(std::iter::repeat(5.0).take(247)).collect();
        assert_eq!(low_fps(&mut f), Some(25.0));
        // Fewer than 100 frames: the slowest frame.
        assert_eq!(low_fps(&mut [8.0, 12.5, 10.0]), Some(80.0));
    }

    #[test]
    fn cpu_math() {
        let a = CpuTimes { idle: 1000, total: 4000 };
        let b = CpuTimes { idle: 1750, total: 5000 };
        assert_eq!(cpu_load(a, b), Some(25.0));
        assert_eq!(cpu_load(b, a), None);
        assert_eq!(cpu_load(a, a), None);
        // 1 of 8 CPUs busy for the whole interval = 12.5 %.
        assert_eq!(cpu_share(1000, 8000), Some(12.5));
        assert_eq!(cpu_share(9000, 8000), Some(100.0));
        assert_eq!(cpu_share(10, 0), None);
    }

    #[test]
    fn gpu_engine_math() {
        let items: Vec<(String, f64)> = [
            ("pid_100_luid_0x00000000_0x0000C2B4_phys_0_eng_0_engtype_3D", 30.0),
            ("pid_1004_luid_0x00000000_0x0000C2B4_phys_0_eng_0_engtype_3D", 25.0),
            ("pid_100_luid_0x00000000_0x0000AAAA_phys_0_eng_0_engtype_3D", 70.0),
            ("pid_7_luid_0x00000000_0x0000C2B4_phys_0_eng_0_engtype_3D", 20.0),
        ]
        .into_iter()
        .map(|(n, v)| (n.to_string(), v))
        .collect();
        assert_eq!(engine_key(&items[0].0), "luid_0x00000000_0x0000C2B4_phys_0_eng_0");
        // Engine C2B4: 30 + 25 + 20 = 75, engine AAAA: 70.
        assert_eq!(engine_load(&items, None), 75.0);
        // pid 100 (not 1004): 30 on C2B4, 70 on AAAA.
        assert_eq!(engine_load(&items, Some(100)), 70.0);
        assert_eq!(engine_load(&items, Some(1004)), 25.0);
        assert_eq!(engine_load(&items, Some(5)), 0.0);
        assert_eq!(engine_load(&[], None), 0.0);
        let full: Vec<(String, f64)> = vec![("pid_1_luid_x_eng_0_engtype_3D".into(), 70.0), ("pid_2_luid_x_eng_0_engtype_3D".into(), 60.0)];
        assert_eq!(engine_load(&full, None), 100.0);
        assert!(of_pid("pid_100_luid", 100) && !of_pid("pid_1004_luid", 100) && !of_pid("pid_10_luid", 100));
    }

    #[test]
    fn summary_math() {
        let samples = vec![
            sample(Some(60.0), &[16.0; 30]),
            sample(None, &[]),
            sample(Some(30.0), &[33.0; 15]),
            sample(Some(0.0), &[]),
        ];
        let s = summary(&samples);
        assert_eq!(s.avg_fps, Some(30.0));
        assert_eq!(s.worst_frametime_ms, Some(33.0));
        // 45 frames: the slowest one is 33 ms.
        assert_eq!(s.one_percent_low_fps, Some(1000.0 / 33.0));
        assert_eq!(s.avg_cpu, Some(50.0));
        assert_eq!(s.avg_gpu, Some(80.0));
        assert_eq!(s.avg_game_gpu, None);
        assert_eq!(s.max_gpu_temp, Some(60.0));
        let empty = summary(&[]);
        assert_eq!((empty.avg_fps, empty.avg_cpu, empty.one_percent_low_fps), (None, None, None));
    }

    #[test]
    fn perf_sampler_live() {
        let _turn = crate::util::audio_test_turn();
        let started = SystemTime::now();
        let sampler = PerfSampler::start(Some(0), Some(std::process::id()), 60);
        // Keep this process a bit busy so its CPU share is not 0.
        let until = Instant::now() + Duration::from_secs(3);
        let mut x = 0u64;
        while Instant::now() < until {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
            if x % 1_000_000 == 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let samples = sampler.since(started);
        for (t, s) in &samples {
            let ms = t.duration_since(started).unwrap_or_default().as_millis();
            println!(
                "+{ms} ms: fps {:?} ft {:?}/{:?} cpu {:.1} game_cpu {:?} gpu {:?} game_gpu {:?} vram {:?} game_vram {:?} temp {:?} frames {}",
                s.fps, s.frametime_ms, s.frametime_max_ms, s.cpu, s.game_cpu, s.gpu, s.game_gpu, s.vram_mb,
                s.game_vram_mb, s.gpu_temp, s.frames_ms.len()
            );
        }
        let all: Vec<Sample> = samples.iter().map(|(_, s)| s.clone()).collect();
        println!("summary: {:?}", summary(&all));
        // The first sample comes after ~1 s (PDH start-up), then one every 500 ms.
        assert!(samples.len() >= 3, "only {} samples", samples.len());
        assert!(samples.windows(2).all(|w| w[0].0 <= w[1].0));
        assert!(all.iter().all(|s| (0.0..=100.0).contains(&s.cpu)));
        assert!(all.iter().all(|s| s.game_cpu.is_some_and(|c| (0.0..=100.0).contains(&c))));
        // This PC has an NVIDIA GPU with performance counters. (Windows leaves single readings out
        // while the PC is busy, as with the other tests running.)
        let gpu: Vec<f32> = all.iter().filter_map(|s| s.gpu).collect();
        assert!(gpu.len() * 2 >= all.len() && gpu.iter().all(|g| (0.0..=100.0).contains(g)), "{gpu:?} of {}", all.len());
        assert!(all.iter().any(|s| s.fps.is_some()), "desktop duplication gave no fps");
        assert!(sampler.since(SystemTime::now() + Duration::from_secs(60)).is_empty());

        let t = Instant::now();
        sampler.stop();
        let took = t.elapsed();
        println!("stop took {took:?}");
        assert!(took < Duration::from_secs(2));
    }
}

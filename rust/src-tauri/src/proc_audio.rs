// Per-process audio capture via WASAPI process loopback (Windows 10 2004+).
// Captures what one process and its child processes render, as 48 kHz stereo f32.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::core::{IUnknown, IUnknown_Vtbl, Interface, GUID, HRESULT, PCWSTR, PROPVARIANT};
use windows::Win32::Foundation::{CloseHandle, E_NOINTERFACE, E_POINTER, HANDLE, S_OK, WAIT_FAILED, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Vtbl, IAudioCaptureClient, IAudioClient, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX,
    WAVE_FORMAT_PCM, DEVINTERFACE_AUDIO_CAPTURE,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, IAgileObject, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
// WAVE_FORMAT_IEEE_FLOAT lives in Win32_Media_Multimedia; avoid the extra feature.
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const VT_BLOB: u16 = 65;
// 200 ms shared buffer (in 100 ns units).
const BUFFER_DURATION_HNS: i64 = 2_000_000;
// Wait slice in the capture loop, so stop() reacts quickly.
const WAIT_SLICE_MS: u32 = 100;
const ACTIVATE_TIMEOUT_MS: u32 = 5_000;
const START_TIMEOUT: Duration = Duration::from_secs(10);

/// True if this Windows supports process loopback capture (build >= 19041).
#[allow(dead_code)]
pub fn supported() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| windows_build().map(|b| b >= 19041).unwrap_or(false))
}

pub(crate) fn windows_build() -> Option<u32> {
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
        .ok()?;
    let build: String = key.get_value("CurrentBuildNumber").ok()?;
    build.trim().parse().ok()
}

/// PROPVARIANT layout with a VT_BLOB payload (vt + 3 reserved u16, then BLOB at offset 8).
#[repr(C)]
struct BlobPropVariant {
    vt: u16,
    reserved1: u16,
    reserved2: u16,
    reserved3: u16,
    cb_size: u32,
    blob_data: *mut u8,
}

const _: () = assert!(std::mem::size_of::<BlobPropVariant>() == std::mem::size_of::<PROPVARIANT>());
const _: () = assert!(std::mem::align_of::<BlobPropVariant>() == std::mem::align_of::<PROPVARIANT>());
const _: () = assert!(std::mem::offset_of!(BlobPropVariant, cb_size) == 8);

/// Owned Win32 event handle.
struct Event(HANDLE);

// Event handles can be used from any thread.
unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Event {
    fn new() -> Result<Event, String> {
        // Auto-reset, initially not signaled.
        unsafe { CreateEventW(None, false, false, None) }
            .map(Event)
            .map_err(|e| format!("CreateEvent failed: {e}"))
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Completion handler for ActivateAudioInterfaceAsync: signals an event when activation is done.
/// Hand-written COM object (IUnknown + IAgileObject + IActivateAudioInterfaceCompletionHandler),
/// because the `#[implement]` macro of windows 0.58 needs windows-core as a direct dependency.
/// Agile and thread-safe: COM may call it from any thread.
#[repr(C)]
struct ActivateHandler {
    vtbl: *const IActivateAudioInterfaceCompletionHandler_Vtbl,
    refs: AtomicU32,
    done: Arc<Event>,
    /// If given: the activation's result code, read when it completes (for callers that do not keep the operation).
    result: Option<Arc<AtomicI32>>,
}

static HANDLER_VTBL: IActivateAudioInterfaceCompletionHandler_Vtbl = IActivateAudioInterfaceCompletionHandler_Vtbl {
    base__: IUnknown_Vtbl {
        QueryInterface: handler_query_interface,
        AddRef: handler_add_ref,
        Release: handler_release,
    },
    ActivateCompleted: handler_activate_completed,
};

impl ActivateHandler {
    fn create(done: Arc<Event>, result: Option<Arc<AtomicI32>>) -> IActivateAudioInterfaceCompletionHandler {
        let obj = Box::new(ActivateHandler { vtbl: &HANDLER_VTBL, refs: AtomicU32::new(1), done, result });
        // from_raw takes over the initial reference.
        unsafe { IActivateAudioInterfaceCompletionHandler::from_raw(Box::into_raw(obj) as *mut c_void) }
    }
}

unsafe extern "system" fn handler_query_interface(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if iid.is_null() {
        *out = std::ptr::null_mut();
        return E_POINTER;
    }
    let iid = *iid;
    if iid == IUnknown::IID || iid == IAgileObject::IID || iid == IActivateAudioInterfaceCompletionHandler::IID {
        handler_add_ref(this);
        *out = this;
        S_OK
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn handler_add_ref(this: *mut c_void) -> u32 {
    let obj = &*(this as *const ActivateHandler);
    obj.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn handler_release(this: *mut c_void) -> u32 {
    let obj = this as *mut ActivateHandler;
    let left = (*obj).refs.fetch_sub(1, Ordering::Release) - 1;
    if left == 0 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(obj));
    }
    left
}

unsafe extern "system" fn handler_activate_completed(this: *mut c_void, op: *mut c_void) -> HRESULT {
    let obj = &*(this as *const ActivateHandler);
    if let Some(slot) = &obj.result {
        let code = match IActivateAudioInterfaceAsyncOperation::from_raw_borrowed(&op) {
            Some(op) => {
                let mut hr = HRESULT(0);
                let mut unknown: Option<IUnknown> = None; // (released at once: only the result is wanted)
                match op.GetActivateResult(&mut hr, &mut unknown) {
                    Ok(()) => hr.0,
                    Err(e) => e.code().0,
                }
            }
            None => E_POINTER.0,
        };
        slot.store(code, Ordering::SeqCst);
    }
    let _ = SetEvent(obj.done.0);
    S_OK
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SampleFormat {
    F32,
    I16,
}

/// Capture state created on the capture thread.
struct Stream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    event: Event,
    format: SampleFormat,
}

pub struct ProcessCapture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

#[allow(dead_code)]
impl ProcessCapture {
    /// Start capturing what process `pid` and its child processes play. Frames are 48 kHz stereo f32,
    /// handed to `on_frames` from a capture thread (owned by ProcessCapture) as they arrive.
    /// Errors (as German-free English strings) if activation or initialization fails.
    pub fn start(pid: u32, on_frames: Box<dyn FnMut(&[[f32; 2]]) + Send>) -> Result<ProcessCapture, String> {
        if !supported() {
            return Err("process loopback capture needs Windows 10 build 19041 or newer".into());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel::<Result<(), String>>(1);
        let thread_stop = stop.clone();
        let thread = std::thread::Builder::new()
            .name(format!("proc-audio-{pid}"))
            .spawn(move || capture_thread(pid, on_frames, thread_stop, tx))
            .map_err(|e| format!("failed to spawn capture thread: {e}"))?;

        match rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(())) => Ok(ProcessCapture { stop, thread: Some(thread) }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Leave the thread detached; it exits on its own once setup returns.
                stop.store(true, Ordering::SeqCst);
                Err("timed out starting process audio capture".into())
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = thread.join();
                Err("process audio capture thread exited during startup".into())
            }
        }
    }

    /// False once the capture stopped by itself (an error: the audio service restarted, say).
    pub fn alive(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Stop capturing and join the thread. Also happens on Drop.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for ProcessCapture {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn capture_thread(
    pid: u32,
    mut on_frames: Box<dyn FnMut(&[[f32; 2]]) + Send>,
    stop: Arc<AtomicBool>,
    ready: mpsc::SyncSender<Result<(), String>>,
) {
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if com.is_err() {
        let _ = ready.send(Err(format!("CoInitializeEx failed: {}", windows::core::Error::from(com))));
        return;
    }
    crate::audio::audio_thread_priority();
    // Scope so every COM object is released before CoUninitialize.
    {
        match open_stream(pid) {
            Ok(stream) => {
                if ready.send(Ok(())).is_ok() && !stop.load(Ordering::SeqCst) {
                    run_stream(&stream, &mut *on_frames, &stop);
                }
                unsafe {
                    let _ = stream.client.Stop();
                }
            }
            Err(e) => {
                let _ = ready.send(Err(e));
            }
        }
    }
    unsafe { CoUninitialize() };
}

fn wave_format(format: SampleFormat) -> WAVEFORMATEX {
    let (tag, bits) = match format {
        SampleFormat::F32 => (WAVE_FORMAT_IEEE_FLOAT, 32u16),
        SampleFormat::I16 => (WAVE_FORMAT_PCM as u16, 16u16),
    };
    let block_align = CHANNELS * bits / 8;
    WAVEFORMATEX {
        wFormatTag: tag,
        nChannels: CHANNELS,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * block_align as u32,
        nBlockAlign: block_align,
        wBitsPerSample: bits,
        cbSize: 0,
    }
}

/// What ActivateAudioInterfaceAsync reads. On the heap: should Windows still read it after the wait timed out,
/// it is still there.
struct Activation {
    params: AUDIOCLIENT_ACTIVATION_PARAMS,
    prop: BlobPropVariant,
}

fn activate_client(pid: u32) -> Result<IAudioClient, String> {
    let done = Arc::new(Event::new()?);
    let handler = ActivateHandler::create(done.clone(), None);
    let act = Box::into_raw(Box::new(Activation {
        params: AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                },
            },
        },
        prop: BlobPropVariant {
            vt: VT_BLOB,
            reserved1: 0,
            reserved2: 0,
            reserved3: 0,
            cb_size: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
            blob_data: std::ptr::null_mut(),
        },
    }));
    let started = unsafe {
        (*act).prop.blob_data = std::ptr::addr_of_mut!((*act).params) as *mut u8;
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(std::ptr::addr_of!((*act).prop) as *const PROPVARIANT),
            &handler,
        )
    };
    let op = match started {
        Ok(op) => op,
        Err(e) => {
            drop(unsafe { Box::from_raw(act) });
            return Err(format!("ActivateAudioInterfaceAsync failed: {e}"));
        }
    };

    let waited = unsafe { WaitForSingleObject(done.0, ACTIVATE_TIMEOUT_MS) };
    if waited != WAIT_OBJECT_0 {
        // Windows may still be at it and read the parameters: they stay (a few bytes, and only then).
        return Err("audio interface activation timed out".into());
    }
    // Done: Windows reads them no more.
    drop(unsafe { Box::from_raw(act) });

    let mut hr = HRESULT(0);
    let mut unknown: Option<IUnknown> = None;
    unsafe { op.GetActivateResult(&mut hr, &mut unknown) }.map_err(|e| format!("GetActivateResult failed: {e}"))?;
    hr.ok().map_err(|e| format!("audio interface activation failed: {e}"))?;
    let unknown = unknown.ok_or("audio interface activation returned no interface")?;
    unknown.cast::<IAudioClient>().map_err(|e| format!("activated object is not an IAudioClient: {e}"))
}

/// "{2EEF81BE-…}": the default microphone, as ActivateAudioInterfaceAsync takes it.
fn default_mic_id() -> String {
    let g = DEVINTERFACE_AUDIO_CAPTURE;
    let d = g.data4;
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1, g.data2, g.data3, d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]
    )
}

/// Opens the default microphone with ActivateAudioInterfaceAsync and does not wait for it. Called on the
/// thread with the windows, this is what makes Windows ask the user whether ClipTool may use the
/// microphone (Store version, while its switch is still "Prompt"; Windows cannot show the question for a
/// background thread). `then` runs on a thread of its own with the result once Windows is done (S_OK:
/// allowed, E_ACCESSDENIED: not), or with ERROR_TIMEOUT after `wait`. The microphone itself is not used.
pub fn ask_for_mic(wait: Duration, then: impl FnOnce(HRESULT) + Send + 'static) -> Result<(), String> {
    let done = Arc::new(Event::new()?);
    let result = Arc::new(AtomicI32::new(0));
    let handler = ActivateHandler::create(done.clone(), Some(result.clone()));
    let id: Vec<u16> = default_mic_id().encode_utf16().chain(Some(0)).collect();
    // (The operation runs on without this reference, like in Microsoft's WASAPI samples.)
    let _op = unsafe { ActivateAudioInterfaceAsync(PCWSTR(id.as_ptr()), &IAudioClient::IID, None, &handler) }
        .map_err(|e| format!("ActivateAudioInterfaceAsync failed: {e}"))?;
    std::thread::Builder::new()
        .name("mic question".into())
        .spawn(move || {
            let ms = wait.as_millis().min(u32::MAX as u128 - 1) as u32;
            let hr = if unsafe { WaitForSingleObject(done.0, ms) } == WAIT_OBJECT_0 {
                HRESULT(result.load(Ordering::SeqCst))
            } else {
                HRESULT(0x8007_05B4_u32 as i32) // ERROR_TIMEOUT
            };
            then(hr);
        })
        .map(|_| ())
        .map_err(|e| format!("could not start a thread: {e}"))
}

fn open_stream(pid: u32) -> Result<Stream, String> {
    let flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM;
    let mut last_err = String::new();
    // A client can be initialized only once, so activate a fresh one per format attempt.
    for format in [SampleFormat::F32, SampleFormat::I16] {
        let client = activate_client(pid)?;
        let wfx = wave_format(format);
        match unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER_DURATION_HNS, 0, &wfx, None) } {
            Ok(()) => {
                let event = Event::new()?;
                unsafe { client.SetEventHandle(event.0) }.map_err(|e| format!("SetEventHandle failed: {e}"))?;
                let capture: IAudioCaptureClient =
                    unsafe { client.GetService() }.map_err(|e| format!("GetService(IAudioCaptureClient) failed: {e}"))?;
                unsafe { client.Start() }.map_err(|e| format!("IAudioClient::Start failed: {e}"))?;
                if format != SampleFormat::F32 {
                    log::info!("process audio capture for pid {pid}: using 16-bit PCM");
                }
                return Ok(Stream { client, capture, event, format });
            }
            Err(e) => {
                log::warn!("process audio capture for pid {pid}: Initialize({format:?}) failed: {e}");
                last_err = format!("IAudioClient::Initialize failed: {e}");
            }
        }
    }
    Err(last_err)
}

fn run_stream(stream: &Stream, on_frames: &mut dyn FnMut(&[[f32; 2]]), stop: &AtomicBool) {
    let mut frames_buf: Vec<[f32; 2]> = Vec::with_capacity(SAMPLE_RATE as usize / 10);
    while !stop.load(Ordering::SeqCst) {
        let waited = unsafe { WaitForSingleObject(stream.event.0, WAIT_SLICE_MS) };
        if waited == WAIT_FAILED {
            log::warn!("process audio capture: wait failed, stopping");
            return;
        }
        // Drain every packet that is ready (also after a timeout, to be safe).
        loop {
            let packet = match unsafe { stream.capture.GetNextPacketSize() } {
                Ok(n) => n,
                Err(e) => {
                    log::warn!("process audio capture: GetNextPacketSize failed, stopping: {e}");
                    return;
                }
            };
            if packet == 0 {
                break;
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut count: u32 = 0;
            let mut flags: u32 = 0;
            if let Err(e) = unsafe { stream.capture.GetBuffer(&mut data, &mut count, &mut flags, None, None) } {
                log::warn!("process audio capture: GetBuffer failed, stopping: {e}");
                return;
            }
            frames_buf.clear();
            let n = count as usize;
            if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                frames_buf.resize(n, [0.0, 0.0]);
            } else {
                match stream.format {
                    SampleFormat::F32 => {
                        // Buffer is aligned for the format; f32 stereo interleaved.
                        let s = unsafe { std::slice::from_raw_parts(data as *const f32, n * 2) };
                        frames_buf.extend(s.chunks_exact(2).map(|c| [c[0], c[1]]));
                    }
                    SampleFormat::I16 => {
                        let s = unsafe { std::slice::from_raw_parts(data as *const i16, n * 2) };
                        frames_buf.extend(s.chunks_exact(2).map(|c| [c[0] as f32 / 32768.0, c[1] as f32 / 32768.0]));
                    }
                }
            }
            if let Err(e) = unsafe { stream.capture.ReleaseBuffer(count) } {
                log::warn!("process audio capture: ReleaseBuffer failed, stopping: {e}");
                return;
            }
            if !frames_buf.is_empty() {
                on_frames(&frames_buf);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use std::sync::Mutex;
    use std::time::Instant;

    #[test]
    fn default_microphone_id() {
        assert_eq!(default_mic_id(), "{2EEF81BE-33FA-4800-9670-1CD474972C3F}");
    }

    /// Outside a package Windows asks nothing: the answer comes at once (allowed, or no microphone there).
    #[test]
    fn asking_for_the_microphone_answers() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let (tx, rx) = mpsc::channel();
        ask_for_mic(Duration::from_secs(10), move |hr| {
            let _ = tx.send(hr);
        })
        .unwrap();
        let hr = rx.recv_timeout(Duration::from_secs(15)).expect("no answer");
        // Opened, no microphone, or not allowed on this PC: all are answers. Only no answer is wrong.
        const E_NOTFOUND: i32 = 0x8007_0490_u32 as i32;
        const AUDCLNT_E_DEVICE_INVALIDATED: i32 = 0x8889_0004_u32 as i32;
        const E_ACCESSDENIED: i32 = 0x8007_0005_u32 as i32;
        assert!(
            hr.is_ok() || [E_NOTFOUND, AUDCLNT_E_DEVICE_INVALIDATED, E_ACCESSDENIED].contains(&hr.0),
            "{hr:?}"
        );
    }

    /// A capture whose thread ended (an error stopped it) is not alive any more; one that runs is.
    #[test]
    fn a_capture_knows_whether_it_runs() {
        let ended = ProcessCapture { stop: Arc::default(), thread: Some(std::thread::spawn(|| {})) };
        let t = Instant::now();
        while ended.alive() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!ended.alive());
        assert!(!ProcessCapture { stop: Arc::default(), thread: None }.alive());
        if supported() {
            let _turn = crate::util::audio_test_turn();
            let cap = ProcessCapture::start(std::process::id(), Box::new(|_: &[[f32; 2]]| {})).expect("start capture");
            assert!(cap.alive());
            cap.stop();
        }
    }

    /// Kills the child process when dropped.
    struct Kill(Child);

    impl Drop for Kill {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    type Sink = Arc<Mutex<Vec<[f32; 2]>>>;

    fn start_capture(pid: u32) -> (ProcessCapture, Sink) {
        let sink: Sink = Arc::new(Mutex::new(Vec::new()));
        let s = sink.clone();
        let cap = ProcessCapture::start(
            pid,
            Box::new(move |frames: &[[f32; 2]]| {
                if let Ok(mut v) = s.lock() {
                    v.extend_from_slice(frames);
                }
            }),
        )
        .expect("start capture");
        (cap, sink)
    }

    fn mono(frames: &[[f32; 2]]) -> Vec<f32> {
        frames.iter().map(|f| (f[0] + f[1]) * 0.5).collect()
    }

    fn rms(x: &[f32]) -> f64 {
        if x.is_empty() {
            return 0.0;
        }
        (x.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>() / x.len() as f64).sqrt()
    }

    /// Normalized Goertzel power at `freq`.
    fn goertzel(x: &[f32], freq: f64) -> f64 {
        let w = 2.0 * std::f64::consts::PI * freq / SAMPLE_RATE as f64;
        let coeff = 2.0 * w.cos();
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        for &v in x {
            let s0 = v as f64 + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        let p = s1 * s1 + s2 * s2 - coeff * s1 * s2;
        p / (x.len().max(1) as f64).powi(2)
    }

    /// Frequency estimate from zero crossings over the non-silent part.
    fn zero_cross_freq(x: &[f32]) -> f64 {
        let start = x.iter().position(|v| v.abs() > 1e-4).unwrap_or(x.len());
        let end = x.iter().rposition(|v| v.abs() > 1e-4).map(|i| i + 1).unwrap_or(start);
        let seg = &x[start..end.max(start)];
        if seg.len() < 2 {
            return 0.0;
        }
        let crossings = seg.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
        crossings as f64 / 2.0 / (seg.len() as f64 / SAMPLE_RATE as f64)
    }

    fn ffplay_path() -> Option<std::path::PathBuf> {
        let ffmpeg = crate::util::find_ffmpeg("").ok()?;
        let p = ffmpeg.parent()?.join("ffplay.exe");
        p.is_file().then_some(p)
    }

    fn spawn_tone(ffplay: &std::path::Path, seconds: u32) -> Kill {
        let child = Command::new(ffplay)
            .args(["-nodisp", "-autoexit", "-loglevel", "quiet", "-f", "lavfi", "-i"])
            .arg(format!("sine=frequency=440:duration={seconds}"))
            .args(["-volume", "8"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn ffplay");
        Kill(child)
    }

    fn collect_for(dur: Duration) {
        let t = Instant::now();
        while t.elapsed() < dur {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn proc_audio_captures_only_target_process() {
        let _turn = crate::util::audio_test_turn();
        if !supported() {
            eprintln!("proc_audio: process loopback not supported, skipping");
            return;
        }
        let Some(ffplay) = ffplay_path() else {
            eprintln!("proc_audio: ffplay not found, skipping");
            return;
        };

        // Part 1: capture the tone from ffplay itself.
        {
            let tone = spawn_tone(&ffplay, 4);
            std::thread::sleep(Duration::from_millis(500));
            let (cap, sink) = start_capture(tone.0.id());
            collect_for(Duration::from_secs(2));
            cap.stop();
            drop(tone);

            let frames = sink.lock().unwrap().clone();
            let x = mono(&frames);
            let r = rms(&x);
            let p440 = goertzel(&x, 440.0);
            let p1000 = goertzel(&x, 1000.0);
            let zc = zero_cross_freq(&x);
            eprintln!(
                "proc_audio part 1: frames={} ({:.2} s) rms={:.6} p440={:.3e} p1000={:.3e} zero-cross={:.1} Hz",
                frames.len(),
                frames.len() as f64 / SAMPLE_RATE as f64,
                r,
                p440,
                p1000,
                zc
            );
            assert!(frames.len() as u32 > SAMPLE_RATE, "too few frames: {}", frames.len());
            assert!(r > 1e-3, "tone RMS too low: {r}");
            assert!(p440 > 100.0 * p1000, "440 Hz not dominant: p440={p440} p1000={p1000}");
            assert!((zc - 440.0).abs() < 15.0, "zero-crossing frequency off: {zc}");
        }

        std::thread::sleep(Duration::from_millis(300));

        // Part 2: capture a silent process while ffplay plays; also capture ffplay as a control.
        {
            let tone = spawn_tone(&ffplay, 4);
            let silent = Kill(
                Command::new("ping")
                    .args(["-n", "6", "127.0.0.1"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("spawn ping"),
            );
            std::thread::sleep(Duration::from_millis(500));
            let (cap_silent, sink_silent) = start_capture(silent.0.id());
            let (cap_tone, sink_tone) = start_capture(tone.0.id());
            collect_for(Duration::from_secs(2));
            cap_silent.stop();
            cap_tone.stop();
            drop(tone);
            drop(silent);

            let silent_frames = sink_silent.lock().unwrap().clone();
            let tone_frames = sink_tone.lock().unwrap().clone();
            let rs = rms(&mono(&silent_frames));
            let peak = silent_frames.iter().map(|f| f[0].abs().max(f[1].abs())).fold(0.0f32, f32::max);
            let rt = rms(&mono(&tone_frames));
            eprintln!(
                "proc_audio part 2: silent frames={} rms={:.3e} peak={:.3e}; control frames={} rms={:.6}",
                silent_frames.len(),
                rs,
                peak,
                tone_frames.len(),
                rt
            );
            assert!(rt > 1e-3, "control capture of ffplay is silent: {rt}");
            assert!(rs < 1e-5, "silent process capture is not silent: rms={rs}");
        }
    }
}

//! Windows helpers: foreground app, ffmpeg lookup, job object, recycle bin, clipboard, shell.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;

use base64::Engine;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_QUOTA, PROCESS_TERMINATE,
};
use windows::Win32::UI::Shell::{
    ShellExecuteW, SHFileOperationW, DROPFILES, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING,
    FO_DELETE, SHFILEOPSTRUCTW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, SW_SHOWNORMAL,
};

/// A child without a console. ffmpeg gets its input and output through pipes: a console would only be one more
/// process (conhost.exe, with memory of its own) next to each ffmpeg, and take time to start. (A console program
/// started by such a child would open a window of its own: ffmpeg starts none.)
const DETACHED_PROCESS: u32 = 0x0000_0008;

pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// `Command` that never opens a console window (it gets no console at all).
pub fn hidden_command(program: impl AsRef<OsStr>) -> Command {
    let mut c = Command::new(program);
    c.creation_flags(DETACHED_PROCESS);
    c
}

const ABOVE_NORMAL_PRIORITY: u32 = 0x0000_8000;

/// `hidden_command` for the ffmpeg that records. `raised` (the graphics card encodes): it runs ahead of normal
/// programs. A game that keeps every processor busy runs threads above normal; a recording of normal priority then
/// got no time for seconds, and those seconds were missing from the clip (the picture stood still, the sound went
/// on). Without the encoding it needs little of the processor (about 13 % of one core at 240 FPS), so the game
/// hardly notices. An encoder of the processor stays normal: it would take the game's time.
pub fn recording_command(program: impl AsRef<OsStr>, raised: bool) -> Command {
    let mut c = Command::new(program);
    c.creation_flags(DETACHED_PROCESS | if raised { ABOVE_NORMAL_PRIORITY } else { 0 });
    c
}

/// For a thread that reads what the recording ffmpeg writes: ffmpeg waits while its pipe is full, and its capture
/// loses pictures meanwhile. Such a thread only reads and passes on.
pub fn raise_reader_thread() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
}

/// A game is in front or running (game detection): work in the background keeps out of its way.
pub static GAME_RUNS: AtomicBool = AtomicBool::new(false);

const BELOW_NORMAL_PRIORITY: u32 = 0x0000_4000;
const IDLE_PRIORITY: u32 = 0x0000_0040;

/// `hidden_command` for everything that is not the recording itself (exports, previews, ...): the game
/// and the recording come first. While a game runs it only gets the time nobody else wants.
pub fn background_command(program: impl AsRef<OsStr>) -> Command {
    let mut c = Command::new(program);
    c.creation_flags(DETACHED_PROCESS | if GAME_RUNS.load(Ordering::SeqCst) { IDLE_PRIORITY } else { BELOW_NORMAL_PRIORITY });
    c.env(BACKGROUND_MARK, "1");
    c
}

/// Marks a `background_command` (see `calm_on_game`). ffmpeg does not read it.
const BACKGROUND_MARK: &str = "CLIPTOOL_BACKGROUND";

/// The programs of `background_command` that run now (exports, montages, previews, ...): handles of their own.
static BACKGROUND: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

/// Keeps a program of `background_command` on the list while it runs (until this is dropped): a game that starts
/// meanwhile puts it out of its way (`calm_background`), as one started later is from the start. Other programs
/// are not listed.
pub struct Calm(Option<usize>);

pub fn calm_on_game(cmd: &Command, child: &Child) -> Calm {
    use windows::Win32::System::Threading::PROCESS_SET_INFORMATION;
    if !cmd.get_envs().any(|(k, _)| k == OsStr::new(BACKGROUND_MARK)) {
        return Calm(None);
    }
    // (A handle of its own: the process ID could be another program's once this one ended.)
    let Ok(h) = (unsafe { OpenProcess(PROCESS_SET_INFORMATION, false, child.id()) }) else { return Calm(None) };
    let raw = h.0 as usize;
    BACKGROUND.lock().unwrap_or_else(|e| e.into_inner()).push(raw);
    // (A game may have started between making the command and starting it.)
    if GAME_RUNS.load(Ordering::SeqCst) {
        set_idle(raw);
    }
    Calm(Some(raw))
}

impl Drop for Calm {
    fn drop(&mut self) {
        if let Some(raw) = self.0.take() {
            BACKGROUND.lock().unwrap_or_else(|e| e.into_inner()).retain(|h| *h != raw);
            unsafe {
                let _ = CloseHandle(HANDLE(raw as _));
            }
        }
    }
}

/// A game started: the programs of `background_command` that run now get only the time nobody else wants (an export
/// started just before would else keep its share, and use the same video encoder as the recording).
pub fn calm_background() {
    for raw in BACKGROUND.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        set_idle(*raw);
    }
}

fn set_idle(raw: usize) {
    use windows::Win32::System::Threading::{SetPriorityClass, IDLE_PRIORITY_CLASS};
    unsafe {
        let _ = SetPriorityClass(HANDLE(raw as _), IDLE_PRIORITY_CLASS);
    }
}

/// Work that belongs to the recording (reading the kill feed): behind the game, but it must get its turn.
pub fn low_command(program: impl AsRef<OsStr>) -> Command {
    let mut c = Command::new(program);
    c.creation_flags(DETACHED_PROCESS | BELOW_NORMAL_PRIORITY);
    c
}

thread_local! {
    static STOP: std::cell::Cell<Option<&'static AtomicBool>> = const { std::cell::Cell::new(None) };
}

/// Run `work`; as soon as `stop` is true, its `run` calls end (the program is killed) with `Interrupted`.
pub fn stoppable<T>(stop: &'static AtomicBool, work: impl FnOnce() -> T) -> T {
    let before = STOP.with(|s| s.replace(Some(stop)));
    let r = work();
    STOP.with(|s| s.set(before));
    r
}

/// Was this thread told to stop (see `stoppable`)?
pub fn stopped() -> bool {
    STOP.with(|s| s.get()).is_some_and(|s| s.load(Ordering::SeqCst))
}

/// Like `Command::output`, but the program ends together with ClipTool, and early if `stoppable` says so.
pub fn run(cmd: &mut Command) -> std::io::Result<Output> {
    if stopped() {
        return Err(std::io::ErrorKind::Interrupted.into());
    }
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    kill_with_app(&child);
    let _calm = calm_on_game(cmd, &child);
    let Some(stop) = STOP.with(|s| s.get()) else { return child.wait_with_output() };
    // (Both pipes are read all the time: a full one would hold up the program.)
    fn all(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut v = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut v);
            }
            v
        })
    }
    let (out, err) = (all(child.stdout.take()), all(child.stderr.take()));
    let status = loop {
        if stop.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(e) => {
                let _ = child.kill();
                return Err(e);
            }
        }
    };
    Ok(Output { status, stdout: out.join().unwrap_or_default(), stderr: err.join().unwrap_or_default() })
}

/// `path` with another ending behind its name ("config.json" -> "config.json.bak").
fn beside(path: &Path, end: &str) -> PathBuf {
    let mut n = path.file_name().unwrap_or_default().to_os_string();
    n.push(end);
    path.with_file_name(n)
}

/// Write `path` so that after a crash or a power cut there is the old file or the new one, never half
/// of it. What was there before stays as "<name>.bak" (see `load_json`).
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    static N: AtomicU32 = AtomicU32::new(0);
    let tmp = beside(path, &format!(".{}-{}.tmp", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let done = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        // Only something that can be read again (a broken file must not push out the good copy).
        let json = path.extension().is_some_and(|x| x == "json");
        let good = |b: Vec<u8>| if json { serde_json::from_slice::<serde::de::IgnoredAny>(without_bom(&b)).is_ok() } else { !b.is_empty() };
        if std::fs::read(path).is_ok_and(good) {
            let _ = std::fs::copy(path, beside(path, ".bak"));
        }
        // A virus scanner or the search index may have it open for a moment.
        let mut tries = 0;
        loop {
            match std::fs::rename(&tmp, path) {
                Ok(()) => return Ok(()),
                Err(_) if tries < 10 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(30));
                }
                Err(e) => return Err(e),
            }
        }
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

/// A file changed by hand may begin with a byte order mark (Notepad of older Windows, PowerShell 5): JSON knows none.
fn without_bom(b: &[u8]) -> &[u8] {
    b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(b)
}

/// What a settings file was good for.
pub enum Loaded<T> {
    /// Its content (or that of its ".bak", if it could not be read).
    Good(T),
    /// There is none.
    Missing,
    /// There is one, but neither it nor its ".bak" can be read. It is kept as "<name>.bad".
    Broken,
}

/// Read a file written by `write_atomic`.
pub fn load_json<T: serde::de::DeserializeOwned>(path: &Path) -> Loaded<T> {
    let read = |p: &Path| -> Result<T, Option<std::io::ErrorKind>> {
        let mut tries = 0;
        loop {
            match std::fs::read_to_string(p) {
                Ok(s) => return serde_json::from_slice(without_bom(s.as_bytes())).map_err(|_| None),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Some(e.kind())),
                Err(e) if e.kind() == std::io::ErrorKind::InvalidData => return Err(None),
                // Open elsewhere for a moment.
                Err(_) if tries < 10 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(e) => return Err(Some(e.kind())),
            }
        }
    };
    match read(path) {
        Ok(v) => Loaded::Good(v),
        Err(Some(std::io::ErrorKind::NotFound)) => Loaded::Missing,
        Err(_) => {
            log::error!("{} cannot be read", path.display());
            match read(&beside(path, ".bak")) {
                Ok(v) => {
                    log::warn!("{}: taken from the copy", path.display());
                    Loaded::Good(v)
                }
                Err(_) => {
                    let bad = beside(path, ".bad");
                    let _ = std::fs::copy(path, &bad);
                    // (The copy has the date of the file: it says when it was found broken.)
                    let _ = std::fs::OpenOptions::new().write(true).open(&bad).and_then(|f| f.set_modified(std::time::SystemTime::now()));
                    Loaded::Broken
                }
            }
        }
    }
}

/// Give back what is in memory but not in use, in a few seconds (after the window is gone).
pub fn trim_memory_soon() {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(4));
        use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
        unsafe {
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    });
}

/// The browser processes of this program (they draw its window) give back what they do not need right
/// now; the window is minimized.
pub fn trim_browser() {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
    use windows::Win32::System::Threading::PROCESS_QUERY_INFORMATION;
    let mut all: Vec<(u32, u32, bool)> = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            let browser = String::from_utf16_lossy(&e.szExeFile[..len]).eq_ignore_ascii_case("msedgewebview2.exe");
            all.push((e.th32ProcessID, e.th32ParentProcessID, browser));
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    let mut ours = vec![std::process::id()];
    let mut i = 0;
    while i < ours.len() {
        let parent = ours[i];
        for (pid, _, _) in all.iter().filter(|(pid, p, browser)| *browser && *p == parent && *pid != parent) {
            if !ours.contains(pid) {
                ours.push(*pid);
            }
        }
        i += 1;
    }
    for pid in &ours[1..] {
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA, false, *pid) {
                let _ = EmptyWorkingSet(h);
                let _ = CloseHandle(h);
            }
        }
    }
}

/// True if no other process holds this name. (Held until this one ends.)
pub fn only_one(name: &str) -> bool {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    let n = wide(format!("Local\\{name}-{:x}", md5::compute(crate::config::app_dir().to_string_lossy().as_bytes())));
    unsafe {
        match CreateMutexW(None, false, PCWSTR(n.as_ptr())) {
            Ok(_) => GetLastError() != ERROR_ALREADY_EXISTS,
            Err(_) => false,
        }
    }
}

/// Switches for tests (other servers, DevTools, ...): only in debug builds, tests and builds with
/// the feature "dev". In what users install, an environment variable must not turn them on.
pub fn test_env(name: &str) -> Option<String> {
    if cfg!(any(test, debug_assertions, feature = "dev")) {
        std::env::var(name).ok().filter(|v| !v.is_empty())
    } else {
        None
    }
}

/// A copy of ClipTool that automated tests drive: what it changes must not reach the real one's settings.
pub fn is_test_copy() -> bool {
    test_env("CLIPTOOL_DEVTOOLS_PORT").is_some()
}

/// `-i path` for ffmpeg, with what it may open. ffmpeg goes by the content of a file, not by its
/// name: a playlist (DASH, HLS, ...) renamed to .mp4 would make it read other files of this PC or
/// network paths (which hands the Windows login to a stranger's server). So every input names its
/// formats.
pub fn input(path: &Path) -> Vec<String> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let formats = match ext.as_str() {
        // (jpeg_mpf: photos of many phones; apng, webp_anim: moving pictures; mov: AVIF.)
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" => {
            "png_pipe,apng,jpeg_pipe,jpeg_mpf,webp_pipe,webp_anim,bmp_pipe,gif,image2,mjpeg,mov"
        }
        "mp3" | "m4a" | "aac" | "wav" | "ogg" | "opus" | "flac" => "mov,mp3,aac,loas,wav,w64,aiff,ogg,flac,matroska,mpegts",
        // Recordings of other programs are often something else inside than their name says.
        // (Not avi: it would open subtitles inside as a format of their own.)
        _ => "mov,matroska,mpegts,flv",
    };
    let mut v: Vec<String> = ["-protocol_whitelist", "file", "-format_whitelist", formats, "-i"].map(String::from).to_vec();
    v.push(path.to_string_lossy().into_owned());
    v
}

/// `s` encrypted for this Windows user (DPAPI), as text.
pub fn protect(s: &str) -> Option<String> {
    dpapi(s.as_bytes(), true).map(|b| base64::engine::general_purpose::STANDARD.encode(b))
}

pub fn unprotect(s: &str) -> Option<String> {
    let b = base64::engine::general_purpose::STANDARD.decode(s).ok()?;
    String::from_utf8(dpapi(&b, false)?).ok()
}

fn dpapi(data: &[u8], protect: bool) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if protect {
            CryptProtectData(&input, PCWSTR::null(), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).ok()?;
        } else {
            CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).ok()?;
        }
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(HLOCAL(out.pbData as *mut _));
        Some(bytes)
    }
}

/// `path` if it is a file in `root` with one of these extensions. Links are followed: what counts
/// is where the file really is (`root`, or what its "Screenshots" folder points to).
pub fn file_in(root: &Path, path: &Path, exts: &[&str]) -> Option<PathBuf> {
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    if !exts.contains(&ext.as_str()) || path.components().any(|c| c == std::path::Component::ParentDir) {
        return None;
    }
    // By its name first: looking at "\\\\stranger\\share\\x.mp4" would already log in there.
    let parts = |p: &Path| -> Option<Vec<String>> {
        Some(std::path::absolute(p).ok()?.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect())
    };
    if !path.is_absolute() || !parts(path)?.starts_with(&parts(root)?) {
        return None;
    }
    let real = path.canonicalize();
    let inside = match (&real, root.canonicalize()) {
        (Ok(p), Ok(r)) => p.starts_with(&r) || root.join("Screenshots").canonicalize().is_ok_and(|s| p.starts_with(&s)),
        // Some drives (RAM disks) have no canonical path: the name has to do then.
        (Err(_), Err(_)) => true,
        _ => false,
    };
    (inside && path.is_file()).then(|| path.to_path_buf())
}

pub fn safe_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if "<>:\"/\\|?*".contains(c) || (c as u32) < 32 { '_' } else { c })
        .collect();
    cleaned.trim_matches(|c| c == ' ' || c == '.').to_string()
}

/// Name of the program owning the foreground window, e.g. "VALORANT".
pub fn foreground_app_name() -> String {
    const IGNORED: [&str; 7] =
        ["explorer", "applicationframehost", "searchhost", "shellexperiencehost", "cliptool", "python", "pythonw"];
    let exe = unsafe {
        let hwnd: HWND = GetForegroundWindow();
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return "Clip".into();
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return "Clip".into();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    };
    let stem = Path::new(&exe).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if IGNORED.contains(&stem.to_lowercase().as_str()) {
        return "Desktop".into();
    }
    // "FortniteClient-Win64-Shipping" -> "FortniteClient"
    let re = regex::Regex::new(r"(?i)(-Win64)?-Shipping$").unwrap();
    let name = safe_filename(&re.replace(&stem, ""));
    if name.is_empty() { "Clip".into() } else { name }
}

/// Folder that holds the running exe.
pub fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default()
}

pub fn find_ffmpeg(configured: &str) -> Result<PathBuf, String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if !configured.is_empty() {
        candidates.push(configured.into());
    }
    candidates.push(exe_dir().join("ffmpeg").join("ffmpeg.exe")); // bundled with the installed app
    if let Some(path) = std::env::var_os("PATH") {
        // Not from relative entries: they would mean the current folder, which can be anything.
        candidates.extend(std::env::split_paths(&path).filter(|d| d.is_absolute()).map(|d| d.join("ffmpeg.exe")));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let winget = PathBuf::from(local).join("Microsoft").join("WinGet");
        candidates.push(winget.join("Links").join("ffmpeg.exe"));
        if let Ok(rd) = std::fs::read_dir(winget.join("Packages")) {
            for pkg in rd.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("Gyan.FFmpeg")) {
                if let Ok(inner) = std::fs::read_dir(pkg.path()) {
                    candidates.extend(inner.flatten().map(|e| e.path().join("bin").join("ffmpeg.exe")));
                }
            }
        }
    }
    candidates
        .into_iter()
        .find(|c| c.is_file())
        .ok_or_else(|| crate::i18n::t("ffmpeg_missing").to_string())
}

struct Job(HANDLE);
unsafe impl Send for Job {}
unsafe impl Sync for Job {}
static JOB: OnceLock<Option<Job>> = OnceLock::new();

/// Windows kills `child` together with this app, even if the app crashes.
pub fn kill_with_app(child: &Child) {
    let job = JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(None, PCWSTR::null()).ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .ok()?;
        Some(Job(job))
    });
    if let Some(job) = job {
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE | PROCESS_SET_QUOTA, false, child.id()) {
                let _ = AssignProcessToJobObject(job.0, h);
                let _ = CloseHandle(h);
            }
        }
    }
}

/// `ask`: where there is no recycle bin (network drive, stick, file too large for it), Windows asks
/// on the PC before the file is gone for good. Without it, it would be deleted silently.
pub fn move_to_recycle_bin(path: &Path, ask: bool) -> bool {
    move_all_to_recycle_bin(&[path.to_path_buf()], ask)
}

/// Several files in one go (so Windows asks once at most).
pub fn move_all_to_recycle_bin(paths: &[PathBuf], ask: bool) -> bool {
    if paths.is_empty() {
        return true;
    }
    let mut from: Vec<u16> = paths.iter().flat_map(|p| wide(p.as_os_str())).collect();
    from.push(0); // list must end with two NULs
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: ((FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 | if ask { FOF_WANTNUKEWARNING.0 } else { 0 }) as u16,
        ..Default::default()
    };
    unsafe { SHFileOperationW(&mut op) == 0 && !op.fAnyOperationsAborted.as_bool() }
}

/// Is the file on a drive of this PC? Network drives and sticks have no recycle bin.
pub fn on_fixed_drive(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    let Ok(real) = path.canonicalize().or_else(|_| std::path::absolute(path)) else { return false };
    let Some(Component::Prefix(p)) = real.components().next() else { return false };
    let letter = match p.kind() {
        Prefix::Disk(d) | Prefix::VerbatimDisk(d) => d as char,
        _ => return false,
    };
    let root = wide(format!("{letter}:\\"));
    const DRIVE_FIXED: u32 = 3;
    unsafe { windows::Win32::Storage::FileSystem::GetDriveTypeW(PCWSTR(root.as_ptr())) == DRIVE_FIXED }
}

/// The largest file the recycle bin of this drive takes, in bytes; None if it takes none (turned off, or no
/// drive of this PC). What does not fit, Windows deletes for good.
pub fn recycle_bin_limit(path: &Path) -> Option<u64> {
    use std::path::{Component, Prefix};
    use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumeNameForVolumeMountPointW};
    if !on_fixed_drive(path) {
        return None;
    }
    let real = path.canonicalize().or_else(|_| std::path::absolute(path)).ok()?;
    let letter = match real.components().next()? {
        Component::Prefix(p) => match p.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => d as char,
            _ => return None,
        },
        _ => return None,
    };
    let root = wide(format!("{letter}:\\"));
    let mut name = [0u16; 64];
    let mut total = 0u64;
    unsafe {
        GetVolumeNameForVolumeMountPointW(PCWSTR(root.as_ptr()), &mut name).ok()?;
        let _ = GetDiskFreeSpaceExW(PCWSTR(root.as_ptr()), None, Some(&mut total), None);
    }
    // "\\?\Volume{...}\" -> "{...}"
    let name = String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0).unwrap_or(name.len())]);
    let guid = name.find('{').and_then(|i| name.get(i..i + 38))?;
    let key = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\{guid}"));
    let (off, mb) = match &key {
        Ok(k) => (k.get_value::<u32, _>("NukeOnDelete").unwrap_or(0) != 0, k.get_value::<u32, _>("MaxCapacity").ok()),
        Err(_) => (false, None),
    };
    let policy = [winreg::enums::HKEY_CURRENT_USER, winreg::enums::HKEY_LOCAL_MACHINE].into_iter().any(|root| {
        winreg::RegKey::predef(root).open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer")
            .and_then(|k| k.get_value::<u32, _>("NoRecycleFiles")).is_ok_and(|v| v != 0)
    });
    // (Never set by hand: about a twentieth of the drive.)
    (!off && !policy).then(|| mb.map_or(total / 20, |m| m as u64 * 1_000_000))
}

/// Put a file on the clipboard like Explorer does (paste into Discord, Explorer, ...).
pub fn copy_file_to_clipboard(path: &Path) -> Result<(), String> {
    set_clipboard(&[path], false)
}

/// Several files at once, as Explorer does when several are chosen.
pub fn copy_files_to_clipboard(paths: &[&Path]) -> Result<(), String> {
    set_clipboard(paths, false)
}

/// The file and also its path as text: Ctrl+V in a browser's "choose file" dialog pastes the
/// path into the file name box (used for uploads).
pub fn copy_file_and_path_to_clipboard(path: &Path) -> Result<(), String> {
    set_clipboard(&[path], true)
}

/// The list of files of CF_HDROP: each path ends with a 0, the list with another one.
fn drop_list(paths: &[&Path]) -> Vec<u16> {
    let mut list: Vec<u16> = paths.iter().flat_map(|p| wide(p.as_os_str())).collect();
    list.push(0);
    list
}

/// Global memory block with `bytes` from `write` (owned by the clipboard once set).
unsafe fn global_block(bytes: usize, write: impl FnOnce(*mut u8)) -> Result<HANDLE, String> {
    let mem = GlobalAlloc(GMEM_MOVEABLE, bytes).map_err(|e| e.to_string())?;
    let ptr = GlobalLock(mem) as *mut u8;
    if ptr.is_null() {
        return Err("GlobalLock fehlgeschlagen".into());
    }
    write(ptr);
    let _ = GlobalUnlock(mem);
    Ok(HANDLE(mem.0))
}

/// Open the clipboard; another program may have it open for a moment.
unsafe fn open_clipboard() -> Result<(), String> {
    let mut last = String::new();
    for _ in 0..10 {
        match OpenClipboard(HWND::default()) {
            Ok(()) => return Ok(()),
            Err(e) => last = e.to_string(),
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    Err(last)
}

/// Hand `block` to the clipboard, which owns it then; if it does not take it, it is freed.
unsafe fn give(format: u32, block: HANDLE) -> Result<(), String> {
    SetClipboardData(format, block).map(|_| ()).map_err(|e| {
        let _ = windows::Win32::Foundation::GlobalFree(windows::Win32::Foundation::HGLOBAL(block.0));
        e.to_string()
    })
}

/// Text on the clipboard (a share link).
pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    const CF_UNICODETEXT: u32 = 13;
    let w = wide(text);
    unsafe {
        open_clipboard()?;
        let _ = EmptyClipboard();
        let res = global_block(w.len() * 2, |ptr| std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, ptr, w.len() * 2))
            .and_then(|block| give(CF_UNICODETEXT, block));
        let _ = CloseClipboard();
        res
    }
}

fn set_clipboard(paths: &[&Path], with_text: bool) -> Result<(), String> {
    const CF_UNICODETEXT: u32 = 13;
    const CF_HDROP: u32 = 15;
    if paths.is_empty() {
        return Err("no file".into());
    }
    let list = drop_list(paths);
    let header = std::mem::size_of::<DROPFILES>();
    unsafe {
        open_clipboard()?;
        let _ = EmptyClipboard();
        let res = global_block(header + list.len() * 2, |ptr| {
            let df = ptr as *mut DROPFILES;
            (*df) = DROPFILES { pFiles: header as u32, fWide: true.into(), ..Default::default() };
            std::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, ptr.add(header), list.len() * 2);
        })
        .and_then(|block| give(CF_HDROP, block));
        if res.is_ok() && with_text {
            let w = wide(paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\r\n"));
            if let Ok(block) = global_block(w.len() * 2, |ptr| std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, ptr, w.len() * 2)) {
                let _ = give(CF_UNICODETEXT, block);
            }
        }
        let _ = CloseClipboard();
        res
    }
}

/// Open a web page in the default browser. CLIPTOOL_NO_BROWSER=1 only logs it (tests).
pub fn open_url(url: &str) {
    if test_env("CLIPTOOL_NO_BROWSER").is_some() {
        log::info!("would open {url}");
        return;
    }
    let u = wide(url);
    let verb = wide("open");
    unsafe {
        ShellExecuteW(HWND::default(), PCWSTR(verb.as_ptr()), PCWSTR(u.as_ptr()), PCWSTR::null(), PCWSTR::null(),
                      SW_SHOWNORMAL);
    }
}

pub fn shell_open(path: &Path) {
    let p = wide(path.as_os_str());
    let verb = wide("open");
    unsafe {
        ShellExecuteW(HWND::default(), PCWSTR(verb.as_ptr()), PCWSTR(p.as_ptr()), PCWSTR::null(), PCWSTR::null(),
                      SW_SHOWNORMAL);
    }
}

pub fn show_in_explorer(path: &Path) {
    // (Quoted by hand: a comma in the name would end it.)
    let _ = Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())).spawn();
}

/// True when ClipTool runs from its MSIX package (Microsoft Store): updates and autostart are then
/// Windows' job. CLIPTOOL_FAKE_PACKAGED=1 pretends it, for tests.
pub fn is_packaged() -> bool {
    if test_env("CLIPTOOL_FAKE_PACKAGED").is_some() {
        return true;
    }
    static PACKAGED: OnceLock<bool> = OnceLock::new();
    *PACKAGED.get_or_init(|| {
        let mut len = 0u32;
        let r = unsafe { windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName(&mut len, PWSTR::null()) };
        r != windows::Win32::Foundation::APPMODEL_ERROR_NO_PACKAGE
    })
}

/// Family name of the package ClipTool runs from (Store version), e.g. "12345Name.ClipTool_abc".
pub fn package_family_name() -> Option<String> {
    use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFamilyName;
    let mut len = 0u32;
    let _ = unsafe { GetCurrentPackageFamilyName(&mut len, PWSTR::null()) };
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    let r = unsafe { GetCurrentPackageFamilyName(&mut len, PWSTR(buf.as_mut_ptr())) };
    (r.0 == 0).then(|| String::from_utf16_lossy(&buf[..(len as usize).saturating_sub(1)]))
}

/// Where a folder under %APPDATA% or %LOCALAPPDATA% really is. The Store version writes AppData
/// into its package folder (LocalCache); Explorer, which runs outside the package, does not see
/// it under the usual path. Unchanged for the normal version or if the folder is not there.
pub fn real_path(p: &Path) -> PathBuf {
    if !is_packaged() {
        return p.to_path_buf();
    }
    let (Some(family), Some(local)) = (package_family_name(), std::env::var_os("LOCALAPPDATA").map(PathBuf::from)) else {
        return p.to_path_buf();
    };
    let cache = local.join("Packages").join(family).join("LocalCache");
    let roaming = std::env::var_os("APPDATA").map(PathBuf::from);
    for (base, sub) in [(roaming, "Roaming"), (Some(local), "Local")] {
        if let Some(rest) = base.as_deref().and_then(|b| p.strip_prefix(b).ok()) {
            let q = cache.join(sub).join(rest);
            if q.exists() {
                return q;
            }
        }
    }
    p.to_path_buf()
}

/// Tests that use the speakers or the microphone take turns: a test tone would reach the
/// speech recognizer of another test. Also for tests that measure times or make much work.
#[cfg(test)]
pub fn audio_test_turn() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod file_tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cliptool-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn several_files_for_the_clipboard() {
        let (a, b) = (Path::new(r"C:\Clips\a.mp4"), Path::new(r"D:\b ä.png"));
        let text = |l: &[u16]| String::from_utf16_lossy(l).replace('\0', "|");
        assert_eq!(text(&drop_list(&[a])), r"C:\Clips\a.mp4||");
        assert_eq!(text(&drop_list(&[a, b])), r"C:\Clips\a.mp4|D:\b ä.png||");
    }

    #[test]
    fn a_broken_settings_file_is_not_the_end() {
        let d = dir("atomic");
        let p = d.join("x.json");
        assert!(matches!(load_json::<Vec<u32>>(&p), Loaded::Missing));
        write_atomic(&p, b"[1]").unwrap();
        assert!(matches!(load_json::<Vec<u32>>(&p), Loaded::Good(v) if v == [1]));
        assert!(!d.join("x.json.bak").exists(), "nothing was there before");
        write_atomic(&p, b"[1,2]").unwrap();
        // Half written, full of zeros, empty: the copy from before counts.
        for bad in [&b"[1,"[..], &[0u8; 64][..], b"", b"\xff\xfe"] {
            std::fs::write(&p, bad).unwrap();
            assert!(matches!(load_json::<Vec<u32>>(&p), Loaded::Good(v) if v == [1]), "{bad:?}");
        }
        // What is broken does not push out the good copy.
        write_atomic(&p, b"[9]").unwrap();
        assert!(matches!(load_json::<Vec<u32>>(&p), Loaded::Good(v) if v == [9]));
        assert!(!d.join("x.json.bad").exists(), "nothing was lost");
        assert_eq!(std::fs::read(d.join("x.json.bak")).unwrap(), b"[1]");
        std::fs::write(d.join("x.json.bak"), "no").unwrap();
        std::fs::write(&p, "no").unwrap();
        assert!(matches!(load_json::<Vec<u32>>(&p), Loaded::Broken));
        assert_eq!(std::fs::read(d.join("x.json.bad")).unwrap(), b"no");
        // It says when, not how old the file was.
        let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(40 * 86_400);
        std::fs::OpenOptions::new().write(true).open(&p).unwrap().set_modified(long_ago).unwrap();
        assert!(matches!(load_json::<Vec<u32>>(&p), Loaded::Broken));
        let age = d.join("x.json.bad").metadata().unwrap().modified().unwrap().elapsed().unwrap_or_default();
        assert!(age < std::time::Duration::from_secs(3600), "{age:?}");
        // Open in another program (which allows reading only): written as soon as it is free.
        use std::os::windows::fs::OpenOptionsExt;
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&p).unwrap();
        let t = std::thread::spawn({ let p = p.clone(); move || write_atomic(&p, b"[3]") });
        std::thread::sleep(std::time::Duration::from_millis(120));
        drop(held);
        t.join().unwrap().unwrap();
        assert!(matches!(load_json::<Vec<u32>>(&p), Loaded::Good(v) if v == [3]));
        // Nothing else lies around.
        let mut names: Vec<String> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["x.json", "x.json.bad", "x.json.bak"]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_settings_file_saved_with_a_bom() {
        let d = dir("bom");
        let p = d.join("x.json");
        std::fs::write(&p, b"\xEF\xBB\xBF[7]").unwrap();
        assert!(matches!(load_json::<Vec<u32>>(&p), Loaded::Good(v) if v == [7]));
        // It counts as good: it is the copy from before.
        write_atomic(&p, b"[8]").unwrap();
        assert_eq!(std::fs::read(d.join("x.json.bak")).unwrap(), b"\xEF\xBB\xBF[7]");
        assert!(matches!(load_json::<Vec<u32>>(&p), Loaded::Good(v) if v == [8]));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn what_the_recycle_bin_takes() {
        let limit = recycle_bin_limit(&std::env::temp_dir());
        assert!(limit.is_none_or(|l| l > 0), "{limit:?}");
        // A folder in the network has none.
        assert_eq!(recycle_bin_limit(Path::new(r"\\localhost\no-such-share\x")), None);
    }

    #[test]
    fn work_stops_when_told() {
        static STOP: AtomicBool = AtomicBool::new(false);
        let ping = || { let mut c = background_command("ping"); c.args(["-n", "30", "127.0.0.1"]); c };
        let t = std::time::Instant::now();
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(400));
            STOP.store(true, Ordering::SeqCst);
        });
        let r = stoppable(&STOP, || run(&mut ping()));
        assert_eq!(r.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
        assert!(t.elapsed() < std::time::Duration::from_secs(5), "{:?}", t.elapsed());
        // Told before: it does not even start.
        assert!(!stopped() && stoppable(&STOP, stopped));
        let t = std::time::Instant::now();
        assert!(stoppable(&STOP, || run(&mut ping())).is_err() && t.elapsed() < std::time::Duration::from_millis(40));
        // Without it (and with one that stays false) everything arrives.
        let mut c = background_command("cmd");
        c.args(["/c", "echo out& echo err 1>&2"]);
        for r in [run(&mut c).unwrap(), { STOP.store(false, Ordering::SeqCst); stoppable(&STOP, || run(&mut c)).unwrap() }] {
            assert!(r.status.success() && r.stdout.starts_with(b"out") && r.stderr.starts_with(b"err"), "{r:?}");
        }
    }
}

#[cfg(test)]
mod security_tests {
    use super::*;

    /// A program of `background_command` that runs when a game starts gets only the time nobody else wants; others
    /// are left alone.
    #[test]
    fn background_programs_make_way_for_a_game() {
        use windows::Win32::System::Threading::{GetPriorityClass, IDLE_PRIORITY_CLASS};
        let mut cmd = background_command("cmd");
        cmd.args(["/c", "ping", "-n", "4", "127.0.0.1"]).stdout(Stdio::null()).stderr(Stdio::null());
        let mut child = cmd.spawn().unwrap();
        let calm = calm_on_game(&cmd, &child);
        let raw = calm.0.expect("listed");
        assert!(BACKGROUND.lock().unwrap().contains(&raw));
        calm_background();
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, child.id()) }.unwrap();
        assert_eq!(unsafe { GetPriorityClass(h) }, IDLE_PRIORITY_CLASS.0);
        unsafe {
            let _ = CloseHandle(h);
        }
        drop(calm);
        assert!(!BACKGROUND.lock().unwrap().contains(&raw), "off the list once it ended");
        assert!(calm_on_game(&hidden_command("cmd"), &child).0.is_none(), "not one of background_command");
        let _ = child.kill();
        let _ = child.wait();
    }

    /// The recording runs ahead of normal programs when the graphics card encodes, else at normal priority; a
    /// thread that reads it is raised.
    #[test]
    fn recording_runs_ahead_of_normal_programs() {
        use windows::Win32::System::Threading::{
            GetCurrentThread, GetPriorityClass, GetThreadPriority, SetThreadPriority, ABOVE_NORMAL_PRIORITY_CLASS,
            NORMAL_PRIORITY_CLASS, THREAD_PRIORITY_HIGHEST, THREAD_PRIORITY_NORMAL,
        };
        for (raised, class) in [(true, ABOVE_NORMAL_PRIORITY_CLASS.0), (false, NORMAL_PRIORITY_CLASS.0)] {
            let mut cmd = recording_command("cmd", raised);
            cmd.args(["/c", "ping", "-n", "4", "127.0.0.1"]).stdout(Stdio::null()).stderr(Stdio::null());
            let mut child = cmd.spawn().unwrap();
            let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, child.id()) }.unwrap();
            assert_eq!(unsafe { GetPriorityClass(h) }, class, "raised {raised}");
            unsafe {
                let _ = CloseHandle(h);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        std::thread::spawn(|| {
            raise_reader_thread();
            assert_eq!(unsafe { GetThreadPriority(GetCurrentThread()) }, THREAD_PRIORITY_HIGHEST.0);
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL);
            }
        }).join().unwrap();
    }

    #[test]
    fn secrets_are_encrypted() {
        let p = protect("live_123_secret ü").unwrap();
        assert!(!p.contains("secret") && p.len() > 60);
        assert_eq!(unprotect(&p).as_deref(), Some("live_123_secret ü"));
        assert_eq!(unprotect("AAAA"), None);
        assert_eq!(unprotect("no base64!"), None);
        assert_eq!(unprotect(&protect("").unwrap()).as_deref(), Some(""));
    }

    #[test]
    fn only_files_of_the_clip_folder() {
        let dir = std::env::temp_dir().join(format!("cliptool-filein-{}", std::process::id()));
        let root = dir.join("clips");
        std::fs::create_dir_all(root.join("Screenshots")).unwrap();
        for p in [root.join("a.mp4"), root.join("Screenshots").join("s.PNG"), root.join("x.exe"), dir.join("out.mp4"), dir.join("clips2.mp4")] {
            std::fs::write(p, b"x").unwrap();
        }
        let ok = |p: PathBuf| file_in(&root, &p, &["mp4", "png", "gif"]).is_some();
        assert!(ok(root.join("a.mp4")) && ok(root.join("Screenshots").join("s.PNG")));
        // Written differently, but the same file.
        assert!(ok(PathBuf::from(root.join("a.mp4").to_string_lossy().to_uppercase())));
        assert!(ok(PathBuf::from(root.join("a.mp4").to_string_lossy().replace('\\', "/"))));
        assert!(file_in(Path::new(&format!("{}\\", root.display())), &root.join("a.mp4"), &["mp4"]).is_some());
        for bad in [root.join("x.exe"), root.join("none.mp4"), dir.join("out.mp4"), root.join("..").join("out.mp4"), dir.join("clips2.mp4"),
                    root.clone(), PathBuf::from(r"\\server\share\a.mp4"), PathBuf::from("a.mp4"), PathBuf::new()] {
            assert!(!ok(bad.clone()), "{}", bad.display());
        }
        // Another computer is not even asked (that would take seconds, and log in there).
        let t = std::time::Instant::now();
        assert!(!ok(PathBuf::from(r"\\192.0.2.1\share\a.mp4")));
        assert!(t.elapsed() < std::time::Duration::from_millis(500), "{:?}", t.elapsed());
        // The screenshots may be a link to another drive, other links lead nowhere.
        let link = |from: &Path, to: &Path| hidden_command("cmd").args(["/c", "mklink", "/J"]).arg(from).arg(to).output().unwrap().status.success();
        let (root2, shots) = (dir.join("clips3"), dir.join("shots"));
        std::fs::create_dir_all(&root2).unwrap();
        std::fs::create_dir_all(&shots).unwrap();
        std::fs::write(shots.join("s.png"), b"x").unwrap();
        if link(&root2.join("Screenshots"), &shots) && link(&root2.join("Andere"), &shots) && link(&dir.join("clips4"), &root) {
            assert!(file_in(&root2, &root2.join("Screenshots").join("s.png"), &["png"]).is_some());
            assert!(file_in(&dir.join("clips4"), &dir.join("clips4").join("a.mp4"), &["mp4"]).is_some(), "clip folder is a link");
            std::fs::remove_dir(root2.join("Screenshots")).unwrap();
            std::fs::create_dir_all(root2.join("Screenshots")).unwrap();
            assert!(file_in(&root2, &root2.join("Andere").join("s.png"), &["png"]).is_none());
            std::fs::remove_dir(root2.join("Andere")).unwrap();
            std::fs::remove_dir(dir.join("clips4")).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn recycle_bin_only_on_drives_of_this_pc() {
        assert!(on_fixed_drive(&std::env::temp_dir()));
        assert!(!on_fixed_drive(Path::new(r"\\localhost\nothing\a.mp4")) && !on_fixed_drive(Path::new("")));
    }

    /// (Not with every run: the files stay in the recycle bin.)
    #[test]
    #[ignore]
    fn several_files_into_the_recycle_bin() {
        let dir = std::env::temp_dir().join(format!("cliptool-bin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files: Vec<PathBuf> = (0..3).map(|i| dir.join(format!("Löschen {i}.mp4"))).collect();
        files.iter().for_each(|p| std::fs::write(p, b"x").unwrap());
        assert!(move_all_to_recycle_bin(&files, true) && files.iter().all(|p| !p.exists()));
        assert!(move_all_to_recycle_bin(&[], true));
        assert!(!move_to_recycle_bin(&dir.join("none.mp4"), true));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A playlist that calls itself a clip, a song or a picture (ffmpeg goes by the content).
    #[test]
    fn ffmpeg_opens_only_real_media() {
        let _turn = audio_test_turn(); // (many programs at once: the tests that measure times wait)
        let Ok(ff) = find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-input-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name: &str, args: &[&str]| {
            assert!(hidden_command(&ff).args(["-v", "error", "-y", "-f", "lavfi", "-i"]).args(args).arg(dir.join(name)).status().unwrap().success(), "{name}");
        };
        make("secret.mp4", &["testsrc2=s=320x180:r=10:d=1", "-c:v", "libx264", "-pix_fmt", "yuv420p"]);
        let target = dir.join("secret.mp4").to_string_lossy().replace('\\', "/");
        let mpd = format!(r#"<?xml version="1.0"?><MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT1S" profiles="urn:mpeg:dash:profile:isoff-on-demand:2011"><Period><AdaptationSet mimeType="video/mp4"><Representation id="1" bandwidth="1" width="320" height="180"><BaseURL>{target}</BaseURL></Representation></AdaptationSet></Period></MPD>"#);
        let list = "ffconcat version 1.0\nfile secret.mp4\n";
        let m3u = format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\n{target}\n#EXT-X-ENDLIST\n");
        let opens = |p: &Path| hidden_command(&ff).args(["-v", "error"]).args(input(p)).args(["-frames:v", "1", "-f", "null", "-"]).output().unwrap().status.success();
        // (Without the formats ffmpeg takes the playlist: the test would not test anything else.)
        std::fs::write(dir.join("fake.mp4"), &mpd).unwrap();
        assert!(hidden_command(&ff).args(["-v", "error", "-i"]).arg(dir.join("fake.mp4")).args(["-frames:v", "1", "-f", "null", "-"]).status().unwrap().success());
        for (i, text) in [mpd.as_str(), list, m3u.as_str()].iter().enumerate() {
            for ext in ["mp4", "png", "gif", "mp3", "m4a", "mkv"] {
                let p = dir.join(format!("fake{i}.{ext}"));
                std::fs::write(&p, text).unwrap();
                assert!(!opens(&p), "{}", p.display());
            }
        }
        // Real files still open.
        assert!(opens(&dir.join("secret.mp4")));
        for ext in ["png", "jpg", "webp", "bmp", "gif"] {
            let n = format!("pic.{ext}");
            make(&n, &["color=c=red:s=64x64", "-frames:v", "1"]);
            assert!(opens(&dir.join(&n)), "{n}");
        }
        // Moving pictures, and names that do not say what is inside (renamed recordings and songs).
        make("moving.apng", &["testsrc2=s=64x64:r=5:d=1", "-f", "apng"]);
        std::fs::rename(dir.join("moving.apng"), dir.join("moving.png")).unwrap();
        make("moving.webp", &["testsrc2=s=64x64:r=5:d=1", "-c:v", "libwebp_anim"]);
        assert!(opens(&dir.join("moving.png")));
        // (A moving WebP only where ffmpeg reads one at all, from 9.0 on; before, the page sends its first picture as PNG.)
        let demuxers = hidden_command(&ff).args(["-hide_banner", "-demuxers"]).output().unwrap().stdout;
        if String::from_utf8_lossy(&demuxers).split_whitespace().any(|w| w == "webp_anim") {
            assert!(opens(&dir.join("moving.webp")));
        }
        for (i, (fmt, codec)) in [("matroska", "libx264"), ("mpegts", "libx264"), ("flv", "libx264"), ("mov", "libx264")].iter().enumerate() {
            let n = format!("renamed{i}.mp4");
            make(&n, &["testsrc2=s=320x180:r=10:d=1", "-c:v", codec, "-pix_fmt", "yuv420p", "-f", fmt]);
            assert!(opens(&dir.join(&n)), "{fmt} as .mp4");
        }
        for (n, args) in [("song1.mp3", ["-c:a", "libopus", "-f", "webm"]), ("song2.opus", ["-c:a", "libopus", "-f", "matroska"]),
                          ("song3.aac", ["-c:a", "aac", "-f", "latm"]), ("song4.wav", ["-c:a", "pcm_s16le", "-f", "w64"]),
                          ("song5.wav", ["-c:a", "pcm_s16be", "-f", "aiff"])] {
            make(n, &[&["sine=f=440:r=48000:d=1"], &args[..]].concat());
            assert!(hidden_command(&ff).args(["-v", "error"]).args(input(&dir.join(n))).args(["-f", "null", "-"]).status().unwrap().success(), "{n}");
        }
        for ext in ["mp3", "m4a", "aac", "wav", "ogg", "opus", "flac"] {
            let n = format!("song.{ext}");
            make(&n, &["sine=f=440:r=48000:d=1", "-ac", "2"]);
            let p = dir.join(&n);
            assert!(hidden_command(&ff).args(["-v", "error"]).args(input(&p)).args(["-f", "null", "-"]).status().unwrap().success(), "{n}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

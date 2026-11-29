//! Windows helpers: foreground app, ffmpeg lookup, job object, recycle bin, clipboard, shell.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::OnceLock;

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
    ShellExecuteW, SHFileOperationW, DROPFILES, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    FO_DELETE, SHFILEOPSTRUCTW,
};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, MB_ICONHAND, MB_OK, SW_SHOWNORMAL,
};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// `Command` that never opens a console window.
pub fn hidden_command(program: impl AsRef<OsStr>) -> Command {
    let mut c = Command::new(program);
    c.creation_flags(CREATE_NO_WINDOW);
    c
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
        candidates.extend(std::env::split_paths(&path).map(|d| d.join("ffmpeg.exe")));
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

pub fn move_to_recycle_bin(path: &Path) -> bool {
    let mut from = wide(path.as_os_str());
    from.push(0); // list must end with two NULs
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    unsafe { SHFileOperationW(&mut op) == 0 && !op.fAnyOperationsAborted.as_bool() }
}

/// Put a file on the clipboard like Explorer does (paste into Discord, Explorer, ...).
pub fn copy_file_to_clipboard(path: &Path) -> Result<(), String> {
    set_clipboard(path, false)
}

/// The file and also its path as text: Ctrl+V in a browser's "choose file" dialog pastes the
/// path into the file name box (used for uploads).
pub fn copy_file_and_path_to_clipboard(path: &Path) -> Result<(), String> {
    set_clipboard(path, true)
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

/// Text on the clipboard (a share link).
pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    const CF_UNICODETEXT: u32 = 13;
    let w = wide(text);
    unsafe {
        let block = global_block(w.len() * 2, |ptr| std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, ptr, w.len() * 2))?;
        OpenClipboard(HWND::default()).map_err(|e| e.to_string())?;
        let _ = EmptyClipboard();
        let res = SetClipboardData(CF_UNICODETEXT, block);
        let _ = CloseClipboard();
        res.map(|_| ()).map_err(|e| e.to_string())
    }
}

fn set_clipboard(path: &Path, with_text: bool) -> Result<(), String> {
    const CF_UNICODETEXT: u32 = 13;
    const CF_HDROP: u32 = 15;
    let mut list = wide(path.as_os_str());
    list.push(0);
    let header = std::mem::size_of::<DROPFILES>();
    unsafe {
        let drop = global_block(header + list.len() * 2, |ptr| {
            let df = ptr as *mut DROPFILES;
            (*df) = DROPFILES { pFiles: header as u32, fWide: true.into(), ..Default::default() };
            std::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, ptr.add(header), list.len() * 2);
        })?;
        let text = if with_text {
            let w = wide(path.as_os_str());
            Some(global_block(w.len() * 2, |ptr| std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, ptr, w.len() * 2))?)
        } else {
            None
        };
        OpenClipboard(HWND::default()).map_err(|e| e.to_string())?;
        let _ = EmptyClipboard();
        let res = SetClipboardData(CF_HDROP, drop);
        if let (Ok(_), Some(text)) = (&res, text) {
            let _ = SetClipboardData(CF_UNICODETEXT, text);
        }
        let _ = CloseClipboard();
        res.map(|_| ()).map_err(|e| e.to_string())
    }
}

/// Open a web page in the default browser. CLIPTOOL_NO_BROWSER=1 only logs it (tests).
pub fn open_url(url: &str) {
    if std::env::var_os("CLIPTOOL_NO_BROWSER").is_some() {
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
    let _ = Command::new("explorer").arg(format!("/select,{}", path.display())).spawn();
}

pub fn beep(ok: bool) {
    unsafe {
        let _ = MessageBeep(if ok { MB_OK } else { MB_ICONHAND });
    }
}

/// True when ClipTool runs from its MSIX package (Microsoft Store): updates and autostart are then
/// Windows' job. CLIPTOOL_FAKE_PACKAGED=1 pretends it, for tests.
pub fn is_packaged() -> bool {
    if std::env::var_os("CLIPTOOL_FAKE_PACKAGED").is_some() {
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
fn package_family_name() -> Option<String> {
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
/// speech recognizer of another test.
#[cfg(test)]
pub fn audio_test_turn() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

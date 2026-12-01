//! Windows helpers: foreground app, ffmpeg lookup, job object, recycle bin, clipboard, shell.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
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

/// Switches for tests (other servers, DevTools, ...): only in debug builds, tests and builds with
/// the feature "dev". In what users install, an environment variable must not turn them on.
pub fn test_env(name: &str) -> Option<String> {
    if cfg!(any(test, debug_assertions, feature = "dev")) {
        std::env::var(name).ok().filter(|v| !v.is_empty())
    } else {
        None
    }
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
mod security_tests {
    use super::*;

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
        assert!(opens(&dir.join("moving.png")) && opens(&dir.join("moving.webp")));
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

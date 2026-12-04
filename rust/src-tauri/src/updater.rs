//! Updates from GitHub Releases: look for a newer release, download its installer,
//! check the SHA-256 that GitHub publishes for the file, then run the installer.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::util::exe_dir;

pub const REPO: &str = "Lolfa0506/ClipTool";

#[derive(Clone, Debug, Serialize)]
pub struct UpdateInfo {
    pub version: String,
    pub notes: String,
    pub page: String,
    #[serde(skip)]
    url: String,
    #[serde(skip)]
    name: String,
    pub size: u64,
    #[serde(skip)]
    sha256: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

pub(crate) fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .user_agent(concat!("ClipTool/", env!("CARGO_PKG_VERSION")))
        .https_only(!cfg!(test)) // (the tests have a local server)
        .build()
}

/// Version of this build. CLIPTOOL_FAKE_VERSION pretends an older one (for tests of the update path).
pub fn current_version() -> String {
    crate::util::test_env("CLIPTOOL_FAKE_VERSION").unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

fn parse(v: &str) -> Vec<u64> {
    v.trim_start_matches(['v', 'V']).split(['.', '-']).map_while(|p| p.parse().ok()).collect()
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    parse(candidate) > parse(current)
}

/// A look for a newer release that failed: why, and how long GitHub asked to wait before the next one (its limit
/// of requests), if it said so.
pub struct CheckFailed {
    pub error: String,
    pub wait: Option<Duration>,
}

impl From<String> for CheckFailed {
    fn from(error: String) -> Self {
        CheckFailed { error, wait: None }
    }
}

impl From<&str> for CheckFailed {
    fn from(error: &str) -> Self {
        error.to_string().into()
    }
}

/// When GitHub does not answer because of its limit of requests (403 or 429): wait "retry-after" seconds, or, when
/// nothing is left of the limit, until "x-ratelimit-reset" (a unix time). `now`: unix time.
fn limit_wait(status: u16, header: &dyn Fn(&str) -> Option<String>, now: u64) -> Option<Duration> {
    if status != 403 && status != 429 {
        return None;
    }
    let number = |name: &str| header(name).and_then(|v| v.trim().parse::<u64>().ok());
    if let Some(secs) = number("retry-after") {
        return Some(Duration::from_secs(secs));
    }
    match (number("x-ratelimit-remaining"), number("x-ratelimit-reset")) {
        (Some(0), Some(reset)) => Some(Duration::from_secs(reset.saturating_sub(now))),
        _ => None,
    }
}

/// How long until the next look: 6 hours after one that worked. After `failed` failed ones in a row (no network
/// yet after the start of Windows, GitHub busy) 5, 15, then 60 minutes, or as long as GitHub asked (`wait`), but
/// never longer than 6 hours.
pub fn next_look(failed: u32, wait: Option<Duration>) -> Duration {
    const EVERY: Duration = Duration::from_secs(6 * 3600);
    let Some(i) = (failed as usize).checked_sub(1) else { return EVERY };
    let again = Duration::from_secs(60 * [5, 15, 60][i.min(2)]);
    again.max(wait.unwrap_or_default()).min(EVERY)
}

/// The newest release if it is newer than this build.
pub fn check() -> Result<Option<UpdateInfo>, CheckFailed> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let answer = agent().get(&url).set("Accept", "application/vnd.github+json").call().map_err(|e| {
        let error = e.to_string();
        let wait = match &e {
            ureq::Error::Status(status, resp) => {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                limit_wait(*status, &|name| resp.header(name).map(str::to_string), now)
            }
            ureq::Error::Transport(_) => None,
        };
        CheckFailed { error, wait }
    })?;
    let rel: Release = answer.into_json().map_err(|e| e.to_string())?;
    if rel.draft || rel.prerelease || !is_newer(&rel.tag_name, &current_version()) {
        return Ok(None);
    }
    let asset = rel
        .assets
        .into_iter()
        .find(|a| a.name.starts_with("ClipTool-Setup-") && a.name.ends_with(".exe") && crate::util::safe_filename(&a.name) == a.name)
        .ok_or("Release ohne Installer")?;
    // Only install files whose checksum GitHub publishes.
    let sha256 = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .map(str::to_lowercase)
        .ok_or("Release ohne Prüfsumme")?;
    Ok(Some(UpdateInfo {
        version: rel.tag_name.trim_start_matches(['v', 'V']).to_string(),
        notes: rel.body,
        page: rel.html_url,
        url: asset.browser_download_url,
        name: asset.name,
        size: asset.size,
        sha256,
    }))
}

/// A checked installer. While `lock` is open nobody can write, rename or delete the file: what
/// was checked is what runs (it may ask for administrator rights).
pub struct Setup {
    pub path: PathBuf,
    lock: std::fs::File,
}

/// `path` open for reading, with only reading allowed to others (FILE_SHARE_READ), and its SHA-256.
fn lock_and_hash(path: &Path) -> Result<(std::fs::File, String), String> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new().read(true).share_mode(1).open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok((file, hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()))
}

/// Download the installer to a new folder in %TEMP% and verify its SHA-256.
pub fn download(info: &UpdateInfo, mut progress: impl FnMut(u64, u64)) -> Result<Setup, String> {
    let dir = std::env::temp_dir().join("ClipTool-Update");
    let _ = std::fs::remove_dir_all(&dir);
    let dir = dir.join(crate::phone::token()?);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(&info.name);
    let resp = agent().get(&info.url).call().map_err(|e| e.to_string())?;
    // Not more than announced (and a bit): a wrong answer must not fill the disk.
    let mut reader = resp.into_reader().take(info.size.saturating_add(1 << 20));
    let mut file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        progress(done, info.size);
    }
    drop(file);
    // Checked as it lies on the disk, and from here on locked.
    let (lock, got) = lock_and_hash(&path)?;
    if got != info.sha256 {
        drop(lock);
        let _ = std::fs::remove_file(&path);
        log::error!("update checksum mismatch: expected {}, got {got}", info.sha256);
        return Err(crate::i18n::t("update_hash").into());
    }
    log::info!("update {} downloaded and verified ({done} bytes)", info.version);
    Ok(Setup { path, lock })
}

/// How the running copy was installed, from the installer's entry in the registry (else by the
/// folder): an update must not fall back to the other kind.
fn installed_for_all_users() -> bool {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    let here = exe_dir();
    let entry = |root| {
        let key = winreg::RegKey::predef(root).open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{6F0C2B7E-8E4B-4D47-9A0B-6C1D3B5E2A91}_is1").ok()?;
        let dir: String = key.get_value("InstallLocation").ok()?;
        Some(dir.trim_end_matches('\\').eq_ignore_ascii_case(here.to_string_lossy().trim_end_matches('\\')))
    };
    if entry(HKEY_LOCAL_MACHINE) == Some(true) {
        return true;
    }
    if entry(HKEY_CURRENT_USER) == Some(true) {
        return false;
    }
    let exe = here.to_string_lossy().to_lowercase();
    ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .any(|pf| exe.starts_with(&pf.to_lowercase()))
}

/// Start the downloaded installer silently. It closes ClipTool, updates it in place and
/// starts the new version (see [Run] in packaging/ClipTool.iss).
pub fn launch_installer(setup: Setup) -> Result<Installer, String> {
    let Setup { path, lock } = setup;
    let all = installed_for_all_users();
    let scope = if all { "/ALLUSERS" } else { "/CURRENTUSER" };
    let args = ["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/UPDATE=1", scope];
    log::info!("starting installer {} {}", path.display(), args.join(" "));
    let child = start_locked(&path, lock, &args).map_err(|e| format!("Installer konnte nicht starten ({e})"))?;
    Ok(Installer { child, name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(), asks: all })
}

/// The installer that was started.
pub struct Installer {
    child: std::process::Child,
    name: String,
    /// It asks for administrator rights first (and starts itself a second time with them).
    asks: bool,
}

impl Installer {
    /// Wait until it really installs. An error if it ended before that, say because nobody allowed it:
    /// then ClipTool must not end either.
    pub fn wait_started(&mut self) -> Result<(), String> {
        // (Windows takes its question back after two minutes.)
        let until = std::time::Instant::now() + Duration::from_secs(if self.asks { 180 } else { 2 });
        loop {
            match self.child.try_wait() {
                Ok(Some(s)) if s.success() => return Ok(()),
                Ok(Some(s)) => return Err(crate::i18n::tf("update_not_started", &[("e", &s.code().unwrap_or(-1).to_string())])),
                _ => {}
            }
            if self.asks && copies(&self.name) > 1 {
                return Ok(());
            }
            if std::time::Instant::now() > until {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// How many processes have this file name.
fn copies(name: &str) -> usize {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut n = 0;
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return 0 };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            n += String::from_utf16_lossy(&e.szExeFile[..len]).eq_ignore_ascii_case(name) as usize;
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    n
}

/// Start `path` and hand it the lock: it stays locked as long as that program runs, also after
/// ClipTool has ended. (For all users, the installer starts itself again as administrator, from
/// the same file.)
fn start_locked(path: &Path, lock: std::fs::File, args: &[&str]) -> Result<std::process::Child, String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
    unsafe { SetHandleInformation(HANDLE(lock.as_raw_handle()), HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) }.map_err(|e| e.to_string())?;
    let child = std::process::Command::new(path).args(args).spawn().map_err(|e| e.to_string())?;
    std::mem::forget(lock); // and until ClipTool ends in any case
    Ok(child)
}

#[cfg(test)]
mod check_tests {
    use super::*;

    #[test]
    fn github_says_how_long_to_wait() {
        let headers = |list: &'static [(&'static str, &'static str)]| {
            move |name: &str| list.iter().find(|(n, _)| *n == name).map(|(_, v)| v.to_string())
        };
        let now = 1_000_000;
        // Out of requests: until the limit starts anew.
        let out = headers(&[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "1001800")]);
        assert_eq!(limit_wait(403, &out, now), Some(Duration::from_secs(1800)));
        assert_eq!(limit_wait(429, &out, now), Some(Duration::from_secs(1800)));
        assert_eq!(limit_wait(403, &out, 1_002_000), Some(Duration::ZERO), "over already");
        // "retry-after" counts first.
        let after = headers(&[("retry-after", " 60 "), ("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "1001800")]);
        assert_eq!(limit_wait(403, &after, now), Some(Duration::from_secs(60)));
        // Not the limit, or nothing said: the usual pause.
        let left = headers(&[("x-ratelimit-remaining", "12"), ("x-ratelimit-reset", "1001800")]);
        assert_eq!(limit_wait(403, &left, now), None);
        assert_eq!(limit_wait(403, &headers(&[]), now), None);
        assert_eq!(limit_wait(404, &out, now), None);
        assert_eq!(limit_wait(500, &after, now), None);
        assert_eq!(limit_wait(403, &headers(&[("retry-after", "soon")]), now), None);
    }

    #[test]
    fn a_failed_look_is_tried_again_soon() {
        let min = |m: u64| Duration::from_secs(60 * m);
        assert_eq!(next_look(0, None), min(360));
        assert_eq!(next_look(0, Some(min(30))), min(360), "worked: what GitHub said before does not count");
        assert_eq!([1, 2, 3, 4, 100].map(|f| next_look(f, None)), [min(5), min(15), min(60), min(60), min(60)]);
        // GitHub's limit: not before it starts anew, but at most the usual 6 hours.
        assert_eq!(next_look(1, Some(min(42))), min(42));
        assert_eq!(next_look(3, Some(min(1))), min(60));
        assert_eq!(next_look(1, Some(min(10_000))), min(360));
    }
}

#[cfg(test)]
mod lock_tests {
    use super::*;

    /// Nobody allowed it: the update says so, and ClipTool goes on.
    #[test]
    fn an_installer_that_ends_at_once() {
        let start = |args: &[&str]| std::process::Command::new("cmd").args(args).spawn().unwrap();
        let of = |child, asks| Installer { child, name: "cliptool-no-such-installer.exe".into(), asks };
        assert!(of(start(&["/c", "exit 5"]), true).wait_started().unwrap_err().contains('5'));
        assert!(of(start(&["/c", "exit 0"]), true).wait_started().is_ok());
        // Without a question it counts as started after a moment.
        let mut i = of(start(&["/c", "ping -n 6 127.0.0.1 >nul"]), false);
        let t = std::time::Instant::now();
        assert!(i.wait_started().is_ok() && t.elapsed() < Duration::from_secs(4));
        let _ = i.child.kill();
        assert!(copies("cargo-no-such.exe") == 0 && copies("explorer.exe") > 0);
    }

    #[test]
    fn a_checked_installer_cannot_be_swapped() {
        let dir = std::env::temp_dir().join(format!("cliptool-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("setup.exe");
        std::fs::write(&p, b"abc").unwrap();
        let (lock, hash) = lock_and_hash(&p).unwrap();
        assert_eq!(hash, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert!(std::fs::write(&p, b"evil").is_err());
        assert!(std::fs::rename(&p, dir.join("other.exe")).is_err());
        assert!(std::fs::remove_file(&p).is_err());
        assert!(std::fs::rename(&dir, dir.with_extension("moved")).is_err());
        // Others can still read it (and so run it).
        assert_eq!(std::fs::read(&p).unwrap(), b"abc");
        drop(lock);
        std::fs::write(&p, b"free again").unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A real Inno Setup installer starts from the locked file and finishes.
    /// CLIPTOOL_TEST_SETUP=<setup.exe that takes a few seconds> CLIPTOOL_TEST_DIR=<where it installs to>
    #[test]
    #[ignore]
    fn inno_setup_from_the_locked_file() {
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        let p = PathBuf::from(std::env::var("CLIPTOOL_TEST_SETUP").unwrap());
        let dir = PathBuf::from(std::env::var("CLIPTOOL_TEST_DIR").unwrap());
        let (lock, _) = lock_and_hash(&p).unwrap();
        let raw = lock.as_raw_handle();
        let to = format!("/DIR={}", dir.display());
        start_locked(&p, lock, &["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CURRENTUSER", &to]).unwrap();
        drop(unsafe { std::fs::File::from_raw_handle(raw) });
        let (begin, mut locked) = (std::time::Instant::now(), 0);
        while !dir.join("installed.txt").exists() {
            assert!(begin.elapsed() < Duration::from_secs(60), "not installed");
            assert!(std::fs::rename(&p, p.with_extension("other")).is_err(), "swapped while it ran");
            locked += 1;
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("installed after {:?}, {locked} tries to swap it failed", begin.elapsed());
        assert!(locked > 5);
    }

    /// The started program keeps the lock, also when ClipTool is gone (here: closed its own).
    #[test]
    fn the_installer_stays_locked_while_it_runs() {
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        let dir = std::env::temp_dir().join(format!("cliptool-lock2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("setup.exe");
        let system = std::env::var("SystemRoot").unwrap();
        std::fs::copy(Path::new(&system).join("System32").join("ping.exe"), &p).unwrap();
        let (lock, _) = lock_and_hash(&p).unwrap();
        let raw = lock.as_raw_handle();
        start_locked(&p, lock, &["-n", "4", "127.0.0.1"]).unwrap();
        drop(unsafe { std::fs::File::from_raw_handle(raw) }); // as if ClipTool had ended
        std::thread::sleep(Duration::from_millis(300));
        assert!(std::fs::rename(&p, dir.join("other.exe")).is_err(), "still locked by the program itself");
        assert!(std::fs::write(&p, b"evil").is_err() && std::fs::remove_file(&p).is_err());
        let until = std::time::Instant::now() + Duration::from_secs(15);
        while std::fs::remove_file(&p).is_err() {
            assert!(std::time::Instant::now() < until, "free once the program has ended");
            std::thread::sleep(Duration::from_millis(200));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

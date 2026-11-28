//! Updates from GitHub Releases: look for a newer release, download its installer,
//! check the SHA-256 that GitHub publishes for the file, then run the installer.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::util::{exe_dir, wide};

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

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .user_agent(concat!("ClipTool/", env!("CARGO_PKG_VERSION")))
        .build()
}

/// Version of this build. CLIPTOOL_FAKE_VERSION pretends an older one (for tests of the update path).
pub fn current_version() -> String {
    std::env::var("CLIPTOOL_FAKE_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string())
}

fn parse(v: &str) -> Vec<u64> {
    v.trim_start_matches(['v', 'V']).split(['.', '-']).map_while(|p| p.parse().ok()).collect()
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    parse(candidate) > parse(current)
}

/// The newest release if it is newer than this build.
pub fn check() -> Result<Option<UpdateInfo>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let rel: Release = agent()
        .get(&url)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?
        .into_json()
        .map_err(|e| e.to_string())?;
    if rel.draft || rel.prerelease || !is_newer(&rel.tag_name, &current_version()) {
        return Ok(None);
    }
    let asset = rel
        .assets
        .into_iter()
        .find(|a| a.name.starts_with("ClipTool-Setup-") && a.name.ends_with(".exe"))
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

/// Download the installer to %TEMP%\ClipTool-Update and verify its SHA-256.
pub fn download(info: &UpdateInfo, mut progress: impl FnMut(u64, u64)) -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("ClipTool-Update");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(&info.name);
    let resp = agent().get(&info.url).call().map_err(|e| e.to_string())?;
    let mut reader = resp.into_reader();
    let mut file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        progress(done, info.size);
    }
    drop(file);
    let got = format!("{:x}", hasher.finalize());
    if got != info.sha256 {
        let _ = std::fs::remove_file(&path);
        log::error!("update checksum mismatch: expected {}, got {got}", info.sha256);
        return Err(crate::i18n::t("update_hash").into());
    }
    log::info!("update {} downloaded and verified ({done} bytes)", info.version);
    Ok(path)
}

/// True when running from an installation (not from a build folder).
pub fn is_installed() -> bool {
    exe_dir().join("unins000.exe").is_file()
}

fn installed_for_all_users() -> bool {
    let exe = exe_dir().to_string_lossy().to_lowercase();
    ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .any(|pf| exe.starts_with(&pf.to_lowercase()))
}

/// Start the downloaded installer silently. It closes ClipTool, updates it in place and
/// starts the new version (see [Run] in packaging/ClipTool.iss).
pub fn launch_installer(path: &Path) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let scope = if installed_for_all_users() { "/ALLUSERS" } else { "/CURRENTUSER" };
    let params = format!("/SILENT /SUPPRESSMSGBOXES /NORESTART /UPDATE=1 {scope}");
    log::info!("starting installer {} {params}", path.display());
    let file = wide(path.as_os_str());
    let args = wide(&params);
    let verb = wide("open");
    let r = unsafe {
        ShellExecuteW(HWND::default(), PCWSTR(verb.as_ptr()), PCWSTR(file.as_ptr()), PCWSTR(args.as_ptr()),
                      PCWSTR::null(), SW_SHOWNORMAL)
    };
    // ShellExecute returns a value > 32 on success.
    if r.0 as isize > 32 { Ok(()) } else { Err(format!("Installer konnte nicht starten ({})", r.0 as isize)) }
}

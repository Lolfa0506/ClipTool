//! Recognize the game in the foreground and give it a readable name.
//!
//! A foreground program counts as a game if it is a known game, lives in a game
//! launcher's install folder (Steam, Epic, Riot, ...), or fills its whole monitor
//! (fullscreen / borderless) and is not a browser, player or other everyday app.

use std::path::Path;

use windows::Win32::Foundation::{CloseHandle, HWND, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsZoomed, GWL_STYLE, WS_CAPTION,
};
use windows::core::PWSTR;

use crate::util::safe_filename;

#[derive(Clone, Debug)]
pub struct Game {
    pub name: String,
    pub pid: u32,
    pub hwnd: isize,
}

/// exe name (lower case, without .exe) -> display name
const KNOWN: &[(&str, &str)] = &[
    ("valorant-win64-shipping", "VALORANT"),
    ("cs2", "Counter-Strike 2"),
    ("csgo", "CS GO"),
    ("fortniteclient-win64-shipping", "Fortnite"),
    ("r5apex", "Apex Legends"),
    ("r5apex_dx12", "Apex Legends"),
    ("league of legends", "League of Legends"),
    ("rocketleague", "Rocket League"),
    ("gta5", "GTA V"),
    ("gta5_enhanced", "GTA V"),
    ("rdr2", "Red Dead Redemption 2"),
    ("overwatch", "Overwatch 2"),
    ("rainbowsix", "Rainbow Six Siege"),
    ("rainbowsix_be", "Rainbow Six Siege"),
    ("cod", "Call of Duty"),
    ("cod24-cod", "Call of Duty"),
    ("modernwarfare", "Call of Duty"),
    ("javaw", "Minecraft"),
    ("minecraft.windows", "Minecraft"),
    ("eldenring", "Elden Ring"),
    ("dota2", "Dota 2"),
    ("pubg", "PUBG"),
    ("tslgame", "PUBG"),
    ("destiny2", "Destiny 2"),
    ("deadlock", "Deadlock"),
    ("marvel-win64-shipping", "Marvel Rivals"),
    ("thefinals", "THE FINALS"),
    ("escapefromtarkov", "Escape from Tarkov"),
    ("cyberpunk2077", "Cyberpunk 2077"),
    ("bf2042", "Battlefield 2042"),
    ("bf6", "Battlefield 6"),
    ("eafc25", "EA SPORTS FC 25"),
    ("eafc26", "EA SPORTS FC 26"),
    ("robloxplayerbeta", "Roblox"),
    ("hearthstone", "Hearthstone"),
    ("wow", "World of Warcraft"),
    ("diablo iv", "Diablo IV"),
    ("helldivers2", "Helldivers 2"),
    ("palworld-win64-shipping", "Palworld"),
    ("rust", "Rust"),
    ("re4", "Resident Evil 4"),
];

/// Everyday programs that can be fullscreen but are no game.
const NOT_GAMES: &[&str] = &[
    "explorer", "chrome", "msedge", "firefox", "opera", "opera_gx", "brave", "vivaldi", "arc", "discord", "spotify",
    "steam", "steamwebhelper", "epicgameslauncher", "battle.net", "riotclientux", "riotclientservices", "riot client", "eadesktop",
    "upc", "galaxyclient", "obs64", "obs32", "vlc", "mpc-hc64", "mpc-be64", "wmplayer", "potplayermini64",
    "code", "devenv", "cliptool", "applicationframehost", "searchhost", "shellexperiencehost", "startmenuexperiencehost",
    "textinputhost", "lockapp", "taskmgr", "notepad", "winword", "excel", "powerpnt", "outlook", "olk", "teams",
    "ms-teams", "slack", "zoom", "whatsapp", "telegram", "mspaint", "photos", "video.ui", "microsoft.media.player",
    "netflix", "powershell", "windowsterminal", "cmd", "conhost", "claude", "nvidia app", "nvcontainer",
    // Launchers, overlays and tools that come from a launcher's folder or fill the screen for a moment.
    "leagueclient", "leagueclientux", "leagueclientuxrender", "riotclientcrashhandler", "vgtray", "nvidia overlay", "nvidia share",
    "epicwebhelper", "eosoverlayrenderer-win64-shipping", "easyanticheat", "gamebar", "gamebarftserver", "xboxpcapp", "gamingservices",
    "overwolf", "overwolfbrowser", "medal", "medalencoder", "sharex", "lightshot", "snippingtool", "screenclippinghost", "greenshot",
    "soundpad", "wallpaper32", "wallpaper64", "losslessscaling", "rainmeter", "lively", "screensketch", "logonui",
];

/// Launcher install folders: the folder right after the marker is the game name.
const LAUNCHER_DIRS: &[&str] = &[
    "\\steamapps\\common\\", "\\epic games\\", "\\riot games\\", "\\xboxgames\\", "\\gog games\\",
    "\\gog galaxy\\games\\", "\\ea games\\", "\\ubisoft game launcher\\games\\", "\\battle.net\\games\\",
];

pub fn exe_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

pub fn process_alive(pid: u32) -> bool {
    const STILL_ACTIVE: u32 = 259;
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code).is_ok();
        let _ = CloseHandle(h);
        ok && code == STILL_ACTIVE
    }
}

fn fills_monitor(hwnd: HWND) -> bool {
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        // (WS_CAPTION is two bits: WS_BORDER alone is a thin line, no title bar.)
        let caption = (GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_CAPTION.0) == WS_CAPTION.0;
        covers_monitor(r, mi.rcMonitor, IsZoomed(hwnd).as_bool(), caption)
    }
}

/// Whether a window (`window`: its rectangle on the screen) covers its whole monitor as a fullscreen or borderless
/// game does.
fn covers_monitor(window: RECT, monitor: RECT, maximized: bool, caption: bool) -> bool {
    // A maximized program with a title bar is no fullscreen game: on a monitor without a taskbar (a second screen, a
    // taskbar that hides itself) its frame hangs a few pixels over every edge, so its rectangle covers the monitor
    // as well. Games in borderless or exclusive fullscreen have no title bar; the ones that maximize such a window
    // (or keep the maximized state from before) still count.
    if maximized && caption {
        return false;
    }
    let (r, m) = (window, monitor);
    r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
}

/// Title of a window (of another program: Windows answers without asking it).
fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) }.clamp(0, buf.len() as i32) as usize;
    String::from_utf16_lossy(&buf[..n])
}

/// Java runs Minecraft, but also everyday programs (Ghidra, JDownloader, ...): Minecraft has its name in the
/// window's title (also in mod clients: "Badlion Minecraft Client", Lunar Client), or fills the screen, or its
/// Java comes with a launcher (modpacks give the window titles of their own). `path_lower`: of javaw.exe.
fn is_minecraft(title: &str, path_lower: &str, fullscreen: bool) -> bool {
    const LAUNCHERS: [&str; 12] = ["minecraft", "4297127d64ec6", ".lunarclient", "curseforge", "tlauncher", "prismlauncher", "multimc",
                                   "modrinth", "atlauncher", "gdlauncher", "feather", "labymod"];
    let t = title.to_lowercase();
    fullscreen || t.contains("minecraft") || t.contains("lunar client") || LAUNCHERS.iter().any(|l| path_lower.contains(l))
}

fn launcher_name(path_lower: &str, path: &str) -> Option<String> {
    for marker in LAUNCHER_DIRS {
        // (Lower case of ASCII letters only: the places in both texts are the same.)
        if let Some(rest) = path_lower.find(marker).and_then(|pos| path.get(pos + marker.len()..)) {
            let folder = rest.split('\\').next().unwrap_or("");
            if !folder.is_empty() && rest.contains('\\') {
                return Some(folder.to_string());
            }
        }
    }
    None
}

/// The game in the foreground, if there is one.
pub fn foreground_game() -> Option<Game> {
    if let Some(h) = crate::util::test_env("CLIPTOOL_TEST_GAME") {
        // Automated tests: this window is the game.
        let hwnd = h.parse().ok()?;
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut pid)) };
        let name = crate::util::test_env("CLIPTOOL_TEST_GAME_NAME").unwrap_or_else(|| "Testspiel".into());
        return (pid != 0).then(|| Game { name, pid, hwnd });
    }
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let path = exe_path(pid)?;
    let lower = path.to_ascii_lowercase();
    let stem = Path::new(&lower).file_stem()?.to_string_lossy().into_owned();
    if NOT_GAMES.contains(&stem.as_str()) {
        return None;
    }
    let known = KNOWN.iter().find(|(k, _)| *k == stem).filter(|_| stem != "javaw" || is_minecraft(&window_title(hwnd), &lower, fills_monitor(hwnd)));
    let name = if let Some((_, n)) = known {
        n.to_string()
    } else if let Some(n) = launcher_name(&lower, &path) {
        n
    } else if fills_monitor(hwnd) && !lower.contains("\\windows\\") && !lower.contains("\\windowsapps\\microsoft.") {
        let orig = Path::new(&path).file_stem()?.to_string_lossy().into_owned();
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let re = RE.get_or_init(|| regex::Regex::new(r"(?i)(-Win64)?-Shipping$|_x64$|_dx1[12]$").unwrap());
        re.replace(&orig, "").to_string()
    } else {
        return None;
    };
    let name = safe_filename(&name);
    (!name.is_empty()).then(|| Game { name, pid, hwnd: hwnd.0 as isize })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_is_minecraft_only_with_its_title_or_fullscreen() {
        let jdk = r"c:\program files\java\jdk-21\bin\javaw.exe";
        assert!(is_minecraft("Minecraft 1.21.4", jdk, false) && is_minecraft("Minecraft* 1.20.1 - Multiplayer (3rd-party Server)", jdk, false));
        assert!(is_minecraft("Badlion Minecraft Client v4 (1.8.9)", jdk, false) && is_minecraft("Lunar Client (1.8.9-abc/master)", jdk, false));
        assert!(is_minecraft("Any title", jdk, true));
        // Modpacks with titles of their own: the Java of the launcher.
        assert!(is_minecraft("All the Mods 9", r"c:\users\x\appdata\roaming\.minecraft\runtime\java-runtime-gamma\bin\javaw.exe", false));
        assert!(is_minecraft("RLCraft", r"c:\users\x\curseforge\minecraft\install\runtime\bin\javaw.exe", false));
        assert!(is_minecraft("Pack", r"c:\users\x\appdata\roaming\prismlauncher\java\bin\javaw.exe", false));
        // Other Java programs in a window.
        let jd = r"c:\users\x\appdata\local\jdownloader 2.0\jre\bin\javaw.exe";
        assert!(!is_minecraft("CodeBrowser: project", jdk, false) && !is_minecraft("JDownloader 2", jd, false) && !is_minecraft("", jdk, false));
        assert_eq!(KNOWN.iter().find(|(k, _)| *k == "javaw").map(|(_, n)| *n), Some("Minecraft"));
    }

    #[test]
    fn a_maximized_program_is_no_fullscreen_game() {
        let rect = |left, top, right, bottom| RECT { left, top, right, bottom };
        let (main, second) = (rect(0, 0, 1920, 1080), rect(1920, 0, 4480, 1440));
        // Borderless and exclusive fullscreen, on either monitor, also a captionless window that is maximized.
        assert!(covers_monitor(main, main, false, false) && covers_monitor(second, second, false, false));
        assert!(covers_monitor(main, main, true, false));
        // A fullscreen game that kept its title bar style (the picture covers it), and one sized a bit larger.
        assert!(covers_monitor(main, main, false, true) && covers_monitor(rect(-8, -31, 1928, 1088), main, false, true));
        // Maximized programs: their frame hangs over the edges of a monitor without a taskbar.
        assert!(!covers_monitor(rect(1912, -8, 4488, 1448), second, true, true));
        assert!(!covers_monitor(rect(-8, -8, 1928, 1088), main, true, true));
        // With a taskbar, and a game in a window.
        assert!(!covers_monitor(rect(-8, -8, 1928, 1040), main, true, true));
        assert!(!covers_monitor(rect(100, 100, 1380, 820), main, false, true) && !covers_monitor(rect(0, 0, 1280, 720), main, false, false));
    }
}

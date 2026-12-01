//! Monitors as ffmpeg's ddagrab sees them (DXGI outputs of the first graphics adapter)
//! and the automatic bitrate.

use serde::Serialize;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowDisplayAffinity, IsIconic, IsWindow, IsWindowVisible};

#[derive(Serialize, Clone, Debug)]
pub struct Output {
    /// ddagrab output_idx
    pub index: u32,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
    #[serde(skip)]
    monitor: isize,
}

/// ddagrab enumerates the outputs of the adapter its D3D11 device runs on (adapter 0).
pub fn outputs() -> Vec<Output> {
    let mut list = Vec::new();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return list };
        let Ok(adapter) = factory.EnumAdapters1(0) else { return list };
        let mut i = 0;
        while let Ok(out) = adapter.EnumOutputs(i) {
            if let Ok(d) = out.GetDesc() {
                let r = d.DesktopCoordinates;
                list.push(Output {
                    index: i,
                    width: (r.right - r.left).max(0) as u32,
                    height: (r.bottom - r.top).max(0) as u32,
                    primary: r.left == 0 && r.top == 0,
                    monitor: d.Monitor.0 as isize,
                });
            }
            i += 1;
        }
    }
    list
}

/// ddagrab index of the monitor that shows `hwnd`.
pub fn output_for_window(hwnd: isize) -> Option<u32> {
    let mon = unsafe { MonitorFromWindow(HWND(hwnd as *mut _), MONITOR_DEFAULTTONEAREST) };
    outputs().into_iter().find(|o| o.monitor == mon.0 as isize).map(|o| o.index)
}

pub fn primary_output() -> Option<u32> {
    outputs().into_iter().find(|o| o.primary).map(|o| o.index)
}

pub fn size_of(index: u32) -> (u32, u32) {
    outputs().into_iter().find(|o| o.index == index).map(|o| (o.width, o.height)).unwrap_or((1920, 1080))
}

/// Bitrate cap in Mbit/s for a frame rate and resolution: 1080p60 = 40, 1440p60 ≈ 60,
/// 1080p144 ≈ 80, 4K60 ≈ 115. Same formula as autoBitrate() in ui/app.js.
pub fn auto_bitrate(fps: u32, width: u32, height: u32) -> u32 {
    let pixels = (width.max(1) * height.max(1)) as f64 / (1920.0 * 1080.0);
    let mbit = 40.0 * (fps.max(1) as f64 / 60.0).powf(0.8) * pixels.powf(0.75);
    ((mbit / 5.0).round() * 5.0).clamp(10.0, 200.0) as u32
}

pub fn window_alive(hwnd: isize) -> bool {
    unsafe { IsWindow(HWND(hwnd as *mut _)).as_bool() }
}

pub fn minimized(hwnd: isize) -> bool {
    unsafe { IsIconic(HWND(hwnd as *mut _)).as_bool() }
}

pub fn visible(hwnd: isize) -> bool {
    unsafe { IsWindowVisible(HWND(hwnd as *mut _)).as_bool() }
}

/// The program has excluded its window from every recording. (VALORANT's anti-cheat does that now and
/// then, until the game is restarted. That is for the game to decide: ClipTool only says so.)
pub fn capture_blocked(hwnd: isize) -> bool {
    let mut affinity = 0u32;
    unsafe { GetWindowDisplayAffinity(HWND(hwnd as *mut _), &mut affinity) }.is_ok() && affinity != 0
}

/// Size of the window's content area.
pub fn window_size(hwnd: isize) -> Option<(u32, u32)> {
    let mut r = RECT::default();
    unsafe { GetClientRect(HWND(hwnd as *mut _), &mut r).ok()? };
    let (w, h) = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
    (w > 0 && h > 0).then_some((w, h))
}

/// Another size, not just a few pixels: VALORANT is 2 pixels lower as long as another program is in front.
pub fn resized(a: (u32, u32), b: (u32, u32)) -> bool {
    let differs = |a: u32, b: u32| a.abs_diff(b) * 250 > a.max(b);
    differs(a.0, b.0) || differs(a.1, b.1)
}

/// The program of this window is in front.
pub fn in_front(hwnd: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    if let Some(game) = crate::util::test_env("CLIPTOOL_TEST_GAME") {
        return game == hwnd.to_string(); // (the window of a test never takes the keyboard)
    }
    let (mut mine, mut front) = (0u32, 0u32);
    unsafe {
        GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut mine));
        GetWindowThreadProcessId(windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow(), Some(&mut front));
    }
    mine != 0 && mine == front
}

/// Screen rectangle (left, top, right, bottom) of the monitor showing `hwnd`, or of the main monitor.
pub fn monitor_rect(hwnd: Option<isize>) -> (i32, i32, i32, i32) {
    unsafe {
        let h = HWND(hwnd.unwrap_or(0) as *mut _);
        let mon = MonitorFromWindow(h, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let r = mi.rcMonitor;
            (r.left, r.top, r.right, r.bottom)
        } else {
            (0, 0, 1920, 1080)
        }
    }
}

/// Windows HDR is on for this ddagrab output (the desktop runs in HDR10).
pub fn is_hdr(index: u32) -> bool {
    use windows::core::Interface;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
    use windows::Win32::Graphics::Dxgi::IDXGIOutput6;
    if crate::util::test_env("CLIPTOOL_FAKE_HDR").is_some() {
        return true;
    }
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return false };
        let Ok(adapter) = factory.EnumAdapters1(0) else { return false };
        let Ok(out) = adapter.EnumOutputs(index) else { return false };
        let Ok(o6) = out.cast::<IDXGIOutput6>() else { return false };
        o6.GetDesc1().map(|d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020).unwrap_or(false)
    }
}
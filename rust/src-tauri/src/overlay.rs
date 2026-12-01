//! Small "clip saved" box on top of the game. It never takes the focus (a focus change can
//! minimize fullscreen games) and lets mouse clicks pass through.
//!
//! A plain window, drawn here and only there while it shows something: a web page for it would
//! keep a whole browser in memory next to the game.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GdiFlush, GetTextExtentPoint32W,
    MonitorFromWindow, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    BLENDFUNCTION, DIB_RGB_COLORS, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HBITMAP, HDC, HFONT,
    MONITOR_DEFAULTTOPRIMARY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, PeekMessageW, RegisterClassExW, SetWindowPos, TranslateMessage,
    UpdateLayeredWindow, HWND_TOPMOST, MSG, PM_REMOVE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, ULW_ALPHA, WNDCLASSEXW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::display;

/// Sizes at 100 % scaling.
const MAX_WIDTH: f32 = 460.0;
const HEIGHT: f32 = 38.0;
/// Distance to the edge of the screen; the box sits in a band of 60 at the top.
const MARGIN: f32 = 26.0;
const TOP: f32 = 24.0 + (60.0 - HEIGHT) / 2.0;
const FADE: Duration = Duration::from_millis(180);
/// How long it can be read, and when it is gone.
const SHOW: Duration = Duration::from_millis(2300);
const END: Duration = Duration::from_millis(2300 + 180);

/// Counts the texts shown: a newer one takes the place of the older.
static SHOWN: AtomicU32 = AtomicU32::new(0);

/// Show `text` for a moment in the top right corner of the monitor with the game (or the main monitor).
pub fn show(text: &str, game_window: Option<isize>) {
    let turn = SHOWN.fetch_add(1, Ordering::SeqCst) + 1;
    let text = text.to_string();
    let started = std::thread::Builder::new().name("overlay".into()).spawn(move || {
        if let Err(e) = unsafe { run(&text, game_window, turn) } {
            log::warn!("overlay: {e}");
        }
    });
    if let Err(e) = started {
        log::warn!("overlay: {e}");
    }
}

unsafe extern "system" fn window_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, msg, w, l)
}

const CLASS: PCWSTR = w!("ClipToolOverlay");

unsafe fn register() {
    static DONE: OnceLock<()> = OnceLock::new();
    DONE.get_or_init(|| {
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&class);
    });
}

/// The window, from its creation to its end (or until a newer text came).
unsafe fn run(text: &str, game_window: Option<isize>, turn: u32) -> windows::core::Result<()> {
    register();
    let scale = scale_of(game_window);
    let pic = Picture::new(text, scale)?;
    let (_, top, right, _) = display::monitor_rect(game_window);
    let x = right - pic.w - (MARGIN * scale) as i32;
    let y = top + (TOP * scale) as i32;
    let h = CreateWindowExW(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST, CLASS,
                            w!("ClipTool Overlay"), WS_POPUP, x, y, pic.w, pic.h, None, None, GetModuleHandleW(None)?, None)?;
    let begin = Instant::now();
    let mut shown = false;
    let mut last = -1.0f32;
    while begin.elapsed() < END && SHOWN.load(Ordering::SeqCst) == turn {
        let t = begin.elapsed();
        // Fades in while it comes down a little, and fades out again.
        let rest = if t < SHOW { 1.0 } else { 1.0 - (t - SHOW).as_secs_f32() / FADE.as_secs_f32() };
        let p = (t.as_secs_f32() / FADE.as_secs_f32()).min(rest).clamp(0.0, 1.0);
        let p = 1.0 - (1.0 - p) * (1.0 - p);
        if p != last {
            last = p;
            let at = POINT { x, y: y - ((1.0 - p) * 6.0 * scale) as i32 };
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: (p * 255.0) as u8, AlphaFormat: AC_SRC_ALPHA as u8 };
            let size = SIZE { cx: pic.w, cy: pic.h };
            let zero = POINT::default();
            let r = UpdateLayeredWindow(h, HDC::default(), Some(&at), Some(&size), pic.dc, Some(&zero), COLORREF(0), Some(&blend), ULW_ALPHA);
            if let Err(e) = r {
                let _ = DestroyWindow(h);
                return Err(e);
            }
        }
        if !shown {
            shown = true;
            let _ = SetWindowPos(h, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        // Smooth while it moves, otherwise only to notice a newer text.
        std::thread::sleep(Duration::from_millis(if p < 1.0 { 10 } else { 30 }));
    }
    let _ = DestroyWindow(h);
    Ok(())
}

unsafe fn scale_of(window: Option<isize>) -> f32 {
    let mon = MonitorFromWindow(HWND(window.unwrap_or(0) as *mut c_void), MONITOR_DEFAULTTOPRIMARY);
    let (mut x, mut y) = (96u32, 96u32);
    let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    (x as f32 / 96.0).clamp(0.5, 8.0)
}

/// A 32-bit picture in a device context.
struct Picture {
    dc: HDC,
    bitmap: HBITMAP,
    pixels: *mut u32,
    w: i32,
    h: i32,
}

impl Drop for Picture {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bitmap);
        }
    }
}

impl Picture {
    unsafe fn empty(w: i32, h: i32) -> windows::core::Result<Picture> {
        let dc = CreateCompatibleDC(HDC::default());
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top row first
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        match CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bitmap) if !bits.is_null() => {
                SelectObject(dc, bitmap);
                Ok(Picture { dc, bitmap, pixels: bits as *mut u32, w, h })
            }
            Ok(_) => {
                let _ = DeleteDC(dc);
                Err(windows::core::Error::from_win32())
            }
            Err(e) => {
                let _ = DeleteDC(dc);
                Err(e)
            }
        }
    }

    unsafe fn pixels(&mut self) -> &mut [u32] {
        std::slice::from_raw_parts_mut(self.pixels, (self.w * self.h) as usize)
    }

    /// The box with its dot and `text`, in premultiplied BGRA.
    unsafe fn new(text: &str, scale: f32) -> windows::core::Result<Picture> {
        let px = |v: f32| (v * scale).round() as i32;
        // The letters are drawn bigger and scaled down: smoother than Windows draws them in this size.
        let k = if scale < 2.0 { 4 } else { 2 };
        let font = Font(CreateFontW((-13.0 * scale * k as f32).round() as i32, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 4, 0, w!("Segoe UI")));
        let mut wide: Vec<u16> = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().encode_utf16().collect();
        if wide.is_empty() {
            wide.push(b' ' as u16);
        }
        // How wide the text is.
        let mut size = SIZE::default();
        {
            let probe = Picture::empty(1, 1)?;
            let old = SelectObject(probe.dc, font.0);
            let _ = GetTextExtentPoint32W(probe.dc, &wide, &mut size);
            SelectObject(probe.dc, old);
        }
        let (left, pad) = (px(14.0 + 8.0 + 10.0), px(16.0));
        let w = (left + (size.cx + k - 1) / k + 1 + pad).clamp(px(60.0), px(MAX_WIDTH));
        let h = px(HEIGHT);
        // White on black: how white a pixel is, is how much of it they cover.
        let mut letters = Picture::empty(w * k, h * k)?;
        let old = SelectObject(letters.dc, font.0);
        SetBkMode(letters.dc, TRANSPARENT);
        SetTextColor(letters.dc, COLORREF(0x00ff_ffff));
        let mut area = RECT { left: left * k, top: 0, right: (w - pad + 1) * k, bottom: h * k };
        DrawTextW(letters.dc, &mut wide, &mut area, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
        let _ = GdiFlush();
        SelectObject(letters.dc, old);
        let mut pic = Picture::empty(w, h)?;
        let mask = letters.pixels();
        for (i, p) in pic.pixels().iter_mut().enumerate() {
            let (x, y) = (i as i32 % w, i as i32 / w);
            let sum: u32 = (0..k).flat_map(|b| (0..k).map(move |a| ((y * k + b) * w * k + x * k + a) as usize)).map(|m| mask[m] >> 8 & 0xff).sum();
            *p = shade((x as f32 + 0.5) / scale, (y as f32 + 0.5) / scale, w as f32 / scale, h as f32 / scale, scale, sum as f32 / (255 * k * k) as f32);
        }
        Ok(pic)
    }
}

struct Font(HFONT);

impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.0);
        }
    }
}

/// Color of one point of the box (w x h), premultiplied BGRA. `letters`: how much of it the text covers.
fn shade(x: f32, y: f32, w: f32, h: f32, scale: f32, letters: f32) -> u32 {
    // Distance to the edge of the rounded box: negative inside.
    const R: f32 = 12.0;
    let (dx, dy) = ((x - w / 2.0).abs() - (w / 2.0 - R), (y - h / 2.0).abs() - (h / 2.0 - R));
    let edge = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - R;
    let cover = |d: f32| (0.5 - d * scale).clamp(0.0, 1.0);
    let inside = cover(edge);
    if inside == 0.0 {
        return 0;
    }
    // One color over the other: (red, green, blue, alpha), not premultiplied.
    let over = |b: [f32; 4], c: [f32; 3], a: f32| {
        let out = a + b[3] * (1.0 - a);
        if out <= 0.0 {
            return [0.0; 4];
        }
        let mix = |i: usize| (c[i] * a + b[i] * b[3] * (1.0 - a)) / out;
        [mix(0), mix(1), mix(2), out]
    };
    let mut c = [20.0, 20.0, 24.0, 0.9];
    c = over(c, [255.0; 3], 0.1 * cover(-edge - 1.0)); // the border
    let dot = (x - 18.0).hypot(y - h / 2.0);
    let red = [255.0, 82.0, 102.0];
    let glow = (-(dot * dot) / (2.0 * 5.0 * 5.0)).exp() * 0.6;
    c = over(c, red, glow);
    c = over(c, red, cover(dot - 4.0));
    c = over(c, [244.0, 244.0, 246.0], letters);
    let a = c[3] * inside;
    let part = |v: f32| (v * a + 0.5) as u32 & 0xff;
    ((a * 255.0 + 0.5) as u32) << 24 | part(c[0]) << 16 | part(c[1]) << 8 | part(c[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_the_box() {
        for (scale, text) in [(1.0, "Clip gespeichert · letzte 45 s"), (1.5, "Auto-Clip: Ace – größer & schöner"), (2.0, ""),
                              (1.0, "Ein sehr langer Text, der in keine Box passt und deshalb am Ende abgeschnitten werden muss, mit Punkten"), (1.25, "日本語 🎮")] {
            let mut p = unsafe { Picture::new(text, scale) }.unwrap();
            let (w, h) = (p.w, p.h);
            assert_eq!(h, (38.0 * scale).round() as i32);
            assert!(w <= (MAX_WIDTH * scale).round() as i32, "{w}");
            if let Ok(dir) = std::env::var("CLIPTOOL_OVERLAY_OUT") {
                let bytes: Vec<u8> = unsafe { p.pixels() }.iter().flat_map(|v| v.to_le_bytes()).collect();
                std::fs::write(format!("{dir}/{w}x{h}.bgra"), bytes).unwrap();
            }
            let px = unsafe { p.pixels() };
            let at = |x: i32, y: i32| px[(y * w + x) as usize];
            assert_eq!(at(0, 0), 0, "round corners");
            assert!((225..=240).contains(&(at(w / 2, 4) >> 24)), "see-through: {:x}", at(w / 2, 4));
            let dot = at((18.0 * scale) as i32, h / 2);
            assert!(dot >> 24 == 255 && dot >> 16 & 0xff > 240 && dot & 0xff < 120, "{dot:x}");
            // Premultiplied: no color is stronger than the alpha.
            assert!(px.iter().all(|p| (0..3).all(|i| p >> (8 * i) & 0xff <= p >> 24)));
            let white = px.iter().filter(|p| **p & 0x00ff_ffff > 0x00e0_e0e0 && **p & 0xff > 0xe0 && **p >> 8 & 0xff > 0xe0).count();
            assert_eq!(white > 20, !text.is_empty(), "{text}: {white}");
            // Nothing is drawn over the right edge.
            assert!((0..h).all(|y| at(w - (8.0 * scale) as i32, y) & 0xff < 0x60), "{text}");
        }
    }
}

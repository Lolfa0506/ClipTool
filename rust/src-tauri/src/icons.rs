//! Icons of programs for the mixer: the icon of a running exe file as a PNG data URL.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Mutex;

use base64::Engine;
use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::UI::Shell::SHDefExtractIconW;
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

/// Size the icons are taken in (shown smaller: sharp on screens with high DPI too).
const SIZE: u32 = 64;

/// Exe file (lower case) -> data URL, "" = it ran but had no icon. (A program that does not run is looked for again.)
static CACHE: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// The icons of those of `exes` that run now or ran before (exe files, lower case).
pub fn icons(exes: &[String]) -> HashMap<String, String> {
    let wanted: Vec<String> = exes.iter().map(|e| e.trim().to_lowercase())
        .filter(|e| e.ends_with(".exe") && e.len() <= 120).take(200).collect();
    let mut out = HashMap::new();
    let mut missing = Vec::new();
    {
        let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        for e in &wanted {
            match cache.as_ref().and_then(|m| m.get(e)) {
                Some(url) if !url.is_empty() => {
                    out.insert(e.clone(), url.clone());
                }
                Some(_) => {}
                None => missing.push(e.clone()),
            }
        }
    }
    if missing.is_empty() {
        return out;
    }
    let procs = crate::audio::processes();
    let mut found = Vec::new();
    for e in missing {
        let Some(path) = procs.iter().filter(|p| p.2 == e).find_map(|p| crate::games::exe_path(p.0)) else { continue };
        let url = icon_png(&path).map(|png| format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png)))
            .unwrap_or_default();
        if !url.is_empty() {
            out.insert(e.clone(), url.clone());
        }
        found.push((e, url));
    }
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let map = cache.get_or_insert_with(HashMap::new);
    if map.len() < 500 {
        map.extend(found);
    }
    out
}

/// The first icon of an exe file as PNG.
fn icon_png(path: &str) -> Option<Vec<u8>> {
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    let (w, h, rgba) = unsafe {
        let mut icon = HICON::default();
        SHDefExtractIconW(PCWSTR(wide.as_ptr()), 0, 0, Some(&mut icon), None, SIZE).ok().ok()?;
        if icon.is_invalid() {
            return None;
        }
        let px = icon_rgba(icon);
        let _ = DestroyIcon(icon);
        px?
    };
    let mut png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().ok()?;
        wr.write_image_data(&rgba).ok()?;
    }
    Some(png)
}

/// Pixels of an icon: (width, height, RGBA rows from the top). Icons without an alpha channel take it from their mask.
unsafe fn icon_rgba(icon: HICON) -> Option<(u32, u32, Vec<u8>)> {
    let mut info = ICONINFO::default();
    GetIconInfo(icon, &mut info).ok()?;
    let (color, mask) = (info.hbmColor, info.hbmMask);
    let out = (|| {
        if color.is_invalid() {
            return None; // (a black-and-white icon)
        }
        let mut bm = BITMAP::default();
        if GetObjectW(HGDIOBJ(color.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut BITMAP as *mut c_void)) == 0 {
            return None;
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight);
        if !(1..=256).contains(&w) || !(1..=256).contains(&h) {
            return None;
        }
        let dc = CreateCompatibleDC(HDC::default());
        let bits = |bmp: HBITMAP| {
            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // (rows from the top)
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut px = vec![0u8; (w * h * 4) as usize];
            let n = GetDIBits(dc, bmp, 0, h as u32, Some(px.as_mut_ptr() as *mut c_void), &mut bi, DIB_RGB_COLORS);
            (n == h).then_some(px)
        };
        let mut px = bits(color);
        if let Some(p) = px.as_mut() {
            if p.chunks(4).all(|c| c[3] == 0) {
                // Old icon: opaque where the mask is black.
                match (!mask.is_invalid()).then(|| bits(mask)).flatten() {
                    Some(m) => {
                        for i in 0..(w * h) as usize {
                            p[i * 4 + 3] = if m[i * 4] == 0 { 255 } else { 0 };
                        }
                    }
                    None => px = None,
                }
            }
        }
        let _ = DeleteDC(dc);
        let mut px = px?;
        for c in px.chunks_mut(4) {
            c.swap(0, 2); // BGRA -> RGBA
        }
        Some((w as u32, h as u32, px))
    })();
    if !color.is_invalid() {
        let _ = DeleteObject(HGDIOBJ(color.0));
    }
    if !mask.is_invalid() {
        let _ = DeleteObject(HGDIOBJ(mask.0));
    }
    out
}

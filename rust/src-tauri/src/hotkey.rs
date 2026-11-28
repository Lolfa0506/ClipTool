//! Global hotkey via Win32 RegisterHotKey (no keyboard hook, works while a game has focus).

use std::sync::mpsc;

use crate::i18n::{t, tf};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, PostThreadMessageW, MSG, WM_HOTKEY, WM_QUIT};

/// "ctrl+alt+f8" -> (modifiers, virtual key)
pub fn parse(hotkey: &str) -> Result<(HOT_KEY_MODIFIERS, u32), String> {
    let parts: Vec<String> =
        hotkey.split('+').map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()).collect();
    let (key, mods_part) = parts.split_last().ok_or_else(|| t("hotkey_empty").to_string())?;
    let mut mods = HOT_KEY_MODIFIERS(0);
    for m in mods_part {
        mods |= match m.as_str() {
            "alt" => MOD_ALT,
            "ctrl" | "control" => MOD_CONTROL,
            "shift" => MOD_SHIFT,
            "win" => MOD_WIN,
            other => return Err(tf("hotkey_bad_mod", &[("k", other)])),
        };
    }
    let named = |k: &str| -> Option<u32> {
        Some(match k {
            "space" => 0x20,
            "pageup" => 0x21,
            "pagedown" => 0x22,
            "end" => 0x23,
            "home" => 0x24,
            "left" => 0x25,
            "up" => 0x26,
            "right" => 0x27,
            "down" => 0x28,
            "print" | "printscreen" => 0x2C,
            "insert" => 0x2D,
            "delete" => 0x2E,
            "pause" => 0x13,
            "scrolllock" => 0x91,
            "tab" => 0x09,
            "enter" => 0x0D,
            "backspace" => 0x08,
            _ => return None,
        })
    };
    let vk = if let Some(vk) = named(key) {
        vk
    } else if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n)) {
        0x70 + n - 1
    } else if let Some(n) = key.strip_prefix("num").and_then(|n| n.parse::<u32>().ok()).filter(|n| *n <= 9) {
        0x60 + n
    } else if key.len() == 1 && key.chars().all(|c| c.is_ascii_alphanumeric()) {
        key.to_ascii_uppercase().chars().next().unwrap() as u32
    } else {
        return Err(tf("hotkey_bad_key", &[("k", key)]));
    };
    Ok((mods, vk))
}

pub struct HotkeyListener {
    thread_id: u32,
    handle: Option<JoinHandle<()>>,
}

impl HotkeyListener {
    /// Register `hotkey`; `callback` runs on the hotkey thread for every press.
    pub fn start(hotkey: &str, callback: impl Fn() + Send + 'static) -> Result<Self, String> {
        let (mods, vk) = parse(hotkey)?;
        let (tx, rx) = mpsc::channel::<Result<u32, String>>();
        let name = hotkey.to_string();
        let handle = std::thread::Builder::new()
            .name("hotkey".into())
            .spawn(move || unsafe {
                let tid = GetCurrentThreadId();
                if RegisterHotKey(None, 1, mods | MOD_NOREPEAT, vk).is_err() {
                    let _ = tx.send(Err(tf("hotkey_taken", &[("hk", &name)])));
                    return;
                }
                let _ = tx.send(Ok(tid));
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    if msg.message == WM_HOTKEY {
                        callback();
                    }
                }
                let _ = UnregisterHotKey(None, 1);
            })
            .map_err(|e| e.to_string())?;
        match rx.recv() {
            Ok(Ok(thread_id)) => {
                log::info!("hotkey registered: {hotkey}");
                Ok(Self { thread_id, handle: Some(handle) })
            }
            Ok(Err(e)) => {
                let _ = handle.join();
                Err(e)
            }
            Err(_) => Err("Hotkey-Thread beendet".into()),
        }
    }
}

impl Drop for HotkeyListener {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

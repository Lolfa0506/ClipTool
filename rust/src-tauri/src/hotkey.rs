//! Global hotkeys.
//!
//! - Normal keys: Win32 RegisterHotKey (no keyboard hook, works while a game has focus). If another
//!   program has the key already (F12 always belongs to Windows' debugger), the hook listens for it
//!   as well and lets the other program have it, too.
//! - Numpad keys: a low-level keyboard hook that matches the physical key by scan code.
//!   RegisterHotKey only sees VK_NUMPAD1 while NumLock is on (with NumLock off the same key
//!   reports as VK_END); the scan code is the same either way, and the dedicated End key
//!   (an "extended" key) does not match.

use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT,
    LLKHF_EXTENDED, MSG, WH_KEYBOARD_LL, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::i18n::{t, tf};

pub type Callback = Arc<dyn Fn() + Send + Sync>;

/// Physical numpad key: (scan code, extended flag).
fn numpad_key(key: &str) -> Option<(u32, bool)> {
    Some(match key {
        "num0" => (0x52, false),
        "num1" => (0x4F, false),
        "num2" => (0x50, false),
        "num3" => (0x51, false),
        "num4" => (0x4B, false),
        "num5" => (0x4C, false),
        "num6" => (0x4D, false),
        "num7" => (0x47, false),
        "num8" => (0x48, false),
        "num9" => (0x49, false),
        "numadd" => (0x4E, false),
        "numsub" => (0x4A, false),
        "nummul" => (0x37, false),
        "numdec" => (0x53, false),
        "numdiv" => (0x35, true),
        "numenter" => (0x1C, true),
        _ => return None,
    })
}

fn split(hotkey: &str) -> Result<(HOT_KEY_MODIFIERS, String), String> {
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
    Ok((mods, key.clone()))
}

/// What a hotkey is, however it is written ("Ctrl+Alt+F9" and "alt + ctrl+f9" are one): modifiers and key name.
/// (Not the virtual key: "enter" and "numenter" have the same one, but are two keys, see the numpad hook.)
pub fn identity(hotkey: &str) -> Option<(u32, String)> {
    let (mods, key) = split(hotkey).ok()?;
    Some((mods.0, if key == "printscreen" { "print".into() } else { key }))
}

/// "ctrl+alt+f8" -> (modifiers, virtual key). Also checks numpad names ("num1", "numadd", ...).
pub fn parse(hotkey: &str) -> Result<(HOT_KEY_MODIFIERS, u32), String> {
    let (mods, key) = split(hotkey)?;
    let key = key.as_str();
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
            "enter" | "numenter" => 0x0D,
            "backspace" => 0x08,
            "numadd" => 0x6B,
            "numsub" => 0x6D,
            "nummul" => 0x6A,
            "numdiv" => 0x6F,
            "numdec" => 0x6E,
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

// ------------------------------------------------------------ numpad hook
#[derive(Clone, Copy, PartialEq)]
enum Key {
    /// Scan code, extended key.
    Place(u32, bool),
    /// Virtual key; others get it as well.
    Shared(u32),
}

struct HookEntry {
    id: u64,
    mods: u32,
    key: Key,
    down: bool, // no repeats while held (like MOD_NOREPEAT)
    callback: Callback,
}

struct HookState {
    entries: Vec<HookEntry>,
    next_id: u64,
    thread_id: u32,
}

// The hook's start and end, and the entries that come and go with them, one at a time. (A second start of the hook
// while the first one is on its way would leave one behind.)
static HOOK_START: Mutex<()> = Mutex::new(());
static HOOK: OnceLock<Mutex<HookState>> = OnceLock::new();

fn hook_state() -> &'static Mutex<HookState> {
    HOOK.get_or_init(|| Mutex::new(HookState { entries: Vec::new(), next_id: 1, thread_id: 0 }))
}

fn held_mods() -> u32 {
    let down = |vk: u16| unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000 != 0;
    let mut m = 0;
    if down(VK_MENU.0) {
        m |= MOD_ALT.0;
    }
    if down(VK_CONTROL.0) {
        m |= MOD_CONTROL.0;
    }
    if down(VK_SHIFT.0) {
        m |= MOD_SHIFT.0;
    }
    if down(VK_LWIN.0) || down(VK_RWIN.0) {
        m |= MOD_WIN.0;
    }
    m
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let extended = kb.flags.0 & LLKHF_EXTENDED.0 != 0;
        let msg = wparam.0 as u32;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if is_down || is_up {
            let mut fire: Vec<Callback> = Vec::new();
            let mut swallow = false;
            if let Ok(mut st) = hook_state().lock() {
                let hit = |k: Key| k == Key::Place(kb.scanCode, extended) || k == Key::Shared(kb.vkCode);
                // (Only for our keys: every key of the PC comes through here.)
                let mods = if is_down && st.entries.iter().any(|e| hit(e.key)) { held_mods() } else { 0 };
                for e in st.entries.iter_mut().filter(|e| hit(e.key)) {
                    if is_up {
                        e.down = false;
                    } else if e.mods == mods {
                        // The game does not get the key, like with RegisterHotKey.
                        swallow |= matches!(e.key, Key::Place(..));
                        if !e.down {
                            e.down = true;
                            fire.push(e.callback.clone());
                        }
                    }
                }
            }
            for cb in fire {
                // Keep the hook fast: Windows drops hooks that take too long.
                std::thread::spawn(move || cb());
            }
            if swallow {
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

/// Start the hook thread if it is not running. Returns false if the hook could not be set. (With `HOOK_START` held.)
fn ensure_hook_thread() -> bool {
    if hook_state().lock().unwrap().thread_id != 0 {
        return true;
    }
    let (tx, rx) = mpsc::channel::<bool>();
    let spawned = std::thread::Builder::new().name("numpad-hook".into()).spawn(move || unsafe {
        // Every key of the PC waits for this thread: it must get its turn, however busy the game is.
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        let module = GetModuleHandleW(None).ok();
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), module.map(HINSTANCE::from).unwrap_or_default(), 0);
        let Ok(hook) = hook else {
            let _ = tx.send(false);
            return;
        };
        hook_state().lock().unwrap().thread_id = GetCurrentThreadId();
        let _ = tx.send(true);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
        let _ = UnhookWindowsHookEx(hook);
    });
    spawned.is_ok() && rx.recv().unwrap_or(false)
}

fn add_hook_entry(mods: u32, key: Key, callback: Callback) -> Option<u64> {
    // (Not between the start or the end of the hook and this: an entry for a hook that is just ending would be dead.)
    let _turn = HOOK_START.lock().unwrap_or_else(|e| e.into_inner());
    if !ensure_hook_thread() {
        return None;
    }
    let mut st = hook_state().lock().unwrap();
    let id = st.next_id;
    st.next_id += 1;
    st.entries.push(HookEntry { id, mods, key, down: false, callback });
    Some(id)
}

fn remove_hook_entry(id: u64) {
    let _turn = HOOK_START.lock().unwrap_or_else(|e| e.into_inner());
    let mut st = hook_state().lock().unwrap();
    st.entries.retain(|e| e.id != id);
    if st.entries.is_empty() && st.thread_id != 0 {
        unsafe {
            let _ = PostThreadMessageW(st.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        st.thread_id = 0;
    }
}

/// F12 alone: Windows keeps it for its debugger, RegisterHotKey never gets it.
fn reserved(mods: HOT_KEY_MODIFIERS, vk: u32) -> bool {
    mods.0 == 0 && vk == 0x7B
}

/// Why `hotkey` cannot be had: F12 alone belongs to Windows, any other key to another program.
fn taken_text(hotkey: &str, mods: HOT_KEY_MODIFIERS, vk: u32) -> String {
    tf(if reserved(mods, vk) { "hotkey_reserved" } else { "hotkey_taken" }, &[("hk", hotkey)])
}

// ---------------------------------------------------------------- listener
enum Kind {
    Registered { thread_id: u32, handle: Option<JoinHandle<()>> },
    Hook { id: u64 },
}

pub struct HotkeyListener {
    kind: Kind,
}

impl HotkeyListener {
    /// Register `hotkey`; `callback` runs for every press (not for key repeats).
    pub fn start(hotkey: &str, callback: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        let (mods, vk) = parse(hotkey)?;
        let (_, key) = split(hotkey)?;
        let name = hotkey.to_string();
        let callback: Callback = Arc::new(move || {
            log::info!("hotkey pressed: {name}");
            callback()
        });

        if let Some((scan, extended)) = numpad_key(&key) {
            let Some(id) = add_hook_entry(mods.0, Key::Place(scan, extended), callback) else {
                return Err(taken_text(hotkey, mods, vk));
            };
            log::info!("hotkey registered (numpad): {hotkey}");
            return Ok(Self { kind: Kind::Hook { id } });
        }

        let (tx, rx) = mpsc::channel::<Result<u32, String>>();
        let taken = taken_text(hotkey, mods, vk);
        let shared = callback.clone();
        let handle = std::thread::Builder::new()
            .name("hotkey".into())
            .spawn(move || unsafe {
                let tid = GetCurrentThreadId();
                if RegisterHotKey(None, 1, mods | MOD_NOREPEAT, vk).is_err() {
                    let _ = tx.send(Err(taken));
                    return;
                }
                let _ = tx.send(Ok(tid));
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    if msg.message == WM_HOTKEY {
                        // In its own thread: it may wait for the main thread, which may be waiting for this one to end.
                        let cb = callback.clone();
                        std::thread::spawn(move || cb());
                    }
                }
                let _ = UnregisterHotKey(None, 1);
            })
            .map_err(|e| e.to_string())?;
        match rx.recv() {
            Ok(Ok(thread_id)) => {
                log::info!("hotkey registered: {hotkey}");
                Ok(Self { kind: Kind::Registered { thread_id, handle: Some(handle) } })
            }
            Ok(Err(e)) => {
                let _ = handle.join();
                match add_hook_entry(mods.0, Key::Shared(vk), shared) {
                    Some(id) => {
                        let with = if reserved(mods, vk) { "Windows (its debugger key)" } else { "another program" };
                        log::info!("hotkey shared with {with}: {hotkey}");
                        Ok(Self { kind: Kind::Hook { id } })
                    }
                    None => Err(e),
                }
            }
            Err(_) => Err("Hotkey-Thread beendet".into()),
        }
    }
}

impl Drop for HotkeyListener {
    fn drop(&mut self) {
        match &mut self.kind {
            Kind::Registered { thread_id, handle } => {
                unsafe {
                    let _ = PostThreadMessageW(*thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
                }
                if let Some(h) = handle.take() {
                    let _ = h.join();
                }
            }
            Kind::Hook { id } => remove_hook_entry(*id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_key_however_written() {
        assert_eq!(identity("Ctrl+Alt+F9"), identity("alt + control+f9"));
        assert_eq!(identity("alt+Print"), identity("ALT+printscreen"));
        assert_ne!(identity("ctrl+alt+f9"), identity("ctrl+alt+f8"));
        assert_ne!(identity("ctrl+enter"), identity("ctrl+numenter"));
        assert_eq!(identity(""), None);
    }

    #[test]
    fn f12_alone_belongs_to_windows() {
        let text = |hk: &str| {
            let (mods, vk) = parse(hk).unwrap();
            taken_text(hk, mods, vk)
        };
        assert_eq!(text("f12"), tf("hotkey_reserved", &[("hk", "f12")]));
        assert_eq!(text("F12"), tf("hotkey_reserved", &[("hk", "F12")]));
        // With a modifier key it is a key like any other.
        for hk in ["alt+f12", "ctrl+f12", "f11", "num1"] {
            assert_eq!(text(hk), tf("hotkey_taken", &[("hk", hk)]), "{hk}");
        }
        // The page finds the key in the text (in quotes, as it is in the settings).
        assert!(text("f12").contains("f12") && t("hotkey_reserved") != "hotkey_reserved");
    }
}

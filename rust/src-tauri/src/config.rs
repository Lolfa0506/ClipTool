//! Settings storage (JSON in %APPDATA%\ClipTool), same format as the Python version.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

pub const APP_NAME: &str = "ClipTool";

fn env_dir(var: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

pub fn app_dir() -> PathBuf {
    env_dir("APPDATA").join(APP_NAME)
}
pub fn local_dir() -> PathBuf {
    env_dir("LOCALAPPDATA").join(APP_NAME)
}
/// Stickers and sound effects for the editor ("stickers" and "sfx" folders).
pub fn assets_dir() -> PathBuf {
    local_dir().join("assets")
}
/// Highest bitrate to choose (Mbit/s).
pub const MAX_MBPS: u32 = 400;

pub fn buffer_dir() -> PathBuf {
    local_dir().join("buffer")
}
pub fn thumb_dir() -> PathBuf {
    local_dir().join("thumbs")
}
pub fn config_file() -> PathBuf {
    app_dir().join("config.json")
}
pub fn log_file() -> PathBuf {
    app_dir().join("cliptool.log")
}
pub fn ffmpeg_log() -> PathBuf {
    app_dir().join("ffmpeg.log")
}

/// Apps whose sound is in the clip besides the game, unless the user chose others: voice chat.
pub const DEFAULT_SOUND_APPS: [&str; 7] =
    ["discord.exe", "discordptb.exe", "discordcanary.exe", "ts3client_win64.exe", "teamspeak.exe", "mumble.exe", "guilded.exe"];

/// Exe file names, lower case, each once: what the page or a file changed by hand gives may be anything.
pub fn clean_sound_apps(list: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for a in list {
        let a = a.trim().to_lowercase();
        let fine = a.len() > 4 && a.len() <= 80 && a.ends_with(".exe")
            && !a.chars().any(|c| c.is_control() || "\\/:*?\"<>|".contains(c));
        if fine && !out.contains(&a) && out.len() < 100 {
            out.push(a);
        }
    }
    out
}

/// "#rrggbb"
pub fn is_color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Name of a stored background picture: "background-<number>.jpg" (a new name for each picture, so
/// the window does not show the one before from its cache).
pub fn is_background_name(s: &str) -> bool {
    s.strip_prefix("background-").and_then(|r| r.strip_suffix(".jpg"))
        .is_some_and(|n| !n.is_empty() && n.len() <= 20 && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Where a background picture is stored.
pub fn background_file(name: &str) -> Option<PathBuf> {
    is_background_name(name).then(|| local_dir().join(name))
}

/// How loud each app is in the clip: exe files as in `clean_sound_apps`, 0 (silent) to 2 (twice as loud).
pub fn clean_sound_volumes(map: &BTreeMap<String, f32>) -> BTreeMap<String, f32> {
    let mut out = BTreeMap::new();
    for (exe, v) in map {
        if let Some(exe) = clean_sound_apps(std::slice::from_ref(exe)).pop() {
            if out.len() < 200 {
                out.insert(exe, if v.is_finite() { v.clamp(0.0, 2.0) } else { 1.0 });
            }
        }
    }
    out
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    // video
    pub fps: u32,
    pub monitor: u32,
    pub draw_mouse: bool,
    pub codec: String,
    pub encoder: String,
    pub quality: u32,
    /// At most MAX_MBPS.
    pub max_bitrate_mbps: u32,
    // replay buffer
    pub buffer_seconds: u32,
    pub clip_seconds: u32,
    pub hotkey: String,
    pub output_dir: String,
    // audio
    pub game_audio: bool,
    pub game_audio_device: String,
    pub game_volume: f32,
    pub mic: bool,
    pub mic_device: String,
    pub mic_volume: f32,
    pub audio_bitrate_kbps: u32,
    // misc
    pub start_buffer_on_launch: bool,
    pub sound_feedback: bool,
    /// How loud ClipTool's own sounds are, in percent.
    pub sound_volume: u32,
    pub ffmpeg_path: String,
    /// "auto" (Windows display language), "de" or "en"
    pub language: String,
    /// "system", "dark", "light", "oled" or "nord"
    pub theme: String,
    /// Own accent color "#rrggbb", "" = the theme's.
    pub accent_color: String,
    /// Own picture behind the window: file in the local folder (`background_file`), "" = none.
    pub background: String,
    /// How much the picture is faded into the theme color, in percent (0 = full picture).
    pub background_dim: u32,
    /// Blur of the picture in pixels.
    pub background_blur: u32,
    /// Bitrate cap follows frame rate and resolution (max_bitrate_mbps is ignored).
    pub bitrate_auto: bool,
    /// Record the monitor the game runs on (monitor is ignored).
    pub monitor_auto: bool,
    /// Start recording when a game is in the foreground, stop when it closes.
    pub auto_game: bool,
    /// Look for new releases on GitHub (at start and every 6 hours).
    pub update_check: bool,
    // more hotkeys
    /// Second hotkey that saves a longer clip.
    pub hotkey_long: String,
    pub clip_seconds_long: u32,
    /// Hotkey for a screenshot of the game (saved to <output_dir>\Screenshots).
    pub hotkey_screenshot: String,
    // capture
    /// Game sound and microphone also as their own audio tracks (track 1 stays the mix).
    pub separate_tracks: bool,
    /// Record only the game window (Windows Graphics Capture) instead of the whole monitor.
    pub capture_window: bool,
    /// Small "clip saved" box on top of the game.
    pub overlay: bool,
    /// Notices from Windows while the window is not in front.
    pub windows_notices: bool,
    /// Save clips by themselves on kills (CS2, League of Legends).
    pub auto_clips: bool,
    /// Kill moments that become clips, per game: "knife", "1k", "2k", "3k", "4k", "ace".
    pub auto_cs2: Vec<String>,
    pub auto_lol: Vec<String>,
    pub auto_valorant: Vec<String>,
    /// Riot name (without #tag) as shown in VALORANT's kill feed.
    pub riot_name: String,
    // sharing and storage
    /// Discord webhook URL for "send to Discord" (empty = off).
    pub discord_webhook: String,
    /// Delete clips older than this many days (0 = never). Favorites are kept.
    pub cleanup_days: u32,
    /// Keep the clip folder below this size in GB (0 = no limit). Favorites are kept.
    pub cleanup_max_gb: u32,
    /// Every Monday a montage of the best clips of the past week ("Best-of").
    pub bestof_weekly: bool,
    // markers, watermark, montage style
    /// Hotkey that marks the current moment; the player of the saved clip shows the markers.
    pub hotkey_marker: String,
    /// Watermark on exports (the recorded clips stay untouched).
    pub watermark: bool,
    pub watermark_text: String,
    /// Use the picture (watermark.png in the app folder) instead of the text.
    pub watermark_image: bool,
    /// Corner: "tl", "tr", "bl" or "br".
    pub watermark_pos: String,
    /// Montages and best-of: "fade", "fadewhite", "zoomin", "slideleft", "circleopen", "mix" or "cut".
    pub montage_transition: String,
    /// Background music: file name in the music folder next to config.json ("" = none).
    pub montage_music: String,
    /// Music level, 0..1 (0.5 = about as loud as typical game sound).
    pub montage_music_volume: f32,
    /// Game sound while the music plays, 0..1.
    pub montage_game_volume: f32,
    // buffer, performance, sound sources
    /// Where the replay buffer lives: "auto" (in memory if it fits), "ram" or "disk".
    pub buffer_mode: String,
    /// Encoder speed: "performance", "balanced" or "quality".
    pub perf_profile: String,
    /// HDR screens: record converted to normal (SDR) video.
    pub hdr_tonemap: bool,
    /// "apps": only the game and the apps of `sound_apps` (the others, music, browser, stay out); "system":
    /// everything you hear.
    pub audio_source: String,
    /// With audio_source "apps": the programs (exe files, lower case) whose sound is in the clip besides the game.
    pub sound_apps: Vec<String>,
    /// How loud an app is in the clip (exe file, 1.0: as it plays). Apps that are not in it are 1.0.
    pub sound_volumes: BTreeMap<String, f32>,
    /// Microphone noise suppression: "off", "normal" or "strong".
    pub mic_denoise: String,
    // sessions, live stream, instant replay, share links
    pub hotkey_session: String,
    /// Record the whole session while a game runs.
    pub session_auto: bool,
    /// "twitch", "youtube" or "custom".
    pub stream_service: String,
    /// RTMP server for "custom".
    pub stream_server: String,
    pub stream_key: String,
    pub stream_bitrate_kbps: u32,
    pub stream_height: u32,
    pub stream_fps: u32,
    pub hotkey_stream: String,
    /// Show the last seconds in a small window over the game.
    pub hotkey_replay: String,
    pub replay_seconds: u32,
    /// Upload for share links: "litterbox" (deleted after 72 h) or "catbox" (stays).
    pub share_host: String,
    // stream overlays (see chat.rs)
    /// Twitch channel name, for the chat and alerts.
    pub twitch_channel: String,
    pub overlay_chat: bool,
    pub overlay_alerts: bool,
    /// Own text in the stream ("" = none).
    pub overlay_text: String,
    /// Corner of the chat: "bl", "br", "tl", "tr".
    pub overlay_chat_pos: String,
    /// Record FPS, frame times, CPU and GPU load with every clip.
    pub perf_data: bool,
    /// After a game: a 60-second video of its best moments.
    pub session_recap: bool,
    /// Montages with music: cuts and zooms on the beat.
    pub montage_beats: bool,
    /// Convert clips older than this many days to AV1 (0 = never); favorites too?
    pub archive_days: u32,
    pub archive_favorites: bool,
    /// Not after days, but as soon as the game is over.
    pub archive_after_game: bool,
    /// Phone as a remote control (see remote.rs).
    pub remote_enabled: bool,
    /// Phone app from anywhere through ClipTool's server (see tunnel.rs).
    pub away_enabled: bool,
    /// On the go also delete, rename, record, stream and take screenshots (through ClipTool's server).
    pub away_control: bool,
    /// Phone app from anywhere through an own server: "https://<relay server>#<key>", empty = none.
    pub relay_code: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            fps: 60,
            monitor: 0,
            draw_mouse: true,
            codec: "h264".into(),
            encoder: "auto".into(),
            quality: 23,
            max_bitrate_mbps: 50,
            buffer_seconds: 120,
            clip_seconds: 30,
            hotkey: "alt+f8".into(),
            output_dir: env_dir("USERPROFILE").join("Videos").join("Clips").to_string_lossy().into_owned(),
            game_audio: true,
            game_audio_device: String::new(),
            game_volume: 1.0,
            mic: true,
            mic_device: String::new(),
            mic_volume: 1.0,
            audio_bitrate_kbps: 192,
            start_buffer_on_launch: false, // user starts recording by hand
            sound_feedback: true,
            sound_volume: 60,
            ffmpeg_path: String::new(),
            language: "auto".into(),
            theme: "dark".into(),
            accent_color: String::new(),
            background: String::new(),
            background_dim: 55,
            background_blur: 0,
            bitrate_auto: true,
            monitor_auto: true,
            auto_game: true,
            update_check: true,
            hotkey_long: "alt+f6".into(), // Alt+F9/F10 belong to the NVIDIA app
            clip_seconds_long: 120,
            hotkey_screenshot: "alt+f7".into(),
            separate_tracks: true,
            capture_window: true,
            overlay: true,
            windows_notices: true,
            auto_clips: true,
            auto_cs2: ["3k", "4k", "ace", "knife"].map(String::from).to_vec(),
            auto_lol: ["3k", "4k", "ace"].map(String::from).to_vec(),
            auto_valorant: ["3k", "4k", "ace"].map(String::from).to_vec(),
            riot_name: String::new(),
            discord_webhook: String::new(),
            cleanup_days: 0,
            cleanup_max_gb: 0,
            bestof_weekly: true,
            hotkey_marker: "alt+f5".into(),
            watermark: false,
            watermark_text: String::new(),
            watermark_image: false,
            watermark_pos: "br".into(),
            montage_transition: "fade".into(),
            montage_music: String::new(),
            montage_music_volume: 0.5,
            montage_game_volume: 0.8,
            buffer_mode: "auto".into(),
            perf_profile: "balanced".into(),
            hdr_tonemap: true,
            audio_source: "apps".into(),
            sound_apps: DEFAULT_SOUND_APPS.map(String::from).to_vec(),
            sound_volumes: BTreeMap::new(),
            mic_denoise: "normal".into(),
            hotkey_session: String::new(),
            session_auto: false,
            stream_service: "twitch".into(),
            stream_server: String::new(),
            stream_key: String::new(),
            stream_bitrate_kbps: 6000,
            stream_height: 1080,
            stream_fps: 60,
            hotkey_stream: String::new(),
            hotkey_replay: "alt+f12".into(),
            replay_seconds: 10,
            share_host: "litterbox".into(),
            twitch_channel: String::new(),
            overlay_chat: false,
            overlay_alerts: false,
            overlay_text: String::new(),
            overlay_chat_pos: "bl".into(),
            perf_data: true,
            session_recap: true,
            montage_beats: true,
            archive_days: 0,
            archive_favorites: false,
            archive_after_game: false,
            remote_enabled: false,
            away_enabled: false,
            away_control: false,
            relay_code: String::new(),
        }
    }
}

pub fn music_dir() -> PathBuf {
    app_dir().join("music")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn design_values_are_cleaned() {
        let mut c = Config {
            accent_color: "#12AbEf".into(),
            background: "background-1733350000123.jpg".into(),
            background_dim: 400,
            background_blur: 99,
            ..Config::default()
        };
        c.fix_numbers();
        assert_eq!((c.accent_color.as_str(), c.background_dim, c.background_blur), ("#12abef", 95, 40));
        assert_eq!(c.background, "background-1733350000123.jpg");
        for bad in ["#12345", "12345678", "#gggggg", "red", "#1234567"] {
            let mut c = Config { accent_color: bad.into(), ..Config::default() };
            c.fix_numbers();
            assert_eq!(c.accent_color, "", "{bad}");
        }
        for bad in ["..\\x.jpg", "background-.jpg", "background-1.png", "background-1.jpg/..", "c:\\background-1.jpg", "background-12a.jpg", "../background-1.jpg"] {
            let mut c = Config { background: bad.into(), ..Config::default() };
            c.fix_numbers();
            assert_eq!(c.background, "", "{bad}");
            assert!(background_file(bad).is_none());
        }
        assert!(background_file("background-7.jpg").is_some_and(|p| p.ends_with("background-7.jpg")));
    }

    #[test]
    fn sound_apps_are_cleaned() {
        let list: Vec<String> = [" Discord.EXE ", "discord.exe", "", ".exe", "bad\\x.exe", "a/b.exe", "spotify", "my app.exe"]
            .map(String::from).to_vec();
        assert_eq!(clean_sound_apps(&list), vec!["discord.exe", "my app.exe"]);
        assert_eq!(Config::default().sound_apps.len(), DEFAULT_SOUND_APPS.len());
        let mut c: Config = serde_json::from_str("{}").unwrap();
        c.fix_numbers();
        assert!(c.sound_apps.contains(&"discord.exe".to_string()), "older settings keep voice chat in the clip");
        assert!(c.sound_volumes.is_empty());
        assert_eq!((c.background.as_str(), c.background_dim, c.accent_color.as_str()), ("", 55, ""));
        let v: BTreeMap<String, f32> = [(" Spotify.EXE", 0.5), ("bad", 1.0), ("loud.exe", 9.0), ("nan.exe", f32::NAN), ("off.exe", -1.0)]
            .map(|(k, v)| (k.to_string(), v)).into_iter().collect();
        let want: BTreeMap<String, f32> = [("spotify.exe", 0.5), ("loud.exe", 2.0), ("nan.exe", 1.0), ("off.exe", 0.0)]
            .map(|(k, v)| (k.to_string(), v)).into_iter().collect();
        assert_eq!(clean_sound_volumes(&v), want);
        // Older settings: the apps keep the game's volume.
        let mut old: Config = serde_json::from_str(r#"{"game_volume": 0.4, "sound_apps": ["discord.exe", "spotify.exe"]}"#).unwrap();
        old.adopt_app_volumes();
        let kept: BTreeMap<String, f32> = [("discord.exe", 0.4), ("spotify.exe", 0.4)].map(|(k, v)| (k.to_string(), v)).into_iter().collect();
        assert_eq!(old.sound_volumes, kept);
        let mut loud: Config = serde_json::from_str(r#"{"game_volume": 3.0, "sound_apps": ["discord.exe"]}"#).unwrap();
        loud.adopt_app_volumes();
        assert_eq!(loud.sound_volumes.get("discord.exe"), Some(&2.0));
        let mut same = Config::default();
        same.adopt_app_volumes();
        assert!(same.sound_volumes.is_empty(), "at 100 % nothing to keep");
        // Moving a fader does not restart the recording (the buffer would be lost).
        let d = Config::default();
        assert!(!d.needs_restart(&Config { game_volume: 0.5, mic_volume: 1.5, sound_volumes: want, ..d.clone() }));
    }

    #[test]
    fn secrets_in_the_file() {
        let mut c = Config { stream_key: "live_1_geheim".into(), discord_webhook: "https://discord.com/api/webhooks/1/geheim".into(),
                             relay_code: String::new(), ..Config::default() };
        let plain = c.clone();
        c.seal_secrets();
        let file = serde_json::to_string(&c).unwrap();
        assert!(!file.contains("geheim") && c.stream_key.starts_with(SEALED) && c.relay_code.is_empty());
        let sealed = c.stream_key.clone();
        c.seal_secrets();
        assert_eq!(c.stream_key, sealed, "not twice");
        assert!(!c.open_secrets(), "nothing plain in the file");
        assert_eq!((&c.stream_key, &c.discord_webhook, &c.relay_code), (&plain.stream_key, &plain.discord_webhook, &plain.relay_code));
        // From an older version: as it is, and to be encrypted.
        let mut old = plain.clone();
        assert!(old.open_secrets());
        assert_eq!((old.stream_key.as_str(), opened(&old.stream_key)), ("live_1_geheim", "live_1_geheim"));
        // From another Windows user: kept, but not used.
        let mut other = Config { stream_key: format!("{SEALED}AAAA"), ..Config::default() };
        assert!(!other.open_secrets());
        assert_eq!((other.stream_key.as_str(), opened(&other.stream_key)), ("dpapi:AAAA", ""));
        other.seal_secrets();
        assert_eq!(other.stream_key, "dpapi:AAAA");
        assert!(!Config::default().open_secrets());
    }

    #[test]
    fn numbers_that_work() {
        let mut c = Config { fps: 0, buffer_seconds: 99_999, clip_seconds: 0, archive_days: u32::MAX, mic_volume: f32::NAN, ..Config::default() };
        c.fix_numbers();
        assert_eq!((c.fps, c.buffer_seconds, c.clip_seconds, c.archive_days, c.mic_volume), (60, 1800, 3, 3650, 1.0));
        let mut d = Config::default();
        d.fix_numbers();
        assert_eq!(d, Config::default(), "what is fine stays");
        // With automatic bitrate the other number does not matter: no restart of the recording for it.
        let a = Config { bitrate_auto: true, max_bitrate_mbps: 50, ..Config::default() };
        assert!(!a.needs_restart(&Config { max_bitrate_mbps: 40, ..a.clone() }));
        assert!(a.needs_restart(&Config { max_bitrate_mbps: 40, bitrate_auto: false, ..a.clone() }));
        let m = Config { bitrate_auto: false, ..a };
        assert!(m.needs_restart(&Config { max_bitrate_mbps: 40, ..m.clone() }));
        assert!(m.needs_restart(&Config { perf_data: !m.perf_data, ..m.clone() }), "performance data on or off");
    }

    #[test]
    fn marker_hotkey_gives_way() {
        let mut c = Config { hotkey_screenshot: "Alt+F5".into(), ..Config::default() };
        c.fix_hotkeys();
        assert_eq!(c.hotkey_marker, "");
        let mut c = Config::default();
        c.fix_hotkeys();
        assert_eq!((c.hotkey_marker.as_str(), c.hotkey_replay.as_str()), ("alt+f5", "alt+f12"));
        let mut c = Config { hotkey: "alt+f12".into(), hotkey_session: "ALT+F5".into(), ..Config::default() };
        c.fix_hotkeys();
        assert_eq!((c.hotkey_marker.as_str(), c.hotkey_replay.as_str(), c.hotkey_session.as_str()), ("alt+f5", "", ""));
        let mut c = Config { hotkey: "Ctrl + Alt+F9".into(), hotkey_stream: "alt+ctrl+f9".into(), ..Config::default() };
        c.fix_hotkeys();
        assert_eq!(c.hotkey_stream, "", "the same key, written another way");
    }
}

static BROKEN: AtomicBool = AtomicBool::new(false);

/// The settings file could not be read: what it named is not to be tidied up.
pub fn was_broken() -> bool {
    BROKEN.load(Ordering::SeqCst)
}

/// Start of an encrypted value in the settings file.
const SEALED: &str = "dpapi:";

/// A secret of the settings; "" if it is one that could not be decrypted here.
pub fn opened(s: &str) -> &str {
    if s.starts_with(SEALED) { "" } else { s.trim() }
}

impl Config {
    /// Buffer length that fits both clip lengths.
    pub fn fix_buffer(&mut self) {
        let need = self.clip_seconds.max(self.clip_seconds_long);
        if self.buffer_seconds < need {
            self.buffer_seconds = need;
        }
    }

    pub fn load() -> Self {
        match crate::util::load_json::<Config>(&config_file()) {
            crate::util::Loaded::Good(mut c) => {
                let had_volumes = std::fs::read_to_string(config_file()).ok()
                    .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                    .is_some_and(|v| v.get("sound_volumes").is_some());
                if !had_volumes {
                    c.adopt_app_volumes();
                }
                let plain = c.open_secrets();
                c.fix_hotkeys();
                c.fix_numbers();
                // From a version before 2.13: not only with the next change of a setting.
                if plain {
                    match c.save() {
                        Ok(()) => {
                            log::info!("settings: secrets are encrypted now");
                            // (The copy of what was there before still has them.)
                            let _ = std::fs::remove_file(config_file().with_file_name("config.json.bak"));
                        }
                        Err(e) => log::warn!("settings: {e}"),
                    }
                }
                c
            }
            crate::util::Loaded::Missing => Config::default(),
            crate::util::Loaded::Broken => {
                log::error!("settings: cannot be read, starting with the default ones");
                BROKEN.store(true, Ordering::SeqCst);
                Config::default()
            }
        }
    }

    /// Settings from before the mixer: the apps in the clip were as loud as the game. They stay so, now with
    /// faders of their own.
    fn adopt_app_volumes(&mut self) {
        if self.sound_volumes.is_empty() && self.game_volume.is_finite() && (self.game_volume - 1.0).abs() > 0.001 {
            let v = self.game_volume.clamp(0.0, 2.0);
            self.sound_volumes = self.sound_apps.iter().map(|a| (a.clone(), v)).collect();
        }
    }

    /// Numbers that would not work, or not end (from the page, or a file changed by hand).
    pub fn fix_numbers(&mut self) {
        self.fps = if self.fps == 0 { 60 } else { self.fps.clamp(10, 500) };
        self.quality = self.quality.clamp(1, 51);
        self.clip_seconds = self.clip_seconds.clamp(3, 1800);
        self.clip_seconds_long = self.clip_seconds_long.clamp(3, 1800);
        self.buffer_seconds = self.buffer_seconds.clamp(5, 1800);
        self.archive_days = self.archive_days.min(3650);
        self.cleanup_days = self.cleanup_days.min(36_500);
        for v in [&mut self.game_volume, &mut self.mic_volume] {
            *v = if v.is_finite() { v.clamp(0.0, 4.0) } else { 1.0 };
        }
        self.audio_bitrate_kbps = self.audio_bitrate_kbps.clamp(64, 512);
        self.sound_apps = clean_sound_apps(&self.sound_apps);
        self.sound_volumes = clean_sound_volumes(&self.sound_volumes);
        self.background_dim = self.background_dim.min(95);
        self.background_blur = self.background_blur.min(40);
        if !is_color(&self.accent_color) {
            self.accent_color.clear();
        }
        self.accent_color.make_ascii_lowercase();
        if !is_background_name(&self.background) {
            self.background.clear();
        }
    }

    /// Hotkeys that came later with defaults (marker Alt+F5, replay Alt+F12): if the user already
    /// uses that combination for something else, the newer action gets none.
    pub fn fix_hotkeys(&mut self) {
        // (By what a key is, not how it is written: see `hotkey::identity`.)
        let norm = |k: &str| crate::hotkey::identity(k).map(|(m, key)| format!("{m}+{key}")).unwrap_or_else(|| k.trim().to_lowercase());
        let mut taken: Vec<String> = [&self.hotkey, &self.hotkey_long, &self.hotkey_screenshot].iter().map(|k| norm(k)).collect();
        for k in [&mut self.hotkey_marker, &mut self.hotkey_replay, &mut self.hotkey_session, &mut self.hotkey_stream] {
            let n = norm(k);
            if n.is_empty() {
                continue;
            }
            if taken.contains(&n) {
                k.clear();
            } else {
                taken.push(n);
            }
        }
    }

    /// Values a copy of the settings file (backup, cloud, screenshot) must not give away.
    fn secrets(&mut self) -> [&mut String; 3] {
        [&mut self.stream_key, &mut self.discord_webhook, &mut self.relay_code]
    }

    /// Encrypted for this Windows user in the file ("dpapi:..."), readable only for ClipTool here.
    fn seal_secrets(&mut self) {
        for s in self.secrets() {
            if !s.is_empty() && !s.starts_with(SEALED) {
                if let Some(p) = crate::util::protect(s) {
                    *s = format!("{SEALED}{p}");
                }
            }
        }
    }

    /// The other way round; true if there was a plain value (from an older version). What cannot
    /// be read (another Windows user, another PC) stays as it is, so nothing is lost by saving,
    /// and counts as not set (see `opened`).
    fn open_secrets(&mut self) -> bool {
        let mut plain = false;
        for s in self.secrets() {
            match s.strip_prefix(SEALED).map(crate::util::unprotect) {
                Some(Some(p)) => *s = p,
                Some(None) => log::warn!("settings: a secret was encrypted by another Windows user, enter it again"),
                None => plain |= !s.is_empty(),
            }
        }
        plain
    }

    pub fn save(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(app_dir())?;
        let mut file = self.clone();
        file.seal_secrets();
        crate::util::write_atomic(&config_file(), serde_json::to_string_pretty(&file).unwrap_or_default().as_bytes())
    }

    /// True if a change between `self` and `other` needs an ffmpeg restart. (Not the volumes: a recording takes
    /// them as they are, see audio::set_mix.)
    pub fn needs_restart(&self, other: &Config) -> bool {
        self.fps != other.fps
            || self.monitor != other.monitor
            || self.draw_mouse != other.draw_mouse
            || self.codec != other.codec
            || self.encoder != other.encoder
            || self.quality != other.quality
            || (self.max_bitrate_mbps != other.max_bitrate_mbps && !(self.bitrate_auto && other.bitrate_auto))
            || self.bitrate_auto != other.bitrate_auto
            || self.monitor_auto != other.monitor_auto
            || self.game_audio != other.game_audio
            || self.game_audio_device != other.game_audio_device
            || self.mic != other.mic
            || self.mic_device != other.mic_device
            || self.audio_bitrate_kbps != other.audio_bitrate_kbps
            || self.ffmpeg_path != other.ffmpeg_path
            || self.separate_tracks != other.separate_tracks
            || self.capture_window != other.capture_window
            || self.buffer_mode != other.buffer_mode
            || self.perf_profile != other.perf_profile
            || self.hdr_tonemap != other.hdr_tonemap
            || self.audio_source != other.audio_source
            || self.mic_denoise != other.mic_denoise
            // (The recording counts the game's pictures for it, and the measuring starts with the recording.)
            || self.perf_data != other.perf_data
    }
}

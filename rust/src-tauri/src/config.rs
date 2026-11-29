//! Settings storage (JSON in %APPDATA%\ClipTool), same format as the Python version.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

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
    pub ffmpeg_path: String,
    /// "auto" (Windows display language), "de" or "en"
    pub language: String,
    /// "system", "dark", "light", "oled" or "nord"
    pub theme: String,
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
            ffmpeg_path: String::new(),
            language: "auto".into(),
            theme: "dark".into(),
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
    fn marker_hotkey_gives_way() {
        let mut c = Config { hotkey_screenshot: "Alt+F5".into(), ..Config::default() };
        c.fix_hotkeys();
        assert_eq!(c.hotkey_marker, "");
        let mut c = Config::default();
        c.fix_hotkeys();
        assert_eq!(c.hotkey_marker, "alt+f5");
    }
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
        std::fs::read_to_string(config_file())
            .ok()
            .and_then(|s| serde_json::from_str::<Config>(&s).ok())
            .map(|mut c| {
                c.fix_hotkeys();
                c
            })
            .unwrap_or_default()
    }

    /// The marker hotkey came later with a default (Alt+F5): if the user already uses that
    /// combination for something else, the marker gets none.
    pub fn fix_hotkeys(&mut self) {
        let m = self.hotkey_marker.trim().to_lowercase();
        if !m.is_empty() && [&self.hotkey, &self.hotkey_long, &self.hotkey_screenshot].iter().any(|k| k.trim().to_lowercase() == m) {
            self.hotkey_marker.clear();
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(app_dir())?;
        let tmp = config_file().with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self).unwrap_or_default())?;
        std::fs::rename(tmp, config_file())
    }

    /// True if a change between `self` and `other` needs an ffmpeg restart.
    pub fn needs_restart(&self, other: &Config) -> bool {
        self.fps != other.fps
            || self.monitor != other.monitor
            || self.draw_mouse != other.draw_mouse
            || self.codec != other.codec
            || self.encoder != other.encoder
            || self.quality != other.quality
            || self.max_bitrate_mbps != other.max_bitrate_mbps
            || self.bitrate_auto != other.bitrate_auto
            || self.monitor_auto != other.monitor_auto
            || self.game_audio != other.game_audio
            || self.game_audio_device != other.game_audio_device
            || self.game_volume != other.game_volume
            || self.mic != other.mic
            || self.mic_device != other.mic_device
            || self.mic_volume != other.mic_volume
            || self.audio_bitrate_kbps != other.audio_bitrate_kbps
            || self.ffmpeg_path != other.ffmpeg_path
            || self.separate_tracks != other.separate_tracks
            || self.capture_window != other.capture_window
    }
}

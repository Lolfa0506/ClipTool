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
    /// Install found updates by itself while nothing is being recorded.
    pub update_auto: bool,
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
            update_auto: true,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        std::fs::read_to_string(config_file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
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
    }
}

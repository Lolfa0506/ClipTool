//! Performance data of a clip (FPS, frame times, CPU and GPU load while it was recorded), kept
//! next to the library in a small file per clip and shown as a graph in the player.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::perf::{self, Sample};

/// One point of the graph, `t` seconds into the clip.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Point {
    pub t: f32,
    pub fps: Option<f32>,
    pub ft: Option<f32>,
    pub ft_max: Option<f32>,
    pub cpu: f32,
    pub gpu: Option<f32>,
    pub game_cpu: Option<f32>,
    pub game_gpu: Option<f32>,
    pub temp: Option<f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PerfData {
    pub points: Vec<Point>,
    pub avg_fps: Option<f32>,
    pub low_fps: Option<f32>,
    pub worst_ft: Option<f32>,
    pub avg_cpu: Option<f32>,
    pub avg_gpu: Option<f32>,
    pub max_temp: Option<f32>,
    pub vram_mb: Option<f32>,
}

fn dir() -> PathBuf {
    crate::config::local_dir().join("perf")
}

fn file_in(base: &Path, key: &str) -> PathBuf {
    base.join(format!("{:x}.json", md5::compute(key.as_bytes())))
}

/// Data of samples taken during a clip that started at `start` and ended at `end`.
pub fn build(samples: &[(SystemTime, Sample)], start: SystemTime, end: SystemTime) -> Option<PerfData> {
    let inside: Vec<&(SystemTime, Sample)> = samples.iter().filter(|(t, _)| *t >= start && *t <= end).collect();
    if inside.len() < 2 {
        return None;
    }
    let s: Vec<Sample> = inside.iter().map(|(_, s)| s.clone()).collect();
    let sum = perf::summary(&s);
    let points = inside
        .iter()
        .map(|(t, s)| Point {
            t: t.duration_since(start).map(|d| d.as_secs_f32()).unwrap_or(0.0),
            fps: s.fps,
            ft: s.frametime_ms,
            ft_max: s.frametime_max_ms,
            cpu: s.cpu,
            gpu: s.gpu,
            game_cpu: s.game_cpu,
            game_gpu: s.game_gpu,
            temp: s.gpu_temp,
        })
        .collect();
    Some(PerfData {
        points,
        avg_fps: sum.avg_fps,
        low_fps: sum.one_percent_low_fps,
        worst_ft: sum.worst_frametime_ms,
        avg_cpu: sum.avg_cpu,
        avg_gpu: sum.avg_gpu,
        max_temp: sum.max_gpu_temp,
        vram_mb: sum.max_vram_mb,
    })
}

pub fn save(key: &str, data: &PerfData) {
    save_in(&dir(), key, data)
}
pub fn load(key: &str) -> Option<PerfData> {
    load_in(&dir(), key)
}
/// Keep the data when a clip is renamed, drop it when the clip is deleted.
pub fn renamed(old: &str, new: &str) {
    renamed_in(&dir(), old, new)
}
pub fn removed(key: &str) {
    removed_in(&dir(), key)
}

fn save_in(base: &Path, key: &str, data: &PerfData) {
    let _ = std::fs::create_dir_all(base);
    if let Ok(text) = serde_json::to_string(data) {
        let _ = std::fs::write(file_in(base, key), text);
    }
}
fn load_in(base: &Path, key: &str) -> Option<PerfData> {
    serde_json::from_str(&std::fs::read_to_string(file_in(base, key)).ok()?).ok()
}
fn renamed_in(base: &Path, old: &str, new: &str) {
    let _ = std::fs::rename(file_in(base, old), file_in(base, new));
}
fn removed_in(base: &Path, key: &str) {
    let _ = std::fs::remove_file(file_in(base, key));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn sample(fps: f32) -> Sample {
        Sample { fps: Some(fps), frametime_ms: Some(1000.0 / fps), frametime_max_ms: Some(2000.0 / fps), cpu: 30.0, game_cpu: Some(10.0),
                 gpu: Some(80.0), game_gpu: Some(70.0), vram_mb: Some(3000.0), game_vram_mb: Some(1500.0), gpu_temp: Some(60.0),
                 frames_ms: vec![1000.0 / fps; 10].into() }
    }

    #[test]
    fn clip_window_and_files() {
        let t0 = SystemTime::now();
        let at = |s: f32| t0 + Duration::from_secs_f32(s);
        let all: Vec<(SystemTime, Sample)> = (0..20).map(|i| (at(i as f32 * 0.5), sample(100.0 + i as f32))).collect();
        let d = build(&all, at(2.0), at(5.0)).unwrap();
        assert_eq!(d.points.len(), 7);
        assert_eq!(d.points[0].t, 0.0);
        assert!((d.points[6].t - 3.0).abs() < 0.01);
        assert!(d.avg_fps.unwrap() > 100.0 && d.avg_gpu == Some(80.0) && d.max_temp == Some(60.0));
        assert!(build(&all, at(20.0), at(30.0)).is_none());
        // Own folder: another test changes LOCALAPPDATA for the whole process meanwhile.
        let base = std::env::temp_dir().join(format!("cliptool-perflog-test-{}", std::process::id()));
        let key = "Game_2026-11-29_20-00-00.mp4";
        save_in(&base, key, &d);
        assert_eq!(load_in(&base, key), Some(d.clone()));
        renamed_in(&base, key, "Game_renamed.mp4");
        assert!(load_in(&base, key).is_none() && load_in(&base, "Game_renamed.mp4").is_some());
        removed_in(&base, "Game_renamed.mp4");
        assert!(load_in(&base, "Game_renamed.mp4").is_none());
        let _ = std::fs::remove_dir_all(&base);
    }
}

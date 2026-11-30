//! Automatic subtitles: speech recognition with whisper.cpp, which is built into ffmpeg
//! (the "whisper" audio filter). Runs on this PC; only the speech model is downloaded once
//! (about 148 MB, checked against its SHA-256).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::config;
use crate::i18n::t;
use crate::util::hidden_command;

/// whisper.cpp "base" model (multilingual).
const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin";
const MODEL_SHA256: &str = "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe";
pub const MODEL_SIZE: u64 = 147_951_465;
const MODEL_FILE: &str = "ggml-base.bin";

pub fn model_dir() -> PathBuf {
    config::local_dir().join("models")
}

fn model_path() -> PathBuf {
    model_dir().join(MODEL_FILE)
}

/// The model is there (it is only renamed into place after its checksum matched).
pub fn model_ready() -> bool {
    model_path().metadata().map(|m| m.len() == MODEL_SIZE).unwrap_or(false)
}

/// Download the model and verify it. `progress(done, total)` is called while it loads.
pub fn download_model(mut progress: impl FnMut(u64, u64)) -> Result<(), String> {
    if model_ready() {
        return Ok(());
    }
    std::fs::create_dir_all(model_dir()).map_err(|e| e.to_string())?;
    let part = model_dir().join(format!("{MODEL_FILE}.part"));
    let resp = crate::updater::agent().get(MODEL_URL).call().map_err(|e| e.to_string())?;
    let mut reader = resp.into_reader();
    let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        if done > MODEL_SIZE + 1_000_000 {
            break; // not the file we expect
        }
        progress(done, MODEL_SIZE);
    }
    drop(file);
    let got = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>();
    if got != MODEL_SHA256 || done != MODEL_SIZE {
        let _ = std::fs::remove_file(&part);
        log::error!("speech model: checksum {got}, {done} bytes");
        return Err(t("model_hash").into());
    }
    std::fs::rename(&part, model_path()).map_err(|e| e.to_string())?;
    log::info!("speech model downloaded ({done} bytes)");
    Ok(())
}

/// Subtitles (SRT) of what is said in `src`. `track`: audio track to listen to (the microphone
/// track of clips with separate tracks gives the cleanest result); `lang`: "de", "en" or "auto".
pub fn transcribe(ffmpeg: &Path, src: &Path, track: u32, lang: &str) -> Result<String, String> {
    if !model_ready() {
        return Err(t("model_missing").into());
    }
    let lang = if ["de", "en"].contains(&lang) { lang } else { "auto" };
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let name = format!("sub-{}-{stamp}.srt", std::process::id());
    // ffmpeg runs in the model folder: the filter options only name files, no path escaping.
    let filter = format!(
        "aresample=16000,whisper=model={MODEL_FILE}:language={lang}:queue=10:destination={name}:format=srt:max_len=60"
    );
    let out = hidden_command(ffmpeg)
        .current_dir(model_dir())
        .args(["-hide_banner", "-loglevel", "error"])
        .args(crate::util::input(src))
        .args(["-map", &format!("0:a:{track}"), "-vn", "-af", &filter, "-f", "null", "-"])
        .output()
        .map_err(|e| e.to_string())?;
    let file = model_dir().join(&name);
    let srt = std::fs::read_to_string(&file).unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        log::warn!("whisper failed: {err}");
        return Err(err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("ffmpeg").to_string());
    }
    log::info!("subtitles for {}: {} bytes", src.display(), srt.len());
    if srt.trim().is_empty() {
        return Err(t("sub_none").into());
    }
    Ok(srt)
}

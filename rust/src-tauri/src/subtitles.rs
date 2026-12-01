//! Automatic subtitles: speech recognition with whisper.cpp, which is built into ffmpeg
//! (the "whisper" audio filter). Runs on this PC; only the speech model is downloaded once
//! (about 148 MB, checked against its SHA-256).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest, Sha256};

use crate::config;
use crate::exports::output;
use crate::i18n::t;
use crate::util::background_command;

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
    let _one = Loading::new()?;
    std::fs::create_dir_all(model_dir()).map_err(|e| e.to_string())?;
    let part = Part(model_dir().join(format!("{MODEL_FILE}.part")));
    let resp = crate::updater::agent().get(MODEL_URL).call().map_err(|e| e.to_string())?;
    receive(resp.into_reader(), &part.0, MODEL_SIZE, MODEL_SHA256, &mut progress)?;
    std::fs::rename(&part.0, model_path()).map_err(|e| e.to_string())?;
    log::info!("speech model downloaded ({MODEL_SIZE} bytes)");
    Ok(())
}

/// Only one download at a time: they would write to the same file.
#[derive(Debug)]
struct Loading;

static LOADING: AtomicBool = AtomicBool::new(false);

impl Loading {
    fn new() -> Result<Loading, String> {
        if LOADING.swap(true, Ordering::SeqCst) { Err(t("model_loading").into()) } else { Ok(Loading) }
    }
}

impl Drop for Loading {
    fn drop(&mut self) {
        LOADING.store(false, Ordering::SeqCst);
    }
}

/// A file that is not finished yet; whatever is left of it goes when this is dropped.
struct Part(PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Write what `reader` gives to `part`. Err unless it is exactly what was expected.
fn receive(mut reader: impl Read, part: &Path, size: u64, sha256: &str, progress: &mut impl FnMut(u64, u64)) -> Result<(), String> {
    let mut file = std::fs::File::create(part).map_err(|e| e.to_string())?;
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
        if done > size + 1_000_000 {
            break; // not the file we expect
        }
        progress(done, size);
    }
    drop(file);
    let got = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>();
    if got != sha256 || done != size {
        log::error!("speech model: checksum {got}, {done} bytes");
        return Err(t("model_hash").into());
    }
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
    let file = Part(model_dir().join(&name));
    let out = output(
        background_command(ffmpeg)
            .current_dir(model_dir())
            .args(["-hide_banner", "-loglevel", "error"])
            .args(crate::util::input(src))
            .args(["-map", &format!("0:a:{track}"), "-vn", "-af", &filter, "-f", "null", "-"]),
    )?;
    let srt = std::fs::read_to_string(&file.0).unwrap_or_default();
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Gives some bytes, then the connection is gone.
    struct Broken(usize);

    impl Read for Broken {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.0 == 0 {
                return Err(std::io::ErrorKind::ConnectionReset.into());
            }
            let n = self.0.min(buf.len());
            self.0 -= n;
            Ok(n)
        }
    }

    #[test]
    fn a_failed_download_leaves_nothing() {
        let dir = crate::watermark::Work::new("sub-test").unwrap();
        let file = dir.0.join("model.part");
        let data = vec![7u8; 700_000];
        let sha: String = Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
        let mut seen = 0;
        // Complete: it is there until it gets its name.
        {
            let part = Part(file.clone());
            receive(&data[..], &part.0, 700_000, &sha, &mut |done, _| seen = done).unwrap();
            assert_eq!((seen, file.metadata().unwrap().len()), (700_000, 700_000));
        }
        // The connection breaks, the end is missing, something else arrives, far too much arrives.
        for what in 0..4 {
            let part = Part(file.clone());
            let r = match what {
                0 => receive(Broken(300_000), &part.0, 700_000, &sha, &mut |_, _| {}),
                1 => receive(&data[..699_999], &part.0, 700_000, &sha, &mut |_, _| {}),
                2 => receive(&vec![8u8; 700_000][..], &part.0, 700_000, &sha, &mut |_, _| {}),
                _ => receive(std::io::repeat(7), &part.0, 700_000, &sha, &mut |_, _| {}),
            };
            assert!(r.is_err() && file.exists(), "{what}");
            drop(part);
            assert!(!file.exists(), "{what}");
        }
    }

    #[test]
    fn one_download_at_a_time() {
        let first = Loading::new().unwrap();
        assert_eq!(Loading::new().unwrap_err(), t("model_loading"));
        drop(first);
        assert!(Loading::new().is_ok());
        assert!(Loading::new().is_ok(), "free again after that");
    }
}

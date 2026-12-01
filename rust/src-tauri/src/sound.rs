//! ClipTool's own sounds: short, made here (no recordings, no files), so a saved clip sounds like
//! ClipTool and not like Windows.

use std::f64::consts::TAU;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use windows::core::PCWSTR;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};

const RATE: u32 = 48_000;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sound {
    /// A clip was saved: three bright notes going up.
    Saved,
    /// A marker or a screenshot: one of them.
    Tick,
    /// It did not work: two low notes going down.
    Failed,
}

/// (frequency, start, how long it rings) of the notes, in Hz and seconds.
fn notes(s: Sound) -> &'static [(f64, f64, f64)] {
    match s {
        Sound::Saved => &[(987.77, 0.0, 0.09), (1318.51, 0.085, 0.10), (1975.53, 0.17, 0.17)],
        Sound::Tick => &[(1975.53, 0.0, 0.06)],
        Sound::Failed => &[(311.13, 0.0, 0.12), (233.08, 0.16, 0.16)],
    }
}

/// The samples, mono, between -1 and 1.
fn samples(s: Sound, volume: u32) -> Vec<f64> {
    let n = notes(s);
    let len = n.iter().map(|x| x.1 + 5.0 * x.2).fold(0.0, f64::max);
    let total = (len * RATE as f64) as usize;
    let mut v: Vec<f64> = (0..total)
        .map(|i| {
            let t = i as f64 / RATE as f64;
            n.iter()
                .filter(|x| t >= x.1)
                .map(|(f, at, ring)| {
                    let t = t - at;
                    // Soft beginning, then it fades like a bell; the overtones fade faster.
                    let tone = (TAU * f * t).sin() + 0.35 * (TAU * 2.0 * f * t).sin() * (-t / ring).exp()
                        + 0.12 * (TAU * 3.0 * f * t).sin() * (-2.0 * t / ring).exp();
                    tone * (t / 0.004).min(1.0) * (-t / ring).exp()
                })
                .sum::<f64>()
                // The end comes softly, too.
                * ((len - t) / 0.02).min(1.0)
        })
        .collect();
    // Loudness is felt roughly like a power of the amplitude.
    let level = 0.8 * (volume.min(100) as f64 / 100.0).powf(1.5);
    let peak = v.iter().fold(0.0f64, |a, b| a.max(b.abs())).max(1e-9);
    v.iter_mut().for_each(|x| *x *= level / peak);
    v
}

/// As a WAV file in memory (16 bit, stereo).
fn wav(s: Sound, volume: u32) -> Vec<u8> {
    let data: Vec<u8> = samples(s, volume)
        .iter()
        .flat_map(|x| {
            let b = ((x * 32767.0) as i16).to_le_bytes();
            [b[0], b[1], b[0], b[1]]
        })
        .collect();
    let mut w = Vec::with_capacity(44 + data.len());
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    for x in [1u16, 2] {
        w.extend_from_slice(&x.to_le_bytes()); // PCM, two channels
    }
    w.extend_from_slice(&RATE.to_le_bytes());
    w.extend_from_slice(&(RATE * 4).to_le_bytes());
    for x in [4u16, 16] {
        w.extend_from_slice(&x.to_le_bytes()); // bytes per frame, bits per sample
    }
    w.extend_from_slice(b"data");
    w.extend_from_slice(&(data.len() as u32).to_le_bytes());
    w.extend_from_slice(&data);
    w
}

/// Play it on the default device, in the background. Windows plays one after the other; if more
/// wait, only the newest is played.
pub fn play(s: Sound, volume: u32) {
    static NEWEST: AtomicU64 = AtomicU64::new(0);
    static PLAYING: Mutex<()> = Mutex::new(());
    if volume == 0 {
        return;
    }
    let n = NEWEST.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        let _one = PLAYING.lock().unwrap_or_else(|e| e.into_inner());
        if NEWEST.load(Ordering::SeqCst) != n {
            return;
        }
        let w = wav(s, volume);
        // Windows plays from this memory: it has to stay until the sound is over (SND_SYNC).
        let ok = unsafe { PlaySoundW(PCWSTR(w.as_ptr() as *const u16), HMODULE::default(), SND_MEMORY | SND_SYNC | SND_NODEFAULT) };
        if !ok.as_bool() {
            log::warn!("the sound could not be played");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_are_short_and_not_too_loud() {
        for s in [Sound::Saved, Sound::Tick, Sound::Failed] {
            let v = samples(s, 100);
            let secs = v.len() as f64 / RATE as f64;
            assert!((0.2..1.2).contains(&secs), "{s:?}: {secs} s");
            let peak = |v: &[f64]| v.iter().fold(0.0f64, |a, b| a.max(b.abs()));
            assert!((peak(&v) - 0.8).abs() < 0.001, "{s:?}");
            // No click: it begins and ends with silence, and no step is big.
            assert!(v[0].abs() < 0.01 && v[v.len() - 1].abs() < 0.01, "{s:?}");
            let step = v.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
            assert!(step < 0.5, "{s:?}: {step}");
            // Quieter with less volume, never silent.
            let p: Vec<f64> = [100, 60, 20, 5].iter().map(|x| peak(&samples(s, *x))).collect();
            assert!(p.windows(2).all(|w| w[1] < w[0]) && p[3] > 0.005, "{s:?}: {p:?}");
            assert_eq!(peak(&samples(s, 500)), peak(&samples(s, 100)));
        }
        assert_ne!(samples(Sound::Saved, 60), samples(Sound::Failed, 60));
    }

    #[test]
    fn a_wav_file_ffmpeg_reads() {
        let w = wav(Sound::Saved, 60);
        assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()) as usize, w.len() - 8);
        assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()) as usize, w.len() - 44);
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let p = std::env::temp_dir().join(format!("cliptool-sound-test-{}.wav", std::process::id()));
        std::fs::write(&p, &w).unwrap();
        let o = crate::util::hidden_command(&ff).args(["-hide_banner", "-i"]).arg(&p).output().unwrap();
        let _ = std::fs::remove_file(&p);
        let o = String::from_utf8_lossy(&o.stderr);
        assert!(o.contains("pcm_s16le") && o.contains("48000 Hz, stereo"), "{o}");
    }

    /// Very quietly, and what this process plays is recorded along (needs a sound device).
    #[test]
    #[ignore]
    fn is_really_played() {
        use std::sync::{Arc, Mutex};
        let heard: Arc<Mutex<Vec<f32>>> = Arc::default();
        let h = heard.clone();
        let cap = crate::proc_audio::ProcessCapture::start(std::process::id(), Box::new(move |f: &[[f32; 2]]| {
            h.lock().unwrap().extend(f.iter().map(|x| x[0].abs()));
        })).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(400));
        play(Sound::Saved, 8);
        std::thread::sleep(std::time::Duration::from_millis(1600));
        cap.stop();
        let v = heard.lock().unwrap();
        let loud = v.iter().filter(|x| **x > 0.002).count() as f64 / RATE as f64;
        let peak = v.iter().fold(0.0f32, |a, b| a.max(*b));
        eprintln!("heard {loud:.2} s above 0.002, peak {peak:.4}");
        assert!(loud > 0.1 && peak > 0.01);
    }

    /// Writes the sounds into the folder CLIPTOOL_SOUND_DIR, to listen to them.
    #[test]
    #[ignore]
    fn write_sounds() {
        let dir = std::path::PathBuf::from(std::env::var("CLIPTOOL_SOUND_DIR").unwrap());
        for (s, n) in [(Sound::Saved, "saved"), (Sound::Tick, "tick"), (Sound::Failed, "failed")] {
            std::fs::write(dir.join(format!("{n}.wav")), wav(s, 60)).unwrap();
        }
    }
}

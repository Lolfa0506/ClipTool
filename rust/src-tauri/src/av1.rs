//! AV1 in the replay buffer. ffmpeg writes AV1 into MPEG-TS, but cannot read it back ("muxed as
//! a private data stream and may not be recognized upon reading"): a clip made the usual way
//! would find no picture. So the picture is taken out of the stream here and handed to ffmpeg
//! as IVF, with its own timestamps; the sound goes along as a small transport stream.

use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use crate::buffer::{payload_start, pid, pmt_pid_of, TS_INPUT, VIDEO_PID};
use crate::util::hidden_command;

const PKT: usize = 188;
/// Timestamps of a transport stream: 90 kHz, 33 bits.
const CLOCK: f64 = 90_000.0;
const WRAP: i64 = 1 << 33;

/// A transport stream in pieces: PAT and PMT, then chunks in memory; or files; or files opened before
/// (what happens to their names then does not matter: an open file stays readable when it is deleted).
pub enum Src {
    Mem(Vec<u8>, Vec<Arc<Vec<u8>>>),
    Files(Vec<PathBuf>),
    Open(Vec<File>),
}

impl Src {
    /// All of it, in order. `f` returns false to stop early.
    fn read(&self, mut f: impl FnMut(&[u8]) -> io::Result<bool>) -> io::Result<()> {
        match self {
            Src::Mem(header, data) => {
                for d in std::iter::once(header.as_slice()).chain(data.iter().map(|d| d.as_slice())) {
                    if !f(d)? {
                        return Ok(());
                    }
                }
            }
            Src::Files(paths) => {
                let mut buf = vec![0u8; PKT * 4096];
                for p in paths {
                    if !Self::read_file(File::open(p)?, &mut buf, &mut f)? {
                        return Ok(());
                    }
                }
            }
            Src::Open(files) => {
                let mut buf = vec![0u8; PKT * 4096];
                for mut file in files {
                    file.seek(SeekFrom::Start(0))?; // (it may have been read before)
                    if !Self::read_file(file, &mut buf, &mut f)? {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }

    /// One file into `f`. False if `f` wants no more.
    fn read_file(mut file: impl Read, buf: &mut [u8], f: &mut impl FnMut(&[u8]) -> io::Result<bool>) -> io::Result<bool> {
        loop {
            let n = file.read(buf)?;
            if n == 0 {
                return Ok(true);
            }
            if !f(&buf[..n])? {
                return Ok(false);
            }
        }
    }

    /// All of it into `out`.
    pub fn copy_to(&self, out: &mut impl Write) -> io::Result<()> {
        self.read(|d| out.write_all(d).map(|_| true))
    }

    /// Packet by packet. `f` returns false to stop early.
    fn packets(&self, mut f: impl FnMut(&[u8]) -> io::Result<bool>) -> io::Result<()> {
        let mut rest: Vec<u8> = Vec::with_capacity(2 * PKT);
        self.read(|mut data| {
            // A packet that began at the end of the piece before.
            while !rest.is_empty() && !data.is_empty() {
                let n = (PKT - rest.len()).min(data.len());
                rest.extend_from_slice(&data[..n]);
                data = &data[n..];
                if rest.len() == PKT {
                    let go_on = f(&rest)?;
                    rest.clear();
                    if !go_on {
                        return Ok(false);
                    }
                }
            }
            let mut i = 0;
            while i + PKT <= data.len() {
                if data[i] != 0x47 {
                    i += 1; // lost sync (a file that was cut off): look for the next packet
                    continue;
                }
                if !f(&data[i..i + PKT])? {
                    return Ok(false);
                }
                i += PKT;
            }
            while i < data.len() && data[i] != 0x47 {
                i += 1;
            }
            rest.extend_from_slice(&data[i..]);
            Ok(true)
        })
    }
}

/// Where the payload of a packet begins.
fn payload(p: &[u8]) -> Option<usize> {
    let i = match (p[3] >> 4) & 3 {
        1 => 4,
        3 => 5 + p[4] as usize,
        _ => return None,
    };
    (i < PKT).then_some(i)
}

/// Packet that begins a frame (or a piece of sound): its timestamp and where the data begins.
fn pes(p: &[u8]) -> Option<(u64, usize)> {
    let i = payload(p)?;
    if i + 14 > PKT || p[i..i + 3] != [0, 0, 1] || p[i + 7] & 0x80 == 0 {
        return None;
    }
    let t = &p[i + 9..i + 14];
    let pts = ((t[0] as u64 >> 1) & 7) << 30 | (t[1] as u64) << 22 | (t[2] as u64 >> 1) << 15 | (t[3] as u64) << 7 | t[4] as u64 >> 1;
    let data = i + 9 + p[i + 8] as usize;
    (data <= PKT).then_some((pts, data))
}

/// Stream type of the picture, from a PMT packet.
fn video_type(p: &[u8]) -> Option<u8> {
    let mut i = payload(p)?;
    i += 1 + p[i] as usize; // pointer field
    let word = |j: usize| -> Option<usize> { Some(((*p.get(j)? as usize) << 8) | *p.get(j + 1)? as usize) };
    let end = (i + 3 + (word(i + 1)? & 0xfff)).checked_sub(4)?.min(PKT); // without CRC
    let mut j = i + 12 + (word(i + 10)? & 0xfff);
    while j + 5 <= end {
        if word(j + 1)? & 0x1fff == VIDEO_PID as usize {
            return Some(p[j]);
        }
        j += 5 + (word(j + 3)? & 0xfff);
    }
    None
}

/// Stream type of AV1 pictures: ffmpeg labels them "private data", which no other codec of the recorder is.
pub const AV1_TYPE: u8 = 0x06;
/// Stream type of HEVC pictures.
pub const HEVC_TYPE: u8 = 0x24;

/// The picture of this stream is AV1.
pub fn is_av1(src: &Src) -> bool {
    picture_type(src) == Some(AV1_TYPE)
}

/// Stream type of the picture of this stream (`AV1_TYPE`, `HEVC_TYPE`, 0x1b for H.264), from its first PMT.
pub fn picture_type(src: &Src) -> Option<u8> {
    let (mut pmt, mut found, mut n) = (None, None, 0);
    let _ = src.packets(|p| {
        n += 1;
        if pid(p) == 0 {
            pmt = pmt_pid_of(p).or(pmt);
        } else if Some(pid(p)) == pmt && payload_start(p) {
            found = video_type(p);
        }
        Ok(found.is_none() && n < 500_000)
    });
    found
}

/// `b` after `a`, in ticks; the clock wraps around.
fn ticks(a: u64, b: u64) -> i64 {
    let d = (b as i64 - a as i64).rem_euclid(WRAP);
    if d >= WRAP / 2 { d - WRAP } else { d }
}

/// Everything but the picture goes to `sound`. Returns the timestamps at which picture and
/// sound begin.
fn take_sound(src: &Src, mut sound: impl Write) -> io::Result<(Option<u64>, Option<u64>)> {
    let (mut video, mut first): (Option<u64>, Vec<(u16, u64)>) = (None, Vec::new());
    src.packets(|p| {
        let id = pid(p);
        let start = if payload_start(p) { pes(p).map(|x| x.0) } else { None };
        if id == VIDEO_PID {
            video = video.or(start);
        } else {
            if let Some(t) = start {
                if !first.iter().any(|(i, _)| *i == id) {
                    first.push((id, t));
                }
            }
            sound.write_all(p)?;
        }
        Ok(true)
    })?;
    sound.flush()?;
    // The earliest of the tracks is where ffmpeg puts the beginning of the sound.
    let audio = first.iter().map(|x| x.1).reduce(|a, b| if ticks(a, b) < 0 { b } else { a });
    Ok((video, audio))
}

/// The picture as IVF: a header, then every frame with its length and timestamp.
fn write_ivf(src: &Src, mut out: impl Write) -> io::Result<()> {
    let mut h = Vec::with_capacity(32);
    h.extend_from_slice(b"DKIF\0\0\x20\0AV01\0\0\0\0"); // the size of the picture is in the stream itself
    h.extend_from_slice(&(CLOCK as u32).to_le_bytes());
    h.extend_from_slice(&1u32.to_le_bytes());
    h.resize(32, 0);
    out.write_all(&h)?;
    let mut frame: Vec<u8> = Vec::with_capacity(1 << 20);
    let mut at: Option<(u64, i64)> = None; // timestamp of the frame being collected: as it is, and from the beginning
    let mut put = |t: i64, frame: &mut Vec<u8>| -> io::Result<()> {
        if !frame.is_empty() {
            out.write_all(&(frame.len() as u32).to_le_bytes())?;
            out.write_all(&(t as u64).to_le_bytes())?;
            out.write_all(frame)?;
            frame.clear();
        }
        Ok(())
    };
    src.packets(|p| {
        if pid(p) != VIDEO_PID {
            return Ok(true);
        }
        if payload_start(p) {
            let Some((pts, data)) = pes(p) else { return Ok(true) };
            let t = match at {
                Some((last, t)) => {
                    put(t, &mut frame)?;
                    t + ticks(last, pts).max(1) // each frame of AV1 in a stream is shown, in order
                }
                None => 0,
            };
            at = Some((pts, t));
            frame.extend_from_slice(&p[data..]);
        } else if let (Some(_), Some(i)) = (at, payload(p)) {
            frame.extend_from_slice(&p[i..]);
        }
        Ok(true)
    })?;
    if let Some((_, t)) = at {
        // The last frame may have been cut off (the recording is paused or was ended): not every player gets over that.
        if complete(&frame) {
            put(t, &mut frame)?;
        }
    }
    out.flush()
}

/// The parts of this frame fit its length exactly.
fn complete(frame: &[u8]) -> bool {
    let mut i = 0;
    while i < frame.len() {
        if frame[i] & 2 == 0 {
            return true; // no length given: it goes to the end
        }
        i += 1 + (frame[i] as usize >> 2 & 1);
        let (mut len, mut shift) = (0usize, 0);
        loop {
            let Some(b) = frame.get(i) else { return false };
            i += 1;
            len |= (*b as usize & 0x7f) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                break;
            }
            if shift > 28 {
                return false;
            }
        }
        i += len;
    }
    i == frame.len()
}

/// The sound next to the picture; the file goes when this does.
struct Sound(PathBuf);

impl Drop for Sound {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Folder for the sound while a clip is being saved. What an app that was ended in between left
/// there goes.
fn sound_dir() -> PathBuf {
    let dir = std::env::temp_dir().join("ClipTool-Sound");
    let _ = std::fs::create_dir_all(&dir);
    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if old.is_some_and(|t| t.as_secs() > 12 * 3600) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    dir
}

/// The picture of an unfinished clip: it gets its name when it is complete. (If ClipTool is ended
/// in between, ffmpeg takes that for the end of the picture and finishes a file that is too short.)
fn unfinished(out: &Path) -> PathBuf {
    out.with_file_name(format!(".{}{UNFINISHED}", out.file_stem().unwrap_or_default().to_string_lossy()))
}

const UNFINISHED: &str = ".cliptool.mp4";
const SOUND: &str = ".cliptool-sound";

/// Remove what a ClipTool that was ended while saving left in `dir`.
/// `since`: when ClipTool started (what is newer is being written right now).
pub fn clean(dir: &Path, since: std::time::SystemTime) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < since);
        if old && name.starts_with('.') && (name.ends_with(UNFINISHED) || name.ends_with(SOUND)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Write `out` through `write`, which gets another (hidden) name in the same folder: nobody sees half a
/// file, and a crash leaves none that looks finished.
pub fn finish(out: &Path, write: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
    let tmp = unfinished(out);
    let r = write(&tmp).and_then(|_| {
        // (A virus scanner may have the new file open for a moment.)
        let mut tries = 0;
        loop {
            match std::fs::rename(&tmp, out) {
                Ok(()) => return Ok(()),
                Err(_) if tries < 20 => tries += 1,
                Err(e) => return Err(e.to_string()),
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    });
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// Space the index of an MP4 needs, generously: `secs` of video and up to four sound tracks.
pub fn index_size(secs: f64, fps: u32) -> u64 {
    65_536 + (secs * (fps as f64 * 14.0 + 4.0 * 50.0 * 20.0)) as u64
}

/// The index goes to the front of the file, into space kept free for it. Without (None) ffmpeg writes
/// the whole file a second time to make room.
pub fn index_args(space: Option<u64>) -> Vec<String> {
    match space {
        Some(n) => vec!["-moov_size".into(), n.min(i32::MAX as u64).to_string()],
        None => vec!["-movflags".into(), "+faststart".into()],
    }
}

/// Run ffmpeg; `feed` writes what it reads. Its messages are read along, so it never waits for that
/// while this waits for it. Returns (it worked, the end of its messages).
pub fn run_with(cmd: &mut std::process::Command, feed: impl FnOnce(std::process::ChildStdin) -> io::Result<()>) -> Result<(bool, String), String> {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    crate::util::kill_with_app(&child);
    let _calm = crate::util::calm_on_game(cmd, &child);
    let err = child.stderr.take();
    let err = std::thread::spawn(move || {
        let mut s = Vec::new();
        if let Some(e) = err {
            // (Not without limit: a message for every packet of a long recording is a lot.)
            let mut e = e.take(1 << 20);
            let _ = e.read_to_end(&mut s);
            let _ = io::copy(&mut e.into_inner(), &mut io::sink());
        }
        String::from_utf8_lossy(&s).into_owned()
    });
    let fed = match child.stdin.take() {
        Some(stdin) => feed(stdin),
        None => Err(io::ErrorKind::BrokenPipe.into()),
    };
    let status = child.wait().map_err(|e| e.to_string())?;
    let said = err.join().unwrap_or_default();
    let mut tail: String = said.chars().rev().take(300).collect::<String>().chars().rev().collect();
    if let Err(e) = &fed {
        tail = format!("{e} {tail}");
    }
    Ok((fed.is_ok() && status.success(), tail))
}

/// The stream as MP4 (nothing is encoded again). `dir`: where the sound is kept meanwhile
/// (default: the temporary folder). `index`: see `index_size`.
pub fn write(ffmpeg: &Path, src: &Src, dir: Option<&Path>, out: &Path, index: u64) -> Result<(), String> {
    match write_mp4(ffmpeg, src, dir, out, Some(index)) {
        Err(e) if e.contains("moov") || e.contains("trailer") => write_mp4(ffmpeg, src, dir, out, None),
        r => r,
    }
}

fn write_mp4(ffmpeg: &Path, src: &Src, dir: Option<&Path>, out: &Path, index: Option<u64>) -> Result<(), String> {
    static N: AtomicU32 = AtomicU32::new(0);
    let name = format!(".{}-{}{SOUND}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
    // The folder may be missing or full: then next to the clip, and without sound rather than not at all.
    let dirs = [Some(dir.map(Path::to_path_buf).unwrap_or_else(sound_dir)), out.parent().map(Path::to_path_buf)];
    let mut found = None;
    for dir in dirs.into_iter().flatten() {
        let sound = Sound(dir.join(&name));
        match File::create(&sound.0).and_then(|f| take_sound(src, BufWriter::with_capacity(1 << 20, f))) {
            Ok(t) => {
                found = Some((sound, t));
                break;
            }
            Err(e) => log::warn!("sound of the clip in {}: {e}", dir.display()),
        }
    }
    let (sound, (video, audio)) = match found {
        Some((s, t)) => (Some(s), t),
        None => (None, (take_sound(src, io::sink()).map_err(|e| e.to_string())?.0, None)),
    };
    let Some(video) = video else { return Err("no picture".into()) };
    let mut last_err = String::new();
    // Second try without the sound, as for the other formats.
    for audio in [audio, None] {
        let mut cmd = hidden_command(ffmpeg);
        cmd.args(["-hide_banner", "-loglevel", "error", "-y"]);
        // ffmpeg begins each input at 0: the one that began later is moved.
        let late = audio.map_or(0.0, |a| ticks(video, a) as f64 / CLOCK);
        if late < 0.0 {
            cmd.args(["-itsoffset", &format!("{:.6}", -late)]);
        }
        cmd.args(["-probesize", "400000000", "-f", "ivf", "-i", "pipe:0"]);
        if audio.is_some() {
            if late > 0.0 {
                cmd.args(["-itsoffset", &format!("{late:.6}")]);
            }
            cmd.args(TS_INPUT).arg("-i").arg(sound.as_ref().map(|s| s.0.as_path()).unwrap_or(Path::new("")));
            cmd.args(["-map", "0:v", "-map", "1:a?"]);
        } else {
            cmd.args(["-map", "0:v"]);
        }
        cmd.args(["-c", "copy"]).args(index_args(index)).arg(out);
        let (ok, said) = run_with(&mut cmd, |stdin| write_ivf(src, BufWriter::with_capacity(1 << 20, stdin)))?;
        if ok && out.exists() {
            return Ok(());
        }
        last_err = said;
        log::warn!("saving AV1 failed (sound: {}): {last_err}", audio.is_some());
        let _ = std::fs::remove_file(out);
        if audio.is_none() {
            break;
        }
    }
    Err(last_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::Splitter;
    use std::time::SystemTime;

    fn save(ffmpeg: &Path, src: &Src, dir: Option<&Path>, out: &Path) -> Result<(), String> {
        finish(out, |tmp| write(ffmpeg, src, dir, tmp, index_size(12.0, 60)))
    }

    /// 11 s of test picture with `tracks` tones, as the recorder writes it.
    fn stream(ff: &Path, codec: &[&str], tracks: usize) -> Vec<u8> {
        let mut a: Vec<String> = ["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=60:d=11"].map(String::from).to_vec();
        for i in 0..tracks {
            a.extend(["-f".into(), "lavfi".into(), "-i".into(), format!("sine=f={}:r=48000:d=11", 400 + 100 * i)]);
        }
        for i in 0..=tracks {
            a.extend(["-map".into(), i.to_string()]);
        }
        a.extend(["-c:v".to_string()].into_iter().chain(codec.iter().map(|c| c.to_string())));
        a.extend(["-g", "120", "-force_key_frames", "expr:gte(t,n_forced*2)", "-c:a", "aac", "-f", "mpegts", "-mpegts_start_pid", "256",
                  "pipe:1"].map(String::from));
        let o = hidden_command(ff).args(&a).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        o.stdout
    }

    const AV1: [&str; 5] = ["libsvtav1", "-preset", "12", "-crf", "45"];
    const H264: [&str; 5] = ["libx264", "-preset", "ultrafast", "-bf", "0"];

    /// (header, chunks) of a stream that arrives in odd pieces.
    fn chunks(ts: &[u8]) -> (Vec<u8>, Vec<Arc<Vec<u8>>>) {
        let mut s = Splitter::new();
        let mut c = Vec::new();
        for piece in ts.chunks(7_777) {
            c.extend(s.feed(piece, SystemTime::now()));
        }
        c.extend(s.finish());
        (s.header(), c.into_iter().map(|c| c.data).collect())
    }

    /// Timestamps of the packets of every stream in seconds.
    fn times(ff: &Path, file: &Path) -> Vec<Vec<f64>> {
        let o = hidden_command(ff).args(["-v", "error", "-copyts", "-i"]).arg(file).args(["-map", "0", "-c", "copy", "-f", "framecrc", "-"])
            .output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let (mut base, mut out): (Vec<f64>, Vec<Vec<f64>>) = (Vec::new(), Vec::new());
        for l in String::from_utf8_lossy(&o.stdout).lines() {
            if let Some(tb) = l.strip_prefix("#tb ") {
                let (n, d) = tb.split_once(": ").unwrap().1.split_once('/').unwrap();
                base.push(n.parse::<f64>().unwrap() / d.trim().parse::<f64>().unwrap());
                out.push(Vec::new());
            } else if !l.starts_with('#') {
                let f: Vec<&str> = l.split(',').map(str::trim).collect();
                let i: usize = f[0].parse().unwrap();
                out[i].push(f[2].parse::<f64>().unwrap() * base[i]);
            }
        }
        out
    }

    fn decodes(ff: &Path, file: &Path, what: &str) {
        let o = hidden_command(ff).args(["-v", "error", "-i"]).arg(file).args(["-map", what, "-f", "null", "-"]).output().unwrap();
        assert!(o.status.success() && o.stderr.is_empty(), "{}", String::from_utf8_lossy(&o.stderr));
    }

    /// The way of the other formats (as in recorder.rs), to compare with.
    fn usual(ff: &Path, src: &Src, dir: &Path) -> PathBuf {
        let (ts, out) = (dir.join("usual.ts"), dir.join("usual.mp4"));
        let mut f = File::create(&ts).unwrap();
        src.read(|d| f.write_all(d).map(|_| true)).unwrap();
        let ok = hidden_command(ff).args(["-v", "error", "-y"]).args(TS_INPUT).arg("-i").arg(&ts)
            .args(["-map", "0:v", "-map", "0:a?", "-c", "copy", "-movflags", "+faststart"]).arg(&out).status().unwrap().success();
        assert!(ok);
        out
    }

    #[test]
    fn clock_wraps() {
        assert_eq!(ticks(10, 15), 5);
        assert_eq!(ticks(15, 10), -5);
        assert_eq!(ticks((WRAP - 3) as u64, 4), 7);
        assert_eq!(ticks(4, (WRAP - 3) as u64), -7);
    }

    #[test]
    fn leftovers_are_removed() {
        let dir = std::env::temp_dir().join(format!("cliptool-av1-clean-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("VALORANT_2026-12-01_1K.mp4");
        let names = [unfinished(&out), dir.join(format!(".12-3{SOUND}")), out, dir.join(".mine.mp4"), dir.join("x.cliptool.mp4"), dir.join(".a_session1.ts")];
        for n in &names {
            std::fs::write(n, b"x").unwrap();
        }
        assert!(names[0].file_name().unwrap().to_string_lossy().starts_with(".VALORANT_2026-12-01_1K."));
        let soon = std::time::Duration::from_secs(60);
        clean(&dir, std::time::SystemTime::now() - soon); // (being written right now)
        assert!(names.iter().all(|n| n.exists()));
        clean(&dir, std::time::SystemTime::now() + soon);
        assert_eq!(names.iter().map(|n| n.exists()).collect::<Vec<_>>(), [false, false, true, true, true, true]);
        // What is being written is no clip yet.
        assert_eq!(crate::library::files(&dir).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cut_off_frames() {
        let obu = |kind: u8, n: usize| -> Vec<u8> {
            let mut v = vec![kind << 3 | 2];
            let mut l = n;
            while l > 127 {
                v.push(l as u8 | 0x80);
                l >>= 7;
            }
            v.push(l as u8);
            v.extend(vec![7; n]);
            v
        };
        let frame = [obu(2, 0), obu(1, 11), obu(6, 70_000)].concat();
        assert!(complete(&frame) && complete(&obu(2, 0)) && complete(&[6 << 3, 1, 2, 3]));
        for n in [1, 3, 14, 16, 17, 5000, frame.len() - 1] {
            assert!(!complete(&frame[..n]), "{n}");
        }
        assert!(complete(&frame[..2]) && complete(&frame[..15]));
        assert!(!complete(&[0x12, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]));
    }

    /// Files opened before are read in full, and again, after they were deleted (a restart empties the
    /// buffer while a clip is being saved).
    #[test]
    fn opened_files_outlive_their_names() {
        let dir = std::env::temp_dir().join(format!("cliptool-av1-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data: Vec<Vec<u8>> = (0..3u8).map(|i| vec![0x47 + i; 3 * PKT * 4096 + 5]).collect();
        let files: Vec<File> = data.iter().enumerate().map(|(i, d)| {
            let p = dir.join(format!("seg_{i}.ts"));
            std::fs::write(&p, d).unwrap();
            File::open(&p).unwrap()
        }).collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!dir.exists());
        let src = Src::Open(files);
        for _ in 0..2 {
            let mut all = Vec::new();
            src.copy_to(&mut all).unwrap();
            assert!(all == data.concat());
        }
    }

    /// AV1 as the recorder writes it becomes an MP4 with every frame and all tracks, at the same
    /// times as H.264 does the usual way: from memory, from files, with sound that begins later
    /// or earlier, without sound, over the wrap of the clock.
    #[test]
    fn clips_from_the_buffer() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-av1-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (av1, h264) = (stream(&ff, &AV1, 3), stream(&ff, &H264, 3));
        let ((ah, ac), (hh, hc)) = (chunks(&av1), chunks(&h264));
        assert_eq!((ac.len(), hc.len()), (6, 6), "keyframes at 0, 2, 4, 6, 8, 10 s");
        assert!(is_av1(&Src::Mem(ah.clone(), ac.clone())) && !is_av1(&Src::Mem(hh.clone(), hc.clone())));
        assert_eq!(picture_type(&Src::Mem(hh.clone(), hc.clone())), Some(0x1b));
        let out = dir.join("out.mp4");
        // What the sound of a chunk is worth without its first packets: `drop` packets that are not video go.
        let late = |c: &[Arc<Vec<u8>>], drop: usize| -> Vec<Arc<Vec<u8>>> {
            let mut n = 0;
            c.iter().map(|c| {
                Arc::new(c.chunks(PKT).filter(|p| {
                    let other = pid(p) > 256 && pid(p) < 0x1000;
                    n += other as usize;
                    !other || n > drop
                }).flatten().copied().collect::<Vec<u8>>())
            }).collect()
        };
        for (what, range, drop) in [("all", 0..6, 0), ("middle", 1..4, 0), ("last", 5..6, 0), ("sound later", 1..5, 150), ("sound much later", 1..5, 700)] {
            let (a, h) = (Src::Mem(ah.clone(), late(&ac[range.clone()], drop)), Src::Mem(hh.clone(), late(&hc[range.clone()], drop)));
            save(&ff, &a, Some(&dir), &out).unwrap();
            decodes(&ff, &out, "0");
            let (x, y) = (times(&ff, &out), times(&ff, &usual(&ff, &h, &dir)));
            let frames = if range.end == 6 { (range.len() - 1) * 120 + 60 } else { range.len() * 120 };
            assert_eq!((x.len(), x[0].len()), (4, frames), "{what}");
            assert!(drop < 700 || x[1][0] - x[0][0] > 1.0, "{what}: the sound begins {} s later", x[1][0] - x[0][0]);
            for (i, (x, y)) in x.iter().zip(&y).enumerate() {
                // The interleaving of the two streams is not quite the same: a frame of sound more or less at the cuts.
                assert!(x.len().abs_diff(y.len()) <= 8, "{what}, stream {i}: {} and {} packets", x.len(), y.len());
                assert!(x.windows(2).all(|w| w[1] > w[0]), "{what}, stream {i}: in order");
                if i == 0 {
                    assert!((x[0] - y[0]).abs() < 0.2, "{what}: begins at {} and {}", x[0], y[0]);
                }
            }
            // Picture to sound: the same frame of sound lies the same time after the first frame of the picture.
            let (dx, dy) = (x[1][0] - x[0][0], y[1][0] - y[0][0]);
            let off = (dx - dy) / (1024.0 / 48000.0);
            assert!((off - off.round()).abs() < 0.02 && off.abs() < 9.0, "{what}: sound {dx} and {dy} s after the picture");
        }
        // Cut off in the middle of a frame: that one is left out, all the others are there.
        let video: Vec<(usize, bool)> = ac[2].chunks(PKT).enumerate().filter(|(_, p)| pid(p) == VIDEO_PID).map(|(i, p)| (i, payload_start(p))).collect();
        let ends: Vec<usize> = video.iter().filter(|v| v.1).map(|v| v.0).collect(); // where each frame begins
        // Packets of the picture in frame i (not the sound between them: a small frame may fit in one).
        let size = |i: usize| video.iter().filter(|v| v.0 >= ends[i] && v.0 < ends[i + 1]).count();
        let big = (0..ends.len() - 1).max_by_key(|i| size(*i)).unwrap(); // the frame with the most packets
        let cut: Vec<u8> = ac[2][..(ends[big] + 1) * PKT].to_vec();
        assert!(size(big) > 1, "the frame has more than a packet");
        save(&ff, &Src::Mem(ah.clone(), vec![ac[1].clone(), Arc::new(cut)]), Some(&dir), &out).unwrap();
        assert_eq!(times(&ff, &out)[0].len(), 120 + big, "120 frames and the whole ones of the second chunk");
        // Rubbish between the packets: found again at the next one.
        let mut torn = ac[1][..40 * PKT].to_vec();
        torn.extend([0u8; 77]);
        torn.extend_from_slice(&ac[1][40 * PKT..]);
        save(&ff, &Src::Mem(ah.clone(), vec![Arc::new(torn), ac[2].clone()]), Some(&dir), &out).unwrap();
        assert_eq!(times(&ff, &out)[0].len(), 240);
        // Pieces that end anywhere in a packet give the same picture.
        let all: Vec<u8> = ah.iter().copied().chain(ac.iter().flat_map(|c| c.iter().copied())).collect();
        let ivf = |data: Vec<Arc<Vec<u8>>>| {
            let mut v = Vec::new();
            write_ivf(&Src::Mem(Vec::new(), data), &mut v).unwrap();
            v
        };
        let one = ivf(vec![Arc::new(all.clone())]);
        for n in [1, 5, 187, 189, 4_099, 100_003] {
            let pieces: Vec<_> = if n < 5 { all[..60_000].chunks(n).map(|c| Arc::new(c.to_vec())).collect() } else { all.chunks(n).map(|c| Arc::new(c.to_vec())).collect() };
            let v = ivf(pieces);
            assert!(if n < 5 { v.len() > 5_000 && one.starts_with(&v) } else { v == one }, "pieces of {n} bytes");
        }
        // Sound that cannot be read: the clip comes without it.
        let deaf: Vec<_> = ac[1..3].iter().map(|c| Arc::new(c.chunks(PKT).flat_map(|p| {
            let mut p = p.to_vec();
            if (257..300).contains(&pid(&p)) && !payload_start(&p) || (257..300).contains(&pid(&p)) && pes(&p).is_some() {
                let from = if payload_start(&p) { pes(&p).unwrap().1 } else { payload(&p).unwrap_or(PKT) };
                p[from..].fill(0);
            }
            p
        }).collect::<Vec<u8>>())).collect();
        save(&ff, &Src::Mem(ah.clone(), deaf), Some(&dir), &out).unwrap();
        assert_eq!(times(&ff, &out).iter().map(Vec::len).collect::<Vec<_>>(), vec![240]);
        // No folder for the sound: next to the clip. None there either: the clip cannot be written, and says so.
        save(&ff, &Src::Mem(ah.clone(), ac[1..3].to_vec()), Some(&dir.join("nowhere")), &out).unwrap();
        assert_eq!(times(&ff, &out).len(), 4);
        assert!(save(&ff, &Src::Mem(ah.clone(), ac[1..3].to_vec()), Some(&dir.join("nowhere")), &dir.join("nowhere").join("out.mp4")).is_err());
        // A clip that does not work out leaves the one that is there alone, and nothing behind.
        std::fs::write(&out, b"there before").unwrap();
        assert!(save(&dir.join("no-ffmpeg.exe"), &Src::Mem(ah.clone(), ac.clone()), Some(&dir), &out).is_err());
        assert_eq!(std::fs::read(&out).unwrap(), b"there before");
        // Files, as the disk buffer has them; the last one cut off in the middle of a packet.
        let files: Vec<PathBuf> = ac.iter().enumerate().map(|(i, c)| {
            let p = dir.join(format!("seg_{i}.ts"));
            let mut d = ah.clone();
            d.extend_from_slice(c);
            if i == 5 {
                d.truncate(d.len() / PKT / 2 * PKT + 77);
            }
            std::fs::write(&p, d).unwrap();
            p
        }).collect();
        assert!(is_av1(&Src::Files(files.clone())));
        save(&ff, &Src::Files(files.clone()), None, &out).unwrap();
        let t = times(&ff, &out);
        assert!(t.len() == 4 && t[0].len() > 600 && t[0].len() < 660, "{} streams, {} frames", t.len(), t[0].len());
        decodes(&ff, &out, "0:v"); // (sound is cut off for every format)
        save(&ff, &Src::Files(files[2..4].to_vec()), None, &out).unwrap();
        assert_eq!(times(&ff, &out)[0].len(), 240);
        // Without sound: no track, or tracks that stay empty.
        let (sh, sc) = chunks(&stream(&ff, &AV1, 0));
        save(&ff, &Src::Mem(sh, sc), Some(&dir), &out).unwrap();
        assert_eq!(times(&ff, &out).len(), 1);
        save(&ff, &Src::Mem(ah.clone(), late(&ac, usize::MAX)), Some(&dir), &out).unwrap();
        assert_eq!(times(&ff, &out).iter().map(Vec::len).collect::<Vec<_>>(), vec![660]);
        // Nothing to save: an error, and no file.
        std::fs::remove_file(&out).unwrap();
        assert!(save(&ff, &Src::Mem(ah.clone(), Vec::new()), Some(&dir), &out).is_err() && !out.exists());
        assert!(save(&ff, &Src::Files(vec![dir.join("missing.ts")]), Some(&dir), &out).is_err() && !out.exists());
        // The clock wraps around in the middle (after 26.5 hours of recording).
        let shift = |c: &Arc<Vec<u8>>| -> Arc<Vec<u8>> {
            let mut d = (**c).clone();
            for p in d.chunks_mut(PKT) {
                let Some((pts, _)) = (if payload_start(p) { pes(p) } else { None }) else { continue };
                let i = payload(p).unwrap() + 9;
                let t = ((pts as i64 + WRAP - 5 * 90_000).rem_euclid(WRAP)) as u64;
                let mark = p[i] & 0xf0;
                p[i] = mark | ((t >> 30) as u8 & 7) << 1 | 1;
                p[i + 1] = (t >> 22) as u8;
                p[i + 2] = ((t >> 15) as u8) << 1 | 1;
                p[i + 3] = (t >> 7) as u8;
                p[i + 4] = (t as u8) << 1 | 1;
            }
            Arc::new(d)
        };
        let wrapped: Vec<_> = ac.iter().map(shift).collect();
        let mut ivf = Vec::new();
        write_ivf(&Src::Mem(ah.clone(), wrapped), &mut ivf).unwrap();
        let (mut i, mut t) = (32, Vec::new());
        while i < ivf.len() {
            let len = u32::from_le_bytes(ivf[i..i + 4].try_into().unwrap()) as usize;
            t.push(u64::from_le_bytes(ivf[i + 4..i + 12].try_into().unwrap()));
            i += 12 + len;
        }
        assert_eq!((t.len(), t[0], t[659]), (660, 0, 659 * 1500));
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with('.')).collect();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(left.is_empty(), "nothing is left behind: {left:?}");
    }
}

//! Replay buffer in memory (instead of 2-second files on the disk).
//!
//! ffmpeg writes one MPEG-TS stream to stdout. It is cut into chunks at every video keyframe
//! (the encoder places one every 2 seconds), so a chunk is exactly what a segment file used to
//! be. Joining chunks byte by byte gives a valid stream again; saving a clip only copies them
//! into an MP4 container. The newest chunks are kept, the rest is dropped.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::SystemTime;

/// Input options for joined buffer chunks. ffmpeg looks at the first 5 MB to find the streams
/// by default; at a high bitrate that is less than one keyframe, the audio tracks are not
/// found and the clip would have no sound. It stops looking as soon as all streams are found.
pub const TS_INPUT: [&str; 6] = ["-probesize", "400000000", "-analyzeduration", "30000000", "-f", "mpegts"];

/// PID of the video stream: ffmpeg numbers the streams from here (`-mpegts_start_pid 256`) and
/// the video is mapped first.
pub const VIDEO_PID: u16 = 256;
const PKT: usize = 188;

#[derive(Clone)]
pub struct Chunk {
    pub num: u64,
    /// When its first packet arrived (about when the keyframe was captured).
    pub start: SystemTime,
    pub data: Arc<Vec<u8>>,
}

/// Cuts a transport stream into chunks that each begin with a video keyframe.
pub struct Splitter {
    partial: Vec<u8>,
    current: Option<(u64, SystemTime, Vec<u8>)>,
    /// Size of the last chunk (the next one will be about as big).
    size: usize,
    next_num: u64,
    pmt_pid: Option<u16>,
    pat: Option<Vec<u8>>,
    pmt: Option<Vec<u8>>,
}

pub fn pid(p: &[u8]) -> u16 {
    (((p[1] & 0x1f) as u16) << 8) | p[2] as u16
}

pub fn payload_start(p: &[u8]) -> bool {
    p[1] & 0x40 != 0
}

/// Packet carries the random access flag (ffmpeg sets it on the first packet of a keyframe).
fn random_access(p: &[u8]) -> bool {
    let afc = (p[3] >> 4) & 3;
    (afc == 2 || afc == 3) && p[4] > 0 && p[5] & 0x40 != 0
}

/// PMT PID from a PAT packet.
pub fn pmt_pid_of(p: &[u8]) -> Option<u16> {
    let afc = (p[3] >> 4) & 3;
    let mut i = 4;
    if afc == 2 || afc == 3 {
        i += 1 + p[4] as usize;
    }
    if !payload_start(p) || i >= PKT {
        return None;
    }
    i += 1 + p[i] as usize; // pointer field
    // table_id(1) section_length(2) ts_id(2) version(1) section(1) last_section(1), then programs
    let start = i + 8;
    let len = (((p.get(i + 1)? & 0x0f) as usize) << 8) | *p.get(i + 2)? as usize;
    let end = (i + 3 + len).saturating_sub(4).min(PKT); // without CRC
    let mut j = start;
    while j + 4 <= end {
        let program = ((p[j] as u16) << 8) | p[j + 1] as u16;
        let pid = (((p[j + 2] & 0x1f) as u16) << 8) | p[j + 3] as u16;
        if program != 0 {
            return Some(pid);
        }
        j += 4;
    }
    None
}

impl Default for Splitter {
    fn default() -> Self {
        Self::new()
    }
}

impl Splitter {
    pub fn new() -> Self {
        Splitter { partial: Vec::new(), current: None, size: 4 << 20, next_num: 0, pmt_pid: None, pat: None, pmt: None }
    }

    /// PAT and PMT, to put in front of chunks when they are written out (a chunk may begin
    /// before the stream repeats them).
    pub fn header(&self) -> Vec<u8> {
        let mut h = Vec::with_capacity(2 * PKT);
        if let (Some(a), Some(b)) = (&self.pat, &self.pmt) {
            h.extend_from_slice(a);
            h.extend_from_slice(b);
        }
        h
    }

    /// Number and start of the chunk being written right now.
    pub fn current(&self) -> Option<(u64, SystemTime)> {
        self.current.as_ref().map(|c| (c.0, c.1))
    }

    /// Feed bytes from ffmpeg. Returns the chunks this data completed.
    pub fn feed(&mut self, data: &[u8], now: SystemTime) -> Vec<Chunk> {
        self.partial.extend_from_slice(data);
        let buf = std::mem::take(&mut self.partial);
        let mut done = Vec::new();
        let mut i = 0;
        // What belongs to the current chunk is copied in one piece.
        let mut from = 0;
        while i + PKT <= buf.len() {
            if buf[i] != 0x47 {
                // Lost sync (should not happen on a pipe): look for the next packet start.
                self.append(&buf[from..i]);
                i += 1;
                from = i;
                continue;
            }
            let p = &buf[i..i + PKT];
            let id = pid(p);
            if id == 0 {
                if let Some(pm) = pmt_pid_of(p) {
                    self.pmt_pid = Some(pm);
                }
                self.pat = Some(p.to_vec());
            } else if Some(id) == self.pmt_pid && payload_start(p) {
                self.pmt = Some(p.to_vec());
            }
            if id == VIDEO_PID && payload_start(p) && random_access(p) {
                self.append(&buf[from..i]);
                from = i;
                done.extend(self.finish());
                self.current = Some((self.next_num, now, Vec::with_capacity((self.size + self.size / 8).clamp(1 << 16, 256 << 20))));
                self.next_num += 1;
            }
            i += PKT;
        }
        self.append(&buf[from..i]);
        self.partial = buf;
        self.partial.drain(..i);
        done
    }

    fn append(&mut self, data: &[u8]) {
        if let Some(c) = self.current.as_mut() {
            c.2.extend_from_slice(data);
        }
    }

    /// The chunk still being written (at the end of the stream).
    pub fn finish(&mut self) -> Option<Chunk> {
        self.current.take().map(|(num, start, mut bytes)| {
            self.size = bytes.len();
            bytes.shrink_to_fit(); // (the ring keeps it for minutes)
            Chunk { num, start, data: Arc::new(bytes) }
        })
    }
}

/// The newest chunks, at most `keep` of them and at most `max_bytes`.
pub struct Ring {
    pub chunks: VecDeque<Chunk>,
    bytes: usize,
    pub keep: usize,
    /// So many more while a clip is being saved (its drive may have to wake up first).
    pub spare: usize,
    pub max_bytes: usize,
}

impl Ring {
    pub fn new(keep: usize, max_bytes: usize) -> Self {
        Ring { chunks: VecDeque::new(), bytes: 0, keep: keep.max(2), spare: 0, max_bytes }
    }

    pub fn push(&mut self, c: Chunk) {
        self.bytes += c.data.len();
        self.chunks.push_back(c);
        while self.chunks.len() > self.keep + self.spare || (self.bytes > self.max_bytes && self.chunks.len() > 2) {
            if let Some(old) = self.chunks.pop_front() {
                self.bytes -= old.data.len();
            }
        }
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

/// Memory for the buffer: `seconds` of video at `bitrate_mbps` (the encoder's upper limit),
/// with 15 % headroom and the audio.
pub fn estimate_bytes(seconds: u32, bitrate_mbps: u32) -> u64 {
    let per_s = bitrate_mbps as u64 * 1_000_000 / 8 + 40_000;
    per_s * seconds as u64 * 115 / 100
}

/// Space a buffer on the disk leaves free on its drive: for Windows, the game and the clips.
pub const DISK_RESERVE: u64 = 3 << 30;
/// So many seconds a buffer on the disk keeps however full its drive is: fewer would be no buffer at all.
pub const MIN_DISK_SECONDS: u32 = 30;

/// How many seconds a buffer on the disk may keep at `bitrate_mbps` with `free` bytes free on its drive: as many
/// as fit beside `DISK_RESERVE`, with `extra` seconds of chunks kept on top of them.
pub fn disk_seconds(extra: u32, bitrate_mbps: u32, free: u64) -> u32 {
    let room = free.saturating_sub(DISK_RESERVE);
    let per_s = estimate_bytes(1, bitrate_mbps) + 1; // (rounded up)
    let fit = (room / per_s).saturating_sub(extra as u64);
    fit.clamp(MIN_DISK_SECONDS as u64, u32::MAX as u64) as u32
}

/// Bytes this program may still write on the drive of the folder `dir` (None if Windows does not say).
pub fn free_space(dir: &std::path::Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// Physical memory of this PC in bytes (0 if unknown).
pub fn total_ram() -> u64 {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() { m.ullTotalPhys } else { 0 }
}

/// Keep the buffer in memory? "ram" / "disk" as set (but not more than half of the PC's memory);
/// "auto": in memory if it is small (400 MB, and a sixteenth of it), otherwise on the disk: the memory
/// is the game's.
pub fn use_ram(setting: &str, seconds: u32, bitrate_mbps: u32, ram: u64) -> bool {
    let need = estimate_bytes(seconds, bitrate_mbps);
    match setting {
        "ram" => ram == 0 || need <= ram / 2,
        "disk" => false,
        _ => need <= 400_000_000 && (ram == 0 || need <= ram / 16),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::hidden_command;

    fn ts(ff: &std::path::Path, secs: u32) -> Vec<u8> {
        hidden_command(ff)
            .args(["-v", "error", "-f", "lavfi", "-i", &format!("testsrc2=s=320x180:r=30:d={secs}"), "-f", "lavfi", "-i",
                   &format!("sine=r=48000:d={secs}"), "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-preset", "ultrafast",
                   "-g", "60", "-force_key_frames", "expr:gte(t,n_forced*2)", "-c:a", "aac", "-f", "mpegts",
                   "-mpegts_start_pid", "256", "pipe:1"])
            .output()
            .unwrap()
            .stdout
    }

    #[test]
    fn decisions() {
        assert!(use_ram("ram", 1800, 50, 32_000_000_000) && !use_ram("ram", 1800, 400, 32_000_000_000));
        assert!(!use_ram("disk", 30, 5, 64_000_000_000));
        // 30 s at 40 Mbit/s is about 170 MB: in memory on a 16 GB PC, not on a 2 GB one.
        assert!(use_ram("auto", 30, 40, 16_000_000_000));
        assert!(!use_ram("auto", 30, 40, 2_000_000_000));
        assert!(!use_ram("auto", 120, 40, 64_000_000_000)); // 2 min would be 690 MB
        assert!(!use_ram("auto", 1800, 40, 64_000_000_000)); // 30 min would be 10 GB
        let mut r = Ring::new(3, usize::MAX);
        for n in 0..5 {
            r.push(Chunk { num: n, start: SystemTime::now(), data: Arc::new(vec![0; 10]) });
        }
        assert_eq!(r.chunks.iter().map(|c| c.num).collect::<Vec<_>>(), vec![2, 3, 4]);
        assert_eq!(r.bytes(), 30);
        let mut r = Ring::new(100, 25);
        for n in 0..5 {
            r.push(Chunk { num: n, start: SystemTime::now(), data: Arc::new(vec![0; 10]) });
        }
        assert_eq!(r.chunks.len(), 2);
    }

    #[test]
    fn disk_buffer_fits_its_drive() {
        // A big drive: far more than the longest buffer (30 min at 200 Mbit/s are about 52 GB).
        assert!(disk_seconds(36, 200, 1 << 40) > 1800);
        // Room for 10 min and the extra chunks at 100 Mbit/s beside the reserve: 10 min, not more.
        let free = DISK_RESERVE + estimate_bytes(600 + 36, 100);
        assert!((599..=600).contains(&disk_seconds(36, 100, free)), "{}", disk_seconds(36, 100, free));
        // What is kept never needs more than that.
        let secs = disk_seconds(36, 100, free);
        assert!(estimate_bytes(secs + 36, 100) <= free - DISK_RESERVE);
        // A drive that is nearly full: the least there is, not none.
        assert_eq!(disk_seconds(36, 100, DISK_RESERVE / 2), MIN_DISK_SECONDS);
        assert_eq!(disk_seconds(36, 100, 0), MIN_DISK_SECONDS);
        // Windows says how much is free on the drive of a folder.
        assert!(free_space(&std::env::temp_dir()).is_some_and(|f| f > 0));
    }

    /// Real stream from ffmpeg, fed in odd-sized pieces: one chunk per keyframe (every 2 s), and
    /// chunks joined behind the header give a stream ffmpeg reads with the right length.
    /// High bitrate (big keyframes) with four audio tracks, like a 1080p recording at 100+ Mbit/s:
    /// joined chunks keep their sound.
    #[test]
    fn keeps_sound_at_high_bitrate() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-bitrate-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ts = dir.join("high.ts");
        let mut args: Vec<String> = ["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1920x1080:r=60:d=5,noise=alls=80:allf=t"]
            .map(String::from).to_vec();
        for f in [440, 550, 660, 770] {
            args.extend(["-f".into(), "lavfi".into(), "-i".into(), format!("sine=f={f}:r=48000:d=5")]);
        }
        args.extend(["-map", "0:v", "-map", "1:a", "-map", "2:a", "-map", "3:a", "-map", "4:a", "-c:v", "libx264", "-preset", "ultrafast",
                     "-b:v", "150M", "-g", "120", "-c:a", "aac", "-f", "mpegts", "-mpegts_start_pid", "256"].map(String::from));
        args.push(ts.to_string_lossy().into_owned());
        assert!(hidden_command(&ff).args(&args).status().unwrap().success());
        assert!(std::fs::metadata(&ts).unwrap().len() > 40_000_000, "test stream must be big");
        let audio = |input: &[&str]| -> usize {
            let out = dir.join("joined.mp4");
            let _ = std::fs::remove_file(&out);
            let ok = hidden_command(&ff).args(["-v", "error", "-y"]).args(input).arg("-i").arg(&ts)
                .args(["-map", "0:v", "-map", "0:a?", "-c", "copy"]).arg(&out).status().unwrap().success();
            if !ok {
                return 0;
            }
            let info = hidden_command(&ff).arg("-i").arg(&out).output().unwrap();
            String::from_utf8_lossy(&info.stderr).matches(": Audio:").count()
        };
        let without = audio(&["-f", "mpegts"]);
        let with = audio(&TS_INPUT);
        eprintln!("audio tracks found: {without} with the default probe, {with} with TS_INPUT");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(with, 4, "all four audio tracks (without the larger probe: {without})");
    }

    #[test]
    fn splits_real_stream() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let data = ts(&ff, 9);
        assert!(data.len() > 100_000);
        let mut s = Splitter::new();
        let mut chunks = Vec::new();
        for piece in data.chunks(7_777) {
            chunks.extend(s.feed(piece, SystemTime::now()));
        }
        chunks.extend(s.finish());
        assert_eq!(chunks.len(), 5, "keyframes at 0, 2, 4, 6, 8 s");
        assert!(chunks.iter().enumerate().all(|(i, c)| c.num == i as u64 && c.data.len() % PKT == 0));
        assert_eq!(s.header().len(), 2 * PKT);
        // The last two chunks (6..9 s) as a file of their own.
        let dir = std::env::temp_dir().join(format!("cliptool-buffer-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("part.ts");
        let mut bytes = s.header();
        for c in &chunks[3..] {
            bytes.extend_from_slice(&c.data);
        }
        std::fs::write(&part, &bytes).unwrap();
        let mp4 = dir.join("part.mp4");
        let ok = hidden_command(&ff).args(["-v", "error", "-y", "-i"]).arg(&part)
            .args(["-map", "0:v", "-map", "0:a", "-c", "copy"]).arg(&mp4).status().unwrap().success();
        assert!(ok);
        let d = crate::media::probe_duration(&ff, &mp4).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        // About 3 s; a little audio from around the cut comes along (as with segment files).
        assert!((2.8..3.5).contains(&d), "{d}");
    }
}

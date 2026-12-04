//! Keyframe times of an MP4 file, read from its index (no ffmpeg). The player jumps to them while the timeline is
//! dragged fast: a keyframe is there at once, any other picture needs everything since the keyframe decoded.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// An index larger than this is not read (hours of video have a few MB).
const MAX_INDEX: u64 = 64 << 20;
/// More boxes next to each other than any real file has.
const MAX_BOXES: usize = 4096;
/// More keyframes than this do not help while dragging (a file where nearly every picture is one).
const MAX_KEYS: usize = 100_000;

/// Times in seconds, in order. Empty: not known (another format, fragmented, damaged) or every picture is one.
pub fn read(path: &Path) -> Vec<f64> {
    index(path).and_then(|moov| parse(&moov)).unwrap_or_default()
}

/// The content of the "moov" box.
fn index(path: &Path) -> Option<Vec<u8>> {
    let mut f = File::open(path).ok()?;
    let end = f.metadata().ok()?.len();
    let mut at = 0u64;
    for _ in 0..MAX_BOXES {
        if at.checked_add(8)? > end {
            return None;
        }
        f.seek(SeekFrom::Start(at)).ok()?;
        let mut head = [0u8; 16];
        f.read_exact(&mut head[..8]).ok()?;
        let mut size = be32(&head, 0)? as u64;
        let mut skip = 8;
        if size == 1 {
            f.read_exact(&mut head[8..]).ok()?;
            size = be64(&head, 8)?;
            skip = 16;
        } else if size == 0 {
            size = end - at;
        }
        if size < skip {
            return None;
        }
        let next = at.checked_add(size)?;
        if &head[4..8] == b"moov" {
            let len = size - skip;
            if len > MAX_INDEX || next > end {
                return None;
            }
            let mut data = vec![0u8; len as usize];
            f.read_exact(&mut data).ok()?;
            return Some(data);
        }
        at = next;
    }
    None
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn be64(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

/// The boxes directly inside `b`: (type, content).
fn boxes(b: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while let (Some(size), Some(kind), true) = (be32(b, at), b.get(at + 4..at + 8), out.len() < MAX_BOXES) {
        let (size, skip) = match size {
            0 => (b.len() - at, 8),
            1 => match be64(b, at + 8) {
                Some(s) => (usize::try_from(s).unwrap_or(usize::MAX), 16),
                None => break,
            },
            s => (s as usize, 8),
        };
        let Some(end) = at.checked_add(size).filter(|e| size >= skip && *e <= b.len()) else { break };
        out.push((kind, &b[at + skip..end]));
        at = end;
    }
    out
}

fn child<'a>(b: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(b, |b, kind| boxes(b).into_iter().find(|(k, _)| k == &kind.as_slice()).map(|(_, c)| c))
}

/// The 32-bit numbers of a table in `stbl`, `words` per entry. Only what the file really has, whatever it claims.
fn table(stbl: &[u8], name: &[u8; 4], words: usize) -> Vec<u32> {
    let Some(b) = child(stbl, &[name]) else { return Vec::new() };
    let n = (be32(b, 4).unwrap_or(0) as usize).saturating_mul(words);
    (0..n.min(b.len() / 4)).map_while(|i| be32(b, 8 + 4 * i)).collect()
}

/// Walks over runs of (count, value): how many samples the current run still has, and its value.
struct Runs {
    list: Vec<u32>,
    at: usize,
    left: u32,
}

impl Runs {
    fn new(list: Vec<u32>) -> Runs {
        let left = list.first().copied().unwrap_or(0);
        Runs { list, at: 0, left }
    }

    /// (samples left with this value, value); None at the end.
    fn here(&mut self) -> Option<(u32, u32)> {
        while self.left == 0 {
            self.at += 2;
            self.left = *self.list.get(self.at)?;
        }
        Some((self.left, self.list.get(self.at + 1).copied()?))
    }

    fn skip(&mut self, n: u32) {
        self.left = self.left.saturating_sub(n);
    }
}

fn parse(moov: &[u8]) -> Option<Vec<f64>> {
    let movie_scale = child(moov, &[b"mvhd"]).and_then(time_scale)?;
    let trak = boxes(moov).into_iter()
        .filter(|(kind, _)| kind == b"trak")
        .map(|(_, trak)| trak)
        .find(|trak| child(trak, &[b"mdia", b"hdlr"]).and_then(|h| h.get(8..12)) == Some(b"vide"))?;
    let scale = child(trak, &[b"mdia", b"mdhd"]).and_then(time_scale)?;
    let stbl = child(trak, &[b"mdia", b"minf", b"stbl"])?;
    let shift = edit_shift(trak, movie_scale, scale);
    let mut lengths = Runs::new(table(stbl, b"stts", 2));
    let mut offsets = Runs::new(table(stbl, b"ctts", 2));
    let (mut sample, mut time) = (1u32, 0i64);
    let (mut out, mut last) = (Vec::new(), None);
    let keys = table(stbl, b"stss", 1);
    if keys.len() > MAX_KEYS {
        return None;
    }
    for key in keys {
        // Forward to the keyframe, as many samples at once as have the same length (and the same offset).
        while sample < key {
            let Some((n, length)) = lengths.here() else { break };
            let same = offsets.here().map(|(n, _)| n).unwrap_or(u32::MAX);
            let n = n.min(same).min(key - sample);
            time = time.saturating_add((n as i64).saturating_mul(length as i64));
            lengths.skip(n);
            offsets.skip(n);
            sample += n;
        }
        if sample != key || last == Some(key) {
            break; // the numbers go up, and not beyond the last sample
        }
        last = Some(key);
        let offset = offsets.here().map(|(_, o)| o as i32).unwrap_or(0);
        out.push(((time.saturating_add(offset as i64)) as f64 / scale as f64 + shift).max(0.0));
    }
    out.sort_by(|a, b| a.total_cmp(b));
    Some(out)
}

fn time_scale(b: &[u8]) -> Option<u32> {
    be32(b, if *b.first()? == 1 { 20 } else { 12 }).filter(|s| *s > 0)
}

/// Seconds the edit list moves the track: a pause in front of it, or a part left out at its start.
fn edit_shift(trak: &[u8], movie_scale: u32, scale: u32) -> f64 {
    let Some(b) = child(trak, &[b"edts", b"elst"]) else { return 0.0 };
    let long = b.first() == Some(&1);
    let mut pause = 0.0;
    for i in 0..be32(b, 4).unwrap_or(0).min(16) as usize {
        let at = 8 + i * if long { 20 } else { 12 };
        let (length, start) = if long {
            (be64(b, at), be64(b, at + 8).map(|v| v as i64))
        } else {
            (be32(b, at).map(u64::from), be32(b, at + 4).map(|v| v as i32 as i64))
        };
        match (length, start) {
            (Some(l), Some(-1)) => pause += l as f64 / movie_scale as f64,
            (Some(_), Some(s)) => return pause - s as f64 / scale as f64,
            _ => break,
        }
    }
    pause
}

#[cfg(test)]
mod tests {
    use super::*;
    // (The test program has no console in a release build: without `hidden_command` every ffmpeg opens a console
    // window of its own, and now and then one of them ends with 0xC000013A before it is done.)
    use crate::util::hidden_command;

    /// What ffmpeg itself says: the times of all keyframes.
    fn expected(ff: &Path, file: &Path) -> Vec<f64> {
        let out = hidden_command(ff).args(["-hide_banner", "-skip_frame", "nokey", "-i"]).arg(file)
            .args(["-an", "-vf", "showinfo", "-fps_mode", "passthrough", "-f", "null", "-"]).output().unwrap();
        let re = regex::Regex::new(r"pts_time:([\d.]+)").unwrap();
        re.captures_iter(&String::from_utf8_lossy(&out.stderr)).map(|c| c[1].parse().unwrap()).collect()
    }

    #[test]
    fn same_as_ffmpeg() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let dir = std::env::temp_dir().join(format!("cliptool-keys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name: &str, args: &[&str]| {
            let f = dir.join(name);
            let o = hidden_command(&ff)
                .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=160x90:r=60:d=7", "-f", "lavfi", "-i", "sine=d=7"])
                .args(args).arg(&f).output().unwrap();
            assert!(o.status.success(), "{name}: {} {}", o.status, String::from_utf8_lossy(&o.stderr));
            f
        };
        // Without and with B-frames, uneven keyframes, the index at the front or the end, cut without re-encoding.
        let x264 = ["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"];
        let with = |more: &[&'static str]| [&x264[..], more].concat();
        let plain = make("plain.mp4", &with(&["-g", "120", "-bf", "0", "-c:a", "aac", "-movflags", "+faststart"]));
        let bframes = make("b.mp4", &with(&["-g", "60", "-bf", "3", "-b_strategy", "0", "-c:a", "aac"]));
        let uneven = make("uneven.mp4", &with(&["-force_key_frames", "0.5,1.7,4.25", "-g", "1000", "-sc_threshold", "0"]));
        let hevc = make("hevc.mp4", &["-c:v", "libx265", "-preset", "ultrafast", "-x265-params", "log-level=none:keyint=60", "-tag:v", "hvc1"]);
        let cut = dir.join("cut.mp4");
        assert!(hidden_command(&ff).args(["-v", "error", "-y", "-ss", "2.5", "-i"]).arg(&plain)
            .args(["-c", "copy"]).arg(&cut).status().unwrap().success());
        for f in [&plain, &bframes, &uneven, &hevc, &cut] {
            let (got, want) = (read(f), expected(&ff, f));
            assert!(want.len() >= 2 && got.len() >= want.len(), "{}: {got:?} {want:?}", f.display());
            // (ffmpeg leaves out keyframes that a cut without re-encoding hides in front of the start.)
            for w in &want {
                assert!(got.iter().any(|g| (g - w).abs() < 0.002), "{}: {w} is missing in {got:?}", f.display());
            }
            assert!(got.len() <= want.len() + 1, "{}: {got:?} {want:?}", f.display());
            assert!(got.windows(2).all(|w| w[0] <= w[1]), "{got:?}");
        }
        // Numbers no real file has: no overflow, no endless work, no endless answer.
        let boxed = |kind: &[u8; 4], body: &[u8]| [&((body.len() + 8) as u32).to_be_bytes()[..], kind, body].concat();
        let words = |w: &[u32]| w.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();
        let movie = |stts: &[u32], stss: &[u32]| {
            let stbl = [boxed(b"stts", &words(&[&[0, stts.len() as u32 / 2], stts].concat())),
                        boxed(b"stss", &words(&[&[0, stss.len() as u32], stss].concat()))].concat();
            let mdia = [boxed(b"mdhd", &words(&[0, 0, 0, 1000, 0])), boxed(b"hdlr", &words(&[0, 0, u32::from_be_bytes(*b"vide"), 0])),
                        boxed(b"minf", &boxed(b"stbl", &stbl))].concat();
            boxed(b"moov", &[boxed(b"mvhd", &words(&[0, 0, 0, 1000, 0])), boxed(b"trak", &boxed(b"mdia", &mdia))].concat())
        };
        let odd = dir.join("odd.mp4");
        let of = |data: &[u8]| { std::fs::write(&odd, data).unwrap(); read(&odd) };
        assert_eq!(of(&movie(&[100, 500], &[1, 3, 21])), [0.0, 1.0, 10.0]);
        assert_eq!(of(&movie(&[u32::MAX, u32::MAX], &[u32::MAX])).len(), 1);
        assert_eq!(of(&movie(&[100, 500], &[1, 3, 3, 3, 5])), [0.0, 1.0]);
        assert_eq!(of(&movie(&[100, 500], &[1, 9, 4])), [0.0, 4.0]);
        assert_eq!(of(&movie(&[2, 500], &[1, 2, 3, 900])), [0.0, 0.5, 1.0]);
        assert!(of(&movie(&[1 << 30, 1], &(1..=MAX_KEYS as u32 + 1).collect::<Vec<_>>())).is_empty());
        let t0 = std::time::Instant::now();
        assert!(of(&boxed(b"free", &[]).repeat(1 << 20)).is_empty());
        assert!(of(&boxed(b"moov", &boxed(b"free", &[]).repeat(1 << 20))).is_empty());
        assert!(t0.elapsed().as_secs() < 5, "{:?}", t0.elapsed());
        // Anything else: no times, no panic.
        assert!(read(&make("frag.mp4", &with(&["-movflags", "+frag_keyframe+empty_moov"]))).is_empty());
        assert!(read(&make("x.mkv", &x264)).is_empty());
        assert!(read(&dir.join("missing.mp4")).is_empty());
        let data = std::fs::read(&bframes).unwrap();
        let broken = dir.join("broken.mp4");
        for n in (0..data.len()).step_by(data.len() / 60 + 1) {
            std::fs::write(&broken, &data[..n]).unwrap();
            let _ = read(&broken);
        }
        let start = data.windows(4).position(|w| w == b"moov").unwrap() - 4;
        for (i, v) in (start..data.len()).step_by(5).zip([0xffu8, 0, 1, 0x7f, 0x80].iter().cycle()) {
            let mut d = data[start..].to_vec();
            d[i - start] = *v;
            std::fs::write(&broken, &d).unwrap();
            let _ = read(&broken);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

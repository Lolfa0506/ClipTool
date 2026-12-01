//! Watermark on exports: the user's name (text) or picture in a corner of the video.
//!
//! Only exports get it (trim, 9:16, Discord, GIF, montage, best-of, edits); the clips the
//! recorder saves stay untouched. The files the filter reads (the picture, or the text and a
//! font) are copied into the working folder of the ffmpeg run, so the filter only names them
//! and no path needs escaping.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::config::{self, Config};

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Text(String),
    Image(PathBuf),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub kind: Kind,
    /// Corner: "tl", "tr", "bl" or "br".
    pub pos: String,
}

/// The picture chosen in the settings (converted to PNG when it was picked). In the local app
/// folder, which the window may show (preview in the settings).
pub fn image_file() -> PathBuf {
    config::local_dir().join("watermark.png")
}

pub const MAX_TEXT: usize = 60;

impl Mark {
    /// The watermark the settings ask for, or None (off, empty text, picture missing).
    pub fn from_config(cfg: &Config) -> Option<Mark> {
        if !cfg.watermark {
            return None;
        }
        let pos = if ["tl", "tr", "bl", "br"].contains(&cfg.watermark_pos.as_str()) {
            cfg.watermark_pos.clone()
        } else {
            "br".into()
        };
        let kind = if cfg.watermark_image {
            let p = image_file();
            if !p.is_file() {
                return None;
            }
            Kind::Image(p)
        } else {
            let text: String = cfg.watermark_text.replace(['\r', '\n', '\t'], " ").trim().chars().take(MAX_TEXT).collect();
            if text.is_empty() {
                return None;
            }
            Kind::Text(text)
        };
        Some(Mark { kind, pos })
    }

    /// Copy what the filter reads into `work`. Returns the font option for the text
    /// ("fontfile=font.ttf"); unused for a picture.
    pub fn prepare(&self, work: &Path) -> Result<String, String> {
        match &self.kind {
            Kind::Image(p) => {
                std::fs::copy(p, work.join("wm.png")).map_err(|e| e.to_string())?;
                Ok(String::new())
            }
            Kind::Text(t) => {
                std::fs::write(work.join("wm.txt"), t.as_bytes()).map_err(|e| e.to_string())?;
                Ok(crate::edits::copy_font(work))
            }
        }
    }

    /// Filter that draws the mark on `input` (a pad label like "[pre]") and names the result
    /// `output`, for a frame of `w` x `h`. `font` is what `prepare` returned; `tag` keeps the
    /// filter's own labels unique when one graph draws the mark several times.
    pub fn filter(&self, input: &str, output: &str, w: u32, h: u32, font: &str, tag: &str) -> String {
        let base = w.min(h).max(2) as f64;
        let margin = (base * 0.035).round().max(4.0);
        let right = self.pos.ends_with('r');
        let bottom = self.pos.starts_with('b');
        match &self.kind {
            Kind::Image(_) => {
                // About an eighth of the picture's width (a bit more in portrait).
                let lw = ((w as f64 * 0.12).max(h as f64 * 0.07).round() as u32 / 2 * 2).max(16);
                let x = if right { format!("main_w-overlay_w-{margin}") } else { format!("{margin}") };
                let y = if bottom { format!("main_h-overlay_h-{margin}") } else { format!("{margin}") };
                format!(
                    "movie=wm.png,scale={lw}:-2:flags=lanczos,format=rgba,colorchannelmixer=aa=0.9[wm{tag}];\
                     {input}[wm{tag}]overlay=x={x}:y={y}:format=auto{output}"
                )
            }
            Kind::Text(_) => {
                let fs = (base * 0.034).round().max(10.0);
                let border = (fs * 0.06).round().max(1.0);
                let x = if right { format!("w-text_w-{margin}") } else { format!("{margin}") };
                let y = if bottom { format!("h-text_h-{margin}") } else { format!("{margin}") };
                format!(
                    "{input}drawtext={font}:textfile=wm.txt:expansion=none:fontsize={fs}:fontcolor=white@0.9\
                     :borderw={border}:bordercolor=black@0.45:shadowcolor=black@0.35:shadowx=0:shadowy={border}\
                     :x={x}:y={y}{output}"
                )
            }
        }
    }
}

/// A fresh working folder for one ffmpeg run; removed again when dropped. (A new kind: also in KINDS.)
pub struct Work(pub PathBuf);

impl Work {
    pub fn new(tag: &str) -> Result<Work, String> {
        static N: AtomicU32 = AtomicU32::new(0);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        // (The clock alone may give two threads the same name.)
        let dir = std::env::temp_dir().join(format!("ClipTool-{tag}-{}-{stamp}{:03}", std::process::id(), N.fetch_add(1, Ordering::Relaxed) % 1000));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(Work(dir))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The kinds of working folders: those of `Work`, and the one of the recap.
const KINDS: [&str; 8] = ["Trim", "Share", "Discord", "Export", "Montage", "Edit", "Levels", "Recap"];

/// Remove the working folders of a ClipTool that was killed. For the start: a folder whose process still
/// runs (another ClipTool) stays.
pub fn clean_stale() {
    clean_in(&std::env::temp_dir());
}

fn clean_in(dir: &Path) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Some(pid) = owner(&e.file_name().to_string_lossy()) else { continue };
        // (A link to a folder is not one here: what it points to belongs to somebody else.)
        if e.file_type().is_ok_and(|t| t.is_dir()) && !running(pid) {
            match std::fs::remove_dir_all(e.path()) {
                Ok(()) => log::info!("removed the leftover {}", e.path().display()),
                Err(err) => log::warn!("leftover {}: {err}", e.path().display()),
            }
        }
    }
}

/// The process of a working folder ("ClipTool-<kind>-<pid>", mostly with "-<time>"), None for any other name.
fn owner(name: &str) -> Option<u32> {
    let mut parts = name.strip_prefix("ClipTool-")?.split('-');
    let digits = |s: &&str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    parts.next().filter(|kind| KINDS.contains(kind))?;
    let pid = parts.next().filter(digits)?.parse().ok()?;
    (parts.next().map_or(true, |time| digits(&time)) && parts.next().is_none()).then_some(pid)
}

fn running(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, STILL_ACTIVE};
    use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => {
                // (It can be over while somebody still has it open.)
                let mut code = 0;
                let known = GetExitCodeProcess(h, &mut code).is_ok();
                let _ = CloseHandle(h);
                !known || code == STILL_ACTIVE.0 as u32
            }
            // Not allowed to look at it: then there is one.
            Err(e) => e.code() != ERROR_INVALID_PARAMETER.to_hresult(),
        }
    }
}

/// filter_complex for a single-input export: `[0:v:0]` through `chain` (may be empty) and the
/// mark (if any) into `[vout]`. `w`/`h` = frame size after `chain`. Returns (graph, needs work folder).
pub fn complex(mark: Option<&Mark>, work: &Path, chain: &str, w: u32, h: u32) -> Result<String, String> {
    let chain = if chain.is_empty() { "null" } else { chain };
    match mark {
        None => Ok(format!("[0:v:0]{chain}[vout]")),
        Some(m) => {
            let font = m.prepare(work)?;
            Ok(format!("[0:v:0]{chain}[pre];{}", m.filter("[pre]", "[vout]", w, h, &font, "0")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::hidden_command;

    fn cfg(on: bool, image: bool, text: &str, pos: &str) -> Config {
        Config { watermark: on, watermark_image: image, watermark_text: text.into(), watermark_pos: pos.into(), ..Config::default() }
    }

    #[test]
    fn from_config_rules() {
        assert_eq!(Mark::from_config(&cfg(false, false, "Luna", "br")), None);
        assert_eq!(Mark::from_config(&cfg(true, false, "   ", "br")), None);
        let m = Mark::from_config(&cfg(true, false, " a\nb ", "xx")).unwrap();
        assert_eq!(m, Mark { kind: Kind::Text("a b".into()), pos: "br".into() });
        let long = "x".repeat(200);
        let Kind::Text(t) = Mark::from_config(&cfg(true, false, &long, "tl")).unwrap().kind else { panic!() };
        assert_eq!(t.chars().count(), MAX_TEXT);
    }

    #[test]
    fn filter_corners() {
        let t = Mark { kind: Kind::Text("x".into()), pos: "tl".into() };
        let f = t.filter("[a]", "[b]", 1920, 1080, "fontfile=font.ttf", "0");
        assert!(f.starts_with("[a]drawtext=fontfile=font.ttf:textfile=wm.txt") && f.ends_with("[b]"), "{f}");
        assert!(f.contains(":x=38:y=38"), "{f}");
        let i = Mark { kind: Kind::Image("p".into()), pos: "br".into() };
        let f = i.filter("[a]", "[b]", 1080, 1920, "", "3");
        assert!(f.contains("[wm3]"), "{f}");
        assert!(f.contains("scale=134:-2") && f.contains("x=main_w-overlay_w-38:y=main_h-overlay_h-38"), "{f}");
    }

    /// Real ffmpeg run with text and picture (skipped if ffmpeg is not installed).
    #[test]
    fn renders_marks() {
        let Ok(ff) = crate::util::find_ffmpeg("") else { return };
        let work = Work::new("wm-test").unwrap();
        let png = work.0.join("logo-src.png");
        assert!(hidden_command(&ff).args(["-v", "error", "-y", "-f", "lavfi", "-i", "color=c=red:s=300x100", "-frames:v", "1"])
            .arg(&png).status().unwrap().success());
        // One 640x360 RGB frame; the region where the mark has to be must not be black any more.
        for (name, mark, region) in [
            ("text", Mark { kind: Kind::Text("Player · 100% 'x' : y".into()), pos: "br".into() }, (480usize, 300usize, 160usize, 60usize)),
            ("image", Mark { kind: Kind::Image(png.clone()), pos: "tl".into() }, (13, 13, 76, 25)),
        ] {
            let run = Work::new("wm-run").unwrap();
            let graph = complex(Some(&mark), &run.0, "scale=640:360", 640, 360).unwrap();
            let out = hidden_command(&ff)
                .current_dir(&run.0)
                .args(["-v", "error", "-f", "lavfi", "-i", "color=c=black:s=1280x720:d=1", "-filter_complex", &graph,
                       "-map", "[vout]", "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{name}: {}", String::from_utf8_lossy(&out.stderr));
            assert_eq!(out.stdout.len(), 640 * 360 * 3, "{name}");
            let (x0, y0, w, h) = region;
            let px = |x: usize, y: usize| &out.stdout[(y * 640 + x) * 3..(y * 640 + x) * 3 + 3];
            let bright = (y0..y0 + h).flat_map(|y| (x0..x0 + w).map(move |x| (x, y))).filter(|&(x, y)| px(x, y)[0] > 150).count();
            assert!(bright > 20, "{name}: mark not drawn ({bright} bright pixels)");
            if name == "image" {
                let p = px(x0 + w / 2, y0 + h / 2);
                assert!(p[0] > 200 && p[1] < 40 && p[2] < 40, "logo pixel {p:?}");
            }
            // Outside the corner everything stays black.
            assert!(px(320, 180).iter().all(|&c| c < 10), "{name}: centre changed");
        }
    }

    #[test]
    fn leftovers_go() {
        let w = Work::new("wm-stale-test").unwrap();
        // (No process has this number: they are multiples of 4.)
        let (gone, here) = (4_294_967_280u32, std::process::id());
        assert!(running(here) && !running(gone));
        let mk = |name: String| {
            std::fs::create_dir_all(w.0.join(&name).join("sub")).unwrap();
            std::fs::write(w.0.join(&name).join("sub").join("x.mp4"), "x").unwrap();
            name
        };
        let mut old: Vec<String> = KINDS.iter().map(|k| format!("ClipTool-{k}-{gone}-1764600000000000000123")).collect();
        old.push(format!("ClipTool-Recap-{gone}"));
        old.push(format!("ClipTool-Trim-{gone}-17646000000000000")); // (as older versions named it)
        for n in &old {
            mk(n.clone());
        }
        let mut keep: Vec<String> = [
            format!("ClipTool-Trim-{here}-1764600000000000000"), format!("ClipTool-Recap-{here}"), "ClipTool-Sound".into(), "ClipTool-Replay".into(),
            "ClipTool-Update".into(), format!("ClipTool-Other-{gone}-1"), format!("ClipTool-Trim-{gone}-1-2"), format!("ClipTool-Trim-{gone}x-1"),
            format!("ClipTool-Trim-{gone}-"), "ClipTool-Trim-".into(), "ClipTool-Trim-99999999999-1".into(), format!("xClipTool-Trim-{gone}-1"),
        ].into_iter().map(mk).collect();
        std::fs::write(w.0.join(format!("ClipTool-Edit-{gone}-2")), "a file").unwrap();
        keep.push(format!("ClipTool-Edit-{gone}-2"));
        clean_in(&w.0);
        let mut left: Vec<String> = std::fs::read_dir(&w.0).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        keep.sort();
        assert_eq!(left, keep);
    }

    /// Every working folder that the app makes is one that `clean_stale` knows, with the name it has.
    #[test]
    fn all_kinds_are_known() {
        let w = Work::new("Trim").unwrap();
        assert_eq!(owner(&w.0.file_name().unwrap().to_string_lossy()), Some(std::process::id()));
        let of_source = regex::Regex::new(r#"Work::new\("([^"]+)"\)|"ClipTool-([A-Za-z]+)-\{"#).unwrap();
        let mut found = Vec::new();
        for e in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("src")).unwrap().flatten() {
            let text = std::fs::read_to_string(e.path()).unwrap_or_default();
            found.extend(of_source.captures_iter(&text).map(|c| c.get(1).or(c.get(2)).unwrap().as_str().to_string()));
        }
        found.retain(|k| !k.contains("test") && !["wm-run", "Other"].contains(&k.as_str())); // (of tests)
        assert!(found.len() >= KINDS.len() && found.iter().all(|k| KINDS.contains(&k.as_str())), "{found:?}");
    }
}

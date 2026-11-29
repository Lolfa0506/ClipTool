//! Watermark on exports: the user's name (text) or picture in a corner of the video.
//!
//! Only exports get it (trim, 9:16, Discord, GIF, montage, best-of, edits); the clips the
//! recorder saves stay untouched. The files the filter reads (the picture, or the text and a
//! font) are copied into the working folder of the ffmpeg run, so the filter only names them
//! and no path needs escaping.

use std::path::{Path, PathBuf};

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

/// A fresh working folder for one ffmpeg run; removed again when dropped.
pub struct Work(pub PathBuf);

impl Work {
    pub fn new(tag: &str) -> Result<Work, String> {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("ClipTool-{tag}-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(Work(dir))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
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
}

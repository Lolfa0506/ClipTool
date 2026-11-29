//! Share links: upload a clip to Litterbox (deleted after 72 hours) or Catbox (stays) and get
//! a direct link to the video. Discord and most chats play such a link right in the chat.
//! No account; whoever has the link can watch the clip.

use std::io::{Cursor, Read};
use std::path::Path;
use std::time::Duration;

const CATBOX: &str = "https://catbox.moe/user/api.php";
const LITTERBOX: &str = "https://litterbox.catbox.moe/resources/internals/api.php";

/// Largest file the host takes, in bytes.
pub fn limit(host: &str) -> u64 {
    if host == "catbox" { 200_000_000 } else { 1_000_000_000 }
}

/// Reads a file and reports how much of it was read.
struct Progress<R, F> {
    inner: R,
    done: u64,
    total: u64,
    report: F,
}

impl<R: Read, F: FnMut(u64, u64)> Read for Progress<R, F> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.done += n as u64;
        (self.report)(self.done, self.total);
        Ok(n)
    }
}

/// Upload `path` to "litterbox" or "catbox". Returns the link. `progress(sent, total)`.
pub fn upload(path: &Path, host: &str, progress: impl FnMut(u64, u64)) -> Result<String, String> {
    let size = path.metadata().map_err(|e| e.to_string())?.len();
    if size > limit(host) {
        return Err(crate::i18n::tf("share_too_big", &[("mb", &(limit(host) / 1_000_000).to_string())]));
    }
    let url = std::env::var("CLIPTOOL_UPLOAD_URL").unwrap_or_else(|_| (if host == "catbox" { CATBOX } else { LITTERBOX }).into());
    let mut rnd = [0u8; 12];
    let _ = getrandom::getrandom(&mut rnd);
    let boundary = format!("----ClipTool{}", rnd.iter().map(|b| format!("{b:02x}")).collect::<String>());
    let name = path.file_name().unwrap_or_default().to_string_lossy().replace(['"', '\r', '\n'], "_");
    let mime = match path.extension().map(|e| e.to_string_lossy().to_lowercase()).as_deref() {
        Some("gif") => "image/gif",
        Some("png") => "image/png",
        _ => "video/mp4",
    };
    let field = |k: &str, v: &str| format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n");
    let mut head = field("reqtype", "fileupload");
    if host != "catbox" {
        head += &field("time", "72h");
    }
    head += &format!("--{boundary}\r\nContent-Disposition: form-data; name=\"fileToUpload\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n");
    let tail = format!("\r\n--{boundary}--\r\n");
    let total = head.len() as u64 + size + tail.len() as u64;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let body = Cursor::new(head.into_bytes())
        .chain(Progress { inner: file, done: 0, total: size, report: progress })
        .chain(Cursor::new(tail.into_bytes()));
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(180))
        .user_agent(concat!("ClipTool/", env!("CARGO_PKG_VERSION")))
        .build();
    let resp = agent
        .post(&url)
        .set("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
        .set("Content-Length", &total.to_string())
        .send(body)
        .map_err(|e| match e {
            ureq::Error::Status(code, r) => format!("{code} {}", r.into_string().unwrap_or_default().trim()),
            other => other.to_string(),
        })?;
    let text = resp.into_string().map_err(|e| e.to_string())?.trim().to_string();
    if text.starts_with("https://") && !text.contains(char::is_whitespace) {
        log::info!("uploaded {} ({size} bytes) to {host}", path.display());
        Ok(text)
    } else {
        Err(text.chars().take(200).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    /// Against a local stand-in for the host: the form fields, the file and the reply.
    #[test]
    fn uploads_multipart() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut data = Vec::new();
            let mut buf = [0u8; 65536];
            let mut need: Option<usize> = None;
            loop {
                let n = s.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                data.extend_from_slice(&buf[..n]);
                if need.is_none() {
                    if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&data[..end]).to_lowercase();
                        let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).unwrap().trim().parse().unwrap();
                        need = Some(end + 4 + len);
                    }
                }
                if need.map_or(false, |n| data.len() >= n) {
                    break;
                }
            }
            let reply = "https://litter.catbox.moe/abc123.mp4";
            write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
            data
        });
        let dir = std::env::temp_dir().join(format!("cliptool-upload-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("VALORANT_Ace.mp4");
        let content: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&file, &content).unwrap();
        std::env::set_var("CLIPTOOL_UPLOAD_URL", format!("http://127.0.0.1:{port}/api.php"));
        let mut last = (0, 0);
        let link = upload(&file, "litterbox", |d, t| last = (d, t));
        std::env::remove_var("CLIPTOOL_UPLOAD_URL");
        let request = server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(link.unwrap(), "https://litter.catbox.moe/abc123.mp4");
        assert_eq!(last, (300_000, 300_000));
        let text = String::from_utf8_lossy(&request);
        assert!(text.starts_with("POST /api.php"));
        assert!(text.contains("name=\"reqtype\"\r\n\r\nfileupload") && text.contains("name=\"time\"\r\n\r\n72h"));
        assert!(text.contains("filename=\"VALORANT_Ace.mp4\"\r\nContent-Type: video/mp4"));
        assert!(request.windows(content.len()).any(|w| w == &content[..]), "file bytes in the body");
    }

    #[test]
    fn refuses_too_big() {
        assert_eq!(limit("catbox"), 200_000_000);
        assert_eq!(limit("litterbox"), 1_000_000_000);
    }
}

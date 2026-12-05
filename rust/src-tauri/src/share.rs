//! "Send to Discord" through a webhook of the user's server.

use std::path::Path;
use std::time::Duration;

/// Discord's upload limit without boosts.
pub const DISCORD_LIMIT: u64 = 10 * 1024 * 1024;

pub fn valid_webhook(url: &str) -> bool {
    regex::Regex::new(r"^https://(ptb\.|canary\.)?discord(app)?\.com/api/webhooks/\d+/[\w-]+/?$")
        .unwrap()
        .is_match(url.trim())
}

/// Post `file` (must be below the limit) with a short text to the webhook.
pub fn send_file(webhook: &str, file: &Path, text: &str) -> Result<(), String> {
    if !valid_webhook(webhook) {
        return Err(crate::i18n::t("webhook_invalid").into());
    }
    let data = std::fs::read(file).map_err(|e| e.to_string())?;
    let name = file.file_name().unwrap_or_default().to_string_lossy().replace(['"', '\r', '\n'], "");
    let boundary = format!("----ClipTool{}", chrono::Local::now().timestamp_nanos_opt().unwrap_or(0));
    // A clip named "@everyone" must not ping the server.
    let payload = serde_json::json!({ "content": text, "allowed_mentions": { "parse": [] } }).to_string();
    let mut body = Vec::with_capacity(data.len() + 1024);
    body.extend_from_slice(format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\nContent-Type: application/json\r\n\r\n{payload}\r\n"
    ).as_bytes());
    body.extend_from_slice(format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"files[0]\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
    ).as_bytes());
    body.extend_from_slice(&data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    // (Per step, not for the whole upload: 10 MB take minutes on a slow line.)
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(120))
        .timeout_write(Duration::from_secs(120))
        .build();
    match agent
        .post(webhook.trim())
        .set("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
        .send_bytes(&body)
    {
        Ok(_) => Ok(()),
        Err(ureq::Error::Status(code, resp)) => {
            let msg = resp.into_string().unwrap_or_default();
            Err(format!("Discord {code}: {}", msg.chars().take(200).collect::<String>()))
        }
        // Without the address: it contains the webhook's secret, and the message shows up on screen.
        Err(ureq::Error::Transport(t)) => Err(format!("Discord: {}", t.kind())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webhook_stays_secret() {
        assert!(valid_webhook("https://discord.com/api/webhooks/123/abc-DEF_1"));
        for bad in ["http://discord.com/api/webhooks/1/a", "https://discord.com.evil.example/api/webhooks/1/a", "https://evil.example/https://discord.com/api/webhooks/1/a",
                    "https://discord.com/api/webhooks/1/a?x=1", "https://discord.com@evil.example/api/webhooks/1/a"] {
            assert!(!valid_webhook(bad), "{bad}");
        }
        // A connection error (nobody listens there) must not show the address.
        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(5)).build();
        let Err(ureq::Error::Transport(t)) = agent.post("https://127.0.0.1:9/api/webhooks/1/SECRET").send_bytes(b"") else { panic!("expected an error") };
        assert!(t.to_string().contains("SECRET") && !format!("Discord: {}", t.kind()).contains("SECRET"));
    }
}

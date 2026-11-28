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
    let name = file.file_name().unwrap_or_default().to_string_lossy().replace('"', "");
    let boundary = format!("----ClipTool{}", chrono::Local::now().timestamp_nanos_opt().unwrap_or(0));
    let payload = serde_json::json!({ "content": text }).to_string();
    let mut body = Vec::with_capacity(data.len() + 1024);
    body.extend_from_slice(format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\nContent-Type: application/json\r\n\r\n{payload}\r\n"
    ).as_bytes());
    body.extend_from_slice(format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"files[0]\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
    ).as_bytes());
    body.extend_from_slice(&data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(120)).build();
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
        Err(e) => Err(e.to_string()),
    }
}

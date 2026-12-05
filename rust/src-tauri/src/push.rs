//! Notifications on the phone (Web Push). The phone app, added to the home screen and opened
//! through the relay link (https), subscribes; ClipTool then sends a short message straight to
//! the push service of the phone's maker (Apple, Google, Mozilla, Microsoft) when a clip is saved.
//! Messages are encrypted for the phone (RFC 8291) and signed with this PC's key (VAPID, RFC 8292).

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use hkdf::Hkdf;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::sec1::ToSec1Point;
use p256::{PublicKey, SecretKey};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// One phone that wants notifications.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sub {
    pub endpoint: String,
    /// The phone's public key and secret for this subscription (base64url).
    pub p256dh: String,
    pub auth: String,
    /// Only highlights (clips the game detection saved), not every clip.
    pub best: bool,
}

/// What the phone shows; `url` opens with a tap (relative to the app).
#[derive(Clone, Debug, Serialize)]
pub struct Message {
    pub title: String,
    pub body: String,
    pub url: String,
    pub tag: String,
}

const MAX_SUBS: usize = 10;
/// Push services of the browsers; ClipTool sends nowhere else.
const HOSTS: &[&str] = &["web.push.apple.com", "fcm.googleapis.com", "updates.push.services.mozilla.com",
    "push.services.mozilla.com", ".notify.windows.com"];
/// Contact for the push services (VAPID "sub").
const SUBJECT: &str = "https://github.com/Lolfa0506/ClipTool";
/// The record size of the encrypted message (one record).
const RECORD: u32 = 4096;

/// Where key and subscriptions are kept (tests use their own folder).
static DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
/// Reading and writing the subscriptions one at a time.
static FILES: Mutex<()> = Mutex::new(());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn dir() -> PathBuf {
    lock(&DIR).clone().unwrap_or_else(crate::config::app_dir)
}

/// Tests that change the folder take turns.
#[cfg(test)]
pub static TEST_DIR: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub fn use_dir(d: Option<PathBuf>) {
    *lock(&DIR) = d;
}

fn decode(s: &str) -> Option<Vec<u8>> {
    B64.decode(s.trim().trim_end_matches('=').replace('+', "-").replace('/', "_")).ok()
}

/// This PC's signing key, made on first use. (Another one would end all subscriptions.)
fn signing_key() -> Result<SecretKey, String> {
    let _g = lock(&FILES);
    let file = dir().join("push-key.txt");
    if let Some(k) = crate::phone::read_key(&file, |s| decode(s).and_then(|b| SecretKey::from_slice(&b).ok()))? {
        return Ok(k);
    }
    let key = loop {
        let mut b = [0u8; 32];
        getrandom::getrandom(&mut b).map_err(|e| e.to_string())?;
        if let Ok(k) = SecretKey::from_slice(&b) {
            break k;
        }
    };
    let _ = std::fs::create_dir_all(dir());
    crate::util::write_atomic(&file, B64.encode(key.to_bytes()).as_bytes()).map_err(|e| e.to_string())?;
    Ok(key)
}

fn public_of(key: &SecretKey) -> String {
    B64.encode(key.public_key().to_sec1_point(false).as_bytes())
}

/// The key the phone needs to subscribe ("applicationServerKey").
pub fn public_key() -> Result<String, String> {
    Ok(public_of(&signing_key()?))
}

/// Only the push services of the browsers (https, known hosts).
pub fn valid_endpoint(url: &str) -> bool {
    if url.len() > 1024 || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    #[cfg(test)]
    if url.starts_with("http://127.0.0.1:") {
        return true;
    }
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split('/').next().unwrap_or("");
    // Only plain names: to the HTTP library a backslash ends the name as well, and other
    // characters have their own meanings ("https://192.168.1.1\\.notify.windows.com/").
    if rest.contains('\\') || !host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-') {
        return false;
    }
    HOSTS.iter().any(|h| match h.strip_prefix('.') {
        Some(suffix) => host.len() > h.len() && host.ends_with(&format!(".{suffix}")),
        None => host == *h,
    })
}

/// The phones. An error if the list is there but cannot be read right now: whoever saved a new one
/// then would lose them all.
fn load() -> Result<Vec<Sub>, String> {
    use crate::util::Loaded;
    let file = dir().join("push-subs.json");
    let mut list: Vec<Sub> = match crate::phone::read_key(&file, |s| serde_json::from_str(s).ok())? {
        Some(list) => list,
        // None there, or no list in it: the copy, if there is one.
        None => match crate::util::load_json(&file) {
            Loaded::Good(list) => list,
            Loaded::Missing | Loaded::Broken => Vec::new(),
        },
    };
    list.retain(|s| valid_endpoint(&s.endpoint)); // also what an older version let in
    Ok(list)
}

/// Nobody is notified any more (a new link: who had the old one must not hear about new clips). The
/// copies go first: they must not bring the list back.
pub fn forget_all() -> Result<(), String> {
    let _g = lock(&FILES);
    for name in ["push-subs.json.bak", "push-subs.json.bad", "push-subs.json"] {
        match std::fs::remove_file(dir().join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
    }
    Ok(())
}

fn save(list: &[Sub]) -> Result<(), String> {
    let _ = std::fs::create_dir_all(dir());
    crate::util::write_atomic(&dir().join("push-subs.json"), &serde_json::to_vec_pretty(list).unwrap_or_default()).map_err(|e| e.to_string())
}

/// Add (or change) a phone. Checks the address and the keys.
pub fn subscribe(sub: Sub) -> Result<(), String> {
    if !valid_endpoint(&sub.endpoint) {
        return Err("push address not allowed".into());
    }
    let key = decode(&sub.p256dh).ok_or("bad key")?;
    PublicKey::from_sec1_bytes(&key).map_err(|_| "bad key")?;
    if decode(&sub.auth).map(|a| a.len()) != Some(16) {
        return Err("bad secret".into());
    }
    let _g = lock(&FILES);
    let mut list = load()?;
    list.retain(|s| s.endpoint != sub.endpoint);
    list.push(sub);
    let extra = list.len().saturating_sub(MAX_SUBS);
    list.drain(..extra);
    save(&list)
}

pub fn unsubscribe(endpoint: &str) -> Result<(), String> {
    let _g = lock(&FILES);
    let mut list = load()?;
    let before = list.len();
    list.retain(|s| s.endpoint != endpoint);
    if list.len() != before {
        save(&list)?;
    }
    Ok(())
}

pub fn subscribed(endpoint: &str) -> Option<Sub> {
    let _g = lock(&FILES);
    load().unwrap_or_default().into_iter().find(|s| s.endpoint == endpoint)
}

/// The message encrypted for the phone (RFC 8291, "aes128gcm", one record).
fn encrypt(ua_public: &[u8], auth: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let mut salt = [0u8; 16];
    getrandom::getrandom(&mut salt).map_err(|e| e.to_string())?;
    let mut b = [0u8; 32];
    let ephemeral = loop {
        getrandom::getrandom(&mut b).map_err(|e| e.to_string())?;
        if let Ok(k) = SecretKey::from_slice(&b) {
            break k;
        }
    };
    encrypt_with(&ephemeral, &salt, ua_public, auth, plaintext)
}

fn encrypt_with(ephemeral: &SecretKey, salt: &[u8; 16], ua_public: &[u8], auth: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, String> {
    if plaintext.len() + 1 + 16 > RECORD as usize {
        return Err("message too long".into());
    }
    let ua = PublicKey::from_sec1_bytes(ua_public).map_err(|_| "bad key")?;
    let shared = p256::ecdh::diffie_hellman(ephemeral.to_nonzero_scalar(), ua.as_affine());
    let as_public = ephemeral.public_key().to_sec1_point(false);
    let mut info = b"WebPush: info\0".to_vec();
    info.extend_from_slice(ua_public);
    info.extend_from_slice(as_public.as_bytes());
    let mut ikm = [0u8; 32];
    Hkdf::<Sha256>::new(Some(auth), shared.raw_secret_bytes()).expand(&info, &mut ikm).map_err(|e| e.to_string())?;
    let hk = Hkdf::<Sha256>::new(Some(salt), &ikm);
    let (mut cek, mut nonce) = ([0u8; 16], [0u8; 12]);
    hk.expand(b"Content-Encoding: aes128gcm\0", &mut cek).map_err(|e| e.to_string())?;
    hk.expand(b"Content-Encoding: nonce\0", &mut nonce).map_err(|e| e.to_string())?;
    // The last (and only) record ends with the delimiter 2.
    let mut padded = plaintext.to_vec();
    padded.push(2);
    let sealed = Aes128Gcm::new_from_slice(&cek)
        .map_err(|e| e.to_string())?
        .encrypt(&Nonce::from(nonce), padded.as_ref())
        .map_err(|e| e.to_string())?;
    let mut out = salt.to_vec();
    out.extend_from_slice(&RECORD.to_be_bytes());
    out.push(as_public.as_bytes().len() as u8);
    out.extend_from_slice(as_public.as_bytes());
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// "Authorization" for the push service: a token signed with this PC's key (RFC 8292).
fn vapid(endpoint: &str, key: &SecretKey, now: i64) -> String {
    let rest = endpoint.split_once("://").map(|(s, r)| (s, r.split('/').next().unwrap_or(""))).unwrap_or(("https", ""));
    let aud = format!("{}://{}", rest.0, rest.1);
    let header = B64.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
    let claims = B64.encode(serde_json::json!({ "aud": aud, "exp": now + 12 * 3600, "sub": SUBJECT }).to_string());
    let unsigned = format!("{header}.{claims}");
    let sig: Signature = SigningKey::from(key).sign(unsigned.as_bytes());
    format!("vapid t={unsigned}.{}, k={}", B64.encode(sig.to_bytes()), public_of(key))
}

/// Sends `msg` to one phone. Ok(status of the push service).
fn post(sub: &Sub, msg: &Message) -> Result<u16, String> {
    if !valid_endpoint(&sub.endpoint) {
        return Err("push address not allowed".into());
    }
    let key = signing_key()?;
    let ua = decode(&sub.p256dh).ok_or("bad key")?;
    let auth = decode(&sub.auth).ok_or("bad secret")?;
    let body = encrypt(&ua, &auth, &serde_json::to_vec(msg).unwrap_or_default())?;
    let authorization = vapid(&sub.endpoint, &key, chrono::Utc::now().timestamp());
    // Straight to the push service, not wherever an answer points to.
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).https_only(!cfg!(test)).redirects(0)
        .user_agent(concat!("ClipTool/", env!("CARGO_PKG_VERSION"))).build();
    let res = agent
        .post(&sub.endpoint)
        .timeout(Duration::from_secs(20))
        .set("TTL", "86400")
        .set("Urgency", "normal")
        .set("Content-Encoding", "aes128gcm")
        .set("Content-Type", "application/octet-stream")
        .set("Authorization", &authorization)
        .send_bytes(&body);
    match res {
        Ok(r) => Ok(r.status()),
        Err(ureq::Error::Status(code, r)) => {
            log::warn!("push: {code} {}", r.into_string().unwrap_or_default().chars().take(200).collect::<String>());
            Ok(code)
        }
        // Without details: they go to the phone, which does not have to know what is reachable here.
        // (Nor the address in the log: it is the phone's own link at the push service.)
        Err(ureq::Error::Transport(t)) => {
            log::warn!("push: {}", t.kind());
            Err("not reachable".into())
        }
    }
}

/// Sends `msg` to one phone now (the "test" button). A phone the service no longer knows is removed.
pub fn send_one(endpoint: &str, msg: &Message) -> Result<(), String> {
    let sub = subscribed(endpoint).ok_or("not subscribed")?;
    deliver(&sub, msg)
}

fn deliver(sub: &Sub, msg: &Message) -> Result<(), String> {
    match post(sub, msg)? {
        200..=299 => Ok(()),
        // The phone unsubscribed (app removed, notifications off).
        404 | 410 => {
            let _ = unsubscribe(&sub.endpoint);
            Err("gone".into())
        }
        code => Err(format!("push service: {code}")),
    }
}

/// To every phone that wants it (`highlight`: also those that want only highlights), in the background.
pub fn notify(msg: Message, highlight: bool) {
    let subs: Vec<Sub> = {
        let _g = lock(&FILES);
        load().unwrap_or_default().into_iter().filter(|s| highlight || !s.best).collect()
    };
    if subs.is_empty() {
        return;
    }
    let _ = std::thread::Builder::new().name("push".into()).spawn(move || {
        for sub in subs {
            if let Err(e) = deliver(&sub, &msg) {
                log::info!("push: {e}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn b(s: &str) -> Vec<u8> {
        decode(s).unwrap()
    }

    /// The example of RFC 8291, Appendix A.
    #[test]
    fn rfc8291_example() {
        let ephemeral = SecretKey::from_slice(&b("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw")).unwrap();
        assert_eq!(public_of(&ephemeral),
                   "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8");
        let ua_public = b("BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4");
        let salt: [u8; 16] = b("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap();
        let auth = b("BTBZMqHH6r4Tts7J_aSIgg");
        let out = encrypt_with(&ephemeral, &salt, &ua_public, &auth, b"When I grow up, I want to be a watermelon").unwrap();
        assert_eq!(B64.encode(out),
                   "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN");
    }

    /// The token is signed with the key the phone was given, for the push service's address.
    #[test]
    fn vapid_token() {
        use p256::ecdsa::signature::Verifier;
        let key = SecretKey::from_slice(&[7u8; 32]).unwrap();
        let h = vapid("https://web.push.apple.com/QAbc123", &key, 1_000);
        let (t, k) = h.strip_prefix("vapid t=").unwrap().split_once(", k=").unwrap();
        assert_eq!(k, public_of(&key));
        let parts: Vec<&str> = t.split('.').collect();
        let claims: serde_json::Value = serde_json::from_slice(&b(parts[1])).unwrap();
        assert_eq!(claims["aud"], "https://web.push.apple.com");
        assert_eq!(claims["exp"], 1_000 + 12 * 3600);
        let sig = Signature::from_slice(&b(parts[2])).unwrap();
        let verifying = p256::ecdsa::VerifyingKey::from(key.public_key());
        verifying.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &sig).unwrap();
    }

    #[test]
    fn endpoints() {
        // Names that mean another host to the HTTP library.
        for bad in [r"https://evil.example\.notify.windows.com/x", r"https://192.168.1.1\.notify.windows.com/", "https://evil.example;.notify.windows.com/",
                    "https://evil.example%2f.notify.windows.com/", "https://a?.notify.windows.com/", "https://a#.notify.windows.com/",
                    "https://x@wns.notify.windows.com/", "https://wns.notify.windows.com:8443/", "https://WNS.notify.windows.com/",
                    r"https://wns.notify.windows.com/a\b", "https://web.push.apple.com.evil.example/"] {
            assert!(!valid_endpoint(bad), "{bad}");
        }
        for ok in ["https://web.push.apple.com/QGxyz", "https://fcm.googleapis.com/fcm/send/abc",
                   "https://wns2-par02p.notify.windows.com/w/?token=x", "https://updates.push.services.mozilla.com/wpush/v2/x"] {
            assert!(valid_endpoint(ok), "{ok}");
        }
        for bad in ["http://web.push.apple.com/x", "https://evil.com/web.push.apple.com", "https://web.push.apple.com.evil.com/",
                    "https://notify.windows.com/", "https://user@web.push.apple.com/", "https://web.push.apple.com:444/",
                    "https://192.168.0.1/", "file:///c:/x"] {
            assert!(!valid_endpoint(bad), "{bad}");
        }
    }

    /// A file that is open in another program must not cost the key or the list of phones; a new
    /// link forgets the phones for good, also in the copies.
    #[test]
    fn files_that_cannot_be_read_right_now() {
        use std::os::windows::fs::OpenOptionsExt;
        let _g = lock(&TEST_DIR);
        let d = std::env::temp_dir().join(format!("cliptool-push-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        use_dir(Some(d.clone()));
        let phone = SecretKey::from_slice(&[9u8; 32]).unwrap();
        let sub = |n: u32| Sub { endpoint: format!("https://web.push.apple.com/{n}"), p256dh: public_of(&phone), auth: B64.encode([5u8; 16]), best: false };
        let key = public_key().unwrap();
        // (4: others may not read it, but could replace it.)
        let hold = |name: &str| std::fs::OpenOptions::new().read(true).share_mode(4).open(d.join(name)).unwrap();
        let held = hold("push-key.txt");
        assert!(public_key().is_err());
        drop(held);
        assert_eq!(public_key().unwrap(), key);

        subscribe(sub(1)).unwrap();
        let held = hold("push-subs.json");
        assert!(subscribe(sub(2)).is_err() && unsubscribe(&sub(1).endpoint).is_err());
        drop(held);
        subscribe(sub(2)).unwrap();
        assert_eq!(load().unwrap(), [sub(1), sub(2)]);
        // Half written by a power cut: the copy from before.
        std::fs::write(d.join("push-subs.json"), "[{").unwrap();
        assert_eq!(load().unwrap(), [sub(1)]);
        forget_all().unwrap();
        assert!(load().unwrap().is_empty());
        subscribe(sub(3)).unwrap();
        std::fs::write(d.join("push-subs.json"), "[{").unwrap();
        assert!(load().unwrap().is_empty(), "those from before the new link stay forgotten");
        forget_all().unwrap();
        let left: Vec<_> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, ["push-key.txt"]);
        // Something else in the key file: a new key.
        std::fs::write(d.join("push-key.txt"), [0u8; 43]).unwrap();
        assert_ne!(public_key().unwrap(), key);
        use_dir(None);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Subscribing checks the keys; at most ten phones; the message reaches the push service
    /// encrypted and signed; a phone the service no longer knows is removed.
    #[test]
    fn subscriptions_and_sending() {
        let _g = lock(&TEST_DIR);
        let d = std::env::temp_dir().join(format!("cliptool-push-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        use_dir(Some(d.clone()));
        // A phone: its key pair and secret.
        let ua = SecretKey::from_slice(&[9u8; 32]).unwrap();
        let p256dh = public_of(&ua);
        let auth = B64.encode([5u8; 16]);
        let sub = |endpoint: &str, best| Sub { endpoint: endpoint.into(), p256dh: p256dh.clone(), auth: auth.clone(), best };
        assert!(subscribe(Sub { p256dh: "AAAA".into(), ..sub("https://web.push.apple.com/a", false) }).is_err());
        assert!(subscribe(Sub { auth: "AAAA".into(), ..sub("https://web.push.apple.com/a", false) }).is_err());
        assert!(subscribe(sub("https://example.com/a", false)).is_err());
        for i in 0..12 {
            subscribe(sub(&format!("https://web.push.apple.com/{i}"), false)).unwrap();
        }
        assert_eq!(load().unwrap().len(), 10);
        assert!(subscribed("https://web.push.apple.com/0").is_none() && subscribed("https://web.push.apple.com/11").is_some());
        let key = public_key().unwrap();
        assert_eq!(key, public_key().unwrap(), "the key stays");

        // A push service on this PC: first answers 201, then 410 (unsubscribed).
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://127.0.0.1:{}/push/xyz", server.local_addr().unwrap().port());
        subscribe(sub(&endpoint, true)).unwrap();
        let got = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for status in ["201 Created", "410 Gone"] {
                let (mut s, _) = server.accept().unwrap();
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let body_len = loop {
                    let n = s.read(&mut chunk).unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..end]).to_lowercase();
                        let len: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).unwrap().trim().parse().unwrap();
                        while buf.len() < end + 4 + len {
                            let n = s.read(&mut chunk).unwrap();
                            buf.extend_from_slice(&chunk[..n]);
                        }
                        break (end, len);
                    }
                };
                write!(s, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                seen.push((String::from_utf8_lossy(&buf[..body_len.0]).to_string(), buf[body_len.0 + 4..].to_vec()));
            }
            seen
        });
        let msg = Message { title: "ClipTool".into(), body: "VALORANT · Ace".into(), url: "./#clip=1".into(), tag: "1".into() };
        send_one(&endpoint, &msg).unwrap();
        assert_eq!(send_one(&endpoint, &msg).unwrap_err(), "gone");
        assert!(subscribed(&endpoint).is_none(), "removed after 410");
        let seen = got.join().unwrap();
        let (head, body) = &seen[0];
        let lower = head.to_lowercase();
        assert!(lower.starts_with("post /push/xyz ") && lower.contains("content-encoding: aes128gcm") && lower.contains("ttl: 86400"), "{head}");
        assert!(head.contains(&format!(", k={key}")), "{head}");
        // The phone can read it: decrypt with its private key.
        let salt = &body[..16];
        assert_eq!(&body[16..20], &RECORD.to_be_bytes());
        let as_public = PublicKey::from_sec1_bytes(&body[21..21 + body[20] as usize]).unwrap();
        let shared = p256::ecdh::diffie_hellman(ua.to_nonzero_scalar(), as_public.as_affine());
        let mut info = b"WebPush: info\0".to_vec();
        info.extend_from_slice(&b(&p256dh));
        info.extend_from_slice(as_public.to_sec1_point(false).as_bytes());
        let mut ikm = [0u8; 32];
        Hkdf::<Sha256>::new(Some(&[5u8; 16]), shared.raw_secret_bytes()).expand(&info, &mut ikm).unwrap();
        let hk = Hkdf::<Sha256>::new(Some(salt), &ikm);
        let (mut cek, mut nonce) = ([0u8; 16], [0u8; 12]);
        hk.expand(b"Content-Encoding: aes128gcm\0", &mut cek).unwrap();
        hk.expand(b"Content-Encoding: nonce\0", &mut nonce).unwrap();
        let plain = Aes128Gcm::new_from_slice(&cek).unwrap()
            .decrypt(&Nonce::from(nonce), &body[21 + body[20] as usize..]).unwrap();
        assert_eq!(plain.last(), Some(&2));
        let json: serde_json::Value = serde_json::from_slice(&plain[..plain.len() - 1]).unwrap();
        assert_eq!(json["body"], "VALORANT · Ace");
        use_dir(None);
        let _ = std::fs::remove_dir_all(&d);
    }
}

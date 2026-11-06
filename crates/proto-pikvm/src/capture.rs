//! Recording helpers (feature `capture`): raw WebSocket frames, the redaction
//! of `/api/info`, and the video file with its index. The fixtures keep kvmd's
//! keys, types and structure but no host name, serial number, address or user
//! name.

use std::path::Path;
use std::time::Duration;

use halo_h264::{nal_type, nal_units, parse_sps};
use serde_json::Value;
use tokio::time::{timeout_at, Instant};
use tokio_tungstenite::tungstenite::{Bytes, Message};

use futures_util::{SinkExt, StreamExt};

use crate::media::{self, parse_media_info, MediaIn};
use crate::socket::{to_error, upgrade, Ws};
use crate::{AuthToken, Kvm, PiKvmError};

/// What a secret is replaced with.
pub const REDACTED: &str = "<redacted>";

/// Words in a key name (split at `_`, `-` and `.`) that make its values secret.
const SECRET_WORDS: [&str; 12] = [
    "host", "hostname", "serial", "mac", "ip", "ipv4", "ipv6", "addr", "address", "user", "users",
    "username",
];

/// Redacts a `/api/info` reply and pretty-prints it. `None` if the body isn't
/// JSON. Applying it to its own output changes nothing.
pub fn redact_info(body: &[u8]) -> Option<String> {
    let mut value: Value = serde_json::from_slice(body).ok()?;
    walk(&mut value, false);
    serde_json::to_string_pretty(&value).ok().map(|t| t + "\n")
}

fn secret_key(key: &str) -> bool {
    key.to_ascii_lowercase()
        .split(['_', '-', '.'])
        .any(|word| SECRET_WORDS.contains(&word))
}

fn walk(value: &mut Value, secret: bool) {
    match value {
        Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                walk(v, secret || secret_key(key));
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| walk(v, secret)),
        Value::String(s) if secret || looks_like_address(s) => *s = REDACTED.into(),
        _ => {}
    }
}

/// Whether any word of `s` is a MAC address or an IPv4 address.
fn looks_like_address(s: &str) -> bool {
    s.split_whitespace().any(|word| {
        let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        is_mac(word) || is_ipv4(word)
    })
}

fn is_mac(word: &str) -> bool {
    let groups: Vec<&str> = word.split([':', '-']).collect();
    groups.len() == 6
        && groups
            .iter()
            .all(|g| g.len() == 2 && g.chars().all(|c| c.is_ascii_hexdigit()))
}

fn is_ipv4(word: &str) -> bool {
    let parts: Vec<&str> = word.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| (1..=3).contains(&p.len()) && p.chars().all(|c| c.is_ascii_digit()))
}

/// A message of a raw socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawMessage {
    Text(String),
    Binary(Vec<u8>),
}

/// A WebSocket whose messages are returned exactly as they came.
pub struct RawSocket {
    ws: Ws,
    path: &'static str,
}

impl RawSocket {
    /// Opens `path` (for example `/api/ws?stream=0`) with the token.
    pub async fn open(
        kvm: &Kvm,
        token: &AuthToken,
        path: &'static str,
    ) -> Result<Self, PiKvmError> {
        let deadline = Instant::now() + kvm.timeout();
        let ws = upgrade(kvm, token, path, deadline).await?;
        Ok(Self { ws, path })
    }

    /// The next text or binary message, or `None` when `deadline` passes.
    /// `Closed` when the socket ends.
    pub async fn next_until(
        &mut self,
        deadline: Instant,
    ) -> Result<Option<RawMessage>, PiKvmError> {
        loop {
            let Ok(next) = timeout_at(deadline, self.ws.next()).await else {
                return Ok(None);
            };
            match next.ok_or(PiKvmError::Closed)?.map_err(to_error)? {
                Message::Text(text) => return Ok(Some(RawMessage::Text(text.as_str().to_owned()))),
                Message::Binary(data) => return Ok(Some(RawMessage::Binary(data.to_vec()))),
                Message::Close(_) => return Err(PiKvmError::Closed),
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
            }
        }
    }

    pub async fn send_text(&mut self, text: &str) -> Result<(), PiKvmError> {
        self.ws
            .send(Message::Text(text.into()))
            .await
            .map_err(to_error)
    }

    pub async fn send_binary(&mut self, data: &[u8]) -> Result<(), PiKvmError> {
        self.ws
            .send(Message::Binary(Bytes::copy_from_slice(data)))
            .await
            .map_err(to_error)
    }

    /// The path this socket was opened at, for messages.
    pub fn path(&self) -> &'static str {
        self.path
    }

    pub async fn close(&mut self) {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), self.ws.close(None)).await;
    }
}

/// Access units gathered into `video.h264` and `video-index.json`.
#[derive(Debug, Default)]
pub struct VideoRecording {
    data: Vec<u8>,
    entries: Vec<(usize, usize, bool)>,
}

impl VideoRecording {
    pub fn push(&mut self, key: bool, access_unit: &[u8]) {
        self.entries.push((self.data.len(), access_unit.len(), key));
        self.data.extend_from_slice(access_unit);
    }

    pub fn frames(&self) -> usize {
        self.entries.len()
    }

    pub fn key_frames(&self) -> usize {
        self.entries.iter().filter(|e| e.2).count()
    }

    /// The concatenated access units.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// `[{"offset":…,"len":…,"key":…}, …]`, one entry a line.
    pub fn index_json(&self) -> String {
        let lines: Vec<String> = self
            .entries
            .iter()
            .map(|(offset, len, key)| {
                format!(r#"  {{"offset": {offset}, "len": {len}, "key": {key}}}"#)
            })
            .collect();
        format!("[\n{}\n]\n", lines.join(",\n"))
    }
}

/// What the recording needs.
pub struct CaptureConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    /// The certificate's SHA-256 the user confirmed; any other certificate fails.
    pub fingerprint: String,
    /// How much video to keep, from the first key frame on.
    pub seconds: u64,
}

/// What a recording found, for the example to print and the tests to check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub kvmd_version: Option<String>,
    pub profile_level_id: Option<String>,
    pub frames: usize,
    pub key_frames: usize,
    pub resolution: Option<(u32, u32)>,
    /// From sending the key frame request to the first key frame.
    pub first_key_frame_ms: u128,
}

/// Signs in, writes `info.json`, `streamer-event.json`, `media-event.json`,
/// `video.h264` and `video-index.json` to `out_dir`, and signs out. Prints
/// what it learns; never the password or the token.
pub async fn record(config: CaptureConfig, out_dir: &Path) -> Result<Summary, String> {
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let kvm = Kvm::new(config.host, config.port, config.fingerprint);
    let token = kvm
        .login(&config.user, &config.password)
        .await
        .map_err(|e| format!("sign-in: {e}"))?;
    // Whatever happens next, sign out.
    let result = record_signed_in(&kvm, &token, out_dir, config.seconds).await;
    if let Err(e) = kvm.logout(&token).await {
        println!("sign-out failed: {e}");
    }
    result
}

async fn record_signed_in(
    kvm: &Kvm,
    token: &AuthToken,
    out: &Path,
    seconds: u64,
) -> Result<Summary, String> {
    let write = |name: &str, bytes: &[u8]| -> Result<(), String> {
        std::fs::write(out.join(name), bytes).map_err(|e| format!("{name}: {e}"))
    };

    let (status, body) = kvm
        .get_raw(token, "/api/info")
        .await
        .map_err(|e| format!("info: {e}"))?;
    if status != 200 {
        return Err(format!("/api/info answered HTTP {status}"));
    }
    let version = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| {
            v.pointer("/result/system/kvmd/version")?
                .as_str()
                .map(str::to_owned)
        });
    println!("kvmd version: {}", version.as_deref().unwrap_or("unknown"));
    let info = redact_info(&body).ok_or("/api/info: the reply isn't JSON")?;
    write("info.json", info.as_bytes())?;

    // The control socket's first `streamer` event.
    let mut control = RawSocket::open(kvm, token, "/api/ws?stream=0")
        .await
        .map_err(|e| format!("control socket: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let streamer = loop {
        match control
            .next_until(deadline)
            .await
            .map_err(|e| format!("{}: {e}", control.path()))?
        {
            Some(RawMessage::Text(text)) if is_streamer_event(&text) => break text,
            Some(_) => {}
            None => return Err("no streamer event within 10 s".into()),
        }
    };
    write("streamer-event.json", streamer.as_bytes())?;
    control.close().await;

    // The media socket: the offer, then H.264 from the first key frame.
    let mut media = RawSocket::open(kvm, token, "/api/media/ws")
        .await
        .map_err(|e| format!("media socket: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let offer = loop {
        match media
            .next_until(deadline)
            .await
            .map_err(|e| format!("{}: {e}", media.path()))?
        {
            Some(RawMessage::Text(text)) => break text,
            Some(_) => {}
            None => return Err("no media event within 10 s".into()),
        }
    };
    let info = parse_media_info(&offer).map_err(|e| e.to_string())?;
    if !info.h264 {
        return Err("this KVM offers no H.264".into());
    }
    println!(
        "profile_level_id: {}",
        info.profile_level_id.as_deref().unwrap_or("none")
    );
    write("media-event.json", offer.as_bytes())?;

    media
        .send_text(media::START_H264)
        .await
        .map_err(|e| e.to_string())?;
    let asked = Instant::now();
    media
        .send_binary(&media::KEYFRAME)
        .await
        .map_err(|e| e.to_string())?;
    let mut recording = VideoRecording::default();
    let mut first_key: Option<(Instant, Vec<u8>)> = None;
    let mut first_key_frame_ms = 0;
    let mut last_ping = Instant::now();
    let give_up = Instant::now() + Duration::from_secs(10);
    loop {
        // Recording ends `seconds` after the first key frame; until then, 10 s at most.
        let deadline = match &first_key {
            Some((at, _)) => *at + Duration::from_secs(seconds),
            None => give_up,
        };
        if last_ping.elapsed() >= Duration::from_secs(5) {
            media
                .send_binary(&media::PING)
                .await
                .map_err(|e| e.to_string())?;
            last_ping = Instant::now();
        }
        let message = media
            .next_until(deadline)
            .await
            .map_err(|e| format!("{}: {e}", media.path()))?;
        let Some(message) = message else { break };
        let RawMessage::Binary(data) = message else {
            continue;
        };
        if let MediaIn::Video { key, data } = media::parse_binary(&data) {
            if first_key.is_none() {
                if !key {
                    continue;
                }
                first_key_frame_ms = asked.elapsed().as_millis();
                println!("key frame {first_key_frame_ms} ms after the request");
                first_key = Some((Instant::now(), data.to_vec()));
            }
            recording.push(key, data);
        }
    }
    media.close().await;
    let Some((_, first)) = first_key else {
        return Err("no key frame within 10 s".into());
    };
    let size = nal_units(&first)
        .into_iter()
        .find(|n| nal_type(n) == 7)
        .map(parse_sps);
    let resolution = match size {
        Some(Ok(size)) => {
            println!("resolution: {}x{}", size.width, size.height);
            Some((size.width, size.height))
        }
        _ => {
            println!("resolution: unknown (no readable SPS in the first key frame)");
            None
        }
    };
    println!(
        "{} frames, {} key frames",
        recording.frames(),
        recording.key_frames()
    );
    write("video.h264", recording.data())?;
    write("video-index.json", recording.index_json().as_bytes())?;
    Ok(Summary {
        kvmd_version: version,
        profile_level_id: info.profile_level_id,
        frames: recording.frames(),
        key_frames: recording.key_frames(),
        resolution,
        first_key_frame_ms,
    })
}

fn is_streamer_event(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text)
        .map(|v| v["event_type"] == "streamer")
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redacted(json: &str) -> Value {
        serde_json::from_str(&redact_info(json.as_bytes()).unwrap()).unwrap()
    }

    #[test]
    fn names_serials_addresses_and_users_are_replaced() {
        let out = redacted(
            r#"{"ok":true,"result":{
                "meta":{"server":{"host":"glkvm-1234"}},
                "hw":{"platform":{"serial":"ABC123","type":"v2"}},
                "network":{"mac_address":"aa:bb:cc:dd:ee:ff","ipv4":["10.99.1.149"],"dns":"gateway 192.168.1.1"},
                "auth":{"users":["root","me"]},
                "system":{"kvmd":{"version":"4.82"},"kernel":{"release":"5.10.160"}}}}"#,
        );
        let r = &out["result"];
        assert_eq!(r["meta"]["server"]["host"], REDACTED);
        assert_eq!(r["hw"]["platform"]["serial"], REDACTED);
        assert_eq!(r["hw"]["platform"]["type"], "v2");
        assert_eq!(r["network"]["mac_address"], REDACTED);
        assert_eq!(r["network"]["ipv4"][0], REDACTED);
        assert_eq!(r["network"]["dns"], REDACTED);
        assert_eq!(r["auth"]["users"], serde_json::json!([REDACTED, REDACTED]));
        // What the fixture is for stays.
        assert_eq!(r["system"]["kvmd"]["version"], "4.82");
        assert_eq!(r["system"]["kernel"]["release"], "5.10.160");
        assert_eq!(out["ok"], true);
    }

    #[test]
    fn a_secret_key_keeps_non_strings_and_redaction_repeats_safely() {
        let once = redact_info(br#"{"host":{"port":443,"name":"x"},"ip":null}"#).unwrap();
        let value: Value = serde_json::from_str(&once).unwrap();
        assert_eq!(value["host"]["port"], 443);
        assert_eq!(value["host"]["name"], REDACTED);
        assert_eq!(redact_info(once.as_bytes()).unwrap(), once);
    }

    #[test]
    fn words_that_only_contain_a_secret_word_are_kept() {
        let out = redacted(r#"{"description":"x","pipeline":"y","machine":"z"}"#);
        assert_eq!(out["description"], "x");
        assert_eq!(out["pipeline"], "y");
        assert_eq!(out["machine"], "z");
    }

    #[test]
    fn a_body_that_isnt_json_is_refused() {
        assert_eq!(redact_info(b"<html>"), None);
    }

    #[test]
    fn the_index_lists_each_access_unit() {
        let mut recording = VideoRecording::default();
        recording.push(true, &[1, 2, 3]);
        recording.push(false, &[4, 5]);
        assert_eq!(recording.data(), [1, 2, 3, 4, 5]);
        assert_eq!((recording.frames(), recording.key_frames()), (2, 1));
        let index: Value = serde_json::from_str(&recording.index_json()).unwrap();
        assert_eq!(
            index,
            serde_json::json!([
                {"offset": 0, "len": 3, "key": true},
                {"offset": 3, "len": 2, "key": false}
            ])
        );
    }
}

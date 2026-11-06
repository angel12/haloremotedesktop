//! Recording helpers (feature `capture`): raw WebSocket frames, the redaction
//! of the captured JSON, and the video file with its index. The JSON fixtures
//! are redacted by an allowlist: only the paths listed in `INFO`, `MEDIA` and
//! `STREAMER` keep their values, and every other string, number and object key
//! becomes `<redacted>`, so nothing that names the device, its network or its
//! users can get through by being unexpected.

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

/// What a redacted string, number or object key is replaced with.
pub const REDACTED: &str = "<redacted>";

/// How a path in a JSON document is treated. Paths are dotted object keys;
/// arrays don't appear in them (an array's items share its path).
#[derive(Debug, Clone, Copy)]
struct Allowlist {
    /// Strings and numbers kept as they are.
    values: &'static [&'static str],
    /// Objects whose direct children keep their keys, and their values when
    /// those are booleans or null (anything else is redacted): for fixed
    /// feature flags, never for anything a device names itself.
    flags: &'static [&'static str],
    /// Keys kept to show that they are there; everything inside is redacted.
    present: &'static [&'static str],
}

/// `GET /api/info` (kvmd 4.82): the version numbers the driver and the
/// fixtures care about, and nothing that names the device or its network.
/// The kernel's `node` (its host name) is deliberately not listed.
const INFO: Allowlist = Allowlist {
    values: &[
        "ok",
        "result.system.kvmd.version",
        "result.system.kernel.system",
        "result.system.kernel.release",
        "result.system.kernel.version",
        "result.system.kernel.machine",
        "result.system.streamer.app",
        "result.system.streamer.version",
        "result.system.streamer.resolution.width",
        "result.system.streamer.resolution.height",
    ],
    flags: &["result.system.streamer.features"],
    present: &[],
};

/// The first message of `/api/media/ws`: whether H.264 and JPEG are offered
/// and the H.264 profile.
const MEDIA: Allowlist = Allowlist {
    values: &["event_type", "event.video.h264.profile_level_id"],
    flags: &[],
    present: &["event.video.h264", "event.video.jpeg"],
};

/// The first `streamer` event of `/api/ws`: whether the source is online, its
/// size and the encoder's and frame rates' numbers; not the instance id.
const STREAMER: Allowlist = Allowlist {
    values: &[
        "event_type",
        "event.streamer.source.online",
        "event.streamer.source.resolution.width",
        "event.streamer.source.resolution.height",
        "event.streamer.source.captured_fps",
        "event.streamer.source.desired_fps",
        "event.streamer.encoder.type",
        "event.streamer.encoder.quality",
        "event.streamer.h264.bitrate",
        "event.streamer.h264.gop",
        "event.streamer.h264.fps",
    ],
    flags: &["event.features"],
    present: &[],
};

/// Redacts a `/api/info` reply and pretty-prints it. `None` if the body isn't
/// JSON. Applying it to its own output changes nothing.
pub fn redact_info(body: &[u8]) -> Option<String> {
    INFO.redact(body)
}

/// Redacts the first message of `/api/media/ws`; see [`redact_info`].
pub fn redact_media_event(body: &[u8]) -> Option<String> {
    MEDIA.redact(body)
}

/// Redacts a `streamer` event of `/api/ws`; see [`redact_info`].
pub fn redact_streamer_event(body: &[u8]) -> Option<String> {
    STREAMER.redact(body)
}

/// Whether `key` is a name an earlier redaction made.
fn is_placeholder(key: &str) -> bool {
    key == REDACTED
        || key
            .strip_prefix("<redacted-")
            .and_then(|rest| rest.strip_suffix('>'))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The name a hidden key gets: `<redacted>`, then `<redacted-1>` and so on,
/// in the order the keys come. A key an earlier redaction renamed keeps its name.
fn hidden_name(map: &serde_json::Map<String, Value>, key: String, count: &mut usize) -> String {
    if is_placeholder(&key) {
        return key;
    }
    loop {
        let name = if *count == 0 {
            REDACTED.to_owned()
        } else {
            format!("<redacted-{count}>")
        };
        *count += 1;
        if !map.contains_key(&name) {
            return name;
        }
    }
}

impl Allowlist {
    fn redact(&self, body: &[u8]) -> Option<String> {
        let mut value: Value = serde_json::from_slice(body).ok()?;
        self.walk(&mut value, &mut Vec::new());
        serde_json::to_string_pretty(&value).ok().map(|t| t + "\n")
    }

    fn is(list: &[&str], path: &[String]) -> bool {
        list.iter()
            .any(|p| p.split('.').eq(path.iter().map(String::as_str)))
    }

    /// Whether a string or number at `path` may stay. (Booleans and nulls
    /// always do.)
    fn keeps_value(&self, path: &[String]) -> bool {
        Self::is(self.values, path)
    }

    /// Whether `path` is a direct child of a flags object.
    fn is_flag(&self, path: &[String]) -> bool {
        path.split_last()
            .is_some_and(|(_, parent)| Self::is(self.flags, parent))
    }

    /// Whether a key at `path` is part of the structure that is kept.
    fn keeps_key(&self, path: &[String]) -> bool {
        let prefix_of = |p: &&str| {
            let mut parts = p.split('.');
            path.iter().all(|k| parts.next() == Some(k.as_str()))
        };
        self.keeps_value(path)
            || self.is_flag(path)
            || Self::is(self.flags, path)
            || Self::is(self.present, path)
            || self
                .values
                .iter()
                .chain(self.flags)
                .chain(self.present)
                .any(prefix_of)
    }

    fn walk(&self, value: &mut Value, path: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                let old = std::mem::take(map);
                let mut hidden = 0;
                for (key, mut child) in old {
                    path.push(key.clone());
                    let kept = self.keeps_key(path);
                    if kept {
                        self.walk(&mut child, path);
                        map.insert(key, child);
                    } else {
                        scrub(&mut child);
                        let name = hidden_name(map, key, &mut hidden);
                        map.insert(name, child);
                    }
                    path.pop();
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|v| self.walk(v, path)),
            Value::String(_) | Value::Number(_) if !self.keeps_value(path) => {
                *value = Value::String(REDACTED.into());
            }
            _ => {}
        }
    }
}

/// Replaces everything in `value` but booleans, nulls and the shape of arrays
/// and objects; object keys become `<redacted>`, `<redacted-1>` and so on.
fn scrub(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let old = std::mem::take(map);
            let mut hidden = 0;
            for (key, mut child) in old {
                scrub(&mut child);
                let name = hidden_name(map, key, &mut hidden);
                map.insert(name, child);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(scrub),
        Value::String(_) | Value::Number(_) => *value = Value::String(REDACTED.into()),
        _ => {}
    }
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
    /// Opens `path` (for example `/api/ws?stream=1`) with the token.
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

    // The control socket's first `streamer` event. It asks for the stream and
    // stays open until the recording ends: kvmd runs the streamer only while
    // a control socket that asked for it is open.
    let mut control = RawSocket::open(kvm, token, "/api/ws?stream=1")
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
    let streamer =
        redact_streamer_event(streamer.as_bytes()).ok_or("the streamer event isn't JSON")?;
    write("streamer-event.json", streamer.as_bytes())?;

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
    let offer = redact_media_event(offer.as_bytes()).ok_or("the media event isn't JSON")?;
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
    control.close().await;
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
    use serde_json::json;

    fn redacted(json: &str) -> Value {
        serde_json::from_str(&redact_info(json.as_bytes()).unwrap()).unwrap()
    }

    /// The whole text of `value`, to look for something that must not be there.
    fn text(value: &Value) -> String {
        value.to_string()
    }

    #[test]
    fn the_version_and_kernel_survive_and_the_host_name_does_not() {
        let out = redacted(
            r#"{"ok":true,"result":{
                "meta":{"server":{"host":"glkvm-1234"}},
                "system":{"kvmd":{"version":"4.82"},
                  "kernel":{"system":"Linux","node":"glkvm-1234","release":"5.10.160","machine":"armv7l"},
                  "streamer":{"app":"ustreamer","features":{"h264":true},"instance":"abc"}}}}"#,
        );
        let r = &out["result"];
        assert_eq!(out["ok"], true);
        assert_eq!(r["system"]["kvmd"]["version"], "4.82");
        assert_eq!(r["system"]["kernel"]["release"], "5.10.160");
        assert_eq!(r["system"]["kernel"]["machine"], "armv7l");
        assert_eq!(r["system"]["streamer"]["features"]["h264"], true);
        assert!(!text(&out).contains("glkvm-1234"));
        assert!(!text(&out).contains("abc"));
        assert_eq!(r["system"]["kernel"]["node"], Value::Null);
    }

    #[test]
    fn a_feature_flag_keeps_only_true_false_or_null() {
        let out = redacted(
            r#"{"result":{"system":{"streamer":{"features":{
                "h264":true,"jpeg":null,"owner":"glkvm-1234","port":8443}}}}}"#,
        );
        let features = &out["result"]["system"]["streamer"]["features"];
        assert_eq!(features["h264"], true);
        assert_eq!(features["jpeg"], Value::Null);
        assert_eq!(features["owner"], REDACTED);
        assert_eq!(features["port"], REDACTED);
        assert!(!text(&out).contains("glkvm"));
        assert!(!text(&out).contains("8443"));
    }

    #[test]
    fn every_kind_of_identifier_is_redacted_wherever_it_sits() {
        let out = redacted(
            r#"{"ok":true,"result":{
                "dns":"fe80::1",
                "upstream":"10.99.1.1:8080",
                "link":"https://glkvm.home.arpa/path",
                "name":"glkvm-1234.example.com",
                "macAddress":"aa:bb:cc:dd:ee:ff",
                "sn":"S1","uuid":"123e4567-e89b","device_id":"D-9","cpu_id":"C",
                "login":"root","owner":"me",
                "serial_number":123456789,
                "users":{"root":{"uid":0},"bob":true},
                "10.99.1.149":{"role":"gateway"},
                "list":[{"hostname":"x"},"y",7]}}"#,
        );
        let all = text(&out);
        for leak in [
            "fe80",
            "10.99.1",
            "8080",
            "glkvm",
            "example.com",
            "aa:bb",
            "S1",
            "123e4567",
            "D-9",
            "root",
            "bob",
            "me\"",
            "123456789",
            "gateway",
            "hostname",
            "\"y\"",
        ] {
            assert!(!all.contains(leak), "{leak} leaked: {all}");
        }
        // Booleans, nulls and the shape stay.
        assert!(out["result"]
            .as_object()
            .unwrap()
            .keys()
            .all(|k| k.starts_with("<redacted")));
        let users = out["result"]
            .as_object()
            .unwrap()
            .values()
            .filter(|v| v.is_object())
            .count();
        assert_eq!(users, 2);
        assert!(all.contains("true"));
    }

    #[test]
    fn hidden_keys_are_numbered_in_order_and_kept_apart() {
        let out = redacted(r#"{"result":{"a":"1","b":"2","c":"3"}}"#);
        let keys: Vec<&String> = out["result"].as_object().unwrap().keys().collect();
        assert_eq!(keys.len(), 3);
        assert!(keys.contains(&&"<redacted>".to_owned()));
        assert!(keys.contains(&&"<redacted-1>".to_owned()));
        assert!(keys.contains(&&"<redacted-2>".to_owned()));
    }

    #[test]
    fn redaction_repeats_safely() {
        let first = redact_info(
            br#"{"ok":true,"result":{"system":{"kvmd":{"version":"4.82"}},
               "a":{"x":1,"y":[{"z":"q"}]},"b":"1.2.3.4","c":null,"d":false}}"#,
        )
        .unwrap();
        assert_eq!(redact_info(first.as_bytes()).unwrap(), first);
        let media = redact_media_event(br#"{"event_type":"media","event":{"video":{"h264":{"profile_level_id":"42E01F","x":"y"},"jpeg":{"a":1}}}}"#).unwrap();
        assert_eq!(redact_media_event(media.as_bytes()).unwrap(), media);
        let streamer = redact_streamer_event(br#"{"event_type":"streamer","event":{"streamer":{"instance_id":"i","source":{"online":true}}}}"#).unwrap();
        assert_eq!(
            redact_streamer_event(streamer.as_bytes()).unwrap(),
            streamer
        );
    }

    #[test]
    fn a_body_that_isnt_json_is_refused() {
        assert_eq!(redact_info(b"<html>"), None);
        assert_eq!(redact_media_event(b""), None);
        assert_eq!(redact_streamer_event(b"x"), None);
    }

    #[test]
    fn the_media_event_keeps_exactly_its_fields() {
        let out = redact_media_event(
            br#"{"event_type":"media","event":{"video":{
                "h264":{"profile_level_id":"42E01F","host":"kvm.home.arpa"},
                "jpeg":{"quality":80,"origin":"10.0.0.2"}},"server":"kvm.home.arpa"}}"#,
        )
        .unwrap();
        let out: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(out["event_type"], "media");
        assert_eq!(out["event"]["video"]["h264"]["profile_level_id"], "42E01F");
        assert!(out["event"]["video"]["jpeg"].is_object());
        assert!(!text(&out).contains("kvm.home.arpa"));
        assert!(!text(&out).contains("10.0.0.2"));
        assert!(!text(&out).contains("80"));
        assert_eq!(out["event"]["video"]["h264"].as_object().unwrap().len(), 2);
        assert_eq!(out["event"].as_object().unwrap().len(), 2);
    }

    #[test]
    fn the_streamer_event_keeps_exactly_its_fields() {
        let out = redact_streamer_event(
            br#"{"event_type":"streamer","event":{
                "features":{"h264":true},
                "streamer":{"instance_id":"abc-123","encoder":{"type":"M2M-VIDEO","quality":80},
                  "h264":{"bitrate":5000,"gop":30,"fps":60},
                  "source":{"online":true,"captured_fps":59,"desired_fps":60,
                    "resolution":{"width":1920,"height":1080}},
                  "stream":{"clients":2,"clients_stat":{"203.0.113.9":{"fps":1}}}}}}"#,
        )
        .unwrap();
        let out: Value = serde_json::from_str(&out).unwrap();
        let s = &out["event"]["streamer"];
        assert_eq!(out["event_type"], "streamer");
        assert_eq!(s["source"]["online"], true);
        assert_eq!(s["source"]["resolution"]["width"], 1920);
        assert_eq!(s["source"]["resolution"]["height"], 1080);
        assert_eq!(s["source"]["captured_fps"], 59);
        assert_eq!(s["encoder"]["type"], "M2M-VIDEO");
        assert_eq!(s["h264"]["gop"], 30);
        assert_eq!(out["event"]["features"]["h264"], true);
        let all = text(&out);
        for leak in ["abc-123", "203.0.113.9", "clients_stat"] {
            assert!(!all.contains(leak), "{leak} leaked");
        }
        assert!(s.get("stream").is_none());
        assert!(s["<redacted>"].is_object() || s["<redacted>"] == REDACTED);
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
            json!([
                {"offset": 0, "len": 3, "key": true},
                {"offset": 3, "len": 2, "key": false}
            ])
        );
    }
}

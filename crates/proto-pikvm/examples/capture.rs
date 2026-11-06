//! Records what a real GL.iNet / PiKVM says, for the fixtures the parsers and
//! the decoder are tested against. Reads `~/.config/halo-spikes/.env`:
//!
//! ```text
//! PIKVM_HOST=kvm.home.arpa
//! PIKVM_PORT=443                  (optional)
//! PIKVM_USER=admin
//! PIKVM_PASSWORD=...
//! PIKVM_FINGERPRINT=AB:CD:...     (the KVM certificate's SHA-256)
//! PIKVM_SECONDS=3                 (optional: how much video to record)
//! ```
//!
//! Without `PIKVM_FINGERPRINT` the tool connects, sends nothing, prints the
//! certificate's fingerprint and subject and stops: check them, then add the
//! key. A different certificate stops it before anything is sent, so the
//! password only ever goes to a KVM whose certificate you confirmed.
//!
//! It signs in, then writes to `tests/fixtures/`:
//!
//! - `info.json`: `GET /api/info`;
//! - `media-event.json`: the first message of `/api/media/ws`;
//! - `streamer-event.json`: the first `streamer` event of `/api/ws`.
//!
//!   All three are redacted by an allowlist: only the version numbers, the
//!   H.264 profile, the picture size and a few encoder numbers are kept, and
//!   every other string, number and object key is replaced;
//! - `video.h264` and `video-index.json`: `PIKVM_SECONDS` of video from the
//!   first key frame on, and each access unit's offset, length and key flag.
//!
//! **The video is a picture of the target's screen.** Put something harmless
//! on it first. **Read all three JSON files as well as watching the video
//! before you commit anything.** Nothing secret is printed, and the tool
//! signs out at the end.
//!
//! Run: `cargo run -p halo-proto-pikvm --features capture --example capture`

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use halo_proto_pikvm::capture::{record, CaptureConfig};
use halo_proto_pikvm::tls;

fn main() -> Result<(), String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?
        .block_on(run())
}

/// `KEY=value` lines; `#` comments, blank lines and surrounding quotes are skipped.
fn read_env() -> Result<HashMap<String, String>, String> {
    let home = std::env::var("HOME").map_err(|_| "HOME is not set".to_string())?;
    let path = PathBuf::from(home).join(".config/halo-spikes/.env");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("can't read {}: {e}", path.display()))?;
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| {
            let v = v.trim().trim_matches(['"', '\'']);
            (k.trim().to_owned(), v.to_owned())
        })
        .collect())
}

async fn run() -> Result<(), String> {
    let env = read_env()?;
    let get = |key: &str| {
        env.get(key)
            .cloned()
            .ok_or_else(|| format!("{key} is missing from the .env file"))
    };
    let host = get("PIKVM_HOST")?;
    let port: u16 = match env.get("PIKVM_PORT") {
        Some(p) => p.parse().map_err(|_| "PIKVM_PORT isn't a port")?,
        None => 443,
    };
    let seconds: u64 = match env.get("PIKVM_SECONDS") {
        Some(s) => s.parse().map_err(|_| "PIKVM_SECONDS isn't a number")?,
        None => 3,
    };
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");

    // Look at the certificate first; nothing is sent over this connection.
    let (_tls, cert) = tls::open(&host, port, Duration::from_secs(15), None)
        .await
        .map_err(|e| format!("TLS: {e}"))?;
    println!("certificate sha256 {}", cert.sha256);
    println!("certificate subject {}", cert.subject);
    println!("name matches the host: {}", cert.name_matches);
    let Some(expected) = env.get("PIKVM_FINGERPRINT") else {
        return Err(
            "PIKVM_FINGERPRINT is missing. Nothing was sent. Check the fingerprint and \
             subject above against your KVM, then add PIKVM_FINGERPRINT=<sha256> to \
             the .env file."
                .into(),
        );
    };
    let expected = expected.trim().to_uppercase();
    if expected != cert.sha256.to_uppercase() {
        return Err(
            "the KVM's certificate doesn't match PIKVM_FINGERPRINT. Nothing was sent.".into(),
        );
    }
    let config = CaptureConfig {
        host,
        port,
        user: get("PIKVM_USER")?,
        password: get("PIKVM_PASSWORD")?,
        fingerprint: expected,
        seconds,
    };
    record(config, &out).await?;
    println!("wrote {}", out.display());
    println!(
        "Before committing, read info.json, media-event.json and streamer-event.json \
         and look at what video.h264 shows: the JSON is redacted by an allowlist, the \
         video is a picture of the screen."
    );
    Ok(())
}

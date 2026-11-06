//! The `capture` example's recording, against the test server instead of a real
//! KVM: it writes all five files, redacts `/api/info`, and the files pass the
//! checks the committed fixtures must pass.
#![cfg(feature = "capture")]

mod common;

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use halo_pikvm_testserver::{Script, TestKvmd, PASSWORD, USER};
use halo_proto_pikvm::capture::{record, CaptureConfig, REDACTED};

/// A new empty folder under the system's temp dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        // The counter keeps two tests started in the same instant apart.
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        TempDir(std::env::temp_dir().join(format!(
            "halo-capture-test-{}-{nanos}-{n}",
            std::process::id()
        )))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn config(server: &TestKvmd, password: &str) -> CaptureConfig {
    CaptureConfig {
        host: "127.0.0.1".into(),
        port: server.port(),
        user: USER.into(),
        password: password.into(),
        fingerprint: server.certificate_fingerprint(),
        seconds: 1,
    }
}

#[tokio::test]
async fn a_recording_of_the_test_server_passes_the_fixture_checks() {
    let server = TestKvmd::start(Script::default()).await;
    let dir = TempDir::new();
    let summary = record(config(&server, PASSWORD), &dir.0).await.unwrap();

    assert_eq!(summary.kvmd_version.as_deref(), Some("4.82"));
    assert_eq!(summary.resolution, Some((320, 240)));
    assert!(summary.frames > 0 && summary.key_frames > 0);
    assert_eq!(server.logouts(), 1, "it signs out");
    assert!(server.keyframe_requests() >= 1);

    for name in [
        "info.json",
        "media-event.json",
        "streamer-event.json",
        "video.h264",
        "video-index.json",
    ] {
        assert!(dir.0.join(name).is_file(), "{name} wasn't written");
    }
    let info = std::fs::read_to_string(dir.0.join("info.json")).unwrap();
    assert!(info.contains(REDACTED));
    for secret in [
        "test-kvmd.local",
        "TESTSERIAL0001",
        "02:00:5e:10:00:01",
        "192.0.2.10",
    ] {
        assert!(!info.contains(secret), "{secret} is still in info.json");
    }
    assert!(info.contains("\"4.82\""));
    // The kernel's release is kept; the other files keep what the parsers read.
    assert!(info.contains("5.10.160"));
    assert!(!info.contains("Test KVM"));
    let media = std::fs::read_to_string(dir.0.join("media-event.json")).unwrap();
    assert!(media.contains("42E01F"));
    let streamer = std::fs::read_to_string(dir.0.join("streamer-event.json")).unwrap();
    assert!(streamer.contains("\"online\": true"));
    assert!(streamer.contains("320") && streamer.contains("240"));

    common::check_all(&dir.0);
}

#[tokio::test]
async fn a_wrong_password_or_certificate_writes_nothing() {
    let server = TestKvmd::start(Script::default()).await;
    let dir = TempDir::new();
    assert!(record(config(&server, "not-the-password"), &dir.0)
        .await
        .is_err());
    let mut other = config(&server, PASSWORD);
    other.fingerprint = "00:11".into();
    assert!(record(other, &dir.0).await.is_err());
    assert!(!dir.0.join("info.json").exists());
    // Only the wrong password reached the server; the other certificate stopped at the handshake.
    assert_eq!(server.logins().len(), 1);
    assert_eq!(server.logouts(), 0);
}

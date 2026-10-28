# Halo RDP — Plan E1: Rust core

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Everything in Rust for RDP sessions:
- a `proto-rdp` crate on IronRDP: our own TLS upgrade with certificate details for a trust prompt, NLA sign-in, a live session decoding into the shared framebuffer, resizing with Windows scaling, the server's pointer, a Unicode clipboard, PCM sound, scancode input and auto-reconnect cookies;
- `PinnedCert` trust records and the `DpiScale::LowResolution` setting;
- an `RdpDriver` in the session layer with certificate prompts, sign-in re-prompts and saving;
- `open_graphical` for RDP endpoints, with `GraphicalOpen` and `next_audio` for Swift;
- an in-process test server, the `test-rdpd` binary, and golden-frame recording and replay.

Plan E2 builds the SwiftUI side (RDP tabs, the certificate sheet, the Display Scaling menu); Plan E3 adds input, sound playback, UI tests and the checklist.

**Architecture:**
- **`proto-rdp`:** `connect` runs TCP, X.224 and our TLS upgrade, then stops so the caller can decide about the certificate before anything else is sent. `Handshake::sign_in` runs CredSSP and the rest of the connection sequence. `Connected::start` hands the connection to a `halo-rdp-session` thread that owns IronRDP's `ActiveStage`, fed by a reader task and writing through a writer task.
- **`rdp-testserver`:** IronRDP's own server, on its own thread, with NLA, a generated certificate, a test pattern, Display Control, clipboard, sound, scripted endings and a log.
- **`session`:** `RdpDriver` plugs into the existing state machine. Size requests carry a scale, `ConnectCtx` carries the last size asked for, and `ReadEvent::Ended` closes without reconnecting.
- **`ffi`:** `open_graphical(endpoint_id, view)` routes RDP endpoints to `RdpDriver`; `GraphicalSession.next_audio()` hands sound to Swift on its own stream.

**Tech Stack:** Rust 1.89+; tokio; IronRDP 2026-10-23 release crates (`ironrdp-connector` 0.11, `-session` 0.12, `-tokio` 0.11 and friends); tokio-rustls 0.26 with ring; rustls-platform-verifier 0.6; x509-cert 0.2; `ironrdp-server` from git for tests; rcgen 0.13 for test certificates; UniFFI 0.32.

**Spec:** `docs/superpowers/specs/2026-10-27-halo-rdp-design.md` (§3–§7, §9, §10 Rust, §11 E1), with parent spec §6.

**Builds on:** `main` at `c03432f` (VNC milestone done: Plans D1–D3) plus the RDP spec.

**Provenance:** Every code block in this plan was compiled and run before the plan was written, in a throwaway checkout, then replayed task by task from this document onto a fresh checkout, with the gate after each task:
- 406 Rust tests at the end (337 before), with the gate passing after every task;
- the same results on Linux, as CI runs them (`rust:1-bookworm`), checked at Task 9;
- the capture round trip (`--features capture`), and clippy with the feature on;
- the XCFramework, now with the IronRDP crates built for iOS and macOS;
- the macOS and iOS Simulator app builds, with no warnings in Halo's sources, and 121 macOS unit tests;
- the Swift API record, identical when regenerated from the replay.

Not run while planning: Task 10's Step 5, which records fixtures from the Windows 11 Pro host with the user present.

Two existing tests look up `*.invalid` names and expect a DNS error. On a Mac whose resolver is slow to fail (Tailscale's, for one), they can time out after 15 s instead. If `an_unknown_name_is_a_dns_error` or `an_unknown_host_fails_without_retrying` fails that way, run the tests again; E1 doesn't touch them.

Copy code exactly. If something doesn't compile or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first. `rust-version` stays `1.89`.
- **Per-task gate (Rust):** after every task, these must pass:
  - `cargo build --workspace` (this also updates `Cargo.lock` when a task adds dependencies; commit the lock file with the task)
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
- **Applying diffs:** a step that says "Apply" gives a unified diff against the previous task's result. Save it to a file and run `git apply <file>`. If it doesn't apply cleanly, stop and report.
- **Network:** the first build fetches IronRDP's git repository (Task 4) and compiles aws-lc for the test server; both need nothing beyond a C compiler.
- **IronRDP versions are pinned with `=`.** Don't upgrade them: a newer release can't share `picky` with the test server's commit.
- **TLS:** every rustls config names the ring provider. No OpenSSL; aws-lc only in the test server (`cargo tree -p halo-ffi -e normal -i aws-lc-sys` prints nothing).
- **Unsafe code:** `proto-rdp` and `rdp-testserver` start with `#![forbid(unsafe_code)]`.
- **Secrets:** never print or log a password or a reconnect cookie. `RdpCredential`, `CredentialAnswer` and `ReconnectCookie` have `Debug` impls that hide them; keep it that way. `Zeroizing` holds passwords in memory.
- **Test servers are test-only:** `rdp-testserver` is never a dependency of shipping code (only `[dev-dependencies]` and its own binary), and `test-rdpd` binds 127.0.0.1 only.
- **Test credentials:** user `halo`, password `halo-test`. Real Windows credentials live in `~/.config/halo-spikes/.env` and are only read by the `record` example (Task 10); never type, print or paste them.
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec

- **IronRDP versions.** `proto-rdp` uses the crates.io release of 2026-10-23 (`ironrdp-connector` 0.11, `-session` 0.12, `-tokio` 0.11, `-pdu` 0.10, `-graphics` 0.10, `-svc`, `-dvc` and `-displaycontrol` 0.9, `-cliprdr` 0.8, `-rdpsnd` 0.10, `-input` 0.8, `-core` 0.3), each pinned with `=`. The spike's versions can't share a workspace with `russh`: their `picky` pins a release candidate of `curve25519-dalek`.
- **The test server comes from git.** `ironrdp-server` for that release was never published (crates.io's 0.13.0 is a release behind, and Cargo allows only one `picky` 7.0.0-rc per workspace), so `rdp-testserver` takes it from the release's commit, `e899a8261170063ef995e6d337ea873da2e449e2`. It's a test-only crate; it pulls in aws-lc, which never reaches the app (`cargo tree -p halo-ffi -e normal` has none).
- **Rustls always gets ring by name**, because test builds link aws-lc too. For the same reason the test server builds its own TLS acceptor rather than IronRDP's `make_acceptor`.
- **The app links the system `libz`.** IronRDP's connector always enables `sspi`'s smart-card support, whose `winscard` turns on `flate2`'s C zlib backend. Cargo unifies the feature, so VNC's ZRLE inflation also moves from `zlib-rs` to Apple's zlib. The VNC checklist's CPU measurement covers it.
- **Audio "Remote" behaves as Off for now.** IronRDP 0.11's connector can't set `INFO_REMOTECONSOLEAUDIO`, so Remote opens no sound channel and Windows plays nothing.
- **No byte budget on the session queue.** A frame is at most 64 KiB, so the reader's 64-message queue to the `halo-rdp-session` thread bounds memory on its own.
- **A prompt drops the connection.** After a certificate or credential prompt, the driver connects again and checks the certificate is the one just accepted, as VNC does for sign-in.
- **Windows' reasons for ending a session** reach Halo only as IronRDP's description text, so the known codes are matched by it. Unknown codes, licensing errors included, close as `RemoteClosed` with no message rather than `Unsupported`.
- **`GraphicalOpen`** carries the first size, scale and keyboard layout to `open_graphical`; VNC ignores it. `Writer::request_size` takes a `RemoteSize`, `ConnectCtx` carries the last size asked for, and an RDP request equal to the current size is skipped. Fixed and MatchDisplay ignore requests in Rust as well as in the app.
- **A saved RDP credential** keeps its domain in the user name (`CORP\alice`), and `RdpCredential::new` splits it again. It's saved on the connection, as VNC's are.
- **The pointer.** The default pointer is a built-in arrow from Rust, cursors over 384 pixels per side are ignored, and hotspots are clamped inside the shape.
- **The test server hangs up instead of refusing a client without NLA**, so "turn on NLA" is unit-tested only; Windows sends the refusal.
- **Golden frames record fast-path updates with bulk compression off**, so each recorded frame decodes on its own; `tests/golden.rs` replays every recording in `crates/proto-rdp/tests/fixtures`, and a capture round trip against the test server runs in CI.

---

### Task 1: Model and store — `PinnedCert` and `DpiScale::LowResolution`

**Files:**
- Modify: `crates/core-model/src/protocol.rs`, `crates/core-model/src/trust.rs`, `crates/core-model/src/lib.rs`, `crates/core-store/src/repository.rs`, `crates/core-store/src/lib.rs`, `crates/ffi/src/inspector.rs`

**Interfaces:**
- **Produces:**
  - `DpiScale::LowResolution` (`"low_resolution"` in JSON). `Auto` is `"auto"` and `Percent(150)` is `{"percent":150}`, as before.
  - `halo_core_model::PinnedCert { id, host, port, protocol, sha256, subject, not_after_ms, added_at_ms }`, with `PinnedCert::new(host, port, protocol, sha256, subject, not_after_ms, added_at_ms)` (normalizes the host like `KnownHost`) and `matches(host, port)`.
  - `Repository::load_pinned_certs(now)`, `find_pinned_cert(host, port, now) -> Option<PinnedCert>` and `pin_cert(cert, now) -> PinnedCert`, which replaces the pin for that host and port but keeps its record id. Record type `RTYPE_PINNED_CERT = "pinned_cert"`.
  - The inspector's `rdp.dpi_scale` choices gain `300` ("300%") and `low_resolution` ("Low resolution").

- [ ] **Step 1: The model, the store and the inspector choices.** The tests are `dpi_scale_names_round_trip`, `pinned_certs_match_on_normalized_host_and_port` and `pins_are_found_and_replaced_in_place`.

Apply:

```diff
diff --git a/crates/core-model/src/lib.rs b/crates/core-model/src/lib.rs
index 82d03ba..2206323 100644
--- a/crates/core-model/src/lib.rs
+++ b/crates/core-model/src/lib.rs
@@ -21,4 +21,4 @@ pub use resolve::*;
 pub use secret::SecretText;
 pub use sort_key::{key_between, SortKeyError};
 pub use tree::{Tree, TreeError};
-pub use trust::{InsecureAck, InsecureKind, KnownHost};
+pub use trust::{InsecureAck, InsecureKind, KnownHost, PinnedCert};
diff --git a/crates/core-model/src/protocol.rs b/crates/core-model/src/protocol.rs
index b65ac58..72396b3 100644
--- a/crates/core-model/src/protocol.rs
+++ b/crates/core-model/src/protocol.rs
@@ -39,8 +39,12 @@ pub enum Scaling {
 #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
 #[serde(rename_all = "snake_case")]
 pub enum DpiScale {
+    /// Pixels at the screen's scale (200% on a Retina Mac or iPad, 300% on iPhone).
     Auto,
+    /// Pixels, with Windows scaling at this percentage.
     Percent(u16),
+    /// Points at 100%, scaled up locally: the least data.
+    LowResolution,
 }
 
 #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
@@ -220,6 +224,18 @@ mod tests {
         assert_eq!(s.resize_to_window, Inheritable::Inherit);
     }
 
+    #[test]
+    fn dpi_scale_names_round_trip() {
+        for (scale, json) in [
+            (DpiScale::Auto, r#""auto""#),
+            (DpiScale::Percent(150), r#"{"percent":150}"#),
+            (DpiScale::LowResolution, r#""low_resolution""#),
+        ] {
+            assert_eq!(serde_json::to_string(&scale).unwrap(), json);
+            assert_eq!(serde_json::from_str::<DpiScale>(json).unwrap(), scale);
+        }
+    }
+
     #[test]
     fn default_ports() {
         assert_eq!(Protocol::Rdp.default_port(), 3389);
diff --git a/crates/core-model/src/trust.rs b/crates/core-model/src/trust.rs
index b077164..6a2568a 100644
--- a/crates/core-model/src/trust.rs
+++ b/crates/core-model/src/trust.rs
@@ -96,6 +96,50 @@ impl InsecureAck {
     }
 }
 
+/// A server's TLS certificate the user has trusted (RDP), keyed by `(host, port)`.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct PinnedCert {
+    pub id: Uuid,
+    /// Normalized with [`KnownHost::normalize_host`].
+    pub host: String,
+    pub port: u16,
+    pub protocol: Protocol,
+    /// SHA-256 of the leaf certificate's DER, as uppercase hex pairs joined by colons.
+    pub sha256: String,
+    /// The certificate's subject, for the "changed" prompt.
+    pub subject: String,
+    /// When the certificate expires, in Unix milliseconds.
+    pub not_after_ms: i64,
+    pub added_at_ms: i64,
+}
+
+impl PinnedCert {
+    pub fn new(
+        host: &str,
+        port: u16,
+        protocol: Protocol,
+        sha256: impl Into<String>,
+        subject: impl Into<String>,
+        not_after_ms: i64,
+        added_at_ms: i64,
+    ) -> Self {
+        Self {
+            id: Uuid::new_v4(),
+            host: KnownHost::normalize_host(host),
+            port,
+            protocol,
+            sha256: sha256.into(),
+            subject: subject.into(),
+            not_after_ms,
+            added_at_ms,
+        }
+    }
+
+    pub fn matches(&self, host: &str, port: u16) -> bool {
+        self.port == port && self.host == KnownHost::normalize_host(host)
+    }
+}
+
 #[cfg(test)]
 mod tests {
     use super::*;
@@ -144,4 +188,14 @@ mod tests {
         assert!(json.contains("\"kind\":\"unencrypted\""), "{json}");
         assert_eq!(serde_json::from_str::<InsecureAck>(&json).unwrap(), a);
     }
+
+    #[test]
+    fn pinned_certs_match_on_normalized_host_and_port() {
+        let c = PinnedCert::new(" PC01 ", 3389, Protocol::Rdp, "AB:CD", "CN=pc01", 9, 1);
+        assert_eq!(c.host, "pc01");
+        assert!(c.matches("pc01", 3389));
+        assert!(!c.matches("pc01", 3390));
+        let json = serde_json::to_string(&c).unwrap();
+        assert_eq!(serde_json::from_str::<PinnedCert>(&json).unwrap(), c);
+    }
 }
diff --git a/crates/core-store/src/lib.rs b/crates/core-store/src/lib.rs
index a45fc5d..c35810d 100644
--- a/crates/core-store/src/lib.rs
+++ b/crates/core-store/src/lib.rs
@@ -10,7 +10,7 @@ pub use error::StoreError;
 pub use records::{QuarantinedRow, RecordRow};
 pub use repository::{
     LoadedCredentials, LoadedTree, RepoError, Repository, RTYPE_CREDENTIAL, RTYPE_INSECURE_ACK,
-    RTYPE_KNOWN_HOST, RTYPE_NODE,
+    RTYPE_KNOWN_HOST, RTYPE_NODE, RTYPE_PINNED_CERT,
 };
 pub use snapshot::{list_snapshots, prune_snapshots, restore_snapshot, SNAPSHOT_PREFIX};
 pub use store::Store;
diff --git a/crates/core-store/src/repository.rs b/crates/core-store/src/repository.rs
index 1660165..c27f6a6 100644
--- a/crates/core-store/src/repository.rs
+++ b/crates/core-store/src/repository.rs
@@ -1,5 +1,6 @@
 use halo_core_model::{
-    Credential, InsecureAck, InsecureKind, KnownHost, Node, Protocol, Tree, SCHEMA_VERSION,
+    Credential, InsecureAck, InsecureKind, KnownHost, Node, PinnedCert, Protocol, Tree,
+    SCHEMA_VERSION,
 };
 use halo_core_vault::{open, seal, Envelope, RecordAad, VaultError, VaultKey};
 use serde::de::DeserializeOwned;
@@ -13,6 +14,7 @@ pub const RTYPE_NODE: &str = "node";
 pub const RTYPE_CREDENTIAL: &str = "credential";
 pub const RTYPE_KNOWN_HOST: &str = "known_host";
 pub const RTYPE_INSECURE_ACK: &str = "insecure_ack";
+pub const RTYPE_PINNED_CERT: &str = "pinned_cert";
 
 #[derive(Debug, thiserror::Error)]
 pub enum RepoError {
@@ -240,6 +242,37 @@ impl Repository {
         Ok(record)
     }
 
+    /// Every live pinned certificate, with the same quarantine rules as [`Self::load_tree`].
+    pub fn load_pinned_certs(&mut self, now_ms: i64) -> Result<Vec<PinnedCert>, RepoError> {
+        let (certs, _) = self.load_rows::<PinnedCert>(RTYPE_PINNED_CERT, now_ms, |c| c.id)?;
+        Ok(certs)
+    }
+
+    /// The certificate pinned for `(host, port)`, if any. `host` is normalized first.
+    pub fn find_pinned_cert(
+        &mut self,
+        host: &str,
+        port: u16,
+        now_ms: i64,
+    ) -> Result<Option<PinnedCert>, RepoError> {
+        Ok(self
+            .load_pinned_certs(now_ms)?
+            .into_iter()
+            .find(|c| c.matches(host, port)))
+    }
+
+    /// Pins a certificate for `(host, port)`, replacing any pinned there (the
+    /// record keeps its id, so sync sees an update, not a new record).
+    pub fn pin_cert(&mut self, cert: PinnedCert, now_ms: i64) -> Result<PinnedCert, RepoError> {
+        let mut record = cert;
+        record.host = KnownHost::normalize_host(&record.host);
+        if let Some(existing) = self.find_pinned_cert(&record.host, record.port, now_ms)? {
+            record.id = existing.id;
+        }
+        self.put(record.id, RTYPE_PINNED_CERT, &record, now_ms)?;
+        Ok(record)
+    }
+
     /// Replaces a record with a sync tombstone (empty envelope, `deleted = true`) and queues it.
     pub fn delete_record(&mut self, id: Uuid, rtype: &str, now_ms: i64) -> Result<(), RepoError> {
         let row = RecordRow {
@@ -771,3 +804,40 @@ mod insecure_ack_tests {
         assert!(!row.envelope.windows(8).any(|w| w == b"mac-mini"));
     }
 }
+
+#[cfg(test)]
+mod pinned_cert_tests {
+    use super::*;
+
+    fn repo() -> Repository {
+        Repository::new_unverified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1)
+    }
+
+    #[test]
+    fn pins_are_found_and_replaced_in_place() {
+        let mut r = repo();
+        assert_eq!(r.find_pinned_cert("pc01", 3389, 1).unwrap(), None);
+        let first = r
+            .pin_cert(
+                PinnedCert::new("PC01", 3389, Protocol::Rdp, "AA:01", "CN=pc01", 100, 1),
+                1,
+            )
+            .unwrap();
+        assert_eq!(
+            r.find_pinned_cert("pc01", 3389, 2).unwrap(),
+            Some(first.clone())
+        );
+        assert_eq!(r.find_pinned_cert("pc01", 3390, 2).unwrap(), None);
+        let renewed = r
+            .pin_cert(
+                PinnedCert::new("pc01", 3389, Protocol::Rdp, "BB:02", "CN=pc01", 200, 3),
+                3,
+            )
+            .unwrap();
+        assert_eq!(renewed.id, first.id, "a new pin replaces the old record");
+        assert_eq!(r.load_pinned_certs(4).unwrap(), vec![renewed.clone()]);
+        let row = r.store().get(first.id).unwrap().unwrap();
+        assert_eq!(row.rtype, RTYPE_PINNED_CERT);
+        assert!(!row.envelope.windows(4).any(|w| w == b"pc01"));
+    }
+}
diff --git a/crates/ffi/src/inspector.rs b/crates/ffi/src/inspector.rs
index 411183f..b9d8283 100644
--- a/crates/ffi/src/inspector.rs
+++ b/crates/ffi/src/inspector.rs
@@ -311,6 +311,8 @@ choice!(
         (DpiScale::Percent(150), "150", "150%"),
         (DpiScale::Percent(175), "175", "175%"),
         (DpiScale::Percent(200), "200", "200%"),
+        (DpiScale::Percent(300), "300", "300%"),
+        (DpiScale::LowResolution, "low_resolution", "Low resolution"),
     ]
 );
 choice!(
```

- [ ] **Step 2: Run the new tests.**

Run: `cargo test -p halo-core-model -p halo-core-store pin dpi_scale`
Expected: the three new tests pass.

- [ ] **Step 3: Run the gate.** All four commands in Global Constraints. Expected: clean, and `cargo test --workspace --locked` reports 340 tests passing in total (add up the `test result` lines).

- [ ] **Step 4: Commit.**

```bash
git add -A
git commit -m "feat(model): PinnedCert records and DpiScale::LowResolution"
```

---

### Task 2: `proto-rdp` — errors, certificates and the TLS upgrade

**Files:**
- Create: `crates/proto-rdp/Cargo.toml`, `crates/proto-rdp/src/lib.rs`, `crates/proto-rdp/src/error.rs`, `crates/proto-rdp/src/cert.rs`, `crates/proto-rdp/src/tls.rs`
- Modify: `Cargo.toml`

**Interfaces:**
- **Produces:**
  - `RdpError { Dns, Refused, Timeout, Unreachable, Lost, AuthFailed(Option<String>), Unsupported(String), Protocol(String) }`, with `From<io::Error>` classifying the I/O kinds as `VncError` does.
  - `cert::CertInfo { sha256, subject, issuer, not_before_ms, not_after_ms, trusted_by_system, name_matches, public_key }`, `CertInfo::parse(der, host)`, `cert::fingerprint(der) -> "AB:CD:…"` and `cert::system_trust(leaf, intermediates, host, extra_roots) -> bool` (blocking; a name mismatch still counts as trusted).
  - `tls::upgrade(tcp, host, extra_roots) -> Result<(TlsStream, CertInfo), RdpError>`, which checks the handshake signature but accepts any chain, and fills in `trusted_by_system` off the runtime. `tls::TlsStream` is `tokio_rustls::client::TlsStream<TcpStream>`.

The crate starts with what the trust decision needs (spec §4–§5): a TLS client that records the server's certificate instead of judging it, and a description of that certificate for the prompt. rustls is always given the ring provider by name: test builds also link aws-lc, through the test server in Task 4, and rustls refuses to pick a default when both are present.

- [ ] **Step 1: The crate.**

Create `crates/proto-rdp/Cargo.toml`:

```toml
[package]
name = "halo-proto-rdp"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
tokio.workspace = true
thiserror.workspace = true
socket2.workspace = true
sha2.workspace = true
# ring only, and our own certificate checks (spec §4, §5): not ironrdp-tls.
tokio-rustls = { version = "0.26", default-features = false, features = ["ring", "tls12", "logging"] }
rustls-platform-verifier = "0.6"
x509-cert = "0.2"

[dev-dependencies]
rcgen = { version = "0.13", default-features = false, features = ["ring", "pem"] }
```

Create `crates/proto-rdp/src/lib.rs`:

```rust
//! RDP for Halo, on IronRDP's library crates: TLS with certificate pinning,
//! NLA sign-in, and a session that decodes into a shared framebuffer.
#![forbid(unsafe_code)]

pub mod cert;
pub mod error;
pub mod tls;

pub use cert::CertInfo;
pub use error::RdpError;
```

Create `crates/proto-rdp/src/error.rs`:

```rust
use std::io;

/// Why an RDP connection failed or ended. Messages contain no secrets or addresses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RdpError {
    #[error("couldn't find the host")]
    Dns,
    #[error("connection refused")]
    Refused,
    #[error("timed out")]
    Timeout,
    #[error("network unreachable")]
    Unreachable,
    #[error("connection lost")]
    Lost,
    /// The server refused the sign-in, with a message for the user when the
    /// reason is known.
    #[error("sign-in failed")]
    AuthFailed(Option<String>),
    /// Something this client or the server doesn't support; the text is for the user.
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("RDP protocol error: {0}")]
    Protocol(String),
}

impl From<io::Error> for RdpError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::ConnectionRefused => RdpError::Refused,
            io::ErrorKind::TimedOut => RdpError::Timeout,
            io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable => {
                RdpError::Unreachable
            }
            _ => RdpError::Lost,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_errors_are_classified() {
        let cases = [
            (io::ErrorKind::ConnectionRefused, RdpError::Refused),
            (io::ErrorKind::TimedOut, RdpError::Timeout),
            (io::ErrorKind::NetworkUnreachable, RdpError::Unreachable),
            (io::ErrorKind::HostUnreachable, RdpError::Unreachable),
            (io::ErrorKind::UnexpectedEof, RdpError::Lost),
            (io::ErrorKind::ConnectionReset, RdpError::Lost),
        ];
        for (kind, expected) in cases {
            assert_eq!(RdpError::from(io::Error::from(kind)), expected, "{kind:?}");
        }
    }
}
```

Create `crates/proto-rdp/src/cert.rs`:

```rust
//! What the user is shown about a server's TLS certificate, and the public key
//! CredSSP binds to.

use std::net::IpAddr;
use std::sync::Arc;

use sha2::{Digest, Sha256};
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{CertificateError, Error as TlsError};
use x509_cert::der::asn1::{Ia5StringRef, PrintableStringRef, Utf8StringRef};
use x509_cert::der::Decode;
use x509_cert::ext::pkix::name::GeneralName;
use x509_cert::ext::pkix::SubjectAltName;
use x509_cert::Certificate;

use crate::error::RdpError;

/// The common-name attribute (2.5.4.3).
const OID_COMMON_NAME: &str = "2.5.4.3";
/// The subject-alternative-name extension (2.5.29.17).
const OID_SUBJECT_ALT_NAME: &str = "2.5.29.17";

/// A server certificate, as the trust prompt shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertInfo {
    /// SHA-256 of the DER, as uppercase hex pairs joined by colons.
    pub sha256: String,
    pub subject: String,
    pub issuer: String,
    /// Unix milliseconds.
    pub not_before_ms: i64,
    pub not_after_ms: i64,
    /// The chain ends at a root this device trusts (whatever the name).
    pub trusted_by_system: bool,
    /// The certificate names the host Halo connected to.
    pub name_matches: bool,
    /// The subject public key's bits, which CredSSP binds to.
    pub public_key: Vec<u8>,
}

impl CertInfo {
    /// Reads `der` for a connection to `host`. `trusted_by_system` starts false;
    /// see [`system_trust`].
    pub fn parse(der: &[u8], host: &str) -> Result<Self, RdpError> {
        let cert = Certificate::from_der(der)
            .map_err(|e| RdpError::Protocol(format!("server certificate: {e}")))?;
        let tbs = &cert.tbs_certificate;
        let (dns, ips) = alt_names(&cert);
        let name_matches = if dns.is_empty() && ips.is_empty() {
            common_name(&cert).is_some_and(|cn| name_matches(&cn, host))
        } else {
            match host.trim_matches(['[', ']']).parse::<IpAddr>() {
                Ok(ip) => ips.contains(&ip),
                Err(_) => dns.iter().any(|d| name_matches(d, host)),
            }
        };
        Ok(Self {
            sha256: fingerprint(der),
            subject: tbs.subject.to_string(),
            issuer: tbs.issuer.to_string(),
            not_before_ms: unix_ms(tbs.validity.not_before.to_unix_duration()),
            not_after_ms: unix_ms(tbs.validity.not_after.to_unix_duration()),
            trusted_by_system: false,
            name_matches,
            public_key: tbs
                .subject_public_key_info
                .subject_public_key
                .raw_bytes()
                .to_vec(),
        })
    }
}

fn unix_ms(d: std::time::Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

/// SHA-256 of `der` as `AB:CD:…`.
pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn alt_names(cert: &Certificate) -> (Vec<String>, Vec<IpAddr>) {
    let mut dns = Vec::new();
    let mut ips = Vec::new();
    let exts = cert
        .tbs_certificate
        .extensions
        .as_deref()
        .unwrap_or_default();
    for ext in exts.iter() {
        if ext.extn_id.to_string() != OID_SUBJECT_ALT_NAME {
            continue;
        }
        let Ok(san) = SubjectAltName::from_der(ext.extn_value.as_bytes()) else {
            continue;
        };
        for name in san.0 {
            match name {
                GeneralName::DnsName(d) => dns.push(d.to_string()),
                GeneralName::IpAddress(o) => match o.as_bytes().len() {
                    4 => {
                        let b: [u8; 4] = o.as_bytes().try_into().unwrap_or_default();
                        ips.push(IpAddr::from(b));
                    }
                    16 => {
                        let b: [u8; 16] = o.as_bytes().try_into().unwrap_or_default();
                        ips.push(IpAddr::from(b));
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
    (dns, ips)
}

fn common_name(cert: &Certificate) -> Option<String> {
    for rdn in cert.tbs_certificate.subject.0.iter() {
        for atv in rdn.0.iter() {
            if atv.oid.to_string() != OID_COMMON_NAME {
                continue;
            }
            let v = &atv.value;
            if let Ok(s) = v.decode_as::<Utf8StringRef<'_>>() {
                return Some(s.as_str().to_owned());
            }
            if let Ok(s) = v.decode_as::<PrintableStringRef<'_>>() {
                return Some(s.as_str().to_owned());
            }
            if let Ok(s) = v.decode_as::<Ia5StringRef<'_>>() {
                return Some(s.as_str().to_owned());
            }
        }
    }
    None
}

/// Case-insensitive, with a leading `*.` matching exactly one label.
fn name_matches(pattern: &str, host: &str) -> bool {
    let pattern = pattern.trim_end_matches('.').to_ascii_lowercase();
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    match pattern.strip_prefix("*.") {
        Some(rest) => host
            .split_once('.')
            .is_some_and(|(first, tail)| !first.is_empty() && tail == rest),
        None => pattern == host,
    }
}

/// Whether the system's certificate authorities vouch for the chain. A name
/// mismatch still counts as trusted: the prompt shows the name separately.
/// Blocking (it may ask the OS): run it off the async runtime.
pub fn system_trust(
    leaf: &CertificateDer<'_>,
    intermediates: &[CertificateDer<'_>],
    host: &str,
    extra_roots: Vec<CertificateDer<'static>>,
) -> bool {
    use tokio_rustls::rustls::client::danger::ServerCertVerifier;
    let provider = Arc::new(ring::default_provider());
    let verifier = if extra_roots.is_empty() {
        rustls_platform_verifier::Verifier::new(provider)
    } else {
        rustls_platform_verifier::Verifier::new_with_extra_roots(extra_roots, provider)
    };
    let Ok(verifier) = verifier else {
        return false;
    };
    let name = server_name(host);
    match verifier.verify_server_cert(leaf, intermediates, &name, &[], UnixTime::now()) {
        Ok(_) => true,
        Err(TlsError::InvalidCertificate(
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
        )) => true,
        Err(_) => false,
    }
}

/// The name rustls checks and sends: the host itself, or a placeholder when
/// it isn't a valid DNS name or IP address.
pub(crate) fn server_name(host: &str) -> ServerName<'static> {
    let host = host.trim_matches(['[', ']']);
    ServerName::try_from(host.to_owned())
        .unwrap_or_else(|_| ServerName::try_from("rdp.invalid").expect("valid name"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, SanType};

    fn self_signed(sans: Vec<SanType>, cn: &str) -> Vec<u8> {
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.distinguished_name.push(DnType::CommonName, cn);
        params.subject_alt_names = sans;
        let key = KeyPair::generate().unwrap();
        params.self_signed(&key).unwrap().der().to_vec()
    }

    #[test]
    fn reads_names_validity_and_fingerprint() {
        let der = self_signed(
            vec![SanType::DnsName("pc01.home.arpa".try_into().unwrap())],
            "PC01",
        );
        let info = CertInfo::parse(&der, "PC01.home.arpa").unwrap();
        assert_eq!(info.sha256, fingerprint(&der));
        assert_eq!(info.sha256.len(), 32 * 3 - 1);
        assert!(info
            .sha256
            .chars()
            .all(|c| c == ':' || c.is_ascii_hexdigit()));
        assert_eq!(info.subject, "CN=PC01");
        assert_eq!(info.issuer, "CN=PC01");
        assert!(info.not_before_ms < info.not_after_ms);
        assert!(info.name_matches);
        assert!(!info.trusted_by_system);
        assert!(!info.public_key.is_empty());
        assert!(!CertInfo::parse(&der, "10.0.0.5").unwrap().name_matches);
    }

    #[test]
    fn matches_ip_addresses_and_falls_back_to_the_common_name() {
        let ip = self_signed(
            vec![SanType::IpAddress("10.0.0.5".parse().unwrap())],
            "PC01",
        );
        assert!(CertInfo::parse(&ip, "10.0.0.5").unwrap().name_matches);
        assert!(!CertInfo::parse(&ip, "pc01").unwrap().name_matches);
        // Windows' own certificate: no alternative names, CN = computer name.
        let windows = self_signed(Vec::new(), "PC01");
        assert!(CertInfo::parse(&windows, "pc01").unwrap().name_matches);
        assert!(
            !CertInfo::parse(&windows, "192.168.1.20")
                .unwrap()
                .name_matches
        );
    }

    #[test]
    fn wildcards_match_one_label() {
        assert!(name_matches("*.example.com", "pc01.example.com"));
        assert!(!name_matches("*.example.com", "a.b.example.com"));
        assert!(!name_matches("*.example.com", "example.com"));
        assert!(name_matches("PC01.", "pc01"));
    }

    #[test]
    fn garbage_is_a_protocol_error() {
        assert!(matches!(
            CertInfo::parse(b"not a certificate", "pc01"),
            Err(RdpError::Protocol(_))
        ));
    }

    #[test]
    fn system_trust_follows_the_roots_not_the_name() {
        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "Halo Test CA");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let leaf_key = KeyPair::generate().unwrap();
        let leaf_params = CertificateParams::new(vec!["pc01.test".to_owned()]).unwrap();
        let leaf = leaf_params.signed_by(&leaf_key, &ca, &ca_key).unwrap();
        let leaf = CertificateDer::from(leaf.der().to_vec());
        let root = CertificateDer::from(ca.der().to_vec());

        assert!(system_trust(&leaf, &[], "pc01.test", vec![root.clone()]));
        assert!(
            system_trust(&leaf, &[], "other.test", vec![root]),
            "a name mismatch is shown separately"
        );
        let own = CertificateDer::from(self_signed(Vec::new(), "PC01"));
        assert!(!system_trust(&own, &[], "pc01", Vec::new()));
    }
}
```

Create `crates/proto-rdp/src/tls.rs`:

```rust
//! The TLS upgrade. Unlike `ironrdp-tls`, the handshake signature is still
//! checked against the certificate's key; only the chain is left to the
//! user's trust decision, which runs after the handshake and before anything
//! is sent.

use std::sync::{Arc, Mutex};

use tokio::net::TcpStream;
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::crypto::{
    ring, verify_tls12_signature, verify_tls13_signature, CryptoProvider,
};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{
    ClientConfig, DigitallySignedStruct, Error as TlsError, SignatureScheme,
};
use tokio_rustls::TlsConnector;

use crate::cert::{server_name, system_trust, CertInfo};
use crate::error::RdpError;

pub type TlsStream = tokio_rustls::client::TlsStream<TcpStream>;

/// Accepts any chain, keeping what the server sent for the trust decision.
#[derive(Debug)]
struct Recorder {
    provider: Arc<CryptoProvider>,
    seen: Mutex<Option<(CertificateDer<'static>, Vec<CertificateDer<'static>>)>>,
}

impl ServerCertVerifier for Recorder {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let chain = intermediates
            .iter()
            .map(|c| c.clone().into_owned())
            .collect();
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((end_entity.clone().into_owned(), chain));
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Runs the TLS handshake over `tcp` and describes the server's certificate.
/// `extra_roots` is for tests only (a test CA the system doesn't know).
pub async fn upgrade(
    tcp: TcpStream,
    host: &str,
    extra_roots: Vec<CertificateDer<'static>>,
) -> Result<(TlsStream, CertInfo), RdpError> {
    // Always name the provider: test builds link aws-lc too, through the test server.
    let provider = Arc::new(ring::default_provider());
    let recorder = Arc::new(Recorder {
        provider: provider.clone(),
        seen: Mutex::new(None),
    });
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| RdpError::Protocol(format!("TLS setup: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(recorder.clone())
        .with_no_client_auth();
    // RDP's TLS carries CredSSP, which needs no ALPN and must never log keys.
    config.key_log = Arc::new(tokio_rustls::rustls::NoKeyLog);
    let tls = TlsConnector::from(Arc::new(config))
        .connect(server_name(host), tcp)
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::InvalidData => RdpError::Protocol(format!("TLS: {e}")),
            _ => RdpError::from(e),
        })?;
    let (leaf, chain) = recorder
        .seen
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .ok_or_else(|| RdpError::Protocol("TLS: no server certificate".into()))?;
    let mut info = CertInfo::parse(leaf.as_ref(), host)?;
    let host = host.to_owned();
    info.trusted_by_system =
        tokio::task::spawn_blocking(move || system_trust(&leaf, &chain, &host, extra_roots))
            .await
            .unwrap_or(false);
    Ok((tls, info))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{CertificateParams, DnType, KeyPair};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::rustls::pki_types::PrivateKeyDer;
    use tokio_rustls::rustls::ServerConfig;
    use tokio_rustls::TlsAcceptor;

    use crate::cert::fingerprint;

    #[tokio::test]
    async fn the_handshake_reports_the_servers_certificate() {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.distinguished_name.push(DnType::CommonName, "PC01");
        let cert = params.self_signed(&key).unwrap();
        let der = cert.der().to_vec();
        let server = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(der.clone())],
                PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
            )
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(server));
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut tls = acceptor.accept(tcp).await.unwrap();
            let mut b = [0u8; 4];
            tls.read_exact(&mut b).await.unwrap();
            tls.write_all(&b).await.unwrap();
        });

        let tcp = TcpStream::connect(addr).await.unwrap();
        let (mut tls, info) = upgrade(tcp, "pc01", Vec::new()).await.unwrap();
        assert_eq!(info.sha256, fingerprint(&der));
        assert!(info.name_matches);
        assert!(!info.trusted_by_system);
        tls.write_all(b"ping").await.unwrap();
        let mut b = [0u8; 4];
        tls.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"ping");
    }

    #[tokio::test]
    async fn a_hang_up_before_tls_is_a_lost_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            // Accept, then hang up before TLS.
            let _ = listener.accept().await.unwrap();
        });
        let tcp = TcpStream::connect(addr).await.unwrap();
        assert_eq!(
            upgrade(tcp, "pc01", Vec::new()).await.err(),
            Some(RdpError::Lost)
        );
    }
}
```

- [ ] **Step 2: Add it to the workspace.**

Apply:

```diff
diff --git a/Cargo.toml b/Cargo.toml
index 8ff7d32..018e5cf 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -7,6 +7,7 @@ members = [
     "crates/framebuffer",
     "crates/proto-ssh",
     "crates/proto-vnc",
+    "crates/proto-rdp",
     "crates/ssh-testserver",
     "crates/vnc-testserver",
     "crates/session",
@@ -26,6 +27,7 @@ halo-core-store = { path = "crates/core-store" }
 halo-framebuffer = { path = "crates/framebuffer" }
 halo-proto-ssh = { path = "crates/proto-ssh" }
 halo-proto-vnc = { path = "crates/proto-vnc" }
+halo-proto-rdp = { path = "crates/proto-rdp" }
 halo-ssh-testserver = { path = "crates/ssh-testserver" }
 halo-vnc-testserver = { path = "crates/vnc-testserver" }
 halo-session = { path = "crates/session" }
```

- [ ] **Step 3: Run its tests.**

Run: `cargo test -p halo-proto-rdp`
Expected: 8 tests pass, among them `system_trust_follows_the_roots_not_the_name` (a test CA through the platform verifier) and `the_handshake_reports_the_servers_certificate`.

- [ ] **Step 4: Run the gate.** All four commands in Global Constraints. Expected: clean, and `cargo test --workspace --locked` reports 348 tests passing in total (add up the `test result` lines).

- [ ] **Step 5: Commit.**

```bash
git add -A
git commit -m "feat(proto-rdp): TLS upgrade that records the certificate, and CertInfo"
```

---

### Task 3: `proto-rdp` — scancodes, Unicode text, the wheel, display limits and keyboard layouts

**Files:**
- Create: `crates/proto-rdp/src/input.rs`, `crates/proto-rdp/src/display.rs`, `crates/proto-rdp/src/layout.rs`
- Modify: `crates/proto-rdp/Cargo.toml`, `crates/proto-rdp/src/lib.rs`

**Interfaces:**
- **Produces:**
  - `input::Scancode { code, extended }`, `usage_to_scancode(usage) -> Option<Scancode>` (⌘ → Windows key; Pause → `None`), `key(code, down)`, `text_events(text)`, `locks_off()`, `Button`, `pointer_move(x, y)`, `button(button, down, x, y)`, `WheelAccumulator::add(dx, dy, x, y)`, `MAX_BATCH = 15`, and the re-export `input::FastPathInputEvent`.
  - `display::DisplayRequest { width, height, scale_percent }` and `DisplayRequest::fit(w, h, scale)`: sides 200–8192 with an even width, scale 100–500%.
  - `layout::layout_id(tag) -> u32` and `layout::US = 0x0409`.

- [ ] **Step 1: The modules.**

Create `crates/proto-rdp/src/input.rs`:

```rust
//! Keyboard and pointer input for RDP: USB HID usages → scancodes (set 1),
//! text → Unicode key events, mouse buttons and wheel → pointer events.

pub use ironrdp_pdu::input::fast_path::FastPathInputEvent;
use ironrdp_pdu::input::fast_path::{KeyboardFlags, SynchronizeFlags};
use ironrdp_pdu::input::mouse::PointerFlags;
use ironrdp_pdu::input::mouse_x::PointerXFlags;
use ironrdp_pdu::input::{MousePdu, MouseXPdu};

/// Fast-path input PDUs sent in one go never carry more than this many events
/// (spike 1: longer batches ended the session).
pub const MAX_BATCH: usize = 15;

/// A set-1 scancode; `extended` is the E0 prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scancode {
    pub code: u8,
    pub extended: bool,
}

const fn sc(code: u8) -> Option<Scancode> {
    Some(Scancode {
        code,
        extended: false,
    })
}

const fn ext(code: u8) -> Option<Scancode> {
    Some(Scancode {
        code,
        extended: true,
    })
}

pub const ENTER: Scancode = Scancode {
    code: 0x1c,
    extended: false,
};
pub const TAB: Scancode = Scancode {
    code: 0x0f,
    extended: false,
};
pub const BACKSPACE: Scancode = Scancode {
    code: 0x0e,
    extended: false,
};
pub const ESCAPE: Scancode = Scancode {
    code: 0x01,
    extended: false,
};
pub const DELETE: Scancode = Scancode {
    code: 0x53,
    extended: true,
};

/// Letters A–Z in HID order (usages 0x04–0x1d).
const LETTERS: [u8; 26] = [
    0x1e, 0x30, 0x2e, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18, 0x19,
    0x10, 0x13, 0x1f, 0x14, 0x16, 0x2f, 0x11, 0x2d, 0x15, 0x2c,
];

/// F13–F24 (usages 0x68–0x73).
const F13_F24: [u8; 12] = [
    0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x6b, 0x6c, 0x6d, 0x6e, 0x76,
];

/// Keypad 1–9 (usages 0x59–0x61).
const KEYPAD: [u8; 9] = [0x4f, 0x50, 0x51, 0x4b, 0x4c, 0x4d, 0x47, 0x48, 0x49];

/// The scancode for a USB HID keyboard usage (page 7). Accepts a bare usage
/// (`0x04` for A) or one with the page in the high half (`0x0007_0004`).
/// ⌘ (the GUI keys) is the Windows key. Pause has no single scancode and is
/// left out.
pub fn usage_to_scancode(usage: u32) -> Option<Scancode> {
    let page = usage >> 16;
    if page != 0 && page != 7 {
        return None;
    }
    let u = usage & 0xffff;
    match u {
        0x04..=0x1d => sc(LETTERS[(u - 0x04) as usize]),
        0x1e..=0x26 => sc(0x02 + (u - 0x1e) as u8), // 1–9
        0x27 => sc(0x0b),                           // 0
        0x28 => Some(ENTER),
        0x29 => Some(ESCAPE),
        0x2a => Some(BACKSPACE),
        0x2b => Some(TAB),
        0x2c => sc(0x39),                           // space
        0x2d => sc(0x0c),                           // -
        0x2e => sc(0x0d),                           // =
        0x2f => sc(0x1a),                           // [
        0x30 => sc(0x1b),                           // ]
        0x31 => sc(0x2b),                           // \
        0x32 => sc(0x2b),                           // non-US #
        0x33 => sc(0x27),                           // ;
        0x34 => sc(0x28),                           // '
        0x35 => sc(0x29),                           // `
        0x36 => sc(0x33),                           // ,
        0x37 => sc(0x34),                           // .
        0x38 => sc(0x35),                           // /
        0x39 => sc(0x3a),                           // Caps Lock
        0x3a..=0x43 => sc(0x3b + (u - 0x3a) as u8), // F1–F10
        0x44 => sc(0x57),                           // F11
        0x45 => sc(0x58),                           // F12
        0x46 => ext(0x37),                          // Print Screen
        0x47 => sc(0x46),                           // Scroll Lock
        0x49 => ext(0x52),                          // Insert
        0x4a => ext(0x47),                          // Home
        0x4b => ext(0x49),                          // Page Up
        0x4c => Some(DELETE),
        0x4d => ext(0x4f), // End
        0x4e => ext(0x51), // Page Down
        0x4f => ext(0x4d), // Right
        0x50 => ext(0x4b), // Left
        0x51 => ext(0x50), // Down
        0x52 => ext(0x48), // Up
        0x53 => sc(0x45),  // Num Lock
        0x54 => ext(0x35), // keypad /
        0x55 => sc(0x37),  // keypad *
        0x56 => sc(0x4a),  // keypad -
        0x57 => sc(0x4e),  // keypad +
        0x58 => ext(0x1c), // keypad Enter
        0x59..=0x61 => sc(KEYPAD[(u - 0x59) as usize]),
        0x62 => sc(0x52),  // keypad 0
        0x63 => sc(0x53),  // keypad .
        0x64 => sc(0x56),  // non-US backslash
        0x65 => ext(0x5d), // Menu (Application)
        0x67 => sc(0x59),  // keypad =
        0x68..=0x73 => sc(F13_F24[(u - 0x68) as usize]),
        0x87 => sc(0x73),  // International1 (Ro)
        0x88 => sc(0x70),  // International2 (Katakana/Hiragana)
        0x89 => sc(0x7d),  // International3 (Yen)
        0x8a => sc(0x79),  // International4 (Henkan)
        0x8b => sc(0x7b),  // International5 (Muhenkan)
        0xe0 => sc(0x1d),  // Left Ctrl
        0xe1 => sc(0x2a),  // Left Shift
        0xe2 => sc(0x38),  // Left Alt (⌥)
        0xe3 => ext(0x5b), // Left Windows (⌘)
        0xe4 => ext(0x1d), // Right Ctrl
        0xe5 => sc(0x36),  // Right Shift
        0xe6 => ext(0x38), // Right Alt
        0xe7 => ext(0x5c), // Right Windows
        _ => None,
    }
}

/// A key press or release.
pub fn key(code: Scancode, down: bool) -> FastPathInputEvent {
    let mut flags = KeyboardFlags::empty();
    if code.extended {
        flags |= KeyboardFlags::EXTENDED;
    }
    if !down {
        flags |= KeyboardFlags::RELEASE;
    }
    FastPathInputEvent::KeyboardEvent(flags, code.code)
}

/// The key that types a control character, when it has one: Enter, Tab,
/// Backspace, Escape and Delete. Other control characters have none.
fn control_key(c: char) -> Option<Scancode> {
    match c {
        '\n' | '\r' => Some(ENTER),
        '\t' => Some(TAB),
        '\u{8}' => Some(BACKSPACE),
        '\u{1b}' => Some(ESCAPE),
        '\u{7f}' => Some(DELETE),
        _ => None,
    }
}

/// The events that type `text`: Unicode key presses and releases, one per
/// UTF-16 unit, so the remote layout and Shift don't matter. Control
/// characters type their key, or are dropped when they have none.
pub fn text_events(text: &str) -> Vec<FastPathInputEvent> {
    let mut events = Vec::with_capacity(text.len() * 2);
    let mut units = [0u16; 2];
    for c in text.chars() {
        if c.is_control() {
            if let Some(code) = control_key(c) {
                events.push(key(code, true));
                events.push(key(code, false));
            }
            continue;
        }
        for &unit in c.encode_utf16(&mut units).iter() {
            events.push(FastPathInputEvent::UnicodeKeyboardEvent(
                KeyboardFlags::empty(),
                unit,
            ));
            events.push(FastPathInputEvent::UnicodeKeyboardEvent(
                KeyboardFlags::RELEASE,
                unit,
            ));
        }
    }
    events
}

/// Turns every lock key (Caps, Num, Scroll, Kana) off, as sent at connect.
pub fn locks_off() -> FastPathInputEvent {
    FastPathInputEvent::SyncEvent(SynchronizeFlags::empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

/// The pointer moved, in desktop pixels.
pub fn pointer_move(x: u16, y: u16) -> FastPathInputEvent {
    FastPathInputEvent::MouseEvent(MousePdu {
        flags: PointerFlags::MOVE,
        number_of_wheel_rotation_units: 0,
        x_position: x,
        y_position: y,
    })
}

/// A button went down or up at `(x, y)`.
pub fn button(button: Button, down: bool, x: u16, y: u16) -> FastPathInputEvent {
    let extended = match button {
        Button::Back => Some(PointerXFlags::BUTTON1),
        Button::Forward => Some(PointerXFlags::BUTTON2),
        _ => None,
    };
    if let Some(mut flags) = extended {
        if down {
            flags |= PointerXFlags::DOWN;
        }
        return FastPathInputEvent::MouseEventEx(MouseXPdu {
            flags,
            x_position: x,
            y_position: y,
        });
    }
    let mut flags = match button {
        Button::Left => PointerFlags::LEFT_BUTTON,
        Button::Right => PointerFlags::RIGHT_BUTTON,
        _ => PointerFlags::MIDDLE_BUTTON_OR_WHEEL,
    };
    if down {
        flags |= PointerFlags::DOWN;
    }
    FastPathInputEvent::MouseEvent(MousePdu {
        flags,
        number_of_wheel_rotation_units: 0,
        x_position: x,
        y_position: y,
    })
}

/// Wheel units per point of scroll travel: 10 points make one notch of 120,
/// matching VNC's 10 points per click, but sent in finer steps.
pub const WHEEL_UNITS_PER_POINT: f32 = 12.0;

/// The most scroll travel, in points per axis, one `add` call accepts.
pub const MAX_SCROLL_DELTA: f32 = 1000.0;

/// Turns scroll deltas (points; positive `dy` scrolls down, positive `dx`
/// scrolls right) into wheel events, carrying fractions of a unit forward.
#[derive(Debug, Default, Clone)]
pub struct WheelAccumulator {
    x: f32,
    y: f32,
}

impl WheelAccumulator {
    /// Non-finite deltas are ignored. Each event carries at most 255 units
    /// one way or 256 the other, as the PDU allows.
    pub fn add(&mut self, dx: f32, dy: f32, x: u16, y: u16) -> Vec<FastPathInputEvent> {
        let mut events = Vec::new();
        if !dx.is_finite() || !dy.is_finite() {
            return events;
        }
        // Scrolling down is a negative (towards the user) vertical rotation.
        self.y -= dy.clamp(-MAX_SCROLL_DELTA, MAX_SCROLL_DELTA) * WHEEL_UNITS_PER_POINT;
        self.x += dx.clamp(-MAX_SCROLL_DELTA, MAX_SCROLL_DELTA) * WHEEL_UNITS_PER_POINT;
        for (acc, axis) in [
            (&mut self.y, PointerFlags::VERTICAL_WHEEL),
            (&mut self.x, PointerFlags::HORIZONTAL_WHEEL),
        ] {
            let mut whole = acc.trunc();
            *acc -= whole;
            while whole != 0.0 {
                let units = whole.clamp(-256.0, 255.0);
                whole -= units;
                // The PDU sets the sign bit itself.
                events.push(FastPathInputEvent::MouseEvent(MousePdu {
                    flags: axis,
                    number_of_wheel_rotation_units: units as i16,
                    x_position: x,
                    y_position: y,
                }));
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(usage: u32) -> (u8, bool) {
        let s = usage_to_scancode(usage).unwrap();
        (s.code, s.extended)
    }

    #[test]
    fn hid_usages_map_to_scancodes() {
        let cases = [
            (0x04, (0x1e, false)),        // A
            (0x1d, (0x2c, false)),        // Z
            (0x1e, (0x02, false)),        // 1
            (0x27, (0x0b, false)),        // 0
            (0x28, (0x1c, false)),        // Enter
            (0x3a, (0x3b, false)),        // F1
            (0x43, (0x44, false)),        // F10
            (0x44, (0x57, false)),        // F11
            (0x45, (0x58, false)),        // F12
            (0x68, (0x64, false)),        // F13
            (0x73, (0x76, false)),        // F24
            (0x4c, (0x53, true)),         // Delete
            (0x50, (0x4b, true)),         // Left
            (0x58, (0x1c, true)),         // keypad Enter
            (0x59, (0x4f, false)),        // keypad 1
            (0x61, (0x49, false)),        // keypad 9
            (0xe3, (0x5b, true)),         // ⌘ → Left Windows
            (0xe7, (0x5c, true)),         // Right ⌘ → Right Windows
            (0x0007_00e2, (0x38, false)), // ⌥ → Alt, with the page
            (0xe6, (0x38, true)),         // Right Alt
        ];
        for (usage, expected) in cases {
            assert_eq!(code(usage), expected, "{usage:#x}");
        }
        assert_eq!(usage_to_scancode(0x48), None, "Pause has no scancode");
        assert_eq!(usage_to_scancode(0x000c_00e9), None, "other pages");
    }

    #[test]
    fn keys_carry_extended_and_release_flags() {
        assert_eq!(
            key(DELETE, false),
            FastPathInputEvent::KeyboardEvent(
                KeyboardFlags::EXTENDED | KeyboardFlags::RELEASE,
                0x53
            )
        );
        assert_eq!(
            key(ENTER, true),
            FastPathInputEvent::KeyboardEvent(KeyboardFlags::empty(), 0x1c)
        );
    }

    #[test]
    fn text_becomes_unicode_keys() {
        use FastPathInputEvent::UnicodeKeyboardEvent as U;
        let down = KeyboardFlags::empty();
        let up = KeyboardFlags::RELEASE;
        assert_eq!(
            text_events("Hé"),
            vec![U(down, 0x48), U(up, 0x48), U(down, 0xe9), U(up, 0xe9)]
        );
        // Outside the BMP: two UTF-16 units, each pressed and released.
        assert_eq!(
            text_events("😀"),
            vec![
                U(down, 0xd83d),
                U(up, 0xd83d),
                U(down, 0xde00),
                U(up, 0xde00)
            ]
        );
    }

    #[test]
    fn control_characters_type_their_key_or_nothing() {
        assert_eq!(text_events("\n"), vec![key(ENTER, true), key(ENTER, false)]);
        assert_eq!(
            text_events("\u{1b}"),
            vec![key(ESCAPE, true), key(ESCAPE, false)]
        );
        assert_eq!(
            text_events("\u{7f}"),
            vec![key(DELETE, true), key(DELETE, false)]
        );
        assert!(text_events("\u{7}\u{0}").is_empty());
    }

    #[test]
    fn extra_buttons_use_the_extended_mouse_event() {
        assert_eq!(
            button(Button::Back, true, 5, 6),
            FastPathInputEvent::MouseEventEx(MouseXPdu {
                flags: PointerXFlags::BUTTON1 | PointerXFlags::DOWN,
                x_position: 5,
                y_position: 6,
            })
        );
        assert_eq!(
            button(Button::Right, false, 1, 2),
            FastPathInputEvent::MouseEvent(MousePdu {
                flags: PointerFlags::RIGHT_BUTTON,
                number_of_wheel_rotation_units: 0,
                x_position: 1,
                y_position: 2,
            })
        );
    }

    fn units(events: &[FastPathInputEvent]) -> Vec<(bool, i16)> {
        events
            .iter()
            .map(|e| match e {
                FastPathInputEvent::MouseEvent(m) => (
                    m.flags.contains(PointerFlags::VERTICAL_WHEEL),
                    m.number_of_wheel_rotation_units,
                ),
                other => panic!("not a wheel event: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn scrolling_accumulates_wheel_units() {
        let mut w = WheelAccumulator::default();
        // 10 points down is one notch of 120, towards the user.
        assert_eq!(units(&w.add(0.0, 10.0, 0, 0)), vec![(true, -120)]);
        // A fraction of a unit waits for the next call.
        assert!(w.add(0.0, 0.05, 0, 0).is_empty());
        assert_eq!(units(&w.add(0.0, 0.05, 0, 0)), vec![(true, -1)]);
        // Right is positive on the horizontal wheel.
        assert_eq!(units(&w.add(5.0, 0.0, 0, 0)), vec![(false, 60)]);
        // Big deltas split at the PDU's limit.
        let mut w = WheelAccumulator::default();
        assert_eq!(
            units(&w.add(0.0, -30.0, 0, 0)),
            vec![(true, 255), (true, 105)]
        );
        assert!(w.add(f32::NAN, 1.0, 0, 0).is_empty());
    }

    #[test]
    fn wheel_events_happen_at_the_pointer() {
        let e = WheelAccumulator::default().add(0.0, 1.0, 3, 4);
        let FastPathInputEvent::MouseEvent(m) = e[0] else {
            panic!("not a mouse event");
        };
        assert_eq!((m.x_position, m.y_position), (3, 4));
    }
}
```

Create `crates/proto-rdp/src/display.rs`:

```rust
//! The desktop sizes and scales RDP accepts (MS-RDPEDISP 2.2.2.2.1).

pub const MIN_SIDE: u32 = 200;
pub const MAX_SIDE: u32 = 8192;
pub const MIN_SCALE: u32 = 100;
pub const MAX_SCALE: u32 = 500;

/// Whether a desktop the server chose is too big to hold (spec §6: at most
/// 8192 pixels per side, Display Control's own limit).
pub fn too_big(width: u16, height: u16) -> bool {
    u32::from(width) > MAX_SIDE || u32::from(height) > MAX_SIDE || width == 0 || height == 0
}

/// A desktop size in pixels and Windows' scale in percent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayRequest {
    pub width: u32,
    pub height: u32,
    pub scale_percent: u32,
}

impl DisplayRequest {
    /// Clamps to what Display Control accepts: each side 200–8192, the width
    /// even (rounded down), and the scale 100–500%.
    pub fn fit(width: u32, height: u32, scale_percent: u32) -> Self {
        let width = width.clamp(MIN_SIDE, MAX_SIDE) & !1;
        Self {
            width,
            height: height.clamp(MIN_SIDE, MAX_SIDE),
            scale_percent: scale_percent.clamp(MIN_SCALE, MAX_SCALE),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktops_past_8192_or_empty_are_refused() {
        assert!(!too_big(8192, 8192));
        assert!(too_big(8193, 100));
        assert!(too_big(100, u16::MAX));
        assert!(too_big(0, 100));
    }

    #[test]
    fn sizes_and_scales_are_clamped() {
        assert_eq!(
            DisplayRequest::fit(1321, 2868, 300),
            DisplayRequest {
                width: 1320,
                height: 2868,
                scale_percent: 300
            }
        );
        assert_eq!(
            DisplayRequest::fit(10, 9000, 50),
            DisplayRequest {
                width: 200,
                height: 8192,
                scale_percent: 100
            }
        );
        assert_eq!(DisplayRequest::fit(9001, 300, 900).width, 8192);
        assert_eq!(DisplayRequest::fit(9001, 300, 900).scale_percent, 500);
    }
}
```

Create `crates/proto-rdp/src/layout.rs`:

```rust
//! Keyboard layouts: a BCP-47 language tag (what the app reports for the
//! hardware keyboard, or the connection's setting) → a Windows layout id.

/// US English, used when a tag isn't known.
pub const US: u32 = 0x0409;

const EXACT: &[(&str, u32)] = &[
    ("en-us", 0x0409),
    ("en-gb", 0x0809),
    ("en-ca", 0x1009),
    ("en-au", 0x0409),
    ("en-ie", 0x1809),
    ("de-de", 0x0407),
    ("de-ch", 0x0807),
    ("de-at", 0x0c07),
    ("fr-fr", 0x040c),
    ("fr-ca", 0x0c0c),
    ("fr-ch", 0x100c),
    ("fr-be", 0x080c),
    ("es-es", 0x040a),
    ("es-mx", 0x080a),
    ("it-it", 0x0410),
    ("nl-nl", 0x0413),
    ("nl-be", 0x0813),
    ("pt-br", 0x0416),
    ("pt-pt", 0x0816),
];

/// The language alone, when the region isn't listed.
const LANGUAGE: &[(&str, u32)] = &[
    ("en", 0x0409),
    ("de", 0x0407),
    ("fr", 0x040c),
    ("es", 0x040a),
    ("it", 0x0410),
    ("nl", 0x0413),
    ("pt", 0x0816),
    ("sv", 0x041d),
    ("nb", 0x0414),
    ("no", 0x0414),
    ("da", 0x0406),
    ("fi", 0x040b),
    ("is", 0x040f),
    ("pl", 0x0415),
    ("cs", 0x0405),
    ("sk", 0x041b),
    ("hu", 0x040e),
    ("tr", 0x041f),
    ("el", 0x0408),
    ("ru", 0x0419),
    ("uk", 0x0422),
    ("he", 0x040d),
    ("ar", 0x0401),
    ("ja", 0x0411),
    ("ko", 0x0412),
    ("zh", 0x0804),
];

/// The Windows keyboard layout for `tag` ("de-CH", "fr", "en_GB"…);
/// [`US`] when it isn't known.
pub fn layout_id(tag: &str) -> u32 {
    let tag = tag.trim().replace('_', "-").to_ascii_lowercase();
    if let Some((_, id)) = EXACT.iter().find(|(t, _)| *t == tag) {
        return *id;
    }
    let language = tag.split('-').next().unwrap_or_default();
    LANGUAGE
        .iter()
        .find(|(t, _)| *t == language)
        .map_or(US, |(_, id)| *id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_map_to_layouts() {
        assert_eq!(layout_id("en-US"), 0x0409);
        assert_eq!(layout_id("en_GB"), 0x0809);
        assert_eq!(layout_id("de-CH"), 0x0807);
        assert_eq!(layout_id("de"), 0x0407);
        assert_eq!(layout_id("sv-SE"), 0x041d);
        assert_eq!(layout_id("pt-BR"), 0x0416);
        assert_eq!(layout_id("ja-JP"), 0x0411);
        assert_eq!(layout_id("xx-YY"), US);
        assert_eq!(layout_id(""), US);
    }
}
```

- [ ] **Step 2: Wire them in.**

Apply:

```diff
diff --git a/crates/proto-rdp/Cargo.toml b/crates/proto-rdp/Cargo.toml
index cf5c7dc..7420803 100644
--- a/crates/proto-rdp/Cargo.toml
+++ b/crates/proto-rdp/Cargo.toml
@@ -14,6 +14,7 @@ sha2.workspace = true
 tokio-rustls = { version = "0.26", default-features = false, features = ["ring", "tls12", "logging"] }
 rustls-platform-verifier = "0.6"
 x509-cert = "0.2"
+ironrdp-pdu = "=0.10.0"
 
 [dev-dependencies]
 rcgen = { version = "0.13", default-features = false, features = ["ring", "pem"] }
diff --git a/crates/proto-rdp/src/lib.rs b/crates/proto-rdp/src/lib.rs
index a64ffbd..a664c1f 100644
--- a/crates/proto-rdp/src/lib.rs
+++ b/crates/proto-rdp/src/lib.rs
@@ -3,7 +3,10 @@
 #![forbid(unsafe_code)]
 
 pub mod cert;
+pub mod display;
 pub mod error;
+pub mod input;
+pub mod layout;
 pub mod tls;
 
 pub use cert::CertInfo;
```

- [ ] **Step 3: Run the tests.**

Run: `cargo test -p halo-proto-rdp`
Expected: 18 tests pass.

- [ ] **Step 4: Run the gate.** All four commands in Global Constraints. Expected: clean, and `cargo test --workspace --locked` reports 358 tests passing in total (add up the `test result` lines).

- [ ] **Step 5: Commit.**

```bash
git add -A
git commit -m "feat(proto-rdp): HID scancodes, Unicode text, wheel, display limits and keyboard layouts"
```

---

### Task 4: `rdp-testserver` and `test-rdpd`

**Files:**
- Create: `crates/rdp-testserver/Cargo.toml`, `crates/rdp-testserver/src/lib.rs`, `crates/rdp-testserver/src/bin/test-rdpd.rs`
- Modify: `Cargo.toml`

**Interfaces:**
- **Produces:**
  - `TestRdpServer::start(config)`, `start_on(addr, config)`, `port()`, `log() -> RdpLog`, `certificate() -> Vec<u8>` (DER), `rotate_certificate()`, `size()`, `drop_connections()`, `end_sessions(EndReason)` and `send_clipboard(text)`.
  - `TestRdpConfig { security: Security::{Nla, Tls}, codec: Codec::{Bitmap, RemoteFx}, width, height }`, defaulting to NLA, bitmaps, 1024×768.
  - `RdpLog { connections, initial_sizes, keys: Vec<(down, scancode, extended)>, unicode: Vec<(down, unit)>, syncs, pointer: Vec<Pointer>, clipboard, layouts: Vec<(w, h, Option<scale>)>, waves_sent }` and `RdpLog::report()`.
  - `USER = "halo"`, `PASSWORD = "halo-test"`, `pattern(w, h)` (BGRA: B = x, G = y, R = x ^ y, A = 255), `POINTER_SIZE`, `POINTER_HOTSPOT`, `SAMPLE_RATE`, `EndReason::{LogoffByUser, OtherConnection, IdleTimeout}`.
  - `test-rdpd [--port N] [--tls]` on 127.0.0.1:3390, with its log on the next port up.

The server is IronRDP's own (`ironrdp-server`), from the git commit that published the 2026-10-23 crates `proto-rdp` uses (see Deviations: crates.io's 0.13.0 is a release behind, and Cargo allows only one `picky` release candidate per workspace). It isn't `Send`, so it runs on its own thread with a single-threaded runtime and a `LocalSet`; tests control it through a channel. Three things it needs that aren't obvious:
- it honours the size the client asks for, as Windows does (`with_honor_client_desktop_size`);
- its TLS acceptor is built with ring by name, because IronRDP's `TlsIdentityCtx::make_acceptor` uses rustls's default provider, which panics when aws-lc is linked too;
- `RGBAPointer` bytes go on the wire as BGRA despite the type's name.

- [ ] **Step 1: The crate.**

Create `crates/rdp-testserver/Cargo.toml`:

```toml
[package]
name = "halo-rdp-testserver"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true
description = "In-process RDP server for Halo's tests, and the test-rdpd binary for UI tests. Never shipped."

[dependencies]
tokio.workspace = true
async-trait = "0.1"
bytes = "1"
# ironrdp-server isn't on crates.io for the 2026-10-23 IronRDP release that
# proto-rdp uses (crates.io's 0.13.0 is a release behind, and Cargo allows only
# one `picky` 7.0.0-rc per workspace), so these come from that release's commit.
ironrdp-server = { git = "https://github.com/Devolutions/IronRDP", rev = "e899a8261170063ef995e6d337ea873da2e449e2", default-features = false }
ironrdp-core = { git = "https://github.com/Devolutions/IronRDP", rev = "e899a8261170063ef995e6d337ea873da2e449e2" }
ironrdp-pdu = { git = "https://github.com/Devolutions/IronRDP", rev = "e899a8261170063ef995e6d337ea873da2e449e2" }
ironrdp-cliprdr = { git = "https://github.com/Devolutions/IronRDP", rev = "e899a8261170063ef995e6d337ea873da2e449e2" }
ironrdp-rdpsnd = { git = "https://github.com/Devolutions/IronRDP", rev = "e899a8261170063ef995e6d337ea873da2e449e2" }
ironrdp-displaycontrol = { git = "https://github.com/Devolutions/IronRDP", rev = "e899a8261170063ef995e6d337ea873da2e449e2" }
tokio-rustls = { version = "0.26", default-features = false, features = ["ring", "tls12"] }
rcgen = { version = "0.13", default-features = false, features = ["ring", "pem"] }

[[bin]]
name = "test-rdpd"
path = "src/bin/test-rdpd.rs"
```

Create `crates/rdp-testserver/src/lib.rs`:

```rust
//! A scriptable RDP server for tests, on IronRDP's server crate. TEST-ONLY:
//! a fixed user and password, a generated certificate and test pattern, and
//! nothing from a real screen.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::num::{NonZeroU16, NonZeroUsize};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};

use ironrdp_cliprdr::backend::{ClipboardMessage, CliprdrBackend, CliprdrBackendFactory};
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest,
    FileContentsResponse, FormatDataRequest, FormatDataResponse, LockDataId,
    OwnedFormatDataResponse,
};
use ironrdp_displaycontrol::pdu::DisplayControlMonitorLayout;
use ironrdp_pdu::input::fast_path::SynchronizeFlags;
use ironrdp_pdu::rdp::capability_sets::server_codecs_capabilities;
use ironrdp_pdu::rdp::client_info::Credentials;
use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode};
use ironrdp_rdpsnd::pdu::{AudioFormat, WaveFormat};
use ironrdp_rdpsnd::server::{
    NegotiatedFormat, RdpsndError, RdpsndServerHandler, RdpsndServerMessage,
};
use ironrdp_server::{
    BitmapUpdate, CliprdrServerFactory, DesktopSize, DisplayContext, DisplayUpdate, KeyboardEvent,
    MouseButton, MouseEvent, PixelFormat, RGBAPointer, RdpServer, RdpServerDisplay,
    RdpServerDisplayUpdates, RdpServerInputHandler, ServerEvent, ServerEventSender, ServerResult,
    SoundServerFactory,
};
use rcgen::{CertificateParams, DnType, KeyPair, SanType};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, LocalSet};
use tokio_rustls::rustls::crypto::ring;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;

pub const USER: &str = "halo";
pub const PASSWORD: &str = "halo-test";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Security {
    /// TLS, then CredSSP (NLA) with [`USER`] and [`PASSWORD`].
    Nla,
    /// TLS only; the credentials arrive in the Client Info PDU.
    Tls,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    /// Lossless bitmaps, so a frame's pixels can be compared exactly.
    Bitmap,
    /// RemoteFX, when the client offers it (lossy).
    RemoteFx,
}

#[derive(Debug, Clone)]
pub struct TestRdpConfig {
    pub security: Security,
    pub codec: Codec,
    /// The desktop size when a client asks for none it can have.
    pub width: u16,
    pub height: u16,
}

impl Default for TestRdpConfig {
    fn default() -> Self {
        Self {
            security: Security::Nla,
            codec: Codec::Bitmap,
            width: 1024,
            height: 768,
        }
    }
}

/// A pointer event as the server saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pointer {
    Move(u16, u16),
    Button {
        button: &'static str,
        down: bool,
        x: u16,
        y: u16,
    },
    Wheel {
        vertical: bool,
        units: i16,
    },
}

/// What clients sent, for assertions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RdpLog {
    pub connections: u32,
    /// The desktop size each connection asked for at the start.
    pub initial_sizes: Vec<(u16, u16)>,
    /// `(down, scancode, extended)`.
    pub keys: Vec<(bool, u8, bool)>,
    /// `(down, UTF-16 unit)`.
    pub unicode: Vec<(bool, u16)>,
    /// Lock-key states from Synchronize events.
    pub syncs: Vec<u8>,
    pub pointer: Vec<Pointer>,
    pub clipboard: Vec<String>,
    /// Display Control requests: width, height and the desktop scale.
    pub layouts: Vec<(u32, u32, Option<u32>)>,
    /// Audio wave blocks the server sent.
    pub waves_sent: u32,
}

impl RdpLog {
    /// What `test-rdpd` reports on its log port for UI tests, one line each:
    /// `key <1 down|0 up> <scancode hex> <1 extended|0>`, `uni <1|0> <unit hex>`,
    /// `ptr move <x> <y>`, `ptr <button> <1|0> <x> <y>`, `ptr wheel <v|h> <units>`,
    /// `cut <text>` (line breaks as `\n`), `size <w> <h> <scale or ->`.
    pub fn report(&self) -> String {
        let mut out = String::new();
        for (down, code, ext) in &self.keys {
            out.push_str(&format!(
                "key {} {code:x} {}\n",
                u8::from(*down),
                u8::from(*ext)
            ));
        }
        for (down, unit) in &self.unicode {
            out.push_str(&format!("uni {} {unit:x}\n", u8::from(*down)));
        }
        for p in &self.pointer {
            match p {
                Pointer::Move(x, y) => out.push_str(&format!("ptr move {x} {y}\n")),
                Pointer::Button { button, down, x, y } => {
                    out.push_str(&format!("ptr {button} {} {x} {y}\n", u8::from(*down)))
                }
                Pointer::Wheel { vertical, units } => out.push_str(&format!(
                    "ptr wheel {} {units}\n",
                    if *vertical { "v" } else { "h" }
                )),
            }
        }
        for text in &self.clipboard {
            out.push_str(&format!("cut {}\n", text.replace('\n', "\\n")));
        }
        for (w, h, scale) in &self.layouts {
            let scale = scale.map_or("-".to_owned(), |s| s.to_string());
            out.push_str(&format!("size {w} {h} {scale}\n"));
        }
        out
    }
}

/// The test pattern: B = x, G = y, R = x ^ y (low bytes), A = 255, as BGRA.
pub fn pattern(w: u16, h: u16) -> Vec<u8> {
    let mut px = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
    for y in 0..h {
        for x in 0..w {
            px.extend_from_slice(&[x as u8, y as u8, (x ^ y) as u8, 0xff]);
        }
    }
    px
}

/// The pointer the server shows: a 16×16 red square, hotspot at (2, 3).
pub const POINTER_SIZE: u16 = 16;
pub const POINTER_HOTSPOT: (u16, u16) = (2, 3);

/// Why the server ends a session, sent as a Set Error Info PDU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    LogoffByUser,
    OtherConnection,
    IdleTimeout,
}

struct Identity {
    der: Vec<u8>,
    key_der: Vec<u8>,
    public_key: Vec<u8>,
}

fn new_identity() -> Identity {
    let key = KeyPair::generate().expect("generate a key");
    let mut params = CertificateParams::new(Vec::<String>::new()).expect("certificate params");
    params
        .distinguished_name
        .push(DnType::CommonName, "test-rdpd");
    params.subject_alt_names = vec![
        SanType::DnsName("localhost".try_into().expect("a DNS name")),
        SanType::IpAddress([127, 0, 0, 1].into()),
    ];
    let cert = params.self_signed(&key).expect("self-sign");
    Identity {
        der: cert.der().to_vec(),
        key_der: key.serialize_der(),
        // What CredSSP binds to: the subject public key's bits.
        public_key: key.public_key_raw().to_vec(),
    }
}

/// One connection, on the server's own thread (IronRDP's server isn't `Send`).
struct Session {
    abort: AbortHandle,
    events: mpsc::UnboundedSender<ServerEvent>,
}

type Sessions = Rc<RefCell<Vec<Session>>>;

fn send_all(sessions: &Sessions, make: impl Fn() -> ServerEvent) {
    sessions
        .borrow_mut()
        .retain(|s| s.events.send(make()).is_ok());
}

/// What tests ask of the server's thread.
enum Control {
    Drop,
    End(EndReason),
    Clipboard,
    Stop,
}

struct Shared {
    config: TestRdpConfig,
    identity: Mutex<Identity>,
    log: Mutex<RdpLog>,
    size: Mutex<(u16, u16)>,
    updates: Mutex<Option<mpsc::UnboundedSender<DisplayUpdate>>>,
    /// Text the server offers on its clipboard.
    clipboard: Mutex<Option<String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    fn full_frame(&self) -> DisplayUpdate {
        let (w, h) = *lock(&self.size);
        DisplayUpdate::Bitmap(BitmapUpdate {
            x: 0,
            y: 0,
            width: NonZeroU16::new(w).expect("non-zero width"),
            height: NonZeroU16::new(h).expect("non-zero height"),
            format: PixelFormat::BgrA32,
            data: pattern(w, h).into(),
            stride: NonZeroUsize::new(usize::from(w) * 4).expect("non-zero stride"),
        })
    }
}

pub struct TestRdpServer {
    port: u16,
    shared: Arc<Shared>,
    control: mpsc::UnboundedSender<Control>,
}

impl Drop for TestRdpServer {
    fn drop(&mut self) {
        let _ = self.control.send(Control::Stop);
    }
}

impl TestRdpServer {
    /// Starts on 127.0.0.1 with any free port.
    pub async fn start(config: TestRdpConfig) -> TestRdpServer {
        Self::start_on("127.0.0.1:0", config)
            .await
            .expect("bind a test port")
    }

    pub async fn start_on(addr: &str, config: TestRdpConfig) -> std::io::Result<TestRdpServer> {
        let listener = std::net::TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let shared = Arc::new(Shared {
            size: Mutex::new((config.width, config.height)),
            config,
            identity: Mutex::new(new_identity()),
            log: Mutex::new(RdpLog::default()),
            updates: Mutex::new(None),
            clipboard: Mutex::new(None),
        });
        let (control, commands) = mpsc::unbounded_channel();
        let thread_shared = shared.clone();
        std::thread::Builder::new()
            .name("test-rdpd".into())
            .spawn(move || serve(listener, thread_shared, commands))?;
        Ok(TestRdpServer {
            port,
            shared,
            control,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn log(&self) -> RdpLog {
        lock(&self.shared.log).clone()
    }

    /// The certificate the next connection gets, as DER.
    pub fn certificate(&self) -> Vec<u8> {
        lock(&self.shared.identity).der.clone()
    }

    /// Gives later connections a new certificate and key.
    pub fn rotate_certificate(&self) {
        *lock(&self.shared.identity) = new_identity();
    }

    /// The desktop size now.
    pub fn size(&self) -> (u16, u16) {
        *lock(&self.shared.size)
    }

    /// Ends every connection without a word, like a network drop.
    pub fn drop_connections(&self) {
        let _ = self.control.send(Control::Drop);
    }

    /// Ends every session the way Windows does, with a reason.
    pub fn end_sessions(&self, reason: EndReason) {
        let _ = self.control.send(Control::End(reason));
    }

    /// Puts `text` on the server's clipboard and tells connected clients.
    pub fn send_clipboard(&self, text: &str) {
        *lock(&self.shared.clipboard) = Some(text.to_owned());
        let _ = self.control.send(Control::Clipboard);
    }
}

/// The server's thread: accepts connections and obeys `commands`.
fn serve(
    listener: std::net::TcpListener,
    shared: Arc<Shared>,
    mut commands: mpsc::UnboundedReceiver<Control>,
) {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    let local = LocalSet::new();
    let sessions: Sessions = Rc::new(RefCell::new(Vec::new()));
    local.block_on(&rt, async move {
        let Ok(listener) = TcpListener::from_std(listener) else {
            return;
        };
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let Ok((tcp, _)) = accepted else { continue };
                    let _ = tcp.set_nodelay(true);
                    let Some(mut server) = build_server(&shared) else { continue };
                    lock(&shared.log).connections += 1;
                    let events = server.event_sender().clone();
                    let task = tokio::task::spawn_local(async move {
                        let _ = server.run_connection(tcp).await;
                    });
                    sessions.borrow_mut().push(Session { abort: task.abort_handle(), events });
                }
                command = commands.recv() => match command {
                    Some(Control::Drop) => {
                        for s in sessions.borrow_mut().drain(..) {
                            s.abort.abort();
                        }
                    }
                    Some(Control::End(reason)) => {
                        let code = match reason {
                            EndReason::LogoffByUser => ProtocolIndependentCode::LogoffByUser,
                            EndReason::OtherConnection => {
                                ProtocolIndependentCode::DisconnectedByOtherconnection
                            }
                            EndReason::IdleTimeout => ProtocolIndependentCode::IdleTimeout,
                        };
                        send_all(&sessions, || {
                            ServerEvent::Disconnect(ErrorInfo::ProtocolIndependentCode(code))
                        });
                    }
                    Some(Control::Clipboard) => send_all(&sessions, || {
                        ServerEvent::Clipboard(ClipboardMessage::SendInitiateCopy(vec![
                            ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT),
                        ]))
                    }),
                    Some(Control::Stop) | None => {
                        for s in sessions.borrow_mut().drain(..) {
                            s.abort.abort();
                        }
                        return;
                    }
                },
            }
        }
    });
}

fn build_server(shared: &Arc<Shared>) -> Option<RdpServer> {
    let (certs, key, public_key) = {
        let id = lock(&shared.identity);
        (
            vec![CertificateDer::from(id.der.clone())],
            PrivateKeyDer::try_from(id.key_der.clone()).ok()?,
            id.public_key.clone(),
        )
    };
    // Name ring: the server crate also links aws-lc, so rustls can't pick a default.
    let tls = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .ok()?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .ok()?;
    let acceptor = TlsAcceptor::from(Arc::new(tls));
    let builder = RdpServer::builder().with_addr(([127, 0, 0, 1], 0));
    let builder = match shared.config.security {
        Security::Nla => builder.with_hybrid(acceptor, public_key),
        Security::Tls => builder.with_tls(acceptor),
    };
    let codecs = match shared.config.codec {
        Codec::Bitmap => server_codecs_capabilities(&["remotefx:off"]),
        Codec::RemoteFx => server_codecs_capabilities(&["remotefx:on"]),
    }
    .ok()?;
    let sender = Arc::new(Mutex::new(None));
    let mut server = builder
        .with_input_handler(Input(shared.clone()))
        .with_display_handler(Display(shared.clone()))
        .with_cliprdr_factory(Some(Box::new(Clipboard {
            shared: shared.clone(),
            sender: sender.clone(),
        })))
        .with_sound_factory(Some(Box::new(Sound {
            shared: shared.clone(),
            sender: Arc::new(Mutex::new(None)),
        })))
        .with_bitmap_codecs(codecs)
        // Like Windows: the desktop takes the size the client asks for.
        .with_honor_client_desktop_size(Some(DesktopSize {
            width: 8192,
            height: 8192,
        }))
        .build();
    server.set_credentials(Some(Credentials {
        username: USER.to_owned(),
        password: PASSWORD.to_owned(),
        domain: None,
    }));
    Some(server)
}

struct Input(Arc<Shared>);

impl RdpServerInputHandler for Input {
    fn keyboard(&mut self, event: KeyboardEvent) {
        let mut log = lock(&self.0.log);
        match event {
            KeyboardEvent::Pressed { code, extended } => log.keys.push((true, code, extended)),
            KeyboardEvent::Released { code, extended } => log.keys.push((false, code, extended)),
            KeyboardEvent::UnicodePressed(u) => log.unicode.push((true, u)),
            KeyboardEvent::UnicodeReleased(u) => log.unicode.push((false, u)),
            KeyboardEvent::Synchronize(flags) => log.syncs.push(SynchronizeFlags::bits(&flags)),
        }
    }

    fn mouse(&mut self, event: MouseEvent) {
        let p = match event {
            MouseEvent::Move { x, y } => Pointer::Move(x, y),
            MouseEvent::Button {
                x,
                y,
                button,
                pressed,
            } => Pointer::Button {
                button: match button {
                    MouseButton::Left => "left",
                    MouseButton::Right => "right",
                    MouseButton::Middle => "middle",
                    MouseButton::X1 => "back",
                    MouseButton::X2 => "forward",
                    _ => "other",
                },
                down: pressed,
                x,
                y,
            },
            MouseEvent::VerticalScroll { value } => Pointer::Wheel {
                vertical: true,
                units: value,
            },
            MouseEvent::HorizontalScroll { value } => Pointer::Wheel {
                vertical: false,
                units: value,
            },
            _ => return,
        };
        lock(&self.0.log).pointer.push(p);
    }
}

struct Display(Arc<Shared>);

struct Updates(mpsc::UnboundedReceiver<DisplayUpdate>);

#[async_trait::async_trait]
impl RdpServerDisplayUpdates for Updates {
    async fn next_update(&mut self) -> ServerResult<Option<DisplayUpdate>> {
        Ok(self.0.recv().await)
    }
}

#[async_trait::async_trait]
impl RdpServerDisplay for Display {
    async fn size(&mut self) -> DesktopSize {
        let (width, height) = *lock(&self.0.size);
        DesktopSize { width, height }
    }

    async fn request_initial_size(&mut self, client_size: DesktopSize) -> DesktopSize {
        lock(&self.0.log)
            .initial_sizes
            .push((client_size.width, client_size.height));
        if client_size.width > 0 && client_size.height > 0 {
            *lock(&self.0.size) = (client_size.width, client_size.height);
        }
        self.size().await
    }

    async fn updates(
        &mut self,
        _ctx: DisplayContext,
    ) -> ServerResult<Box<dyn RdpServerDisplayUpdates>> {
        let (tx, rx) = mpsc::unbounded_channel();
        let side = usize::from(POINTER_SIZE);
        let _ = tx.send(DisplayUpdate::RGBAPointer(RGBAPointer {
            cache_index: 0,
            width: POINTER_SIZE,
            height: POINTER_SIZE,
            hot_x: POINTER_HOTSPOT.0,
            hot_y: POINTER_HOTSPOT.1,
            // Despite the type's name, the bytes go on the wire as BGRA.
            data: [0x00, 0x00, 0xff, 0xff].repeat(side * side),
        }));
        let _ = tx.send(self.0.full_frame());
        *lock(&self.0.updates) = Some(tx);
        Ok(Box::new(Updates(rx)))
    }

    fn request_layout(&mut self, layout: DisplayControlMonitorLayout) {
        let Some(primary) = layout.monitors().iter().find(|m| m.is_primary()) else {
            return;
        };
        let (w, h) = primary.dimensions();
        lock(&self.0.log)
            .layouts
            .push((w, h, primary.desktop_scale_factor()));
        let (Ok(width), Ok(height)) = (u16::try_from(w), u16::try_from(h)) else {
            return;
        };
        *lock(&self.0.size) = (width, height);
        if let Some(tx) = lock(&self.0.updates).as_ref() {
            let _ = tx.send(DisplayUpdate::Resize(DesktopSize { width, height }));
            let _ = tx.send(self.0.full_frame());
        }
    }
}

type SenderSlot = Arc<Mutex<Option<mpsc::UnboundedSender<ServerEvent>>>>;

struct Clipboard {
    shared: Arc<Shared>,
    sender: SenderSlot,
}

impl ServerEventSender for Clipboard {
    fn set_sender(&mut self, sender: mpsc::UnboundedSender<ServerEvent>) {
        *lock(&self.sender) = Some(sender);
    }
}

impl CliprdrBackendFactory for Clipboard {
    fn build_cliprdr_backend(&self) -> Box<dyn CliprdrBackend> {
        Box::new(ClipBackend {
            shared: self.shared.clone(),
            sender: self.sender.clone(),
        })
    }
}

impl CliprdrServerFactory for Clipboard {}

#[derive(Debug)]
struct ClipBackend {
    shared: Arc<Shared>,
    sender: SenderSlot,
}

ironrdp_core::impl_as_any!(ClipBackend);

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Shared")
    }
}

impl ClipBackend {
    fn send(&self, message: ClipboardMessage) {
        if let Some(tx) = lock(&self.sender).as_ref() {
            let _ = tx.send(ServerEvent::Clipboard(message));
        }
    }
}

impl CliprdrBackend for ClipBackend {
    fn temporary_directory(&self) -> &str {
        ".cliprdr"
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::empty()
    }

    fn on_ready(&mut self) {
        if lock(&self.shared.clipboard).is_some() {
            self.send(ClipboardMessage::SendInitiateCopy(vec![
                ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT),
            ]));
        }
    }

    fn on_request_format_list(&mut self) {}

    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}

    fn on_remote_copy(&mut self, available_formats: &[ClipboardFormat]) {
        if available_formats
            .iter()
            .any(|f| f.id == ClipboardFormatId::CF_UNICODETEXT)
        {
            self.send(ClipboardMessage::SendInitiatePaste(
                ClipboardFormatId::CF_UNICODETEXT,
            ));
        }
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        let text = lock(&self.shared.clipboard).clone();
        let response = match text {
            Some(text) if request.format == ClipboardFormatId::CF_UNICODETEXT => {
                OwnedFormatDataResponse::new_unicode_string(&text)
            }
            _ => OwnedFormatDataResponse::new_error(),
        };
        self.send(ClipboardMessage::SendFormatData(response));
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        if response.is_error() {
            return;
        }
        if let Ok(text) = response.to_unicode_string() {
            lock(&self.shared.log).clipboard.push(text);
        }
    }

    fn on_file_contents_request(&mut self, _: FileContentsRequest) {}

    fn on_file_contents_response(&mut self, _: FileContentsResponse<'_>) {}

    fn on_lock(&mut self, _: LockDataId) {}

    fn on_unlock(&mut self, _: LockDataId) {}
}

struct Sound {
    shared: Arc<Shared>,
    sender: SenderSlot,
}

impl ServerEventSender for Sound {
    fn set_sender(&mut self, sender: mpsc::UnboundedSender<ServerEvent>) {
        *lock(&self.sender) = Some(sender);
    }
}

impl SoundServerFactory for Sound {
    fn build_backend(&self) -> Box<dyn RdpsndServerHandler> {
        Box::new(Tone {
            shared: self.shared.clone(),
            sender: self.sender.clone(),
            task: None,
        })
    }
}

/// 16-bit stereo PCM at 44.1 kHz, the only format the test server offers.
pub const SAMPLE_RATE: u32 = 44_100;

const PCM: [AudioFormat; 1] = [AudioFormat {
    format: WaveFormat::PCM,
    n_channels: 2,
    n_samples_per_sec: SAMPLE_RATE,
    n_avg_bytes_per_sec: SAMPLE_RATE * 4,
    n_block_align: 4,
    bits_per_sample: 16,
    data: None,
}];

/// A 440 Hz tone in 20 ms blocks.
#[derive(Debug)]
struct Tone {
    shared: Arc<Shared>,
    sender: SenderSlot,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl RdpsndServerHandler for Tone {
    fn get_formats(&self) -> &[AudioFormat] {
        &PCM
    }

    fn choose_format<'a>(
        &mut self,
        common: &'a [NegotiatedFormat],
    ) -> Option<&'a NegotiatedFormat> {
        common.first()
    }

    fn start(&mut self, _format: &NegotiatedFormat) -> Result<(), Box<dyn RdpsndError>> {
        let shared = self.shared.clone();
        let sender = self.sender.clone();
        self.task = Some(tokio::task::spawn_local(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_millis(20));
            let frames = SAMPLE_RATE / 50;
            let step = 2.0 * std::f32::consts::PI * 440.0 / SAMPLE_RATE as f32;
            let mut phase = 0.0f32;
            let mut ts = 0u32;
            loop {
                tick.tick().await;
                let mut data = Vec::with_capacity(frames as usize * 4);
                for _ in 0..frames {
                    let v = (phase.sin() * 8000.0) as i16;
                    phase = (phase + step) % (2.0 * std::f32::consts::PI);
                    data.extend_from_slice(&v.to_le_bytes());
                    data.extend_from_slice(&v.to_le_bytes());
                }
                let sent = lock(&sender).as_ref().is_some_and(|tx| {
                    tx.send(ServerEvent::Rdpsnd(RdpsndServerMessage::Wave(data, ts)))
                        .is_ok()
                });
                if sent {
                    lock(&shared.log).waves_sent += 1;
                }
                ts = ts.wrapping_add(20);
            }
        }));
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl Drop for Tone {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pattern_encodes_coordinates() {
        let px = pattern(300, 2);
        assert_eq!(px.len(), 300 * 2 * 4);
        let at = |x: usize, y: usize| &px[(y * 300 + x) * 4..][..4];
        assert_eq!(at(0, 0), [0, 0, 0, 0xff]);
        assert_eq!(at(5, 1), [5, 1, 4, 0xff]);
        assert_eq!(at(257, 1), [1, 1, 0, 0xff], "low bytes only");
    }

    #[test]
    fn the_report_has_one_line_per_event() {
        let log = RdpLog {
            keys: vec![(true, 0x1c, false), (false, 0x5b, true)],
            unicode: vec![(true, 0xe9)],
            pointer: vec![
                Pointer::Move(10, 20),
                Pointer::Button {
                    button: "left",
                    down: true,
                    x: 1,
                    y: 2,
                },
                Pointer::Wheel {
                    vertical: true,
                    units: -120,
                },
            ],
            clipboard: vec!["a\nb".into()],
            layouts: vec![(1280, 800, Some(200)), (800, 600, None)],
            ..RdpLog::default()
        };
        assert_eq!(
            log.report(),
            "key 1 1c 0\nkey 0 5b 1\nuni 1 e9\nptr move 10 20\nptr left 1 1 2\n\
             ptr wheel v -120\ncut a\\nb\nsize 1280 800 200\nsize 800 600 -\n"
        );
    }

    #[tokio::test]
    async fn the_server_listens_and_stops() {
        let server = TestRdpServer::start(TestRdpConfig::default()).await;
        let port = server.port();
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        assert!(!server.certificate().is_empty());
        drop(server);
    }
}
```

Create `crates/rdp-testserver/src/bin/test-rdpd.rs`:

```rust
//! TEST-ONLY RDP server for Halo's UI tests: `test-rdpd [--port N] [--tls]`
//! (default 3390, clear of a Windows machine's own 3389). Listens on
//! 127.0.0.1 only. Sign-in: user `halo`, password `halo-test`, with NLA
//! unless `--tls`. Shows a generated test pattern; logs nothing from any real
//! screen.
//!
//! The next port up (3391 by default) is the log port: each connection to it
//! gets the keys, pointer events, clipboard text and size requests clients
//! have sent so far (see `RdpLog::report`), then the server closes it.

use halo_rdp_testserver::{Security, TestRdpConfig, TestRdpServer};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() {
    let mut port: u16 = 3390;
    let mut config = TestRdpConfig::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                port = args
                    .next()
                    .and_then(|p| p.parse().ok())
                    .expect("--port needs a number");
            }
            "--tls" => config.security = Security::Tls,
            other => panic!("unknown argument {other}"),
        }
    }
    let server = Arc::new(
        TestRdpServer::start_on(&format!("127.0.0.1:{port}"), config)
            .await
            .expect("bind the test port"),
    );
    let log_port = server.port() + 1;
    let logs = TcpListener::bind(("127.0.0.1", log_port))
        .await
        .expect("bind the log port");
    println!(
        "test-rdpd listening on 127.0.0.1:{}, log on {log_port}",
        server.port()
    );
    while let Ok((mut stream, _)) = logs.accept().await {
        let report = server.log().report();
        tokio::spawn(async move {
            let _ = stream.write_all(report.as_bytes()).await;
            let _ = stream.shutdown().await;
        });
    }
}
```

- [ ] **Step 2: Add it to the workspace.**

Apply:

```diff
diff --git a/Cargo.toml b/Cargo.toml
index 018e5cf..2a210d7 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -10,6 +10,7 @@ members = [
     "crates/proto-rdp",
     "crates/ssh-testserver",
     "crates/vnc-testserver",
+    "crates/rdp-testserver",
     "crates/session",
     "crates/ffi",
 ]
@@ -30,6 +31,7 @@ halo-proto-vnc = { path = "crates/proto-vnc" }
 halo-proto-rdp = { path = "crates/proto-rdp" }
 halo-ssh-testserver = { path = "crates/ssh-testserver" }
 halo-vnc-testserver = { path = "crates/vnc-testserver" }
+halo-rdp-testserver = { path = "crates/rdp-testserver" }
 halo-session = { path = "crates/session" }
 uniffi = { version = "0.32", features = ["cli"] }
 serde = { version = "1", features = ["derive"] }
```

- [ ] **Step 3: Run its tests.**

Run: `cargo test -p halo-rdp-testserver`
Expected: 3 tests pass. The first build fetches IronRDP from GitHub and compiles aws-lc (a C compiler is enough; no CMake).

- [ ] **Step 4: Run the gate.** All four commands in Global Constraints. Expected: clean, and `cargo test --workspace --locked` reports 361 tests passing in total (add up the `test result` lines).

- [ ] **Step 5: Commit.**

```bash
git add -A
git commit -m "test(rdp): in-process RDP test server and test-rdpd"
```

---

### Task 5: `proto-rdp` — connecting and signing in

**Files:**
- Create: `crates/proto-rdp/src/connect.rs`, `crates/proto-rdp/tests/connect.rs`
- Modify: `crates/proto-rdp/Cargo.toml`, `crates/proto-rdp/src/lib.rs`

**Interfaces:**
- **Consumes:** Task 2's `tls::upgrade` and `CertInfo`, Task 3's `DisplayRequest` and `layout::US`, Task 4's test server.
- **Produces:**
  - `RdpCredential { username, domain, password }` with `RdpCredential::new(username, domain, password)` splitting `DOMAIN\user` (spec §4); `Debug` hides the password.
  - `Audio::{Local, Remote, Off}` and `ConnectParams { host, port, nla, desktop, color_depth, audio, clipboard, keyboard_layout, client_name, timeout, extra_roots }` with `ConnectParams::new(host, port)`.
  - `connect(&params) -> Result<Handshake, RdpError>`; `Handshake::certificate()`, `uses_nla()` and `sign_in(Option<&RdpCredential>) -> Result<Connected, RdpError>`; `Connected::desktop_size()`.
  - `connect::sign_in_message(ntstatus) -> Option<&str>` with the spec's five messages.

`connect` stops after TLS, so the caller can decide about the certificate before anything else is sent; `sign_in` then runs CredSSP through `ironrdp_tokio::connect_finalize` with a network client that refuses Kerberos. `Connected`'s fields are read by the session in Task 6; until then they carry an `allow(dead_code)`.

- [ ] **Step 1: Connecting.**

Create `crates/proto-rdp/src/connect.rs`:

```rust
//! Connecting: TCP, X.224 negotiation, our TLS upgrade (§4–§5 of the spec),
//! then, once the caller trusts the certificate, CredSSP and the rest of the
//! connection sequence.

use std::fmt;
use std::net::SocketAddr;
use std::time::Duration;

use ironrdp_connector::credssp::KerberosConfig;
use ironrdp_connector::sspi::credssp::NStatusCode;
use ironrdp_connector::sspi::generator::NetworkRequest;
use ironrdp_connector::{
    BitmapConfig, ClientConnector, ConnectionOutcome, ConnectionResult, ConnectorError,
    ConnectorErrorKind, Credentials, DesktopSize, ServerName,
};
use ironrdp_pdu::gcc::{ConnectionType, KeyboardType};
use ironrdp_pdu::nego::FailureCode;
use ironrdp_pdu::rdp::capability_sets::{
    client_codecs_capabilities, MajorPlatformType, RailSupportLevel,
};
use ironrdp_pdu::rdp::client_info::{CompressionType, PerformanceFlags};
use ironrdp_tokio::{NetworkClient, TokioFramed};
use socket2::{SockRef, TcpKeepalive};
use tokio::net::TcpStream;
use tokio::time::{timeout_at, Instant};
use tokio_rustls::rustls::pki_types::CertificateDer;
use zeroize::Zeroizing;

use crate::cert::CertInfo;
use crate::display::DisplayRequest;
use crate::error::RdpError;
use crate::tls::{upgrade, TlsStream};

/// A user name, domain and password for NLA or automatic sign-in.
#[derive(Clone)]
pub struct RdpCredential {
    pub username: String,
    pub domain: Option<String>,
    pub password: Zeroizing<String>,
}

impl fmt::Debug for RdpCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RdpCredential")
            .field("username", &self.username)
            .field("domain", &self.domain)
            .field("password", &"***")
            .finish()
    }
}

impl RdpCredential {
    /// Splits a vault user name into NTLM's user and domain (spec §4): a
    /// non-empty `domain` wins; otherwise `DOMAIN\user` splits at the first
    /// backslash, and `user@domain` stays whole with no domain.
    pub fn new(username: &str, domain: &str, password: Zeroizing<String>) -> Self {
        let domain = domain.trim();
        let (username, domain) = if !domain.is_empty() {
            (username.to_owned(), Some(domain.to_owned()))
        } else if let Some((d, u)) = username.split_once('\\') {
            (u.to_owned(), Some(d.to_owned()))
        } else {
            (username.to_owned(), None)
        };
        Self {
            username,
            domain,
            password,
        }
    }
}

/// Where sound plays (the `audio` setting).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audio {
    /// On this device, over the sound channel.
    Local,
    /// On the remote computer. IronRDP 0.11 can't set `INFO_REMOTECONSOLEAUDIO`,
    /// so this behaves as `Off` for now.
    Remote,
    Off,
}

/// Everything one connection attempt needs.
#[derive(Clone)]
pub struct ConnectParams {
    pub host: String,
    pub port: u16,
    /// Network Level Authentication (CredSSP). Off means TLS only.
    pub nla: bool,
    pub desktop: DisplayRequest,
    /// 16, 24 or 32. RemoteFX is offered only at 32.
    pub color_depth: u32,
    pub audio: Audio,
    pub clipboard: bool,
    /// A Windows keyboard layout id (see [`crate::layout`]).
    pub keyboard_layout: u32,
    /// Shown on the server as the client's computer name.
    pub client_name: String,
    /// Applies to the TCP and TLS steps, and again to signing in.
    pub timeout: Duration,
    /// Test-only roots for the "trusted by this device" check.
    pub extra_roots: Vec<CertificateDer<'static>>,
}

impl ConnectParams {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            nla: true,
            desktop: DisplayRequest::fit(1024, 768, 100),
            color_depth: 32,
            audio: Audio::Local,
            clipboard: true,
            keyboard_layout: crate::layout::US,
            client_name: "Halo".into(),
            timeout: Duration::from_secs(15),
            extra_roots: Vec::new(),
        }
    }
}

pub(crate) type Framed = TokioFramed<TlsStream>;

/// TLS is up and the server's certificate is known; nothing else has been
/// sent. The caller decides whether to trust [`Handshake::certificate`], then
/// signs in.
pub struct Handshake {
    framed: Framed,
    connector: ClientConnector,
    upgraded: ironrdp_tokio::Upgraded,
    certificate: CertInfo,
    params: ConnectParams,
}

/// Signed in: the session can start.
#[allow(dead_code)] // `framed` and `params` are read by the session (next task).
pub struct Connected {
    pub(crate) framed: Framed,
    pub(crate) result: ConnectionResult,
    pub(crate) params: ConnectParams,
}

impl Connected {
    /// The desktop size the server chose.
    pub fn desktop_size(&self) -> (u16, u16) {
        (
            self.result.desktop_size.width,
            self.result.desktop_size.height,
        )
    }
}

fn config(params: &ConnectParams) -> Result<ironrdp_connector::Config, RdpError> {
    let codecs: &[&str] = if params.color_depth == 32 {
        &["remotefx:on"]
    } else {
        &["remotefx:off"]
    };
    let codecs = client_codecs_capabilities(codecs).map_err(RdpError::Protocol)?;
    let size = |v: u32| u16::try_from(v).unwrap_or(u16::MAX);
    Ok(ironrdp_connector::Config {
        desktop_size: DesktopSize {
            width: size(params.desktop.width),
            height: size(params.desktop.height),
        },
        monitor_layout: None,
        desktop_scale_factor: params.desktop.scale_percent,
        enable_tls: true,
        enable_credssp: params.nla,
        enable_standard_rdp_security: false,
        credentials: Credentials::UsernamePassword {
            username: String::new(),
            password: String::new(),
        },
        domain: None,
        client_build: 0,
        client_name: params.client_name.clone(),
        keyboard_type: KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_functional_keys_count: 12,
        keyboard_layout: params.keyboard_layout,
        connection_type: ConnectionType::Lan,
        ime_file_name: String::new(),
        bitmap: Some(BitmapConfig {
            lossy_compression: true,
            color_depth: params.color_depth,
            codecs,
        }),
        dig_product_id: String::new(),
        client_dir: String::new(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        remote_application_mode: false,
        rail_support_level: RailSupportLevel::empty(),
        platform: if cfg!(target_os = "ios") {
            MajorPlatformType::IOS
        } else {
            MajorPlatformType::MACINTOSH
        },
        hardware_id: None,
        request_data: None,
        autologon: false,
        enable_audio_playback: params.audio == Audio::Local,
        enable_audio_capture: false,
        performance_flags: PerformanceFlags::default(),
        license_cache: None,
        timezone_info: Default::default(),
        compression_type: Some(CompressionType::K64),
        enable_server_pointer: true,
        pointer_software_rendering: false,
        multitransport_flags: None,
        support_dyn_vc_gfx_protocol: false,
    })
}

/// Opens TCP, negotiates security and upgrades to TLS. Nothing but the
/// negotiation request is sent before the caller has seen the certificate.
pub async fn connect(params: &ConnectParams) -> Result<Handshake, RdpError> {
    let deadline = Instant::now() + params.timeout;
    let addrs: Vec<SocketAddr> = match timeout_at(
        deadline,
        tokio::net::lookup_host((params.host.as_str(), params.port)),
    )
    .await
    {
        Err(_) => return Err(RdpError::Timeout),
        Ok(Err(_)) => return Err(RdpError::Dns),
        Ok(Ok(addrs)) => addrs.collect(),
    };
    if addrs.is_empty() {
        return Err(RdpError::Dns);
    }
    let mut last = RdpError::Unreachable;
    let mut tcp = None;
    for addr in addrs {
        match timeout_at(deadline, TcpStream::connect(addr)).await {
            Err(_) => return Err(RdpError::Timeout),
            Ok(Err(e)) => last = e.into(),
            Ok(Ok(s)) => {
                tcp = Some(s);
                break;
            }
        }
    }
    let tcp = tcp.ok_or(last)?;
    let _ = tcp.set_nodelay(true);
    // A dead peer shows up within about a minute even while nothing is sent.
    let keepalive = TcpKeepalive::new()
        .with_time(Duration::from_secs(30))
        .with_interval(Duration::from_secs(10))
        .with_retries(3);
    let _ = SockRef::from(&tcp).set_tcp_keepalive(&keepalive);
    let client_addr = tcp.local_addr()?;

    let mut connector = ClientConnector::new(config(params)?, client_addr);
    let mut framed = TokioFramed::new(tcp);
    let should_upgrade = timeout_at(
        deadline,
        ironrdp_tokio::connect_begin(&mut framed, &mut connector),
    )
    .await
    .map_err(|_| RdpError::Timeout)?
    .map_err(from_connector)?;
    let (tcp, leftover) = framed.into_inner();
    let (tls, certificate) = timeout_at(
        deadline,
        upgrade(tcp, &params.host, params.extra_roots.clone()),
    )
    .await
    .map_err(|_| RdpError::Timeout)??;
    let upgraded = ironrdp_tokio::mark_as_upgraded(should_upgrade, &mut connector);
    Ok(Handshake {
        framed: TokioFramed::new_with_leftover(tls, leftover),
        connector,
        upgraded,
        certificate,
        params: params.clone(),
    })
}

/// CredSSP only needs the network for Kerberos, which v1 doesn't do.
struct NoNetwork;

impl NetworkClient for NoNetwork {
    async fn send(
        &mut self,
        _request: &NetworkRequest,
    ) -> ironrdp_connector::ConnectorResult<Vec<u8>> {
        Err(ironrdp_connector::general_err!(
            "Kerberos sign-in isn't supported"
        ))
    }
}

impl Handshake {
    pub fn certificate(&self) -> &CertInfo {
        &self.certificate
    }

    /// Whether the server chose NLA, so signing in needs a credential first.
    pub fn uses_nla(&self) -> bool {
        self.connector.should_perform_credssp()
    }

    /// Signs in and finishes the connection sequence. With NLA a credential
    /// is required; without it, a credential is sent for automatic sign-in.
    pub async fn sign_in(
        mut self,
        credential: Option<&RdpCredential>,
    ) -> Result<Connected, RdpError> {
        if let Some(c) = credential {
            self.connector.config.credentials = Credentials::UsernamePassword {
                username: c.username.clone(),
                password: c.password.as_str().to_owned(),
            };
            self.connector.config.domain = c.domain.clone();
            self.connector.config.autologon = !self.uses_nla();
        } else if self.uses_nla() {
            return Err(RdpError::AuthFailed(None));
        }
        let public_key = self.certificate.public_key.clone();
        let deadline = Instant::now() + self.params.timeout;
        let outcome = timeout_at(
            deadline,
            ironrdp_tokio::connect_finalize(
                self.upgraded,
                self.connector,
                &mut self.framed,
                &mut NoNetwork,
                ServerName::new(self.params.host.clone()),
                public_key,
                None::<KerberosConfig>,
            ),
        )
        .await
        .map_err(|_| RdpError::Timeout)?
        .map_err(from_connector)?;
        match outcome {
            ConnectionOutcome::Connected(result) => Ok(Connected {
                framed: self.framed,
                result,
                params: self.params,
            }),
            ConnectionOutcome::Redirected(_) => Err(RdpError::Unsupported(
                "This computer redirects to another server, which Halo doesn't support yet.".into(),
            )),
        }
    }
}

/// What the user is told when Windows refuses a sign-in (spec §4).
pub fn sign_in_message(status: u32) -> Option<&'static str> {
    Some(match NStatusCode(status) {
        NStatusCode::LOGON_FAILURE => "The user name or password is incorrect.",
        NStatusCode::PASSWORD_EXPIRED | NStatusCode::PASSWORD_MUST_CHANGE => {
            "The password has expired."
        }
        NStatusCode::ACCOUNT_LOCKED_OUT => "The account is locked.",
        NStatusCode::ACCOUNT_DISABLED => "The account is disabled.",
        NStatusCode::LOGON_TYPE_NOT_GRANTED | NStatusCode::ACCOUNT_RESTRICTION => {
            "This account isn't allowed to sign in remotely."
        }
        _ => return None,
    })
}

fn negotiation_message(code: FailureCode) -> String {
    match code {
        FailureCode::HYBRID_REQUIRED_BY_SERVER => {
            "This computer requires Network Level Authentication. Turn on NLA for this connection."
                .into()
        }
        FailureCode::SSL_NOT_ALLOWED_BY_SERVER => {
            "This computer only offers RDP without TLS.".into()
        }
        other => format!("The computer refused the connection's security ({other})."),
    }
}

/// Finds an I/O error inside a connector error, if one caused it.
fn io_cause<'a>(e: &'a (dyn std::error::Error + 'static)) -> Option<&'a std::io::Error> {
    let mut source = Some(e);
    while let Some(err) = source {
        if let Some(io) = err.downcast_ref::<std::io::Error>() {
            return Some(io);
        }
        source = err.source();
    }
    None
}

pub(crate) fn from_connector(e: ConnectorError) -> RdpError {
    match e.kind() {
        ConnectorErrorKind::Credssp(sspi) => RdpError::AuthFailed(
            sspi.nstatus
                .and_then(|s| sign_in_message(s.0))
                .map(Into::into),
        ),
        ConnectorErrorKind::AccessDenied => RdpError::AuthFailed(None),
        ConnectorErrorKind::Negotiation(failure) => {
            RdpError::Unsupported(negotiation_message(failure.code()))
        }
        _ => match io_cause(&e) {
            Some(io) => RdpError::from(std::io::Error::from(io.kind())),
            None => RdpError::Protocol(e.to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_names_split_into_user_and_domain() {
        let pw = || Zeroizing::new("pw".to_owned());
        let c = RdpCredential::new("CORP\\alice", "", pw());
        assert_eq!(
            (c.username.as_str(), c.domain.as_deref()),
            ("alice", Some("CORP"))
        );
        let c = RdpCredential::new(".\\admin", "", pw());
        assert_eq!(
            (c.username.as_str(), c.domain.as_deref()),
            ("admin", Some("."))
        );
        let c = RdpCredential::new("alice@outlook.com", "", pw());
        assert_eq!(
            (c.username.as_str(), c.domain.as_deref()),
            ("alice@outlook.com", None)
        );
        let c = RdpCredential::new("alice", " CORP ", pw());
        assert_eq!(
            (c.username.as_str(), c.domain.as_deref()),
            ("alice", Some("CORP"))
        );
        assert!(!format!("{c:?}").contains("pw\""));
    }

    #[test]
    fn sign_in_failures_have_messages() {
        assert_eq!(
            sign_in_message(0xc000_006d),
            Some("The user name or password is incorrect.")
        );
        assert_eq!(
            sign_in_message(0xc000_0224),
            Some("The password has expired.")
        );
        assert_eq!(sign_in_message(0xc000_0234), Some("The account is locked."));
        assert_eq!(
            sign_in_message(0xc000_015b),
            Some("This account isn't allowed to sign in remotely.")
        );
        assert_eq!(sign_in_message(0x1234), None);
    }

    #[test]
    fn negotiation_failures_explain_themselves() {
        assert!(negotiation_message(FailureCode::HYBRID_REQUIRED_BY_SERVER).contains("Turn on NLA"));
        assert_eq!(
            negotiation_message(FailureCode::SSL_NOT_ALLOWED_BY_SERVER),
            "This computer only offers RDP without TLS."
        );
    }
}
```

- [ ] **Step 2: Its tests, against the test server.**

Create `crates/proto-rdp/tests/connect.rs`:

```rust
use halo_proto_rdp::cert::fingerprint;
use halo_proto_rdp::{connect, ConnectParams, RdpCredential, RdpError};
use halo_rdp_testserver::{Security, TestRdpConfig, TestRdpServer, PASSWORD, USER};
use zeroize::Zeroizing;

fn credential(password: &str) -> RdpCredential {
    RdpCredential::new(USER, "", Zeroizing::new(password.to_owned()))
}

fn params(server: &TestRdpServer) -> ConnectParams {
    ConnectParams::new("127.0.0.1", server.port())
}

#[tokio::test]
async fn nla_sign_in_reaches_the_desktop() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let hs = connect(&params(&server)).await.unwrap();
    assert_eq!(hs.certificate().sha256, fingerprint(&server.certificate()));
    assert!(
        hs.certificate().name_matches,
        "the test certificate names 127.0.0.1"
    );
    assert!(hs.uses_nla());
    let connected = hs.sign_in(Some(&credential(PASSWORD))).await.unwrap();
    assert_eq!(connected.desktop_size(), (1024, 768));
}

#[tokio::test]
async fn a_wrong_password_is_an_auth_failure() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let hs = connect(&params(&server)).await.unwrap();
    let err = hs.sign_in(Some(&credential("wrong"))).await.err().unwrap();
    assert_eq!(
        err,
        RdpError::AuthFailed(Some("The user name or password is incorrect.".into()))
    );
}

#[tokio::test]
async fn tls_only_signs_in_without_nla() {
    let server = TestRdpServer::start(TestRdpConfig {
        security: Security::Tls,
        ..TestRdpConfig::default()
    })
    .await;
    let mut p = params(&server);
    p.nla = false;
    let hs = connect(&p).await.unwrap();
    assert!(!hs.uses_nla());
    hs.sign_in(Some(&credential(PASSWORD))).await.unwrap();
}

#[tokio::test]
async fn a_rotated_certificate_has_a_new_fingerprint() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let first = connect(&params(&server))
        .await
        .unwrap()
        .certificate()
        .sha256
        .clone();
    server.rotate_certificate();
    let second = connect(&params(&server))
        .await
        .unwrap()
        .certificate()
        .sha256
        .clone();
    assert_ne!(first, second);
}

#[tokio::test]
async fn nothing_listening_is_refused() {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let err = connect(&ConnectParams::new("127.0.0.1", port)).await.err();
    assert_eq!(err, Some(RdpError::Refused));
}
```

- [ ] **Step 3: Wire it in.**

Apply:

```diff
diff --git a/crates/proto-rdp/Cargo.toml b/crates/proto-rdp/Cargo.toml
index 7420803..d588454 100644
--- a/crates/proto-rdp/Cargo.toml
+++ b/crates/proto-rdp/Cargo.toml
@@ -14,7 +14,11 @@ sha2.workspace = true
 tokio-rustls = { version = "0.26", default-features = false, features = ["ring", "tls12", "logging"] }
 rustls-platform-verifier = "0.6"
 x509-cert = "0.2"
+zeroize.workspace = true
+ironrdp-connector = "=0.11.0"
+ironrdp-tokio = "=0.11.0"
 ironrdp-pdu = "=0.10.0"
 
 [dev-dependencies]
+halo-rdp-testserver.workspace = true
 rcgen = { version = "0.13", default-features = false, features = ["ring", "pem"] }
diff --git a/crates/proto-rdp/src/lib.rs b/crates/proto-rdp/src/lib.rs
index a664c1f..2a607d6 100644
--- a/crates/proto-rdp/src/lib.rs
+++ b/crates/proto-rdp/src/lib.rs
@@ -3,6 +3,7 @@
 #![forbid(unsafe_code)]
 
 pub mod cert;
+pub mod connect;
 pub mod display;
 pub mod error;
 pub mod input;
@@ -10,4 +11,5 @@ pub mod layout;
 pub mod tls;
 
 pub use cert::CertInfo;
+pub use connect::{connect, Audio, ConnectParams, Connected, Handshake, RdpCredential};
 pub use error::RdpError;
```

- [ ] **Step 4: Run the tests.**

Run: `cargo test -p halo-proto-rdp`
Expected: 21 unit tests and the 5 in `tests/connect.rs` pass, including `a_wrong_password_is_an_auth_failure` with "The user name or password is incorrect." from the server's NTSTATUS.

- [ ] **Step 5: Run the gate.** All four commands in Global Constraints. Expected: clean, and `cargo test --workspace --locked` reports 369 tests passing in total (add up the `test result` lines).

- [ ] **Step 6: Commit.**

```bash
git add -A
git commit -m "feat(proto-rdp): connect, trust-before-sign-in, NLA and sign-in messages"
```

---

### Task 6: `proto-rdp` — the live session

**Files:**
- Create: `crates/proto-rdp/src/clipboard.rs`, `crates/proto-rdp/src/sound.rs`, `crates/proto-rdp/src/session.rs`, `crates/proto-rdp/tests/session.rs`
- Modify: `crates/framebuffer/src/framebuffer.rs`, `crates/proto-rdp/Cargo.toml`, `crates/proto-rdp/src/lib.rs`, `crates/proto-rdp/src/connect.rs`

**Interfaces:**
- **Consumes:** Task 5's `Connected`, Task 3's input functions, the `framebuffer` crate.
- **Produces:**
  - `PixelsMut::put_bgrx_from(rect, image, stride)` in `framebuffer`: copies a rectangle out of a whole strided image.
  - `Connected::start(fb) -> (RdpReader, RdpWriter)` (needs a Tokio runtime) and `Connected::audio() -> Option<Arc<AudioQueue>>`.
  - `RdpReader::next() -> RdpEvent` and `reconnect_cookie() -> Option<ReconnectCookie>`; `RdpEvent::{Resized, Cursor, Clipboard, ReconnectCookie, Ended(Option<String>), Lost(RdpError)}`.
  - `RdpWriter` (clonable): `input(Vec<FastPathInputEvent>)`, `clipboard(text)`, `resize(DisplayRequest)`, `close()`, all async.
  - `AudioQueue` (`push`, async `next`, `close`; holds at most `MAX_QUEUED_MS = 500`) and `AudioChunk { sample_rate, channels, pcm }`.
  - `ConnectParams.reconnect_cookie: Option<ReconnectCookie>`, and `connect` opening the Display Control, clipboard and sound channels as the parameters say.
  - `session::end_message(code)` and `session::default_arrow()`.

One `halo-rdp-session` thread per connection owns IronRDP's `ActiveStage` and its decoded image. A reader task feeds it frames and a writer task sends what it produces, through a 64-message queue (a frame is at most 64 KiB, so this bounds memory without VNC's byte budget). Changed rectangles are copied into the shared `Framebuffer`. A Deactivate All starts IronRDP's reactivation sequence on the same frames, then resizes the framebuffer. The clipboard backend only reports events; the thread acts on them after each frame.

- [ ] **Step 1: The modules and their tests.**

Create `crates/proto-rdp/src/clipboard.rs`:

```rust
//! The clipboard channel's backend: it only reports what happened; the
//! session thread acts on it (spec §6, "Clipboard").

use std::sync::mpsc::Sender;

use ironrdp_cliprdr::backend::CliprdrBackend;
use ironrdp_cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest,
    FileContentsResponse, FormatDataRequest, FormatDataResponse, LockDataId,
};

/// Clipboard text from the server over this many bytes is dropped.
pub const MAX_CLIPBOARD_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClipEvent {
    /// The server copied something that includes Unicode text.
    RemoteHasText,
    /// The server wants the text the client announced.
    TextRequested,
    /// The text the client asked for, if it was usable.
    Text(String),
}

#[derive(Debug)]
pub(crate) struct ClipBackend {
    pub(crate) events: Sender<ClipEvent>,
}

ironrdp_core::impl_as_any!(ClipBackend);

/// Decodes CF_UNICODETEXT (UTF-16LE, NUL-terminated), refusing text over
/// [`MAX_CLIPBOARD_BYTES`] once decoded.
pub(crate) fn decode_text(response: &FormatDataResponse<'_>) -> Option<String> {
    if response.is_error() || response.data().len() > MAX_CLIPBOARD_BYTES * 2 {
        return None;
    }
    let text = response.to_unicode_string().ok()?;
    (text.len() <= MAX_CLIPBOARD_BYTES).then_some(text)
}

impl CliprdrBackend for ClipBackend {
    fn temporary_directory(&self) -> &str {
        ""
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::empty()
    }

    fn on_ready(&mut self) {}

    fn on_request_format_list(&mut self) {}

    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}

    fn on_remote_copy(&mut self, available_formats: &[ClipboardFormat]) {
        if available_formats
            .iter()
            .any(|f| f.id == ClipboardFormatId::CF_UNICODETEXT)
        {
            let _ = self.events.send(ClipEvent::RemoteHasText);
        }
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        if request.format == ClipboardFormatId::CF_UNICODETEXT {
            let _ = self.events.send(ClipEvent::TextRequested);
        }
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        if let Some(text) = decode_text(&response) {
            let _ = self.events.send(ClipEvent::Text(text));
        }
    }

    fn on_file_contents_request(&mut self, _: FileContentsRequest) {}

    fn on_file_contents_response(&mut self, _: FileContentsResponse<'_>) {}

    fn on_lock(&mut self, _: LockDataId) {}

    fn on_unlock(&mut self, _: LockDataId) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_cliprdr::pdu::OwnedFormatDataResponse;

    #[test]
    fn unicode_text_decodes_and_errors_do_not() {
        let ok = OwnedFormatDataResponse::new_unicode_string("héllo 😀");
        assert_eq!(decode_text(&ok), Some("héllo 😀".into()));
        assert_eq!(decode_text(&OwnedFormatDataResponse::new_error()), None);
    }

    #[test]
    fn huge_text_is_dropped() {
        let big = "x".repeat(MAX_CLIPBOARD_BYTES + 1);
        assert_eq!(
            decode_text(&OwnedFormatDataResponse::new_unicode_string(&big)),
            None
        );
    }
}
```

Create `crates/proto-rdp/src/sound.rs`:

```rust
//! Sound from the server (spec §6, "Sound"): PCM blocks on a short queue the
//! app drains, dropping the oldest when it falls behind.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use ironrdp_rdpsnd::client::RdpsndClientHandler;
use ironrdp_rdpsnd::pdu::{AudioFormat, PitchPdu, VolumePdu, WaveFormat};
use tokio::sync::Notify;

/// How much sound waits for the app before the oldest is dropped.
pub const MAX_QUEUED_MS: u32 = 500;

/// One block of 16-bit interleaved PCM.
#[derive(Clone, PartialEq, Eq)]
pub struct AudioChunk {
    pub sample_rate: u32,
    pub channels: u16,
    pub pcm: Vec<u8>,
}

impl std::fmt::Debug for AudioChunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioChunk")
            .field("sample_rate", &self.sample_rate)
            .field("channels", &self.channels)
            .field("bytes", &self.pcm.len())
            .finish()
    }
}

impl AudioChunk {
    /// The block's length in milliseconds.
    pub fn millis(&self) -> u32 {
        let per_second = u64::from(self.sample_rate) * u64::from(self.channels) * 2;
        if per_second == 0 {
            return 0;
        }
        u32::try_from(self.pcm.len() as u64 * 1000 / per_second).unwrap_or(u32::MAX)
    }
}

/// Sound waiting for the app. Closing it ends [`AudioQueue::next`].
#[derive(Debug, Default)]
pub struct AudioQueue {
    chunks: Mutex<VecDeque<AudioChunk>>,
    ready: Notify,
    closed: AtomicBool,
}

impl AudioQueue {
    fn lock(&self) -> MutexGuard<'_, VecDeque<AudioChunk>> {
        self.chunks.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Adds a block, dropping the oldest while more than [`MAX_QUEUED_MS`] wait.
    pub fn push(&self, chunk: AudioChunk) {
        {
            let mut chunks = self.lock();
            chunks.push_back(chunk);
            while chunks.len() > 1
                && chunks.iter().map(AudioChunk::millis).sum::<u32>() > MAX_QUEUED_MS
            {
                chunks.pop_front();
            }
        }
        self.ready.notify_one();
    }

    /// The next block; `None` once the queue is closed and empty.
    pub async fn next(&self) -> Option<AudioChunk> {
        loop {
            let notified = self.ready.notified();
            if let Some(chunk) = self.lock().pop_front() {
                return Some(chunk);
            }
            if self.closed.load(Ordering::Acquire) {
                return None;
            }
            notified.await;
        }
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.ready.notify_waiters();
        self.ready.notify_one();
    }
}

const fn pcm(rate: u32) -> AudioFormat {
    AudioFormat {
        format: WaveFormat::PCM,
        n_channels: 2,
        n_samples_per_sec: rate,
        n_avg_bytes_per_sec: rate * 4,
        n_block_align: 4,
        bits_per_sample: 16,
        data: None,
    }
}

/// 16-bit stereo PCM, best first.
static FORMATS: [AudioFormat; 3] = [pcm(48_000), pcm(44_100), pcm(22_050)];

/// Hands the server's sound to the queue. Wave confirms are sent by IronRDP.
#[derive(Debug)]
pub(crate) struct Speaker {
    pub(crate) queue: Arc<AudioQueue>,
}

impl RdpsndClientHandler for Speaker {
    fn get_formats(&self) -> &[AudioFormat] {
        &FORMATS
    }

    fn wave(&mut self, format: &AudioFormat, _ts: u32, data: Cow<'_, [u8]>) {
        if format.format != WaveFormat::PCM || format.bits_per_sample != 16 {
            return;
        }
        self.queue.push(AudioChunk {
            sample_rate: format.n_samples_per_sec,
            channels: format.n_channels,
            pcm: data.into_owned(),
        });
    }

    fn set_volume(&mut self, _: VolumePdu) {}

    fn set_pitch(&mut self, _: PitchPdu) {}

    fn close(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(ms: u32) -> AudioChunk {
        AudioChunk {
            sample_rate: 48_000,
            channels: 2,
            pcm: vec![0; (48 * 4 * ms) as usize],
        }
    }

    #[test]
    fn chunks_know_their_length() {
        assert_eq!(chunk(20).millis(), 20);
        let empty = AudioChunk {
            sample_rate: 0,
            channels: 0,
            pcm: vec![1],
        };
        assert_eq!(empty.millis(), 0);
    }

    #[tokio::test]
    async fn the_queue_drops_the_oldest_past_its_limit() {
        let q = AudioQueue::default();
        for i in 0..30u8 {
            let mut c = chunk(20);
            c.pcm[0] = i;
            q.push(c);
        }
        // 30 blocks of 20 ms: only the newest 500 ms (25) remain.
        assert_eq!(q.next().await.unwrap().pcm[0], 5);
        q.close();
        let mut left = 1;
        while q.next().await.is_some() {
            left += 1;
        }
        assert_eq!(left, 25);
    }

    #[tokio::test]
    async fn a_waiting_reader_wakes_for_a_push_or_a_close() {
        let q = Arc::new(AudioQueue::default());
        let reader = tokio::spawn({
            let q = q.clone();
            async move { q.next().await }
        });
        tokio::task::yield_now().await;
        q.push(chunk(20));
        assert!(reader.await.unwrap().is_some());
        let reader = tokio::spawn({
            let q = q.clone();
            async move { q.next().await }
        });
        tokio::task::yield_now().await;
        q.close();
        assert!(reader.await.unwrap().is_none());
    }

    #[test]
    fn only_16_bit_pcm_is_queued() {
        let q = Arc::new(AudioQueue::default());
        let mut s = Speaker { queue: q.clone() };
        let mut odd = pcm(44_100);
        odd.format = WaveFormat::ADPCM;
        s.wave(&odd, 0, Cow::Borrowed(&[0; 8]));
        s.wave(&FORMATS[1], 0, Cow::Borrowed(&[0; 8]));
        let c = q.lock().pop_front().unwrap();
        assert_eq!((c.sample_rate, c.channels, c.pcm.len()), (44_100, 2, 8));
        assert!(q.lock().is_empty());
    }
}
```

Create `crates/proto-rdp/src/session.rs`:

```rust
//! The live session (spec §6): IronRDP's `ActiveStage` on a dedicated
//! `halo-rdp-session` thread, fed by a reader task, writing through a writer
//! task, and copying changed rectangles into the shared framebuffer.

use std::fmt;
use std::sync::mpsc as std_mpsc;
use std::sync::Arc;

use halo_framebuffer::{Framebuffer, Rect};
use ironrdp_cliprdr::pdu::{ClipboardFormat, ClipboardFormatId, OwnedFormatDataResponse};
use ironrdp_cliprdr::CliprdrClient;
use ironrdp_connector::connection_activation::{
    ConnectionActivationSequence, ConnectionActivationState,
};
use ironrdp_connector::Sequence as _;
use ironrdp_core::WriteBuf;
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_graphics::pointer::DecodedPointer;
use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode};
use ironrdp_pdu::rdp::session_info::ServerAutoReconnect;
use ironrdp_pdu::Action;
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{
    ActiveStage, ActiveStageBuilder, ActiveStageOutput, GracefulDisconnectReason,
};
use ironrdp_tokio::{split_tokio_framed, FramedWrite as _};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use crate::clipboard::ClipEvent;
use crate::connect::Connected;
use crate::display::DisplayRequest;
use crate::error::RdpError;
use crate::input::{FastPathInputEvent, MAX_BATCH};
use crate::sound::AudioQueue;

/// The biggest pointer shape shown; Windows sends up to 384×384 at high scales.
pub const MAX_CURSOR: u16 = 384;

/// The server's auto-reconnect cookie, kept for the next connection. Opaque
/// and secret: it stands in for a sign-in.
#[derive(Clone)]
pub struct ReconnectCookie(pub(crate) ServerAutoReconnect);

impl fmt::Debug for ReconnectCookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ReconnectCookie(***)")
    }
}

/// Something the session saw, besides pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RdpEvent {
    /// The desktop has a new size; the framebuffer has a new epoch.
    Resized {
        width: u32,
        height: u32,
    },
    /// A pointer shape as straight RGBA; empty to hide it.
    Cursor {
        width: u32,
        height: u32,
        hotspot_x: u32,
        hotspot_y: u32,
        rgba: Vec<u8>,
    },
    Clipboard(String),
    /// A new auto-reconnect cookie (compared by presence only).
    ReconnectCookie,
    /// Windows ended the session on purpose; don't reconnect. With a message
    /// for the user when the reason is known.
    Ended(Option<String>),
    /// The connection ended; no more events follow.
    Lost(RdpError),
}

/// What Windows' reason for ending a session means to the user (spec §7).
pub fn end_message(code: ProtocolIndependentCode) -> Option<&'static str> {
    use ProtocolIndependentCode as C;
    Some(match code {
        C::LogoffByUser => "You signed out of Windows.",
        C::DisconnectedByOtherconnection => "Someone else signed in to this computer.",
        C::IdleTimeout => "The session ended after being idle.",
        C::LogonTimeout => "The session ended because signing in took too long.",
        C::RpcInitiatedDisconnect | C::RpcInitiatedDisconnectByuser => {
            "An administrator disconnected the session."
        }
        C::RpcInitiatedLogoff => "An administrator signed you out.",
        C::ServerShutdown => "The computer is shutting down.",
        _ => return None,
    })
}

/// IronRDP hands over only `ErrorInfo::description()`, so the known codes
/// are matched by their description.
fn ending(reason: &GracefulDisconnectReason) -> Option<String> {
    use ProtocolIndependentCode as C;
    let GracefulDisconnectReason::Other(text) = reason else {
        return None;
    };
    [
        C::LogoffByUser,
        C::DisconnectedByOtherconnection,
        C::IdleTimeout,
        C::LogonTimeout,
        C::RpcInitiatedDisconnect,
        C::RpcInitiatedDisconnectByuser,
        C::RpcInitiatedLogoff,
        C::ServerShutdown,
    ]
    .into_iter()
    .find(|c| ErrorInfo::ProtocolIndependentCode(*c).description() == *text)
    .and_then(end_message)
    .map(Into::into)
}

/// A 12×19 arrow (outline black, fill white), for "the default pointer".
pub fn default_arrow() -> (u32, u32, Vec<u8>) {
    const ROWS: [&str; 19] = [
        "X           ",
        "XX          ",
        "X.X         ",
        "X..X        ",
        "X...X       ",
        "X....X      ",
        "X.....X     ",
        "X......X    ",
        "X.......X   ",
        "X........X  ",
        "X.........X ",
        "X......XXXXX",
        "X...X..X    ",
        "X..XX..X    ",
        "X.X  X..X   ",
        "XX   X..X   ",
        "X     X..X  ",
        "      X..X  ",
        "       XX   ",
    ];
    let mut rgba = Vec::with_capacity(12 * 19 * 4);
    for row in ROWS {
        for c in row.bytes() {
            rgba.extend_from_slice(match c {
                b'X' => &[0, 0, 0, 255],
                b'.' => &[255, 255, 255, 255],
                _ => &[0, 0, 0, 0],
            });
        }
    }
    (12, 19, rgba)
}

fn cursor_event(p: &DecodedPointer) -> Option<RdpEvent> {
    if p.width > MAX_CURSOR || p.height > MAX_CURSOR {
        return None;
    }
    let (w, h) = (u32::from(p.width), u32::from(p.height));
    if p.bitmap_data.len() != (w * h * 4) as usize {
        return None;
    }
    Some(RdpEvent::Cursor {
        width: w,
        height: h,
        hotspot_x: u32::from(p.hotspot_x).min(w.saturating_sub(1)),
        hotspot_y: u32::from(p.hotspot_y).min(h.saturating_sub(1)),
        rgba: p.bitmap_data.clone(),
    })
}

fn rect_of(r: &InclusiveRectangle) -> Rect {
    Rect::new(
        u32::from(r.left),
        u32::from(r.top),
        u32::from(r.right.saturating_sub(r.left)) + 1,
        u32::from(r.bottom.saturating_sub(r.top)) + 1,
    )
}

enum Msg {
    Frame(Action, Vec<u8>),
    ReadFailed(RdpError),
    Input(Vec<FastPathInputEvent>),
    Clipboard(String),
    Resize(DisplayRequest),
    Close,
}

/// Events from the session. Dropping it stops reading the connection.
pub struct RdpReader {
    events: mpsc::UnboundedReceiver<RdpEvent>,
    cookie: Arc<std::sync::Mutex<Option<ReconnectCookie>>>,
    reader: AbortHandle,
}

impl Drop for RdpReader {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl RdpReader {
    /// The next event; `Lost` forever once the session has ended.
    pub async fn next(&mut self) -> RdpEvent {
        self.events
            .recv()
            .await
            .unwrap_or(RdpEvent::Lost(RdpError::Lost))
    }

    /// The latest auto-reconnect cookie, if the server sent one.
    pub fn reconnect_cookie(&self) -> Option<ReconnectCookie> {
        self.cookie
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

/// Commands to the session. Cheap to clone.
#[derive(Clone)]
pub struct RdpWriter {
    inbox: mpsc::Sender<Msg>,
}

impl RdpWriter {
    /// Sends input, in fast-path batches of at most [`MAX_BATCH`] events.
    pub async fn input(&self, events: Vec<FastPathInputEvent>) {
        if !events.is_empty() {
            let _ = self.inbox.send(Msg::Input(events)).await;
        }
    }

    /// Offers `text` as the local clipboard.
    pub async fn clipboard(&self, text: String) {
        let _ = self.inbox.send(Msg::Clipboard(text)).await;
    }

    /// Asks for a new desktop size and scale, once Display Control is ready.
    pub async fn resize(&self, request: DisplayRequest) {
        let _ = self.inbox.send(Msg::Resize(request)).await;
    }

    /// Ends the session politely.
    pub async fn close(&self) {
        let _ = self.inbox.send(Msg::Close).await;
    }
}

impl Connected {
    /// The sound queue, when sound plays on this device.
    pub fn audio(&self) -> Option<Arc<AudioQueue>> {
        self.audio.clone()
    }

    /// Starts the session: decoding into `fb` (resized to the desktop first),
    /// with a reader task and a writer task on the current Tokio runtime.
    pub fn start(self, fb: Arc<Framebuffer>) -> (RdpReader, RdpWriter) {
        let Connected {
            framed,
            result,
            clip_events,
            audio,
            ..
        } = self;
        let (mut read, mut write) = split_tokio_framed(framed);
        let (inbox, mut messages) = mpsc::channel::<Msg>(64);
        let (out, mut outgoing) = mpsc::unbounded_channel::<Vec<u8>>();
        let (events, event_rx) = mpsc::unbounded_channel();
        let cookie = Arc::new(std::sync::Mutex::new(None));

        let frames = inbox.clone();
        let reader = tokio::spawn(async move {
            loop {
                match read.read_pdu().await {
                    Ok((action, frame)) => {
                        if frames
                            .send(Msg::Frame(action, frame.to_vec()))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(e) => {
                        let _ = frames.send(Msg::ReadFailed(RdpError::from(e))).await;
                        return;
                    }
                }
            }
        })
        .abort_handle();
        tokio::spawn(async move {
            while let Some(bytes) = outgoing.recv().await {
                if write.write_all(&bytes).await.is_err() {
                    return;
                }
            }
        });

        let (width, height) = (result.desktop_size.width, result.desktop_size.height);
        fb.resize(u32::from(width), u32::from(height));
        let _ = events.send(RdpEvent::Resized {
            width: u32::from(width),
            height: u32::from(height),
        });
        let stage = ActiveStageBuilder {
            static_channels: result.static_channels,
            user_channel_id: result.user_channel_id,
            io_channel_id: result.io_channel_id,
            message_channel_id: result.message_channel_id,
            share_id: result.share_id,
            compression_type: result.compression_type,
            enable_server_pointer: result.enable_server_pointer,
            pointer_software_rendering: result.pointer_software_rendering,
        }
        .build();
        let mut worker = Worker {
            stage,
            image: DecodedImage::new(PixelFormat::BgrA32, width, height),
            fb,
            activation: result.activation_factory,
            reactivating: None,
            pending_resize: None,
            local_text: None,
            clip_events,
            out,
            events: events.clone(),
            cookie: cookie.clone(),
            audio: audio.clone(),
        };
        worker.send(vec![crate::input::locks_off()]);
        let thread = std::thread::Builder::new()
            .name("halo-rdp-session".into())
            .spawn(move || {
                while let Some(msg) = messages.blocking_recv() {
                    if !worker.handle(msg) {
                        break;
                    }
                }
                if let Some(audio) = &worker.audio {
                    audio.close();
                }
            });
        if thread.is_err() {
            let _ = events.send(RdpEvent::Lost(RdpError::Protocol(
                "couldn't start the session thread".into(),
            )));
        }
        (
            RdpReader {
                events: event_rx,
                cookie,
                reader,
            },
            RdpWriter { inbox },
        )
    }
}

struct Worker {
    stage: ActiveStage,
    image: DecodedImage,
    fb: Arc<Framebuffer>,
    activation: ironrdp_connector::connection_activation::ConnectionActivationFactory,
    reactivating: Option<ConnectionActivationSequence>,
    pending_resize: Option<DisplayRequest>,
    /// The text last offered as the local clipboard.
    local_text: Option<String>,
    clip_events: Option<std_mpsc::Receiver<ClipEvent>>,
    out: mpsc::UnboundedSender<Vec<u8>>,
    events: mpsc::UnboundedSender<RdpEvent>,
    cookie: Arc<std::sync::Mutex<Option<ReconnectCookie>>>,
    audio: Option<Arc<AudioQueue>>,
}

impl Worker {
    /// Handles one message; `false` ends the session.
    fn handle(&mut self, msg: Msg) -> bool {
        let result = match msg {
            Msg::Frame(action, frame) => self.frame(action, &frame),
            Msg::ReadFailed(e) => Err(e),
            Msg::Input(events) => {
                self.send(events);
                Ok(true)
            }
            Msg::Clipboard(text) => {
                self.offer_text(text);
                Ok(true)
            }
            Msg::Resize(request) => {
                self.pending_resize = Some(request);
                self.try_resize();
                Ok(true)
            }
            Msg::Close => {
                if let Ok(outputs) = self.stage.graceful_shutdown() {
                    for o in outputs {
                        if let ActiveStageOutput::ResponseFrame(f) = o {
                            let _ = self.out.send(f);
                        }
                    }
                }
                Ok(false)
            }
        };
        match result {
            Ok(go_on) => go_on,
            Err(e) => {
                let _ = self.events.send(RdpEvent::Lost(e));
                false
            }
        }
    }

    fn emit(&self, event: RdpEvent) {
        let _ = self.events.send(event);
    }

    fn write(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            let _ = self.out.send(bytes);
        }
    }

    fn send(&mut self, events: Vec<FastPathInputEvent>) {
        if self.reactivating.is_some() {
            return;
        }
        for batch in events.chunks(MAX_BATCH) {
            if let Ok(outputs) = self.stage.process_fastpath_input(&mut self.image, batch) {
                for o in outputs {
                    if let ActiveStageOutput::ResponseFrame(f) = o {
                        self.write(f);
                    }
                }
            }
        }
    }

    fn frame(&mut self, action: Action, frame: &[u8]) -> Result<bool, RdpError> {
        if self.reactivating.is_some() {
            self.reactivate_step(frame)?;
            return Ok(true);
        }
        let outputs = self
            .stage
            .process(&mut self.image, action, frame, None)
            .map_err(|e| RdpError::Protocol(e.to_string()))?;
        for output in outputs {
            match output {
                ActiveStageOutput::ResponseFrame(f) => self.write(f),
                ActiveStageOutput::GraphicsUpdate(r) => {
                    let rect = rect_of(&r);
                    let stride = self.image.stride();
                    let data = self.image.data();
                    self.fb.write(|px| px.put_bgrx_from(rect, data, stride));
                }
                ActiveStageOutput::PointerDefault => {
                    let (width, height, rgba) = default_arrow();
                    self.emit(RdpEvent::Cursor {
                        width,
                        height,
                        hotspot_x: 0,
                        hotspot_y: 0,
                        rgba,
                    });
                }
                ActiveStageOutput::PointerHidden => self.emit(RdpEvent::Cursor {
                    width: 0,
                    height: 0,
                    hotspot_x: 0,
                    hotspot_y: 0,
                    rgba: Vec::new(),
                }),
                ActiveStageOutput::PointerBitmap(p) => {
                    if let Some(e) = cursor_event(&p) {
                        self.emit(e);
                    }
                }
                ActiveStageOutput::AutoReconnectCookie(c) => {
                    *self.cookie.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(ReconnectCookie(c));
                    self.emit(RdpEvent::ReconnectCookie);
                }
                ActiveStageOutput::Terminate(reason) => {
                    self.emit(RdpEvent::Ended(ending(&reason)));
                    return Ok(false);
                }
                ActiveStageOutput::DeactivateAll => {
                    self.reactivating = Some(self.activation.create());
                    self.drive_reactivation()?;
                    return Ok(true);
                }
                _ => {}
            }
        }
        self.clipboard_events();
        self.try_resize();
        Ok(true)
    }

    /// Feeds one frame to the reactivation sequence.
    fn reactivate_step(&mut self, frame: &[u8]) -> Result<(), RdpError> {
        let Some(seq) = self.reactivating.as_mut() else {
            return Ok(());
        };
        let mut buf = WriteBuf::new();
        let written = seq
            .step(frame, None, &mut buf)
            .map_err(|e| RdpError::Protocol(e.to_string()))?;
        if written.size().is_some() {
            self.write(buf.filled().to_vec());
        }
        self.drive_reactivation()
    }

    /// Runs the steps that need no input, and finishes once finalized.
    fn drive_reactivation(&mut self) -> Result<(), RdpError> {
        loop {
            let Some(seq) = self.reactivating.as_mut() else {
                return Ok(());
            };
            if let ConnectionActivationState::Finalized {
                desktop_size,
                share_id,
                enable_server_pointer,
                pointer_software_rendering,
                static_channel_chunk_size,
                ..
            } = seq.connection_activation_state()
            {
                let (io, user) = (seq.io_channel_id(), seq.user_channel_id());
                self.reactivating = None;
                if !self.stage.reactivate(
                    io,
                    user,
                    share_id,
                    enable_server_pointer,
                    pointer_software_rendering,
                    static_channel_chunk_size,
                ) {
                    return Err(RdpError::Protocol("bad channel chunk size".into()));
                }
                let (w, h) = (desktop_size.width, desktop_size.height);
                if crate::display::too_big(w, h) {
                    return Err(RdpError::Protocol("the desktop is too big".into()));
                }
                self.image = DecodedImage::new(PixelFormat::BgrA32, w, h);
                self.fb.resize(u32::from(w), u32::from(h));
                self.emit(RdpEvent::Resized {
                    width: u32::from(w),
                    height: u32::from(h),
                });
                return Ok(());
            }
            if seq.next_pdu_hint().is_some() {
                return Ok(());
            }
            let mut buf = WriteBuf::new();
            let written = seq
                .step_no_input(&mut buf)
                .map_err(|e| RdpError::Protocol(e.to_string()))?;
            if written.size().is_some() {
                self.write(buf.filled().to_vec());
            }
        }
    }

    fn try_resize(&mut self) {
        if self.reactivating.is_some() {
            return;
        }
        let Some(r) = self.pending_resize else {
            return;
        };
        if self.stage.display_control_ready() != Some(true) {
            return;
        }
        if let Some(Ok(bytes)) =
            self.stage
                .encode_resize(r.width, r.height, Some(r.scale_percent), None)
        {
            self.write(bytes);
            self.pending_resize = None;
        }
    }

    fn offer_text(&mut self, text: String) {
        self.local_text = Some(text);
        let Some(cliprdr) = self.stage.get_svc_processor_mut::<CliprdrClient>() else {
            return;
        };
        let formats = [ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)];
        if let Ok(messages) = cliprdr.initiate_copy(&formats) {
            if let Ok(bytes) = self.stage.process_svc_processor_messages(messages) {
                self.write(bytes);
            }
        }
    }

    fn clipboard_events(&mut self) {
        let Some(rx) = &self.clip_events else {
            return;
        };
        let pending: Vec<ClipEvent> = rx.try_iter().collect();
        for event in pending {
            match event {
                ClipEvent::RemoteHasText => {
                    let Some(cliprdr) = self.stage.get_svc_processor_mut::<CliprdrClient>() else {
                        continue;
                    };
                    if let Ok(messages) = cliprdr.initiate_paste(ClipboardFormatId::CF_UNICODETEXT)
                    {
                        if let Ok(bytes) = self.stage.process_svc_processor_messages(messages) {
                            self.write(bytes);
                        }
                    }
                }
                ClipEvent::TextRequested => {
                    let response = match &self.local_text {
                        Some(text) => OwnedFormatDataResponse::new_unicode_string(text),
                        None => OwnedFormatDataResponse::new_error(),
                    };
                    let Some(cliprdr) = self.stage.get_svc_processor_mut::<CliprdrClient>() else {
                        continue;
                    };
                    if let Ok(messages) = cliprdr.submit_format_data(response) {
                        if let Ok(bytes) = self.stage.process_svc_processor_messages(messages) {
                            self.write(bytes);
                        }
                    }
                }
                ClipEvent::Text(text) => self.emit(RdpEvent::Clipboard(text)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_endings_have_messages() {
        let reason = |c| {
            GracefulDisconnectReason::Other(ErrorInfo::ProtocolIndependentCode(c).description())
        };
        assert_eq!(
            ending(&reason(ProtocolIndependentCode::LogoffByUser)).as_deref(),
            Some("You signed out of Windows.")
        );
        assert_eq!(
            ending(&reason(
                ProtocolIndependentCode::DisconnectedByOtherconnection
            ))
            .as_deref(),
            Some("Someone else signed in to this computer.")
        );
        assert_eq!(ending(&reason(ProtocolIndependentCode::OutOfMemory)), None);
        assert_eq!(ending(&GracefulDisconnectReason::ServerInitiated), None);
    }

    #[test]
    fn the_default_arrow_is_well_formed() {
        let (w, h, rgba) = default_arrow();
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        assert_eq!(&rgba[..4], &[0, 0, 0, 255], "the tip is at the hotspot");
    }

    #[test]
    fn big_or_malformed_cursors_are_ignored() {
        let p = |w: u16, h: u16, len: usize| DecodedPointer {
            width: w,
            height: h,
            hotspot_x: 50,
            hotspot_y: 1,
            bitmap_data: vec![0; len],
        };
        assert!(cursor_event(&p(MAX_CURSOR + 1, 1, (MAX_CURSOR as usize + 1) * 4)).is_none());
        assert!(cursor_event(&p(2, 2, 3)).is_none());
        let Some(RdpEvent::Cursor { hotspot_x, .. }) = cursor_event(&p(4, 4, 64)) else {
            panic!("expected a cursor");
        };
        assert_eq!(hotspot_x, 3, "hotspots are clamped inside the shape");
    }

    #[test]
    fn inclusive_rectangles_become_rects() {
        let r = InclusiveRectangle {
            left: 10,
            top: 20,
            right: 19,
            bottom: 20,
        };
        assert_eq!(rect_of(&r), Rect::new(10, 20, 10, 1));
    }
}
```

Create `crates/proto-rdp/tests/session.rs`:

```rust
use std::sync::Arc;
use std::time::Duration;

use halo_framebuffer::Framebuffer;
use halo_proto_rdp::display::DisplayRequest;
use halo_proto_rdp::input::{key, text_events, usage_to_scancode, Button};
use halo_proto_rdp::{
    connect, ConnectParams, RdpCredential, RdpError, RdpEvent, RdpReader, RdpWriter,
};
use halo_rdp_testserver::{
    pattern, EndReason, Pointer, RdpLog, TestRdpConfig, TestRdpServer, PASSWORD, POINTER_SIZE, USER,
};
use zeroize::Zeroizing;

const WAIT: Duration = Duration::from_secs(10);

struct Session {
    server: TestRdpServer,
    fb: Arc<Framebuffer>,
    reader: RdpReader,
    writer: RdpWriter,
    audio: Option<Arc<halo_proto_rdp::AudioQueue>>,
}

async fn start(config: TestRdpConfig, tweak: impl FnOnce(&mut ConnectParams)) -> Session {
    let server = TestRdpServer::start(config).await;
    let mut params = ConnectParams::new("127.0.0.1", server.port());
    params.desktop = DisplayRequest::fit(640, 480, 100);
    tweak(&mut params);
    let credential = RdpCredential::new(USER, "", Zeroizing::new(PASSWORD.to_owned()));
    let connected = connect(&params)
        .await
        .unwrap()
        .sign_in(Some(&credential))
        .await
        .unwrap();
    let audio = connected.audio();
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (reader, writer) = connected.start(fb.clone());
    Session {
        server,
        fb,
        reader,
        writer,
        audio,
    }
}

/// The next event that `pick` accepts, skipping others.
async fn until<T>(reader: &mut RdpReader, mut pick: impl FnMut(RdpEvent) -> Option<T>) -> T {
    tokio::time::timeout(WAIT, async {
        loop {
            if let Some(v) = pick(reader.next().await) {
                return v;
            }
        }
    })
    .await
    .expect("timed out waiting for an event")
}

/// Waits until the server's log satisfies `ok`.
async fn log_until(server: &TestRdpServer, ok: impl Fn(&RdpLog) -> bool) -> RdpLog {
    tokio::time::timeout(WAIT, async {
        loop {
            let log = server.log();
            if ok(&log) {
                return log;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("timed out waiting for the server")
}

/// Waits until the framebuffer shows the test pattern at `w` × `h`.
async fn shows_pattern(fb: &Framebuffer, w: u32, h: u32) {
    let want = pattern(w as u16, h as u16);
    tokio::time::timeout(WAIT, async {
        loop {
            if fb.size() == (w, h) {
                let ok = fb.write(|px| {
                    (0..h).step_by(7).all(|y| {
                        (0..w).step_by(13).all(|x| {
                            let i = ((y * w + x) * 4) as usize;
                            px.pixel(x, y) == [want[i], want[i + 1], want[i + 2], 255]
                        })
                    })
                });
                if ok {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the pattern never showed");
}

#[tokio::test]
async fn the_first_frame_and_pointer_arrive() {
    let mut s = start(TestRdpConfig::default(), |_| {}).await;
    assert_eq!(
        until(&mut s.reader, |e| match e {
            RdpEvent::Resized { width, height } => Some((width, height)),
            _ => None,
        })
        .await,
        (640, 480)
    );
    shows_pattern(&s.fb, 640, 480).await;
    assert_eq!(
        s.server.log().initial_sizes,
        vec![(640, 480)],
        "the size asked for"
    );
    let (w, rgba) = until(&mut s.reader, |e| match e {
        RdpEvent::Cursor { width, rgba, .. } if width > 0 => Some((width, rgba)),
        _ => None,
    })
    .await;
    assert_eq!(w, u32::from(POINTER_SIZE));
    assert_eq!(&rgba[..4], &[0xff, 0, 0, 0xff], "red, as straight RGBA");
}

#[tokio::test]
async fn a_resize_reactivates_at_the_new_size_and_scale() {
    let mut s = start(TestRdpConfig::default(), |_| {}).await;
    shows_pattern(&s.fb, 640, 480).await;
    let epoch = s.fb.epoch();
    s.writer.resize(DisplayRequest::fit(801, 600, 200)).await;
    let log = log_until(&s.server, |l| !l.layouts.is_empty()).await;
    assert_eq!(log.layouts, vec![(800, 600, Some(200))]);
    until(&mut s.reader, |e| {
        (e == RdpEvent::Resized {
            width: 800,
            height: 600,
        })
        .then_some(())
    })
    .await;
    assert!(s.fb.epoch() > epoch);
    shows_pattern(&s.fb, 800, 600).await;
}

#[tokio::test]
async fn keys_text_and_pointer_reach_the_server() {
    let s = start(TestRdpConfig::default(), |_| {}).await;
    shows_pattern(&s.fb, 640, 480).await;
    let a = usage_to_scancode(0x04).unwrap();
    let win = usage_to_scancode(0xe3).unwrap();
    s.writer
        .input(vec![
            key(win, true),
            key(a, true),
            key(a, false),
            key(win, false),
        ])
        .await;
    s.writer.input(text_events("é")).await;
    s.writer
        .input(vec![
            halo_proto_rdp::input::pointer_move(10, 20),
            halo_proto_rdp::input::button(Button::Left, true, 10, 20),
            halo_proto_rdp::input::button(Button::Left, false, 10, 20),
        ])
        .await;
    let mut wheel = halo_proto_rdp::input::WheelAccumulator::default();
    s.writer.input(wheel.add(0.0, 10.0, 10, 20)).await;
    let log = log_until(&s.server, |l| {
        l.keys.len() >= 4 && l.unicode.len() >= 2 && l.pointer.len() >= 4
    })
    .await;
    assert_eq!(
        log.keys,
        vec![
            (true, 0x5b, true),
            (true, 0x1e, false),
            (false, 0x1e, false),
            (false, 0x5b, true)
        ]
    );
    assert_eq!(log.unicode, vec![(true, 0xe9), (false, 0xe9)]);
    assert_eq!(log.syncs, vec![0], "lock keys off at the start");
    assert_eq!(log.pointer[0], Pointer::Move(10, 20));
    assert!(log.pointer.contains(&Pointer::Button {
        button: "left",
        down: true,
        x: 10,
        y: 20
    }));
    assert!(log.pointer.contains(&Pointer::Wheel {
        vertical: true,
        units: -120
    }));
}

#[tokio::test]
async fn long_input_batches_are_split() {
    let s = start(TestRdpConfig::default(), |_| {}).await;
    shows_pattern(&s.fb, 640, 480).await;
    let text = "a".repeat(40);
    s.writer.input(text_events(&text)).await;
    let log = log_until(&s.server, |l| l.unicode.len() >= 80).await;
    assert_eq!(log.unicode.len(), 80);
}

#[tokio::test]
async fn the_clipboard_moves_both_ways() {
    let mut s = start(TestRdpConfig::default(), |_| {}).await;
    shows_pattern(&s.fb, 640, 480).await;
    s.writer.clipboard("from Halo ✓".into()).await;
    let log = log_until(&s.server, |l| !l.clipboard.is_empty()).await;
    assert_eq!(log.clipboard, vec!["from Halo ✓".to_owned()]);
    s.server.send_clipboard("from Windows ✓");
    let text = until(&mut s.reader, |e| match e {
        RdpEvent::Clipboard(t) => Some(t),
        _ => None,
    })
    .await;
    assert_eq!(text, "from Windows ✓");
}

#[tokio::test]
async fn sound_arrives_as_pcm() {
    let s = start(TestRdpConfig::default(), |_| {}).await;
    let audio = s.audio.clone().expect("sound plays here by default");
    let chunk = tokio::time::timeout(WAIT, audio.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!((chunk.sample_rate, chunk.channels), (44_100, 2));
    assert_eq!(chunk.millis(), 20);
}

#[tokio::test]
async fn no_sound_channel_when_audio_is_off() {
    let s = start(TestRdpConfig::default(), |p| {
        p.audio = halo_proto_rdp::Audio::Off
    })
    .await;
    assert!(s.audio.is_none());
    shows_pattern(&s.fb, 640, 480).await;
    assert_eq!(s.server.log().waves_sent, 0);
}

#[tokio::test]
async fn a_dropped_connection_is_lost() {
    let mut s = start(TestRdpConfig::default(), |_| {}).await;
    shows_pattern(&s.fb, 640, 480).await;
    s.server.drop_connections();
    let e = until(&mut s.reader, |e| match e {
        RdpEvent::Lost(e) => Some(e),
        _ => None,
    })
    .await;
    assert_eq!(e, RdpError::Lost);
}

#[tokio::test]
async fn windows_ending_the_session_says_why() {
    let mut s = start(TestRdpConfig::default(), |_| {}).await;
    shows_pattern(&s.fb, 640, 480).await;
    s.server.end_sessions(EndReason::OtherConnection);
    let why = until(&mut s.reader, |e| match e {
        RdpEvent::Ended(why) => Some(why),
        RdpEvent::Lost(e) => panic!("lost instead of ended: {e:?}"),
        _ => None,
    })
    .await;
    assert_eq!(
        why.as_deref(),
        Some("Someone else signed in to this computer.")
    );
}
```

- [ ] **Step 2: The framebuffer helper, the channels in `connect`, and wiring.**

Apply:

```diff
diff --git a/crates/framebuffer/src/framebuffer.rs b/crates/framebuffer/src/framebuffer.rs
index 83c6751..b8d59dc 100644
--- a/crates/framebuffer/src/framebuffer.rs
+++ b/crates/framebuffer/src/framebuffer.rs
@@ -110,6 +110,34 @@ impl PixelsMut<'_> {
         self.damage.push(clip);
     }
 
+    /// Copies `rect` from a BGRX image laid out like this frame (same
+    /// coordinates; rows `stride` bytes apart), forcing alpha opaque. Parts
+    /// outside either one are skipped.
+    pub fn put_bgrx_from(&mut self, rect: Rect, image: &[u8], stride: usize) {
+        let clip = rect.clipped(self.width, self.height);
+        if clip.is_empty() {
+            return;
+        }
+        let row_bytes = clip.w as usize * 4;
+        for row in clip.y..clip.bottom() {
+            let src_start = row as usize * stride + clip.x as usize * 4;
+            let Some(src_row) = image.get(src_start..src_start + row_bytes) else {
+                break;
+            };
+            let dst_start = row as usize * self.stride + clip.x as usize * 4;
+            let dst = &mut self.bytes[dst_start..dst_start + row_bytes];
+            for (d, s) in dst
+                .as_chunks_mut::<4>()
+                .0
+                .iter_mut()
+                .zip(src_row.as_chunks::<4>().0)
+            {
+                *d = [s[0], s[1], s[2], 255];
+            }
+        }
+        self.damage.push(clip);
+    }
+
     /// Fills `rect` with one BGRA colour.
     pub fn fill(&mut self, rect: Rect, bgra: [u8; 4]) {
         let clip = rect.clipped(self.width, self.height);
@@ -369,6 +397,36 @@ mod tests {
         });
     }
 
+    #[test]
+    fn put_bgrx_from_copies_a_rect_of_a_strided_image() {
+        let fb = Framebuffer::new(4, 3);
+        // A 4×3 image with 2 bytes of padding per row; pixel (x, y) = [x, y, 9, 0].
+        let stride = 4 * 4 + 2;
+        let mut image = vec![0u8; stride * 3];
+        for y in 0..3 {
+            for x in 0..4 {
+                image[y * stride + x * 4..][..4].copy_from_slice(&[x as u8, y as u8, 9, 0]);
+            }
+        }
+        let _ = fb.lock(32);
+        fb.unlock();
+        fb.write(|px| px.put_bgrx_from(Rect::new(1, 1, 2, 2), &image, stride));
+        let (_, damage) = fb.lock(32);
+        fb.unlock();
+        assert_eq!(damage, vec![Rect::new(1, 1, 2, 2)]);
+        fb.write(|px| {
+            assert_eq!(px.pixel(2, 2), [2, 2, 9, 255]);
+            assert_eq!(
+                px.pixel(0, 0),
+                [0, 0, 0, 255],
+                "outside the rect: still black"
+            );
+        });
+        // A rect past the image's end stops at its last full row.
+        fb.write(|px| px.put_bgrx_from(Rect::new(0, 0, 4, 3), &image[..stride * 2], stride));
+        fb.write(|px| assert_eq!(px.pixel(3, 2), [0, 0, 0, 255]));
+    }
+
     #[test]
     fn too_much_damage_collapses_to_a_bounding_box() {
         let fb = Framebuffer::new(1000, 1000);
diff --git a/crates/proto-rdp/Cargo.toml b/crates/proto-rdp/Cargo.toml
index d588454..81b7af2 100644
--- a/crates/proto-rdp/Cargo.toml
+++ b/crates/proto-rdp/Cargo.toml
@@ -6,6 +6,7 @@ rust-version.workspace = true
 publish.workspace = true
 
 [dependencies]
+halo-framebuffer.workspace = true
 tokio.workspace = true
 thiserror.workspace = true
 socket2.workspace = true
@@ -18,6 +19,13 @@ zeroize.workspace = true
 ironrdp-connector = "=0.11.0"
 ironrdp-tokio = "=0.11.0"
 ironrdp-pdu = "=0.10.0"
+ironrdp-core = "=0.3.0"
+ironrdp-session = "=0.12.0"
+ironrdp-graphics = "=0.10.0"
+ironrdp-dvc = "=0.9.0"
+ironrdp-displaycontrol = "=0.9.0"
+ironrdp-cliprdr = "=0.8.0"
+ironrdp-rdpsnd = "=0.10.0"
 
 [dev-dependencies]
 halo-rdp-testserver.workspace = true
diff --git a/crates/proto-rdp/src/connect.rs b/crates/proto-rdp/src/connect.rs
index 7950227..d35ea2d 100644
--- a/crates/proto-rdp/src/connect.rs
+++ b/crates/proto-rdp/src/connect.rs
@@ -4,8 +4,11 @@
 
 use std::fmt;
 use std::net::SocketAddr;
+use std::sync::mpsc as std_mpsc;
+use std::sync::Arc;
 use std::time::Duration;
 
+use ironrdp_cliprdr::CliprdrClient;
 use ironrdp_connector::credssp::KerberosConfig;
 use ironrdp_connector::sspi::credssp::NStatusCode;
 use ironrdp_connector::sspi::generator::NetworkRequest;
@@ -13,12 +16,15 @@ use ironrdp_connector::{
     BitmapConfig, ClientConnector, ConnectionOutcome, ConnectionResult, ConnectorError,
     ConnectorErrorKind, Credentials, DesktopSize, ServerName,
 };
+use ironrdp_displaycontrol::client::DisplayControlClient;
+use ironrdp_dvc::DrdynvcClient;
 use ironrdp_pdu::gcc::{ConnectionType, KeyboardType};
 use ironrdp_pdu::nego::FailureCode;
 use ironrdp_pdu::rdp::capability_sets::{
     client_codecs_capabilities, MajorPlatformType, RailSupportLevel,
 };
 use ironrdp_pdu::rdp::client_info::{CompressionType, PerformanceFlags};
+use ironrdp_rdpsnd::client::Rdpsnd;
 use ironrdp_tokio::{NetworkClient, TokioFramed};
 use socket2::{SockRef, TcpKeepalive};
 use tokio::net::TcpStream;
@@ -27,8 +33,11 @@ use tokio_rustls::rustls::pki_types::CertificateDer;
 use zeroize::Zeroizing;
 
 use crate::cert::CertInfo;
+use crate::clipboard::{ClipBackend, ClipEvent};
 use crate::display::DisplayRequest;
 use crate::error::RdpError;
+use crate::session::ReconnectCookie;
+use crate::sound::{AudioQueue, Speaker};
 use crate::tls::{upgrade, TlsStream};
 
 /// A user name, domain and password for NLA or automatic sign-in.
@@ -101,6 +110,8 @@ pub struct ConnectParams {
     pub timeout: Duration,
     /// Test-only roots for the "trusted by this device" check.
     pub extra_roots: Vec<CertificateDer<'static>>,
+    /// From the last connection to this server, so Windows resumes the session.
+    pub reconnect_cookie: Option<ReconnectCookie>,
 }
 
 impl ConnectParams {
@@ -117,6 +128,7 @@ impl ConnectParams {
             client_name: "Halo".into(),
             timeout: Duration::from_secs(15),
             extra_roots: Vec::new(),
+            reconnect_cookie: None,
         }
     }
 }
@@ -132,14 +144,16 @@ pub struct Handshake {
     upgraded: ironrdp_tokio::Upgraded,
     certificate: CertInfo,
     params: ConnectParams,
+    clip_events: Option<std_mpsc::Receiver<ClipEvent>>,
+    audio: Option<Arc<AudioQueue>>,
 }
 
 /// Signed in: the session can start.
-#[allow(dead_code)] // `framed` and `params` are read by the session (next task).
 pub struct Connected {
     pub(crate) framed: Framed,
     pub(crate) result: ConnectionResult,
-    pub(crate) params: ConnectParams,
+    pub(crate) clip_events: Option<std_mpsc::Receiver<ClipEvent>>,
+    pub(crate) audio: Option<Arc<AudioQueue>>,
 }
 
 impl Connected {
@@ -254,7 +268,28 @@ pub async fn connect(params: &ConnectParams) -> Result<Handshake, RdpError> {
     let _ = SockRef::from(&tcp).set_tcp_keepalive(&keepalive);
     let client_addr = tcp.local_addr()?;
 
-    let mut connector = ClientConnector::new(config(params)?, client_addr);
+    let display =
+        DrdynvcClient::new().with_dynamic_channel(DisplayControlClient::new(|_| Ok(Vec::new())));
+    let mut connector =
+        ClientConnector::new(config(params)?, client_addr).with_static_channel(display);
+    let mut clip_events = None;
+    if params.clipboard {
+        let (tx, rx) = std_mpsc::channel();
+        connector =
+            connector.with_static_channel(CliprdrClient::new(Box::new(ClipBackend { events: tx })));
+        clip_events = Some(rx);
+    }
+    let mut audio = None;
+    if params.audio == Audio::Local {
+        let queue = Arc::new(AudioQueue::default());
+        connector = connector.with_static_channel(Rdpsnd::new(Box::new(Speaker {
+            queue: queue.clone(),
+        })));
+        audio = Some(queue);
+    }
+    if let Some(cookie) = &params.reconnect_cookie {
+        connector = connector.with_auto_reconnect_cookie(cookie.0.clone());
+    }
     let mut framed = TokioFramed::new(tcp);
     let should_upgrade = timeout_at(
         deadline,
@@ -277,6 +312,8 @@ pub async fn connect(params: &ConnectParams) -> Result<Handshake, RdpError> {
         upgraded,
         certificate,
         params: params.clone(),
+        clip_events,
+        audio,
     })
 }
 
@@ -338,10 +375,19 @@ impl Handshake {
         .map_err(|_| RdpError::Timeout)?
         .map_err(from_connector)?;
         match outcome {
+            ConnectionOutcome::Connected(result)
+                if crate::display::too_big(
+                    result.desktop_size.width,
+                    result.desktop_size.height,
+                ) =>
+            {
+                Err(RdpError::Protocol("the desktop is too big".into()))
+            }
             ConnectionOutcome::Connected(result) => Ok(Connected {
                 framed: self.framed,
                 result,
-                params: self.params,
+                clip_events: self.clip_events,
+                audio: self.audio,
             }),
             ConnectionOutcome::Redirected(_) => Err(RdpError::Unsupported(
                 "This computer redirects to another server, which Halo doesn't support yet.".into(),
diff --git a/crates/proto-rdp/src/lib.rs b/crates/proto-rdp/src/lib.rs
index 2a607d6..dfad6b6 100644
--- a/crates/proto-rdp/src/lib.rs
+++ b/crates/proto-rdp/src/lib.rs
@@ -3,13 +3,18 @@
 #![forbid(unsafe_code)]
 
 pub mod cert;
+pub mod clipboard;
 pub mod connect;
 pub mod display;
 pub mod error;
 pub mod input;
 pub mod layout;
+pub mod session;
+pub mod sound;
 pub mod tls;
 
 pub use cert::CertInfo;
 pub use connect::{connect, Audio, ConnectParams, Connected, Handshake, RdpCredential};
 pub use error::RdpError;
+pub use session::{RdpEvent, RdpReader, RdpWriter, ReconnectCookie};
+pub use sound::{AudioChunk, AudioQueue};
```

- [ ] **Step 3: Run the tests.**

Run: `cargo test -p halo-framebuffer -p halo-proto-rdp`
Expected: all pass, including the 9 in `tests/session.rs`: the first frame and pointer, a resize to 800×600 at 200% through reactivation, keys, text and pointer events, batch splitting, the clipboard both ways, sound, no sound channel when off, a drop, and "Someone else signed in to this computer.". Run them three times; they don't flake.

- [ ] **Step 4: Run the gate.** All four commands in Global Constraints. Expected: clean, and `cargo test --workspace --locked` reports 389 tests passing in total (add up the `test result` lines).

- [ ] **Step 5: Commit.**

```bash
git add -A
git commit -m "feat(proto-rdp): live session thread, resize by reactivation, pointer, clipboard and sound"
```

---

### Task 7: Session layer — certificate prompts, the `RemoteClosed` message and the scale on size requests

**Files:**
- Modify: `crates/session/src/events.rs`, `crates/session/src/driver.rs`, `crates/session/src/machine.rs`, `crates/session/src/manager.rs`, `crates/session/src/prompts.rs`, `crates/session/src/vnc.rs`, `crates/session/src/lib.rs`, `crates/session/tests/machine.rs`, `crates/session/tests/vnc.rs`, `crates/ffi/src/session.rs`, `crates/ffi/src/graphical.rs`

**Interfaces:**
- **Produces:**
  - `RemoteSize { width, height, scale_percent }`; `SessionHandle::request_size(RemoteSize)`; `Writer::request_size(&mut self, RemoteSize)` (VNC ignores the scale).
  - `ConnectCtx.wanted: Option<RemoteSize>`: the last size asked for, so RDP reconnects at it.
  - `ReadEvent::Ended(Option<String>)`, closing with `CloseReason::RemoteClosed { exit_status: None, message }` and no reconnect. `RemoteClosed` gains `message` everywhere (SSH passes `None`).
  - `CertificateKind::{New, Changed { old_sha256, old_not_after_ms }}`, `SessionEvent::CertificatePrompt { prompt_id, host, port, sha256, subject, issuer, not_before_ms, not_after_ms, trusted_by_system, name_matches, kind }`, `CertificateRequest` and `Prompts::certificate(req) -> bool`, answered with `answer_trust`.
  - The FFI's `SessionEvent::CertificatePrompt`, `CertificateKind`, `CloseReason::RemoteClosed { exit_status, message }` and `GraphicalSession::request_size(width, height, scale_percent)`. (The app is updated in Task 11.)

- [ ] **Step 1: Events, prompts, commands and the FFI mapping.** New tests: `a_certificate_prompt_is_answered_like_trust` and `a_remote_desktop_ending_the_session_closes_with_its_reason`; the reconnect test now checks the size reaches the next connection.

Apply:

```diff
diff --git a/crates/ffi/src/graphical.rs b/crates/ffi/src/graphical.rs
index b038d58..a06e3d0 100644
--- a/crates/ffi/src/graphical.rs
+++ b/crates/ffi/src/graphical.rs
@@ -125,9 +125,14 @@ impl GraphicalSession {
         self.handle.send_clipboard(text);
     }
 
-    /// Asks the remote desktop for this size in pixels (if it supports it).
-    pub fn request_size(&self, width: u32, height: u32) {
-        self.handle.request_size(width, height);
+    /// Asks the remote desktop for this size in pixels (if it supports it),
+    /// with Windows' scale in percent (RDP; VNC ignores it).
+    pub fn request_size(&self, width: u32, height: u32, scale_percent: u32) {
+        self.handle.request_size(hs::RemoteSize {
+            width,
+            height,
+            scale_percent,
+        });
     }
 
     /// An owned `HaloFbHandle *` for `halo_fb_lock` and friends. Each call
diff --git a/crates/ffi/src/session.rs b/crates/ffi/src/session.rs
index 94afb32..1a34ade 100644
--- a/crates/ffi/src/session.rs
+++ b/crates/ffi/src/session.rs
@@ -45,8 +45,11 @@ pub enum CloseReason {
     Unsupported {
         what: String,
     },
+    /// A shell exited, or Windows ended the session on purpose; `message`
+    /// says why, when known (RDP).
     RemoteClosed {
         exit_status: Option<u32>,
+        message: Option<String>,
     },
     UserClosed,
     Internal {
@@ -60,6 +63,16 @@ pub enum TrustKind {
     Changed { old_fingerprint: String },
 }
 
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
+pub enum CertificateKind {
+    New,
+    /// `old_not_after_ms`: when the pinned certificate expires or expired (Unix ms).
+    Changed {
+        old_sha256: String,
+        old_not_after_ms: i64,
+    },
+}
+
 #[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
 pub enum CredentialPromptKind {
     UsernamePassword {
@@ -134,6 +147,21 @@ pub enum SessionEvent {
     Notice {
         message: String,
     },
+    /// Trust this server's TLS certificate (RDP)? Answer with `answer_trust`.
+    /// Times are Unix ms.
+    CertificatePrompt {
+        prompt_id: u64,
+        host: String,
+        port: u16,
+        sha256: String,
+        subject: String,
+        issuer: String,
+        not_before_ms: i64,
+        not_after_ms: i64,
+        trusted_by_system: bool,
+        name_matches: bool,
+        kind: CertificateKind,
+    },
     /// Go ahead with an unencrypted or passwordless connection? Answer with `answer_trust`.
     InsecurePrompt {
         prompt_id: u64,
@@ -199,7 +227,13 @@ impl From<hs::CloseReason> for CloseReason {
             hs::CloseReason::TrustRejected => Self::TrustRejected,
             hs::CloseReason::HostKeyChanged => Self::HostKeyChanged,
             hs::CloseReason::Unsupported(what) => Self::Unsupported { what },
-            hs::CloseReason::RemoteClosed { exit_status } => Self::RemoteClosed { exit_status },
+            hs::CloseReason::RemoteClosed {
+                exit_status,
+                message,
+            } => Self::RemoteClosed {
+                exit_status,
+                message,
+            },
             hs::CloseReason::UserClosed => Self::UserClosed,
             hs::CloseReason::Internal(message) => Self::Internal { message },
         }
@@ -300,6 +334,40 @@ impl From<hs::SessionEvent> for SessionEvent {
                 reason: reason.into(),
             },
             hs::SessionEvent::Notice { message } => Self::Notice { message },
+            hs::SessionEvent::CertificatePrompt {
+                prompt_id,
+                host,
+                port,
+                sha256,
+                subject,
+                issuer,
+                not_before_ms,
+                not_after_ms,
+                trusted_by_system,
+                name_matches,
+                kind,
+            } => Self::CertificatePrompt {
+                prompt_id,
+                host,
+                port,
+                sha256,
+                subject,
+                issuer,
+                not_before_ms,
+                not_after_ms,
+                trusted_by_system,
+                name_matches,
+                kind: match kind {
+                    hs::CertificateKind::New => CertificateKind::New,
+                    hs::CertificateKind::Changed {
+                        old_sha256,
+                        old_not_after_ms,
+                    } => CertificateKind::Changed {
+                        old_sha256,
+                        old_not_after_ms,
+                    },
+                },
+            },
             hs::SessionEvent::InsecurePrompt {
                 prompt_id,
                 host,
diff --git a/crates/session/src/driver.rs b/crates/session/src/driver.rs
index e7aa389..2c6e89f 100644
--- a/crates/session/src/driver.rs
+++ b/crates/session/src/driver.rs
@@ -1,7 +1,7 @@
 use std::future::Future;
 use std::sync::Arc;
 
-use crate::events::{CloseReason, InputEvent, NetworkKind, SessionEvent, TermSize};
+use crate::events::{CloseReason, InputEvent, NetworkKind, RemoteSize, SessionEvent, TermSize};
 use crate::prompts::Prompts;
 use crate::queue::EventQueue;
 
@@ -42,6 +42,9 @@ pub enum ReadEvent {
     Data(Vec<u8>),
     /// The remote end closed the session cleanly.
     Exited(Option<u32>),
+    /// The remote desktop ended the session on purpose (signed out, someone
+    /// else signed in): close without reconnecting, with the reason if known.
+    Ended(Option<String>),
     /// The connection dropped.
     Lost,
     /// The connection ended for a reason a reconnect won't fix (malformed
@@ -56,6 +59,8 @@ pub struct ConnectCtx<'a> {
     pub prompts: &'a Arc<Prompts>,
     pub events: &'a EventQueue,
     pub size: TermSize,
+    /// The last remote desktop size asked for, if any (graphical sessions).
+    pub wanted: Option<RemoteSize>,
     /// True for automatic reconnects: never prompt for credentials, and stay in
     /// the `Reconnecting` state (no `Authenticating`).
     pub reconnect: bool,
@@ -95,7 +100,7 @@ pub trait Writer: Send + 'static {
     }
 
     /// Graphical sessions: ask the remote desktop to take this size in pixels.
-    fn request_size(&mut self, _width: u32, _height: u32) -> impl Future<Output = ()> + Send {
+    fn request_size(&mut self, _size: RemoteSize) -> impl Future<Output = ()> + Send {
         async {}
     }
 }
diff --git a/crates/session/src/events.rs b/crates/session/src/events.rs
index 84204e1..5478d0b 100644
--- a/crates/session/src/events.rs
+++ b/crates/session/src/events.rs
@@ -48,8 +48,11 @@ pub enum CloseReason {
     TrustRejected,
     HostKeyChanged,
     Unsupported(String),
+    /// The remote side ended the session: a shell exited, or Windows ended
+    /// the session on purpose, with its reason for the user when known.
     RemoteClosed {
         exit_status: Option<u32>,
+        message: Option<String>,
     },
     UserClosed,
     Internal(String),
@@ -61,6 +64,26 @@ pub enum TrustKind {
     Changed { old_fingerprint: String },
 }
 
+/// A remote desktop size asked for, in pixels, with the remote's scale in
+/// percent (RDP; VNC ignores it).
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct RemoteSize {
+    pub width: u32,
+    pub height: u32,
+    pub scale_percent: u32,
+}
+
+/// Whether a server certificate is new to Halo or replaces a pinned one.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum CertificateKind {
+    New,
+    Changed {
+        old_sha256: String,
+        /// When the pinned certificate expires (or expired), Unix ms.
+        old_not_after_ms: i64,
+    },
+}
+
 #[derive(Debug, Clone, PartialEq, Eq)]
 pub enum CredentialPromptKind {
     UsernamePassword {
@@ -160,6 +183,21 @@ pub enum SessionEvent {
         instructions: String,
         prompts: Vec<KbdQuestion>,
     },
+    /// Asks whether to trust a server's TLS certificate (RDP); answered with
+    /// `answer_trust`. Times are Unix ms.
+    CertificatePrompt {
+        prompt_id: u64,
+        host: String,
+        port: u16,
+        sha256: String,
+        subject: String,
+        issuer: String,
+        not_before_ms: i64,
+        not_after_ms: i64,
+        trusted_by_system: bool,
+        name_matches: bool,
+        kind: CertificateKind,
+    },
     /// Asks to go ahead with an unencrypted or passwordless connection;
     /// answered with `answer_trust`.
     InsecurePrompt {
diff --git a/crates/session/src/lib.rs b/crates/session/src/lib.rs
index bae2df3..7369050 100644
--- a/crates/session/src/lib.rs
+++ b/crates/session/src/lib.rs
@@ -14,12 +14,13 @@ mod vnc;
 
 pub use driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
 pub use events::{
-    CloseReason, CredentialAnswer, CredentialPromptKind, InputEvent, InsecureKind, KbdQuestion,
-    MouseButton, NetworkKind, PromptReason, SessionEvent, SessionState, TermSize, TrustKind,
+    CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, InputEvent, InsecureKind,
+    KbdQuestion, MouseButton, NetworkKind, PromptReason, RemoteSize, SessionEvent, SessionState,
+    TermSize, TrustKind,
 };
 pub use machine::{BACKOFF_SECS, GIVE_UP_AFTER};
 pub use manager::{SessionHandle, SessionManager};
-pub use prompts::{CredentialRequest, Prompts, TrustRequest};
+pub use prompts::{CertificateRequest, CredentialRequest, Prompts, TrustRequest};
 pub use queue::{EventQueue, MAX_BACKLOG, OUTPUT_CHUNK};
 pub use ssh::{EnvError, SaveOffer, SshDriver, SshEnvironment, SshReader, SshTarget, SshWriter};
 pub use vnc::{
diff --git a/crates/session/src/machine.rs b/crates/session/src/machine.rs
index c9d1564..887ed2a 100644
--- a/crates/session/src/machine.rs
+++ b/crates/session/src/machine.rs
@@ -6,7 +6,9 @@ use tokio::task::JoinHandle;
 use tokio::time::Instant;
 
 use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
-use crate::events::{CloseReason, InputEvent, NetworkKind, SessionEvent, SessionState, TermSize};
+use crate::events::{
+    CloseReason, InputEvent, NetworkKind, RemoteSize, SessionEvent, SessionState, TermSize,
+};
 use crate::prompts::Prompts;
 use crate::queue::EventQueue;
 
@@ -15,7 +17,7 @@ pub(crate) enum Command {
     Resize(TermSize),
     Input(InputEvent),
     Clipboard(String),
-    RequestSize(u32, u32),
+    RequestSize(RemoteSize),
     /// Skip the current backoff wait.
     Reconnect,
     Close,
@@ -54,6 +56,7 @@ enum Step<D: Driver> {
 
 enum End {
     Exited(Option<u32>),
+    Ended(Option<String>),
     Lost,
     Failed(ConnectError),
     UserClosed,
@@ -64,7 +67,7 @@ enum WriteOp {
     Resize(TermSize),
     Input(InputEvent),
     Clipboard(String),
-    RequestSize(u32, u32),
+    RequestSize(RemoteSize),
     Close,
 }
 
@@ -86,7 +89,7 @@ impl WriterTask {
                     WriteOp::Resize(size) => writer.resize(size).await,
                     WriteOp::Input(event) => writer.input(event).await,
                     WriteOp::Clipboard(text) => writer.send_clipboard(text).await,
-                    WriteOp::RequestSize(w, h) => writer.request_size(w, h).await,
+                    WriteOp::RequestSize(size) => writer.request_size(size).await,
                     WriteOp::Close => return writer.close().await,
                 }
             }
@@ -118,7 +121,7 @@ struct Ctl<'a> {
     network: &'a mut watch::Receiver<u64>,
     size: TermSize,
     /// The last remote desktop size asked for; asked again after a reconnect.
-    wanted: Option<(u32, u32)>,
+    wanted: Option<RemoteSize>,
 }
 
 impl Ctl<'_> {
@@ -127,7 +130,7 @@ impl Ctl<'_> {
     fn remember(&mut self, cmd: Command) {
         match cmd {
             Command::Resize(size) => self.size = size,
-            Command::RequestSize(w, h) => self.wanted = Some((w, h)),
+            Command::RequestSize(size) => self.wanted = Some(size),
             Command::Send(_)
             | Command::Input(_)
             | Command::Clipboard(_)
@@ -174,7 +177,17 @@ pub(crate) async fn run<D: Driver>(
                 return;
             }
             End::Exited(exit_status) => {
-                events.close(CloseReason::RemoteClosed { exit_status });
+                events.close(CloseReason::RemoteClosed {
+                    exit_status,
+                    message: None,
+                });
+                return;
+            }
+            End::Ended(message) => {
+                events.close(CloseReason::RemoteClosed {
+                    exit_status: None,
+                    message,
+                });
                 return;
             }
             // Drop the old connection's pending input now.
@@ -210,6 +223,7 @@ async fn connect_once<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>, reconnect: b
             prompts: &ctl.shared.prompts,
             events: &ctl.shared.events,
             size: used,
+            wanted: ctl.wanted,
             reconnect,
         });
         tokio::pin!(attempt);
@@ -229,8 +243,8 @@ async fn connect_once<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>, reconnect: b
             if ctl.size != used {
                 writer.send(WriteOp::Resize(ctl.size));
             }
-            if let Some((w, h)) = ctl.wanted {
-                writer.send(WriteOp::RequestSize(w, h));
+            if let Some(size) = ctl.wanted {
+                writer.send(WriteOp::RequestSize(size));
             }
             Step::Ready(reader, writer)
         }
@@ -246,6 +260,7 @@ async fn pump<R: Reader>(reader: &mut R, writer: &WriterTask, ctl: &mut Ctl<'_>)
             event = reader.next(), if room => match event {
                 ReadEvent::Data(bytes) => ctl.shared.events.push_output(&bytes),
                 ReadEvent::Exited(status) => return End::Exited(status),
+                ReadEvent::Ended(message) => return End::Ended(message),
                 ReadEvent::Lost => return End::Lost,
                 ReadEvent::Failed(e) => return End::Failed(e),
                 ReadEvent::Event(e) => ctl.shared.events.push(e),
@@ -260,9 +275,9 @@ async fn pump<R: Reader>(reader: &mut R, writer: &WriterTask, ctl: &mut Ctl<'_>)
                 }
                 Some(Command::Input(event)) => writer.send(WriteOp::Input(event)),
                 Some(Command::Clipboard(text)) => writer.send(WriteOp::Clipboard(text)),
-                Some(Command::RequestSize(w, h)) => {
-                    ctl.wanted = Some((w, h));
-                    writer.send(WriteOp::RequestSize(w, h));
+                Some(Command::RequestSize(size)) => {
+                    ctl.wanted = Some(size);
+                    writer.send(WriteOp::RequestSize(size));
                 }
                 Some(Command::Reconnect) => {}
             },
diff --git a/crates/session/src/manager.rs b/crates/session/src/manager.rs
index d2d119e..cc8f46f 100644
--- a/crates/session/src/manager.rs
+++ b/crates/session/src/manager.rs
@@ -4,7 +4,9 @@ use tokio::runtime::{Builder, Handle, Runtime};
 use tokio::sync::{mpsc, watch};
 
 use crate::driver::Driver;
-use crate::events::{CloseReason, CredentialAnswer, InputEvent, SessionEvent, TermSize};
+use crate::events::{
+    CloseReason, CredentialAnswer, InputEvent, RemoteSize, SessionEvent, TermSize,
+};
 use crate::machine::{run, Command, Shared};
 use crate::prompts::Prompts;
 use crate::queue::EventQueue;
@@ -114,9 +116,10 @@ impl SessionHandle {
         let _ = self.cmds.send(Command::Clipboard(text));
     }
 
-    /// Asks the remote desktop for this size in pixels; asked again after a reconnect.
-    pub fn request_size(&self, width: u32, height: u32) {
-        let _ = self.cmds.send(Command::RequestSize(width, height));
+    /// Asks the remote desktop for this size in pixels (and scale, for RDP);
+    /// asked again after a reconnect.
+    pub fn request_size(&self, size: RemoteSize) {
+        let _ = self.cmds.send(Command::RequestSize(size));
     }
 
     /// Skips the current wait between reconnect attempts.
diff --git a/crates/session/src/prompts.rs b/crates/session/src/prompts.rs
index db19a3d..1c1280a 100644
--- a/crates/session/src/prompts.rs
+++ b/crates/session/src/prompts.rs
@@ -6,8 +6,8 @@ use tokio::sync::oneshot;
 use zeroize::Zeroizing;
 
 use crate::events::{
-    CredentialAnswer, CredentialPromptKind, InsecureKind, KbdQuestion, PromptReason, SessionEvent,
-    TrustKind,
+    CertificateKind, CredentialAnswer, CredentialPromptKind, InsecureKind, KbdQuestion,
+    PromptReason, SessionEvent, TrustKind,
 };
 use crate::queue::EventQueue;
 
@@ -20,6 +20,21 @@ pub struct TrustRequest {
     pub kind: TrustKind,
 }
 
+/// A server certificate to show the user (RDP). Times are Unix ms.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct CertificateRequest {
+    pub host: String,
+    pub port: u16,
+    pub sha256: String,
+    pub subject: String,
+    pub issuer: String,
+    pub not_before_ms: i64,
+    pub not_after_ms: i64,
+    pub trusted_by_system: bool,
+    pub name_matches: bool,
+    pub kind: CertificateKind,
+}
+
 #[derive(Debug, Clone, PartialEq, Eq)]
 pub struct CredentialRequest {
     pub kind: CredentialPromptKind,
@@ -96,6 +111,27 @@ impl Prompts {
         rx.await.unwrap_or(false)
     }
 
+    /// Asks whether to trust a server certificate. Answered like a trust
+    /// prompt; `false` if declined or the prompt went away.
+    pub async fn certificate(&self, req: CertificateRequest) -> bool {
+        let (tx, rx) = oneshot::channel();
+        let reg = self.register(Pending::Trust(tx));
+        self.queue.push(SessionEvent::CertificatePrompt {
+            prompt_id: reg.id,
+            host: req.host,
+            port: req.port,
+            sha256: req.sha256,
+            subject: req.subject,
+            issuer: req.issuer,
+            not_before_ms: req.not_before_ms,
+            not_after_ms: req.not_after_ms,
+            trusted_by_system: req.trusted_by_system,
+            name_matches: req.name_matches,
+            kind: req.kind,
+        });
+        rx.await.unwrap_or(false)
+    }
+
     /// Asks to go ahead with an insecure connection. Answered like a trust
     /// prompt; `false` if declined or the prompt went away.
     pub async fn insecure(&self, host: String, port: u16, kind: InsecureKind) -> bool {
@@ -292,6 +328,39 @@ mod tests {
         assert!(waiter.await.unwrap());
     }
 
+    #[tokio::test]
+    async fn a_certificate_prompt_is_answered_like_trust() {
+        let (queue, prompts) = setup();
+        let waiter = tokio::spawn({
+            let prompts = prompts.clone();
+            async move {
+                prompts
+                    .certificate(CertificateRequest {
+                        host: "pc01".into(),
+                        port: 3389,
+                        sha256: "AB:CD".into(),
+                        subject: "CN=PC01".into(),
+                        issuer: "CN=PC01".into(),
+                        not_before_ms: 1,
+                        not_after_ms: 2,
+                        trusted_by_system: false,
+                        name_matches: true,
+                        kind: CertificateKind::New,
+                    })
+                    .await
+            }
+        });
+        let SessionEvent::CertificatePrompt {
+            prompt_id, sha256, ..
+        } = queue.next().await
+        else {
+            panic!("expected a certificate prompt");
+        };
+        assert_eq!(sha256, "AB:CD");
+        prompts.answer_trust(prompt_id, true);
+        assert!(waiter.await.unwrap());
+    }
+
     #[tokio::test]
     async fn a_dropped_waiter_forgets_its_prompt() {
         let (_queue, prompts) = setup();
diff --git a/crates/session/src/vnc.rs b/crates/session/src/vnc.rs
index 82e3d31..3d4ce39 100644
--- a/crates/session/src/vnc.rs
+++ b/crates/session/src/vnc.rs
@@ -12,7 +12,7 @@ use zeroize::Zeroizing;
 use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
 use crate::events::{
     CredentialPromptKind, InputEvent, InsecureKind, MouseButton, NetworkKind, PromptReason,
-    SessionEvent, SessionState, TermSize,
+    RemoteSize, SessionEvent, SessionState, TermSize,
 };
 use crate::prompts::CredentialRequest;
 use crate::ssh::{notice_text, EnvError, SaveOffer};
@@ -495,13 +495,14 @@ impl Writer for VncSessionWriter {
         }
     }
 
-    async fn request_size(&mut self, width: u32, height: u32) {
-        // View-only leaves the remote desktop as it is.
+    async fn request_size(&mut self, size: RemoteSize) {
+        // View-only leaves the remote desktop as it is. RFB has no scale.
         if self.view_only {
             return;
         }
         let clamp = |v: u32| v.clamp(1, MAX_DIMENSION) as u16;
-        self.inner.set_desktop_size(clamp(width), clamp(height));
+        self.inner
+            .set_desktop_size(clamp(size.width), clamp(size.height));
     }
 }
 
diff --git a/crates/session/tests/machine.rs b/crates/session/tests/machine.rs
index e620079..db19d39 100644
--- a/crates/session/tests/machine.rs
+++ b/crates/session/tests/machine.rs
@@ -7,8 +7,8 @@ use std::time::Duration;
 
 use halo_session::{
     CloseReason, ConnectCtx, ConnectError, Driver, InputEvent, MouseButton, NetworkKind, ReadEvent,
-    Reader, SessionEvent, SessionHandle, SessionManager, SessionState, TermSize, TrustKind,
-    TrustRequest, Writer,
+    Reader, RemoteSize, SessionEvent, SessionHandle, SessionManager, SessionState, TermSize,
+    TrustKind, TrustRequest, Writer,
 };
 use tokio::sync::{mpsc, Notify};
 use tokio::time::{timeout, Instant};
@@ -79,8 +79,11 @@ impl Driver for Fake {
         ctx: ConnectCtx<'_>,
     ) -> Result<(FakeReader, FakeWriter), ConnectError> {
         let w = self.0.clone();
+        let wanted = ctx.wanted.map_or(String::new(), |s| {
+            format!(" wanted={}x{}@{}", s.width, s.height, s.scale_percent)
+        });
         w.log.lock().unwrap().push(format!(
-            "connect {}x{} reconnect={}",
+            "connect {}x{} reconnect={}{wanted}",
             ctx.size.cols, ctx.size.rows, ctx.reconnect
         ));
         // An empty script keeps failing, like an unreachable server.
@@ -160,12 +163,11 @@ impl Writer for FakeWriter {
         self.0.log.lock().unwrap().push(format!("clipboard {text}"));
     }
 
-    async fn request_size(&mut self, width: u32, height: u32) {
-        self.0
-            .log
-            .lock()
-            .unwrap()
-            .push(format!("size {width}x{height}"));
+    async fn request_size(&mut self, size: RemoteSize) {
+        self.0.log.lock().unwrap().push(format!(
+            "size {}x{}@{}",
+            size.width, size.height, size.scale_percent
+        ));
     }
 }
 
@@ -254,6 +256,25 @@ async fn a_first_failure_closes_without_retrying() {
     assert_eq!(world.connects(), 1);
 }
 
+#[tokio::test(start_paused = true)]
+async fn a_remote_desktop_ending_the_session_closes_with_its_reason() {
+    let m = manager();
+    let world = World::new(&[Attempt::Ok, Attempt::Ok]);
+    let h = open(&m, &world);
+    assert_eq!(next_state(&h).await, connecting());
+    assert_eq!(next_state(&h).await, connected());
+    world.feed(ReadEvent::Ended(Some("You signed out of Windows.".into())));
+    assert_eq!(
+        next_state(&h).await,
+        SessionEvent::Closed(CloseReason::RemoteClosed {
+            exit_status: None,
+            message: Some("You signed out of Windows.".into()),
+        })
+    );
+    settle().await;
+    assert_eq!(world.connects(), 1, "no reconnect");
+}
+
 #[tokio::test(start_paused = true)]
 async fn a_clean_remote_exit_does_not_reconnect() {
     let m = manager();
@@ -265,7 +286,8 @@ async fn a_clean_remote_exit_does_not_reconnect() {
     assert_eq!(
         next_state(&h).await,
         SessionEvent::Closed(CloseReason::RemoteClosed {
-            exit_status: Some(3)
+            exit_status: Some(3),
+            message: None,
         })
     );
     settle().await;
@@ -660,14 +682,18 @@ async fn graphical_input_and_events_are_relayed() {
         down: true,
     });
     h.send_clipboard("copied".into());
-    h.request_size(1280, 800);
+    h.request_size(RemoteSize {
+        width: 1280,
+        height: 800,
+        scale_percent: 100,
+    });
     settle().await;
     assert_eq!(
         world.log()[1..],
         [
             "input Button { button: Left, down: true }",
             "clipboard copied",
-            "size 1280x800",
+            "size 1280x800@100",
         ]
     );
 }
@@ -678,7 +704,11 @@ async fn the_requested_size_is_asked_again_after_a_reconnect() {
     let world = World::new(&[Attempt::Ok, Attempt::Ok]);
     let h = open(&m, &world);
     // Asked before the first connection is up: sent once it is.
-    h.request_size(800, 600);
+    h.request_size(RemoteSize {
+        width: 800,
+        height: 600,
+        scale_percent: 100,
+    });
     assert_eq!(next_state(&h).await, connecting());
     assert_eq!(next_state(&h).await, connected());
     world.feed(ReadEvent::Lost);
@@ -686,7 +716,11 @@ async fn the_requested_size_is_asked_again_after_a_reconnect() {
         next_state(&h).await,
         SessionEvent::State(SessionState::Reconnecting { .. })
     ));
-    h.request_size(1024, 768);
+    h.request_size(RemoteSize {
+        width: 1024,
+        height: 768,
+        scale_percent: 100,
+    });
     assert!(matches!(
         next_state(&h).await,
         SessionEvent::Reconnected { .. }
@@ -695,10 +729,11 @@ async fn the_requested_size_is_asked_again_after_a_reconnect() {
     assert_eq!(
         world.log(),
         vec![
+            // The first attempt started before the request was read.
             "connect 80x24 reconnect=false",
-            "size 800x600",
-            "connect 80x24 reconnect=true",
-            "size 1024x768",
+            "size 800x600@100",
+            "connect 80x24 reconnect=true wanted=1024x768@100",
+            "size 1024x768@100",
         ]
     );
 }
diff --git a/crates/session/tests/vnc.rs b/crates/session/tests/vnc.rs
index a73fd76..41fb6b6 100644
--- a/crates/session/tests/vnc.rs
+++ b/crates/session/tests/vnc.rs
@@ -8,7 +8,7 @@ use halo_framebuffer::Framebuffer;
 use halo_proto_vnc::messages::{SEC_ARD, SEC_NONE, SEC_VNC};
 use halo_session::{
     CloseReason, CredentialAnswer, CredentialPromptKind, EnvError, InputEvent, InsecureKind,
-    MouseButton, PromptReason, SaveOffer, SessionEvent, SessionHandle, SessionManager,
+    MouseButton, PromptReason, RemoteSize, SaveOffer, SessionEvent, SessionHandle, SessionManager,
     SessionState, TermSize, VncCredential, VncDriver, VncEnvironment, VncKind, VncSignIn,
     VncTarget,
 };
@@ -407,7 +407,11 @@ async fn view_only_sends_nothing() {
     });
     h.input(InputEvent::PointerMove { x: 1, y: 1 });
     h.send_clipboard("secret".into());
-    h.request_size(640, 480);
+    h.request_size(RemoteSize {
+        width: 640,
+        height: 480,
+        scale_percent: 100,
+    });
     tokio::time::sleep(Duration::from_millis(100)).await;
     let log = server.log();
     assert!(log.keys.is_empty() && log.pointer.is_empty() && log.cut_text.is_empty());
@@ -472,7 +476,11 @@ async fn resize_and_reconnect_keep_the_framebuffer() {
         }
     );
     let epoch = fb.epoch();
-    h.request_size(640, 480);
+    h.request_size(RemoteSize {
+        width: 640,
+        height: 480,
+        scale_percent: 100,
+    });
     assert_eq!(
         next_interesting(&h).await,
         SessionEvent::DesktopResized {
```

- [ ] **Step 2: Run the session tests.**

Run: `cargo test -p halo-session`
Expected: all pass.

- [ ] **Step 3: Run the gate.** All four commands in Global Constraints. Expected: clean, and `cargo test --workspace --locked` reports 391 tests passing in total (add up the `test result` lines).

- [ ] **Step 4: Commit.**

```bash
git add -A
git commit -m "feat(session): certificate prompt, RemoteClosed message, scale on size requests"
```

---

### Task 8: Session layer — `RdpDriver`

**Files:**
- Create: `crates/session/src/rdp.rs`, `crates/session/tests/rdp.rs`
- Modify: `crates/session/Cargo.toml`, `crates/session/src/lib.rs`, `crates/proto-rdp/src/connect.rs`

**Interfaces:**
- **Consumes:** Tasks 5–7.
- **Produces:**
  - `RdpTarget { host, port, nla, credential, save, color_depth, fixed_size, follow_window, audio, clipboard, keyboard_layout }` and `PinnedCertInfo { sha256, not_after_ms }`.
  - `trait RdpEnvironment { resolve, pinned_cert, pin_cert, save_typed }`.
  - `RdpOpen { size: RemoteSize, keyboard: String }` and `RdpDriver::new(env, fb, audio, open)`.
  - Re-exports: `Audio`, `AudioChunk`, `AudioQueue`, `CertInfo`, `RdpCredential` (now `PartialEq`).

Spec §5 and §7 in one driver. The certificate check works as SSH's `TrustGate` does, with the session's own memory winning over a locked vault. Like VNC's sign-in, no socket is held open while the user answers a prompt: after a certificate or credential prompt the driver connects again and checks that the certificate is the one just accepted. Sound from each connection's queue is relayed into one queue for the whole session, which is what the FFI hands to Swift.

- [ ] **Step 1: The driver and its tests.**

Create `crates/session/src/rdp.rs`:

```rust
//! RDP for the session layer (spec §5–§7): certificate trust before sign-in,
//! NLA with one re-prompt, saving, auto-reconnect cookies, sound and input.

use std::sync::{Arc, Mutex};

use halo_framebuffer::Framebuffer;
use halo_proto_rdp::display::DisplayRequest;
use halo_proto_rdp::input::{
    button, key, pointer_move, text_events, usage_to_scancode, Button, WheelAccumulator,
};
use halo_proto_rdp::layout::layout_id;
use halo_proto_rdp::{
    connect, AudioQueue, CertInfo, ConnectParams, Handshake, RdpCredential, RdpError, RdpEvent,
    RdpReader, RdpWriter, ReconnectCookie,
};

pub use halo_proto_rdp::Audio;

use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
use crate::events::{
    CertificateKind, CredentialPromptKind, InputEvent, MouseButton, NetworkKind, PromptReason,
    RemoteSize, SessionEvent, SessionState, TermSize,
};
use crate::prompts::{CertificateRequest, CredentialRequest};
use crate::ssh::{notice_text, EnvError, SaveOffer};

/// A host and port: typed passwords, accepted certificates and reconnect
/// cookies belong to one server.
type Server = (String, u16);

/// Everything one connect attempt needs, resolved from the vault.
#[derive(Debug, Clone)]
pub struct RdpTarget {
    pub host: String,
    pub port: u16,
    /// Network Level Authentication (CredSSP).
    pub nla: bool,
    pub credential: Option<RdpCredential>,
    pub save: SaveOffer,
    /// 16, 24 or 32.
    pub color_depth: u32,
    /// The `Fixed` resolution, when set.
    pub fixed_size: Option<(u32, u32)>,
    /// `FitWindow`: follow the app's size requests.
    pub follow_window: bool,
    pub audio: Audio,
    pub clipboard: bool,
    /// A BCP-47 tag, or "auto" for the hardware keyboard's layout.
    pub keyboard_layout: String,
}

/// What Halo remembers about a pinned certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedCertInfo {
    pub sha256: String,
    pub not_after_ms: i64,
}

/// The vault, as seen by an RDP session.
pub trait RdpEnvironment: Send + Sync + 'static {
    /// Re-read before every attempt, so edits apply on the next reconnect.
    fn resolve(&self) -> Result<RdpTarget, EnvError>;
    fn pinned_cert(&self, host: &str, port: u16) -> Result<Option<PinnedCertInfo>, EnvError>;
    /// Pins `cert` for this server, replacing any pin.
    fn pin_cert(&self, host: &str, port: u16, cert: &CertInfo) -> Result<(), EnvError>;
    /// Called after a successful sign-in, only when the user chose "Save".
    fn save_typed(&self, typed: &RdpCredential) -> Result<(), EnvError>;
}

/// How the app opened the session: the view's size and scale, and the
/// hardware keyboard's layout.
#[derive(Debug, Clone)]
pub struct RdpOpen {
    pub size: RemoteSize,
    /// A BCP-47 tag such as "de-CH".
    pub keyboard: String,
}

/// RDP for the session layer. Owns the session's framebuffer and sound
/// queue, which reconnects keep.
pub struct RdpDriver<E: RdpEnvironment> {
    env: Arc<E>,
    fb: Arc<Framebuffer>,
    audio: Arc<AudioQueue>,
    open: RdpOpen,
    typed: Option<(Server, RdpCredential)>,
    /// The certificate accepted in this session, whatever the vault says.
    accepted: Option<(Server, CertInfo)>,
    cookie: Arc<Mutex<Option<(Server, ReconnectCookie)>>>,
    cached: Option<RdpTarget>,
}

impl<E: RdpEnvironment> RdpDriver<E> {
    pub fn new(env: Arc<E>, fb: Arc<Framebuffer>, audio: Arc<AudioQueue>, open: RdpOpen) -> Self {
        Self {
            env,
            fb,
            audio,
            open,
            typed: None,
            accepted: None,
            cookie: Arc::new(Mutex::new(None)),
            cached: None,
        }
    }

    fn params(&self, target: &RdpTarget, wanted: Option<RemoteSize>) -> ConnectParams {
        let size = wanted.unwrap_or(self.open.size);
        let (width, height) = target.fixed_size.unwrap_or((size.width, size.height));
        let mut p = ConnectParams::new(target.host.clone(), target.port);
        p.nla = target.nla;
        p.desktop = DisplayRequest::fit(width, height, size.scale_percent);
        p.color_depth = target.color_depth;
        p.audio = target.audio;
        p.clipboard = target.clipboard;
        let tag = match target.keyboard_layout.trim() {
            "" | "auto" => self.open.keyboard.as_str(),
            tag => tag,
        };
        p.keyboard_layout = layout_id(tag);
        p.reconnect_cookie = self
            .cookie
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|(s, _)| *s == server_of(target))
            .map(|(_, c)| c.clone());
        p
    }

    /// `Ok(())` when the certificate is already trusted; otherwise how to ask.
    fn known(&mut self, target: &RdpTarget, cert: &CertInfo) -> Result<(), CertificateKind> {
        let server = server_of(target);
        let earlier = self.accepted.as_ref().filter(|(s, _)| *s == server);
        if earlier.is_some_and(|(_, c)| c.sha256 == cert.sha256) {
            return Ok(());
        }
        // A certificate that differs from one accepted earlier in this session
        // is a change, whatever the vault says (it may be locked).
        let session_change = earlier.map(|(_, old)| CertificateKind::Changed {
            old_sha256: old.sha256.clone(),
            old_not_after_ms: old.not_after_ms,
        });
        match self.env.pinned_cert(&target.host, target.port) {
            Ok(Some(pin)) if pin.sha256 == cert.sha256 => {
                self.accepted = Some((server, cert.clone()));
                Ok(())
            }
            Ok(Some(pin)) => Err(CertificateKind::Changed {
                old_sha256: pin.sha256,
                old_not_after_ms: pin.not_after_ms,
            }),
            Ok(None) | Err(_) => Err(session_change.unwrap_or(CertificateKind::New)),
        }
    }

    /// A new connection whose certificate is already trusted.
    async fn trusted(
        &mut self,
        params: &ConnectParams,
        target: &RdpTarget,
    ) -> Result<Handshake, ConnectError> {
        let hs = connect(params).await.map_err(from_rdp)?;
        match self.known(target, hs.certificate()) {
            Ok(()) => Ok(hs),
            Err(_) => Err(ConnectError::HostKeyChanged),
        }
    }

    /// Connects and makes sure the certificate is trusted, asking if needed.
    /// The connection is dropped while the user decides.
    async fn connect_trusted(
        &mut self,
        ctx: &ConnectCtx<'_>,
        params: &ConnectParams,
        target: &RdpTarget,
    ) -> Result<Handshake, ConnectError> {
        let hs = connect(params).await.map_err(from_rdp)?;
        let kind = match self.known(target, hs.certificate()) {
            Ok(()) => return Ok(hs),
            Err(kind) => kind,
        };
        // A reconnect never asks.
        if ctx.reconnect {
            return Err(ConnectError::HostKeyChanged);
        }
        let cert = hs.certificate().clone();
        drop(hs);
        let trusted = ctx
            .prompts
            .certificate(CertificateRequest {
                host: target.host.clone(),
                port: target.port,
                sha256: cert.sha256.clone(),
                subject: cert.subject.clone(),
                issuer: cert.issuer.clone(),
                not_before_ms: cert.not_before_ms,
                not_after_ms: cert.not_after_ms,
                trusted_by_system: cert.trusted_by_system,
                name_matches: cert.name_matches,
                kind,
            })
            .await;
        if !trusted {
            return Err(ConnectError::TrustRejected);
        }
        if let Err(e) = self.env.pin_cert(&target.host, target.port, &cert) {
            ctx.events.push(SessionEvent::Notice {
                message: notice_text("remember this certificate", &e),
            });
        }
        self.accepted = Some((server_of(target), cert));
        self.trusted(params, target).await
    }
}

fn server_of(target: &RdpTarget) -> Server {
    (target.host.clone(), target.port)
}

/// `DOMAIN\user` as the user would type it.
fn display_name(c: &RdpCredential) -> String {
    match &c.domain {
        Some(d) if !d.is_empty() => format!("{d}\\{}", c.username),
        _ => c.username.clone(),
    }
}

fn from_rdp(e: RdpError) -> ConnectError {
    match e {
        RdpError::Dns => ConnectError::Network(NetworkKind::Dns),
        RdpError::Refused => ConnectError::Network(NetworkKind::Refused),
        RdpError::Timeout => ConnectError::Network(NetworkKind::Timeout),
        RdpError::Unreachable => ConnectError::Network(NetworkKind::Unreachable),
        RdpError::Lost => ConnectError::Network(NetworkKind::Lost),
        RdpError::AuthFailed(message) => ConnectError::AuthFailed(message),
        RdpError::Unsupported(what) => ConnectError::Unsupported(what),
        RdpError::Protocol(what) => ConnectError::Internal(what),
    }
}

impl<E: RdpEnvironment> Driver for RdpDriver<E> {
    type Reader = RdpSessionReader;
    type Writer = RdpSessionWriter;

    async fn connect(
        &mut self,
        ctx: ConnectCtx<'_>,
    ) -> Result<(RdpSessionReader, RdpSessionWriter), ConnectError> {
        let target = match self.env.resolve() {
            Ok(target) => {
                self.cached = Some(target.clone());
                target
            }
            Err(e) => match &self.cached {
                Some(target) => target.clone(),
                None => return Err(ConnectError::Internal(e.to_string())),
            },
        };
        let params = self.params(&target, ctx.wanted);
        let mut hs = Some(self.connect_trusted(&ctx, &params, &target).await?);
        if !ctx.reconnect {
            ctx.events
                .push(SessionEvent::State(SessionState::Authenticating));
        }

        let server = server_of(&target);
        let mut next = self
            .typed
            .as_ref()
            .filter(|(s, _)| *s == server)
            .map(|(_, c)| c.clone())
            .or_else(|| target.credential.clone());
        let mut reason = PromptReason::Missing;
        let mut message = None;
        let connected = loop {
            let nla = hs.as_ref().map_or(target.nla, Handshake::uses_nla);
            let (cred, typed, save) = match next.take() {
                Some(cred) => (Some(cred), false, false),
                // Without NLA, Windows asks on its own sign-in screen.
                None if !nla => (None, false, false),
                // A reconnect never prompts.
                None if ctx.reconnect => return Err(ConnectError::AuthFailed(message)),
                None => {
                    // No socket is held open across a prompt.
                    hs = None;
                    let answer = ctx
                        .prompts
                        .credential(CredentialRequest {
                            kind: CredentialPromptKind::UsernamePassword {
                                username_hint: target.credential.as_ref().map(display_name),
                            },
                            reason,
                            can_save: target.save.can_save,
                            saving_replaces: target.save.replaces,
                            message: message.take(),
                        })
                        .await
                        .ok_or(ConnectError::Cancelled)?;
                    let cred = RdpCredential::new(&answer.username, "", answer.secret);
                    (Some(cred), true, answer.save && target.save.can_save)
                }
            };
            let conn = match hs.take() {
                Some(conn) => conn,
                None => self.trusted(&params, &target).await?,
            };
            match conn.sign_in(cred.as_ref()).await {
                Ok(connected) => {
                    if let (Some(cred), true) = (&cred, typed) {
                        if save {
                            if let Err(e) = self.env.save_typed(cred) {
                                ctx.events.push(SessionEvent::Notice {
                                    message: notice_text("save the password", &e),
                                });
                            }
                        }
                        self.typed = Some((server.clone(), cred.clone()));
                    }
                    break connected;
                }
                Err(RdpError::AuthFailed(why)) => {
                    // What failed isn't tried again.
                    self.typed = None;
                    reason = PromptReason::Rejected;
                    message = why;
                }
                Err(e) => return Err(from_rdp(e)),
            }
        };

        if let Some(queue) = connected.audio() {
            let session = self.audio.clone();
            tokio::spawn(async move {
                while let Some(chunk) = queue.next().await {
                    session.push(chunk);
                }
            });
        }
        let connected_size = RemoteSize {
            width: params.desktop.width,
            height: params.desktop.height,
            scale_percent: params.desktop.scale_percent,
        };
        let (reader, writer) = connected.start(self.fb.clone());
        Ok((
            RdpSessionReader {
                inner: reader,
                server,
                cookie: self.cookie.clone(),
            },
            RdpSessionWriter {
                inner: writer,
                follow_window: target.follow_window && target.fixed_size.is_none(),
                clipboard: target.clipboard,
                last_size: connected_size,
                at: (0, 0),
                wheel: WheelAccumulator::default(),
            },
        ))
    }
}

pub struct RdpSessionReader {
    inner: RdpReader,
    server: Server,
    cookie: Arc<Mutex<Option<(Server, ReconnectCookie)>>>,
}

impl Reader for RdpSessionReader {
    async fn next(&mut self) -> ReadEvent {
        loop {
            return match self.inner.next().await {
                RdpEvent::Resized { width, height } => {
                    ReadEvent::Event(SessionEvent::DesktopResized { width, height })
                }
                RdpEvent::Cursor {
                    width,
                    height,
                    hotspot_x,
                    hotspot_y,
                    rgba,
                } => ReadEvent::Event(SessionEvent::Cursor {
                    width,
                    height,
                    hotspot_x,
                    hotspot_y,
                    rgba,
                }),
                RdpEvent::Clipboard(text) => ReadEvent::Event(SessionEvent::Clipboard { text }),
                RdpEvent::ReconnectCookie => {
                    if let Some(c) = self.inner.reconnect_cookie() {
                        *self.cookie.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some((self.server.clone(), c));
                    }
                    continue;
                }
                RdpEvent::Ended(message) => ReadEvent::Ended(message),
                // Drops are retried; malformed data or missing support is not.
                RdpEvent::Lost(e) => {
                    let e = from_rdp(e);
                    if e.is_retryable() {
                        ReadEvent::Lost
                    } else {
                        ReadEvent::Failed(e)
                    }
                }
            };
        }
    }
}

pub struct RdpSessionWriter {
    inner: RdpWriter,
    follow_window: bool,
    clipboard: bool,
    /// The size last asked for (or connected at), so repeats are skipped.
    last_size: RemoteSize,
    at: (u16, u16),
    wheel: WheelAccumulator,
}

fn rdp_button(b: MouseButton) -> Button {
    match b {
        MouseButton::Left => Button::Left,
        MouseButton::Middle => Button::Middle,
        MouseButton::Right => Button::Right,
        MouseButton::Back => Button::Back,
        MouseButton::Forward => Button::Forward,
    }
}

impl Writer for RdpSessionWriter {
    async fn write(&mut self, _data: Vec<u8>) {}

    async fn resize(&mut self, _size: TermSize) {}

    async fn close(&mut self) {
        self.inner.close().await;
    }

    async fn input(&mut self, event: InputEvent) {
        let events = match event {
            InputEvent::Key { usage, down } => match usage_to_scancode(usage) {
                Some(code) => vec![key(code, down)],
                None => return,
            },
            InputEvent::Text { text } => text_events(&text),
            InputEvent::PointerMove { x, y } => {
                let clamp = |v: u32| v.min(u32::from(u16::MAX)) as u16;
                self.at = (clamp(x), clamp(y));
                vec![pointer_move(self.at.0, self.at.1)]
            }
            InputEvent::Button { button: b, down } => {
                vec![button(rdp_button(b), down, self.at.0, self.at.1)]
            }
            InputEvent::Scroll { dx, dy } => self.wheel.add(dx, dy, self.at.0, self.at.1),
        };
        self.inner.input(events).await;
    }

    async fn send_clipboard(&mut self, text: String) {
        if self.clipboard {
            self.inner.clipboard(text).await;
        }
    }

    async fn request_size(&mut self, size: RemoteSize) {
        // Fixed and MatchDisplay keep the size the session started with.
        if !self.follow_window || size == self.last_size {
            return;
        }
        self.last_size = size;
        self.inner
            .resize(DisplayRequest::fit(
                size.width,
                size.height,
                size.scale_percent,
            ))
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_show_as_typed() {
        let pw = || zeroize::Zeroizing::new(String::new());
        assert_eq!(
            display_name(&RdpCredential::new("CORP\\alice", "", pw())),
            "CORP\\alice"
        );
        assert_eq!(
            display_name(&RdpCredential::new("alice@outlook.com", "", pw())),
            "alice@outlook.com"
        );
    }

    #[test]
    fn rdp_errors_map_to_connect_errors() {
        assert_eq!(
            from_rdp(RdpError::Refused),
            ConnectError::Network(NetworkKind::Refused)
        );
        assert_eq!(
            from_rdp(RdpError::AuthFailed(Some("x".into()))),
            ConnectError::AuthFailed(Some("x".into()))
        );
        assert!(!from_rdp(RdpError::Protocol("x".into())).is_retryable());
    }
}
```

Create `crates/session/tests/rdp.rs`:

```rust
//! The RDP driver against the in-process test server.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_framebuffer::Framebuffer;
use halo_rdp_testserver::{EndReason, RdpLog, TestRdpConfig, TestRdpServer, PASSWORD, USER};
use halo_session::{
    Audio, AudioQueue, CertInfo, CertificateKind, CloseReason, CredentialAnswer,
    CredentialPromptKind, EnvError, InputEvent, PinnedCertInfo, PromptReason, RdpCredential,
    RdpDriver, RdpEnvironment, RdpOpen, RdpTarget, RemoteSize, SaveOffer, SessionEvent,
    SessionHandle, SessionManager, SessionState, TermSize,
};
use zeroize::Zeroizing;

#[derive(Default)]
struct Env {
    target: Mutex<Option<RdpTarget>>,
    pins: Mutex<Vec<(u16, CertInfo)>>,
    saved: Mutex<Vec<RdpCredential>>,
}

impl Env {
    fn new(target: RdpTarget) -> Arc<Self> {
        let env = Self::default();
        *env.target.lock().unwrap() = Some(target);
        Arc::new(env)
    }

    fn pinned(&self) -> Vec<String> {
        self.pins
            .lock()
            .unwrap()
            .iter()
            .map(|(_, c)| c.sha256.clone())
            .collect()
    }
}

impl RdpEnvironment for Env {
    fn resolve(&self) -> Result<RdpTarget, EnvError> {
        Ok(self.target.lock().unwrap().clone().unwrap())
    }

    fn pinned_cert(&self, _host: &str, port: u16) -> Result<Option<PinnedCertInfo>, EnvError> {
        Ok(self
            .pins
            .lock()
            .unwrap()
            .iter()
            .find(|(p, _)| *p == port)
            .map(|(_, c)| PinnedCertInfo {
                sha256: c.sha256.clone(),
                not_after_ms: c.not_after_ms,
            }))
    }

    fn pin_cert(&self, _host: &str, port: u16, cert: &CertInfo) -> Result<(), EnvError> {
        let mut pins = self.pins.lock().unwrap();
        pins.retain(|(p, _)| *p != port);
        pins.push((port, cert.clone()));
        Ok(())
    }

    fn save_typed(&self, typed: &RdpCredential) -> Result<(), EnvError> {
        self.saved.lock().unwrap().push(typed.clone());
        Ok(())
    }
}

fn target(port: u16) -> RdpTarget {
    RdpTarget {
        host: "127.0.0.1".into(),
        port,
        nla: true,
        credential: None,
        save: SaveOffer {
            can_save: true,
            replaces: false,
        },
        color_depth: 32,
        fixed_size: None,
        follow_window: true,
        audio: Audio::Local,
        clipboard: true,
        keyboard_layout: "auto".into(),
    }
}

fn saved(password: &str) -> Option<RdpCredential> {
    Some(RdpCredential::new(
        USER,
        "",
        Zeroizing::new(password.into()),
    ))
}

fn answer(user: &str, pw: &str, save: bool) -> Option<CredentialAnswer> {
    Some(CredentialAnswer {
        username: user.into(),
        secret: Zeroizing::new(pw.into()),
        save,
    })
}

const OPEN: RemoteSize = RemoteSize {
    width: 640,
    height: 480,
    scale_percent: 100,
};

struct Open {
    h: SessionHandle,
    fb: Arc<Framebuffer>,
    audio: Arc<AudioQueue>,
    _m: SessionManager,
}

fn open(env: &Arc<Env>) -> Open {
    let m = SessionManager::with_handle(tokio::runtime::Handle::current());
    let fb = Arc::new(Framebuffer::new(1, 1));
    let audio = Arc::new(AudioQueue::default());
    let driver = RdpDriver::new(
        env.clone(),
        fb.clone(),
        audio.clone(),
        RdpOpen {
            size: OPEN,
            keyboard: "en-US".into(),
        },
    );
    let h = m.open(driver, TermSize::DEFAULT);
    Open {
        h,
        fb,
        audio,
        _m: m,
    }
}

async fn next(h: &SessionHandle) -> SessionEvent {
    tokio::time::timeout(Duration::from_secs(10), h.next_event())
        .await
        .expect("an event in time")
}

/// Skips states and pointer shapes until something else arrives.
async fn next_interesting(h: &SessionHandle) -> SessionEvent {
    loop {
        match next(h).await {
            SessionEvent::State(SessionState::Connecting | SessionState::Authenticating)
            | SessionEvent::Cursor { .. } => continue,
            e => return e,
        }
    }
}

async fn log_until(server: &TestRdpServer, ok: impl Fn(&RdpLog) -> bool) -> RdpLog {
    for _ in 0..500 {
        let log = server.log();
        if ok(&log) {
            return log;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for the server");
}

async fn connected(h: &SessionHandle) {
    assert_eq!(
        next_interesting(h).await,
        SessionEvent::State(SessionState::Connected)
    );
    assert_eq!(
        next_interesting(h).await,
        SessionEvent::DesktopResized {
            width: 640,
            height: 480
        }
    );
}

#[tokio::test]
async fn the_certificate_is_asked_once_then_sign_in_saves() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let env = Env::new(target(server.port()));
    let s = open(&env);
    let SessionEvent::CertificatePrompt {
        prompt_id,
        kind,
        name_matches,
        trusted_by_system,
        ..
    } = next_interesting(&s.h).await
    else {
        panic!("expected the certificate prompt");
    };
    assert_eq!(kind, CertificateKind::New);
    assert!(name_matches && !trusted_by_system);
    s.h.answer_trust(prompt_id, true);
    let SessionEvent::CredentialPrompt {
        prompt_id,
        kind,
        reason,
        ..
    } = next_interesting(&s.h).await
    else {
        panic!("expected a credential prompt");
    };
    assert_eq!(
        kind,
        CredentialPromptKind::UsernamePassword {
            username_hint: None
        }
    );
    assert_eq!(reason, PromptReason::Missing);
    s.h.answer_credential(prompt_id, answer(USER, PASSWORD, true));
    connected(&s.h).await;
    assert_eq!(s.fb.size(), (640, 480));
    assert_eq!(env.pinned().len(), 1);
    assert_eq!(*env.saved.lock().unwrap(), vec![saved(PASSWORD).unwrap()]);

    // A second session finds the pin and the saved password: no prompts.
    env.target.lock().unwrap().as_mut().unwrap().credential = saved(PASSWORD);
    let again = open(&env);
    connected(&again.h).await;
}

#[tokio::test]
async fn a_wrong_password_asks_again_with_the_reason() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let env = Env::new(RdpTarget {
        credential: saved("wrong"),
        ..target(server.port())
    });
    let s = open(&env);
    let SessionEvent::CertificatePrompt { prompt_id, .. } = next_interesting(&s.h).await else {
        panic!("expected the certificate prompt");
    };
    s.h.answer_trust(prompt_id, true);
    let SessionEvent::CredentialPrompt {
        prompt_id,
        reason,
        message,
        kind,
        ..
    } = next_interesting(&s.h).await
    else {
        panic!("expected a credential prompt");
    };
    assert_eq!(reason, PromptReason::Rejected);
    assert_eq!(
        message.as_deref(),
        Some("The user name or password is incorrect.")
    );
    assert_eq!(
        kind,
        CredentialPromptKind::UsernamePassword {
            username_hint: Some(USER.into())
        }
    );
    s.h.answer_credential(prompt_id, answer(USER, PASSWORD, false));
    connected(&s.h).await;
    assert!(
        env.saved.lock().unwrap().is_empty(),
        "not saved unless asked"
    );
}

#[tokio::test]
async fn a_changed_certificate_warns_and_declining_closes() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let env = Env::new(RdpTarget {
        credential: saved(PASSWORD),
        ..target(server.port())
    });
    let s = open(&env);
    let SessionEvent::CertificatePrompt { prompt_id, .. } = next_interesting(&s.h).await else {
        panic!("expected the certificate prompt");
    };
    s.h.answer_trust(prompt_id, true);
    connected(&s.h).await;
    let old = env.pinned()[0].clone();

    server.rotate_certificate();
    let again = open(&env);
    let SessionEvent::CertificatePrompt {
        prompt_id, kind, ..
    } = next_interesting(&again.h).await
    else {
        panic!("expected the certificate prompt");
    };
    let CertificateKind::Changed { old_sha256, .. } = kind else {
        panic!("expected Changed, got {kind:?}");
    };
    assert_eq!(old_sha256, old);
    again.h.answer_trust(prompt_id, false);
    assert_eq!(
        next_interesting(&again.h).await,
        SessionEvent::Closed(CloseReason::TrustRejected)
    );
    assert_eq!(env.pinned(), vec![old], "the old pin stays");
}

#[tokio::test]
async fn a_dropped_connection_reconnects_without_asking() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let env = Env::new(target(server.port()));
    let s = open(&env);
    let SessionEvent::CertificatePrompt { prompt_id, .. } = next_interesting(&s.h).await else {
        panic!("expected the certificate prompt");
    };
    s.h.answer_trust(prompt_id, true);
    let SessionEvent::CredentialPrompt { prompt_id, .. } = next_interesting(&s.h).await else {
        panic!("expected a credential prompt");
    };
    s.h.answer_credential(prompt_id, answer(USER, PASSWORD, false));
    connected(&s.h).await;
    server.drop_connections();
    loop {
        match next_interesting(&s.h).await {
            SessionEvent::State(SessionState::Reconnecting { .. }) => {}
            SessionEvent::Reconnected { .. } => break,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(
        next_interesting(&s.h).await,
        SessionEvent::State(SessionState::Connected)
    );
    log_until(&server, |l| l.connections >= 3).await;
}

#[tokio::test]
async fn windows_ending_the_session_closes_with_its_reason() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let env = Env::new(RdpTarget {
        credential: saved(PASSWORD),
        ..target(server.port())
    });
    let s = open(&env);
    let SessionEvent::CertificatePrompt { prompt_id, .. } = next_interesting(&s.h).await else {
        panic!("expected the certificate prompt");
    };
    s.h.answer_trust(prompt_id, true);
    connected(&s.h).await;
    server.end_sessions(EndReason::LogoffByUser);
    loop {
        match next_interesting(&s.h).await {
            SessionEvent::Closed(reason) => {
                assert_eq!(
                    reason,
                    CloseReason::RemoteClosed {
                        exit_status: None,
                        message: Some("You signed out of Windows.".into()),
                    }
                );
                break;
            }
            SessionEvent::Clipboard { .. } => {}
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[tokio::test]
async fn sound_input_and_resizes_flow() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let env = Env::new(RdpTarget {
        credential: saved(PASSWORD),
        ..target(server.port())
    });
    let s = open(&env);
    let SessionEvent::CertificatePrompt { prompt_id, .. } = next_interesting(&s.h).await else {
        panic!("expected the certificate prompt");
    };
    s.h.answer_trust(prompt_id, true);
    connected(&s.h).await;

    let chunk = tokio::time::timeout(Duration::from_secs(10), s.audio.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(chunk.channels, 2);

    s.h.input(InputEvent::Key {
        usage: 0xe3,
        down: true,
    });
    s.h.input(InputEvent::Key {
        usage: 0xe3,
        down: false,
    });
    s.h.input(InputEvent::Text { text: "ü".into() });
    let log = log_until(&server, |l| l.keys.len() >= 2 && l.unicode.len() >= 2).await;
    assert_eq!(log.keys, vec![(true, 0x5b, true), (false, 0x5b, true)]);
    assert_eq!(log.unicode, vec![(true, 0xfc), (false, 0xfc)]);

    // The size it started at is not asked for again; a new one is.
    s.h.request_size(OPEN);
    s.h.request_size(RemoteSize {
        width: 1000,
        height: 700,
        scale_percent: 150,
    });
    let log = log_until(&server, |l| !l.layouts.is_empty()).await;
    assert_eq!(log.layouts, vec![(1000, 700, Some(150))]);
    loop {
        if let SessionEvent::DesktopResized { width, height } = next_interesting(&s.h).await {
            assert_eq!((width, height), (1000, 700));
            break;
        }
    }
}

#[tokio::test]
async fn a_fixed_resolution_ignores_size_requests() {
    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let env = Env::new(RdpTarget {
        credential: saved(PASSWORD),
        fixed_size: Some((800, 600)),
        audio: Audio::Off,
        ..target(server.port())
    });
    let s = open(&env);
    let SessionEvent::CertificatePrompt { prompt_id, .. } = next_interesting(&s.h).await else {
        panic!("expected the certificate prompt");
    };
    s.h.answer_trust(prompt_id, true);
    assert_eq!(
        next_interesting(&s.h).await,
        SessionEvent::State(SessionState::Connected)
    );
    assert_eq!(
        next_interesting(&s.h).await,
        SessionEvent::DesktopResized {
            width: 800,
            height: 600
        }
    );
    s.h.request_size(RemoteSize {
        width: 1000,
        height: 700,
        scale_percent: 100,
    });
    s.h.input(InputEvent::Text { text: "x".into() });
    log_until(&server, |l| !l.unicode.is_empty()).await;
    assert!(server.log().layouts.is_empty());
    assert_eq!(server.log().waves_sent, 0, "no sound channel when off");
}
```

- [ ] **Step 2: Wire it in.**

Apply:

```diff
diff --git a/crates/proto-rdp/src/connect.rs b/crates/proto-rdp/src/connect.rs
index d35ea2d..5848aa7 100644
--- a/crates/proto-rdp/src/connect.rs
+++ b/crates/proto-rdp/src/connect.rs
@@ -41,7 +41,7 @@ use crate::sound::{AudioQueue, Speaker};
 use crate::tls::{upgrade, TlsStream};
 
 /// A user name, domain and password for NLA or automatic sign-in.
-#[derive(Clone)]
+#[derive(Clone, PartialEq, Eq)]
 pub struct RdpCredential {
     pub username: String,
     pub domain: Option<String>,
diff --git a/crates/session/Cargo.toml b/crates/session/Cargo.toml
index 604bd69..ff0ab8d 100644
--- a/crates/session/Cargo.toml
+++ b/crates/session/Cargo.toml
@@ -8,6 +8,7 @@ publish.workspace = true
 [dependencies]
 halo-proto-ssh.workspace = true
 halo-proto-vnc.workspace = true
+halo-proto-rdp.workspace = true
 halo-framebuffer.workspace = true
 tokio.workspace = true
 thiserror.workspace = true
@@ -16,4 +17,5 @@ zeroize.workspace = true
 [dev-dependencies]
 halo-ssh-testserver.workspace = true
 halo-vnc-testserver.workspace = true
+halo-rdp-testserver.workspace = true
 tokio = { workspace = true, features = ["test-util"] }
diff --git a/crates/session/src/lib.rs b/crates/session/src/lib.rs
index 7369050..2cecf9a 100644
--- a/crates/session/src/lib.rs
+++ b/crates/session/src/lib.rs
@@ -9,6 +9,7 @@ mod machine;
 mod manager;
 mod prompts;
 mod queue;
+mod rdp;
 mod ssh;
 mod vnc;
 
@@ -22,10 +23,15 @@ pub use machine::{BACKOFF_SECS, GIVE_UP_AFTER};
 pub use manager::{SessionHandle, SessionManager};
 pub use prompts::{CertificateRequest, CredentialRequest, Prompts, TrustRequest};
 pub use queue::{EventQueue, MAX_BACKLOG, OUTPUT_CHUNK};
+pub use rdp::{
+    Audio, PinnedCertInfo, RdpDriver, RdpEnvironment, RdpOpen, RdpSessionReader, RdpSessionWriter,
+    RdpTarget,
+};
 pub use ssh::{EnvError, SaveOffer, SshDriver, SshEnvironment, SshReader, SshTarget, SshWriter};
 pub use vnc::{
     VncCredential, VncDriver, VncEnvironment, VncKind, VncSessionReader, VncSessionWriter,
     VncSignIn, VncTarget, VNC_PASSWORD_LEN,
 };
 // Credential types the environment builds and receives.
+pub use halo_proto_rdp::{AudioChunk, AudioQueue, CertInfo, RdpCredential};
 pub use halo_proto_ssh::{HostKeyInfo, SavedCredential, SavedSecret, Typed};
```

- [ ] **Step 3: Run the tests.**

Run: `cargo test -p halo-session --test rdp`
Expected: 7 tests pass: the certificate asked once then sign-in with Save, a re-prompt after a wrong password with the server's reason, a changed certificate declined, a silent reconnect after a drop, Windows signing the user out, sound with input and resizes, and a fixed resolution ignoring size requests. Run them five times; they don't flake.

- [ ] **Step 4: Run the gate.** All four commands in Global Constraints. Expected: clean, and `cargo test --workspace --locked` reports 400 tests passing in total (add up the `test result` lines).

- [ ] **Step 5: Commit.**

```bash
git add -A
git commit -m "feat(session): RdpDriver with certificate pinning, NLA re-prompts, reconnect cookies and sound"
```

---

### Task 9: FFI — RDP in `open_graphical`, and `next_audio`

**Files:**
- Create: `crates/ffi/src/rdp.rs`
- Modify: `crates/ffi/Cargo.toml`, `crates/ffi/src/graphical.rs`, `crates/ffi/src/lib.rs`

**Interfaces:**
- **Consumes:** Task 8's driver, Task 1's `PinnedCert` repository functions.
- **Produces (Swift sees):**
  - `GraphicalOpen { width, height, scalePercent, keyboardLayout }` and `HaloCore.openGraphical(endpointId:view:)`, which now also opens RDP connections.
  - `AudioChunk { sampleRate, channels, pcm }` and `GraphicalSession.nextAudio() async -> AudioChunk?` (`nil` once closed, and always for VNC and Screen Sharing).

RDP credentials inherit as usual. A typed credential is saved on the connection, with its domain written back into the user name (`CORP\alice`), which `RdpCredential::new` splits again.

- [ ] **Step 1: The vault side.**

Create `crates/ffi/src/rdp.rs`:

```rust
//! The vault as an RDP session sees it: the connection's settings and
//! credential, pinned certificates, and saving what the user typed.

use std::sync::{Arc, Weak};

use halo_core_model::{
    AudioMode, ColorDepth, CredRef, Credential, CredentialSecret, EffectiveSettings, PinnedCert,
    Protocol, Resolution, Tree,
};
use halo_proto_ssh::Typed;
use halo_session as hs;
use halo_session::{EnvError, SaveOffer};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::HaloError;
use crate::halo_core::{ChangeSet, HaloCore};
use crate::session::{env_error, is_password, openable, own_credential, save_typed};

fn rdp_credential(c: &Credential) -> Option<hs::RdpCredential> {
    match &c.secret {
        CredentialSecret::Password { password } => Some(hs::RdpCredential::new(
            &c.username,
            c.domain.as_deref().unwrap_or_default(),
            Zeroizing::new(password.expose().to_owned()),
        )),
        CredentialSecret::SshKey { .. } => None,
    }
}

/// Resolves one RDP connection. Runs under the core lock.
pub(crate) fn resolve_rdp(
    tree: &Tree,
    credentials: &std::collections::BTreeMap<Uuid, Credential>,
    host: Uuid,
    endpoint: Uuid,
) -> Result<hs::RdpTarget, HaloError> {
    let (eff, address) = openable(tree, host, endpoint)?;
    let EffectiveSettings::Rdp(r) = &eff.settings else {
        return Err(HaloError::invalid(
            "This isn't a Remote Desktop connection.",
        ));
    };
    let credential = match eff.credential.value {
        CredRef::Saved(id) => credentials.get(&id).and_then(rdp_credential),
        _ => None,
    };
    let own = own_credential(eff.credential.origin, eff.credential.value)
        .and_then(|id| credentials.get(&id));
    let (fixed_size, follow_window) = match r.resolution.value {
        Resolution::FitWindow => (None, true),
        Resolution::MatchDisplay => (None, false),
        Resolution::Fixed { width, height } => (Some((width, height)), false),
    };
    Ok(hs::RdpTarget {
        host: address,
        port: eff.port.value,
        nla: r.nla.value,
        credential,
        save: SaveOffer {
            can_save: true,
            replaces: is_password(own),
        },
        color_depth: match r.color_depth.value {
            ColorDepth::Bpp16 => 16,
            ColorDepth::Bpp24 => 24,
            ColorDepth::Bpp32 => 32,
        },
        fixed_size,
        follow_window,
        audio: match r.audio.value {
            AudioMode::Local => hs::Audio::Local,
            AudioMode::Remote => hs::Audio::Remote,
            AudioMode::Off => hs::Audio::Off,
        },
        clipboard: r.clipboard.value,
        keyboard_layout: r.keyboard_layout.value.clone(),
    })
}

/// `DOMAIN\user`, as one user name the vault keeps and the driver splits.
fn vault_username(c: &hs::RdpCredential) -> String {
    match &c.domain {
        Some(d) if !d.is_empty() => format!("{d}\\{}", c.username),
        _ => c.username.clone(),
    }
}

pub(crate) struct RdpEnv {
    pub(crate) core: Weak<HaloCore>,
    pub(crate) host: Uuid,
    pub(crate) endpoint: Uuid,
}

impl RdpEnv {
    fn core(&self) -> Result<Arc<HaloCore>, EnvError> {
        self.core
            .upgrade()
            .ok_or_else(|| EnvError::Other("Halo has closed.".into()))
    }
}

impl hs::RdpEnvironment for RdpEnv {
    fn resolve(&self) -> Result<hs::RdpTarget, EnvError> {
        self.core()?
            .read(|tree, creds| resolve_rdp(tree, creds, self.host, self.endpoint))
            .map_err(env_error)
    }

    fn pinned_cert(&self, host: &str, port: u16) -> Result<Option<hs::PinnedCertInfo>, EnvError> {
        self.core()?
            .with_repo(|repo, now| {
                repo.find_pinned_cert(host, port, now)
                    .map_err(HaloError::from_repo)
            })
            .map(|pin| {
                pin.map(|p| hs::PinnedCertInfo {
                    sha256: p.sha256,
                    not_after_ms: p.not_after_ms,
                })
            })
            .map_err(env_error)
    }

    fn pin_cert(&self, host: &str, port: u16, cert: &hs::CertInfo) -> Result<(), EnvError> {
        let (sha256, subject, not_after_ms) =
            (cert.sha256.clone(), cert.subject.clone(), cert.not_after_ms);
        self.core()?
            .with_repo(|repo, now| {
                let pin = PinnedCert::new(
                    host,
                    port,
                    Protocol::Rdp,
                    sha256,
                    subject,
                    not_after_ms,
                    now,
                );
                repo.pin_cert(pin, now)
                    .map(|_| ())
                    .map_err(HaloError::from_repo)
            })
            .map_err(env_error)
    }

    fn save_typed(&self, typed: &hs::RdpCredential) -> Result<(), EnvError> {
        let (host, endpoint) = (self.host, self.endpoint);
        let typed = Typed::Password {
            username: vault_username(typed),
            password: typed.password.clone(),
        };
        self.core()?
            .write(move |repo, tree, credentials, now| {
                save_typed(repo, tree, credentials, host, endpoint, true, typed, now)?;
                Ok((
                    (),
                    ChangeSet {
                        nodes: vec![host.to_string()],
                        credentials: true,
                        ..ChangeSet::default()
                    },
                ))
            })
            .map_err(env_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_go_back_into_the_user_name() {
        let pw = || Zeroizing::new(String::new());
        let c = hs::RdpCredential::new("CORP\\alice", "", pw());
        assert_eq!(vault_username(&c), "CORP\\alice");
        let c = hs::RdpCredential::new("alice", "", pw());
        assert_eq!(vault_username(&c), "alice");
    }
}
```

- [ ] **Step 2: The FFI surface and the end-to-end test.**

Apply:

```diff
diff --git a/crates/ffi/Cargo.toml b/crates/ffi/Cargo.toml
index 102f568..d0da061 100644
--- a/crates/ffi/Cargo.toml
+++ b/crates/ffi/Cargo.toml
@@ -29,5 +29,6 @@ uuid.workspace = true
 halo-core-vault = { workspace = true, features = ["test-support"] }
 halo-ssh-testserver.workspace = true
 halo-vnc-testserver.workspace = true
+halo-rdp-testserver.workspace = true
 tempfile.workspace = true
 tokio.workspace = true
diff --git a/crates/ffi/src/graphical.rs b/crates/ffi/src/graphical.rs
index a06e3d0..bdc2284 100644
--- a/crates/ffi/src/graphical.rs
+++ b/crates/ffi/src/graphical.rs
@@ -13,6 +13,7 @@ use zeroize::Zeroizing;
 
 use crate::error::HaloError;
 use crate::halo_core::{ChangeSet, HaloCore};
+use crate::rdp::{resolve_rdp, RdpEnv};
 use crate::session::{
     env_error, host_of, is_password, openable, own_credential, save_typed, CredentialAnswer,
     SessionEvent,
@@ -77,18 +78,64 @@ impl From<InputEvent> for hs::InputEvent {
     }
 }
 
-/// One open VNC or Screen Sharing session. Dropping it closes the connection.
+/// How the app opens a graphical session: the view's size in pixels and the
+/// remote scale it wants (RDP), and the hardware keyboard's layout as a
+/// BCP-47 tag. VNC and Screen Sharing ignore all of it.
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct GraphicalOpen {
+    pub width: u32,
+    pub height: u32,
+    pub scale_percent: u32,
+    pub keyboard_layout: String,
+}
+
+/// One block of 16-bit interleaved PCM from the remote computer (RDP).
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct AudioChunk {
+    pub sample_rate: u32,
+    pub channels: u16,
+    pub pcm: Vec<u8>,
+}
+
+/// One open RDP, VNC or Screen Sharing session. Dropping it closes the connection.
 #[derive(uniffi::Object)]
 pub struct GraphicalSession {
     handle: hs::SessionHandle,
     fb: Arc<Framebuffer>,
+    /// RDP only: sound waiting for the app.
+    audio: Option<Arc<hs::AudioQueue>>,
+}
+
+impl Drop for GraphicalSession {
+    fn drop(&mut self) {
+        if let Some(audio) = &self.audio {
+            audio.close();
+        }
+    }
 }
 
 #[uniffi::export]
 impl GraphicalSession {
     /// The next event. After `Closed`, returns `Closed` again forever.
     pub async fn next_event(&self) -> SessionEvent {
-        self.handle.next_event().await.into()
+        let event = self.handle.next_event().await;
+        if matches!(event, hs::SessionEvent::Closed(_)) {
+            if let Some(audio) = &self.audio {
+                audio.close();
+            }
+        }
+        event.into()
+    }
+
+    /// The next block of sound (RDP with audio playing here). `None` once
+    /// the session has closed, and always for VNC and Screen Sharing.
+    pub async fn next_audio(&self) -> Option<AudioChunk> {
+        let audio = self.audio.as_ref()?;
+        audio.next().await.map(|c| AudioChunk {
+            sample_rate: c.sample_rate,
+            channels: c.channels,
+            pcm: c.pcm,
+        })
     }
 
     /// Answers a trust or insecure-connection prompt.
@@ -115,6 +162,9 @@ impl GraphicalSession {
 
     pub fn close(&self) {
         self.handle.close();
+        if let Some(audio) = &self.audio {
+            audio.close();
+        }
     }
 
     pub fn input(&self, event: InputEvent) {
@@ -294,30 +344,62 @@ impl VncEnvironment for GraphicalEnv {
 
 #[uniffi::export]
 impl HaloCore {
-    /// Opens a VNC or Screen Sharing connection by its endpoint id. The first
-    /// event is `State { Connecting }`; `DesktopResized` follows sign-in.
+    /// Opens an RDP, VNC or Screen Sharing connection by its endpoint id.
+    /// The first event is `State { Connecting }`; `DesktopResized` follows
+    /// sign-in. `view` sets RDP's first desktop size, scale and keyboard.
     pub fn open_graphical(
         self: Arc<Self>,
         endpoint_id: String,
+        view: GraphicalOpen,
     ) -> Result<Arc<GraphicalSession>, HaloError> {
         let endpoint = parse_id(&endpoint_id)?;
         let (host, protocol) = self.read(|tree, creds| {
             let host = host_of(tree, endpoint).ok_or_else(HaloError::not_found)?;
+            if let EffectiveSettings::Rdp(_) = openable(tree, host, endpoint)?.0.settings {
+                resolve_rdp(tree, creds, host, endpoint)?;
+                return Ok((host, Protocol::Rdp));
+            }
             let (_, protocol) = resolve_target(tree, creds, host, endpoint)?;
             Ok((host, protocol))
         })?;
+        let fb = Arc::new(Framebuffer::new(1, 1));
+        let manager = self.session_manager()?;
+        if protocol == Protocol::Rdp {
+            let env = Arc::new(RdpEnv {
+                core: Arc::downgrade(&self),
+                host,
+                endpoint,
+            });
+            let audio = Arc::new(hs::AudioQueue::default());
+            let open = hs::RdpOpen {
+                size: hs::RemoteSize {
+                    width: view.width,
+                    height: view.height,
+                    scale_percent: view.scale_percent,
+                },
+                keyboard: view.keyboard_layout,
+            };
+            let driver = hs::RdpDriver::new(env, fb.clone(), audio.clone(), open);
+            // The terminal size is unused by graphical drivers.
+            let handle = manager.open(driver, hs::TermSize::DEFAULT);
+            return Ok(Arc::new(GraphicalSession {
+                handle,
+                fb,
+                audio: Some(audio),
+            }));
+        }
         let env = Arc::new(GraphicalEnv {
             core: Arc::downgrade(&self),
             host,
             endpoint,
             protocol,
         });
-        let fb = Arc::new(Framebuffer::new(1, 1));
-        let handle = self
-            .session_manager()?
-            // The size is unused by the graphical driver.
-            .open(hs::VncDriver::new(env, fb.clone()), hs::TermSize::DEFAULT);
-        Ok(Arc::new(GraphicalSession { handle, fb }))
+        let handle = manager.open(hs::VncDriver::new(env, fb.clone()), hs::TermSize::DEFAULT);
+        Ok(Arc::new(GraphicalSession {
+            handle,
+            fb,
+            audio: None,
+        }))
     }
 }
 
@@ -361,6 +443,15 @@ mod tests {
         .unwrap()
     }
 
+    fn view() -> GraphicalOpen {
+        GraphicalOpen {
+            width: 640,
+            height: 480,
+            scale_percent: 100,
+            keyboard_layout: "en-US".into(),
+        }
+    }
+
     async fn next(s: &GraphicalSession) -> SessionEvent {
         loop {
             match tokio::time::timeout(Duration::from_secs(10), s.next_event())
@@ -380,7 +471,11 @@ mod tests {
     fn open_graphical_refuses_other_protocols() {
         let (_d, core) = unlocked_test_core();
         let (_, ssh) = add_host(&core, 22, Protocol::Ssh, None);
-        let err = core.clone().open_graphical(ssh.to_string()).err().unwrap();
+        let err = core
+            .clone()
+            .open_graphical(ssh.to_string(), view())
+            .err()
+            .unwrap();
         assert_eq!(err.kind(), ErrorKind::Invalid);
         let (_, vnc) = add_host(&core, 5900, Protocol::Vnc, None);
         let err = core
@@ -405,7 +500,10 @@ mod tests {
             },
         };
         let (_, endpoint) = add_host(&core, server.port(), Protocol::ScreenSharing, Some(saved));
-        let s = core.clone().open_graphical(endpoint.to_string()).unwrap();
+        let s = core
+            .clone()
+            .open_graphical(endpoint.to_string(), view())
+            .unwrap();
 
         let SessionEvent::InsecurePrompt {
             prompt_id, kind, ..
@@ -491,7 +589,10 @@ mod tests {
             .map_err(HaloError::from_repo)
         })
         .unwrap();
-        let s = core.clone().open_graphical(endpoint.to_string()).unwrap();
+        let s = core
+            .clone()
+            .open_graphical(endpoint.to_string(), view())
+            .unwrap();
         let SessionEvent::CredentialPrompt {
             prompt_id, kind, ..
         } = next(&s).await
@@ -535,6 +636,96 @@ mod tests {
         s.close();
     }
 
+    #[tokio::test(flavor = "multi_thread")]
+    async fn rdp_end_to_end_pins_the_certificate_and_plays_sound() {
+        use halo_rdp_testserver::{TestRdpConfig, TestRdpServer, PASSWORD, USER};
+        let server = TestRdpServer::start(TestRdpConfig::default()).await;
+        let (_d, core) = unlocked_test_core();
+        let saved = Credential {
+            id: Uuid::new_v4(),
+            name: "pc".into(),
+            username: USER.into(),
+            domain: None,
+            secret: CredentialSecret::Password {
+                password: SecretText::new(PASSWORD),
+            },
+        };
+        let (_, endpoint) = add_host(&core, server.port(), Protocol::Rdp, Some(saved));
+        let s = core
+            .clone()
+            .open_graphical(endpoint.to_string(), view())
+            .unwrap();
+
+        let SessionEvent::CertificatePrompt {
+            prompt_id,
+            kind,
+            subject,
+            ..
+        } = next(&s).await
+        else {
+            panic!("expected the certificate prompt");
+        };
+        assert_eq!(kind, crate::session::CertificateKind::New);
+        assert_eq!(subject, "CN=test-rdpd");
+        s.answer_trust(prompt_id, true);
+        assert_eq!(
+            next(&s).await,
+            SessionEvent::State {
+                state: SessionState::Connected
+            }
+        );
+        assert_eq!(
+            next(&s).await,
+            SessionEvent::DesktopResized {
+                width: 640,
+                height: 480
+            }
+        );
+        let pin = core
+            .with_repo(|repo, now| {
+                repo.find_pinned_cert("127.0.0.1", server.port(), now)
+                    .map_err(HaloError::from_repo)
+            })
+            .unwrap()
+            .expect("the certificate is pinned");
+        assert_eq!(pin.protocol, Protocol::Rdp);
+        assert_eq!(pin.subject, "CN=test-rdpd");
+
+        let chunk = tokio::time::timeout(Duration::from_secs(10), s.next_audio())
+            .await
+            .unwrap()
+            .expect("sound plays here by default");
+        assert_eq!((chunk.channels, chunk.sample_rate), (2, 44_100));
+
+        s.request_size(800, 600, 150);
+        loop {
+            if let SessionEvent::DesktopResized { width, height } = next(&s).await {
+                assert_eq!((width, height), (800, 600));
+                break;
+            }
+        }
+        assert_eq!(server.log().layouts, vec![(800, 600, Some(150))]);
+
+        s.close();
+        while tokio::time::timeout(Duration::from_secs(10), s.next_audio())
+            .await
+            .unwrap()
+            .is_some()
+        {}
+    }
+
+    #[tokio::test(flavor = "multi_thread")]
+    async fn vnc_has_no_sound() {
+        let (_d, core) = unlocked_test_core();
+        let (_, endpoint) = add_host(&core, 1, Protocol::Vnc, None);
+        let s = core
+            .clone()
+            .open_graphical(endpoint.to_string(), view())
+            .unwrap();
+        assert_eq!(s.next_audio().await, None);
+        s.close();
+    }
+
     fn password(name: &str) -> Credential {
         Credential {
             id: Uuid::new_v4(),
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index 42a4468..f69dc2e 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -12,13 +12,14 @@ mod graphical;
 mod halo_core;
 mod inspector;
 mod keys;
+mod rdp;
 mod session;
 mod tree;
 
 pub use credentials::{CredKindTag, CredentialInput, CredentialRow, CredentialUpdate, SecretInput};
 pub use error::{ErrorKind, HaloError};
 pub use fb::{halo_fb_ack_epoch, halo_fb_lock, halo_fb_release, halo_fb_unlock, HaloFb, HaloRect};
-pub use graphical::{GraphicalSession, InputEvent, MouseButton};
+pub use graphical::{AudioChunk, GraphicalOpen, GraphicalSession, InputEvent, MouseButton};
 pub use halo_core::{
     ChangeSet, CoreListener, CoreStatus, HaloCore, KeyHandoff, NewVaultInfo, VaultState,
 };
@@ -28,7 +29,7 @@ pub use inspector::{
 };
 pub use keys::SshPublicKeyInfo;
 pub use session::{
-    CloseReason, CredentialAnswer, CredentialPromptKind, InsecureKind, KbdQuestion, NetworkKind,
-    PromptReason, SessionEvent, SessionState, SshSession, TrustKind,
+    CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, InsecureKind,
+    KbdQuestion, NetworkKind, PromptReason, SessionEvent, SessionState, SshSession, TrustKind,
 };
 pub use tree::{EndpointRow, NodeKindTag, NodeRow, Position, ProtocolTag, SearchHit};
```

- [ ] **Step 3: Run the FFI tests.**

Run: `cargo test -p halo-ffi graphical`
Expected: 7 tests pass, including `rdp_end_to_end_pins_the_certificate_and_plays_sound` and `vnc_has_no_sound`.

- [ ] **Step 4: Check the app's build pulls in no aws-lc or OpenSSL.**

Run: `cargo tree -p halo-ffi -e normal -i aws-lc-sys; cargo tree -p halo-ffi -e normal -i openssl-sys`
Expected: both print nothing to stdout (`nothing to print` or `did not match any packages` on stderr).

- [ ] **Step 5: Run the gate.** All four commands in Global Constraints. Expected: clean, and `cargo test --workspace --locked` reports 403 tests passing in total (add up the `test result` lines).

- [ ] **Step 6: Commit.**

```bash
git add -A
git commit -m "feat(ffi): RDP in open_graphical, certificate prompts, pinned certs and next_audio"
```

---

### Task 10: Golden frames — the `capture` feature and replay

**Files:**
- Create: `crates/proto-rdp/src/capture.rs`, `crates/proto-rdp/tests/capture.rs`, `crates/proto-rdp/tests/golden.rs`, `crates/proto-rdp/examples/replay.rs`, `crates/proto-rdp/examples/record.rs`
- Modify: `crates/proto-rdp/Cargo.toml`, `crates/proto-rdp/src/lib.rs`, `crates/proto-rdp/src/connect.rs`, `crates/proto-rdp/src/session.rs`

**Interfaces:**
- **Produces:**
  - The `proto-rdp` feature `capture`: with `HALO_RDP_CAPTURE=<file>` set, a session records its fast-path updates (bulk compression is turned off while recording, so each frame decodes on its own).
  - `capture::replay(bytes) -> (w, h, bgra)`, `capture::image_hash(pixels)`, `capture::Header`, `capture::record(frame)`.
  - `tests/golden.rs`, which replays every `tests/fixtures/*.hrdpcap` against its `.sha256`, and the `replay` example that prints a recording's hash.

The spec's golden fixtures come from your Windows 11 Pro host. This task builds the recorder and replayer and proves them on the test server; Step 5 records the real fixtures with you present.

- [ ] **Step 1: Recording and replay.**

Create `crates/proto-rdp/src/capture.rs`:

```rust
//! Golden-frame recordings (spec §10): the fast-path updates of a session,
//! decrypted and uncompressed, replayed into IronRDP's decoder in tests.
//!
//! Format: `HRDPCAP1`, then u16 LE width, height, io channel, user channel,
//! u32 LE share id, then records of u32 LE length + one fast-path frame.
//! Recordings start after sign-in, so they hold no credentials; what was on
//! the screen is in them, so capture a desktop with nothing private on it.
//!
//! The recorder is only built with the `capture` feature, which the app
//! never enables.

use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_pdu::Action;
use ironrdp_session::image::DecodedImage;
use ironrdp_session::ActiveStageBuilder;
use ironrdp_svc::StaticChannelSet;
use sha2::{Digest, Sha256};

pub const MAGIC: &[u8; 8] = b"HRDPCAP1";

/// What the decoder needs to know about the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub width: u16,
    pub height: u16,
    pub io_channel_id: u16,
    pub user_channel_id: u16,
    pub share_id: u32,
}

impl Header {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        for v in [
            self.width,
            self.height,
            self.io_channel_id,
            self.user_channel_id,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&self.share_id.to_le_bytes());
        out
    }
}

/// One record: a length and a fast-path frame.
pub fn record(frame: &[u8]) -> Vec<u8> {
    let mut out = (frame.len() as u32).to_le_bytes().to_vec();
    out.extend_from_slice(frame);
    out
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// The final image of a recording, as BGRA rows `width * 4` bytes apart.
pub fn replay(bytes: &[u8]) -> Result<(u16, u16, Vec<u8>), String> {
    if bytes.get(..8) != Some(MAGIC.as_slice()) {
        return Err("not a Halo RDP recording".into());
    }
    let header = (|| {
        Some(Header {
            width: u16_at(bytes, 8)?,
            height: u16_at(bytes, 10)?,
            io_channel_id: u16_at(bytes, 12)?,
            user_channel_id: u16_at(bytes, 14)?,
            share_id: u32_at(bytes, 16)?,
        })
    })()
    .ok_or("truncated header")?;
    let mut stage = ActiveStageBuilder {
        static_channels: StaticChannelSet::new(),
        user_channel_id: header.user_channel_id,
        io_channel_id: header.io_channel_id,
        message_channel_id: None,
        share_id: header.share_id,
        compression_type: None,
        enable_server_pointer: true,
        pointer_software_rendering: false,
    }
    .build();
    let mut image = DecodedImage::new(PixelFormat::BgrA32, header.width, header.height);
    let mut i = 20;
    while i < bytes.len() {
        let len = u32_at(bytes, i).ok_or("truncated record")? as usize;
        let frame = bytes.get(i + 4..i + 4 + len).ok_or("truncated record")?;
        stage
            .process(&mut image, Action::FastPath, frame, None)
            .map_err(|e| e.to_string())?;
        i += 4 + len;
    }
    Ok((header.width, header.height, image.data().to_vec()))
}

/// SHA-256 of a replayed image, in lowercase hex.
pub fn image_hash(pixels: &[u8]) -> String {
    Sha256::digest(pixels)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Appends a session's fast-path frames to a file. Errors stop recording.
#[cfg(feature = "capture")]
pub(crate) struct Recorder(Option<std::fs::File>);

#[cfg(feature = "capture")]
impl Recorder {
    /// Where to record, from `HALO_RDP_CAPTURE`; also turns bulk
    /// compression off, so each frame decodes on its own.
    pub(crate) fn path() -> Option<std::path::PathBuf> {
        std::env::var_os("HALO_RDP_CAPTURE").map(Into::into)
    }

    pub(crate) fn start(header: Header) -> Option<Self> {
        use std::io::Write as _;
        let mut file = std::fs::File::create(Self::path()?).ok()?;
        file.write_all(&header.encode()).ok()?;
        Some(Self(Some(file)))
    }

    pub(crate) fn frame(&mut self, frame: &[u8]) {
        use std::io::Write as _;
        if let Some(file) = &mut self.0 {
            if file.write_all(&record(frame)).is_err() {
                self.0 = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_recording_is_a_black_image() {
        let header = Header {
            width: 4,
            height: 2,
            io_channel_id: 1003,
            user_channel_id: 1007,
            share_id: 0x1_03ea,
        };
        let (w, h, px) = replay(&header.encode()).unwrap();
        assert_eq!((w, h, px.len()), (4, 2, 32));
        assert_eq!(image_hash(&px).len(), 64);
    }

    #[test]
    fn junk_is_refused() {
        assert!(replay(b"nope").is_err());
        let mut truncated = Header {
            width: 1,
            height: 1,
            io_channel_id: 0,
            user_channel_id: 0,
            share_id: 0,
        }
        .encode();
        truncated.extend_from_slice(&record(&[1, 2, 3])[..5]);
        assert!(replay(&truncated).is_err());
    }
}
```

Create `crates/proto-rdp/tests/capture.rs`:

```rust
//! A recording replays to the frame the live session showed. Its own test
//! binary, since recording is switched on by an environment variable.
#![cfg(feature = "capture")]

use std::sync::Arc;
use std::time::Duration;

use halo_framebuffer::Framebuffer;
use halo_proto_rdp::capture::{image_hash, replay};
use halo_proto_rdp::display::DisplayRequest;
use halo_proto_rdp::{connect, ConnectParams, RdpCredential};
use halo_rdp_testserver::{pattern, TestRdpConfig, TestRdpServer, PASSWORD, USER};
use zeroize::Zeroizing;

#[tokio::test]
async fn a_recording_replays_to_the_same_frame() {
    let dir = std::env::temp_dir().join(format!("halo-capture-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("session.hrdpcap");
    std::env::set_var("HALO_RDP_CAPTURE", &path);

    let server = TestRdpServer::start(TestRdpConfig::default()).await;
    let mut params = ConnectParams::new("127.0.0.1", server.port());
    params.desktop = DisplayRequest::fit(320, 200, 100);
    let credential = RdpCredential::new(USER, "", Zeroizing::new(PASSWORD.into()));
    let connected = connect(&params)
        .await
        .unwrap()
        .sign_in(Some(&credential))
        .await
        .unwrap();
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (reader, writer) = connected.start(fb.clone());
    let want = pattern(320, 200);
    let shows = || {
        fb.size() == (320, 200)
            && fb.write(|px| {
                (0..200).all(|y| {
                    (0..320).all(|x| {
                        let i = (y * 320 + x) as usize * 4;
                        px.pixel(x, y)[..3] == want[i..i + 3]
                    })
                })
            })
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        while !shows() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the pattern never showed");
    writer.close().await;
    drop(reader);
    tokio::time::sleep(Duration::from_millis(200)).await;

    let (w, h, px) = replay(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!((w, h), (320, 200));
    let opaque: Vec<u8> = want
        .chunks(4)
        .flat_map(|p| [p[0], p[1], p[2], 0xff])
        .collect();
    let replayed: Vec<u8> = px
        .chunks(4)
        .flat_map(|p| [p[0], p[1], p[2], 0xff])
        .collect();
    assert_eq!(image_hash(&replayed), image_hash(&opaque));
    std::fs::remove_dir_all(&dir).unwrap();
}
```

Create `crates/proto-rdp/tests/golden.rs`:

```rust
//! Golden frames: recordings of real Windows sessions (spec §10), replayed
//! into the decoder. Each `tests/fixtures/<name>.hrdpcap` has a
//! `<name>.sha256` with the replayed image's hash.

use std::path::Path;

use halo_proto_rdp::capture::{image_hash, replay};

#[test]
fn recordings_replay_to_their_golden_hashes() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return; // No recordings yet.
    };
    let mut checked = 0;
    for entry in entries {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "hrdpcap") {
            continue;
        }
        let want = std::fs::read_to_string(path.with_extension("sha256"))
            .unwrap_or_else(|_| panic!("{} has no .sha256", path.display()));
        let (_, _, px) = replay(&std::fs::read(&path).unwrap())
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(image_hash(&px), want.trim(), "{}", path.display());
        checked += 1;
    }
    eprintln!("{checked} golden recordings checked");
}
```

Create `crates/proto-rdp/examples/replay.rs`:

```rust
//! Prints the hash a recording replays to, for its `.sha256` file:
//! `cargo run -p halo-proto-rdp --example replay -- <file.hrdpcap>`.

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: replay <file.hrdpcap>");
    let bytes = std::fs::read(&path).expect("read the recording");
    let (w, h, px) = halo_proto_rdp::capture::replay(&bytes).expect("replay");
    println!("{}", halo_proto_rdp::capture::image_hash(&px));
    eprintln!("{w}x{h}, {} bytes recorded", bytes.len());
}
```

Create `crates/proto-rdp/examples/record.rs`:

```rust
//! Records a golden-frame fixture from a real Windows session:
//! `cargo run -p halo-proto-rdp --features capture --example record -- <out.hrdpcap> <16|32> [seconds]`.
//!
//! The host and sign-in come from `~/.config/halo-spikes/.env`
//! (`HALO_RDP_HOST`, `HALO_RDP_USER`, `HALO_RDP_PASSWORD`, optionally
//! `HALO_RDP_PORT`), so no secret is typed or printed. Prints the
//! certificate's fingerprint, which is not a secret.

use std::sync::Arc;
use std::time::Duration;

use halo_framebuffer::Framebuffer;
use halo_proto_rdp::display::DisplayRequest;
use halo_proto_rdp::{connect, Audio, ConnectParams, RdpCredential};
use zeroize::Zeroizing;

fn env_file() -> std::collections::HashMap<String, String> {
    let home = std::env::var("HOME").expect("HOME");
    let text = std::fs::read_to_string(format!("{home}/.config/halo-spikes/.env")).expect(
        "~/.config/halo-spikes/.env with HALO_RDP_HOST, HALO_RDP_USER and HALO_RDP_PASSWORD",
    );
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().trim_matches('"').to_owned()))
        .collect()
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let out = args
        .next()
        .expect("usage: record <out.hrdpcap> <16|32> [seconds]");
    let bpp: u32 = args
        .next()
        .and_then(|b| b.parse().ok())
        .expect("bpp: 16 or 32");
    let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(5);
    let env = env_file();
    let get = |k: &str| {
        env.get(k)
            .cloned()
            .unwrap_or_else(|| panic!("{k} missing from the .env"))
    };
    // The recorder reads this when the session starts.
    std::env::set_var("HALO_RDP_CAPTURE", &out);

    let mut params = ConnectParams::new(
        get("HALO_RDP_HOST"),
        env.get("HALO_RDP_PORT")
            .and_then(|p| p.parse().ok())
            .unwrap_or(3389),
    );
    params.desktop = DisplayRequest::fit(1920, 1080, 100);
    params.color_depth = bpp;
    params.audio = Audio::Off;
    params.clipboard = false;
    let hs = connect(&params).await.expect("connect");
    let cert = hs.certificate();
    eprintln!("certificate {} ({})", cert.sha256, cert.subject);
    let credential = RdpCredential::new(
        &get("HALO_RDP_USER"),
        "",
        Zeroizing::new(get("HALO_RDP_PASSWORD")),
    );
    let connected = hs.sign_in(Some(&credential)).await.expect("sign in");
    let (w, h) = connected.desktop_size();
    eprintln!("recording {w}x{h} at {bpp} bpp for {secs} s into {out}");
    let (reader, writer) = connected.start(Arc::new(Framebuffer::new(1, 1)));
    tokio::time::sleep(Duration::from_secs(secs)).await;
    writer.close().await;
    drop(reader);
    tokio::time::sleep(Duration::from_millis(500)).await;
    eprintln!("done");
}
```

- [ ] **Step 2: The feature, and the recorder in the session.**

Apply:

```diff
diff --git a/crates/proto-rdp/Cargo.toml b/crates/proto-rdp/Cargo.toml
index 81b7af2..dfea124 100644
--- a/crates/proto-rdp/Cargo.toml
+++ b/crates/proto-rdp/Cargo.toml
@@ -26,7 +26,16 @@ ironrdp-dvc = "=0.9.0"
 ironrdp-displaycontrol = "=0.9.0"
 ironrdp-cliprdr = "=0.8.0"
 ironrdp-rdpsnd = "=0.10.0"
+ironrdp-svc = "=0.9.0"
+
+[features]
+# Records sessions for golden-frame tests (see `capture`). Never in the app.
+capture = []
 
 [dev-dependencies]
 halo-rdp-testserver.workspace = true
 rcgen = { version = "0.13", default-features = false, features = ["ring", "pem"] }
+
+[[example]]
+name = "record"
+required-features = ["capture"]
diff --git a/crates/proto-rdp/src/connect.rs b/crates/proto-rdp/src/connect.rs
index 5848aa7..1ceb7e6 100644
--- a/crates/proto-rdp/src/connect.rs
+++ b/crates/proto-rdp/src/connect.rs
@@ -166,6 +166,16 @@ impl Connected {
     }
 }
 
+/// K64 bulk compression, except while recording a capture: each recorded
+/// frame must decode on its own.
+fn compression() -> Option<CompressionType> {
+    #[cfg(feature = "capture")]
+    if crate::capture::Recorder::path().is_some() {
+        return None;
+    }
+    Some(CompressionType::K64)
+}
+
 fn config(params: &ConnectParams) -> Result<ironrdp_connector::Config, RdpError> {
     let codecs: &[&str] = if params.color_depth == 32 {
         &["remotefx:on"]
@@ -221,7 +231,7 @@ fn config(params: &ConnectParams) -> Result<ironrdp_connector::Config, RdpError>
         performance_flags: PerformanceFlags::default(),
         license_cache: None,
         timezone_info: Default::default(),
-        compression_type: Some(CompressionType::K64),
+        compression_type: compression(),
         enable_server_pointer: true,
         pointer_software_rendering: false,
         multitransport_flags: None,
diff --git a/crates/proto-rdp/src/lib.rs b/crates/proto-rdp/src/lib.rs
index dfad6b6..22a7892 100644
--- a/crates/proto-rdp/src/lib.rs
+++ b/crates/proto-rdp/src/lib.rs
@@ -2,6 +2,7 @@
 //! NLA sign-in, and a session that decodes into a shared framebuffer.
 #![forbid(unsafe_code)]
 
+pub mod capture;
 pub mod cert;
 pub mod clipboard;
 pub mod connect;
diff --git a/crates/proto-rdp/src/session.rs b/crates/proto-rdp/src/session.rs
index e9b628d..acada37 100644
--- a/crates/proto-rdp/src/session.rs
+++ b/crates/proto-rdp/src/session.rs
@@ -315,7 +315,17 @@ impl Connected {
             pointer_software_rendering: result.pointer_software_rendering,
         }
         .build();
+        #[cfg(feature = "capture")]
+        let recorder = crate::capture::Recorder::start(crate::capture::Header {
+            width,
+            height,
+            io_channel_id: result.io_channel_id,
+            user_channel_id: result.user_channel_id,
+            share_id: result.share_id,
+        });
         let mut worker = Worker {
+            #[cfg(feature = "capture")]
+            recorder,
             stage,
             image: DecodedImage::new(PixelFormat::BgrA32, width, height),
             fb,
@@ -359,6 +369,8 @@ impl Connected {
 }
 
 struct Worker {
+    #[cfg(feature = "capture")]
+    recorder: Option<crate::capture::Recorder>,
     stage: ActiveStage,
     image: DecodedImage,
     fb: Arc<Framebuffer>,
@@ -443,6 +455,10 @@ impl Worker {
             self.reactivate_step(frame)?;
             return Ok(true);
         }
+        #[cfg(feature = "capture")]
+        if let (Some(r), Action::FastPath) = (&mut self.recorder, action) {
+            r.frame(frame);
+        }
         let outputs = self
             .stage
             .process(&mut self.image, action, frame, None)
```

- [ ] **Step 3: Record a test-server session and replay it.**

Run: `cargo clippy -p halo-proto-rdp --all-targets --features capture -- -D warnings && cargo test -p halo-proto-rdp --features capture --test capture`
Expected: clean, and `a_recording_replays_to_the_same_frame` passes.

- [ ] **Step 4: Run the gate.** All four commands in Global Constraints. Expected: clean, and `cargo test --workspace --locked` reports 406 tests passing in total (add up the `test result` lines).

- [ ] **Step 5: Record the Windows fixtures (with the user).**

This step needs the Windows 11 Pro host and the user. The `record` example reads the host and sign-in from `~/.config/halo-spikes/.env` (`HALO_RDP_HOST`, `HALO_RDP_USER`, `HALO_RDP_PASSWORD`, optionally `HALO_RDP_PORT`), so nothing secret is typed, printed or put on a command line. If the file doesn't exist, ask the user to create it; if they can't now, skip this step and say so in the task report (the golden test passes with no recordings).

1. Ask the user to sign in on the PC and leave a plain desktop with nothing private on it, then to move a window around while each recording runs.
2. Record at 32 bpp (RemoteFX) and at 16 bpp (interleaved and planar):
   ```bash
   mkdir -p crates/proto-rdp/tests/fixtures
   cargo run -p halo-proto-rdp --features capture --example record -- crates/proto-rdp/tests/fixtures/win11-32bpp.hrdpcap 32 5
   cargo run -p halo-proto-rdp --features capture --example record -- crates/proto-rdp/tests/fixtures/win11-16bpp.hrdpcap 16 5
   ```
   Each prints the certificate's fingerprint, the desktop size, and `done`. Signing in from Halo signs the user out of the PC's own screen; that's expected.
3. Record each one's hash:
   ```bash
   for f in crates/proto-rdp/tests/fixtures/*.hrdpcap; do cargo run -q -p halo-proto-rdp --example replay -- $f > ${f%.hrdpcap}.sha256; done
   ```
4. `cargo test -p halo-proto-rdp --test golden -- --nocapture` passes and prints `2 golden recordings checked`.
5. Note both files' sizes in the task report. If the 32 bpp one isn't clearly smaller than the 16 bpp one, Windows didn't use RemoteFX: say so (spec §12, first risk).

- [ ] **Step 6: Commit.**

```bash
git add -A
git commit -m "test(proto-rdp): capture feature, replay and golden-frame tests"
```

---

### Task 11: XCFramework, Swift updates, API record, CI and docs

**Files:**
- Create: `docs/superpowers/plans/2026-10-27-halo-ffi-rdp-swift-api.txt`
- Modify: `app/project.yml`, `app/Halo/Sessions/SessionStore.swift`, `app/Halo/Sessions/SessionTab.swift`, `app/Halo/Sessions/TabPhase.swift`, `app/HaloTests/SessionModelTests.swift`, `.gitea/workflows/ci.yml`, `docs/superpowers/specs/2026-10-27-halo-rdp-design.md`, `docs/superpowers/2026-10-20-core-foundation-followups.md`

**Interfaces:**
- **Produces:** an app that builds against the new FFI (RDP still can't be opened from the UI; Plan E2 does that), the Swift API record for Plan E2, CI building `test-rdpd` and running the capture round trip, and the spec's "Changes made while planning E1".

- [ ] **Step 1: Build the XCFramework.**

Run: `scripts/build-xcframework.sh`
Expected: it ends with `built …/HaloCore.xcframework`. This is the first time the IronRDP crates build for iOS: expect a few extra minutes.

- [ ] **Step 2: Keep the app building.** The app now links `libz`, which IronRDP's sign-in needs (see Deviations). VNC ignores the new `GraphicalOpen`; a certificate prompt can't reach the app until E2 lets RDP connect.

Apply:

```diff
diff --git a/app/Halo/Sessions/SessionStore.swift b/app/Halo/Sessions/SessionStore.swift
index 15ee99a..df71270 100644
--- a/app/Halo/Sessions/SessionStore.swift
+++ b/app/Halo/Sessions/SessionStore.swift
@@ -110,7 +110,9 @@ final class SessionStore {
                 graphics.update(settings: settings)
                 tab.viewOnly = settings.viewOnly
                 tab.sendsClipboard = settings.clipboard
-                tab.attach(.graphical(try core.openGraphical(endpointId: tab.endpointId)))
+                // VNC and Screen Sharing ignore the view; Plan E2 fills it in for RDP.
+                let view = GraphicalOpen(width: 0, height: 0, scalePercent: 100, keyboardLayout: "")
+                tab.attach(.graphical(try core.openGraphical(endpointId: tab.endpointId, view: view)))
             } else if let terminal = tab.terminal {
                 terminal.update(appearance: TerminalAppearance(model: model))
                 tab.attach(.ssh(try core.openSsh(endpointId: tab.endpointId,
diff --git a/app/Halo/Sessions/SessionTab.swift b/app/Halo/Sessions/SessionTab.swift
index d0c43ff..cc1bb0e 100644
--- a/app/Halo/Sessions/SessionTab.swift
+++ b/app/Halo/Sessions/SessionTab.swift
@@ -97,7 +97,9 @@ final class SessionTab: Identifiable {
         let graphics = GraphicalController(settings: settings)
         self.graphics = graphics
         graphics.onInput = { [weak self] event in self?.graphical?.input(event: event) }
-        graphics.onRequestSize = { [weak self] w, h in self?.graphical?.requestSize(width: w, height: h) }
+        graphics.onRequestSize = { [weak self] w, h in
+            self?.graphical?.requestSize(width: w, height: h, scalePercent: 100)
+        }
         graphics.onClipboard = { [weak self] text in self?.graphical?.sendClipboard(text: text) }
         graphics.onCaptureStarted = { [weak self] in self?.keyboardHint = true }
         graphics.onKeyboardChanged = { [weak self] focused in self?.hasKeyboard = focused }
@@ -167,6 +169,8 @@ final class SessionTab: Identifiable {
             notice = message
         case .insecurePrompt(let id, let host, let port, let kind):
             prompt = .insecure(promptId: id, host: host, port: port, kind: kind)
+        case .certificatePrompt:
+            break // RDP only; Plan E2 adds its sheet, and RDP can't be opened before then.
         case .desktopResized(let width, let height):
             graphics?.desktopResized(width: width, height: height)
         case .cursor(let width, let height, let hotspotX, let hotspotY, let rgba):
diff --git a/app/Halo/Sessions/TabPhase.swift b/app/Halo/Sessions/TabPhase.swift
index 0b45e90..ca6a2a7 100644
--- a/app/Halo/Sessions/TabPhase.swift
+++ b/app/Halo/Sessions/TabPhase.swift
@@ -112,8 +112,14 @@ extension CloseReason {
             if let message { "Sign-in to \(host) failed: \(message)" } else { "Sign-in to \(host) failed." }
         case .trustRejected, .hostKeyChanged: "Not connected: the host key wasn't trusted."
         case .unsupported(let what): "\(host) needs something Halo doesn't support yet: \(what)"
-        case .remoteClosed(let status):
-            if let status, status != 0 { "Session ended (exit status \(status))." } else { "Session ended." }
+        case .remoteClosed(let status, let message):
+            if let message {
+                message
+            } else if let status, status != 0 {
+                "Session ended (exit status \(status))."
+            } else {
+                "Session ended."
+            }
         case .userClosed: "Not connected."
         case .internal: "Something went wrong in Halo."
         }
diff --git a/app/HaloTests/SessionModelTests.swift b/app/HaloTests/SessionModelTests.swift
index 32c2a2e..f86444c 100644
--- a/app/HaloTests/SessionModelTests.swift
+++ b/app/HaloTests/SessionModelTests.swift
@@ -30,8 +30,11 @@ final class SessionModelTests: XCTestCase {
         XCTAssertEqual(CloseReason.authFailed(message: nil).message(host: "db01"), "Sign-in to db01 failed.")
         XCTAssertEqual(CloseReason.authFailed(message: "too many viewers").message(host: "db01"),
                        "Sign-in to db01 failed: too many viewers")
-        XCTAssertEqual(CloseReason.remoteClosed(exitStatus: 0).message(host: "db01"), "Session ended.")
-        XCTAssertEqual(CloseReason.remoteClosed(exitStatus: 3).message(host: "db01"), "Session ended (exit status 3).")
+        XCTAssertEqual(CloseReason.remoteClosed(exitStatus: 0, message: nil).message(host: "db01"), "Session ended.")
+        XCTAssertEqual(CloseReason.remoteClosed(exitStatus: 3, message: nil).message(host: "db01"),
+                       "Session ended (exit status 3).")
+        XCTAssertEqual(CloseReason.remoteClosed(exitStatus: nil, message: "You signed out of Windows.")
+            .message(host: "pc01"), "You signed out of Windows.")
         XCTAssertTrue(CloseReason.network(kind: .refused).offersEdit)
         XCTAssertFalse(CloseReason.network(kind: .lost).offersEdit)
         XCTAssertTrue(CloseReason.authFailed(message: nil).offersEdit)
diff --git a/app/project.yml b/app/project.yml
index c65862a..40ac0d4 100644
--- a/app/project.yml
+++ b/app/project.yml
@@ -32,6 +32,8 @@ targets:
         embed: false
       # Rust's getrandom calls SecRandomCopyBytes; staticlibs don't carry the link directive.
       - sdk: Security.framework
+      # IronRDP's sign-in (sspi's smart-card support) links C zlib through flate2.
+      - sdk: libz.tbd
       - package: SwiftTerm
     settings:
       base:
```

- [ ] **Step 3: Build and test the app.**

Run:
```bash
xcodegen generate --spec app/project.yml
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
```
Expected: both builds succeed with no `warning:` or `error:` lines from `app/Halo/`, and the macOS unit tests pass (tests that need `test-sshd` or `test-vncd` skip when those aren't running).

- [ ] **Step 4: Record the Swift API for Plan E2.**

Run:
```bash
grep -nE "^(public |open )?(func|class|struct|enum|protocol|extension|init)|^\s+(public )?(func|var|let|case|init)" app/Generated/halo_ffi.swift \
  | grep -iE "GraphicalOpen|openGraphical|AudioChunk|nextAudio|requestSize|CertificateKind|certificatePrompt|remoteClosed|sampleRate|scalePercent|keyboardLayout|oldSha256" \
  | grep -v FfiConverter > docs/superpowers/plans/2026-10-27-halo-ffi-rdp-swift-api.txt
wc -l < docs/superpowers/plans/2026-10-27-halo-ffi-rdp-swift-api.txt
```
Expected: about 30 lines, including `func openGraphical(endpointId: String, view: GraphicalOpen) throws  -> GraphicalSession` and `func nextAudio() async  -> AudioChunk?`. If either is missing, fix the `grep`; don't hand-edit the result.

- [ ] **Step 5: CI and docs.** The spec's new §13 lists this plan's Deviations word for word.

Apply:

```diff
diff --git a/.gitea/workflows/ci.yml b/.gitea/workflows/ci.yml
index 9649413..6adf47e 100644
--- a/.gitea/workflows/ci.yml
+++ b/.gitea/workflows/ci.yml
@@ -15,6 +15,9 @@ jobs:
       - run: cargo fmt --all --check
       - run: cargo clippy --workspace --all-targets -- -D warnings
       - run: cargo test --workspace
+      # Golden-frame recordings: record a test-server session and replay it.
+      - run: cargo clippy -p halo-proto-rdp --all-targets --features capture -- -D warnings
+      - run: cargo test -p halo-proto-rdp --features capture --test capture
 
   apple:
     needs: rust
@@ -42,10 +45,11 @@ jobs:
           key: apple-${{ hashFiles('Cargo.lock') }}
       - name: Build XCFramework
         run: scripts/build-xcframework.sh
-      - name: Build test-sshd and test-vncd
+      - name: Build test-sshd, test-vncd and test-rdpd
         run: |
           export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
-          cargo build --locked -p halo-ssh-testserver --bin test-sshd -p halo-vnc-testserver --bin test-vncd
+          cargo build --locked -p halo-ssh-testserver --bin test-sshd -p halo-vnc-testserver --bin test-vncd \
+            -p halo-rdp-testserver --bin test-rdpd
       - name: Start test-sshd and test-vncd
         # UI and session tests sign in to them (the simulator shares this network): test-sshd on
         # 127.0.0.1:2222, test-vncd on 127.0.0.1:5959 with the log the UI tests read on 5960.
diff --git a/docs/superpowers/2026-10-20-core-foundation-followups.md b/docs/superpowers/2026-10-20-core-foundation-followups.md
index b2e6816..7f7c97c 100644
--- a/docs/superpowers/2026-10-20-core-foundation-followups.md
+++ b/docs/superpowers/2026-10-20-core-foundation-followups.md
@@ -8,7 +8,7 @@ These were found by the per-task and whole-branch reviews of `feat/core-foundati
 - **Restore vs sync state.** `restore_snapshot` brings back old `remote_version` values and an old outbox. Decide how restore interacts with the next pull. Also take a "pre-restore" snapshot before replacing the database.
 - **Breaking cycles.** Nodes whose parents form a loop show neither as root children nor as orphans. The merge must break cycles as the spec (§3) describes, and the UI should show any that remain under "Unfiled".
 - **Remote apply path.** `put_local` always adds the record to the outbox. Applying remote records needs a path that doesn't.
-- **Purge Trash after 30 days**. Sync `KnownHost` and `InsecureAck` records (stored since Plans C1 and D1) and add `PinnedCert`.
+- **Purge Trash after 30 days**. Sync `KnownHost`, `InsecureAck` and `PinnedCert` records (stored since Plans C1, D1 and E1).
 
 ## Before the App Shell plan exposes vault creation
 - **Header MAC.** Authenticate the whole header, not just the wraps. Today tampering can't downgrade or bypass anything, but a MAC would detect it directly.
@@ -49,3 +49,8 @@ These were found by the per-task and whole-branch reviews of `feat/core-foundati
   - Restoring from a corrupt snapshot.
   - The `UnsupportedVersion` path.
 - **CI:** use `--locked`, add caching, and add an MSRV job.
+
+## RDP (from Plan E1)
+- **Audio "Remote".** Needs IronRDP to let a client set `INFO_REMOTECONSOLEAUDIO`; until then it behaves as Off.
+- **`ironrdp-server` from git.** Move `rdp-testserver` to crates.io once IronRDP publishes a server for the release `proto-rdp` uses.
+- **zlib.** If VNC's CPU use rises with Apple's zlib, give `flate2`'s C backend `libz-rs-sys` symbols instead of the system library.
diff --git a/docs/superpowers/specs/2026-10-27-halo-rdp-design.md b/docs/superpowers/specs/2026-10-27-halo-rdp-design.md
index dec2171..9ea2469 100644
--- a/docs/superpowers/specs/2026-10-27-halo-rdp-design.md
+++ b/docs/superpowers/specs/2026-10-27-halo-rdp-design.md
@@ -413,3 +413,19 @@ Each plan is written from code that has already been drafted and verified, then
 - **Bandwidth on cellular** stays high until GFX/AVC lands (parent §10). Low resolution and Audio Off are the user's levers until then.
 - **`ironrdp-server` as a test server** may not encode every path the client must decode. The golden fixtures cover real Windows output.
 - **The Windows certificate renews about every six months.** The expiry hint keeps that from looking like an attack, but the user still confirms each renewal.
+
+## 13. Changes made while planning E1
+
+- **IronRDP versions.** `proto-rdp` uses the crates.io release of 2026-10-23 (`ironrdp-connector` 0.11, `-session` 0.12, `-tokio` 0.11, `-pdu` 0.10, `-graphics` 0.10, `-svc`, `-dvc` and `-displaycontrol` 0.9, `-cliprdr` 0.8, `-rdpsnd` 0.10, `-input` 0.8, `-core` 0.3), each pinned with `=`. The spike's versions can't share a workspace with `russh`: their `picky` pins a release candidate of `curve25519-dalek`.
+- **The test server comes from git.** `ironrdp-server` for that release was never published (crates.io's 0.13.0 is a release behind, and Cargo allows only one `picky` 7.0.0-rc per workspace), so `rdp-testserver` takes it from the release's commit, `e899a8261170063ef995e6d337ea873da2e449e2`. It's a test-only crate; it pulls in aws-lc, which never reaches the app (`cargo tree -p halo-ffi -e normal` has none).
+- **Rustls always gets ring by name**, because test builds link aws-lc too. For the same reason the test server builds its own TLS acceptor rather than IronRDP's `make_acceptor`.
+- **The app links the system `libz`.** IronRDP's connector always enables `sspi`'s smart-card support, whose `winscard` turns on `flate2`'s C zlib backend. Cargo unifies the feature, so VNC's ZRLE inflation also moves from `zlib-rs` to Apple's zlib. The VNC checklist's CPU measurement covers it.
+- **Audio "Remote" behaves as Off for now.** IronRDP 0.11's connector can't set `INFO_REMOTECONSOLEAUDIO`, so Remote opens no sound channel and Windows plays nothing.
+- **No byte budget on the session queue.** A frame is at most 64 KiB, so the reader's 64-message queue to the `halo-rdp-session` thread bounds memory on its own.
+- **A prompt drops the connection.** After a certificate or credential prompt, the driver connects again and checks the certificate is the one just accepted, as VNC does for sign-in.
+- **Windows' reasons for ending a session** reach Halo only as IronRDP's description text, so the known codes are matched by it. Unknown codes, licensing errors included, close as `RemoteClosed` with no message rather than `Unsupported`.
+- **`GraphicalOpen`** carries the first size, scale and keyboard layout to `open_graphical`; VNC ignores it. `Writer::request_size` takes a `RemoteSize`, `ConnectCtx` carries the last size asked for, and an RDP request equal to the current size is skipped. Fixed and MatchDisplay ignore requests in Rust as well as in the app.
+- **A saved RDP credential** keeps its domain in the user name (`CORP\alice`), and `RdpCredential::new` splits it again. It's saved on the connection, as VNC's are.
+- **The pointer.** The default pointer is a built-in arrow from Rust, cursors over 384 pixels per side are ignored, and hotspots are clamped inside the shape.
+- **The test server hangs up instead of refusing a client without NLA**, so "turn on NLA" is unit-tested only; Windows sends the refusal.
+- **Golden frames record fast-path updates with bulk compression off**, so each recorded frame decodes on its own; `tests/golden.rs` replays every recording in `crates/proto-rdp/tests/fixtures`, and a capture round trip against the test server runs in CI.
```

- [ ] **Step 6: Run the gate.** All four commands in Global Constraints. Expected: clean, and `cargo test --workspace --locked` reports 406 tests passing in total (add up the `test result` lines).

- [ ] **Step 7: Commit.**

```bash
git add -A
git commit -m "chore: Swift for the RDP FFI, API record for E2, CI builds test-rdpd"
```

---

## Spec coverage (E1)

| Spec | Where |
|---|---|
| §2 Layout: `proto-rdp`, `rdp-testserver`, model, session, FFI | Tasks 1–10 |
| §4 Connect: 15 s timeouts, TCP keepalive, X.224 (HYBRID_EX/HYBRID/SSL, or SSL only), refusing RDP without TLS, "turn on NLA" | Tasks 2, 5 |
| §4 Own TLS upgrade, trust before anything is sent, CredSSP with the certificate's key, NTLM only | Tasks 2, 5, 8 |
| §4 Connector settings: platform, K64, size and scale, color depth with RemoteFX only at 32, no software pointer, audio flags, keyboard layout | Tasks 3, 5, 6 |
| §4 User names (`DOMAIN\user`, UPN, `.\user`), the five sign-in messages, one re-prompt, saving, NLA off | Tasks 5, 8, 9 |
| §5 `PinnedCert`, New / Changed, system trust shown not trusted, decline → `TrustRejected`, locked vault and reconnects, Notice when pinning fails | Tasks 1, 2, 8, 9 |
| §5 The prompt's wording and the expiry hint | Plan E2 (the sheet); Rust supplies `old_not_after_ms` |
| §6 Pixels on a session thread, damage into `Framebuffer`, 8192-pixel limit | Task 6 |
| §6 Resize and scaling: clamping, held until Display Control is ready, reactivation, no resize without Display Control, Fixed ignored | Tasks 3, 6, 8 |
| §6 Pointer, clipboard (Unicode, 8 MiB), sound (PCM, 500 ms queue, confirms), input (scancodes, Unicode text, wheel, 15-event batches, lock keys off) | Tasks 3, 6 |
| §6 Reconnect with the auto-reconnect cookie, framebuffer kept | Tasks 6, 8 |
| §7 Session and FFI: `RdpDriver`, `RdpEnvironment`, `RemoteSize`, `next_audio`, `RemoteClosed` message, `CertificatePrompt`, `GraphicalOpen`, `DpiScale::LowResolution`, Swift API record | Tasks 1, 7, 8, 9, 11 |
| §9 Errors | Tasks 5, 6, 8 |
| §10 Rust tests: unit tests, test server, end to end, dependency check | Tasks 2–9 |
| §10 Golden fixtures from Windows 11 Pro | Task 10 (Step 5 needs the user) |
| §11 E1: building `test-rdpd` in CI | Task 11 (E3 starts it for UI tests) |
| §8 App, §10 app tests, the manual checklist | Plans E2 and E3 |

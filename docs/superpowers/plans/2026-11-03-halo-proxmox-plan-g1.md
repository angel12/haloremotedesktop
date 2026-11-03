# Halo Proxmox Console — Plan G1: Rust core

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Everything in Rust for Proxmox Console sessions:
- a shared `halo-tls` crate;
- `proto-vnc` running over any byte stream;
- the `Proxmox` endpoint in the model, store, sync and inspector;
- a `proto-proxmox` crate (API token, Proxmox's JSON, TLS with pinning, the API client and the console WebSocket);
- a fake Proxmox server with its `test-pved` binary;
- a `ProxmoxDriver` with the start prompt, power actions and the "guest is off" state;
- the FFI for opening, powering and listing guests;
- CI and the capture of real fixtures.

Plan G2 builds the SwiftUI side: the inspector's guest picker, the token prompt, the power menu and the off screen.

**Architecture:**
- **`halo-tls`:** RDP's record-then-decide TLS client, moved out of `proto-rdp` unchanged, so Proxmox can use it too.
- **`proto-vnc`:** `connect_stream` runs the VNC client over any stream. `connect` still opens TCP for VNC and Screen Sharing.
- **`proto-proxmox`:** every API call is one HTTP/1.1 request over a fresh TLS connection that must present the accepted fingerprint. `connect_console` upgrades to Proxmox's `vncwebsocket`, and `WsStream` turns its binary frames back into a byte stream for `proto-vnc`.
- **`session`:** `ProxmoxDriver` combines RDP's certificate trust and VNC's credential loop. It returns the same VNC reader and writer as `VncDriver`, so the graphical session doesn't change. Power runs through the writer, and results come back through the reader. The machine gains an off state that only Start leaves.
- **`ffi`:** `open_graphical` routes Proxmox endpoints to the driver. `list_proxmox_guests` never prompts; it returns a typed error that the app answers.

**Tech Stack:** Rust 1.89+; tokio; tokio-rustls 0.26 with ring; rustls-platform-verifier 0.6; x509-cert 0.2; hyper 1 (http1) with hyper-util and http-body-util; tokio-tungstenite 0.29 (`handshake` only, no TLS features); serde_json; rcgen 0.13 for test certificates; UniFFI 0.32.

**Spec:** `docs/superpowers/specs/2026-11-03-halo-proxmox-console-design.md` (§3–§7, §9, §10 Rust, §11 G1, §13), with the RDP spec's §4–§5 for the certificate trust it reuses.

**Builds on:** branch `claude/proxmox-vnc-console-3a5f80` at `aef076d` (`main` at `50fbe79` plus the Proxmox spec).

**Provenance:** Every diff in this plan was written and run before the plan, in a throwaway checkout, one task at a time, with the gate after each task:
- 692 Rust tests at the end (519 before), with the gate passing after every task;
- the `capture` feature's tests and clippy;
- the XCFramework, the macOS app with its 173 unit tests, and the iOS Simulator build, with no warnings in Halo's sources;
- `test-pved` started on 8007 and its log port probed;
- the diffs then replayed from this document onto a fresh checkout of `aef076d`, with the gate after each task (521, 524, 540, 578, 608, 643, 653, 684, 692 and 692 tests), giving a tree byte-identical to the draft. The Swift builds ran on the draft only; the replayed tree is the same.

Not run while planning: Task 11, which records fixtures from the user's Proxmox server with the user present.

Two existing tests look up `*.invalid` names and expect a DNS error. On a Mac whose resolver is slow to fail (Tailscale's, for one), they can time out after 15 s instead. If `an_unknown_name_is_a_dns_error` or `an_unknown_host_fails_without_retrying` fails that way, run the tests again; G1 doesn't touch them.

Apply the diffs exactly. If one doesn't apply, something doesn't compile, or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first. `rust-version` stays `1.89`.
- **Per-task gate (Rust):** after every task, these must pass:
  - `cargo build --workspace` (this also updates `Cargo.lock` when a task adds dependencies; commit the lock file with the task)
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
- **Applying diffs:** each task's Step 1 is a unified diff against the previous task's result. Save it to a file and run `git apply <file>`. Delete the file before committing.
- **Network:** Tasks 4–6 add crates from crates.io; the first build fetches them.
- **TLS:** every rustls config names the ring provider. No OpenSSL; no aws-lc in shipping code (`cargo tree -p halo-ffi -e normal -i aws-lc-sys` finds nothing).
- **Unsafe code:** `halo-tls`, `proto-proxmox` and `proxmox-testserver` start with `#![forbid(unsafe_code)]`.
- **Secrets:** never print or log an API token secret, a VNC ticket or a generated VNC password. `ApiToken`, `VncProxy`, `Api` and `ProxmoxTarget` have `Debug` impls that hide them; keep it that way. `Zeroizing` holds them in memory.
- **Test servers are test-only:** `proxmox-testserver` is never a dependency of shipping code (only `[dev-dependencies]` and its own binary), and `test-pved` binds 127.0.0.1 only.
- **Test tokens:** `halo@pve!test` / `halo-test-secret` (every privilege) and `viewer@pve!test` / `viewer-secret` (no power actions). The user's real token lives in `~/.config/halo-spikes/.env` and is only read by the `capture` example (Task 11); never type, print or paste it.
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec

Task 10 records each of these in spec §13 ("Changes made while drafting G1"):
- **The schema stamp is per record**: only a computer with a Proxmox endpoint is stamped 3 (Task 3).
- **The guest merges as one value** when syncing (Task 3).
- **`list_proxmox_guests` never prompts**: it returns `ProxmoxListError`, and `trust_proxmox_certificate` pins only the certificate last seen (Task 9).
- **The certificate record is `ServerCertificate`**, because the app already has a `CertificateDetails` (Task 9).
- **Pin lookup and storing are shared** with RDP (Task 9).
- **A 120 s restart window** follows Reboot and Reset (Task 8).
- **A pending power action outlasts a dropped console** (Task 8).
- **A failed Start returns to the off state** after its Notice (Task 7).
- **`GuestOff` closes as `RemoteClosed`** with "The guest is off." (Task 7).
- **Reset on a container is refused** before any request (Tasks 6 and 8).
- **The fixtures are raw** Proxmox bodies, redacted, behind a `capture` feature (Task 6).
- **`vncproxy`'s port is a string, and a missing guest is a 500** (Tasks 4 and 5).
- **A WebSocket reset without a close frame is end-of-stream** (Task 4).


---

### Task 1: `halo-tls` — RDP's certificate checking, shared

**Files:**
- Create: `crates/tls/Cargo.toml`
- Move: `crates/proto-rdp/src/cert.rs` → `crates/tls/src/cert.rs`, `crates/proto-rdp/src/tls.rs` → `crates/tls/src/lib.rs`
- Modify: `Cargo.lock`, `Cargo.toml`, `crates/proto-rdp/Cargo.toml`, `crates/proto-rdp/src/connect.rs`, `crates/proto-rdp/src/error.rs`, `crates/proto-rdp/src/lib.rs`, `crates/proto-rdp/tests/connect.rs`

**Interfaces:**
- **Produces** (`halo_tls`):
  - `CertInfo { sha256, subject, issuer, not_before_ms, not_after_ms, trusted_by_system, name_matches, public_key }` and `CertInfo::parse(der, host) -> Result<CertInfo, Error>`.
  - `fingerprint(der) -> "AB:CD:…"`, `system_trust(leaf, intermediates, host, extra_roots) -> bool` (blocking), `server_name(host)`, `within(limit, check)`, `SYSTEM_TRUST_LIMIT`.
  - `Presented { leaf, chain }`, `TlsStream` (= `tokio_rustls::client::TlsStream<TcpStream>`).
  - `connect(tcp, host, alpn: &[&[u8]]) -> Result<(TlsStream, Presented), Error>`: checks the handshake signature, records the chain without judging it. RDP passes no ALPN; Proxmox passes `&[b"http/1.1"]`.
  - `Error { Protocol(String), Io(io::ErrorKind) }` with `From<io::Error>`.
- **Changes:** `proto-rdp` loses its `cert` and `tls` modules and maps `halo_tls::Error` into `RdpError`; `halo_proto_rdp::CertInfo` is still re-exported, so `session` and `ffi` don't change. The placeholder SNI name for hosts that aren't DNS names or IPs is now `halo.invalid`.

RDP built a TLS client that records the server's certificate instead of judging it, so the trust decision can run after the handshake and before anything is sent (RDP spec §4–§5). Proxmox needs exactly that, so this task moves it, unchanged, into its own crate (spec §3). The files move with `git mv`, so the diff shows renames.

- [ ] **Step 1: Apply the change.** Save this diff to `task-1.diff` and run `git apply task-1.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 34d6339..45ccff7 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1551,6 +1551,7 @@ version = "0.1.0"
 dependencies = [
  "halo-framebuffer",
  "halo-rdp-testserver",
+ "halo-tls",
  "ironrdp-cliprdr 0.8.0 (registry+https://github.com/rust-lang/crates.io-index)",
  "ironrdp-connector 0.11.0 (registry+https://github.com/rust-lang/crates.io-index)",
  "ironrdp-core 0.3.0 (registry+https://github.com/rust-lang/crates.io-index)",
@@ -1563,14 +1564,11 @@ dependencies = [
  "ironrdp-session",
  "ironrdp-svc 0.9.0 (registry+https://github.com/rust-lang/crates.io-index)",
  "ironrdp-tokio 0.11.0 (registry+https://github.com/rust-lang/crates.io-index)",
- "rcgen",
- "rustls-platform-verifier",
  "sha2 0.10.9",
  "socket2",
  "thiserror 2.0.21",
  "tokio",
  "tokio-rustls",
- "x509-cert 0.2.5",
  "zeroize",
 ]
 
@@ -1647,6 +1645,19 @@ dependencies = [
  "zeroize",
 ]
 
+[[package]]
+name = "halo-tls"
+version = "0.1.0"
+dependencies = [
+ "rcgen",
+ "rustls-platform-verifier",
+ "sha2 0.10.9",
+ "thiserror 2.0.21",
+ "tokio",
+ "tokio-rustls",
+ "x509-cert 0.2.5",
+]
+
 [[package]]
 name = "halo-vnc-testserver"
 version = "0.1.0"
diff --git a/Cargo.toml b/Cargo.toml
index cd766c0..a257b82 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -6,6 +6,7 @@ members = [
     "crates/core-store",
     "crates/core-sync",
     "crates/framebuffer",
+    "crates/tls",
     "crates/proto-ssh",
     "crates/proto-vnc",
     "crates/proto-rdp",
@@ -28,6 +29,7 @@ halo-core-vault = { path = "crates/core-vault" }
 halo-core-store = { path = "crates/core-store" }
 halo-core-sync = { path = "crates/core-sync" }
 halo-framebuffer = { path = "crates/framebuffer" }
+halo-tls = { path = "crates/tls" }
 halo-proto-ssh = { path = "crates/proto-ssh" }
 halo-proto-vnc = { path = "crates/proto-vnc" }
 halo-proto-rdp = { path = "crates/proto-rdp" }
diff --git a/crates/proto-rdp/Cargo.toml b/crates/proto-rdp/Cargo.toml
index 08254d5..1346ef9 100644
--- a/crates/proto-rdp/Cargo.toml
+++ b/crates/proto-rdp/Cargo.toml
@@ -7,14 +7,13 @@ publish.workspace = true
 
 [dependencies]
 halo-framebuffer.workspace = true
+halo-tls.workspace = true
 tokio.workspace = true
 thiserror.workspace = true
 socket2.workspace = true
 sha2.workspace = true
-# ring only, and our own certificate checks (spec §4, §5): not ironrdp-tls.
+# ring only, and our own certificate checks in halo-tls (spec §4, §5): not ironrdp-tls.
 tokio-rustls = { version = "0.26", default-features = false, features = ["ring", "tls12", "logging"] }
-rustls-platform-verifier = "0.6"
-x509-cert = "0.2"
 zeroize.workspace = true
 ironrdp-connector = "=0.11.0"
 ironrdp-tokio = "=0.11.0"
@@ -35,7 +34,6 @@ capture = []
 
 [dev-dependencies]
 halo-rdp-testserver.workspace = true
-rcgen = { version = "0.13", default-features = false, features = ["ring", "pem"] }
 
 [[example]]
 name = "record"
diff --git a/crates/proto-rdp/src/connect.rs b/crates/proto-rdp/src/connect.rs
index 8eb4ffb..11a6634 100644
--- a/crates/proto-rdp/src/connect.rs
+++ b/crates/proto-rdp/src/connect.rs
@@ -34,13 +34,12 @@ use tokio::time::{timeout_at, Instant};
 use tokio_rustls::rustls::pki_types::CertificateDer;
 use zeroize::Zeroizing;
 
-use crate::cert::{system_trust, CertInfo};
 use crate::clipboard::{ClipBackend, ClipEvent};
 use crate::display::DisplayRequest;
 use crate::error::RdpError;
 use crate::session::ReconnectCookie;
 use crate::sound::{AudioQueue, Speaker};
-use crate::tls::{upgrade, within, Presented, TlsStream, SYSTEM_TRUST_LIMIT};
+use halo_tls::{system_trust, within, CertInfo, Presented, TlsStream, SYSTEM_TRUST_LIMIT};
 
 /// A user name, domain and password for NLA or automatic sign-in.
 #[derive(Clone, PartialEq, Eq)]
@@ -332,9 +331,11 @@ pub async fn connect(params: &ConnectParams) -> Result<Handshake, RdpError> {
     .map_err(|_| RdpError::Timeout)?
     .map_err(from_connector)?;
     let (tcp, leftover) = framed.into_inner();
-    let (tls, certificate, presented) = timeout_at(deadline, upgrade(tcp, &params.host))
+    // RDP's TLS carries CredSSP, which needs no ALPN.
+    let (tls, presented) = timeout_at(deadline, halo_tls::connect(tcp, &params.host, &[]))
         .await
         .map_err(|_| RdpError::Timeout)??;
+    let certificate = CertInfo::parse(presented.leaf.as_ref(), &params.host)?;
     let upgraded = ironrdp_tokio::mark_as_upgraded(should_upgrade, &mut connector);
     Ok(Handshake {
         framed: TokioFramed::new_with_leftover(tls, leftover),
diff --git a/crates/proto-rdp/src/error.rs b/crates/proto-rdp/src/error.rs
index 121741d..d028d00 100644
--- a/crates/proto-rdp/src/error.rs
+++ b/crates/proto-rdp/src/error.rs
@@ -37,6 +37,15 @@ impl From<io::Error> for RdpError {
     }
 }
 
+impl From<halo_tls::Error> for RdpError {
+    fn from(e: halo_tls::Error) -> Self {
+        match e {
+            halo_tls::Error::Protocol(message) => RdpError::Protocol(message),
+            halo_tls::Error::Io(kind) => RdpError::from(io::Error::from(kind)),
+        }
+    }
+}
+
 #[cfg(test)]
 mod tests {
     use super::*;
@@ -55,4 +64,16 @@ mod tests {
             assert_eq!(RdpError::from(io::Error::from(kind)), expected, "{kind:?}");
         }
     }
+
+    #[test]
+    fn tls_errors_keep_their_meaning() {
+        assert_eq!(
+            RdpError::from(halo_tls::Error::Io(io::ErrorKind::ConnectionRefused)),
+            RdpError::Refused
+        );
+        assert_eq!(
+            RdpError::from(halo_tls::Error::Protocol("TLS: bad".into())),
+            RdpError::Protocol("TLS: bad".into())
+        );
+    }
 }
diff --git a/crates/proto-rdp/src/lib.rs b/crates/proto-rdp/src/lib.rs
index 22a7892..a72e6f3 100644
--- a/crates/proto-rdp/src/lib.rs
+++ b/crates/proto-rdp/src/lib.rs
@@ -3,7 +3,6 @@
 #![forbid(unsafe_code)]
 
 pub mod capture;
-pub mod cert;
 pub mod clipboard;
 pub mod connect;
 pub mod display;
@@ -12,10 +11,9 @@ pub mod input;
 pub mod layout;
 pub mod session;
 pub mod sound;
-pub mod tls;
 
-pub use cert::CertInfo;
 pub use connect::{connect, Audio, ConnectParams, Connected, Handshake, RdpCredential};
 pub use error::RdpError;
+pub use halo_tls::CertInfo;
 pub use session::{RdpEvent, RdpReader, RdpWriter, ReconnectCookie};
 pub use sound::{AudioChunk, AudioQueue};
diff --git a/crates/proto-rdp/tests/connect.rs b/crates/proto-rdp/tests/connect.rs
index 4e202ac..eab329b 100644
--- a/crates/proto-rdp/tests/connect.rs
+++ b/crates/proto-rdp/tests/connect.rs
@@ -1,6 +1,6 @@
-use halo_proto_rdp::cert::fingerprint;
 use halo_proto_rdp::{connect, ConnectParams, RdpCredential, RdpError};
 use halo_rdp_testserver::{Security, TestRdpConfig, TestRdpServer, PASSWORD, USER};
+use halo_tls::fingerprint;
 use zeroize::Zeroizing;
 
 fn credential(password: &str) -> RdpCredential {
diff --git a/crates/tls/Cargo.toml b/crates/tls/Cargo.toml
new file mode 100644
index 0000000..dd0de42
--- /dev/null
+++ b/crates/tls/Cargo.toml
@@ -0,0 +1,18 @@
+[package]
+name = "halo-tls"
+version.workspace = true
+edition.workspace = true
+rust-version.workspace = true
+publish.workspace = true
+
+[dependencies]
+tokio.workspace = true
+thiserror.workspace = true
+sha2.workspace = true
+# ring only: no aws-lc or OpenSSL anywhere (spec §2).
+tokio-rustls = { version = "0.26", default-features = false, features = ["ring", "tls12", "logging"] }
+rustls-platform-verifier = "0.6"
+x509-cert = "0.2"
+
+[dev-dependencies]
+rcgen = { version = "0.13", default-features = false, features = ["ring", "pem"] }
diff --git a/crates/proto-rdp/src/cert.rs b/crates/tls/src/cert.rs
similarity index 96%
rename from crates/proto-rdp/src/cert.rs
rename to crates/tls/src/cert.rs
index 408750a..bf3c2db 100644
--- a/crates/proto-rdp/src/cert.rs
+++ b/crates/tls/src/cert.rs
@@ -14,7 +14,7 @@ use x509_cert::ext::pkix::name::GeneralName;
 use x509_cert::ext::pkix::SubjectAltName;
 use x509_cert::Certificate;
 
-use crate::error::RdpError;
+use crate::Error;
 
 /// The common-name attribute (2.5.4.3).
 const OID_COMMON_NAME: &str = "2.5.4.3";
@@ -42,9 +42,9 @@ pub struct CertInfo {
 impl CertInfo {
     /// Reads `der` for a connection to `host`. `trusted_by_system` starts false;
     /// `Handshake::system_trust` answers it on demand (see [`system_trust`]).
-    pub fn parse(der: &[u8], host: &str) -> Result<Self, RdpError> {
+    pub fn parse(der: &[u8], host: &str) -> Result<Self, Error> {
         let cert = Certificate::from_der(der)
-            .map_err(|e| RdpError::Protocol(format!("server certificate: {e}")))?;
+            .map_err(|e| Error::Protocol(format!("server certificate: {e}")))?;
         let tbs = &cert.tbs_certificate;
         let (dns, ips) = alt_names(&cert);
         let name_matches = if dns.is_empty() && ips.is_empty() {
@@ -185,10 +185,10 @@ pub fn system_trust(
 
 /// The name rustls checks and sends: the host itself, or a placeholder when
 /// it isn't a valid DNS name or IP address.
-pub(crate) fn server_name(host: &str) -> ServerName<'static> {
+pub fn server_name(host: &str) -> ServerName<'static> {
     let host = host.trim_matches(['[', ']']);
     ServerName::try_from(host.to_owned())
-        .unwrap_or_else(|_| ServerName::try_from("rdp.invalid").expect("valid name"))
+        .unwrap_or_else(|_| ServerName::try_from("halo.invalid").expect("valid name"))
 }
 
 #[cfg(test)]
@@ -256,7 +256,7 @@ mod tests {
     fn garbage_is_a_protocol_error() {
         assert!(matches!(
             CertInfo::parse(b"not a certificate", "pc01"),
-            Err(RdpError::Protocol(_))
+            Err(Error::Protocol(_))
         ));
     }
 
diff --git a/crates/proto-rdp/src/tls.rs b/crates/tls/src/lib.rs
similarity index 65%
rename from crates/proto-rdp/src/tls.rs
rename to crates/tls/src/lib.rs
index 66ae9d6..b796c9d 100644
--- a/crates/proto-rdp/src/tls.rs
+++ b/crates/tls/src/lib.rs
@@ -1,8 +1,12 @@
-//! The TLS upgrade. Unlike `ironrdp-tls`, the handshake signature is still
-//! checked against the certificate's key; only the chain is left to the
-//! user's trust decision, which runs after the handshake and before anything
-//! is sent. Asking the OS whether it trusts the chain is separate, optional
-//! and time-limited (see [`within`]): only the certificate prompt wants it.
+//! TLS for Halo's clients (RDP, Proxmox). Unlike `ironrdp-tls`, the handshake
+//! signature is still checked against the certificate's key; only the chain is
+//! left to the user's trust decision, which runs after the handshake and before
+//! anything is sent. Asking the OS whether it trusts the chain is separate,
+//! optional and time-limited (see [`within`]): only the certificate prompt
+//! wants it.
+#![forbid(unsafe_code)]
+
+pub mod cert;
 
 use std::sync::{Arc, Mutex};
 use std::time::Duration;
@@ -20,17 +24,33 @@ use tokio_rustls::rustls::{
 };
 use tokio_rustls::TlsConnector;
 
-use crate::cert::{server_name, CertInfo};
-use crate::error::RdpError;
+pub use crate::cert::{fingerprint, server_name, system_trust, CertInfo};
+
+/// Why a TLS connection failed. Messages contain no secrets or addresses.
+#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
+pub enum Error {
+    /// The handshake or the certificate was unacceptable; the text says why.
+    #[error("{0}")]
+    Protocol(String),
+    /// The transport failed; callers classify the kind as they do for any I/O error.
+    #[error("I/O error: {0:?}")]
+    Io(std::io::ErrorKind),
+}
+
+impl From<std::io::Error> for Error {
+    fn from(e: std::io::Error) -> Self {
+        Error::Io(e.kind())
+    }
+}
 
 pub type TlsStream = tokio_rustls::client::TlsStream<TcpStream>;
 
 /// How long the OS gets to judge a certificate chain before the prompt goes
 /// ahead without an answer.
-pub(crate) const SYSTEM_TRUST_LIMIT: Duration = Duration::from_secs(3);
+pub const SYSTEM_TRUST_LIMIT: Duration = Duration::from_secs(3);
 
 /// The certificates the server sent, kept for a later system-trust check.
-pub(crate) struct Presented {
+pub struct Presented {
     pub leaf: CertificateDer<'static>,
     pub chain: Vec<CertificateDer<'static>>,
 }
@@ -38,7 +58,7 @@ pub(crate) struct Presented {
 /// Runs a blocking `check` off the runtime; false if it takes longer than
 /// `limit` or fails. (A check that outlives the limit is left to finish on
 /// its own blocking thread.)
-pub(crate) async fn within(limit: Duration, check: impl FnOnce() -> bool + Send + 'static) -> bool {
+pub async fn within(limit: Duration, check: impl FnOnce() -> bool + Send + 'static) -> bool {
     tokio::time::timeout(limit, tokio::task::spawn_blocking(check))
         .await
         .map(|joined| joined.unwrap_or(false))
@@ -105,14 +125,16 @@ impl ServerCertVerifier for Recorder {
     }
 }
 
-/// Runs the TLS handshake over `tcp` and describes the server's certificate.
-/// `trusted_by_system` is left false: the OS is only asked on demand, from
-/// what comes back in [`Presented`].
-pub(crate) async fn upgrade(
+/// Runs the TLS handshake over `tcp`, offering `alpn`, and returns the
+/// stream with the certificates the server sent: the signature is checked,
+/// the chain is recorded and not judged. Describe the leaf with
+/// [`CertInfo::parse`]; the OS is only asked on demand, from [`Presented`].
+pub async fn connect(
     tcp: TcpStream,
     host: &str,
-) -> Result<(TlsStream, CertInfo, Presented), RdpError> {
-    // Always name the provider: test builds link aws-lc too, through the test server.
+    alpn: &[&[u8]],
+) -> Result<(TlsStream, Presented), Error> {
+    // Always name the provider: test builds link aws-lc too, through the test servers.
     let provider = Arc::new(ring::default_provider());
     let recorder = Arc::new(Recorder {
         provider: provider.clone(),
@@ -120,27 +142,27 @@ pub(crate) async fn upgrade(
     });
     let mut config = ClientConfig::builder_with_provider(provider)
         .with_safe_default_protocol_versions()
-        .map_err(|e| RdpError::Protocol(format!("TLS setup: {e}")))?
+        .map_err(|e| Error::Protocol(format!("TLS setup: {e}")))?
         .dangerous()
         .with_custom_certificate_verifier(recorder.clone())
         .with_no_client_auth();
-    // RDP's TLS carries CredSSP, which needs no ALPN and must never log keys.
+    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
+    // Session keys never go to a key log, whatever the environment says.
     config.key_log = Arc::new(tokio_rustls::rustls::NoKeyLog);
     let tls = TlsConnector::from(Arc::new(config))
         .connect(server_name(host), tcp)
         .await
         .map_err(|e| match e.kind() {
-            std::io::ErrorKind::InvalidData => RdpError::Protocol(format!("TLS: {e}")),
-            _ => RdpError::from(e),
+            std::io::ErrorKind::InvalidData => Error::Protocol(format!("TLS: {e}")),
+            kind => Error::Io(kind),
         })?;
     let (leaf, chain) = recorder
         .seen
         .lock()
         .unwrap_or_else(|e| e.into_inner())
         .take()
-        .ok_or_else(|| RdpError::Protocol("TLS: no server certificate".into()))?;
-    let info = CertInfo::parse(leaf.as_ref(), host)?;
-    Ok((tls, info, Presented { leaf, chain }))
+        .ok_or_else(|| Error::Protocol("TLS: no server certificate".into()))?;
+    Ok((tls, Presented { leaf, chain }))
 }
 
 #[cfg(test)]
@@ -153,8 +175,6 @@ mod tests {
     use tokio_rustls::rustls::ServerConfig;
     use tokio_rustls::TlsAcceptor;
 
-    use crate::cert::fingerprint;
-
     #[tokio::test]
     async fn the_handshake_reports_the_servers_certificate() {
         let key = KeyPair::generate().unwrap();
@@ -183,7 +203,8 @@ mod tests {
         });
 
         let tcp = TcpStream::connect(addr).await.unwrap();
-        let (mut tls, info, _) = upgrade(tcp, "pc01").await.unwrap();
+        let (mut tls, presented) = connect(tcp, "pc01", &[]).await.unwrap();
+        let info = CertInfo::parse(presented.leaf.as_ref(), "pc01").unwrap();
         assert_eq!(info.sha256, fingerprint(&der));
         assert!(info.name_matches);
         // The handshake itself never asks the OS.
@@ -194,6 +215,34 @@ mod tests {
         assert_eq!(&b, b"ping");
     }
 
+    #[tokio::test]
+    async fn the_offered_protocol_is_negotiated() {
+        let key = KeyPair::generate().unwrap();
+        let params = CertificateParams::new(vec!["pve.test".to_owned()]).unwrap();
+        let cert = params.self_signed(&key).unwrap();
+        let mut server = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
+            .with_safe_default_protocol_versions()
+            .unwrap()
+            .with_no_client_auth()
+            .with_single_cert(
+                vec![CertificateDer::from(cert.der().to_vec())],
+                PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
+            )
+            .unwrap();
+        server.alpn_protocols = vec![b"http/1.1".to_vec()];
+        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
+        let addr = listener.local_addr().unwrap();
+        let acceptor = TlsAcceptor::from(Arc::new(server));
+        tokio::spawn(async move {
+            let (tcp, _) = listener.accept().await.unwrap();
+            let _ = acceptor.accept(tcp).await.unwrap();
+        });
+
+        let tcp = TcpStream::connect(addr).await.unwrap();
+        let (tls, _) = connect(tcp, "pve.test", &[b"http/1.1"]).await.unwrap();
+        assert_eq!(tls.get_ref().1.alpn_protocol(), Some(&b"http/1.1"[..]));
+    }
+
     #[tokio::test]
     async fn a_hang_up_before_tls_is_a_lost_connection() {
         let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
@@ -203,7 +252,10 @@ mod tests {
             let _ = listener.accept().await.unwrap();
         });
         let tcp = TcpStream::connect(addr).await.unwrap();
-        assert_eq!(upgrade(tcp, "pc01").await.err(), Some(RdpError::Lost));
+        assert!(matches!(
+            connect(tcp, "pc01", &[]).await.err(),
+            Some(Error::Io(_))
+        ));
     }
 
     #[tokio::test]
````

- [ ] **Step 2: Run this task's tests.**

```bash
cargo test -p halo-tls -p halo-proto-rdp --locked
```

Expected: all pass, including the moved certificate tests, the new ALPN test and `RdpError::from(halo_tls::Error)`.

- [ ] **Step 3: Gate.** Run the per-task gate (Global Constraints). Expected: 521 tests pass, none fail.

- [ ] **Step 4: Commit.** Stage every file in **Files** (and `Cargo.lock` if it changed), then commit with this message, ending with your session's attribution line:

```text
refactor(tls): move RDP's certificate checking into a shared halo-tls crate

The Proxmox console needs the same TLS behaviour as RDP: the handshake
signature is checked, the chain is recorded and left to the user's trust
decision. Move cert.rs and the Recorder verifier, Presented, within and
SYSTEM_TRUST_LIMIT into crates/tls, with their tests, and expose
halo_tls::connect(tcp, host, alpn) for both protocols. RDP maps
halo_tls::Error into RdpError as before and re-exports CertInfo, so its
public API and behaviour are unchanged.
```


---

### Task 2: `proto-vnc` — the VNC client over any byte stream

**Files:**
- Modify: `crates/proto-vnc/src/client.rs`, `crates/proto-vnc/src/lib.rs`, `crates/proto-vnc/tests/client.rs`

**Interfaces:**
- **Consumes:** nothing new.
- **Produces:** `halo_proto_vnc::VncStream` (`AsyncRead + AsyncWrite + Unpin + Send + 'static`, blanket impl) and `connect_stream(stream: impl VncStream, timeout: Duration) -> Result<Handshake, VncError>`. `Handshake` and `Authed` hold `Box<dyn VncStream>`; the reader and writer use `tokio::io::split`.

Spec §4. The Proxmox console is RFB inside WebSocket frames, so the VNC client must accept any stream, not only TCP. Nothing changes for VNC or Screen Sharing: `connect(params)` still opens TCP with one overall deadline and then runs the same greeting. The new tests drive a server by hand over `tokio::io::duplex`, because `vnc-testserver` only serves TCP.

- [ ] **Step 1: Apply the change.** Save this diff to `task-2.diff` and run `git apply task-2.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/crates/proto-vnc/src/client.rs b/crates/proto-vnc/src/client.rs
index 19a0884..4226251 100644
--- a/crates/proto-vnc/src/client.rs
+++ b/crates/proto-vnc/src/client.rs
@@ -9,8 +9,7 @@ use std::time::Duration;
 
 use halo_framebuffer::{Framebuffer, Rect};
 use socket2::{SockRef, TcpKeepalive};
-use tokio::io::{AsyncReadExt, AsyncWriteExt};
-use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
+use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
 use tokio::net::TcpStream;
 use tokio::sync::{mpsc, oneshot, Semaphore};
 use tokio::task::AbortHandle;
@@ -56,17 +55,22 @@ impl ConnectParams {
     }
 }
 
+/// Any byte stream RFB can run over: TCP, or TCP wrapped in something else.
+pub trait VncStream: AsyncRead + AsyncWrite + Unpin + Send + 'static {}
+
+impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> VncStream for T {}
+
 /// A connection that has agreed on the version and heard the server's
 /// security types; the caller picks one.
 pub struct Handshake {
-    stream: TcpStream,
+    stream: Box<dyn VncStream>,
     offered: Vec<u8>,
     step: Duration,
 }
 
 /// Signed in and initialised: the server's desktop size and name.
 pub struct Authed {
-    stream: TcpStream,
+    stream: Box<dyn VncStream>,
     pub width: u16,
     pub height: u16,
     pub name: String,
@@ -122,7 +126,7 @@ pub async fn connect(params: &ConnectParams) -> Result<Handshake, VncError> {
             }
         }
     }
-    let mut stream = stream.ok_or(last)?;
+    let stream = stream.ok_or(last)?;
     let _ = stream.set_nodelay(true);
     // A dead peer shows up within about a minute even while nothing is sent.
     let keepalive = TcpKeepalive::new()
@@ -130,6 +134,23 @@ pub async fn connect(params: &ConnectParams) -> Result<Handshake, VncError> {
         .with_interval(Duration::from_secs(10))
         .with_retries(3);
     let _ = SockRef::from(&stream).set_tcp_keepalive(&keepalive);
+    greet_by(Box::new(stream), deadline, params.timeout).await
+}
+
+/// Agrees on RFB 3.8 over a stream the caller opened and reads the offered
+/// security types. `timeout` bounds the greeting and each later step.
+pub async fn connect_stream(
+    stream: impl VncStream,
+    timeout: Duration,
+) -> Result<Handshake, VncError> {
+    greet_by(Box::new(stream), Instant::now() + timeout, timeout).await
+}
+
+async fn greet_by(
+    mut stream: Box<dyn VncStream>,
+    deadline: Instant,
+    step: Duration,
+) -> Result<Handshake, VncError> {
     let offered = match timeout_at(deadline, greet(&mut stream)).await {
         Err(_) => return Err(VncError::Timeout),
         Ok(r) => r?,
@@ -137,11 +158,11 @@ pub async fn connect(params: &ConnectParams) -> Result<Handshake, VncError> {
     Ok(Handshake {
         stream,
         offered,
-        step: params.timeout,
+        step,
     })
 }
 
-async fn greet(s: &mut TcpStream) -> Result<Vec<u8>, VncError> {
+async fn greet(s: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> Result<Vec<u8>, VncError> {
     let mut version = [0u8; 12];
     s.read_exact(&mut version).await?;
     let major_minor = std::str::from_utf8(&version[4..11])
@@ -164,7 +185,7 @@ async fn greet(s: &mut TcpStream) -> Result<Vec<u8>, VncError> {
 }
 
 /// A u32-length string (a failure reason, or the desktop name).
-async fn read_reason(s: &mut TcpStream) -> Result<String, VncError> {
+async fn read_reason(s: &mut (impl AsyncRead + Unpin)) -> Result<String, VncError> {
     let len = s.read_u32().await? as usize;
     if len > 4096 {
         return Err(VncError::Protocol("reason too long".into()));
@@ -304,7 +325,7 @@ impl Authed {
                 height: size.1,
             });
         }
-        let (rd, wr) = self.stream.into_split();
+        let (rd, wr) = tokio::io::split(self.stream);
         let (out_tx, out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
         let mut setup = m::set_pixel_format(&m::PixelFormat::BGRX);
         setup.extend_from_slice(&m::set_encodings(&m::CLIENT_ENCODINGS));
@@ -335,7 +356,10 @@ impl Authed {
     }
 }
 
-async fn write_loop(mut wr: OwnedWriteHalf, mut rx: mpsc::UnboundedReceiver<Vec<u8>>) {
+async fn write_loop(
+    mut wr: WriteHalf<Box<dyn VncStream>>,
+    mut rx: mpsc::UnboundedReceiver<Vec<u8>>,
+) {
     while let Some(bytes) = rx.recv().await {
         if wr.write_all(&bytes).await.is_err() {
             return;
@@ -412,7 +436,7 @@ impl VncWriter {
 }
 
 struct ReadCtx {
-    rd: OwnedReadHalf,
+    rd: ReadHalf<Box<dyn VncStream>>,
     out: mpsc::UnboundedSender<Vec<u8>>,
     pixels: mpsc::Sender<Work>,
     /// Bytes of pixel data that may be queued; see [`pixels::QUEUE_BYTES`].
@@ -533,7 +557,7 @@ async fn drawn(done: Drawn) -> Result<(), VncError> {
 }
 
 /// Reads a body's u32 length, refusing anything over [`MAX_BODY`].
-async fn read_body_len(rd: &mut OwnedReadHalf) -> Result<usize, VncError> {
+async fn read_body_len(rd: &mut ReadHalf<Box<dyn VncStream>>) -> Result<usize, VncError> {
     let len = rd.read_u32().await? as usize;
     if len > MAX_BODY {
         return Err(VncError::Protocol("message too large".into()));
@@ -541,14 +565,14 @@ async fn read_body_len(rd: &mut OwnedReadHalf) -> Result<usize, VncError> {
     Ok(len)
 }
 
-async fn read_body(rd: &mut OwnedReadHalf, len: usize) -> Result<Vec<u8>, VncError> {
+async fn read_body(rd: &mut ReadHalf<Box<dyn VncStream>>, len: usize) -> Result<Vec<u8>, VncError> {
     let mut body = vec![0u8; len];
     rd.read_exact(&mut body).await?;
     Ok(body)
 }
 
 /// Reads and drops `n` bytes in bounded chunks, never allocating `n`.
-async fn skip(rd: &mut OwnedReadHalf, mut n: u64) -> Result<(), VncError> {
+async fn skip(rd: &mut ReadHalf<Box<dyn VncStream>>, mut n: u64) -> Result<(), VncError> {
     let mut buf = vec![0u8; SKIP_CHUNK];
     while n > 0 {
         let take = n.min(SKIP_CHUNK as u64) as usize;
diff --git a/crates/proto-vnc/src/lib.rs b/crates/proto-vnc/src/lib.rs
index fee850e..2017b4e 100644
--- a/crates/proto-vnc/src/lib.rs
+++ b/crates/proto-vnc/src/lib.rs
@@ -9,5 +9,8 @@ pub mod input;
 pub mod messages;
 mod pixels;
 
-pub use client::{connect, Authed, ConnectParams, Handshake, VncEvent, VncReader, VncWriter};
+pub use client::{
+    connect, connect_stream, Authed, ConnectParams, Handshake, VncEvent, VncReader, VncStream,
+    VncWriter,
+};
 pub use error::VncError;
diff --git a/crates/proto-vnc/tests/client.rs b/crates/proto-vnc/tests/client.rs
index eb0a3e2..08b0d17 100644
--- a/crates/proto-vnc/tests/client.rs
+++ b/crates/proto-vnc/tests/client.rs
@@ -436,3 +436,70 @@ async fn the_next_request_goes_out_while_an_update_is_drawn_and_a_bad_one_still_
     let asked = tokio::time::timeout(Duration::from_secs(2), asked_rx).await;
     assert_eq!(asked, Ok(Ok(true)), "the next request went out");
 }
+
+/// The server side of a VNC-password sign-in, written by hand over a stream.
+async fn serve_vnc_auth(mut s: tokio::io::DuplexStream, password: &str) -> tokio::io::DuplexStream {
+    s.write_all(b"RFB 003.008\n").await.unwrap();
+    let mut version = [0u8; 12];
+    s.read_exact(&mut version).await.unwrap();
+    assert_eq!(&version, b"RFB 003.008\n");
+    s.write_all(&[1, 2]).await.unwrap();
+    assert_eq!(s.read_u8().await.unwrap(), 2);
+    let challenge = [7u8; 16];
+    s.write_all(&challenge).await.unwrap();
+    let mut reply = [0u8; 16];
+    s.read_exact(&mut reply).await.unwrap();
+    let ok = reply == halo_proto_vnc::auth::vnc_response(&challenge, password);
+    s.write_u32(if ok { 0 } else { 1 }).await.unwrap();
+    if !ok {
+        s.write_u32(6).await.unwrap();
+        s.write_all(b"Denied").await.unwrap();
+        return s;
+    }
+    assert_eq!(s.read_u8().await.unwrap(), 1); // ClientInit: shared
+    s.write_u16(64).await.unwrap();
+    s.write_u16(48).await.unwrap();
+    s.write_all(&[0u8; 16]).await.unwrap(); // pixel format, ignored
+    s.write_u32(6).await.unwrap();
+    s.write_all(b"duplex").await.unwrap();
+    s
+}
+
+#[tokio::test]
+async fn the_handshake_runs_over_any_stream() {
+    let (client, server) = tokio::io::duplex(64 * 1024);
+    let server = tokio::spawn(serve_vnc_auth(server, "secret12"));
+    let hs = halo_proto_vnc::connect_stream(client, Duration::from_secs(5))
+        .await
+        .unwrap();
+    assert_eq!(hs.offered(), &[2]);
+    let authed = hs.auth_vnc("secret12").await.unwrap();
+    assert_eq!((authed.width, authed.height), (64, 48));
+    assert_eq!(authed.name, "duplex");
+    // Starting it splits the stream; the client's first words are its setup.
+    let fb = Arc::new(Framebuffer::new(1, 1));
+    let (_reader, writer) = authed.start(fb);
+    let mut server = server.await.unwrap();
+    assert_eq!(server.read_u8().await.unwrap(), 0); // SetPixelFormat
+    writer.close();
+}
+
+#[tokio::test]
+async fn a_wrong_password_over_a_stream_is_refused() {
+    let (client, server) = tokio::io::duplex(64 * 1024);
+    tokio::spawn(serve_vnc_auth(server, "secret12"));
+    let hs = halo_proto_vnc::connect_stream(client, Duration::from_secs(5))
+        .await
+        .unwrap();
+    match hs.auth_vnc("wrong").await {
+        Err(VncError::AuthFailed(reason)) => assert_eq!(reason, "Denied"),
+        other => panic!("unexpected: {:?}", other.map(|_| ())),
+    }
+}
+
+#[tokio::test]
+async fn a_silent_stream_times_out() {
+    let (client, _server) = tokio::io::duplex(1024);
+    let r = halo_proto_vnc::connect_stream(client, Duration::from_millis(100)).await;
+    assert!(matches!(r, Err(VncError::Timeout)));
+}
````

- [ ] **Step 2: Run this task's tests.**

```bash
cargo test -p halo-proto-vnc --locked
```

Expected: all pass: every existing test unchanged, plus sign-in, wrong password (`AuthFailed("Denied")`) and a silent stream (`Timeout`) over a duplex stream.

- [ ] **Step 3: Gate.** Run the per-task gate (Global Constraints). Expected: 524 tests pass, none fail.

- [ ] **Step 4: Commit.** Stage every file in **Files** (and `Cargo.lock` if it changed), then commit with this message, ending with your session's attribution line:

```text
refactor(vnc): run the VNC client over any byte stream

Add the VncStream trait (blanket-implemented for any async stream that is
Unpin + Send + 'static) and connect_stream(stream, timeout). Handshake and
Authed now hold a Box<dyn VncStream>, and the reader and writer tasks use
tokio::io::split instead of TcpStream::into_split. connect(params) still
resolves, opens TCP and sets nodelay and keepalive as before, then shares
the greeting code with connect_stream, so VNC and Screen Sharing behave
exactly as they did and the existing tests are unchanged.

New tests drive a hand-written server over tokio::io::duplex: a full
sign-in and start, a refused password, and a silent stream timing out.
```


---

### Task 3: Model, store, sync and inspector — the Proxmox Console endpoint

**Files:**
- Modify: `crates/core-model/src/lib.rs`, `crates/core-model/src/node.rs`, `crates/core-model/src/protocol.rs`, `crates/core-model/src/resolve.rs`, `crates/core-store/src/apply.rs`, `crates/core-store/src/repository.rs`, `crates/core-sync/src/clocks.rs`, `crates/core-sync/tests/model_rules.rs`, `crates/ffi/src/graphical.rs`, `crates/ffi/src/inspector.rs`, `crates/ffi/src/tree.rs`

**Interfaces:**
- **Produces** (`core-model`):
  - `Protocol::Proxmox` (serde `proxmox`, default port 8006); `GuestKind { Qemu, Lxc }`; `ProxmoxGuest { node, vmid: u32, kind, name: Option<String> }`; `ProxmoxSettings { guest: Option<ProxmoxGuest>, console: VncSettings }`; `ProtocolSettings::Proxmox`; `Defaults.proxmox: ProtocolDefaults<VncSettings>` (`#[serde(default)]`).
  - `EffectiveSettings::Proxmox(EffectiveProxmox { guest, console: EffectiveVnc })`, resolved with `resolve_vnc`; the guest is never inherited.
  - `SCHEMA_VERSION = 3`, `BASE_SCHEMA_VERSION = 2`, `PROXMOX_SCHEMA_VERSION = 3`, `node_schema(&Node) -> u32`.
- **Produces** (`core-store`): `seal_payload` stamps the schema the payload needs, in the row and in the AAD; tombstones are stamped `BASE_SCHEMA_VERSION`.
- **Produces** (`core-sync`): `/kind/endpoints/*/settings/guest` is atomic in `NODE_RULES`.
- **Produces** (`ffi`): inspector protocol "Proxmox Console" with fields `proxmox.quality`, `proxmox.view_only`, `proxmox.clipboard`, `proxmox.resize_to_window`, `proxmox.scaling`, and Proxmox folder defaults; `ProtocolTag::Proxmox`; `HaloCore::proxmox_guest(host, endpoint) -> Option<ProxmoxGuestRecord>` and `set_proxmox_guest(host, endpoint, Option<ProxmoxGuestRecord>)` with `ProxmoxGuestRecord { node, vmid, kind: GuestKindRecord, name }`.

Spec §6, with two changes recorded in spec §13 by Task 10: the schema stamp is per record, and the guest merges as one value when syncing. `SCHEMA_VERSION` becomes 3, the highest schema this app reads, but a row is stamped 3 only when it is a computer with a Proxmox endpoint; every other row, folders and deletions included, stays at 2, so older apps keep reading everything else. The inspector shows Proxmox like VNC. `open_graphical` still refuses Proxmox until Task 9.

The Swift app doesn't compile against this FFI until Task 9 (a new `ProtocolTag` case); the Rust workspace does.

- [ ] **Step 1: Apply the change.** Save this diff to `task-3.diff` and run `git apply task-3.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/crates/core-model/src/lib.rs b/crates/core-model/src/lib.rs
index 6af09b5..628d329 100644
--- a/crates/core-model/src/lib.rs
+++ b/crates/core-model/src/lib.rs
@@ -10,13 +10,22 @@ pub mod sort_key;
 pub mod tree;
 pub mod trust;
 
-/// Version of the record payloads this build writes. 1: the bare record JSON.
-/// 2: `{"r": record, "c": clocks}` (iCloud sync). Both are read.
-pub const SCHEMA_VERSION: u32 = 2;
+/// The highest record schema this build reads. 1: the bare record JSON.
+/// 2: `{"r": record, "c": clocks}` (iCloud sync). 3: a computer holding a
+/// Proxmox endpoint, which older apps can't decode. All three are read.
+/// Rows above this are kept untouched, never opened.
+pub const SCHEMA_VERSION: u32 = 3;
+
+/// The schema of every row that needs nothing newer than the sync format.
+pub const BASE_SCHEMA_VERSION: u32 = 2;
+
+/// The schema of a computer with a Proxmox endpoint: an app that stops at
+/// [`BASE_SCHEMA_VERSION`] leaves such a row alone instead of quarantining it.
+pub const PROXMOX_SCHEMA_VERSION: u32 = 3;
 
 pub use credential::{Credential, CredentialSecret};
 pub use inherit::{CredRef, Inheritable, Origin, Resolved};
-pub use node::{Endpoint, Folder, Host, Node, NodeKind};
+pub use node::{node_schema, Endpoint, Folder, Host, Node, NodeKind};
 pub use protocol::*;
 pub use resolve::*;
 pub use secret::SecretText;
diff --git a/crates/core-model/src/node.rs b/crates/core-model/src/node.rs
index 8c79b83..5fe7bb2 100644
--- a/crates/core-model/src/node.rs
+++ b/crates/core-model/src/node.rs
@@ -26,8 +26,27 @@ pub struct Node {
     pub kind: NodeKind,
 }
 
+/// The record schema a node needs: 3 for a computer with a Proxmox endpoint,
+/// otherwise 2. Folder defaults never raise it: an older app ignores the
+/// `proxmox` key in `Defaults` (no struct denies unknown fields).
+pub fn node_schema(node: &Node) -> u32 {
+    match node.as_host() {
+        Some(h)
+            if h.endpoints
+                .values()
+                .any(|e| matches!(e.settings, ProtocolSettings::Proxmox(_))) =>
+        {
+            crate::PROXMOX_SCHEMA_VERSION
+        }
+        _ => crate::BASE_SCHEMA_VERSION,
+    }
+}
+
 #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
 #[serde(tag = "type", rename_all = "snake_case")]
+// A folder carries a set of defaults per protocol; boxing it would touch every
+// match on `NodeKind` for no gain, as nodes are few and mostly held in one map.
+#[allow(clippy::large_enum_variant)]
 pub enum NodeKind {
     Folder(Folder),
     Host(Host),
diff --git a/crates/core-model/src/protocol.rs b/crates/core-model/src/protocol.rs
index 72396b3..df55f5b 100644
--- a/crates/core-model/src/protocol.rs
+++ b/crates/core-model/src/protocol.rs
@@ -9,6 +9,7 @@ pub enum Protocol {
     Ssh,
     Vnc,
     ScreenSharing,
+    Proxmox,
 }
 
 impl Protocol {
@@ -17,6 +18,7 @@ impl Protocol {
             Protocol::Rdp => 3389,
             Protocol::Ssh => 22,
             Protocol::Vnc | Protocol::ScreenSharing => 5900,
+            Protocol::Proxmox => 8006,
         }
     }
 }
@@ -131,6 +133,32 @@ pub struct ScreenSharingSettings {
     pub resize_to_window: Inheritable<bool>,
 }
 
+/// Which kind of Proxmox guest a console belongs to.
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
+#[serde(rename_all = "snake_case")]
+pub enum GuestKind {
+    Qemu,
+    Lxc,
+}
+
+/// The guest a Proxmox endpoint opens: a VM or container on one node.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct ProxmoxGuest {
+    pub node: String,
+    pub vmid: u32,
+    pub kind: GuestKind,
+    /// Display only, from the picker: "web-01 (104)".
+    pub name: Option<String>,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
+pub struct ProxmoxSettings {
+    /// Which guest. Per computer, never inherited; `None` until one is chosen.
+    pub guest: Option<ProxmoxGuest>,
+    /// The console's display settings, inherited as VNC's are.
+    pub console: VncSettings,
+}
+
 /// An endpoint's own settings. The variant decides the endpoint's protocol.
 #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
 #[serde(tag = "protocol", rename_all = "snake_case")]
@@ -139,6 +167,7 @@ pub enum ProtocolSettings {
     Ssh(SshSettings),
     Vnc(VncSettings),
     ScreenSharing(ScreenSharingSettings),
+    Proxmox(ProxmoxSettings),
 }
 
 impl ProtocolSettings {
@@ -150,6 +179,7 @@ impl ProtocolSettings {
             Protocol::ScreenSharing => {
                 ProtocolSettings::ScreenSharing(ScreenSharingSettings::default())
             }
+            Protocol::Proxmox => ProtocolSettings::Proxmox(ProxmoxSettings::default()),
         }
     }
 
@@ -159,6 +189,7 @@ impl ProtocolSettings {
             ProtocolSettings::Ssh(_) => Protocol::Ssh,
             ProtocolSettings::Vnc(_) => Protocol::Vnc,
             ProtocolSettings::ScreenSharing(_) => Protocol::ScreenSharing,
+            ProtocolSettings::Proxmox(_) => Protocol::Proxmox,
         }
     }
 }
@@ -180,6 +211,9 @@ pub struct Defaults {
     pub ssh: ProtocolDefaults<SshSettings>,
     pub vnc: ProtocolDefaults<VncSettings>,
     pub screen_sharing: ProtocolDefaults<ScreenSharingSettings>,
+    /// Added after v1 records were written, so it defaults when missing.
+    #[serde(default)]
+    pub proxmox: ProtocolDefaults<VncSettings>,
 }
 
 impl Defaults {
@@ -189,6 +223,7 @@ impl Defaults {
             Protocol::Ssh => self.ssh.credential,
             Protocol::Vnc => self.vnc.credential,
             Protocol::ScreenSharing => self.screen_sharing.credential,
+            Protocol::Proxmox => self.proxmox.credential,
         }
     }
 
@@ -198,6 +233,7 @@ impl Defaults {
             Protocol::Ssh => &self.ssh.port,
             Protocol::Vnc => &self.vnc.port,
             Protocol::ScreenSharing => &self.screen_sharing.port,
+            Protocol::Proxmox => &self.proxmox.port,
         }
     }
 }
@@ -242,6 +278,7 @@ mod tests {
         assert_eq!(Protocol::Ssh.default_port(), 22);
         assert_eq!(Protocol::Vnc.default_port(), 5900);
         assert_eq!(Protocol::ScreenSharing.default_port(), 5900);
+        assert_eq!(Protocol::Proxmox.default_port(), 8006);
     }
 
     #[test]
@@ -251,6 +288,7 @@ mod tests {
             Protocol::Ssh,
             Protocol::Vnc,
             Protocol::ScreenSharing,
+            Protocol::Proxmox,
         ] {
             assert_eq!(ProtocolSettings::new_default(p).protocol(), p);
         }
@@ -280,4 +318,71 @@ mod tests {
         assert_eq!(d.port_for(Protocol::Ssh), &Inheritable::Value(2222));
         assert_eq!(d.port_for(Protocol::Vnc), &Inheritable::Inherit);
     }
+
+    #[test]
+    fn defaults_written_before_proxmox_still_load() {
+        let old = r#"{"credential":{"mode":"inherit"},
+            "rdp":{"credential":{"mode":"inherit"},"port":{"mode":"inherit"},"settings":{"display":{"resolution":{"mode":"inherit"},"scaling":{"mode":"inherit"},"dpi_scale":{"mode":"inherit"}},"color_depth":{"mode":"inherit"},"nla":{"mode":"inherit"},"audio":{"mode":"inherit"},"clipboard":{"mode":"inherit"},"keyboard_layout":{"mode":"inherit"}}},
+            "ssh":{"credential":{"mode":"inherit"},"port":{"mode":"inherit"},"settings":{"term_type":{"mode":"inherit"},"font_family":{"mode":"inherit"},"font_size":{"mode":"inherit"},"theme":{"mode":"inherit"},"keepalive_secs":{"mode":"inherit"},"initial_command":{"mode":"inherit"}}},
+            "vnc":{"credential":{"mode":"inherit"},"port":{"mode":"value","value":5901},"settings":{"quality":{"mode":"inherit"},"view_only":{"mode":"inherit"},"clipboard":{"mode":"inherit"},"scaling":{"mode":"inherit"}}},
+            "screen_sharing":{"credential":{"mode":"inherit"},"port":{"mode":"inherit"},"settings":{"auth_mode":{"mode":"inherit"},"quality":{"mode":"inherit"},"clipboard":{"mode":"inherit"},"scaling":{"mode":"inherit"}}}}"#;
+        let d: Defaults = serde_json::from_str(old).unwrap();
+        assert_eq!(d.proxmox, ProtocolDefaults::default());
+        assert_eq!(d.vnc.port, Inheritable::Value(5901));
+    }
+
+    #[test]
+    fn a_vnc_record_still_loads_beside_the_proxmox_variant() {
+        // An endpoint written by an older app (no Proxmox anywhere) is unchanged.
+        let old = r#"{"protocol":"vnc","quality":{"mode":"value","value":"low"},"view_only":{"mode":"inherit"},"clipboard":{"mode":"inherit"},"scaling":{"mode":"inherit"}}"#;
+        let s = serde_json::from_str::<ProtocolSettings>(old).unwrap();
+        assert_eq!(s.protocol(), Protocol::Vnc);
+    }
+
+    #[test]
+    fn proxmox_settings_round_trip_with_snake_case_names() {
+        let s = ProtocolSettings::Proxmox(ProxmoxSettings {
+            guest: Some(ProxmoxGuest {
+                node: "pve1".into(),
+                vmid: 104,
+                kind: GuestKind::Lxc,
+                name: Some("web-01 (104)".into()),
+            }),
+            console: VncSettings::default(),
+        });
+        let json = serde_json::to_string(&s).unwrap();
+        assert!(json.contains(r#""protocol":"proxmox""#));
+        assert!(json.contains(r#""kind":"lxc""#));
+        assert_eq!(serde_json::from_str::<ProtocolSettings>(&json).unwrap(), s);
+        assert_eq!(
+            serde_json::to_string(&GuestKind::Qemu).unwrap(),
+            r#""qemu""#
+        );
+        assert_eq!(
+            serde_json::to_string(&Protocol::Proxmox).unwrap(),
+            r#""proxmox""#
+        );
+    }
+
+    #[test]
+    fn defaults_lookup_covers_proxmox() {
+        let id = Uuid::new_v4();
+        let mut d = Defaults::default();
+        d.proxmox.credential = CredRef::Saved(id);
+        d.proxmox.port = Inheritable::Value(8007);
+        assert_eq!(d.credential_for(Protocol::Proxmox), CredRef::Saved(id));
+        assert_eq!(d.port_for(Protocol::Proxmox), &Inheritable::Value(8007));
+        assert_eq!(d.credential_for(Protocol::Vnc), CredRef::Inherit);
+    }
+
+    #[test]
+    fn unknown_keys_are_ignored_so_older_apps_read_defaults_with_proxmox() {
+        // No model struct denies unknown fields: an app without `proxmox` in
+        // `Defaults` skips the key, which is why folders need no higher schema.
+        let json = serde_json::to_string(&Defaults::default()).unwrap();
+        assert!(json.contains(r#""proxmox""#));
+        let mut v: serde_json::Value = serde_json::from_str(&json).unwrap();
+        v["added_by_a_future_app"] = serde_json::json!(1);
+        assert!(serde_json::from_value::<Defaults>(v).is_ok());
+    }
 }
diff --git a/crates/core-model/src/resolve.rs b/crates/core-model/src/resolve.rs
index b5d61e5..ab53896 100644
--- a/crates/core-model/src/resolve.rs
+++ b/crates/core-model/src/resolve.rs
@@ -4,7 +4,8 @@ use crate::inherit::{CredRef, Inheritable, Origin, Resolved};
 use crate::node::{Endpoint, Host};
 use crate::protocol::{
     ArdAuthMode, AudioMode, ColorDepth, Defaults, DpiScale, Protocol, ProtocolSettings,
-    RdpSettings, Resolution, Scaling, ScreenSharingSettings, SshSettings, VncQuality, VncSettings,
+    ProxmoxGuest, ProxmoxSettings, RdpSettings, Resolution, Scaling, ScreenSharingSettings,
+    SshSettings, VncQuality, VncSettings,
 };
 use crate::tree::{Tree, TreeError};
 
@@ -26,6 +27,7 @@ pub enum EffectiveSettings {
     Ssh(EffectiveSsh),
     Vnc(EffectiveVnc),
     ScreenSharing(EffectiveScreenSharing),
+    Proxmox(EffectiveProxmox),
 }
 
 #[derive(Debug, Clone, PartialEq, Eq)]
@@ -59,6 +61,13 @@ pub struct EffectiveVnc {
     pub resize_to_window: Resolved<bool>,
 }
 
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct EffectiveProxmox {
+    /// The endpoint's own; never inherited.
+    pub guest: Option<ProxmoxGuest>,
+    pub console: EffectiveVnc,
+}
+
 #[derive(Debug, Clone, PartialEq, Eq)]
 pub struct EffectiveScreenSharing {
     pub auth_mode: Resolved<ArdAuthMode>,
@@ -228,9 +237,25 @@ fn resolve_ssh(own: &SshSettings, folders: &[(Origin, &Defaults)]) -> EffectiveS
 }
 
 fn resolve_vnc(own: &VncSettings, folders: &[(Origin, &Defaults)]) -> EffectiveVnc {
-    let layers: Vec<(Origin, &VncSettings)> = std::iter::once((Origin::Own, own))
-        .chain(folders.iter().map(|(o, d)| (*o, &d.vnc.settings)))
-        .collect();
+    resolve_vnc_layers(own, folders.iter().map(|(o, d)| (*o, &d.vnc.settings)))
+}
+
+fn resolve_proxmox(own: &ProxmoxSettings, folders: &[(Origin, &Defaults)]) -> EffectiveProxmox {
+    EffectiveProxmox {
+        guest: own.guest.clone(),
+        console: resolve_vnc_layers(
+            &own.console,
+            folders.iter().map(|(o, d)| (*o, &d.proxmox.settings)),
+        ),
+    }
+}
+
+fn resolve_vnc_layers<'a>(
+    own: &'a VncSettings,
+    folders: impl Iterator<Item = (Origin, &'a VncSettings)>,
+) -> EffectiveVnc {
+    let layers: Vec<(Origin, &VncSettings)> =
+        std::iter::once((Origin::Own, own)).chain(folders).collect();
     EffectiveVnc {
         quality: first_set(
             layers.iter().map(|(o, s)| (*o, &s.quality)),
@@ -306,6 +331,9 @@ impl Tree {
             ProtocolSettings::ScreenSharing(s) => {
                 EffectiveSettings::ScreenSharing(resolve_screen_sharing(s, &folders))
             }
+            ProtocolSettings::Proxmox(s) => {
+                EffectiveSettings::Proxmox(resolve_proxmox(s, &folders))
+            }
         }
     }
 
@@ -873,4 +901,52 @@ mod tests {
             TreeError::EndpointNotFound(missing)
         );
     }
+
+    #[test]
+    fn proxmox_inherits_console_settings_credential_and_port_but_not_the_guest() {
+        use crate::protocol::{GuestKind, ProxmoxGuest, ProxmoxSettings};
+        let mut fx = fixture();
+        let token = Uuid::new_v4();
+        let d = &mut fx
+            .tree
+            .get_mut(fx.prod)
+            .unwrap()
+            .as_folder_mut()
+            .unwrap()
+            .defaults;
+        d.proxmox.credential = CredRef::Saved(token);
+        d.proxmox.port = Inheritable::Value(8007);
+        d.proxmox.settings.view_only = Inheritable::Value(true);
+        // VNC defaults on the same folder must not leak into Proxmox.
+        d.vnc.settings.quality = Inheritable::Value(VncQuality::Low);
+
+        let guest = ProxmoxGuest {
+            node: "pve1".into(),
+            vmid: 100,
+            kind: GuestKind::Qemu,
+            name: None,
+        };
+        let mut host = Node::new_host("pve", Some(fx.prod), "k", "10.0.0.5");
+        let ep =
+            host.as_host_mut()
+                .unwrap()
+                .add_endpoint(Endpoint::new(ProtocolSettings::Proxmox(ProxmoxSettings {
+                    guest: Some(guest.clone()),
+                    console: Default::default(),
+                })));
+        let host_id = host.id;
+        fx.tree.upsert(host);
+
+        let e = fx.tree.resolve(host_id, ep).unwrap();
+        assert_eq!(e.protocol, Protocol::Proxmox);
+        assert_eq!(e.port.value, 8007);
+        assert_eq!(e.credential.value, CredRef::Saved(token));
+        let EffectiveSettings::Proxmox(p) = e.settings else {
+            panic!("not proxmox")
+        };
+        assert_eq!(p.guest, Some(guest));
+        assert!(p.console.view_only.value);
+        assert_eq!(p.console.view_only.origin, Origin::Folder(fx.prod));
+        assert_eq!(p.console.quality.value, VncQuality::High);
+    }
 }
diff --git a/crates/core-store/src/apply.rs b/crates/core-store/src/apply.rs
index 0b68a20..152a81e 100644
--- a/crates/core-store/src/apply.rs
+++ b/crates/core-store/src/apply.rs
@@ -763,6 +763,48 @@ mod tests {
         assert!(p.c.values().all(|h| h.wall_ms == 2_000), "fresh clocks win");
     }
 
+    #[test]
+    fn a_schema_3_proxmox_host_syncs_between_devices_and_merges() {
+        use halo_core_model::{Endpoint, ProtocolSettings};
+        let key = VaultKey::generate();
+        let (mut mac, mut phone) = (device(&key), device(&key));
+        let mut host = Node::new_host("pve", None, "V", "10.0.0.5");
+        host.as_host_mut()
+            .unwrap()
+            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
+                Protocol::Proxmox,
+            )));
+        mac.save_node(&host, 1_000).unwrap();
+        assert_eq!(mac.store().get(host.id).unwrap().unwrap().schema, 3);
+
+        // A plain apply of the copy.
+        assert_eq!(
+            phone
+                .merge_remote(&sent(&mac, host.id, b"t1"), 2_000)
+                .unwrap(),
+            Merged::Changed
+        );
+        assert_eq!(node(&mut phone, host.id), host);
+
+        // Both edit: the merge re-seals at schema 3 (AAD included) and loads.
+        let mut a = host.clone();
+        a.name = "pve-a".into();
+        mac.save_node(&a, 3_000).unwrap();
+        let mut b = host.clone();
+        b.notes = "lab".into();
+        phone.save_node(&b, 3_500).unwrap();
+        phone
+            .merge_remote(&sent(&mac, host.id, b"t2"), 4_000)
+            .unwrap();
+        let row = phone.store().get(host.id).unwrap().unwrap();
+        assert_eq!(row.schema, 3);
+        let merged = node(&mut phone, host.id);
+        assert_eq!(
+            (merged.name.as_str(), merged.notes.as_str()),
+            ("pve-a", "lab")
+        );
+    }
+
     #[test]
     fn a_newer_schema_copy_keeps_an_unpushed_local_edit_in_quarantine() {
         let key = VaultKey::generate();
diff --git a/crates/core-store/src/repository.rs b/crates/core-store/src/repository.rs
index 285cb65..0e4ca81 100644
--- a/crates/core-store/src/repository.rs
+++ b/crates/core-store/src/repository.rs
@@ -1,12 +1,13 @@
 use halo_core_model::{
-    Credential, InsecureAck, InsecureKind, KnownHost, Node, PinnedCert, Protocol, Tree,
-    SCHEMA_VERSION,
+    node_schema, Credential, InsecureAck, InsecureKind, KnownHost, Node, PinnedCert, Protocol,
+    Tree, BASE_SCHEMA_VERSION, SCHEMA_VERSION,
 };
 use halo_core_sync::{
     stamp, Clock, Hlc, Payload, Rules, CREDENTIAL_RULES, NODE_RULES, TRUST_RULES,
 };
 use halo_core_vault::{open, seal, Envelope, RecordAad, VaultError, VaultKey};
 use serde::de::DeserializeOwned;
+use serde::Deserialize as _;
 use serde::Serialize;
 use uuid::Uuid;
 use zeroize::Zeroizing;
@@ -341,7 +342,9 @@ impl Repository {
         let row = RecordRow {
             id,
             rtype: rtype.to_owned(),
-            schema: SCHEMA_VERSION,
+            // Readable by every app that can read the sync format, so an
+            // older device still applies the delete.
+            schema: BASE_SCHEMA_VERSION,
             envelope: Vec::new(),
             deleted: true,
             version: None,
@@ -430,7 +433,17 @@ impl Repository {
         Ok(())
     }
 
-    /// Seals a payload as a schema-2 row (no version; the store keeps the old one).
+    /// The schema a record needs: a computer with a Proxmox endpoint is 3 so
+    /// older apps keep it untouched; everything else is 2. A node this build
+    /// can't parse gets the newest, the safe side.
+    fn schema_for(rtype: &str, payload: &Payload) -> u32 {
+        if rtype != RTYPE_NODE {
+            return BASE_SCHEMA_VERSION;
+        }
+        Node::deserialize(&payload.r).map_or(SCHEMA_VERSION, |n| node_schema(&n))
+    }
+
+    /// Seals a payload as a row at the schema it needs (no version; the store keeps the old one).
     pub fn seal_payload(
         &self,
         id: Uuid,
@@ -438,16 +451,17 @@ impl Repository {
         payload: &Payload,
     ) -> Result<RecordRow, RepoError> {
         let plaintext = Zeroizing::new(serde_json::to_vec(payload)?);
+        let schema = Self::schema_for(rtype, payload);
         let aad = RecordAad {
             record_id: id,
             record_type: rtype,
-            schema_version: SCHEMA_VERSION,
+            schema_version: schema,
         };
         let envelope = seal(&self.key, self.key_id, &aad, &plaintext)?;
         Ok(RecordRow {
             id,
             rtype: rtype.to_owned(),
-            schema: SCHEMA_VERSION,
+            schema,
             envelope: envelope.to_bytes(),
             deleted: false,
             version: None,
@@ -518,7 +532,7 @@ mod tests {
         let needle = b"very-secret-hostname";
         assert!(!row.envelope.windows(needle.len()).any(|w| w == needle));
         assert_eq!(row.rtype, RTYPE_NODE);
-        assert_eq!(row.schema, SCHEMA_VERSION);
+        assert_eq!(row.schema, BASE_SCHEMA_VERSION);
     }
 
     #[test]
@@ -589,7 +603,7 @@ mod tests {
         renamed.name = "Renamed".into();
         r.save_node(&renamed, 5).unwrap();
         let stored = r.store().get(folder.id).unwrap().unwrap();
-        assert_eq!(stored.schema, SCHEMA_VERSION);
+        assert_eq!(stored.schema, BASE_SCHEMA_VERSION);
         let p = r.payload(&stored).unwrap();
         assert!(p.c.contains_key("/name"));
         assert!(
@@ -703,6 +717,95 @@ mod tests {
         assert!(loaded.tree.get(host.id).is_none());
     }
 
+    fn host_with(protocol: Protocol) -> Node {
+        let mut host = Node::new_host("pve", None, "V", "10.0.0.5");
+        host.as_host_mut()
+            .unwrap()
+            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(protocol)));
+        host
+    }
+
+    #[test]
+    fn a_proxmox_host_is_stamped_schema_3_and_other_records_stay_at_2() {
+        let mut r = repo();
+        let vnc = host_with(Protocol::Vnc);
+        let pve = host_with(Protocol::Proxmox);
+        let mut folder = Node::new_folder("Prod", None, "V");
+        // Folder defaults for Proxmox don't raise the schema: older apps ignore the key.
+        folder.as_folder_mut().unwrap().defaults.proxmox.port =
+            halo_core_model::Inheritable::Value(8007);
+        for n in [&vnc, &pve, &folder] {
+            r.save_node(n, 1).unwrap();
+        }
+        let schema = |r: &Repository, id| r.store().get(id).unwrap().unwrap().schema;
+        assert_eq!(schema(&r, vnc.id), 2);
+        assert_eq!(schema(&r, pve.id), 3);
+        assert_eq!(schema(&r, folder.id), 2);
+        assert_eq!(schema(&r, vnc.id), BASE_SCHEMA_VERSION);
+        assert_eq!(schema(&r, pve.id), SCHEMA_VERSION);
+    }
+
+    #[test]
+    fn a_host_that_loses_its_proxmox_endpoint_goes_back_to_schema_2() {
+        let mut r = repo();
+        let mut host = host_with(Protocol::Proxmox);
+        r.save_node(&host, 1).unwrap();
+        assert_eq!(r.store().get(host.id).unwrap().unwrap().schema, 3);
+        host.as_host_mut().unwrap().endpoints.clear();
+        r.save_node(&host, 2).unwrap();
+        assert_eq!(r.store().get(host.id).unwrap().unwrap().schema, 2);
+        host.as_host_mut()
+            .unwrap()
+            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
+                Protocol::Proxmox,
+            )));
+        r.save_node(&host, 3).unwrap();
+        assert_eq!(r.store().get(host.id).unwrap().unwrap().schema, 3);
+    }
+
+    #[test]
+    fn a_schema_3_row_round_trips_through_load_and_is_sealed_with_its_schema() {
+        let mut r = repo();
+        let host = host_with(Protocol::Proxmox);
+        r.save_node(&host, 1).unwrap();
+        let loaded = r.load_tree(2).unwrap();
+        assert_eq!(loaded.newer_schema, 0);
+        assert_eq!(loaded.quarantined, 0);
+        assert_eq!(loaded.tree.get(host.id), Some(&host));
+        // The schema is in the AAD: claiming 2 for a schema-3 envelope fails to open.
+        let mut row = r.store().get(host.id).unwrap().unwrap();
+        row.schema = 2;
+        assert!(matches!(
+            r.payload(&row),
+            Err(RepoError::Vault(VaultError::Decrypt))
+        ));
+    }
+
+    #[test]
+    fn a_delete_is_a_schema_2_tombstone_even_for_a_proxmox_host() {
+        let mut r = repo();
+        let host = host_with(Protocol::Proxmox);
+        r.save_node(&host, 1).unwrap();
+        r.delete_record(host.id, RTYPE_NODE, 2).unwrap();
+        let row = r.store().get(host.id).unwrap().unwrap();
+        assert!(row.deleted);
+        assert_eq!(row.schema, BASE_SCHEMA_VERSION);
+    }
+
+    #[test]
+    fn a_proxmox_row_is_above_what_an_older_app_reads() {
+        // An app whose SCHEMA_VERSION is BASE_SCHEMA_VERSION takes the
+        // `row.schema > SCHEMA_VERSION` branch for this row (kept untouched,
+        // counted as newer, never opened); `newer_schema_records_are_left_alone`
+        // drives that branch with SCHEMA_VERSION + 1.
+        let mut r = repo();
+        let host = host_with(Protocol::Proxmox);
+        r.save_node(&host, 1).unwrap();
+        let row = r.store().get(host.id).unwrap().unwrap();
+        assert!(row.schema > BASE_SCHEMA_VERSION);
+        assert!(row.schema <= SCHEMA_VERSION);
+    }
+
     #[test]
     fn newer_schema_records_are_left_alone() {
         let mut r = repo();
diff --git a/crates/core-sync/src/clocks.rs b/crates/core-sync/src/clocks.rs
index 66fc7f8..a0250f1 100644
--- a/crates/core-sync/src/clocks.rs
+++ b/crates/core-sync/src/clocks.rs
@@ -52,7 +52,9 @@ pub struct Rules {
 }
 
 pub const NODE_RULES: Rules = Rules {
-    atomic: &[],
+    // A Proxmox endpoint's guest (node, vmid, kind, name) names one machine:
+    // merging it field by field could pair one device's node with another's vmid.
+    atomic: &["/kind/endpoints/*/settings/guest"],
     maps: &["/kind/endpoints"],
 };
 
@@ -247,6 +249,22 @@ mod tests {
         assert!(!stamp(&NODE_RULES, Some(&moved), &moved, &mut c, at(3)));
     }
 
+    #[test]
+    fn a_proxmox_guest_is_one_unit() {
+        let ep = |vmid: u32| {
+            json!({"kind": {"type": "host", "endpoints": {"e1": {"settings": {
+                "protocol": "proxmox",
+                "guest": {"node": "pve1", "vmid": vmid, "kind": "qemu", "name": null}
+            }}}}})
+        };
+        let mut c = Clocks::new();
+        stamp(&NODE_RULES, None, &ep(100), &mut c, at(1));
+        assert_eq!(c["/kind/endpoints/e1/settings/guest"], at(1));
+        assert!(!c.keys().any(|k| k.contains("/guest/")));
+        stamp(&NODE_RULES, Some(&ep(100)), &ep(101), &mut c, at(2));
+        assert_eq!(c["/kind/endpoints/e1/settings/guest"], at(2));
+    }
+
     #[test]
     fn inheritable_values_and_secrets_are_one_unit() {
         let old = json!({"port": {"mode": "inherit"}});
diff --git a/crates/core-sync/tests/model_rules.rs b/crates/core-sync/tests/model_rules.rs
index 80e27eb..ebcee6c 100644
--- a/crates/core-sync/tests/model_rules.rs
+++ b/crates/core-sync/tests/model_rules.rs
@@ -2,7 +2,8 @@
 //! (one that picks a variant by a `type`, `kind` or `protocol` key) must be
 //! merged whole, or be one whose variant never changes after creation.
 use halo_core_model::{
-    Credential, CredentialSecret, Endpoint, Node, Protocol, ProtocolSettings, SecretText,
+    Credential, CredentialSecret, Endpoint, GuestKind, Node, Protocol, ProtocolSettings,
+    ProxmoxGuest, SecretText,
 };
 use halo_core_sync::{Rules, CREDENTIAL_RULES, NODE_RULES};
 use serde_json::Value;
@@ -52,11 +53,23 @@ fn hosts_with_every_protocol_and_folders_follow_the_rules() {
         Protocol::Ssh,
         Protocol::Vnc,
         Protocol::ScreenSharing,
+        Protocol::Proxmox,
     ] {
         host.as_host_mut()
             .unwrap()
             .add_endpoint(Endpoint::new(ProtocolSettings::new_default(p)));
     }
+    // A chosen guest carries a `kind` key, so it must be merged whole.
+    for ep in host.as_host_mut().unwrap().endpoints.values_mut() {
+        if let ProtocolSettings::Proxmox(s) = &mut ep.settings {
+            s.guest = Some(ProxmoxGuest {
+                node: "pve1".into(),
+                vmid: 100,
+                kind: GuestKind::Qemu,
+                name: Some("web-01 (100)".into()),
+            });
+        }
+    }
     check(&NODE_RULES, &serde_json::to_value(&host).unwrap());
     let folder = Node::new_folder("f", None, "V");
     check(&NODE_RULES, &serde_json::to_value(&folder).unwrap());
diff --git a/crates/ffi/src/graphical.rs b/crates/ffi/src/graphical.rs
index bdc2284..b7d4aaf 100644
--- a/crates/ffi/src/graphical.rs
+++ b/crates/ffi/src/graphical.rs
@@ -477,6 +477,13 @@ mod tests {
             .err()
             .unwrap();
         assert_eq!(err.kind(), ErrorKind::Invalid);
+        let (_, proxmox) = add_host(&core, 8006, Protocol::Proxmox, None);
+        let err = core
+            .clone()
+            .open_graphical(proxmox.to_string(), view())
+            .err()
+            .unwrap();
+        assert_eq!(err.kind(), ErrorKind::Invalid);
         let (_, vnc) = add_host(&core, 5900, Protocol::Vnc, None);
         let err = core
             .clone()
diff --git a/crates/ffi/src/inspector.rs b/crates/ffi/src/inspector.rs
index 95412b9..8520f80 100644
--- a/crates/ffi/src/inspector.rs
+++ b/crates/ffi/src/inspector.rs
@@ -1,10 +1,11 @@
 use std::collections::BTreeMap;
 
 use halo_core_model::{
-    ArdAuthMode, AudioMode, ColorDepth, CredRef, Credential, Defaults, DpiScale, EffectiveRdp,
-    EffectiveScreenSharing, EffectiveSettings, EffectiveSsh, EffectiveVnc, Inheritable, Node,
-    NodeKind, Origin, Protocol, ProtocolSettings, RdpSettings, Resolution, Resolved, Scaling,
-    ScreenSharingSettings, SshSettings, Tree, VncQuality, VncSettings,
+    ArdAuthMode, AudioMode, ColorDepth, CredRef, Credential, Defaults, DpiScale, EffectiveProxmox,
+    EffectiveRdp, EffectiveScreenSharing, EffectiveSettings, EffectiveSsh, EffectiveVnc, GuestKind,
+    Inheritable, Node, NodeKind, Origin, Protocol, ProtocolSettings, ProxmoxGuest, ProxmoxSettings,
+    RdpSettings, Resolution, Resolved, Scaling, ScreenSharingSettings, SshSettings, Tree,
+    VncQuality, VncSettings,
 };
 use uuid::Uuid;
 
@@ -129,6 +130,51 @@ pub enum CredChoice {
     NoCredential,
 }
 
+/// Which kind of Proxmox guest (`GuestKind` across the FFI).
+#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
+pub enum GuestKindRecord {
+    Qemu,
+    Lxc,
+}
+
+/// The guest a Proxmox endpoint opens. `name` is display only.
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct ProxmoxGuestRecord {
+    pub node: String,
+    pub vmid: u32,
+    pub kind: GuestKindRecord,
+    pub name: Option<String>,
+}
+
+impl From<GuestKind> for GuestKindRecord {
+    fn from(k: GuestKind) -> Self {
+        match k {
+            GuestKind::Qemu => Self::Qemu,
+            GuestKind::Lxc => Self::Lxc,
+        }
+    }
+}
+
+impl From<GuestKindRecord> for GuestKind {
+    fn from(k: GuestKindRecord) -> Self {
+        match k {
+            GuestKindRecord::Qemu => Self::Qemu,
+            GuestKindRecord::Lxc => Self::Lxc,
+        }
+    }
+}
+
+impl From<&ProxmoxGuest> for ProxmoxGuestRecord {
+    fn from(g: &ProxmoxGuest) -> Self {
+        Self {
+            node: g.node.clone(),
+            vmid: g.vmid,
+            kind: g.kind.into(),
+            name: g.name.clone(),
+        }
+    }
+}
+
 // ---------- conversions ----------
 
 fn bad_value() -> HaloError {
@@ -420,7 +466,7 @@ impl<S, E, T: Conv> SettingField<S, E> for Field<S, E, T> {
 }
 
 macro_rules! field {
-    ($key:literal, $label:literal, $kind:expr, $valid:expr, $S:ty, $E:ty, $($path:ident).+ ; $eff:ident) => {
+    ($key:literal, $label:literal, $kind:expr, $valid:expr, $S:ty, $E:ty, $($path:ident).+ ; $($eff:ident).+) => {
         Box::new(Field::<$S, $E, _> {
             key: $key,
             label: $label,
@@ -428,7 +474,7 @@ macro_rules! field {
             valid: $valid,
             get: |s| &s.$($path).+,
             get_mut: |s| &mut s.$($path).+,
-            eff: |e| &e.$eff,
+            eff: |e| &e.$($eff).+,
         }) as Box<dyn SettingField<$S, $E>>
     };
 }
@@ -533,6 +579,17 @@ fn vnc_fields() -> Fields<VncSettings, EffectiveVnc> {
     ]
 }
 
+/// The console's display settings: VNC's, under the Proxmox endpoint's `console`.
+fn proxmox_fields() -> Fields<ProxmoxSettings, EffectiveProxmox> {
+    vec![
+        field!("proxmox.quality", "Quality", choice_kind(quality_options()), any, ProxmoxSettings, EffectiveProxmox, console.quality; console.quality),
+        field!("proxmox.view_only", "View only", FieldKind::Toggle, any, ProxmoxSettings, EffectiveProxmox, console.view_only; console.view_only),
+        field!("proxmox.clipboard", "Share clipboard", FieldKind::Toggle, any, ProxmoxSettings, EffectiveProxmox, console.clipboard; console.clipboard),
+        field!("proxmox.resize_to_window", "Resize remote to window", FieldKind::Toggle, any, ProxmoxSettings, EffectiveProxmox, console.resize_to_window; console.resize_to_window),
+        field!("proxmox.scaling", "Scaling", choice_kind(scaling_options()), any, ProxmoxSettings, EffectiveProxmox, console.scaling; console.scaling),
+    ]
+}
+
 fn screen_sharing_fields() -> Fields<ScreenSharingSettings, EffectiveScreenSharing> {
     vec![
         field!("screen_sharing.auth_mode", "Sign in with", choice_kind(ard_options()), any, ScreenSharingSettings, EffectiveScreenSharing, auth_mode; auth_mode),
@@ -558,6 +615,9 @@ fn protocol_fields(
         (ProtocolSettings::ScreenSharing(s), EffectiveSettings::ScreenSharing(e)) => {
             models(screen_sharing_fields(), s, e, tree)
         }
+        (ProtocolSettings::Proxmox(s), EffectiveSettings::Proxmox(e)) => {
+            models(proxmox_fields(), s, e, tree)
+        }
         _ => Vec::new(),
     }
 }
@@ -584,6 +644,7 @@ fn set_protocol_field(
         ProtocolSettings::Ssh(s) => set_in(ssh_fields(), s, key, input),
         ProtocolSettings::Vnc(s) => set_in(vnc_fields(), s, key, input),
         ProtocolSettings::ScreenSharing(s) => set_in(screen_sharing_fields(), s, key, input),
+        ProtocolSettings::Proxmox(s) => set_in(proxmox_fields(), s, key, input),
     }
 }
 
@@ -593,6 +654,7 @@ fn protocol_title(p: Protocol) -> &'static str {
         Protocol::Ssh => "SSH",
         Protocol::Vnc => "VNC",
         Protocol::ScreenSharing => "Screen Sharing",
+        Protocol::Proxmox => "Proxmox Console",
     }
 }
 
@@ -604,6 +666,11 @@ fn folder_settings(d: &Defaults, p: Protocol) -> ProtocolSettings {
         Protocol::ScreenSharing => {
             ProtocolSettings::ScreenSharing(d.screen_sharing.settings.clone())
         }
+        // A folder hands down the console settings, never a guest.
+        Protocol::Proxmox => ProtocolSettings::Proxmox(ProxmoxSettings {
+            guest: None,
+            console: d.proxmox.settings.clone(),
+        }),
     }
 }
 
@@ -613,6 +680,7 @@ fn store_folder_settings(d: &mut Defaults, s: ProtocolSettings) {
         ProtocolSettings::Ssh(s) => d.ssh.settings = s,
         ProtocolSettings::Vnc(s) => d.vnc.settings = s,
         ProtocolSettings::ScreenSharing(s) => d.screen_sharing.settings = s,
+        ProtocolSettings::Proxmox(s) => d.proxmox.settings = s.console,
     }
 }
 
@@ -622,6 +690,7 @@ fn folder_port_mut(d: &mut Defaults, p: Protocol) -> &mut Inheritable<u16> {
         Protocol::Ssh => &mut d.ssh.port,
         Protocol::Vnc => &mut d.vnc.port,
         Protocol::ScreenSharing => &mut d.screen_sharing.port,
+        Protocol::Proxmox => &mut d.proxmox.port,
     }
 }
 
@@ -631,6 +700,7 @@ fn folder_credential_mut(d: &mut Defaults, p: Protocol) -> &mut CredRef {
         Protocol::Ssh => &mut d.ssh.credential,
         Protocol::Vnc => &mut d.vnc.credential,
         Protocol::ScreenSharing => &mut d.screen_sharing.credential,
+        Protocol::Proxmox => &mut d.proxmox.credential,
     }
 }
 
@@ -794,6 +864,7 @@ fn node_model(
                 Protocol::Ssh,
                 Protocol::Vnc,
                 Protocol::ScreenSharing,
+                Protocol::Proxmox,
             ] {
                 links.push(InspectorLink {
                     title: format!("{} defaults", protocol_title(p)),
@@ -1072,6 +1143,76 @@ impl HaloCore {
         })
     }
 
+    /// The guest a Proxmox endpoint opens, or `None` until one is chosen.
+    /// Per endpoint: a guest is never inherited from a folder.
+    pub fn proxmox_guest(
+        &self,
+        host: String,
+        endpoint: String,
+    ) -> Result<Option<ProxmoxGuestRecord>, HaloError> {
+        let (host, endpoint) = (parse_id(&host)?, parse_id(&endpoint)?);
+        self.read(|tree, _| {
+            let ep = tree
+                .get(host)
+                .and_then(Node::as_host)
+                .and_then(|h| h.endpoints.get(&endpoint))
+                .ok_or_else(HaloError::not_found)?;
+            match &ep.settings {
+                ProtocolSettings::Proxmox(s) => Ok(s.guest.as_ref().map(Into::into)),
+                _ => Err(HaloError::invalid("This isn't a Proxmox connection.")),
+            }
+        })
+    }
+
+    /// Chooses (or with `None` clears) the guest of a Proxmox endpoint.
+    pub fn set_proxmox_guest(
+        &self,
+        host: String,
+        endpoint: String,
+        guest: Option<ProxmoxGuestRecord>,
+    ) -> Result<(), HaloError> {
+        let (host_id, endpoint) = (parse_id(&host)?, parse_id(&endpoint)?);
+        let guest = guest
+            .map(|g| {
+                let node = g.node.trim().to_owned();
+                if node.is_empty() || g.vmid == 0 {
+                    return Err(HaloError::invalid("Choose a guest."));
+                }
+                Ok(ProxmoxGuest {
+                    node,
+                    vmid: g.vmid,
+                    kind: g.kind.into(),
+                    name: g
+                        .name
+                        .map(|n| n.trim().to_owned())
+                        .filter(|n| !n.is_empty()),
+                })
+            })
+            .transpose()?;
+        self.write(move |repo, tree, _, now| {
+            update_node(repo, tree, host_id, now, |node| {
+                let ep = node
+                    .as_host_mut()
+                    .and_then(|h| h.endpoints.get_mut(&endpoint))
+                    .ok_or_else(HaloError::not_found)?;
+                match &mut ep.settings {
+                    ProtocolSettings::Proxmox(s) => {
+                        s.guest = guest;
+                        Ok(())
+                    }
+                    _ => Err(HaloError::invalid("This isn't a Proxmox connection.")),
+                }
+            })?;
+            Ok((
+                (),
+                ChangeSet {
+                    nodes: vec![host_id.to_string()],
+                    ..ChangeSet::default()
+                },
+            ))
+        })
+    }
+
     pub fn set_credential(&self, target: Target, choice: CredChoice) -> Result<(), HaloError> {
         let node_id = target_node(&target)?;
         self.write(move |repo, tree, credentials, now| {
@@ -1521,6 +1662,153 @@ mod tests {
                 id: f.folder.clone(),
             })
             .unwrap();
-        assert_eq!(folder.links.len(), 4, "one link per protocol's defaults");
+        assert_eq!(folder.links.len(), 5, "one link per protocol's defaults");
+    }
+
+    fn proxmox_host(f: &Fx) -> (String, Target) {
+        let host =
+            f.c.create_host(
+                Some(f.folder.clone()),
+                "pve".into(),
+                "10.0.0.5".into(),
+                vec![ProtocolTag::Proxmox],
+                Position::End,
+            )
+            .unwrap();
+        let ep =
+            f.c.children(Some(f.folder.clone()))
+                .unwrap()
+                .iter()
+                .find(|r| r.id == host)
+                .unwrap()
+                .endpoints[0]
+                .id
+                .clone();
+        let target = Target::Endpoint {
+            host: host.clone(),
+            endpoint: ep.clone(),
+        };
+        (ep, target)
+    }
+
+    #[test]
+    fn a_proxmox_endpoint_shows_port_8006_and_console_settings() {
+        let f = fx();
+        let (_, target) = proxmox_host(&f);
+        let m = f.c.inspector(target.clone()).unwrap();
+        assert!(m.title.ends_with("Proxmox Console"));
+        assert_eq!(field(&m, "port").value, FieldValue::Integer { value: 8006 });
+        assert_eq!(field(&m, "port").origin, OriginModel::BuiltIn);
+        assert_eq!(
+            field(&m, "proxmox.view_only").value,
+            FieldValue::Bool { value: false }
+        );
+        assert!(m.sections.iter().any(|s| s.title == "Proxmox Console"));
+
+        f.c.set_field(
+            target.clone(),
+            "proxmox.view_only".into(),
+            FieldInput::Set {
+                value: FieldValue::Bool { value: true },
+            },
+        )
+        .unwrap();
+        let m = f.c.inspector(target.clone()).unwrap();
+        assert_eq!(
+            field(&m, "proxmox.view_only").value,
+            FieldValue::Bool { value: true }
+        );
+        assert!(field(&m, "proxmox.view_only").overridden);
+        assert_eq!(
+            kind(f.c.set_field(target, "vnc.view_only".into(), FieldInput::Inherit)),
+            ErrorKind::Invalid,
+            "VNC's keys don't apply to a Proxmox endpoint"
+        );
+    }
+
+    #[test]
+    fn folder_defaults_for_proxmox_hand_down_port_and_console_settings() {
+        let f = fx();
+        let (_, target) = proxmox_host(&f);
+        let fp = Target::FolderProtocol {
+            id: f.folder.clone(),
+            protocol: ProtocolTag::Proxmox,
+        };
+        let m = f.c.inspector(fp.clone()).unwrap();
+        assert!(m.title.ends_with("Proxmox Console defaults"));
+        assert!(
+            !m.sections
+                .iter()
+                .flat_map(|s| &s.fields)
+                .any(|x| x.key.contains("guest")),
+            "a guest is never a folder default"
+        );
+        f.c.set_field(
+            fp.clone(),
+            "port".into(),
+            FieldInput::Set {
+                value: FieldValue::Integer { value: 8007 },
+            },
+        )
+        .unwrap();
+        f.c.set_field(
+            fp,
+            "proxmox.clipboard".into(),
+            FieldInput::Set {
+                value: FieldValue::Bool { value: false },
+            },
+        )
+        .unwrap();
+        let m = f.c.inspector(target).unwrap();
+        assert_eq!(field(&m, "port").value, FieldValue::Integer { value: 8007 });
+        assert_eq!(
+            field(&m, "proxmox.clipboard").value,
+            FieldValue::Bool { value: false }
+        );
+        assert!(!field(&m, "proxmox.clipboard").overridden);
+    }
+
+    #[test]
+    fn the_proxmox_guest_is_set_cleared_and_never_inherited() {
+        let f = fx();
+        let (ep, _) = proxmox_host(&f);
+        let host = f.c.children(Some(f.folder.clone())).unwrap()[1].id.clone();
+        assert_eq!(f.c.proxmox_guest(host.clone(), ep.clone()).unwrap(), None);
+
+        let guest = ProxmoxGuestRecord {
+            node: " pve1 ".into(),
+            vmid: 104,
+            kind: GuestKindRecord::Lxc,
+            name: Some("web-01 (104)".into()),
+        };
+        f.c.set_proxmox_guest(host.clone(), ep.clone(), Some(guest))
+            .unwrap();
+        assert_eq!(
+            f.c.proxmox_guest(host.clone(), ep.clone()).unwrap(),
+            Some(ProxmoxGuestRecord {
+                node: "pve1".into(),
+                vmid: 104,
+                kind: GuestKindRecord::Lxc,
+                name: Some("web-01 (104)".into()),
+            })
+        );
+        let bad = ProxmoxGuestRecord {
+            node: "".into(),
+            vmid: 104,
+            kind: GuestKindRecord::Qemu,
+            name: None,
+        };
+        assert_eq!(
+            kind(f.c.set_proxmox_guest(host.clone(), ep.clone(), Some(bad))),
+            ErrorKind::Invalid
+        );
+        // An SSH endpoint has no guest.
+        assert_eq!(
+            kind(f.c.proxmox_guest(host.clone(), f.ssh.clone())),
+            ErrorKind::NotFound
+        );
+        f.c.set_proxmox_guest(host.clone(), ep.clone(), None)
+            .unwrap();
+        assert_eq!(f.c.proxmox_guest(host, ep).unwrap(), None);
     }
 }
diff --git a/crates/ffi/src/tree.rs b/crates/ffi/src/tree.rs
index 66b09d3..1d1fec5 100644
--- a/crates/ffi/src/tree.rs
+++ b/crates/ffi/src/tree.rs
@@ -19,6 +19,7 @@ pub enum ProtocolTag {
     Ssh,
     Vnc,
     ScreenSharing,
+    Proxmox,
 }
 
 impl From<Protocol> for ProtocolTag {
@@ -28,6 +29,7 @@ impl From<Protocol> for ProtocolTag {
             Protocol::Ssh => Self::Ssh,
             Protocol::Vnc => Self::Vnc,
             Protocol::ScreenSharing => Self::ScreenSharing,
+            Protocol::Proxmox => Self::Proxmox,
         }
     }
 }
@@ -39,6 +41,7 @@ impl From<ProtocolTag> for Protocol {
             ProtocolTag::Ssh => Self::Ssh,
             ProtocolTag::Vnc => Self::Vnc,
             ProtocolTag::ScreenSharing => Self::ScreenSharing,
+            ProtocolTag::Proxmox => Self::Proxmox,
         }
     }
 }
````

- [ ] **Step 2: Run this task's tests.**

```bash
cargo test -p halo-core-model -p halo-core-store -p halo-core-sync -p halo-ffi --locked
```

Expected: all pass, including old `Defaults` without a `proxmox` key, the per-record schema stamps (3 for a Proxmox host, 2 for a VNC host and for a folder with Proxmox defaults, back to 2 when the endpoint goes) and the atomic guest merge.

- [ ] **Step 3: Gate.** Run the per-task gate (Global Constraints). Expected: 540 tests pass, none fail.

- [ ] **Step 4: Commit.** Stage every file in **Files** (and `Cargo.lock` if it changed), then commit with this message, ending with your session's attribution line:

```text
feat(proxmox): model a Proxmox Console endpoint and show it in the inspector

Add Protocol::Proxmox (default port 8006), GuestKind, ProxmoxGuest and
ProxmoxSettings { guest, console }, ProtocolSettings::Proxmox and
Defaults.proxmox (serde default, so older folder records still load).
Tree::resolve resolves the console with the VNC rules and carries the
guest through as EffectiveProxmox; the guest is never inherited.

Schema: SCHEMA_VERSION becomes 3, the highest schema this app reads, and
BASE_SCHEMA_VERSION (2) is what everything else is stamped with. A
computer holding a Proxmox endpoint is sealed at schema 3 (node_schema),
in the row and in the AAD, so an older app keeps it untouched and
read-only instead of quarantining it. All other records, tombstones and
folders (older apps ignore the proxmox key in Defaults) stay at 2, and a
host that loses its Proxmox endpoint goes back to 2.

core-sync merges a Proxmox endpoint's guest as one unit, so a node from
one device is never paired with a vmid from another.

The inspector shows "Proxmox Console" like VNC (port, credential, console
settings, folder defaults) and HaloCore gains proxmox_guest and
set_proxmox_guest. open_graphical still refuses Proxmox endpoints.
NodeKind opts out of clippy's large_enum_variant now that a folder's
defaults hold one more protocol.
```


---

### Task 4: `proto-proxmox` — token, errors, model and the WebSocket stream

**Files:**
- Create: `crates/proto-proxmox/Cargo.toml`, `crates/proto-proxmox/src/error.rs`, `crates/proto-proxmox/src/lib.rs`, `crates/proto-proxmox/src/model.rs`, `crates/proto-proxmox/src/token.rs`, `crates/proto-proxmox/src/ws.rs`
- Modify: `Cargo.lock`, `Cargo.toml`

**Interfaces:**
- **Produces** (`halo_proto_proxmox`):
  - `ApiToken { id, secret: Zeroizing<String> }`, `ApiToken::new(id, secret)`, `header_value()` = `PVEAPIToken=<id>=<secret>`; `Debug` hides the secret.
  - `ProxmoxError { Dns, Refused, Timeout, Unreachable, Lost, CertChanged, Unauthorized, Forbidden(String), NoSuchGuest, TooOld, Server(String), Protocol(String) }`, `From<io::Error>`, and `ProxmoxError::from_http(status, body)`: 401 `Unauthorized`, 403 `Forbidden(message)`, 404 or a "does not exist"/"no such" message `NoSuchGuest`, otherwise `Server(message or "HTTP n")`; messages from `message` or the flattened `errors` map, at most 200 characters.
  - `model`: `Kind { Qemu, Lxc }`, `GuestRef { node, vmid, kind }`, `GuestState`, `GuestStatus { state, name, uptime_secs }`, `PowerAction { Start, Reboot, Shutdown, Reset, Stop }` (`allowed_for(Kind)`: no Reset for a container), `TaskState { Running, Stopped { ok, exit_status } }`, `VncProxy { port, ticket, password }` (secrets zeroized and hidden), `GuestSummary`; `parse_status`, `parse_upid`, `parse_task`, `parse_vncproxy` (no password → `TooOld`; port outside 5900–5999 or a ticket over 512 characters → `Protocol`), `parse_resources` (templates and other types left out).
  - `ws`: `WsStream::new(WebSocketStream<S>)` (`AsyncRead + AsyncWrite`; binary frames only, pings answered and flushed, a close or reset is EOF, one frame per write), `config()` (64 MiB limits), `MAX_MESSAGE`.

Spec §5, without HTTP or TLS yet (Task 6). The parsers take body bytes, never a `serde_json::Value`, so secrets aren't copied around, and their errors never quote the reply. They are lenient where Proxmox varies: numbers may be strings, booleans may be 0/1, and a paused VM is `status: running` with `qmpstatus: paused`. `WsStream` treats a connection that ends without a close frame as end-of-stream, because Proxmox cuts a stopped guest's console that way.

- [ ] **Step 1: Apply the change.** Save this diff to `task-4.diff` and run `git apply task-4.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 45ccff7..0961e6c 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1545,6 +1545,19 @@ dependencies = [
  "libc",
 ]
 
+[[package]]
+name = "halo-proto-proxmox"
+version = "0.1.0"
+dependencies = [
+ "futures-util",
+ "serde",
+ "serde_json",
+ "thiserror 2.0.21",
+ "tokio",
+ "tokio-tungstenite",
+ "zeroize",
+]
+
 [[package]]
 name = "halo-proto-rdp"
 version = "0.1.0"
@@ -2322,7 +2335,7 @@ dependencies = [
  "num-integer",
  "num-traits",
  "pkcs1 0.7.5",
- "sha1",
+ "sha1 0.11.0",
  "tap",
  "x509-cert 0.3.0",
 ]
@@ -2345,7 +2358,7 @@ dependencies = [
  "num-integer",
  "num-traits",
  "pkcs1 0.7.5",
- "sha1",
+ "sha1 0.11.0",
  "tap",
  "x509-cert 0.3.0",
 ]
@@ -2471,7 +2484,7 @@ dependencies = [
  "ironrdp-dvc 0.9.0 (registry+https://github.com/rust-lang/crates.io-index)",
  "ironrdp-pdu 0.10.0 (registry+https://github.com/rust-lang/crates.io-index)",
  "ironrdp-svc 0.9.0 (registry+https://github.com/rust-lang/crates.io-index)",
- "sha1",
+ "sha1 0.11.0",
  "tracing",
 ]
 
@@ -2485,7 +2498,7 @@ dependencies = [
  "ironrdp-dvc 0.9.0 (git+https://github.com/Devolutions/IronRDP?rev=e899a8261170063ef995e6d337ea873da2e449e2)",
  "ironrdp-pdu 0.10.0 (git+https://github.com/Devolutions/IronRDP?rev=e899a8261170063ef995e6d337ea873da2e449e2)",
  "ironrdp-svc 0.9.0 (git+https://github.com/Devolutions/IronRDP?rev=e899a8261170063ef995e6d337ea873da2e449e2)",
- "sha1",
+ "sha1 0.11.0",
  "tracing",
 ]
 
@@ -3141,7 +3154,7 @@ dependencies = [
  "rsa",
  "serde",
  "serde_json",
- "sha1",
+ "sha1 0.11.0",
  "sha2 0.11.1",
  "sha3",
  "thiserror 2.0.21",
@@ -3212,7 +3225,7 @@ dependencies = [
  "rand 0.10.3",
  "rand_core 0.10.1",
  "serde",
- "sha1",
+ "sha1 0.11.0",
  "thiserror 2.0.21",
  "uuid",
 ]
@@ -3718,7 +3731,7 @@ dependencies = [
  "salsa20",
  "scrypt",
  "sec1",
- "sha1",
+ "sha1 0.11.0",
  "sha2 0.11.1",
  "sha3",
  "signature",
@@ -4109,6 +4122,17 @@ dependencies = [
  "serde",
 ]
 
+[[package]]
+name = "sha1"
+version = "0.10.7"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "a978451301f4db1d02937a4ab3ccce137717b81826e79b7d49ffe3244a13c3b8"
+dependencies = [
+ "cfg-if",
+ "cpufeatures 0.2.17",
+ "digest 0.10.7",
+]
+
 [[package]]
 name = "sha1"
 version = "0.11.0"
@@ -4306,7 +4330,7 @@ dependencies = [
  "rand_core 0.10.1",
  "rsa",
  "sec1",
- "sha1",
+ "sha1 0.11.0",
  "sha2 0.11.1",
  "signature",
  "ssh-cipher",
@@ -4348,7 +4372,7 @@ dependencies = [
  "rsa",
  "rustls",
  "serde",
- "sha1",
+ "sha1 0.11.0",
  "sha2 0.11.1",
  "time",
  "tokio",
@@ -4633,6 +4657,18 @@ dependencies = [
  "tokio",
 ]
 
+[[package]]
+name = "tokio-tungstenite"
+version = "0.29.0"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "8f72a05e828585856dacd553fba484c242c46e391fb0e58917c942ee9202915c"
+dependencies = [
+ "futures-util",
+ "log",
+ "tokio",
+ "tungstenite",
+]
+
 [[package]]
 name = "tokio-util"
 version = "0.7.20"
@@ -4781,6 +4817,22 @@ version = "0.2.5"
 source = "registry+https://github.com/rust-lang/crates.io-index"
 checksum = "e421abadd41a4225275504ea4d6566923418b7f05506fbc9c0fe86ba7396114b"
 
+[[package]]
+name = "tungstenite"
+version = "0.29.0"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "6c01152af293afb9c7c2a57e4b559c5620b421f6d133261c60dd2d0cdb38e6b8"
+dependencies = [
+ "bytes",
+ "data-encoding",
+ "http",
+ "httparse",
+ "log",
+ "rand 0.9.5",
+ "sha1 0.10.7",
+ "thiserror 2.0.21",
+]
+
 [[package]]
 name = "typenum"
 version = "1.20.1"
@@ -5481,7 +5533,7 @@ dependencies = [
  "picky",
  "picky-asn1-x509",
  "rsa",
- "sha1",
+ "sha1 0.11.0",
  "time",
  "tracing",
  "uuid",
@@ -5644,6 +5696,7 @@ version = "1.9.1"
 source = "registry+https://github.com/rust-lang/crates.io-index"
 checksum = "e13084392c5e4bc371903e2935a5eaeed24905a7511356b883835e18a78f6879"
 dependencies = [
+ "serde",
  "zeroize_derive",
 ]
 
diff --git a/Cargo.toml b/Cargo.toml
index a257b82..c0a2da5 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -10,6 +10,7 @@ members = [
     "crates/proto-ssh",
     "crates/proto-vnc",
     "crates/proto-rdp",
+    "crates/proto-proxmox",
     "crates/ssh-testserver",
     "crates/vnc-testserver",
     "crates/rdp-testserver",
@@ -33,6 +34,7 @@ halo-tls = { path = "crates/tls" }
 halo-proto-ssh = { path = "crates/proto-ssh" }
 halo-proto-vnc = { path = "crates/proto-vnc" }
 halo-proto-rdp = { path = "crates/proto-rdp" }
+halo-proto-proxmox = { path = "crates/proto-proxmox" }
 halo-ssh-testserver = { path = "crates/ssh-testserver" }
 halo-vnc-testserver = { path = "crates/vnc-testserver" }
 halo-rdp-testserver = { path = "crates/rdp-testserver" }
diff --git a/crates/proto-proxmox/Cargo.toml b/crates/proto-proxmox/Cargo.toml
new file mode 100644
index 0000000..b2d1d8b
--- /dev/null
+++ b/crates/proto-proxmox/Cargo.toml
@@ -0,0 +1,16 @@
+[package]
+name = "halo-proto-proxmox"
+version.workspace = true
+edition.workspace = true
+rust-version.workspace = true
+publish.workspace = true
+
+[dependencies]
+tokio.workspace = true
+serde.workspace = true
+serde_json.workspace = true
+thiserror.workspace = true
+zeroize = { workspace = true, features = ["serde"] }
+# No TLS features: the TLS connection is ours (halo-tls, ring only).
+tokio-tungstenite = { version = "0.29", default-features = false, features = ["handshake"] }
+futures-util = { version = "0.3", default-features = false, features = ["sink"] }
diff --git a/crates/proto-proxmox/src/error.rs b/crates/proto-proxmox/src/error.rs
new file mode 100644
index 0000000..b60c90a
--- /dev/null
+++ b/crates/proto-proxmox/src/error.rs
@@ -0,0 +1,211 @@
+use std::io;
+
+/// How far a message from Proxmox is shown (characters).
+const MESSAGE_LIMIT: usize = 200;
+
+/// Why a Proxmox call failed or the console ended. Messages contain no secrets
+/// or addresses; the `String`s are Proxmox's own words for the user.
+#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
+pub enum ProxmoxError {
+    #[error("couldn't find the host")]
+    Dns,
+    #[error("connection refused")]
+    Refused,
+    #[error("timed out")]
+    Timeout,
+    #[error("network unreachable")]
+    Unreachable,
+    #[error("connection lost")]
+    Lost,
+    /// The server presented a different certificate than the one accepted.
+    #[error("the server's certificate changed")]
+    CertChanged,
+    /// Proxmox rejected the API token (HTTP 401).
+    #[error("the API token was rejected")]
+    Unauthorized,
+    /// The token is valid but lacks a privilege (HTTP 403).
+    #[error("not allowed: {0}")]
+    Forbidden(String),
+    #[error("no such guest")]
+    NoSuchGuest,
+    /// The console answer has no VNC password: a Proxmox release older than
+    /// the one this client needs.
+    #[error("this Proxmox version is too old")]
+    TooOld,
+    #[error("Proxmox reported an error: {0}")]
+    Server(String),
+    #[error("Proxmox protocol error: {0}")]
+    Protocol(String),
+}
+
+impl From<io::Error> for ProxmoxError {
+    fn from(e: io::Error) -> Self {
+        match e.kind() {
+            io::ErrorKind::ConnectionRefused => ProxmoxError::Refused,
+            io::ErrorKind::TimedOut => ProxmoxError::Timeout,
+            io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable => {
+                ProxmoxError::Unreachable
+            }
+            _ => ProxmoxError::Lost,
+        }
+    }
+}
+
+impl ProxmoxError {
+    /// Maps a failed HTTP reply: 401 is a rejected token, 403 a missing
+    /// privilege, 404 (or a "does not exist" message) a missing guest or node,
+    /// anything else Proxmox's own message.
+    pub fn from_http(status: u16, body: &[u8]) -> Self {
+        let message = message_from_body(body);
+        let lower = message.as_deref().unwrap_or("").to_lowercase();
+        match status {
+            401 => ProxmoxError::Unauthorized,
+            403 => ProxmoxError::Forbidden(message.unwrap_or_else(|| "forbidden".into())),
+            404 => ProxmoxError::NoSuchGuest,
+            _ if lower.contains("does not exist") || lower.contains("no such") => {
+                ProxmoxError::NoSuchGuest
+            }
+            _ => ProxmoxError::Server(message.unwrap_or_else(|| format!("HTTP {status}"))),
+        }
+    }
+}
+
+/// The text Proxmox gave for an error: its `message`, or its `errors` map
+/// flattened to `field: reason` pairs, cut to 200 characters. `None` when the
+/// body is not JSON or says nothing.
+pub fn message_from_body(body: &[u8]) -> Option<String> {
+    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
+    let mut text = value
+        .get("message")
+        .and_then(|m| m.as_str())
+        .map(|m| m.trim().to_string())
+        .filter(|m| !m.is_empty());
+    if let Some(errors) = value.get("errors").and_then(|e| e.as_object()) {
+        let flat = errors
+            .iter()
+            .map(|(field, reason)| match reason.as_str() {
+                Some(reason) => format!("{field}: {}", reason.trim()),
+                None => format!("{field}: {reason}"),
+            })
+            .collect::<Vec<_>>()
+            .join("; ");
+        if !flat.is_empty() {
+            // The map is the detail; the message above it is often just "Parameter verification failed."
+            text = Some(match text {
+                Some(message) => format!("{message} {flat}"),
+                None => flat,
+            });
+        }
+    }
+    text.map(|t| {
+        t.chars()
+            .take(MESSAGE_LIMIT)
+            .collect::<String>()
+            .trim_end()
+            .to_string()
+    })
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn io_errors_are_classified() {
+        let cases = [
+            (io::ErrorKind::ConnectionRefused, ProxmoxError::Refused),
+            (io::ErrorKind::TimedOut, ProxmoxError::Timeout),
+            (io::ErrorKind::NetworkUnreachable, ProxmoxError::Unreachable),
+            (io::ErrorKind::HostUnreachable, ProxmoxError::Unreachable),
+            (io::ErrorKind::UnexpectedEof, ProxmoxError::Lost),
+            (io::ErrorKind::ConnectionReset, ProxmoxError::Lost),
+        ];
+        for (kind, expected) in cases {
+            assert_eq!(
+                ProxmoxError::from(io::Error::from(kind)),
+                expected,
+                "{kind:?}"
+            );
+        }
+    }
+
+    #[test]
+    fn a_message_comes_from_the_message_field() {
+        let body =
+            br#"{"data":null,"message":"Permission check failed (/vms/100, VM.PowerMgmt)\n"}"#;
+        assert_eq!(
+            message_from_body(body).as_deref(),
+            Some("Permission check failed (/vms/100, VM.PowerMgmt)")
+        );
+    }
+
+    #[test]
+    fn an_errors_map_is_flattened() {
+        let body = br#"{"data":null,"errors":{"vmid":"value '1' does not have a value in the enumeration","width":"value does not match the required pattern"}}"#;
+        let message = message_from_body(body).unwrap();
+        assert!(
+            message.contains("vmid: value '1' does not have"),
+            "{message}"
+        );
+        assert!(
+            message.contains("; width: value does not match"),
+            "{message}"
+        );
+    }
+
+    #[test]
+    fn the_message_and_the_errors_are_joined() {
+        let body = br#"{"data":null,"errors":{"width":"property is not defined in schema"},"message":"Parameter verification failed."}"#;
+        assert_eq!(
+            message_from_body(body).as_deref(),
+            Some("Parameter verification failed. width: property is not defined in schema")
+        );
+    }
+
+    #[test]
+    fn a_long_message_is_cut_to_200_characters() {
+        let body = format!(r#"{{"message":"{}"}}"#, "é".repeat(500));
+        assert_eq!(
+            message_from_body(body.as_bytes()).unwrap().chars().count(),
+            200
+        );
+    }
+
+    #[test]
+    fn a_body_without_a_message_gives_none() {
+        assert_eq!(message_from_body(b"<html>502</html>"), None);
+        assert_eq!(message_from_body(br#"{"data":null}"#), None);
+        assert_eq!(message_from_body(br#"{"message":"  "}"#), None);
+    }
+
+    #[test]
+    fn http_statuses_map_to_errors() {
+        assert_eq!(
+            ProxmoxError::from_http(401, b""),
+            ProxmoxError::Unauthorized
+        );
+        assert_eq!(
+            ProxmoxError::from_http(
+                403,
+                br#"{"data":null,"message":"Permission check failed (/vms/100, VM.PowerMgmt)"}"#
+            ),
+            ProxmoxError::Forbidden("Permission check failed (/vms/100, VM.PowerMgmt)".into())
+        );
+        assert_eq!(ProxmoxError::from_http(404, b""), ProxmoxError::NoSuchGuest);
+        assert_eq!(
+            ProxmoxError::from_http(
+                500,
+                br#"{"data":null,"message":"Configuration file 'nodes/pve1/qemu-server/999.conf' does not exist"}"#
+            ),
+            ProxmoxError::NoSuchGuest
+        );
+        assert_eq!(
+            ProxmoxError::from_http(500, br#"{"data":null,"message":"can't lock file"}"#),
+            ProxmoxError::Server("can't lock file".into())
+        );
+        assert_eq!(
+            ProxmoxError::from_http(503, b"busy"),
+            ProxmoxError::Server("HTTP 503".into())
+        );
+    }
+}
diff --git a/crates/proto-proxmox/src/lib.rs b/crates/proto-proxmox/src/lib.rs
new file mode 100644
index 0000000..7171364
--- /dev/null
+++ b/crates/proto-proxmox/src/lib.rs
@@ -0,0 +1,11 @@
+//! Proxmox VE client pieces for Halo: the API token, the replies Proxmox sends,
+//! and the WebSocket that carries a guest's VNC console.
+#![forbid(unsafe_code)]
+
+mod error;
+pub mod model;
+mod token;
+pub mod ws;
+
+pub use error::ProxmoxError;
+pub use token::ApiToken;
diff --git a/crates/proto-proxmox/src/model.rs b/crates/proto-proxmox/src/model.rs
new file mode 100644
index 0000000..401b3b8
--- /dev/null
+++ b/crates/proto-proxmox/src/model.rs
@@ -0,0 +1,610 @@
+//! What Proxmox's API says about guests, power tasks and console tickets, and
+//! the parsers for its `{"data": …}` replies.
+//!
+//! Proxmox is loose about types: numbers can arrive as JSON numbers or strings
+//! and flags as `0`/`1`, so the parsers accept both. Parse errors never quote the
+//! reply, because a console reply holds a ticket and a password.
+
+use std::fmt;
+
+use serde::Deserialize;
+use zeroize::Zeroizing;
+
+use crate::ProxmoxError;
+
+/// Longest console ticket Proxmox's `vncwebsocket` accepts.
+const MAX_TICKET: usize = 512;
+
+/// The kind of guest: a virtual machine or a container.
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
+pub enum Kind {
+    Qemu,
+    Lxc,
+}
+
+impl Kind {
+    /// The path segment Proxmox uses for this kind.
+    pub fn path_segment(self) -> &'static str {
+        match self {
+            Kind::Qemu => "qemu",
+            Kind::Lxc => "lxc",
+        }
+    }
+
+    fn from_type(s: &str) -> Option<Kind> {
+        match s {
+            "qemu" => Some(Kind::Qemu),
+            "lxc" => Some(Kind::Lxc),
+            _ => None,
+        }
+    }
+}
+
+/// Where a guest lives: its node, id and kind.
+#[derive(Debug, Clone, PartialEq, Eq, Hash)]
+pub struct GuestRef {
+    pub node: String,
+    pub vmid: u32,
+    pub kind: Kind,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum GuestState {
+    Running,
+    Stopped,
+    Paused,
+    /// Any other state Proxmox reports (for example `suspended`).
+    Other(String),
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct GuestStatus {
+    pub state: GuestState,
+    pub name: Option<String>,
+    pub uptime_secs: u64,
+}
+
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum PowerAction {
+    Start,
+    Reboot,
+    Shutdown,
+    Reset,
+    Stop,
+}
+
+impl PowerAction {
+    /// The last path segment of `…/status/{action}`.
+    pub fn path(self) -> &'static str {
+        match self {
+            PowerAction::Start => "start",
+            PowerAction::Reboot => "reboot",
+            PowerAction::Shutdown => "shutdown",
+            PowerAction::Reset => "reset",
+            PowerAction::Stop => "stop",
+        }
+    }
+
+    /// Containers have no `reset`.
+    pub fn allowed_for(self, kind: Kind) -> bool {
+        !(self == PowerAction::Reset && kind == Kind::Lxc)
+    }
+}
+
+/// A Proxmox task, as `tasks/{upid}/status` reports it.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum TaskState {
+    Running,
+    /// Finished; `ok` when it ended `OK` (or `WARNINGS…`), `exit_status` being
+    /// Proxmox's text either way.
+    Stopped {
+        ok: bool,
+        exit_status: String,
+    },
+}
+
+/// A console ticket from `vncproxy`: the port the guest's VNC listens on, the
+/// ticket for the WebSocket request, and the one-time VNC password.
+pub struct VncProxy {
+    pub port: u16,
+    pub ticket: Zeroizing<String>,
+    pub password: Zeroizing<String>,
+}
+
+impl fmt::Debug for VncProxy {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.debug_struct("VncProxy")
+            .field("port", &self.port)
+            .field("ticket", &"<hidden>")
+            .field("password", &"<hidden>")
+            .finish()
+    }
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct GuestSummary {
+    pub node: String,
+    pub vmid: u32,
+    pub kind: Kind,
+    pub name: Option<String>,
+    pub state: GuestState,
+}
+
+/// A JSON value Proxmox may send as a number, a string, or a flag.
+#[derive(Deserialize)]
+#[serde(untagged)]
+enum Lenient {
+    Int(i64),
+    Float(f64),
+    Text(String),
+    Bool(bool),
+}
+
+impl Lenient {
+    fn as_u64(&self) -> Option<u64> {
+        match self {
+            Lenient::Int(n) => u64::try_from(*n).ok(),
+            Lenient::Float(f) if *f >= 0.0 && *f <= u64::MAX as f64 => Some(*f as u64),
+            Lenient::Text(s) => s.trim().parse::<u64>().ok().or_else(|| {
+                s.trim()
+                    .parse::<f64>()
+                    .ok()
+                    .filter(|f| *f >= 0.0)
+                    .map(|f| f as u64)
+            }),
+            _ => None,
+        }
+    }
+
+    /// `1`, `"1"`, `true` and `"true"` are set; everything else is not.
+    fn as_flag(&self) -> bool {
+        match self {
+            Lenient::Bool(b) => *b,
+            Lenient::Int(n) => *n != 0,
+            Lenient::Float(f) => *f != 0.0,
+            Lenient::Text(s) => matches!(s.trim(), "1" | "true"),
+        }
+    }
+}
+
+#[derive(Deserialize)]
+struct Envelope<T> {
+    data: T,
+}
+
+fn bad_reply(what: &str) -> ProxmoxError {
+    ProxmoxError::Protocol(format!("unexpected reply to {what}"))
+}
+
+fn envelope<T: serde::de::DeserializeOwned>(body: &[u8], what: &str) -> Result<T, ProxmoxError> {
+    serde_json::from_slice::<Envelope<T>>(body)
+        .map(|e| e.data)
+        .map_err(|_| bad_reply(what))
+}
+
+fn state_of(status: &str) -> GuestState {
+    match status {
+        "running" => GuestState::Running,
+        "stopped" => GuestState::Stopped,
+        "paused" => GuestState::Paused,
+        other => GuestState::Other(other.to_string()),
+    }
+}
+
+#[derive(Deserialize)]
+struct RawStatus {
+    status: String,
+    qmpstatus: Option<String>,
+    name: Option<String>,
+    uptime: Option<Lenient>,
+}
+
+/// `GET …/status/current`. A paused VM reports `status: running` with
+/// `qmpstatus: paused`; that is `Paused` here.
+pub fn parse_status(body: &[u8]) -> Result<GuestStatus, ProxmoxError> {
+    let raw: RawStatus = envelope(body, "the guest status request")?;
+    let state = match (raw.status.as_str(), raw.qmpstatus.as_deref()) {
+        ("running", Some("paused")) => GuestState::Paused,
+        (status, _) => state_of(status),
+    };
+    Ok(GuestStatus {
+        state,
+        name: raw.name.filter(|n| !n.is_empty()),
+        uptime_secs: raw.uptime.and_then(|u| u.as_u64()).unwrap_or(0),
+    })
+}
+
+/// A power action's reply: the UPID of the task Proxmox started.
+pub fn parse_upid(body: &[u8]) -> Result<String, ProxmoxError> {
+    let upid: String = envelope(body, "the power request")?;
+    if upid.starts_with("UPID:") {
+        Ok(upid)
+    } else {
+        Err(bad_reply("the power request"))
+    }
+}
+
+#[derive(Deserialize)]
+struct RawTask {
+    status: String,
+    exitstatus: Option<String>,
+}
+
+/// `GET …/tasks/{upid}/status`.
+pub fn parse_task(body: &[u8]) -> Result<TaskState, ProxmoxError> {
+    let raw: RawTask = envelope(body, "the task status request")?;
+    match raw.status.as_str() {
+        "running" => Ok(TaskState::Running),
+        "stopped" => {
+            let exit_status = raw.exitstatus.unwrap_or_default();
+            let ok = exit_status == "OK" || exit_status.starts_with("WARNINGS");
+            Ok(TaskState::Stopped { ok, exit_status })
+        }
+        _ => Err(bad_reply("the task status request")),
+    }
+}
+
+#[derive(Deserialize)]
+struct RawVncProxy {
+    port: Option<Lenient>,
+    ticket: Option<Zeroizing<String>>,
+    password: Option<Zeroizing<String>>,
+}
+
+/// `POST …/vncproxy`. No `password` means a Proxmox too old to hand out the
+/// VNC password (`TooOld`); a port outside 5900-5999 or a ticket over 512
+/// characters is something `vncwebsocket` would refuse (`Protocol`).
+pub fn parse_vncproxy(body: &[u8]) -> Result<VncProxy, ProxmoxError> {
+    const WHAT: &str = "the console request";
+    let raw: RawVncProxy = envelope(body, WHAT)?;
+    let password = raw
+        .password
+        .filter(|p| !p.is_empty())
+        .ok_or(ProxmoxError::TooOld)?;
+    let ticket = raw
+        .ticket
+        .filter(|t| !t.is_empty())
+        .ok_or_else(|| bad_reply(WHAT))?;
+    let port = raw
+        .port
+        .and_then(|p| p.as_u64())
+        .filter(|p| (5900..=5999).contains(p))
+        .ok_or_else(|| ProxmoxError::Protocol("the console port is out of range".into()))?;
+    if ticket.len() > MAX_TICKET {
+        return Err(ProxmoxError::Protocol(
+            "the console ticket is too long".into(),
+        ));
+    }
+    Ok(VncProxy {
+        port: port as u16,
+        ticket,
+        password,
+    })
+}
+
+#[derive(Deserialize)]
+struct RawResource {
+    #[serde(rename = "type")]
+    kind: Option<String>,
+    node: Option<String>,
+    vmid: Option<Lenient>,
+    name: Option<String>,
+    status: Option<String>,
+    template: Option<Lenient>,
+}
+
+/// `GET /cluster/resources?type=vm`: the VMs and containers, templates left
+/// out. Entries of other types, or without a node or id, are skipped.
+pub fn parse_resources(body: &[u8]) -> Result<Vec<GuestSummary>, ProxmoxError> {
+    let raw: Vec<RawResource> = envelope(body, "the guest list request")?;
+    Ok(raw
+        .into_iter()
+        .filter_map(|r| {
+            let kind = Kind::from_type(r.kind.as_deref()?)?;
+            if r.template.is_some_and(|t| t.as_flag()) {
+                return None;
+            }
+            Some(GuestSummary {
+                node: r.node.filter(|n| !n.is_empty())?,
+                vmid: u32::try_from(r.vmid?.as_u64()?).ok()?,
+                kind,
+                name: r.name.filter(|n| !n.is_empty()),
+                state: state_of(r.status.as_deref().unwrap_or("unknown")),
+            })
+        })
+        .collect())
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn kinds_have_path_segments() {
+        assert_eq!(Kind::Qemu.path_segment(), "qemu");
+        assert_eq!(Kind::Lxc.path_segment(), "lxc");
+    }
+
+    #[test]
+    fn power_actions_have_paths_and_reset_is_not_for_containers() {
+        let paths: Vec<_> = [
+            PowerAction::Start,
+            PowerAction::Reboot,
+            PowerAction::Shutdown,
+            PowerAction::Reset,
+            PowerAction::Stop,
+        ]
+        .map(PowerAction::path)
+        .to_vec();
+        assert_eq!(paths, ["start", "reboot", "shutdown", "reset", "stop"]);
+        for action in [
+            PowerAction::Start,
+            PowerAction::Reboot,
+            PowerAction::Shutdown,
+            PowerAction::Stop,
+        ] {
+            assert!(action.allowed_for(Kind::Lxc));
+            assert!(action.allowed_for(Kind::Qemu));
+        }
+        assert!(PowerAction::Reset.allowed_for(Kind::Qemu));
+        assert!(!PowerAction::Reset.allowed_for(Kind::Lxc));
+    }
+
+    const VM_RUNNING: &str = r#"{"data":{"vmid":100,"name":"web-01","status":"running","qmpstatus":"running","uptime":86412,"cpus":2,"cpu":0.0113,"mem":1073741824,"maxmem":2147483648,"disk":0,"maxdisk":34359738368,"netin":1234567,"netout":7654321,"diskread":0,"diskwrite":0,"pid":4242,"running-machine":"pc-i440fx-9.0+pve0","running-qemu":"9.0.2","ha":{"managed":0},"agent":1,"tags":"prod"}}"#;
+
+    #[test]
+    fn a_running_vm() {
+        assert_eq!(
+            parse_status(VM_RUNNING.as_bytes()).unwrap(),
+            GuestStatus {
+                state: GuestState::Running,
+                name: Some("web-01".into()),
+                uptime_secs: 86412,
+            }
+        );
+    }
+
+    #[test]
+    fn a_stopped_vm() {
+        let body = r#"{"data":{"vmid":101,"name":"db-01","status":"stopped","qmpstatus":"stopped","uptime":0,"cpus":4,"mem":0,"maxmem":4294967296,"disk":0,"maxdisk":53687091200,"netin":0,"netout":0,"ha":{"managed":0},"lock":"backup"}}"#;
+        let status = parse_status(body.as_bytes()).unwrap();
+        assert_eq!(status.state, GuestState::Stopped);
+        assert_eq!(status.uptime_secs, 0);
+    }
+
+    #[test]
+    fn a_paused_vm_reports_running_with_a_paused_qmp_status() {
+        let body = r#"{"data":{"vmid":100,"name":"web-01","status":"running","qmpstatus":"paused","uptime":90}}"#;
+        assert_eq!(
+            parse_status(body.as_bytes()).unwrap().state,
+            GuestState::Paused
+        );
+    }
+
+    #[test]
+    fn a_running_container() {
+        let body = r#"{"data":{"vmid":"200","name":"dns","status":"running","uptime":3600.5,"cpus":1,"maxmem":536870912,"maxswap":536870912,"swap":0,"type":"lxc","ha":{"managed":0}}}"#;
+        assert_eq!(
+            parse_status(body.as_bytes()).unwrap(),
+            GuestStatus {
+                state: GuestState::Running,
+                name: Some("dns".into()),
+                uptime_secs: 3600,
+            }
+        );
+    }
+
+    #[test]
+    fn uptime_can_be_a_string_or_missing_and_other_states_are_kept() {
+        let body = r#"{"data":{"status":"suspended","uptime":"77"}}"#;
+        let status = parse_status(body.as_bytes()).unwrap();
+        assert_eq!(status.state, GuestState::Other("suspended".into()));
+        assert_eq!(status.uptime_secs, 77);
+        assert_eq!(status.name, None);
+        let body = r#"{"data":{"status":"stopped","name":""}}"#;
+        let status = parse_status(body.as_bytes()).unwrap();
+        assert_eq!((status.uptime_secs, status.name), (0, None));
+    }
+
+    #[test]
+    fn a_status_without_a_state_is_a_protocol_error() {
+        for body in [r#"{"data":{"name":"x"}}"#, r#"{"data":null}"#, "not json"] {
+            assert!(
+                matches!(
+                    parse_status(body.as_bytes()),
+                    Err(ProxmoxError::Protocol(_))
+                ),
+                "{body}"
+            );
+        }
+    }
+
+    #[test]
+    fn a_upid() {
+        let body = r#"{"data":"UPID:pve1:000A1B2C:0123ABCD:6543210F:qmstart:100:halo@pve!test:"}"#;
+        assert_eq!(
+            parse_upid(body.as_bytes()).unwrap(),
+            "UPID:pve1:000A1B2C:0123ABCD:6543210F:qmstart:100:halo@pve!test:"
+        );
+        for body in [r#"{"data":"OK"}"#, r#"{"data":null}"#, r#"{"data":{}}"#] {
+            assert!(
+                matches!(parse_upid(body.as_bytes()), Err(ProxmoxError::Protocol(_))),
+                "{body}"
+            );
+        }
+    }
+
+    #[test]
+    fn a_running_task() {
+        let body = r#"{"data":{"status":"running","node":"pve1","pid":4711,"pstart":123456,"starttime":1762180000,"type":"qmstart","upid":"UPID:pve1:000A1B2C:0123ABCD:6543210F:qmstart:100:halo@pve!test:","user":"halo@pve!test","id":"100"}}"#;
+        assert_eq!(parse_task(body.as_bytes()).unwrap(), TaskState::Running);
+    }
+
+    #[test]
+    fn finished_tasks_are_ok_or_not() {
+        let task = |exit: &str| {
+            format!(
+                r#"{{"data":{{"status":"stopped","exitstatus":"{exit}","type":"qmstart","node":"pve1"}}}}"#
+            )
+        };
+        assert_eq!(
+            parse_task(task("OK").as_bytes()).unwrap(),
+            TaskState::Stopped {
+                ok: true,
+                exit_status: "OK".into()
+            }
+        );
+        assert_eq!(
+            parse_task(task("WARNINGS: 1").as_bytes()).unwrap(),
+            TaskState::Stopped {
+                ok: true,
+                exit_status: "WARNINGS: 1".into()
+            }
+        );
+        assert_eq!(
+            parse_task(task("start failed: QEMU exited with code 1").as_bytes()).unwrap(),
+            TaskState::Stopped {
+                ok: false,
+                exit_status: "start failed: QEMU exited with code 1".into()
+            }
+        );
+        // A stopped task with no exit status isn't known to have worked.
+        assert_eq!(
+            parse_task(br#"{"data":{"status":"stopped"}}"#).unwrap(),
+            TaskState::Stopped {
+                ok: false,
+                exit_status: String::new()
+            }
+        );
+        assert!(parse_task(br#"{"data":{"status":"weird"}}"#).is_err());
+    }
+
+    const PROXY: &str = r#"{"data":{"user":"halo@pve!test","ticket":"PVEVNC:6543210F::dGlja2V0c2lnbmF0dXJl","password":"aB3$kLm9","cert":"-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n","port":5900,"upid":"UPID:pve1:000A1B2C:0123ABCD:6543210F:vncproxy:100:halo@pve!test:"}}"#;
+
+    #[test]
+    fn a_console_ticket() {
+        let proxy = parse_vncproxy(PROXY.as_bytes()).unwrap();
+        assert_eq!(proxy.port, 5900);
+        assert_eq!(
+            proxy.ticket.as_str(),
+            "PVEVNC:6543210F::dGlja2V0c2lnbmF0dXJl"
+        );
+        assert_eq!(proxy.password.as_str(), "aB3$kLm9");
+    }
+
+    #[test]
+    fn a_console_port_can_be_a_string() {
+        let body = PROXY.replace(r#""port":5900"#, r#""port":"5917""#);
+        assert_eq!(parse_vncproxy(body.as_bytes()).unwrap().port, 5917);
+    }
+
+    #[test]
+    fn a_console_without_a_password_is_too_old() {
+        // What a container or VM on a release before the generated password returns.
+        let body = r#"{"data":{"user":"halo@pve!test","ticket":"PVEVNC:6543210F::c2ln","cert":"-----BEGIN CERTIFICATE-----\n-----END CERTIFICATE-----\n","port":5901,"upid":"UPID:pve1:0000:0000:6543210F:vncproxy:200:halo@pve!test:"}}"#;
+        assert_eq!(
+            parse_vncproxy(body.as_bytes()).unwrap_err(),
+            ProxmoxError::TooOld
+        );
+        let body = PROXY.replace(r#""password":"aB3$kLm9","#, r#""password":"","#);
+        assert_eq!(
+            parse_vncproxy(body.as_bytes()).unwrap_err(),
+            ProxmoxError::TooOld
+        );
+    }
+
+    #[test]
+    fn a_console_port_outside_the_vnc_range_is_refused() {
+        for port in ["5899", "6000", "0", "-1", "\"x\"", "null"] {
+            let body = PROXY.replace(r#""port":5900"#, &format!(r#""port":{port}"#));
+            assert!(
+                matches!(
+                    parse_vncproxy(body.as_bytes()),
+                    Err(ProxmoxError::Protocol(_))
+                ),
+                "{port}"
+            );
+        }
+        for port in ["5900", "5999"] {
+            let body = PROXY.replace(r#""port":5900"#, &format!(r#""port":{port}"#));
+            assert!(parse_vncproxy(body.as_bytes()).is_ok(), "{port}");
+        }
+    }
+
+    #[test]
+    fn a_ticket_over_512_characters_is_refused() {
+        let with_ticket =
+            |len: usize| PROXY.replace("PVEVNC:6543210F::dGlja2V0c2lnbmF0dXJl", &"t".repeat(len));
+        assert!(parse_vncproxy(with_ticket(512).as_bytes()).is_ok());
+        assert!(matches!(
+            parse_vncproxy(with_ticket(513).as_bytes()),
+            Err(ProxmoxError::Protocol(_))
+        ));
+    }
+
+    #[test]
+    fn a_console_reply_without_a_ticket_is_a_protocol_error() {
+        let body = r#"{"data":{"port":5900,"password":"aB3$kLm9"}}"#;
+        assert!(matches!(
+            parse_vncproxy(body.as_bytes()),
+            Err(ProxmoxError::Protocol(_))
+        ));
+    }
+
+    #[test]
+    fn console_secrets_stay_out_of_debug_and_errors() {
+        let proxy = parse_vncproxy(PROXY.as_bytes()).unwrap();
+        let shown = format!("{proxy:?}");
+        assert!(shown.contains("5900"));
+        assert!(!shown.contains("aB3$kLm9") && !shown.contains("PVEVNC"));
+        // A reply that fails to parse isn't quoted back.
+        let body = PROXY.replace(r#""port":5900"#, r#""port":["aB3$kLm9"]"#);
+        let err = parse_vncproxy(body.as_bytes()).unwrap_err().to_string();
+        assert!(
+            !err.contains("aB3$kLm9") && !err.contains("PVEVNC"),
+            "{err}"
+        );
+        let body = r#"{"data":{"password":["aB3$kLm9"]}}"#;
+        let err = parse_vncproxy(body.as_bytes()).unwrap_err().to_string();
+        assert!(!err.contains("aB3$kLm9"), "{err}");
+    }
+
+    #[test]
+    fn resources_keep_vms_and_containers_and_leave_out_templates() {
+        let body = r#"{"data":[
+            {"id":"qemu/100","type":"qemu","node":"pve1","vmid":100,"name":"web-01","status":"running","template":0,"uptime":86412,"cpu":0.01,"maxcpu":2,"mem":1073741824,"maxmem":2147483648,"disk":0,"maxdisk":34359738368,"netin":1,"netout":2,"diskread":0,"diskwrite":0},
+            {"id":"qemu/101","type":"qemu","node":"pve1","vmid":101,"name":"db-01","status":"stopped","template":0,"cpu":0,"maxcpu":4,"mem":0,"maxmem":4294967296,"disk":0,"maxdisk":53687091200},
+            {"id":"qemu/9000","type":"qemu","node":"pve1","vmid":9000,"name":"debian-12-template","status":"stopped","template":1,"maxmem":2147483648},
+            {"id":"lxc/200","type":"lxc","node":"pve2","vmid":"200","name":"dns","status":"running","template":"0","uptime":3600},
+            {"id":"lxc/201","type":"lxc","node":"pve2","vmid":201,"status":"stopped"},
+            {"id":"qemu/102","type":"qemu","node":"pve2","vmid":102,"name":"scratch","status":"paused","template":false},
+            {"id":"node/pve1","type":"node","node":"pve1","status":"online","cpu":0.02,"maxcpu":8,"uptime":999999},
+            {"id":"storage/pve1/local","type":"storage","node":"pve1","storage":"local","status":"available","shared":0},
+            {"id":"sdn/pve1/localnetwork","type":"sdn","node":"pve1","sdn":"localnetwork","status":"ok"}
+        ]}"#;
+        let guests = parse_resources(body.as_bytes()).unwrap();
+        let summary = |node: &str, vmid, kind, name: Option<&str>, state| GuestSummary {
+            node: node.into(),
+            vmid,
+            kind,
+            name: name.map(String::from),
+            state,
+        };
+        assert_eq!(
+            guests,
+            vec![
+                summary("pve1", 100, Kind::Qemu, Some("web-01"), GuestState::Running),
+                summary("pve1", 101, Kind::Qemu, Some("db-01"), GuestState::Stopped),
+                summary("pve2", 200, Kind::Lxc, Some("dns"), GuestState::Running),
+                summary("pve2", 201, Kind::Lxc, None, GuestState::Stopped),
+                summary("pve2", 102, Kind::Qemu, Some("scratch"), GuestState::Paused),
+            ]
+        );
+    }
+
+    #[test]
+    fn an_empty_resource_list_is_fine_and_a_bad_one_is_not() {
+        assert!(parse_resources(br#"{"data":[]}"#).unwrap().is_empty());
+        assert!(parse_resources(br#"{"data":{}}"#).is_err());
+    }
+}
diff --git a/crates/proto-proxmox/src/token.rs b/crates/proto-proxmox/src/token.rs
new file mode 100644
index 0000000..ed6a87c
--- /dev/null
+++ b/crates/proto-proxmox/src/token.rs
@@ -0,0 +1,56 @@
+use std::fmt;
+
+use zeroize::Zeroizing;
+
+/// A Proxmox API token: its id (`user@realm!name`) and secret. The secret is
+/// wiped on drop and never shown by `Debug`.
+#[derive(Clone)]
+pub struct ApiToken {
+    pub id: String,
+    pub secret: Zeroizing<String>,
+}
+
+impl ApiToken {
+    pub fn new(id: impl Into<String>, secret: impl Into<String>) -> Self {
+        Self {
+            id: id.into(),
+            secret: Zeroizing::new(secret.into()),
+        }
+    }
+
+    /// The `Authorization` header value: `PVEAPIToken=<id>=<secret>`.
+    pub fn header_value(&self) -> Zeroizing<String> {
+        Zeroizing::new(format!("PVEAPIToken={}={}", self.id, self.secret.as_str()))
+    }
+}
+
+impl fmt::Debug for ApiToken {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.debug_struct("ApiToken")
+            .field("id", &self.id)
+            .field("secret", &"<hidden>")
+            .finish()
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn the_header_joins_id_and_secret() {
+        let token = ApiToken::new("halo@pve!test", "halo-test-secret");
+        assert_eq!(
+            token.header_value().as_str(),
+            "PVEAPIToken=halo@pve!test=halo-test-secret"
+        );
+    }
+
+    #[test]
+    fn debug_hides_the_secret() {
+        let token = ApiToken::new("halo@pve!test", "halo-test-secret");
+        let shown = format!("{token:?}");
+        assert!(shown.contains("halo@pve!test"));
+        assert!(!shown.contains("halo-test-secret"));
+    }
+}
diff --git a/crates/proto-proxmox/src/ws.rs b/crates/proto-proxmox/src/ws.rs
new file mode 100644
index 0000000..883b183
--- /dev/null
+++ b/crates/proto-proxmox/src/ws.rs
@@ -0,0 +1,325 @@
+//! The console WebSocket as a plain byte stream, so the VNC client can run
+//! over it unchanged.
+
+use std::io;
+use std::pin::Pin;
+use std::task::{Context, Poll};
+
+use futures_util::{Sink, Stream};
+use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
+use tokio_tungstenite::tungstenite::error::ProtocolError;
+use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
+use tokio_tungstenite::tungstenite::{Bytes, Error as WsError, Message};
+use tokio_tungstenite::WebSocketStream;
+
+/// Largest WebSocket message or frame accepted, matching `proto-vnc`'s `MAX_BODY`.
+pub const MAX_MESSAGE: usize = 64 * 1024 * 1024;
+
+/// The WebSocket limits for a console connection.
+pub fn config() -> WebSocketConfig {
+    WebSocketConfig::default()
+        .max_message_size(Some(MAX_MESSAGE))
+        .max_frame_size(Some(MAX_MESSAGE))
+}
+
+/// A `WebSocketStream` read and written as bytes. Reads drain binary frames;
+/// each write is sent as one binary frame. A text frame is an `InvalidData`
+/// error, a close frame (or the connection ending) is EOF, and pings are
+/// answered.
+pub struct WsStream<S> {
+    inner: WebSocketStream<S>,
+    /// The rest of the binary frame being read.
+    pending: Bytes,
+    /// A close frame or the end of the connection was seen.
+    eof: bool,
+}
+
+impl<S> WsStream<S>
+where
+    S: AsyncRead + AsyncWrite + Unpin,
+{
+    pub fn new(inner: WebSocketStream<S>) -> Self {
+        Self {
+            inner,
+            pending: Bytes::new(),
+            eof: false,
+        }
+    }
+}
+
+/// A WebSocket error as an I/O error; an orderly end is not an error.
+fn to_io(e: WsError) -> Option<io::Error> {
+    match e {
+        WsError::ConnectionClosed | WsError::AlreadyClosed => None,
+        // Proxmox drops the socket without a close frame when a guest goes away.
+        WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake) => None,
+        WsError::Io(e) => Some(e),
+        other => Some(io::Error::new(
+            io::ErrorKind::InvalidData,
+            other.to_string(),
+        )),
+    }
+}
+
+impl<S> AsyncRead for WsStream<S>
+where
+    S: AsyncRead + AsyncWrite + Unpin,
+{
+    fn poll_read(
+        mut self: Pin<&mut Self>,
+        cx: &mut Context<'_>,
+        buf: &mut ReadBuf<'_>,
+    ) -> Poll<io::Result<()>> {
+        let this = &mut *self;
+        loop {
+            if !this.pending.is_empty() {
+                let n = this.pending.len().min(buf.remaining());
+                buf.put_slice(&this.pending.split_to(n));
+                return Poll::Ready(Ok(()));
+            }
+            if this.eof || buf.remaining() == 0 {
+                return Poll::Ready(Ok(()));
+            }
+            match Pin::new(&mut this.inner).poll_next(cx) {
+                Poll::Pending => {
+                    // tungstenite queues the pong to a ping while reading; send it
+                    // now, because nothing else may write for a long while.
+                    let _ = Pin::new(&mut this.inner).poll_flush(cx);
+                    return Poll::Pending;
+                }
+                Poll::Ready(None) => this.eof = true,
+                Poll::Ready(Some(Err(e))) => match to_io(e) {
+                    Some(e) => return Poll::Ready(Err(e)),
+                    None => this.eof = true,
+                },
+                Poll::Ready(Some(Ok(message))) => match message {
+                    Message::Binary(data) => this.pending = data,
+                    Message::Text(_) => {
+                        return Poll::Ready(Err(io::Error::new(
+                            io::ErrorKind::InvalidData,
+                            "unexpected text frame on the console",
+                        )))
+                    }
+                    Message::Close(_) => this.eof = true,
+                    Message::Ping(_) => {
+                        let _ = Pin::new(&mut this.inner).poll_flush(cx);
+                    }
+                    Message::Pong(_) | Message::Frame(_) => {}
+                },
+            }
+        }
+    }
+}
+
+impl<S> AsyncWrite for WsStream<S>
+where
+    S: AsyncRead + AsyncWrite + Unpin,
+{
+    fn poll_write(
+        mut self: Pin<&mut Self>,
+        cx: &mut Context<'_>,
+        data: &[u8],
+    ) -> Poll<io::Result<usize>> {
+        let this = &mut *self;
+        if data.is_empty() {
+            return Poll::Ready(Ok(0));
+        }
+        match Pin::new(&mut this.inner).poll_ready(cx) {
+            Poll::Pending => return Poll::Pending,
+            Poll::Ready(Err(e)) => return Poll::Ready(Err(to_io_write(e))),
+            Poll::Ready(Ok(())) => {}
+        }
+        Pin::new(&mut this.inner)
+            .start_send(Message::Binary(Bytes::copy_from_slice(data)))
+            .map_err(to_io_write)?;
+        // Push the frame out now; if the socket is busy it stays queued and the
+        // next write or flush finishes it. A failure here is a broken connection.
+        if let Poll::Ready(Err(e)) = Pin::new(&mut this.inner).poll_flush(cx) {
+            return Poll::Ready(Err(to_io_write(e)));
+        }
+        Poll::Ready(Ok(data.len()))
+    }
+
+    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
+        Pin::new(&mut self.inner)
+            .poll_flush(cx)
+            .map_err(to_io_write)
+    }
+
+    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
+        match Pin::new(&mut self.inner).poll_close(cx) {
+            Poll::Ready(Err(e)) => Poll::Ready(match to_io(e) {
+                Some(e) => Err(e),
+                None => Ok(()),
+            }),
+            other => other.map_err(to_io_write),
+        }
+    }
+}
+
+/// A WebSocket error while writing: a closed connection is a broken pipe.
+fn to_io_write(e: WsError) -> io::Error {
+    to_io(e).unwrap_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))
+}
+
+#[cfg(test)]
+mod tests {
+    use std::time::Duration;
+
+    use futures_util::{SinkExt, StreamExt};
+    use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt, DuplexStream};
+    use tokio::time::timeout;
+    use tokio_tungstenite::{accept_async_with_config, client_async_with_config};
+
+    use super::*;
+
+    type Server = WebSocketStream<DuplexStream>;
+
+    /// A client `WsStream` and the tungstenite server it talks to, over memory.
+    async fn pair(buffer: usize) -> (WsStream<DuplexStream>, Server) {
+        let (a, b) = duplex(buffer);
+        let server = accept_async_with_config(b, Some(config()));
+        let client = client_async_with_config("ws://console.test/", a, Some(config()));
+        let (server, client) = tokio::join!(server, client);
+        (WsStream::new(client.unwrap().0), server.unwrap())
+    }
+
+    #[tokio::test]
+    async fn a_binary_frame_is_read_in_pieces() {
+        let (mut ws, mut server) = pair(4096).await;
+        server
+            .send(Message::Binary(Bytes::from_static(b"RFB 003.008\n")))
+            .await
+            .unwrap();
+        server
+            .send(Message::Binary(Bytes::from_static(b"next")))
+            .await
+            .unwrap();
+        let mut small = [0u8; 5];
+        ws.read_exact(&mut small).await.unwrap();
+        assert_eq!(&small, b"RFB 0");
+        let mut rest = [0u8; 7 + 4];
+        ws.read_exact(&mut rest).await.unwrap();
+        assert_eq!(&rest, b"03.008\nnext");
+    }
+
+    #[tokio::test]
+    async fn each_write_is_one_binary_frame() {
+        let (mut ws, mut server) = pair(4096).await;
+        ws.write_all(b"one").await.unwrap();
+        ws.write_all(b"two!").await.unwrap();
+        ws.flush().await.unwrap();
+        for expected in [&b"one"[..], b"two!"] {
+            match server.next().await.unwrap().unwrap() {
+                Message::Binary(data) => assert_eq!(&data[..], expected),
+                other => panic!("expected a binary frame, got {other:?}"),
+            }
+        }
+    }
+
+    #[tokio::test]
+    async fn a_ping_is_answered_while_the_client_only_reads() {
+        let (mut ws, mut server) = pair(4096).await;
+        let server = tokio::spawn(async move {
+            server
+                .send(Message::Ping(Bytes::from_static(b"hi")))
+                .await
+                .unwrap();
+            // The data below is only sent once the pong has come back.
+            loop {
+                if let Message::Pong(data) = server.next().await.unwrap().unwrap() {
+                    assert_eq!(&data[..], b"hi");
+                    break;
+                }
+            }
+            server
+                .send(Message::Binary(Bytes::from_static(b"after")))
+                .await
+                .unwrap();
+        });
+        let mut got = [0u8; 5];
+        timeout(Duration::from_secs(5), ws.read_exact(&mut got))
+            .await
+            .expect("the pong was never sent")
+            .unwrap();
+        assert_eq!(&got, b"after");
+        server.await.unwrap();
+    }
+
+    #[tokio::test]
+    async fn a_close_frame_is_end_of_file() {
+        let (mut ws, mut server) = pair(4096).await;
+        server
+            .send(Message::Binary(Bytes::from_static(b"bye")))
+            .await
+            .unwrap();
+        server.close(None).await.unwrap();
+        let mut all = Vec::new();
+        ws.read_to_end(&mut all).await.unwrap();
+        assert_eq!(all, b"bye");
+        // Still at the end on a further read.
+        assert_eq!(ws.read(&mut [0u8; 4]).await.unwrap(), 0);
+    }
+
+    #[tokio::test]
+    async fn the_connection_dropping_is_end_of_file() {
+        let (mut ws, server) = pair(4096).await;
+        drop(server);
+        assert_eq!(ws.read(&mut [0u8; 4]).await.unwrap(), 0);
+    }
+
+    #[tokio::test]
+    async fn a_text_frame_is_invalid_data() {
+        let (mut ws, mut server) = pair(4096).await;
+        server.send(Message::Text("hello".into())).await.unwrap();
+        let err = ws.read(&mut [0u8; 8]).await.unwrap_err();
+        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
+    }
+
+    #[tokio::test]
+    async fn a_large_write_arrives_whole_through_a_small_pipe() {
+        let (mut ws, mut server) = pair(16 * 1024).await;
+        let sent: Vec<u8> = (0..8 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
+        let expected = sent.clone();
+        let reader = tokio::spawn(async move {
+            let mut got = Vec::new();
+            while got.len() < expected.len() {
+                match server.next().await.unwrap().unwrap() {
+                    Message::Binary(data) => got.extend_from_slice(&data),
+                    other => panic!("expected a binary frame, got {other:?}"),
+                }
+            }
+            assert!(got == expected, "the data arrived changed");
+        });
+        ws.write_all(&sent).await.unwrap();
+        ws.flush().await.unwrap();
+        timeout(Duration::from_secs(20), reader)
+            .await
+            .expect("the large write never arrived")
+            .unwrap();
+    }
+
+    #[tokio::test]
+    async fn writing_after_the_peer_left_fails() {
+        let (mut ws, server) = pair(4096).await;
+        drop(server);
+        let mut result = Ok(());
+        for _ in 0..64 {
+            result = ws.write_all(b"data").await;
+            if result.is_err() {
+                break;
+            }
+        }
+        assert!(result.is_err());
+    }
+
+    #[tokio::test]
+    async fn shutdown_closes_the_websocket() {
+        let (mut ws, mut server) = pair(4096).await;
+        ws.shutdown().await.unwrap();
+        assert!(matches!(
+            server.next().await,
+            Some(Ok(Message::Close(_))) | None
+        ));
+    }
+}
````

- [ ] **Step 2: Run this task's tests.**

```bash
cargo test -p halo-proto-proxmox --locked
```

Expected: 38 tests pass.

- [ ] **Step 3: Gate.** Run the per-task gate (Global Constraints). Expected: 578 tests pass, none fail.

- [ ] **Step 4: Commit.** Stage every file in **Files** (and `Cargo.lock` if it changed), then commit with this message, ending with your session's attribution line:

```text
feat(proxmox): add the proto-proxmox foundations

New crate halo-proto-proxmox with the pieces that need no network: ApiToken
(secret zeroized, hidden from Debug), ProxmoxError with io classification and
mapping of HTTP failures and Proxmox's message/errors JSON, the guest, power,
task and console-ticket model with lenient parsers for Proxmox's data
envelopes, and WsStream, which presents a tokio-tungstenite WebSocket as an
AsyncRead + AsyncWrite byte stream (binary frames, pings answered, close as
EOF, 64 MiB limits) for the VNC client to run over.
```


---

### Task 5: `proxmox-testserver` and `test-pved`

**Files:**
- Create: `crates/proxmox-testserver/Cargo.toml`, `crates/proxmox-testserver/src/bin/test-pved.rs`, `crates/proxmox-testserver/src/lib.rs`, `crates/proxmox-testserver/tests/server.rs`
- Modify: `Cargo.lock`, `Cargo.toml`

**Interfaces:**
- **Produces** (`halo_proxmox_testserver`):
  - Tokens `TOKEN_ID` = `halo@pve!test` / `TOKEN_SECRET` = `halo-test-secret` (everything) and `VIEWER_ID` = `viewer@pve!test` / `VIEWER_SECRET` = `viewer-secret` (403 on power actions); `NODE` = `pve1`; guests `VM_RUNNING` 100 "web-01", `VM_STOPPED` 101 "db-01", `CT_RUNNING` 200 "dns" (container), `VM_TEMPLATE` 9000 (listed only).
  - `TestPveServer::start(Script).await`, `start_on(addr, Script)`; `port()`, `log()`, `requests() -> Vec<RequestRecord>` (`method`, `path`, `status`, `token_id`, `params`; `.param(name)`; never secrets), `certificate()`, `certificate_fingerprint()` (same form as `halo_tls::fingerprint`), `rotate_cert()`, `set_script`, `update_script`, `power(vmid)`, `set_power(vmid, Power)`, `drop_connections()`.
  - `Script` (default: a healthy server): `fail: Vec<(Step, u16)>`, `start_delay`, `power_delay`, `ignore_shutdown`, `drop_ws_on_reboot`, `omit_password`, `task_exit_status`.
  - Binary `test-pved [--port 8007]`: API on the port, request log on port+1, certificate rotation on port+2; 127.0.0.1 only.

Spec §10. A fake `pveproxy` that follows real Proxmox closely. It deliberately doesn't depend on `proto-proxmox`, so the two sides are written independently:
- `vncproxy`'s `port` is a JSON string;
- a missing guest is HTTP 500 "Configuration file … does not exist", not 404;
- both `vncproxy` endpoints refuse parameters they don't list, so a VM rejects `width` and `height`;
- each `vncproxy` starts its own in-process VNC server that wants the generated password;
- a ticket works once.

- [ ] **Step 1: Apply the change.** Save this diff to `task-5.diff` and run `git apply task-5.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 0961e6c..4924eef 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1615,6 +1615,26 @@ dependencies = [
  "zeroize",
 ]
 
+[[package]]
+name = "halo-proxmox-testserver"
+version = "0.1.0"
+dependencies = [
+ "form_urlencoded",
+ "futures-util",
+ "halo-proto-vnc",
+ "halo-vnc-testserver",
+ "http-body-util",
+ "hyper",
+ "hyper-util",
+ "rand 0.8.8",
+ "rcgen",
+ "serde_json",
+ "sha2 0.10.9",
+ "tokio",
+ "tokio-rustls",
+ "tokio-tungstenite",
+]
+
 [[package]]
 name = "halo-rdp-testserver"
 version = "0.1.0"
@@ -1811,6 +1831,12 @@ version = "1.10.1"
 source = "registry+https://github.com/rust-lang/crates.io-index"
 checksum = "6dbf3de79e51f3d586ab4cb9d5c3e2c14aa28ed23d180cf89b4df0454a69cc87"
 
+[[package]]
+name = "httpdate"
+version = "1.0.3"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "df3b46402a9d5adb4c86a0cf463f42e19994e3ee891101b1841f30a545cb49a9"
+
 [[package]]
 name = "hybrid-array"
 version = "0.4.15"
@@ -1837,6 +1863,7 @@ dependencies = [
  "http",
  "http-body",
  "httparse",
+ "httpdate",
  "itoa",
  "pin-project-lite",
  "smallvec",
diff --git a/Cargo.toml b/Cargo.toml
index c0a2da5..336821b 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -14,6 +14,7 @@ members = [
     "crates/ssh-testserver",
     "crates/vnc-testserver",
     "crates/rdp-testserver",
+    "crates/proxmox-testserver",
     "crates/session",
     "crates/ffi",
 ]
@@ -38,6 +39,7 @@ halo-proto-proxmox = { path = "crates/proto-proxmox" }
 halo-ssh-testserver = { path = "crates/ssh-testserver" }
 halo-vnc-testserver = { path = "crates/vnc-testserver" }
 halo-rdp-testserver = { path = "crates/rdp-testserver" }
+halo-proxmox-testserver = { path = "crates/proxmox-testserver" }
 halo-session = { path = "crates/session" }
 uniffi = { version = "0.32", features = ["cli"] }
 serde = { version = "1", features = ["derive"] }
diff --git a/crates/proxmox-testserver/Cargo.toml b/crates/proxmox-testserver/Cargo.toml
new file mode 100644
index 0000000..453c789
--- /dev/null
+++ b/crates/proxmox-testserver/Cargo.toml
@@ -0,0 +1,32 @@
+[package]
+name = "halo-proxmox-testserver"
+version.workspace = true
+edition.workspace = true
+rust-version.workspace = true
+publish.workspace = true
+description = "In-process Proxmox VE API server for Halo's tests, and the test-pved binary for UI tests. Never shipped."
+
+[dependencies]
+halo-vnc-testserver.workspace = true
+tokio.workspace = true
+rand.workspace = true
+sha2.workspace = true
+serde_json.workspace = true
+hyper = { version = "1", features = ["server", "http1"] }
+hyper-util = { version = "0.1", features = ["tokio"] }
+http-body-util = "0.1"
+form_urlencoded = "1"
+futures-util = { version = "0.3", default-features = false, features = ["sink"] }
+# No TLS features: the TLS is tokio-rustls below (ring only).
+tokio-tungstenite = { version = "0.29", default-features = false, features = ["handshake"] }
+tokio-rustls = { version = "0.26", default-features = false, features = ["ring", "tls12"] }
+rcgen = { version = "0.13", default-features = false, features = ["ring", "pem"] }
+
+[dev-dependencies]
+# The client side of the tests: hyper over rustls, and the RFB sign-in maths.
+halo-proto-vnc.workspace = true
+hyper = { version = "1", features = ["client", "http1"] }
+
+[[bin]]
+name = "test-pved"
+path = "src/bin/test-pved.rs"
diff --git a/crates/proxmox-testserver/src/bin/test-pved.rs b/crates/proxmox-testserver/src/bin/test-pved.rs
new file mode 100644
index 0000000..7cd6b8c
--- /dev/null
+++ b/crates/proxmox-testserver/src/bin/test-pved.rs
@@ -0,0 +1,70 @@
+//! TEST-ONLY Proxmox VE API server for Halo's UI tests: `test-pved [--port N]`
+//! (default 8007, clear of a real Proxmox on 8006). Listens on 127.0.0.1 only,
+//! on that port and the next two (8008 and 8009), which must be free too.
+//! API token `halo@pve!test` with secret `halo-test-secret` (and a token that
+//! can't change power state: `viewer@pve!test`, `viewer-secret`). Guests on
+//! node `pve1`: VM 100 `web-01` (running), VM 101 `db-01` (stopped), container
+//! 200 `dns` (running). Consoles show a generated test pattern; the VNC
+//! password is whatever `vncproxy` hands out, as on a real Proxmox.
+//!
+//! The next port up (8008 by default) is the log port: each connection to it
+//! gets one line per request clients have made so far (see `PveLog::report`),
+//! then the server closes it.
+//!
+//! The one after (8009) rotates the certificate: each connection to it gives
+//! the server a new one for later connections, so UI tests can see Halo's
+//! "Certificate Changed" prompt. It answers `rotated` and closes.
+
+use halo_proxmox_testserver::{Script, TestPveServer};
+use std::sync::Arc;
+use tokio::io::AsyncWriteExt;
+use tokio::net::TcpListener;
+
+#[tokio::main]
+async fn main() {
+    let mut port: u16 = 8007;
+    let mut args = std::env::args().skip(1);
+    while let Some(arg) = args.next() {
+        match arg.as_str() {
+            "--port" => {
+                port = args
+                    .next()
+                    .and_then(|p| p.parse().ok())
+                    .expect("--port needs a number");
+            }
+            other => panic!("unknown argument {other}"),
+        }
+    }
+    let server = Arc::new(
+        TestPveServer::start_on(&format!("127.0.0.1:{port}"), Script::default())
+            .await
+            .expect("bind the test port"),
+    );
+    let log_port = server.port() + 1;
+    let logs = TcpListener::bind(("127.0.0.1", log_port))
+        .await
+        .expect("bind the log port");
+    let rotate_port = log_port + 1;
+    let rotations = TcpListener::bind(("127.0.0.1", rotate_port))
+        .await
+        .expect("bind the rotate port");
+    let rotating = server.clone();
+    tokio::spawn(async move {
+        while let Ok((mut stream, _)) = rotations.accept().await {
+            rotating.rotate_cert();
+            let _ = stream.write_all(b"rotated\n").await;
+            let _ = stream.shutdown().await;
+        }
+    });
+    println!(
+        "test-pved listening on 127.0.0.1:{}, log on {log_port}, certificate rotation on {rotate_port}",
+        server.port()
+    );
+    while let Ok((mut stream, _)) = logs.accept().await {
+        let report = server.log().report();
+        tokio::spawn(async move {
+            let _ = stream.write_all(report.as_bytes()).await;
+            let _ = stream.shutdown().await;
+        });
+    }
+}
diff --git a/crates/proxmox-testserver/src/lib.rs b/crates/proxmox-testserver/src/lib.rs
new file mode 100644
index 0000000..f47b420
--- /dev/null
+++ b/crates/proxmox-testserver/src/lib.rs
@@ -0,0 +1,1238 @@
+//! A scriptable Proxmox VE API server for tests. TEST-ONLY: fixed API tokens,
+//! three in-memory guests, and a console that is a generated test pattern.
+//!
+//! It speaks HTTPS (a self-signed certificate, ring) and answers the calls
+//! Halo makes under `/api2/json`, with JSON shaped like real PVE's. The
+//! WebSocket console (`vncwebsocket`) is bridged to an in-process
+//! `halo-vnc-testserver` that wants the password `vncproxy` handed out
+//! (VNC authentication, security type 2). It does not depend on Halo's
+//! Proxmox client: it is the other side of that wire.
+#![forbid(unsafe_code)]
+
+use std::collections::HashMap;
+use std::convert::Infallible;
+use std::sync::atomic::{AtomicU32, Ordering};
+use std::sync::{Arc, Mutex, MutexGuard};
+use std::time::{Duration, Instant};
+
+use futures_util::{SinkExt, StreamExt};
+use halo_vnc_testserver::{TestVncConfig, TestVncServer};
+use http_body_util::{BodyExt, Full, Limited};
+use hyper::body::{Bytes, Incoming};
+use hyper::header::{HeaderValue, AUTHORIZATION, CONNECTION, CONTENT_TYPE, UPGRADE};
+use hyper::service::service_fn;
+use hyper::{Method, Request, Response, StatusCode};
+use hyper_util::rt::TokioIo;
+use rand::seq::SliceRandom;
+use rcgen::{CertificateParams, DnType, KeyPair, SanType};
+use serde_json::{json, Value};
+use sha2::{Digest, Sha256};
+use tokio::io::{AsyncReadExt, AsyncWriteExt};
+use tokio::net::{TcpListener, TcpStream};
+use tokio::task::AbortHandle;
+use tokio_rustls::rustls::crypto::ring;
+use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
+use tokio_rustls::rustls::ServerConfig;
+use tokio_rustls::TlsAcceptor;
+use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
+use tokio_tungstenite::tungstenite::protocol::Role;
+use tokio_tungstenite::tungstenite::Message;
+use tokio_tungstenite::WebSocketStream;
+
+/// The token with every privilege the tests need.
+pub const TOKEN_ID: &str = "halo@pve!test";
+pub const TOKEN_SECRET: &str = "halo-test-secret";
+/// A token that may look and open consoles but not change power state.
+pub const VIEWER_ID: &str = "viewer@pve!test";
+pub const VIEWER_SECRET: &str = "viewer-secret";
+
+/// The only node.
+pub const NODE: &str = "pve1";
+/// VM "web-01", running.
+pub const VM_RUNNING: u32 = 100;
+/// VM "db-01", stopped.
+pub const VM_STOPPED: u32 = 101;
+/// Container "dns", running.
+pub const CT_RUNNING: u32 = 200;
+/// A VM template ("debian-12-template"): listed, never openable.
+pub const VM_TEMPLATE: u32 = 9000;
+
+/// Largest request body the server reads.
+const MAX_BODY: usize = 64 * 1024;
+
+/// A request the server can be told to fail (see `Script::fail`).
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum Step {
+    Status,
+    Start,
+    Reboot,
+    Shutdown,
+    Reset,
+    Stop,
+    /// `tasks/{upid}/status`.
+    Task,
+    VncProxy,
+    /// The WebSocket upgrade.
+    VncWebSocket,
+    /// `cluster/resources`.
+    Resources,
+}
+
+/// What the server does differently from a healthy Proxmox.
+#[derive(Debug, Clone, Default)]
+pub struct Script {
+    /// Answer these steps with this HTTP status and a Proxmox error body,
+    /// without doing anything.
+    pub fail: Vec<(Step, u16)>,
+    /// How long a start takes to show.
+    pub start_delay: Duration,
+    /// How long reboot, shutdown, reset and stop take to show.
+    pub power_delay: Duration,
+    /// A shutdown that never finishes (a guest that ignores ACPI).
+    pub ignore_shutdown: bool,
+    /// A reboot cuts the guest's console WebSockets (containers do).
+    pub drop_ws_on_reboot: bool,
+    /// `vncproxy` leaves out `password`, like a release before it was added.
+    pub omit_password: bool,
+    /// Power tasks end with this exit status instead of `OK` and change
+    /// nothing.
+    pub task_exit_status: Option<String>,
+}
+
+/// A guest's power state. A paused VM shows as `status: running` with
+/// `qmpstatus: paused`, as PVE does.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum Power {
+    Running,
+    Stopped,
+    Paused,
+}
+
+/// `qemu` or `lxc`.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum Kind {
+    Qemu,
+    Lxc,
+}
+
+impl Kind {
+    fn segment(self) -> &'static str {
+        match self {
+            Kind::Qemu => "qemu",
+            Kind::Lxc => "lxc",
+        }
+    }
+}
+
+/// One request, for assertions. Never holds a token secret, a ticket or a
+/// password.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct RequestRecord {
+    pub method: String,
+    /// The path under `/api2/json`, without the query.
+    pub path: String,
+    pub status: u16,
+    /// The token id the request named, if it sent a well-formed header.
+    pub token_id: Option<String>,
+    /// The form body's fields (`websocket=1`, `width=…`); for the WebSocket
+    /// upgrade, just `port`.
+    pub params: Vec<(String, String)>,
+}
+
+impl RequestRecord {
+    /// The value of a form field, if sent.
+    pub fn param(&self, name: &str) -> Option<&str> {
+        self.params
+            .iter()
+            .find(|(k, _)| k == name)
+            .map(|(_, v)| v.as_str())
+    }
+}
+
+/// What clients did, for assertions.
+#[derive(Debug, Clone, Default, PartialEq, Eq)]
+pub struct PveLog {
+    /// TLS connections accepted.
+    pub connections: u32,
+    pub requests: Vec<RequestRecord>,
+    /// WebSocket upgrades accepted.
+    pub websockets: u32,
+}
+
+impl PveLog {
+    /// What `test-pved` reports on its log port: one line per request,
+    /// `<METHOD> <path> <status> <token id or ->`, then ` key=value` for each
+    /// form field, then `websockets <n>`.
+    pub fn report(&self) -> String {
+        let mut out = String::new();
+        for r in &self.requests {
+            out.push_str(&format!(
+                "{} {} {} {}",
+                r.method,
+                r.path,
+                r.status,
+                r.token_id.as_deref().unwrap_or("-")
+            ));
+            for (k, v) in &r.params {
+                out.push_str(&format!(" {k}={v}"));
+            }
+            out.push('\n');
+        }
+        out.push_str(&format!("websockets {}\n", self.websockets));
+        out
+    }
+}
+
+struct Identity {
+    der: Vec<u8>,
+    pem: String,
+    acceptor: TlsAcceptor,
+}
+
+fn new_identity() -> Identity {
+    let key = KeyPair::generate().expect("generate a key");
+    let mut params = CertificateParams::new(Vec::<String>::new()).expect("certificate params");
+    params
+        .distinguished_name
+        .push(DnType::CommonName, "test-pved");
+    params.subject_alt_names = vec![
+        SanType::DnsName("localhost".try_into().expect("a DNS name")),
+        SanType::IpAddress([127, 0, 0, 1].into()),
+    ];
+    let cert = params.self_signed(&key).expect("self-sign");
+    let der = cert.der().to_vec();
+    // Name ring: other crates in the workspace link aws-lc, so rustls can't pick a default.
+    let mut tls = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
+        .with_safe_default_protocol_versions()
+        .expect("TLS versions")
+        .with_no_client_auth()
+        .with_single_cert(
+            vec![CertificateDer::from(der.clone())],
+            PrivateKeyDer::try_from(key.serialize_der()).expect("a private key"),
+        )
+        .expect("a certificate and key");
+    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
+    Identity {
+        der,
+        pem: cert.pem(),
+        acceptor: TlsAcceptor::from(Arc::new(tls)),
+    }
+}
+
+struct Guest {
+    vmid: u32,
+    kind: Kind,
+    name: &'static str,
+    template: bool,
+    power: Power,
+    /// Uptime when `since` was taken.
+    uptime_base: u64,
+    since: Instant,
+}
+
+impl Guest {
+    fn new(vmid: u32, kind: Kind, name: &'static str, power: Power) -> Guest {
+        Guest {
+            vmid,
+            kind,
+            name,
+            template: false,
+            power,
+            uptime_base: if power == Power::Stopped { 0 } else { 86_412 },
+            since: Instant::now(),
+        }
+    }
+
+    fn uptime(&self) -> u64 {
+        match self.power {
+            Power::Stopped => 0,
+            _ => self.uptime_base + self.since.elapsed().as_secs(),
+        }
+    }
+
+    fn restart(&mut self) {
+        self.uptime_base = 0;
+        self.since = Instant::now();
+    }
+}
+
+fn guests() -> Vec<Guest> {
+    let mut template = Guest::new(
+        VM_TEMPLATE,
+        Kind::Qemu,
+        "debian-12-template",
+        Power::Stopped,
+    );
+    template.template = true;
+    vec![
+        Guest::new(VM_RUNNING, Kind::Qemu, "web-01", Power::Running),
+        Guest::new(VM_STOPPED, Kind::Qemu, "db-01", Power::Stopped),
+        Guest::new(CT_RUNNING, Kind::Lxc, "dns", Power::Running),
+        template,
+    ]
+}
+
+struct Task {
+    node: String,
+    kind: &'static str,
+    vmid: u32,
+    user: String,
+    pid: u32,
+    start: u64,
+    /// `None` while running.
+    exit_status: Option<String>,
+}
+
+struct Ticket {
+    kind: Kind,
+    vmid: u32,
+    port: u16,
+    /// Kept alive until the console bridge takes it.
+    vnc: TestVncServer,
+}
+
+struct State {
+    script: Mutex<Script>,
+    identity: Mutex<Identity>,
+    guests: Mutex<Vec<Guest>>,
+    tasks: Mutex<HashMap<String, Task>>,
+    tickets: Mutex<HashMap<String, Ticket>>,
+    /// Console WebSockets, by guest.
+    sockets: Mutex<Vec<(Kind, u32, AbortHandle)>>,
+    connections: Mutex<Vec<AbortHandle>>,
+    log: Mutex<PveLog>,
+    counter: AtomicU32,
+}
+
+fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
+    m.lock().unwrap_or_else(|e| e.into_inner())
+}
+
+pub struct TestPveServer {
+    port: u16,
+    state: Arc<State>,
+    accept_loop: AbortHandle,
+}
+
+impl Drop for TestPveServer {
+    fn drop(&mut self) {
+        self.accept_loop.abort();
+        self.drop_connections();
+    }
+}
+
+impl TestPveServer {
+    /// Starts on 127.0.0.1 with any free port.
+    pub async fn start(script: Script) -> TestPveServer {
+        Self::start_on("127.0.0.1:0", script)
+            .await
+            .expect("bind a test port")
+    }
+
+    pub async fn start_on(addr: &str, script: Script) -> std::io::Result<TestPveServer> {
+        let listener = TcpListener::bind(addr).await?;
+        let port = listener.local_addr()?.port();
+        let state = Arc::new(State {
+            script: Mutex::new(script),
+            identity: Mutex::new(new_identity()),
+            guests: Mutex::new(guests()),
+            tasks: Mutex::new(HashMap::new()),
+            tickets: Mutex::new(HashMap::new()),
+            sockets: Mutex::new(Vec::new()),
+            connections: Mutex::new(Vec::new()),
+            log: Mutex::new(PveLog::default()),
+            counter: AtomicU32::new(0x1000),
+        });
+        let accept_state = state.clone();
+        let accept_loop = tokio::spawn(async move {
+            while let Ok((tcp, _)) = listener.accept().await {
+                let _ = tcp.set_nodelay(true);
+                lock(&accept_state.log).connections += 1;
+                let conn_state = accept_state.clone();
+                let conn = tokio::spawn(serve_connection(conn_state, tcp));
+                let mut conns = lock(&accept_state.connections);
+                conns.retain(|c| !c.is_finished());
+                conns.push(conn.abort_handle());
+            }
+        })
+        .abort_handle();
+        Ok(TestPveServer {
+            port,
+            state,
+            accept_loop,
+        })
+    }
+
+    pub fn port(&self) -> u16 {
+        self.port
+    }
+
+    pub fn log(&self) -> PveLog {
+        lock(&self.state.log).clone()
+    }
+
+    pub fn requests(&self) -> Vec<RequestRecord> {
+        lock(&self.state.log).requests.clone()
+    }
+
+    /// The certificate the next connection gets, as DER.
+    pub fn certificate(&self) -> Vec<u8> {
+        lock(&self.state.identity).der.clone()
+    }
+
+    /// Its SHA-256 as `AB:CD:…`, the form Halo pins.
+    pub fn certificate_fingerprint(&self) -> String {
+        Sha256::digest(self.certificate())
+            .iter()
+            .map(|b| format!("{b:02X}"))
+            .collect::<Vec<_>>()
+            .join(":")
+    }
+
+    /// Gives later connections a new certificate and key.
+    pub fn rotate_cert(&self) {
+        *lock(&self.state.identity) = new_identity();
+    }
+
+    /// Replaces the script; it applies to later requests.
+    pub fn set_script(&self, script: Script) {
+        *lock(&self.state.script) = script;
+    }
+
+    /// Edits the script in place.
+    pub fn update_script(&self, edit: impl FnOnce(&mut Script)) {
+        edit(&mut lock(&self.state.script));
+    }
+
+    /// A guest's power state now.
+    pub fn power(&self, vmid: u32) -> Option<Power> {
+        lock(&self.state.guests)
+            .iter()
+            .find(|g| g.vmid == vmid)
+            .map(|g| g.power)
+    }
+
+    /// Changes a guest's power state behind the API's back, as someone else
+    /// in the Proxmox UI would. Anything but `Running`/`Paused` cuts its
+    /// console.
+    pub fn set_power(&self, vmid: u32, power: Power) {
+        let kind = {
+            let mut guests = lock(&self.state.guests);
+            let Some(g) = guests.iter_mut().find(|g| g.vmid == vmid) else {
+                return;
+            };
+            if g.power == Power::Stopped && power != Power::Stopped {
+                g.restart();
+            }
+            g.power = power;
+            g.kind
+        };
+        if power == Power::Stopped {
+            self.state.drop_sockets(kind, vmid);
+        }
+    }
+
+    /// Cuts every live connection and console, like a network drop.
+    pub fn drop_connections(&self) {
+        for conn in lock(&self.state.connections).drain(..) {
+            conn.abort();
+        }
+        for (_, _, socket) in lock(&self.state.sockets).drain(..) {
+            socket.abort();
+        }
+    }
+}
+
+impl State {
+    fn drop_sockets(&self, kind: Kind, vmid: u32) {
+        lock(&self.sockets).retain(|(k, id, socket)| {
+            let hit = *k == kind && *id == vmid;
+            if hit {
+                socket.abort();
+            }
+            !hit
+        });
+    }
+
+    fn next_id(&self) -> u32 {
+        self.counter.fetch_add(1, Ordering::SeqCst)
+    }
+}
+
+async fn serve_connection(state: Arc<State>, tcp: TcpStream) {
+    let acceptor = lock(&state.identity).acceptor.clone();
+    let Ok(tls) = acceptor.accept(tcp).await else {
+        return;
+    };
+    let service = service_fn(move |req| {
+        let state = state.clone();
+        async move { Ok::<_, Infallible>(handle(state, req).await) }
+    });
+    let _ = hyper::server::conn::http1::Builder::new()
+        .serve_connection(TokioIo::new(tls), service)
+        .with_upgrades()
+        .await;
+}
+
+type Reply = Response<Full<Bytes>>;
+
+fn json_reply(status: u16, body: &Value) -> Reply {
+    let mut reply = Response::new(Full::new(Bytes::from(body.to_string())));
+    *reply.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
+    reply.headers_mut().insert(
+        CONTENT_TYPE,
+        HeaderValue::from_static("application/json;charset=UTF-8"),
+    );
+    reply
+}
+
+fn data(value: Value) -> Reply {
+    json_reply(200, &json!({ "data": value }))
+}
+
+/// A Proxmox error: `{"data":null,"message":…}`.
+fn failure(status: u16, message: &str) -> Reply {
+    json_reply(status, &json!({ "data": null, "message": message }))
+}
+
+/// A parameter error: the `errors` map PVE adds.
+fn bad_params(errors: Value) -> Reply {
+    json_reply(
+        400,
+        &json!({ "data": null, "errors": errors, "message": "Parameter verification failed." }),
+    )
+}
+
+struct Caller {
+    id: String,
+    can_power: bool,
+}
+
+/// `Authorization: PVEAPIToken=<id>=<secret>`.
+fn authenticate(req: &Request<Incoming>) -> (Option<String>, Option<Caller>) {
+    let Some(value) = req
+        .headers()
+        .get(AUTHORIZATION)
+        .and_then(|v| v.to_str().ok())
+    else {
+        return (None, None);
+    };
+    let Some((id, secret)) = value
+        .strip_prefix("PVEAPIToken=")
+        .and_then(|rest| rest.split_once('='))
+    else {
+        return (None, None);
+    };
+    let caller = match (id, secret) {
+        (TOKEN_ID, TOKEN_SECRET) => Some(Caller {
+            id: id.to_owned(),
+            can_power: true,
+        }),
+        (VIEWER_ID, VIEWER_SECRET) => Some(Caller {
+            id: id.to_owned(),
+            can_power: false,
+        }),
+        _ => None,
+    };
+    (Some(id.to_owned()), caller)
+}
+
+async fn handle(state: Arc<State>, req: Request<Incoming>) -> Reply {
+    let method = req.method().clone();
+    let full_path = req.uri().path().to_owned();
+    let path = full_path
+        .strip_prefix("/api2/json")
+        .unwrap_or("/not-api")
+        .to_owned();
+    let (token_id, caller) = authenticate(&req);
+    let mut params: Vec<(String, String)> = Vec::new();
+    let reply = route(&state, req, &method, &path, caller, &mut params).await;
+    lock(&state.log).requests.push(RequestRecord {
+        method: method.to_string(),
+        path,
+        status: reply.status().as_u16(),
+        token_id,
+        params,
+    });
+    reply
+}
+
+fn scripted_failure(state: &State, step: Step) -> Option<Reply> {
+    lock(&state.script)
+        .fail
+        .iter()
+        .find(|(s, _)| *s == step)
+        .map(|(_, status)| failure(*status, "scripted failure"))
+}
+
+async fn read_form(body: Incoming) -> Option<Vec<(String, String)>> {
+    let bytes = Limited::new(body, MAX_BODY)
+        .collect()
+        .await
+        .ok()?
+        .to_bytes();
+    Some(
+        form_urlencoded::parse(&bytes)
+            .map(|(k, v)| (k.into_owned(), v.into_owned()))
+            .collect(),
+    )
+}
+
+async fn route(
+    state: &Arc<State>,
+    mut req: Request<Incoming>,
+    method: &Method,
+    path: &str,
+    caller: Option<Caller>,
+    params: &mut Vec<(String, String)>,
+) -> Reply {
+    let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
+    let not_implemented = || {
+        failure(
+            501,
+            &format!("Method '{method} /api2/json{path}' not implemented"),
+        )
+    };
+    let Some(caller) = caller else {
+        // PVE answers 401 before it looks at the route.
+        return json_reply(401, &json!({ "data": null }));
+    };
+    match (method.as_str(), segments.as_slice()) {
+        ("GET", ["cluster", "resources"]) => {
+            if let Some(reply) = scripted_failure(state, Step::Resources) {
+                return reply;
+            }
+            let only_guests = req.uri().query().is_some_and(|q| {
+                form_urlencoded::parse(q.as_bytes()).any(|(k, v)| k == "type" && v == "vm")
+            });
+            data(resources(state, only_guests))
+        }
+        ("GET", ["nodes", node, "tasks", upid, "status"]) => {
+            if let Some(reply) = scripted_failure(state, Step::Task) {
+                return reply;
+            }
+            task_status(state, node, &percent_decode_segment(upid))
+        }
+        (m, ["nodes", node, kind @ ("qemu" | "lxc"), vmid, rest @ ..]) => {
+            let kind = if *kind == "qemu" {
+                Kind::Qemu
+            } else {
+                Kind::Lxc
+            };
+            let Ok(vmid) = vmid.parse::<u32>() else {
+                return bad_params(json!({ "vmid": "value does not look like a valid integer" }));
+            };
+            match (m, rest) {
+                ("GET", ["status", "current"]) => {
+                    if let Some(reply) = scripted_failure(state, Step::Status) {
+                        return reply;
+                    }
+                    guest_status(state, node, kind, vmid)
+                }
+                (
+                    "POST",
+                    ["status", action @ ("start" | "reboot" | "shutdown" | "reset" | "stop")],
+                ) => {
+                    if kind == Kind::Lxc && *action == "reset" {
+                        return not_implemented();
+                    }
+                    let step = match *action {
+                        "start" => Step::Start,
+                        "reboot" => Step::Reboot,
+                        "shutdown" => Step::Shutdown,
+                        "reset" => Step::Reset,
+                        _ => Step::Stop,
+                    };
+                    if let Some(reply) = scripted_failure(state, step) {
+                        return reply;
+                    }
+                    if !caller.can_power {
+                        return failure(
+                            403,
+                            &format!("Permission check failed (/vms/{vmid}, VM.PowerMgmt)"),
+                        );
+                    }
+                    power_action(state, node, kind, vmid, action, &caller.id)
+                }
+                ("POST", ["vncproxy"]) => {
+                    *params = read_form(req.into_body()).await.unwrap_or_default();
+                    if let Some(reply) = scripted_failure(state, Step::VncProxy) {
+                        return reply;
+                    }
+                    vncproxy(state, node, kind, vmid, params, &caller.id).await
+                }
+                ("GET", ["vncwebsocket"]) => {
+                    if let Some(reply) = scripted_failure(state, Step::VncWebSocket) {
+                        return reply;
+                    }
+                    websocket(state, &mut req, node, kind, vmid, params)
+                }
+                _ => not_implemented(),
+            }
+        }
+        _ => not_implemented(),
+    }
+}
+
+/// UPIDs hold `:`, `@` and `!`, which clients may percent-encode.
+fn percent_decode_segment(segment: &str) -> String {
+    let bytes = segment.as_bytes();
+    let mut out = Vec::with_capacity(bytes.len());
+    let mut i = 0;
+    while i < bytes.len() {
+        if bytes[i] == b'%' && i + 2 < bytes.len() {
+            if let Some(b) = segment
+                .get(i + 1..i + 3)
+                .and_then(|h| u8::from_str_radix(h, 16).ok())
+            {
+                out.push(b);
+                i += 3;
+                continue;
+            }
+        }
+        out.push(bytes[i]);
+        i += 1;
+    }
+    String::from_utf8_lossy(&out).into_owned()
+}
+
+fn no_such_node(node: &str) -> Reply {
+    failure(
+        500,
+        &format!("hostname lookup '{node}' failed - failed to get address info for: {node}: Name or service not known"),
+    )
+}
+
+fn no_such_guest(node: &str, kind: Kind, vmid: u32) -> Reply {
+    let dir = match kind {
+        Kind::Qemu => "qemu-server",
+        Kind::Lxc => "lxc",
+    };
+    failure(
+        500,
+        &format!("Configuration file 'nodes/{node}/{dir}/{vmid}.conf' does not exist"),
+    )
+}
+
+fn label(kind: Kind) -> &'static str {
+    match kind {
+        Kind::Qemu => "VM",
+        Kind::Lxc => "CT",
+    }
+}
+
+fn status_text(power: Power) -> &'static str {
+    match power {
+        Power::Stopped => "stopped",
+        Power::Running | Power::Paused => "running",
+    }
+}
+
+fn guest_status(state: &State, node: &str, kind: Kind, vmid: u32) -> Reply {
+    if node != NODE {
+        return no_such_node(node);
+    }
+    let guests = lock(&state.guests);
+    let Some(g) = guests.iter().find(|g| g.vmid == vmid && g.kind == kind) else {
+        return no_such_guest(node, kind, vmid);
+    };
+    let mut body = json!({
+        "vmid": g.vmid,
+        "name": g.name,
+        "status": status_text(g.power),
+        "uptime": g.uptime(),
+        "cpus": 2,
+        "cpu": 0.0113,
+        "mem": if g.power == Power::Stopped { 0 } else { 1_073_741_824u64 },
+        "maxmem": 2_147_483_648u64,
+        "disk": 0,
+        "maxdisk": 34_359_738_368u64,
+        "netin": 1_234_567,
+        "netout": 7_654_321,
+        "diskread": 0,
+        "diskwrite": 0,
+        "ha": { "managed": 0 },
+    });
+    let extra = match kind {
+        Kind::Qemu => json!({
+            "qmpstatus": match g.power {
+                Power::Running => "running",
+                Power::Paused => "paused",
+                Power::Stopped => "stopped",
+            },
+            "agent": 1,
+        }),
+        Kind::Lxc => json!({ "type": "lxc", "swap": 0, "maxswap": 536_870_912u64 }),
+    };
+    if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
+        body.extend(extra.clone());
+    }
+    data(body)
+}
+
+fn resources(state: &State, only_guests: bool) -> Value {
+    let mut list = Vec::new();
+    for g in lock(&state.guests).iter() {
+        let status = match g.power {
+            Power::Running => "running",
+            Power::Paused => "paused",
+            Power::Stopped => "stopped",
+        };
+        list.push(json!({
+            "id": format!("{}/{}", g.kind.segment(), g.vmid),
+            "type": g.kind.segment(),
+            "node": NODE,
+            "vmid": g.vmid,
+            "name": g.name,
+            "status": status,
+            "template": u8::from(g.template),
+            "uptime": g.uptime(),
+            "cpu": 0.01,
+            "maxcpu": 2,
+            "mem": 1_073_741_824u64,
+            "maxmem": 2_147_483_648u64,
+            "disk": 0,
+            "maxdisk": 34_359_738_368u64,
+        }));
+    }
+    if !only_guests {
+        list.push(json!({
+            "id": format!("node/{NODE}"), "type": "node", "node": NODE,
+            "status": "online", "cpu": 0.02, "maxcpu": 8, "uptime": 999_999,
+        }));
+        list.push(json!({
+            "id": format!("storage/{NODE}/local"), "type": "storage", "node": NODE,
+            "storage": "local", "status": "available", "shared": 0,
+        }));
+    }
+    Value::Array(list)
+}
+
+fn upid(state: &State, node: &str, kind: &'static str, vmid: u32, user: &str) -> String {
+    let pid = state.next_id();
+    let start = 0x6543_210F + u64::from(pid);
+    let upid = format!(
+        "UPID:{node}:{pid:08X}:{:08X}:{start:08X}:{kind}:{vmid}:{user}:",
+        pid + 1
+    );
+    lock(&state.tasks).insert(
+        upid.clone(),
+        Task {
+            node: node.to_owned(),
+            kind,
+            vmid,
+            user: user.to_owned(),
+            pid,
+            start,
+            exit_status: None,
+        },
+    );
+    upid
+}
+
+fn task_status(state: &State, node: &str, upid: &str) -> Reply {
+    let tasks = lock(&state.tasks);
+    let Some(t) = tasks.get(upid).filter(|t| t.node == node) else {
+        return failure(500, &format!("no such task '{upid}'"));
+    };
+    let mut body = json!({
+        "status": if t.exit_status.is_some() { "stopped" } else { "running" },
+        "node": t.node,
+        "pid": t.pid,
+        "pstart": t.pid + 1,
+        "starttime": t.start,
+        "type": t.kind,
+        "upid": upid,
+        "user": t.user,
+        "id": t.vmid.to_string(),
+    });
+    if let (Some(exit), Some(body)) = (&t.exit_status, body.as_object_mut()) {
+        body.insert("exitstatus".into(), json!(exit));
+    }
+    data(body)
+}
+
+fn power_action(
+    state: &Arc<State>,
+    node: &str,
+    kind: Kind,
+    vmid: u32,
+    action: &str,
+    user: &str,
+) -> Reply {
+    if node != NODE {
+        return no_such_node(node);
+    }
+    let power = {
+        let guests = lock(&state.guests);
+        let Some(g) = guests
+            .iter()
+            .find(|g| g.vmid == vmid && g.kind == kind && !g.template)
+        else {
+            return no_such_guest(node, kind, vmid);
+        };
+        g.power
+    };
+    if action == "start" && power != Power::Stopped {
+        return failure(500, &format!("{} {vmid} already running", label(kind)));
+    }
+    if action != "start" && power == Power::Stopped {
+        return failure(500, &format!("{} {vmid} not running", label(kind)));
+    }
+    let task_kind = match (kind, action) {
+        (Kind::Qemu, "start") => "qmstart",
+        (Kind::Qemu, "reboot") => "qmreboot",
+        (Kind::Qemu, "shutdown") => "qmshutdown",
+        (Kind::Qemu, "reset") => "qmreset",
+        (Kind::Qemu, _) => "qmstop",
+        (Kind::Lxc, "start") => "vzstart",
+        (Kind::Lxc, "reboot") => "vzreboot",
+        (Kind::Lxc, "shutdown") => "vzshutdown",
+        (Kind::Lxc, _) => "vzstop",
+    };
+    let id = upid(state, node, task_kind, vmid, user);
+    let script = lock(&state.script).clone();
+    if action == "shutdown" && script.ignore_shutdown {
+        // The task runs until PVE's own timeout, long after any test.
+        return data(json!(id));
+    }
+    let delay = if action == "start" {
+        script.start_delay
+    } else {
+        script.power_delay
+    };
+    let job = Job {
+        state: state.clone(),
+        upid: id.clone(),
+        kind,
+        vmid,
+        action: action.to_owned(),
+        script,
+    };
+    if delay.is_zero() {
+        job.finish();
+    } else {
+        tokio::spawn(async move {
+            tokio::time::sleep(delay).await;
+            job.finish();
+        });
+    }
+    data(json!(id))
+}
+
+/// A power task about to take effect.
+struct Job {
+    state: Arc<State>,
+    upid: String,
+    kind: Kind,
+    vmid: u32,
+    action: String,
+    script: Script,
+}
+
+impl Job {
+    fn finish(self) {
+        let state = &self.state;
+        let exit = self.script.task_exit_status.clone();
+        if exit.is_none() {
+            let mut stopped = false;
+            {
+                let mut guests = lock(&state.guests);
+                if let Some(g) = guests
+                    .iter_mut()
+                    .find(|g| g.vmid == self.vmid && g.kind == self.kind)
+                {
+                    match self.action.as_str() {
+                        "start" | "reboot" | "reset" => {
+                            g.power = Power::Running;
+                            g.restart();
+                        }
+                        _ => {
+                            g.power = Power::Stopped;
+                            stopped = true;
+                        }
+                    }
+                }
+            }
+            if stopped || (self.action == "reboot" && self.script.drop_ws_on_reboot) {
+                state.drop_sockets(self.kind, self.vmid);
+            }
+        }
+        if let Some(t) = lock(&state.tasks).get_mut(&self.upid) {
+            t.exit_status = Some(exit.unwrap_or_else(|| "OK".into()));
+        }
+    }
+}
+
+/// 8 printable ASCII characters, none of them `:` (the ticket joins on it).
+fn generate_password() -> String {
+    const CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnpqrstuvwxyz23456789$%&*+-=?@";
+    let mut rng = rand::thread_rng();
+    (0..8)
+        .map(|_| char::from(*CHARS.choose(&mut rng).expect("a character")))
+        .collect()
+}
+
+async fn vncproxy(
+    state: &Arc<State>,
+    node: &str,
+    kind: Kind,
+    vmid: u32,
+    params: &[(String, String)],
+    user: &str,
+) -> Reply {
+    if node != NODE {
+        return no_such_node(node);
+    }
+    let (power, name) = {
+        let guests = lock(&state.guests);
+        let Some(g) = guests
+            .iter()
+            .find(|g| g.vmid == vmid && g.kind == kind && !g.template)
+        else {
+            return no_such_guest(node, kind, vmid);
+        };
+        (g.power, g.name)
+    };
+    // Both schemas set `additionalProperties => 0`: anything else is a 400.
+    let allowed: &[&str] = match kind {
+        Kind::Qemu => &["websocket", "generate-password"],
+        Kind::Lxc => &["websocket", "width", "height"],
+    };
+    let mut errors = serde_json::Map::new();
+    let mut size = [1024u16, 768];
+    for (k, v) in params {
+        if !allowed.contains(&k.as_str()) {
+            errors.insert(
+                k.clone(),
+                json!("property is not defined in schema and the schema does not allow additional properties"),
+            );
+            continue;
+        }
+        let range = match k.as_str() {
+            "width" => Some((0, 16, 4096)),
+            "height" => Some((1, 16, 2160)),
+            _ => None,
+        };
+        if let Some((slot, min, max)) = range {
+            match v.parse::<u16>() {
+                Ok(n) if n >= min && n <= max => size[slot] = n,
+                Ok(n) if n < min => {
+                    errors.insert(
+                        k.clone(),
+                        json!(format!("value must have a minimum value of {min}")),
+                    );
+                }
+                Ok(_) => {
+                    errors.insert(
+                        k.clone(),
+                        json!(format!("value must have a maximum value of {max}")),
+                    );
+                }
+                Err(_) => {
+                    errors.insert(k.clone(), json!("value does not look like a valid integer"));
+                }
+            }
+        }
+    }
+    if !errors.is_empty() {
+        return bad_params(Value::Object(errors));
+    }
+    if !params.iter().any(|(k, v)| k == "websocket" && v == "1") {
+        return failure(500, "this server only supports websocket=1");
+    }
+    if power == Power::Stopped {
+        return failure(500, &format!("{} {vmid} not running", label(kind)));
+    }
+    let omit_password = lock(&state.script).omit_password;
+    let password = generate_password();
+    let vnc = TestVncServer::start(TestVncConfig {
+        security: vec![2],
+        vnc_password: password.clone(),
+        width: size[0],
+        height: size[1],
+        name: name.to_owned(),
+        ..TestVncConfig::default()
+    })
+    .await;
+    let id = state.next_id();
+    let port = 5900 + (id % 100) as u16;
+    let ticket = if omit_password {
+        format!("PVEVNC:{id:08X}::dGlja2V0c2lnbmF0dXJl")
+    } else {
+        format!("{password}:PVEVNC:{id:08X}::dGlja2V0c2lnbmF0dXJl")
+    };
+    lock(&state.tickets).insert(
+        ticket.clone(),
+        Ticket {
+            kind,
+            vmid,
+            port,
+            vnc,
+        },
+    );
+    let mut body = json!({
+        "user": user,
+        "ticket": ticket,
+        "cert": lock(&state.identity).pem.clone(),
+        "port": port.to_string(),
+        "upid": upid(state, node, "vncproxy", vmid, user),
+    });
+    if !omit_password {
+        if let Some(body) = body.as_object_mut() {
+            body.insert("password".into(), json!(password));
+        }
+    }
+    data(body)
+}
+
+fn header_has(
+    req: &Request<Incoming>,
+    name: impl hyper::header::AsHeaderName,
+    token: &str,
+) -> bool {
+    req.headers()
+        .get_all(name)
+        .iter()
+        .filter_map(|v| v.to_str().ok())
+        .flat_map(|v| v.split(','))
+        .any(|t| t.trim().eq_ignore_ascii_case(token))
+}
+
+fn websocket(
+    state: &Arc<State>,
+    req: &mut Request<Incoming>,
+    node: &str,
+    kind: Kind,
+    vmid: u32,
+    params: &mut Vec<(String, String)>,
+) -> Reply {
+    let query: HashMap<String, String> = req
+        .uri()
+        .query()
+        .map(|q| {
+            form_urlencoded::parse(q.as_bytes())
+                .map(|(k, v)| (k.into_owned(), v.into_owned()))
+                .collect()
+        })
+        .unwrap_or_default();
+    if let Some(port) = query.get("port") {
+        params.push(("port".into(), port.clone()));
+    }
+    let key = req
+        .headers()
+        .get("sec-websocket-key")
+        .map(|k| k.as_bytes().to_vec());
+    let upgrade = header_has(req, UPGRADE, "websocket") && header_has(req, CONNECTION, "upgrade");
+    let (true, Some(key)) = (upgrade, key) else {
+        return failure(400, "Bad Request: not a WebSocket upgrade");
+    };
+    if req
+        .headers()
+        .get("sec-websocket-version")
+        .is_none_or(|v| v != "13")
+    {
+        return failure(400, "Bad Request: unsupported WebSocket version");
+    }
+    if !header_has(req, "sec-websocket-protocol", "binary") {
+        return failure(400, "Bad Request: the binary subprotocol is required");
+    }
+    if node != NODE {
+        return no_such_node(node);
+    }
+    let port = query.get("port").and_then(|p| p.parse::<u16>().ok());
+    let (Some(port), Some(ticket)) = (port, query.get("vncticket")) else {
+        return bad_params(
+            json!({ "port": "missing or invalid", "vncticket": "missing or invalid" }),
+        );
+    };
+    if !(5900..=5999).contains(&port) || ticket.len() > 512 {
+        return bad_params(json!({ "port": "value out of range", "vncticket": "value too long" }));
+    }
+    let running = lock(&state.guests)
+        .iter()
+        .any(|g| g.vmid == vmid && g.kind == kind && g.power != Power::Stopped);
+    // A ticket works once, for the guest and port it was issued for.
+    let vnc = {
+        let mut tickets = lock(&state.tickets);
+        match tickets.get(ticket) {
+            Some(t) if t.kind == kind && t.vmid == vmid && t.port == port => {
+                if !running {
+                    return failure(500, &format!("{} {vmid} not running", label(kind)));
+                }
+                tickets.remove(ticket).map(|t| t.vnc)
+            }
+            _ => None,
+        }
+    };
+    let Some(vnc) = vnc else {
+        return json_reply(401, &json!({ "data": null, "message": "invalid ticket" }));
+    };
+    lock(&state.log).websockets += 1;
+    let upgraded = hyper::upgrade::on(req);
+    let task = tokio::spawn(async move {
+        let Ok(upgraded) = upgraded.await else {
+            return;
+        };
+        let ws = WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, None).await;
+        if let Ok(tcp) = TcpStream::connect(("127.0.0.1", vnc.port())).await {
+            bridge(ws, tcp).await;
+        }
+        // The VNC server lives as long as its one console.
+        drop(vnc);
+    });
+    {
+        let mut sockets = lock(&state.sockets);
+        sockets.retain(|(_, _, s)| !s.is_finished());
+        sockets.push((kind, vmid, task.abort_handle()));
+    }
+    let mut reply = Response::new(Full::new(Bytes::new()));
+    *reply.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
+    let headers = reply.headers_mut();
+    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
+    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
+    headers.insert(
+        "sec-websocket-accept",
+        HeaderValue::from_str(&derive_accept_key(&key)).expect("a header value"),
+    );
+    headers.insert("sec-websocket-protocol", HeaderValue::from_static("binary"));
+    reply
+}
+
+/// Binary frames to the VNC server and back, until either side ends.
+async fn bridge<S>(mut ws: WebSocketStream<S>, mut tcp: TcpStream)
+where
+    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
+{
+    let mut buf = vec![0u8; 16 * 1024];
+    loop {
+        tokio::select! {
+            msg = ws.next() => {
+                match msg {
+                    Some(Ok(Message::Binary(bytes))) => {
+                        if tcp.write_all(&bytes).await.is_err() {
+                            break;
+                        }
+                    }
+                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
+                    Some(Ok(_)) => {}
+                }
+                // Pongs for pings are queued by the read; send them.
+                if ws.flush().await.is_err() {
+                    break;
+                }
+            }
+            n = tcp.read(&mut buf) => {
+                match n {
+                    Ok(0) | Err(_) => break,
+                    Ok(n) => {
+                        if ws.send(Message::Binary(buf[..n].to_vec().into())).await.is_err() {
+                            break;
+                        }
+                    }
+                }
+            }
+        }
+    }
+    let _ = ws.close(None).await;
+}
diff --git a/crates/proxmox-testserver/tests/server.rs b/crates/proxmox-testserver/tests/server.rs
new file mode 100644
index 0000000..6395857
--- /dev/null
+++ b/crates/proxmox-testserver/tests/server.rs
@@ -0,0 +1,1053 @@
+//! The test server, driven from the outside over HTTPS and WebSocket, the way
+//! Halo's client will. The client side here is hand-written (hyper over rustls,
+//! tungstenite) so the server is checked against the wire, not against Halo.
+
+use std::sync::Arc;
+use std::time::Duration;
+
+use futures_util::{SinkExt, StreamExt};
+use halo_proto_vnc::auth::vnc_response;
+use halo_proxmox_testserver::{
+    Power, Script, Step, TestPveServer, CT_RUNNING, TOKEN_ID, TOKEN_SECRET, VIEWER_ID,
+    VIEWER_SECRET, VM_RUNNING, VM_STOPPED, VM_TEMPLATE,
+};
+use http_body_util::{BodyExt, Full};
+use hyper::body::Bytes;
+use hyper::Request;
+use hyper_util::rt::TokioIo;
+use serde_json::Value;
+use tokio::net::TcpStream;
+use tokio_rustls::rustls::crypto::ring;
+use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
+use tokio_rustls::rustls::{ClientConfig, RootCertStore};
+use tokio_rustls::{client::TlsStream, TlsConnector};
+use tokio_tungstenite::tungstenite::client::IntoClientRequest;
+use tokio_tungstenite::tungstenite::Message;
+use tokio_tungstenite::WebSocketStream;
+
+fn owner() -> String {
+    format!("PVEAPIToken={TOKEN_ID}={TOKEN_SECRET}")
+}
+
+fn viewer() -> String {
+    format!("PVEAPIToken={VIEWER_ID}={VIEWER_SECRET}")
+}
+
+/// Trusts exactly the certificate the server holds now.
+fn connector(der: Vec<u8>) -> TlsConnector {
+    let mut roots = RootCertStore::empty();
+    roots.add(CertificateDer::from(der)).expect("a root");
+    let config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
+        .with_safe_default_protocol_versions()
+        .expect("TLS versions")
+        .with_root_certificates(roots)
+        .with_no_client_auth();
+    TlsConnector::from(Arc::new(config))
+}
+
+async fn tls(server: &TestPveServer) -> TlsStream<TcpStream> {
+    let tcp = TcpStream::connect(("127.0.0.1", server.port()))
+        .await
+        .unwrap();
+    connector(server.certificate())
+        .connect(ServerName::try_from("localhost").unwrap(), tcp)
+        .await
+        .expect("TLS handshake")
+}
+
+/// One request on a fresh connection: status and parsed JSON body.
+async fn call(
+    server: &TestPveServer,
+    method: &str,
+    path: &str,
+    token: Option<&str>,
+    form: &str,
+) -> (u16, Value) {
+    let io = TokioIo::new(tls(server).await);
+    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
+    tokio::spawn(conn);
+    let mut req = Request::builder()
+        .method(method)
+        .uri(format!("/api2/json{path}"))
+        .header("host", "localhost")
+        .header("content-type", "application/x-www-form-urlencoded");
+    if let Some(token) = token {
+        req = req.header("authorization", token);
+    }
+    let reply = sender
+        .send_request(req.body(Full::new(Bytes::from(form.to_owned()))).unwrap())
+        .await
+        .unwrap();
+    let status = reply.status().as_u16();
+    let body = reply.into_body().collect().await.unwrap().to_bytes();
+    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
+}
+
+async fn get(server: &TestPveServer, path: &str) -> (u16, Value) {
+    call(server, "GET", path, Some(&owner()), "").await
+}
+
+async fn post(server: &TestPveServer, path: &str, form: &str) -> (u16, Value) {
+    call(server, "POST", path, Some(&owner()), form).await
+}
+
+async fn started(script: Script) -> TestPveServer {
+    TestPveServer::start(script).await
+}
+
+async fn task_state(server: &TestPveServer, upid: &str) -> Value {
+    let (status, body) = get(server, &format!("/nodes/pve1/tasks/{upid}/status")).await;
+    assert_eq!(status, 200);
+    body["data"].clone()
+}
+
+async fn wait_power(server: &TestPveServer, vmid: u32, want: Power) {
+    for _ in 0..100 {
+        if server.power(vmid) == Some(want) {
+            return;
+        }
+        tokio::time::sleep(Duration::from_millis(20)).await;
+    }
+    panic!("guest {vmid} never became {want:?}");
+}
+
+#[tokio::test]
+async fn the_three_guests_report_their_status() {
+    let server = started(Script::default()).await;
+    let (status, body) = get(&server, "/nodes/pve1/qemu/100/status/current").await;
+    assert_eq!(status, 200);
+    let d = &body["data"];
+    assert_eq!(d["name"], "web-01");
+    assert_eq!(d["status"], "running");
+    assert_eq!(d["qmpstatus"], "running");
+    assert!(d["uptime"].as_u64().unwrap() >= 86_412);
+    let (_, body) = get(&server, "/nodes/pve1/qemu/101/status/current").await;
+    assert_eq!(body["data"]["name"], "db-01");
+    assert_eq!(body["data"]["status"], "stopped");
+    assert_eq!(body["data"]["uptime"], 0);
+    let (_, body) = get(&server, "/nodes/pve1/lxc/200/status/current").await;
+    assert_eq!(body["data"]["name"], "dns");
+    assert_eq!(body["data"]["status"], "running");
+    assert_eq!(body["data"]["type"], "lxc");
+}
+
+#[tokio::test]
+async fn a_paused_vm_is_running_with_a_paused_qmp_status() {
+    let server = started(Script::default()).await;
+    server.set_power(VM_RUNNING, Power::Paused);
+    let (_, body) = get(&server, "/nodes/pve1/qemu/100/status/current").await;
+    assert_eq!(body["data"]["status"], "running");
+    assert_eq!(body["data"]["qmpstatus"], "paused");
+}
+
+#[tokio::test]
+async fn an_unknown_guest_is_a_missing_configuration_file() {
+    let server = started(Script::default()).await;
+    let (status, body) = get(&server, "/nodes/pve1/qemu/999/status/current").await;
+    assert_eq!(status, 500);
+    assert_eq!(
+        body["message"],
+        "Configuration file 'nodes/pve1/qemu-server/999.conf' does not exist"
+    );
+    // A container id asked for as a VM.
+    let (status, body) = get(&server, "/nodes/pve1/qemu/200/status/current").await;
+    assert_eq!(status, 500);
+    assert!(body["message"].as_str().unwrap().contains("does not exist"));
+    let (status, _) = get(&server, "/nodes/elsewhere/qemu/100/status/current").await;
+    assert_eq!(status, 500);
+}
+
+#[tokio::test]
+async fn an_unknown_route_is_not_implemented() {
+    let server = started(Script::default()).await;
+    let (status, body) = get(&server, "/nodes/pve1/qemu/100/nothing").await;
+    assert_eq!(status, 501);
+    assert!(body["message"]
+        .as_str()
+        .unwrap()
+        .contains("not implemented"));
+}
+
+#[tokio::test]
+async fn the_token_is_checked_on_every_call() {
+    let server = started(Script::default()).await;
+    let path = "/nodes/pve1/qemu/100/status/current";
+    for header in [
+        None,
+        Some("PVEAPIToken=halo@pve!test=wrong".to_owned()),
+        Some("PVEAPIToken=nobody@pve!test=halo-test-secret".to_owned()),
+        Some("Bearer halo-test-secret".to_owned()),
+        Some("PVEAPIToken=halo@pve!test".to_owned()),
+    ] {
+        let (status, _) = call(&server, "GET", path, header.as_deref(), "").await;
+        assert_eq!(status, 401, "{header:?}");
+    }
+    let (status, _) = call(&server, "GET", "/cluster/resources", None, "").await;
+    assert_eq!(status, 401);
+    let (status, _) = call(&server, "GET", path, Some(&viewer()), "").await;
+    assert_eq!(status, 200);
+}
+
+#[tokio::test]
+async fn a_viewer_cannot_change_power_state() {
+    let server = started(Script::default()).await;
+    let (status, body) = call(
+        &server,
+        "POST",
+        "/nodes/pve1/qemu/101/status/start",
+        Some(&viewer()),
+        "",
+    )
+    .await;
+    assert_eq!(status, 403);
+    assert!(body["message"].as_str().unwrap().contains("VM.PowerMgmt"));
+    assert_eq!(server.power(VM_STOPPED), Some(Power::Stopped));
+    // ...but may open a console.
+    let (status, _) = call(
+        &server,
+        "POST",
+        "/nodes/pve1/qemu/100/vncproxy",
+        Some(&viewer()),
+        "websocket=1",
+    )
+    .await;
+    assert_eq!(status, 200);
+}
+
+#[tokio::test]
+async fn start_returns_a_task_that_finishes_after_the_delay() {
+    let server = started(Script {
+        start_delay: Duration::from_millis(300),
+        ..Script::default()
+    })
+    .await;
+    let (status, body) = post(&server, "/nodes/pve1/qemu/101/status/start", "").await;
+    assert_eq!(status, 200);
+    let upid = body["data"].as_str().unwrap().to_owned();
+    assert!(upid.starts_with("UPID:pve1:"), "{upid}");
+    assert!(upid.contains(":qmstart:101:halo@pve!test:"), "{upid}");
+    let running = task_state(&server, &upid).await;
+    assert_eq!(running["status"], "running");
+    assert!(running.get("exitstatus").is_none());
+    assert_eq!(server.power(VM_STOPPED), Some(Power::Stopped));
+    wait_power(&server, VM_STOPPED, Power::Running).await;
+    let done = task_state(&server, &upid).await;
+    assert_eq!(done["status"], "stopped");
+    assert_eq!(done["exitstatus"], "OK");
+    // The UPID also works percent-encoded, as a client may send it.
+    let encoded = upid
+        .replace(':', "%3A")
+        .replace('@', "%40")
+        .replace('!', "%21");
+    assert_eq!(task_state(&server, &encoded).await["status"], "stopped");
+    let (_, body) = get(&server, "/nodes/pve1/qemu/101/status/current").await;
+    assert_eq!(body["data"]["status"], "running");
+}
+
+#[tokio::test]
+async fn a_container_starts_with_a_vz_task() {
+    let server = started(Script::default()).await;
+    server.set_power(CT_RUNNING, Power::Stopped);
+    let (_, body) = post(&server, "/nodes/pve1/lxc/200/status/start", "").await;
+    let upid = body["data"].as_str().unwrap();
+    assert!(upid.contains(":vzstart:200:"), "{upid}");
+    assert_eq!(server.power(CT_RUNNING), Some(Power::Running));
+}
+
+#[tokio::test]
+async fn power_actions_change_state_and_refuse_the_impossible() {
+    let server = started(Script::default()).await;
+    // Already running / not running are Proxmox errors, not tasks.
+    let (status, body) = post(&server, "/nodes/pve1/qemu/100/status/start", "").await;
+    assert_eq!(
+        (status, body["message"].as_str()),
+        (500, Some("VM 100 already running"))
+    );
+    let (status, body) = post(&server, "/nodes/pve1/qemu/101/status/shutdown", "").await;
+    assert_eq!(
+        (status, body["message"].as_str()),
+        (500, Some("VM 101 not running"))
+    );
+    let (status, _) = post(&server, "/nodes/pve1/qemu/101/status/reboot", "").await;
+    assert_eq!(status, 500);
+
+    let (status, body) = post(&server, "/nodes/pve1/qemu/100/status/shutdown", "").await;
+    assert_eq!(status, 200);
+    assert!(body["data"].as_str().unwrap().contains(":qmshutdown:100:"));
+    assert_eq!(server.power(VM_RUNNING), Some(Power::Stopped));
+
+    server.set_power(VM_RUNNING, Power::Running);
+    let (status, _) = post(&server, "/nodes/pve1/qemu/100/status/stop", "").await;
+    assert_eq!(status, 200);
+    assert_eq!(server.power(VM_RUNNING), Some(Power::Stopped));
+
+    server.set_power(VM_RUNNING, Power::Running);
+    for action in ["reboot", "reset"] {
+        let (status, _) = post(
+            &server,
+            &format!("/nodes/pve1/qemu/100/status/{action}"),
+            "",
+        )
+        .await;
+        assert_eq!(status, 200, "{action}");
+        assert_eq!(server.power(VM_RUNNING), Some(Power::Running));
+    }
+}
+
+#[tokio::test]
+async fn a_container_has_no_reset() {
+    let server = started(Script::default()).await;
+    let (status, body) = post(&server, "/nodes/pve1/lxc/200/status/reset", "").await;
+    assert_eq!(status, 501);
+    assert!(body["message"]
+        .as_str()
+        .unwrap()
+        .contains("not implemented"));
+    assert_eq!(server.power(CT_RUNNING), Some(Power::Running));
+}
+
+#[tokio::test]
+async fn a_template_cannot_be_started() {
+    let server = started(Script::default()).await;
+    let (status, _) = post(&server, "/nodes/pve1/qemu/9000/status/start", "").await;
+    assert_eq!(status, 500);
+    let (status, _) = post(&server, "/nodes/pve1/qemu/9000/vncproxy", "websocket=1").await;
+    assert_eq!(status, 500);
+    assert_eq!(server.power(VM_TEMPLATE), Some(Power::Stopped));
+}
+
+#[tokio::test]
+async fn a_shutdown_the_guest_ignores_never_finishes() {
+    let server = started(Script {
+        ignore_shutdown: true,
+        ..Script::default()
+    })
+    .await;
+    let (status, body) = post(&server, "/nodes/pve1/qemu/100/status/shutdown", "").await;
+    assert_eq!(status, 200);
+    let upid = body["data"].as_str().unwrap();
+    tokio::time::sleep(Duration::from_millis(100)).await;
+    assert_eq!(task_state(&server, upid).await["status"], "running");
+    assert_eq!(server.power(VM_RUNNING), Some(Power::Running));
+    // Stop still works.
+    post(&server, "/nodes/pve1/qemu/100/status/stop", "").await;
+    assert_eq!(server.power(VM_RUNNING), Some(Power::Stopped));
+}
+
+#[tokio::test]
+async fn a_failing_task_leaves_the_guest_alone() {
+    let server = started(Script {
+        task_exit_status: Some("start failed: QEMU exited with code 1".into()),
+        ..Script::default()
+    })
+    .await;
+    let (_, body) = post(&server, "/nodes/pve1/qemu/101/status/start", "").await;
+    let done = task_state(&server, body["data"].as_str().unwrap()).await;
+    assert_eq!(done["status"], "stopped");
+    assert_eq!(done["exitstatus"], "start failed: QEMU exited with code 1");
+    assert_eq!(server.power(VM_STOPPED), Some(Power::Stopped));
+}
+
+#[tokio::test]
+async fn a_scripted_failure_answers_with_its_status() {
+    let server = started(Script {
+        fail: vec![
+            (Step::Status, 503),
+            (Step::Start, 500),
+            (Step::Task, 502),
+            (Step::VncProxy, 500),
+            (Step::Resources, 500),
+            (Step::VncWebSocket, 500),
+        ],
+        ..Script::default()
+    })
+    .await;
+    let (status, body) = get(&server, "/nodes/pve1/qemu/100/status/current").await;
+    assert_eq!((status, body["data"].is_null()), (503, true));
+    let (status, _) = post(&server, "/nodes/pve1/qemu/101/status/start", "").await;
+    assert_eq!(status, 500);
+    assert_eq!(server.power(VM_STOPPED), Some(Power::Stopped));
+    let (status, _) = get(&server, "/nodes/pve1/tasks/UPID:pve1:1:1:1:x:1:u:/status").await;
+    assert_eq!(status, 502);
+    let (status, _) = post(&server, "/nodes/pve1/qemu/100/vncproxy", "websocket=1").await;
+    assert_eq!(status, 500);
+    let (status, _) = get(&server, "/cluster/resources?type=vm").await;
+    assert_eq!(status, 500);
+    // The unscripted steps still work, and the script can change later.
+    let (status, _) = post(&server, "/nodes/pve1/qemu/100/status/stop", "").await;
+    assert_eq!(status, 200);
+    server.update_script(|s| s.fail.clear());
+    let (status, _) = get(&server, "/nodes/pve1/qemu/100/status/current").await;
+    assert_eq!(status, 200);
+}
+
+#[tokio::test]
+async fn resources_list_every_guest_including_the_template() {
+    let server = started(Script::default()).await;
+    let (status, body) = get(&server, "/cluster/resources?type=vm").await;
+    assert_eq!(status, 200);
+    let list = body["data"].as_array().unwrap();
+    assert_eq!(list.len(), 4);
+    assert!(list
+        .iter()
+        .all(|r| r["type"] == "qemu" || r["type"] == "lxc"));
+    let template = list.iter().find(|r| r["vmid"] == 9000).unwrap();
+    assert_eq!(template["template"], 1);
+    assert_eq!(template["name"], "debian-12-template");
+    let ct = list.iter().find(|r| r["vmid"] == 200).unwrap();
+    assert_eq!(
+        (ct["type"].as_str(), ct["node"].as_str()),
+        (Some("lxc"), Some("pve1"))
+    );
+    assert_eq!(ct["template"], 0);
+    let stopped = list.iter().find(|r| r["vmid"] == 101).unwrap();
+    assert_eq!(stopped["status"], "stopped");
+    // Without the filter PVE also lists nodes and storage.
+    let (_, body) = get(&server, "/cluster/resources").await;
+    assert!(body["data"]
+        .as_array()
+        .unwrap()
+        .iter()
+        .any(|r| r["type"] == "node"));
+}
+
+#[tokio::test]
+async fn vncproxy_hands_out_a_ticket_with_the_password() {
+    let server = started(Script::default()).await;
+    let (status, body) = post(&server, "/nodes/pve1/qemu/100/vncproxy", "websocket=1").await;
+    assert_eq!(status, 200);
+    let d = &body["data"];
+    let password = d["password"].as_str().unwrap();
+    assert_eq!(password.len(), 8);
+    assert!(password.chars().all(|c| c.is_ascii_graphic() && c != ':'));
+    let ticket = d["ticket"].as_str().unwrap();
+    assert!(
+        ticket.starts_with(&format!("{password}:PVEVNC:")),
+        "{ticket}"
+    );
+    let port: u16 = d["port"].as_str().unwrap().parse().unwrap();
+    assert!((5900..=5999).contains(&port));
+    assert_eq!(d["user"], TOKEN_ID);
+    assert!(d["cert"]
+        .as_str()
+        .unwrap()
+        .starts_with("-----BEGIN CERTIFICATE-----"));
+    assert!(d["upid"].as_str().unwrap().contains(":vncproxy:100:"));
+    // Two requests, two passwords.
+    let (_, other) = post(&server, "/nodes/pve1/qemu/100/vncproxy", "websocket=1").await;
+    assert_ne!(other["data"]["password"], d["password"]);
+}
+
+#[tokio::test]
+async fn vncproxy_is_as_strict_about_parameters_as_proxmox() {
+    let server = started(Script::default()).await;
+    // A container takes width and height...
+    let (status, _) = post(
+        &server,
+        "/nodes/pve1/lxc/200/vncproxy",
+        "websocket=1&width=800&height=600",
+    )
+    .await;
+    assert_eq!(status, 200);
+    // ...nothing else: not generate-password, not an invented field.
+    for form in ["websocket=1&generate-password=1", "websocket=1&bogus=1"] {
+        let (status, body) = post(&server, "/nodes/pve1/lxc/200/vncproxy", form).await;
+        assert_eq!(status, 400, "{form}");
+        assert_eq!(body["message"], "Parameter verification failed.");
+        assert!(body["errors"].is_object());
+    }
+    // A VM takes no size.
+    let (status, body) = post(
+        &server,
+        "/nodes/pve1/qemu/100/vncproxy",
+        "websocket=1&width=800",
+    )
+    .await;
+    assert_eq!(status, 400);
+    assert!(body["errors"]["width"]
+        .as_str()
+        .unwrap()
+        .contains("additional properties"));
+    // Limits: 16-4096 by 16-2160.
+    for form in [
+        "websocket=1&width=15&height=600",
+        "websocket=1&width=4097&height=600",
+        "websocket=1&width=700&height=2161",
+        "websocket=1&width=wide",
+    ] {
+        let (status, _) = post(&server, "/nodes/pve1/lxc/200/vncproxy", form).await;
+        assert_eq!(status, 400, "{form}");
+    }
+    let (status, _) = post(
+        &server,
+        "/nodes/pve1/lxc/200/vncproxy",
+        "websocket=1&width=4096&height=2160",
+    )
+    .await;
+    assert_eq!(status, 200);
+    // The request log keeps the form fields.
+    let log = server.requests();
+    let first = log.iter().find(|r| r.path.ends_with("vncproxy")).unwrap();
+    assert_eq!(first.param("websocket"), Some("1"));
+    assert_eq!(
+        log.iter()
+            .filter(|r| r.param("width") == Some("800"))
+            .count(),
+        2
+    );
+}
+
+#[tokio::test]
+async fn vncproxy_needs_a_running_guest() {
+    let server = started(Script::default()).await;
+    let (status, body) = post(&server, "/nodes/pve1/qemu/101/vncproxy", "websocket=1").await;
+    assert_eq!(
+        (status, body["message"].as_str()),
+        (500, Some("VM 101 not running"))
+    );
+}
+
+#[tokio::test]
+async fn an_old_server_leaves_out_the_password() {
+    let server = started(Script {
+        omit_password: true,
+        ..Script::default()
+    })
+    .await;
+    let (status, body) = post(&server, "/nodes/pve1/qemu/100/vncproxy", "websocket=1").await;
+    assert_eq!(status, 200);
+    assert!(body["data"].get("password").is_none());
+    assert!(body["data"]["ticket"]
+        .as_str()
+        .unwrap()
+        .starts_with("PVEVNC:"));
+}
+
+// ----- the console -----
+
+type Ws = WebSocketStream<TlsStream<TcpStream>>;
+
+/// `vncproxy`, then the `vncwebsocket` upgrade with those values.
+async fn open_console(
+    server: &TestPveServer,
+    kind: &str,
+    vmid: u32,
+    form: &str,
+) -> (Result<Ws, u16>, String) {
+    let (status, body) = post(server, &format!("/nodes/pve1/{kind}/{vmid}/vncproxy"), form).await;
+    assert_eq!(status, 200, "{body}");
+    let password = body["data"]["password"].as_str().unwrap().to_owned();
+    let (port, ticket) = (
+        body["data"]["port"].as_str().unwrap().to_owned(),
+        body["data"]["ticket"].as_str().unwrap().to_owned(),
+    );
+    let ws = upgrade(
+        server,
+        kind,
+        vmid,
+        &port,
+        &ticket,
+        Some(&owner()),
+        Some("binary"),
+    )
+    .await;
+    (ws, password)
+}
+
+async fn upgrade(
+    server: &TestPveServer,
+    kind: &str,
+    vmid: u32,
+    port: &str,
+    ticket: &str,
+    token: Option<&str>,
+    protocol: Option<&str>,
+) -> Result<Ws, u16> {
+    let query = form_urlencoded::Serializer::new(String::new())
+        .append_pair("port", port)
+        .append_pair("vncticket", ticket)
+        .finish();
+    let url = format!(
+        "wss://127.0.0.1:{}/api2/json/nodes/pve1/{kind}/{vmid}/vncwebsocket?{query}",
+        server.port()
+    );
+    let mut req = url.into_client_request().unwrap();
+    if let Some(token) = token {
+        req.headers_mut()
+            .insert("authorization", token.parse().unwrap());
+    }
+    if let Some(protocol) = protocol {
+        req.headers_mut()
+            .insert("sec-websocket-protocol", protocol.parse().unwrap());
+    }
+    match tokio_tungstenite::client_async(req, tls(server).await).await {
+        Ok((ws, reply)) => {
+            assert_eq!(reply.headers()["sec-websocket-protocol"], "binary");
+            Ok(ws)
+        }
+        Err(tokio_tungstenite::tungstenite::Error::Http(reply)) => Err(reply.status().as_u16()),
+        Err(other) => panic!("{other}"),
+    }
+}
+
+/// A WebSocket read as the RFB byte stream it carries.
+struct Wire {
+    ws: Ws,
+    buf: Vec<u8>,
+}
+
+impl Wire {
+    async fn read(&mut self, n: usize) -> Vec<u8> {
+        while self.buf.len() < n {
+            match tokio::time::timeout(Duration::from_secs(5), self.ws.next())
+                .await
+                .expect("a frame in time")
+            {
+                Some(Ok(Message::Binary(b))) => self.buf.extend_from_slice(&b),
+                other => panic!("expected a binary frame, got {other:?}"),
+            }
+        }
+        self.buf.drain(..n).collect()
+    }
+
+    async fn send(&mut self, bytes: &[u8]) {
+        self.ws
+            .send(Message::Binary(bytes.to_vec().into()))
+            .await
+            .unwrap();
+    }
+
+    /// RFB 3.8 with security type 2 only; returns the `SecurityResult`
+    /// (0 = accepted).
+    async fn sign_in(&mut self, password: &str) -> u32 {
+        assert_eq!(self.read(12).await, b"RFB 003.008\n");
+        self.send(b"RFB 003.008\n").await;
+        assert_eq!(self.read(2).await, [1, 2], "only VNC authentication");
+        self.send(&[2]).await;
+        let challenge: [u8; 16] = self.read(16).await.try_into().unwrap();
+        self.send(&vnc_response(&challenge, password)).await;
+        u32::from_be_bytes(self.read(4).await.try_into().unwrap())
+    }
+
+    /// ClientInit, then ServerInit's size and name.
+    async fn desktop(&mut self) -> (u16, u16, String) {
+        self.send(&[1]).await;
+        let head = self.read(24).await;
+        let name_len = u32::from_be_bytes(head[20..24].try_into().unwrap()) as usize;
+        let name = self.read(name_len).await;
+        (
+            u16::from_be_bytes([head[0], head[1]]),
+            u16::from_be_bytes([head[2], head[3]]),
+            String::from_utf8(name).unwrap(),
+        )
+    }
+
+    async fn ends(&mut self) -> bool {
+        matches!(
+            tokio::time::timeout(Duration::from_secs(5), self.ws.next())
+                .await
+                .expect("the console to end"),
+            None | Some(Ok(Message::Close(_))) | Some(Err(_))
+        )
+    }
+}
+
+#[tokio::test]
+async fn the_console_bridges_to_a_vnc_server_that_wants_the_password() {
+    let server = started(Script::default()).await;
+    let (ws, password) = open_console(&server, "qemu", 100, "websocket=1").await;
+    let mut wire = Wire {
+        ws: ws.unwrap(),
+        buf: Vec::new(),
+    };
+    assert_eq!(wire.sign_in(&password).await, 0);
+    let (w, h, name) = wire.desktop().await;
+    assert_eq!((w, h, name.as_str()), (1024, 768, "web-01"));
+    assert_eq!(server.log().websockets, 1);
+}
+
+#[tokio::test]
+async fn the_wrong_vnc_password_is_refused_inside_the_console() {
+    let server = started(Script::default()).await;
+    let (ws, _) = open_console(&server, "qemu", 100, "websocket=1").await;
+    let mut wire = Wire {
+        ws: ws.unwrap(),
+        buf: Vec::new(),
+    };
+    assert_eq!(wire.sign_in("not-it!!").await, 1);
+}
+
+#[tokio::test]
+async fn a_container_console_opens_at_the_requested_size() {
+    let server = started(Script::default()).await;
+    let (ws, password) =
+        open_console(&server, "lxc", 200, "websocket=1&width=640&height=480").await;
+    let mut wire = Wire {
+        ws: ws.unwrap(),
+        buf: Vec::new(),
+    };
+    assert_eq!(wire.sign_in(&password).await, 0);
+    let (w, h, name) = wire.desktop().await;
+    assert_eq!((w, h, name.as_str()), (640, 480, "dns"));
+}
+
+#[tokio::test]
+async fn the_upgrade_checks_ticket_port_token_and_subprotocol() {
+    let server = started(Script::default()).await;
+    let proxy = |vmid: u32| {
+        let server = &server;
+        async move {
+            let (_, body) = post(
+                server,
+                &format!("/nodes/pve1/qemu/{vmid}/vncproxy"),
+                "websocket=1",
+            )
+            .await;
+            (
+                body["data"]["port"].as_str().unwrap().to_owned(),
+                body["data"]["ticket"].as_str().unwrap().to_owned(),
+            )
+        }
+    };
+    let (port, ticket) = proxy(100).await;
+    let other_port = if port == "5999" { "5900" } else { "5999" };
+    let token = owner();
+    // Wrong token, no token, a wrong ticket, port or guest: 401, and none of
+    // them uses the ticket up.
+    assert_eq!(
+        upgrade(&server, "qemu", 100, &port, &ticket, None, Some("binary"))
+            .await
+            .err(),
+        Some(401)
+    );
+    assert_eq!(
+        upgrade(
+            &server,
+            "qemu",
+            100,
+            &port,
+            &ticket,
+            Some("PVEAPIToken=halo@pve!test=nope"),
+            Some("binary")
+        )
+        .await
+        .err(),
+        Some(401)
+    );
+    assert_eq!(
+        upgrade(
+            &server,
+            "qemu",
+            100,
+            &port,
+            "made:PVEVNC:up",
+            Some(&token),
+            Some("binary")
+        )
+        .await
+        .err(),
+        Some(401)
+    );
+    assert_eq!(
+        upgrade(
+            &server,
+            "qemu",
+            100,
+            other_port,
+            &ticket,
+            Some(&token),
+            Some("binary")
+        )
+        .await
+        .err(),
+        Some(401)
+    );
+    assert_eq!(
+        upgrade(
+            &server,
+            "qemu",
+            101,
+            &port,
+            &ticket,
+            Some(&token),
+            Some("binary")
+        )
+        .await
+        .err(),
+        Some(401)
+    );
+    // Out-of-range port or a ticket over 512 characters: 400.
+    assert_eq!(
+        upgrade(
+            &server,
+            "qemu",
+            100,
+            "80",
+            &ticket,
+            Some(&token),
+            Some("binary")
+        )
+        .await
+        .err(),
+        Some(400)
+    );
+    assert_eq!(
+        upgrade(
+            &server,
+            "qemu",
+            100,
+            &port,
+            &"x".repeat(513),
+            Some(&token),
+            Some("binary")
+        )
+        .await
+        .err(),
+        Some(400)
+    );
+    // The subprotocol is required.
+    assert_eq!(
+        upgrade(&server, "qemu", 100, &port, &ticket, Some(&token), None)
+            .await
+            .err(),
+        Some(400)
+    );
+    // The ticket still works, once.
+    assert!(upgrade(
+        &server,
+        "qemu",
+        100,
+        &port,
+        &ticket,
+        Some(&token),
+        Some("binary")
+    )
+    .await
+    .is_ok());
+    assert_eq!(
+        upgrade(
+            &server,
+            "qemu",
+            100,
+            &port,
+            &ticket,
+            Some(&token),
+            Some("binary")
+        )
+        .await
+        .err(),
+        Some(401)
+    );
+    assert_eq!(server.log().websockets, 1);
+}
+
+#[tokio::test]
+async fn a_scripted_upgrade_failure_is_returned() {
+    let server = started(Script {
+        fail: vec![(Step::VncWebSocket, 500)],
+        ..Script::default()
+    })
+    .await;
+    let (ws, _) = open_console(&server, "qemu", 100, "websocket=1").await;
+    assert_eq!(ws.err(), Some(500));
+}
+
+#[tokio::test]
+async fn a_ping_gets_a_pong_and_a_close_ends_the_console() {
+    let server = started(Script::default()).await;
+    let (ws, _) = open_console(&server, "qemu", 100, "websocket=1").await;
+    let mut ws = ws.unwrap();
+    ws.send(Message::Ping(Bytes::from_static(b"hi")))
+        .await
+        .unwrap();
+    // The first frames are the RFB banner and the pong, in either order.
+    let mut pong = false;
+    while !pong {
+        match tokio::time::timeout(Duration::from_secs(5), ws.next())
+            .await
+            .unwrap()
+        {
+            Some(Ok(Message::Pong(p))) => {
+                assert_eq!(&p[..], b"hi");
+                pong = true;
+            }
+            Some(Ok(Message::Binary(_))) => {}
+            other => panic!("{other:?}"),
+        }
+    }
+    ws.close(None).await.unwrap();
+}
+
+#[tokio::test]
+async fn shutting_the_guest_down_cuts_its_console() {
+    let server = started(Script::default()).await;
+    let (ws, password) = open_console(&server, "qemu", 100, "websocket=1").await;
+    let mut wire = Wire {
+        ws: ws.unwrap(),
+        buf: Vec::new(),
+    };
+    assert_eq!(wire.sign_in(&password).await, 0);
+    post(&server, "/nodes/pve1/qemu/100/status/shutdown", "").await;
+    assert!(wire.ends().await);
+    // A console on another guest is untouched.
+    let (ws, password) =
+        open_console(&server, "lxc", 200, "websocket=1&width=320&height=200").await;
+    let mut other = Wire {
+        ws: ws.unwrap(),
+        buf: Vec::new(),
+    };
+    assert_eq!(other.sign_in(&password).await, 0);
+}
+
+#[tokio::test]
+async fn a_reboot_cuts_the_console_only_when_scripted() {
+    let server = started(Script::default()).await;
+    let (ws, password) =
+        open_console(&server, "lxc", 200, "websocket=1&width=320&height=200").await;
+    let mut wire = Wire {
+        ws: ws.unwrap(),
+        buf: Vec::new(),
+    };
+    assert_eq!(wire.sign_in(&password).await, 0);
+    post(&server, "/nodes/pve1/lxc/200/status/reboot", "").await;
+    tokio::time::sleep(Duration::from_millis(100)).await;
+    // Still there: the VNC side answers.
+    assert_eq!(wire.desktop().await.2, "dns");
+
+    server.update_script(|s| s.drop_ws_on_reboot = true);
+    let (ws, password) =
+        open_console(&server, "lxc", 200, "websocket=1&width=320&height=200").await;
+    let mut wire = Wire {
+        ws: ws.unwrap(),
+        buf: Vec::new(),
+    };
+    assert_eq!(wire.sign_in(&password).await, 0);
+    post(&server, "/nodes/pve1/lxc/200/status/reboot", "").await;
+    assert!(wire.ends().await);
+    assert_eq!(server.power(CT_RUNNING), Some(Power::Running));
+    // A new console works straight away.
+    let (ws, _) = open_console(&server, "lxc", 200, "websocket=1&width=320&height=200").await;
+    assert!(ws.is_ok());
+}
+
+#[tokio::test]
+async fn drop_connections_cuts_consoles() {
+    let server = started(Script::default()).await;
+    let (ws, password) = open_console(&server, "qemu", 100, "websocket=1").await;
+    let mut wire = Wire {
+        ws: ws.unwrap(),
+        buf: Vec::new(),
+    };
+    assert_eq!(wire.sign_in(&password).await, 0);
+    server.drop_connections();
+    assert!(wire.ends().await);
+}
+
+// ----- certificate, log -----
+
+#[tokio::test]
+async fn rotating_the_certificate_changes_it_for_new_connections() {
+    let server = started(Script::default()).await;
+    let before = (server.certificate(), server.certificate_fingerprint());
+    assert_eq!(before.1.len(), 32 * 3 - 1);
+    let old = connector(before.0.clone());
+    server.rotate_cert();
+    assert_ne!(server.certificate(), before.0);
+    assert_ne!(server.certificate_fingerprint(), before.1);
+    // The server now presents the new one: the old one no longer verifies.
+    let tcp = TcpStream::connect(("127.0.0.1", server.port()))
+        .await
+        .unwrap();
+    assert!(old
+        .connect(ServerName::try_from("localhost").unwrap(), tcp)
+        .await
+        .is_err());
+    assert_eq!(
+        get(&server, "/nodes/pve1/qemu/100/status/current").await.0,
+        200
+    );
+}
+
+#[tokio::test]
+async fn the_log_records_requests_and_keeps_secrets_out() {
+    let server = started(Script::default()).await;
+    get(&server, "/nodes/pve1/qemu/100/status/current").await;
+    call(
+        &server,
+        "GET",
+        "/nodes/pve1/qemu/100/status/current",
+        Some("PVEAPIToken=halo@pve!test=wrong-secret"),
+        "",
+    )
+    .await;
+    call(
+        &server,
+        "GET",
+        "/nodes/pve1/qemu/100/status/current",
+        None,
+        "",
+    )
+    .await;
+    let (_, body) = post(&server, "/nodes/pve1/qemu/100/vncproxy", "websocket=1").await;
+    let (port, ticket) = (
+        body["data"]["port"].as_str().unwrap().to_owned(),
+        body["data"]["ticket"].as_str().unwrap().to_owned(),
+    );
+    let password = body["data"]["password"].as_str().unwrap().to_owned();
+    assert!(upgrade(
+        &server,
+        "qemu",
+        100,
+        &port,
+        &ticket,
+        Some(&owner()),
+        Some("binary")
+    )
+    .await
+    .is_ok());
+
+    let log = server.log();
+    assert!(log.connections >= 5);
+    let r = &log.requests;
+    assert_eq!(
+        (
+            r[0].method.as_str(),
+            r[0].path.as_str(),
+            r[0].status,
+            r[0].token_id.as_deref()
+        ),
+        (
+            "GET",
+            "/nodes/pve1/qemu/100/status/current",
+            200,
+            Some(TOKEN_ID)
+        )
+    );
+    assert_eq!(
+        (r[1].status, r[1].token_id.as_deref()),
+        (401, Some(TOKEN_ID))
+    );
+    assert_eq!((r[2].status, r[2].token_id.clone()), (401, None));
+    assert_eq!(r[4].path, "/nodes/pve1/qemu/100/vncwebsocket");
+    assert_eq!(
+        (r[4].status, r[4].param("port")),
+        (101, Some(port.as_str()))
+    );
+    let report = log.report();
+    assert!(
+        report.contains("GET /nodes/pve1/qemu/100/status/current 200 halo@pve!test\n"),
+        "{report}"
+    );
+    assert!(
+        report.contains("POST /nodes/pve1/qemu/100/vncproxy 200 halo@pve!test websocket=1\n"),
+        "{report}"
+    );
+    assert!(
+        report.contains("GET /nodes/pve1/qemu/100/status/current 401 -\n"),
+        "{report}"
+    );
+    assert!(report.ends_with("websockets 1\n"), "{report}");
+    for secret in [TOKEN_SECRET, "wrong-secret", &ticket, &password] {
+        assert!(!report.contains(secret) && !format!("{log:?}").contains(secret));
+    }
+}
````

- [ ] **Step 2: Run this task's tests.**

```bash
cargo test -p halo-proxmox-testserver --locked
```

Expected: 30 tests pass.

- [ ] **Step 3: Gate.** Run the per-task gate (Global Constraints). Expected: 608 tests pass, none fail.

- [ ] **Step 4: Commit.** Stage every file in **Files** (and `Cargo.lock` if it changed), then commit with this message, ending with your session's attribution line:

```text
test(proxmox): add a Proxmox VE test server and test-pved

A test-only crate, halo-proxmox-testserver, that plays Proxmox VE's side of
the wire: HTTPS with a self-signed ring certificate (rotate_cert for the
"changed" case), API-token checks (owner and a power-less viewer), and the
calls Halo makes under /api2/json: guest status, power actions with UPID
tasks, task status, vncproxy, cluster/resources (with a template to skip) and
the vncwebsocket upgrade. The upgrade checks ticket, port, token and the
binary subprotocol, then bridges to an in-process VNC server that requires
the generated password (security type 2).

A Script sets the hooks (scripted failures per step, start and power delays,
ignored shutdown, console cut on reboot, no password, failing tasks) and a
request log records what clients did without secrets. test-pved serves it on
127.0.0.1:8007 with the log on the next port and certificate rotation on the
one after. It does not depend on halo-proto-proxmox.
```


---

### Task 6: `proto-proxmox` — TLS, the API client and the console

**Files:**
- Create: `crates/proto-proxmox/examples/capture.rs`, `crates/proto-proxmox/src/api.rs`, `crates/proto-proxmox/src/capture.rs`, `crates/proto-proxmox/src/tls.rs`, `crates/proto-proxmox/tests/api.rs`, `crates/proto-proxmox/tests/capture.rs`, `crates/proto-proxmox/tests/fixtures.rs`, `crates/proto-proxmox/tests/fixtures/.gitkeep`
- Modify: `Cargo.lock`, `crates/proto-proxmox/Cargo.toml`, `crates/proto-proxmox/src/lib.rs`, `crates/proto-proxmox/src/ws.rs`

**Interfaces:**
- **Consumes:** `halo_tls::connect` (Task 1), `halo_proto_vnc::connect_stream` (Task 2), the Task 4 model and `WsStream`; the Task 5 server in tests.
- **Produces:**
  - `tls::open(host, port, timeout, expect: Option<&str>) -> Result<(TlsStream, CertInfo), ProxmoxError>` (a wrong `expect` → `CertChanged`), `tls::open_presented(…)` (also returns `Presented`), `tls::check_system_trust(&Presented, host)` (3 s limit).
  - `Api::new(host, port, token, accepted_sha256)`, `.with_timeout(d)` (default 15 s), `.with_poll_interval(d)` (default 1 s); `guest_status`, `power` (returns the UPID; Reset on a container is refused without a request), `task_status`, `wait_task(node, upid, limit)` (`Err(Timeout)` at the limit), `vncproxy(&GuestRef, size)` (the size is sent only for a container, clamped to 16–4096 × 16–2160), `list_guests`.
  - `ws::connect_console(&Api, &GuestRef, &VncProxy) -> WsStream<TlsStream>`.
  - Feature `capture`: `Api::get_raw`, `Api::post_raw`, `capture::redact(body, token_id)`; example `capture`.

Spec §5.1–§5.3. Every call opens a fresh TLS connection that must present the accepted fingerprint, so a certificate swapped mid-connect sends nothing. A `capture` feature, as on `proto-rdp`, adds raw requests, a `redact` function and the `capture` example. The example records real Proxmox replies as fixtures; it runs in Task 11, with the user present.

- [ ] **Step 1: Apply the change.** Save this diff to `task-6.diff` and run `git apply task-6.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 4924eef..d1809ed 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1549,9 +1549,19 @@ dependencies = [
 name = "halo-proto-proxmox"
 version = "0.1.0"
 dependencies = [
+ "form_urlencoded",
  "futures-util",
+ "halo-framebuffer",
+ "halo-proto-vnc",
+ "halo-proxmox-testserver",
+ "halo-tls",
+ "halo-vnc-testserver",
+ "http-body-util",
+ "hyper",
+ "hyper-util",
  "serde",
  "serde_json",
+ "socket2",
  "thiserror 2.0.21",
  "tokio",
  "tokio-tungstenite",
diff --git a/crates/proto-proxmox/Cargo.toml b/crates/proto-proxmox/Cargo.toml
index b2d1d8b..486d282 100644
--- a/crates/proto-proxmox/Cargo.toml
+++ b/crates/proto-proxmox/Cargo.toml
@@ -5,6 +5,10 @@ edition.workspace = true
 rust-version.workspace = true
 publish.workspace = true
 
+[features]
+# Raw API access and redaction for recording fixtures (see the `capture` example). Never in the app.
+capture = []
+
 [dependencies]
 tokio.workspace = true
 serde.workspace = true
@@ -14,3 +18,19 @@ zeroize = { workspace = true, features = ["serde"] }
 # No TLS features: the TLS connection is ours (halo-tls, ring only).
 tokio-tungstenite = { version = "0.29", default-features = false, features = ["handshake"] }
 futures-util = { version = "0.3", default-features = false, features = ["sink"] }
+halo-tls.workspace = true
+socket2.workspace = true
+hyper = { version = "1", features = ["client", "http1"] }
+hyper-util = { version = "0.1", features = ["tokio"] }
+http-body-util = "0.1"
+form_urlencoded = "1"
+
+[dev-dependencies]
+halo-proxmox-testserver.workspace = true
+halo-proto-vnc.workspace = true
+halo-framebuffer.workspace = true
+halo-vnc-testserver.workspace = true
+
+[[example]]
+name = "capture"
+required-features = ["capture"]
diff --git a/crates/proto-proxmox/examples/capture.rs b/crates/proto-proxmox/examples/capture.rs
new file mode 100644
index 0000000..522e905
--- /dev/null
+++ b/crates/proto-proxmox/examples/capture.rs
@@ -0,0 +1,188 @@
+//! Records what a real Proxmox VE server says, for the fixtures the parsers
+//! are tested against. Reads `~/.config/halo-spikes/.env`:
+//!
+//! ```text
+//! PROXMOX_HOST=pve.home.arpa
+//! PROXMOX_PORT=8006            (optional)
+//! PROXMOX_TOKEN_ID=halo@pve!spike
+//! PROXMOX_TOKEN_SECRET=...
+//! PROXMOX_NODE=pve1
+//! PROXMOX_VMID=100
+//! PROXMOX_KIND=qemu            (qemu or lxc)
+//! ```
+//!
+//! It asks for the guest's status and the guest list, opens the console,
+//! signs in to VNC and reads up to ServerInit. Proxmox's replies are saved
+//! as they came, with every ticket, password, certificate, task id and
+//! token id replaced, to `tests/fixtures/`. Nothing
+//! secret is printed. The server's certificate is accepted as it is (this is a
+//! spike tool); its fingerprint is printed so you can compare it.
+//!
+//! Run: `cargo run -p halo-proto-proxmox --features capture --example capture`
+
+use std::collections::HashMap;
+use std::path::PathBuf;
+use std::time::Duration;
+
+use halo_proto_proxmox::capture::redact;
+use halo_proto_proxmox::model::{
+    parse_resources, parse_status, parse_vncproxy, GuestRef, GuestState, Kind,
+};
+use halo_proto_proxmox::ws::connect_console;
+use halo_proto_proxmox::{tls, Api, ApiToken};
+use serde_json::json;
+
+fn main() -> Result<(), String> {
+    tokio::runtime::Builder::new_current_thread()
+        .enable_all()
+        .build()
+        .map_err(|e| e.to_string())?
+        .block_on(run())
+}
+
+/// `KEY=value` lines; `#` comments, blank lines and surrounding quotes are skipped.
+fn read_env() -> Result<HashMap<String, String>, String> {
+    let home = std::env::var("HOME").map_err(|_| "HOME is not set".to_string())?;
+    let path = PathBuf::from(home).join(".config/halo-spikes/.env");
+    let text = std::fs::read_to_string(&path)
+        .map_err(|e| format!("can't read {}: {e}", path.display()))?;
+    Ok(text
+        .lines()
+        .map(str::trim)
+        .filter(|l| !l.is_empty() && !l.starts_with('#'))
+        .filter_map(|l| l.split_once('='))
+        .map(|(k, v)| {
+            let v = v.trim().trim_matches(['"', '\'']);
+            (k.trim().to_owned(), v.to_owned())
+        })
+        .collect())
+}
+
+fn state_name(state: &GuestState) -> String {
+    match state {
+        GuestState::Running => "running".into(),
+        GuestState::Stopped => "stopped".into(),
+        GuestState::Paused => "paused".into(),
+        GuestState::Other(s) => s.clone(),
+    }
+}
+
+async fn run() -> Result<(), String> {
+    let env = read_env()?;
+    let get = |key: &str| {
+        env.get(key)
+            .cloned()
+            .ok_or_else(|| format!("{key} is missing from the .env file"))
+    };
+    let host = get("PROXMOX_HOST")?;
+    let port: u16 = match env.get("PROXMOX_PORT") {
+        Some(p) => p.parse().map_err(|_| "PROXMOX_PORT isn't a port")?,
+        None => 8006,
+    };
+    let token = ApiToken::new(get("PROXMOX_TOKEN_ID")?, get("PROXMOX_TOKEN_SECRET")?);
+    let guest = GuestRef {
+        node: get("PROXMOX_NODE")?,
+        vmid: get("PROXMOX_VMID")?
+            .parse()
+            .map_err(|_| "PROXMOX_VMID isn't a number")?,
+        kind: match get("PROXMOX_KIND")?.as_str() {
+            "qemu" => Kind::Qemu,
+            "lxc" => Kind::Lxc,
+            _ => return Err("PROXMOX_KIND must be qemu or lxc".into()),
+        },
+    };
+    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
+    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
+    let token_id = token.id.clone();
+    let write = |name: &str, value: serde_json::Value| -> Result<(), String> {
+        let text = serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?;
+        std::fs::write(out.join(name), text + "\n").map_err(|e| e.to_string())
+    };
+    // A raw reply, redacted, structure untouched.
+    let save = |name: &str, body: &[u8]| -> Result<(), String> {
+        let text = redact(body, &token_id).ok_or(format!("{name}: the reply isn't JSON"))?;
+        std::fs::write(out.join(name), text).map_err(|e| e.to_string())
+    };
+    let timeout = Duration::from_secs(15);
+
+    let (_tls, cert) = tls::open(&host, port, timeout, None)
+        .await
+        .map_err(|e| format!("TLS: {e}"))?;
+    println!("certificate sha256 {}", cert.sha256);
+    println!("certificate subject {}", cert.subject);
+    println!("name matches the host: {}", cert.name_matches);
+    let api = Api::new(host, port, token.clone(), cert.sha256.clone());
+
+    let node = &guest.node;
+    let seg = guest.kind.path_segment();
+    let vmid = guest.vmid;
+    let status_raw = api
+        .get_raw(&format!("/nodes/{node}/{seg}/{vmid}/status/current"))
+        .await
+        .map_err(|e| format!("status: {e}"))?;
+    let status = parse_status(&status_raw).map_err(|e| format!("status: {e}"))?;
+    println!(
+        "status: {} ({}), up {} s",
+        state_name(&status.state),
+        status.name.as_deref().unwrap_or("unnamed"),
+        status.uptime_secs
+    );
+    save("status.json", &status_raw)?;
+
+    let guests_raw = api
+        .get_raw("/cluster/resources?type=vm")
+        .await
+        .map_err(|e| format!("list: {e}"))?;
+    let list = parse_resources(&guests_raw).map_err(|e| format!("list: {e}"))?;
+    println!("{} guests listed", list.len());
+    save("guests.json", &guests_raw)?;
+
+    // A container's console takes a size; a VM's request must not carry one.
+    let form = match guest.kind {
+        Kind::Lxc => "websocket=1&width=1024&height=768",
+        Kind::Qemu => "websocket=1",
+    };
+    let proxy_raw = api
+        .post_raw(&format!("/nodes/{node}/{seg}/{vmid}/vncproxy"), form)
+        .await
+        .map_err(|e| format!("vncproxy: {e}"))?;
+    let proxy = parse_vncproxy(&proxy_raw).map_err(|e| format!("vncproxy: {e}"))?;
+    println!(
+        "vncproxy: port {}, ticket {} chars, password {} chars",
+        proxy.port,
+        proxy.ticket.len(),
+        proxy.password.len()
+    );
+    save("vncproxy.json", &proxy_raw)?;
+
+    let ws = connect_console(&api, &guest, &proxy)
+        .await
+        .map_err(|e| format!("console: {e}"))?;
+    let hs = halo_proto_vnc::connect_stream(ws, timeout)
+        .await
+        .map_err(|e| format!("VNC greeting: {e}"))?;
+    // The client agrees RFB 3.8 with any server that offers 3.8 or later.
+    println!("RFB version: 3.8 agreed");
+    println!("security types offered: {:?}", hs.offered());
+    let offered = hs.offered().to_vec();
+    let authed = hs
+        .auth_vnc(&proxy.password)
+        .await
+        .map_err(|e| format!("VNC sign-in: {e}"))?;
+    println!(
+        "desktop: {}x{}, name {:?}",
+        authed.width, authed.height, authed.name
+    );
+    write(
+        "vnc.json",
+        json!({
+            "rfb_version": "3.8",
+            "security_types": offered,
+            "width": authed.width,
+            "height": authed.height,
+            "has_name": !authed.name.is_empty(),
+        }),
+    )?;
+    println!("wrote {}", out.display());
+    Ok(())
+}
diff --git a/crates/proto-proxmox/src/api.rs b/crates/proto-proxmox/src/api.rs
new file mode 100644
index 0000000..f268a8a
--- /dev/null
+++ b/crates/proto-proxmox/src/api.rs
@@ -0,0 +1,333 @@
+//! The Proxmox VE API calls Halo makes: one HTTP/1.1 request per fresh TLS
+//! connection, each one checked against the certificate accepted earlier.
+
+use std::fmt;
+use std::time::Duration;
+
+use http_body_util::{BodyExt, Full, Limited};
+use hyper::body::Bytes;
+use hyper::header::{HeaderValue, ACCEPT, AUTHORIZATION, CONNECTION, CONTENT_TYPE, HOST};
+use hyper::{Method, Request};
+use hyper_util::rt::TokioIo;
+use tokio::time::Instant;
+
+use crate::model::{
+    parse_resources, parse_status, parse_task, parse_upid, parse_vncproxy, GuestRef, GuestStatus,
+    GuestSummary, Kind, PowerAction, TaskState, VncProxy,
+};
+use crate::tls::{self, TlsStream};
+use crate::{ApiToken, ProxmoxError};
+
+/// The largest reply body read (Proxmox's replies are small; this only stops
+/// a broken or hostile server filling memory).
+pub const MAX_BODY: usize = 4 * 1024 * 1024;
+
+/// Bounds for a container console's size (Proxmox's schema allows these).
+const WIDTH: (u32, u32) = (16, 4096);
+const HEIGHT: (u32, u32) = (16, 2160);
+
+/// How long each API call (connect, send and read) may take by default.
+const CALL_TIMEOUT: Duration = Duration::from_secs(15);
+
+/// How often a task is asked whether it has finished.
+const POLL: Duration = Duration::from_secs(1);
+
+/// A Proxmox node's API, reached with one API token. Cheap to clone; holds no
+/// connection.
+#[derive(Clone)]
+pub struct Api {
+    host: String,
+    port: u16,
+    token: ApiToken,
+    /// The certificate fingerprint the user accepted; every connection must present it.
+    accepted_sha256: String,
+    timeout: Duration,
+    poll: Duration,
+}
+
+impl fmt::Debug for Api {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.debug_struct("Api")
+            .field("host", &self.host)
+            .field("port", &self.port)
+            .field("token", &self.token)
+            .field("accepted_sha256", &self.accepted_sha256)
+            .finish()
+    }
+}
+
+impl Api {
+    pub fn new(
+        host: impl Into<String>,
+        port: u16,
+        token: ApiToken,
+        accepted_sha256: String,
+    ) -> Self {
+        Self {
+            host: host.into(),
+            port,
+            token,
+            accepted_sha256,
+            timeout: CALL_TIMEOUT,
+            poll: POLL,
+        }
+    }
+
+    /// Limits each call (and the console's upgrade) to `timeout`.
+    pub fn with_timeout(mut self, timeout: Duration) -> Self {
+        self.timeout = timeout;
+        self
+    }
+
+    /// How often [`wait_task`](Self::wait_task) asks; one second unless a test says otherwise.
+    pub fn with_poll_interval(mut self, poll: Duration) -> Self {
+        self.poll = poll;
+        self
+    }
+
+    pub(crate) fn host(&self) -> &str {
+        &self.host
+    }
+
+    pub(crate) fn port(&self) -> u16 {
+        self.port
+    }
+
+    pub(crate) fn token(&self) -> &ApiToken {
+        &self.token
+    }
+
+    pub(crate) fn timeout(&self) -> Duration {
+        self.timeout
+    }
+
+    /// A fresh TLS connection that must present the accepted certificate.
+    pub(crate) async fn connect(&self) -> Result<TlsStream, ProxmoxError> {
+        let (tls, _) = tls::open(
+            &self.host,
+            self.port,
+            self.timeout,
+            Some(&self.accepted_sha256),
+        )
+        .await?;
+        Ok(tls)
+    }
+
+    /// The `Host` header value: the name, with brackets round an IPv6 address.
+    fn host_header(&self) -> String {
+        if self.host.contains(':') && !self.host.starts_with('[') {
+            format!("[{}]:{}", self.host, self.port)
+        } else {
+            format!("{}:{}", self.host, self.port)
+        }
+    }
+
+    /// Sends one request on a new connection and returns the body of a 2xx
+    /// reply; any other status becomes the matching [`ProxmoxError`].
+    async fn call(
+        &self,
+        method: Method,
+        path: &str,
+        form: Option<String>,
+    ) -> Result<Vec<u8>, ProxmoxError> {
+        let deadline = Instant::now() + self.timeout;
+        tokio::time::timeout_at(deadline, self.call_once(method, path, form))
+            .await
+            .map_err(|_| ProxmoxError::Timeout)?
+    }
+
+    async fn call_once(
+        &self,
+        method: Method,
+        path: &str,
+        form: Option<String>,
+    ) -> Result<Vec<u8>, ProxmoxError> {
+        let tls = self.connect().await?;
+        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
+            .await
+            .map_err(protocol)?;
+        // Ends with the exchange: the request below says `Connection: close`.
+        tokio::spawn(conn);
+
+        let mut auth = HeaderValue::from_str(self.token.header_value().as_str())
+            .map_err(|_| ProxmoxError::Protocol("the API token isn't valid in a header".into()))?;
+        auth.set_sensitive(true);
+        let mut request = Request::builder()
+            .method(method)
+            .uri(format!("/api2/json{path}"))
+            .header(HOST, self.host_header())
+            .header(AUTHORIZATION, auth)
+            .header(ACCEPT, "application/json")
+            .header(CONNECTION, "close");
+        if form.is_some() {
+            request = request.header(CONTENT_TYPE, "application/x-www-form-urlencoded");
+        }
+        let body = Full::new(Bytes::from(form.unwrap_or_default()));
+        let request = request
+            .body(body)
+            .map_err(|_| ProxmoxError::Protocol("bad request".into()))?;
+
+        let reply = sender.send_request(request).await.map_err(protocol)?;
+        let status = reply.status();
+        let body = Limited::new(reply.into_body(), MAX_BODY)
+            .collect()
+            .await
+            .map_err(|_| ProxmoxError::Protocol("the reply was too large or cut short".into()))?
+            .to_bytes();
+        if status.is_success() {
+            Ok(body.to_vec())
+        } else {
+            Err(ProxmoxError::from_http(status.as_u16(), &body))
+        }
+    }
+
+    /// The raw body of `GET /api2/json{path}`, for recording fixtures.
+    #[cfg(feature = "capture")]
+    pub async fn get_raw(&self, path: &str) -> Result<Vec<u8>, ProxmoxError> {
+        self.call(Method::GET, path, None).await
+    }
+
+    /// The raw body of `POST /api2/json{path}` with a form body, for recording fixtures.
+    #[cfg(feature = "capture")]
+    pub async fn post_raw(&self, path: &str, form: &str) -> Result<Vec<u8>, ProxmoxError> {
+        self.call(Method::POST, path, Some(form.to_owned())).await
+    }
+
+    /// `GET /nodes/{node}/{type}/{vmid}/status/current`.
+    pub async fn guest_status(&self, guest: &GuestRef) -> Result<GuestStatus, ProxmoxError> {
+        let path = format!("{}/status/current", guest_path(guest));
+        parse_status(&self.call(Method::GET, &path, None).await?)
+    }
+
+    /// `POST …/status/{action}`; returns the task's UPID. Refuses an action the
+    /// guest's kind doesn't have (reset on a container) without calling.
+    pub async fn power(
+        &self,
+        guest: &GuestRef,
+        action: PowerAction,
+    ) -> Result<String, ProxmoxError> {
+        if !action.allowed_for(guest.kind) {
+            return Err(ProxmoxError::Protocol(
+                "that power action isn't available for this guest".into(),
+            ));
+        }
+        let path = format!("{}/status/{}", guest_path(guest), action.path());
+        parse_upid(&self.call(Method::POST, &path, Some(String::new())).await?)
+    }
+
+    /// `GET /nodes/{node}/tasks/{upid}/status`.
+    pub async fn task_status(&self, node: &str, upid: &str) -> Result<TaskState, ProxmoxError> {
+        let path = format!("/nodes/{}/tasks/{}/status", encode(node), encode(upid));
+        parse_task(&self.call(Method::GET, &path, None).await?)
+    }
+
+    /// Asks about the task every second (see [`with_poll_interval`](Self::with_poll_interval))
+    /// until it has stopped; `Timeout` once `limit` has passed. A task that
+    /// failed is an `Ok(Stopped { ok: false, .. })`, not an error.
+    pub async fn wait_task(
+        &self,
+        node: &str,
+        upid: &str,
+        limit: Duration,
+    ) -> Result<TaskState, ProxmoxError> {
+        let deadline = Instant::now() + limit;
+        loop {
+            let state = tokio::time::timeout_at(deadline, self.task_status(node, upid))
+                .await
+                .map_err(|_| ProxmoxError::Timeout)??;
+            if matches!(state, TaskState::Stopped { .. }) {
+                return Ok(state);
+            }
+            if Instant::now() + self.poll >= deadline {
+                return Err(ProxmoxError::Timeout);
+            }
+            tokio::time::sleep(self.poll).await;
+        }
+    }
+
+    /// `POST …/vncproxy` with `websocket=1`: a console ticket and password.
+    /// `size` is the console's pixel size for a container (clamped to what
+    /// Proxmox accepts); it is not sent for a VM, whose schema rejects it.
+    pub async fn vncproxy(
+        &self,
+        guest: &GuestRef,
+        size: Option<(u32, u32)>,
+    ) -> Result<VncProxy, ProxmoxError> {
+        let mut form = form_urlencoded::Serializer::new(String::new());
+        form.append_pair("websocket", "1");
+        if let (Kind::Lxc, Some((width, height))) = (guest.kind, size) {
+            form.append_pair("width", &width.clamp(WIDTH.0, WIDTH.1).to_string());
+            form.append_pair("height", &height.clamp(HEIGHT.0, HEIGHT.1).to_string());
+        }
+        let path = format!("{}/vncproxy", guest_path(guest));
+        parse_vncproxy(&self.call(Method::POST, &path, Some(form.finish())).await?)
+    }
+
+    /// `GET /cluster/resources?type=vm`: the VMs and containers, templates left out.
+    pub async fn list_guests(&self) -> Result<Vec<GuestSummary>, ProxmoxError> {
+        parse_resources(
+            &self
+                .call(Method::GET, "/cluster/resources?type=vm", None)
+                .await?,
+        )
+    }
+}
+
+/// `/nodes/{node}/{type}/{vmid}`.
+fn guest_path(guest: &GuestRef) -> String {
+    format!(
+        "/nodes/{}/{}/{}",
+        encode(&guest.node),
+        guest.kind.path_segment(),
+        guest.vmid
+    )
+}
+
+/// One path segment, percent-encoded.
+fn encode(segment: &str) -> String {
+    form_urlencoded::byte_serialize(segment.as_bytes()).collect()
+}
+
+/// A failed HTTP exchange; the cause is the connection, not Proxmox's answer.
+fn protocol(e: hyper::Error) -> ProxmoxError {
+    if e.is_incomplete_message() || e.is_closed() || e.is_canceled() {
+        ProxmoxError::Lost
+    } else {
+        ProxmoxError::Protocol("unexpected HTTP reply".into())
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn a_path_segment_is_percent_encoded() {
+        assert_eq!(encode("pve1"), "pve1");
+        assert_eq!(
+            encode("UPID:pve1:00:5F:6A:qmstart:100:halo@pve!test:"),
+            "UPID%3Apve1%3A00%3A5F%3A6A%3Aqmstart%3A100%3Ahalo%40pve%21test%3A"
+        );
+    }
+
+    #[test]
+    fn the_host_header_brackets_an_ipv6_address() {
+        let api = |host: &str| Api::new(host, 8006, ApiToken::new("a", "b"), String::new());
+        assert_eq!(api("pve.home.arpa").host_header(), "pve.home.arpa:8006");
+        assert_eq!(api("fe80::1").host_header(), "[fe80::1]:8006");
+        assert_eq!(api("[fe80::1]").host_header(), "[fe80::1]:8006");
+    }
+
+    #[test]
+    fn debug_shows_no_secret() {
+        let api = Api::new(
+            "pve",
+            8006,
+            ApiToken::new("halo@pve!t", "s3cret"),
+            "AB".into(),
+        );
+        let text = format!("{api:?}");
+        assert!(!text.contains("s3cret"), "{text}");
+        assert!(text.contains("halo@pve!t"));
+    }
+}
diff --git a/crates/proto-proxmox/src/capture.rs b/crates/proto-proxmox/src/capture.rs
new file mode 100644
index 0000000..219cb7e
--- /dev/null
+++ b/crates/proto-proxmox/src/capture.rs
@@ -0,0 +1,45 @@
+//! Redaction for recorded Proxmox replies (feature `capture`): the fixtures keep
+//! Proxmox's keys, types and structure but no ticket, password, task id,
+//! certificate or token id.
+
+use serde_json::Value;
+
+/// What a secret is replaced with.
+pub const REDACTED: &str = "<redacted>";
+
+/// Keys whose string values are always secret.
+const SECRET_KEYS: [&str; 4] = ["ticket", "password", "upid", "cert"];
+
+/// Markers that make any string secret.
+const SECRET_MARKERS: [&str; 3] = ["PVEVNC:", "PVE:", "UPID:"];
+
+/// Redacts a JSON reply and pretty-prints it. `token_id` is replaced wherever
+/// it appears inside a string. `None` if the body isn't JSON.
+pub fn redact(body: &[u8], token_id: &str) -> Option<String> {
+    let mut value: Value = serde_json::from_slice(body).ok()?;
+    walk(&mut value, token_id);
+    serde_json::to_string_pretty(&value).ok().map(|t| t + "\n")
+}
+
+fn walk(value: &mut Value, token_id: &str) {
+    match value {
+        Value::Object(map) => {
+            for (key, v) in map.iter_mut() {
+                if SECRET_KEYS.contains(&key.as_str()) && v.is_string() {
+                    *v = Value::String(REDACTED.into());
+                } else {
+                    walk(v, token_id);
+                }
+            }
+        }
+        Value::Array(items) => items.iter_mut().for_each(|v| walk(v, token_id)),
+        Value::String(s) => {
+            if SECRET_MARKERS.iter().any(|m| s.contains(m)) {
+                *s = REDACTED.into();
+            } else if !token_id.is_empty() && s.contains(token_id) {
+                *s = s.replace(token_id, REDACTED);
+            }
+        }
+        _ => {}
+    }
+}
diff --git a/crates/proto-proxmox/src/lib.rs b/crates/proto-proxmox/src/lib.rs
index 7171364..6e0d4ea 100644
--- a/crates/proto-proxmox/src/lib.rs
+++ b/crates/proto-proxmox/src/lib.rs
@@ -2,10 +2,15 @@
 //! and the WebSocket that carries a guest's VNC console.
 #![forbid(unsafe_code)]
 
+pub mod api;
+#[cfg(feature = "capture")]
+pub mod capture;
 mod error;
 pub mod model;
+pub mod tls;
 mod token;
 pub mod ws;
 
+pub use api::Api;
 pub use error::ProxmoxError;
 pub use token::ApiToken;
diff --git a/crates/proto-proxmox/src/tls.rs b/crates/proto-proxmox/src/tls.rs
new file mode 100644
index 0000000..5ebf6e1
--- /dev/null
+++ b/crates/proto-proxmox/src/tls.rs
@@ -0,0 +1,101 @@
+//! The TLS connection to a Proxmox node: our own handshake (`halo-tls`), so the
+//! certificate is known before anything is sent.
+
+use std::net::SocketAddr;
+use std::time::Duration;
+
+use socket2::{SockRef, TcpKeepalive};
+use tokio::net::TcpStream;
+use tokio::time::{timeout_at, Instant};
+
+use halo_tls::{system_trust, within, CertInfo, Presented, SYSTEM_TRUST_LIMIT};
+
+use crate::ProxmoxError;
+
+pub use halo_tls::TlsStream;
+
+impl From<halo_tls::Error> for ProxmoxError {
+    fn from(e: halo_tls::Error) -> Self {
+        match e {
+            halo_tls::Error::Protocol(text) => ProxmoxError::Protocol(text),
+            halo_tls::Error::Io(kind) => std::io::Error::from(kind).into(),
+        }
+    }
+}
+
+/// Connects to `host:port` and runs the TLS handshake, offering `http/1.1`.
+/// Nothing is sent. With `expect` (a fingerprint accepted earlier, in
+/// [`CertInfo::sha256`]'s form) a different certificate fails with
+/// `CertChanged`. `trusted_by_system` in the result is false; ask
+/// [`check_system_trust`] if it matters.
+pub async fn open(
+    host: &str,
+    port: u16,
+    timeout: Duration,
+    expect: Option<&str>,
+) -> Result<(TlsStream, CertInfo), ProxmoxError> {
+    let (tls, info, _) = open_presented(host, port, timeout, expect).await?;
+    Ok((tls, info))
+}
+
+/// [`open`], also returning what the server sent, for [`check_system_trust`].
+pub async fn open_presented(
+    host: &str,
+    port: u16,
+    timeout: Duration,
+    expect: Option<&str>,
+) -> Result<(TlsStream, CertInfo, Presented), ProxmoxError> {
+    let deadline = Instant::now() + timeout;
+    let addrs: Vec<SocketAddr> =
+        match timeout_at(deadline, tokio::net::lookup_host((host, port))).await {
+            Err(_) => return Err(ProxmoxError::Timeout),
+            Ok(Err(_)) => return Err(ProxmoxError::Dns),
+            Ok(Ok(addrs)) => addrs.collect(),
+        };
+    if addrs.is_empty() {
+        return Err(ProxmoxError::Dns);
+    }
+    let mut last = ProxmoxError::Unreachable;
+    let mut tcp = None;
+    for addr in addrs {
+        match timeout_at(deadline, TcpStream::connect(addr)).await {
+            Err(_) => return Err(ProxmoxError::Timeout),
+            Ok(Err(e)) => last = e.into(),
+            Ok(Ok(s)) => {
+                tcp = Some(s);
+                break;
+            }
+        }
+    }
+    let tcp = tcp.ok_or(last)?;
+    let _ = tcp.set_nodelay(true);
+    // A dead peer shows up within about a minute even while nothing is sent.
+    let keepalive = TcpKeepalive::new()
+        .with_time(Duration::from_secs(30))
+        .with_interval(Duration::from_secs(10))
+        .with_retries(3);
+    let _ = SockRef::from(&tcp).set_tcp_keepalive(&keepalive);
+
+    let (tls, presented) = timeout_at(deadline, halo_tls::connect(tcp, host, &[b"http/1.1"]))
+        .await
+        .map_err(|_| ProxmoxError::Timeout)??;
+    let info = CertInfo::parse(presented.leaf.as_ref(), host)?;
+    if expect.is_some_and(|accepted| accepted != info.sha256) {
+        return Err(ProxmoxError::CertChanged);
+    }
+    Ok((tls, info, presented))
+}
+
+/// Whether this device's trust store vouches for the chain the server sent
+/// for `host`. The OS gets `SYSTEM_TRUST_LIMIT`; no answer is false.
+pub fn check_system_trust(
+    presented: &Presented,
+    host: &str,
+) -> impl std::future::Future<Output = bool> + Send + 'static {
+    let leaf = presented.leaf.clone();
+    let chain = presented.chain.clone();
+    let host = host.to_owned();
+    within(SYSTEM_TRUST_LIMIT, move || {
+        system_trust(&leaf, &chain, &host, Vec::new())
+    })
+}
diff --git a/crates/proto-proxmox/src/ws.rs b/crates/proto-proxmox/src/ws.rs
index 883b183..a1182be 100644
--- a/crates/proto-proxmox/src/ws.rs
+++ b/crates/proto-proxmox/src/ws.rs
@@ -7,10 +7,18 @@ use std::task::{Context, Poll};
 
 use futures_util::{Sink, Stream};
 use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
+use tokio_tungstenite::tungstenite::client::IntoClientRequest;
 use tokio_tungstenite::tungstenite::error::ProtocolError;
+use tokio_tungstenite::tungstenite::http::HeaderValue;
 use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
 use tokio_tungstenite::tungstenite::{Bytes, Error as WsError, Message};
-use tokio_tungstenite::WebSocketStream;
+use tokio_tungstenite::{client_async_with_config, WebSocketStream};
+use zeroize::Zeroizing;
+
+use crate::api::Api;
+use crate::model::{GuestRef, VncProxy};
+use crate::tls::TlsStream;
+use crate::ProxmoxError;
 
 /// Largest WebSocket message or frame accepted, matching `proto-vnc`'s `MAX_BODY`.
 pub const MAX_MESSAGE: usize = 64 * 1024 * 1024;
@@ -162,6 +170,67 @@ fn to_io_write(e: WsError) -> io::Error {
     to_io(e).unwrap_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))
 }
 
+/// Opens the console of `guest` with the ticket from `Api::vncproxy`: a new
+/// TLS connection (it must present the accepted certificate), upgraded to a
+/// WebSocket with the `binary` subprotocol. The ticket is single-use and
+/// short-lived, so call this right after `vncproxy`.
+pub async fn connect_console(
+    api: &Api,
+    guest: &GuestRef,
+    proxy: &VncProxy,
+) -> Result<WsStream<TlsStream>, ProxmoxError> {
+    let tls = api.connect().await?;
+    let mut query = form_urlencoded::Serializer::new(String::new());
+    query.append_pair("port", &proxy.port.to_string());
+    query.append_pair("vncticket", proxy.ticket.as_str());
+    let host = api.host();
+    let host = if host.contains(':') && !host.starts_with('[') {
+        format!("[{host}]")
+    } else {
+        host.to_owned()
+    };
+    // The ticket is in the URL, so the URL is never put in an error or a log.
+    let uri = Zeroizing::new(format!(
+        "wss://{host}:{}/api2/json/nodes/{}/{}/{}/vncwebsocket?{}",
+        api.port(),
+        form_urlencoded::byte_serialize(guest.node.as_bytes()).collect::<String>(),
+        guest.kind.path_segment(),
+        guest.vmid,
+        query.finish()
+    ));
+    let mut request = uri
+        .as_str()
+        .into_client_request()
+        .map_err(|_| ProxmoxError::Protocol("bad console address".into()))?;
+    let mut auth = HeaderValue::from_str(api.token().header_value().as_str())
+        .map_err(|_| ProxmoxError::Protocol("the API token isn't valid in a header".into()))?;
+    auth.set_sensitive(true);
+    let headers = request.headers_mut();
+    headers.insert("authorization", auth);
+    headers.insert("sec-websocket-protocol", HeaderValue::from_static("binary"));
+    let (ws, _) = tokio::time::timeout(
+        api.timeout(),
+        client_async_with_config(request, tls, Some(config())),
+    )
+    .await
+    .map_err(|_| ProxmoxError::Timeout)?
+    .map_err(upgrade_error)?;
+    Ok(WsStream::new(ws))
+}
+
+/// A failed upgrade: Proxmox's HTTP answer if it gave one, else the connection.
+fn upgrade_error(e: WsError) -> ProxmoxError {
+    match e {
+        WsError::Http(reply) => {
+            let body = reply.body().as_deref().unwrap_or_default();
+            ProxmoxError::from_http(reply.status().as_u16(), body)
+        }
+        WsError::Io(e) => e.into(),
+        WsError::ConnectionClosed | WsError::AlreadyClosed => ProxmoxError::Lost,
+        _ => ProxmoxError::Protocol("the console upgrade failed".into()),
+    }
+}
+
 #[cfg(test)]
 mod tests {
     use std::time::Duration;
diff --git a/crates/proto-proxmox/tests/api.rs b/crates/proto-proxmox/tests/api.rs
new file mode 100644
index 0000000..91627ab
--- /dev/null
+++ b/crates/proto-proxmox/tests/api.rs
@@ -0,0 +1,530 @@
+//! The API client and the console against the in-process Proxmox test server.
+
+use std::sync::Arc;
+use std::time::Duration;
+
+use halo_framebuffer::Framebuffer;
+use halo_proto_proxmox::model::{GuestRef, GuestState, Kind, PowerAction, TaskState};
+use halo_proto_proxmox::tls;
+use halo_proto_proxmox::ws::connect_console;
+use halo_proto_proxmox::{Api, ApiToken, ProxmoxError};
+use halo_proto_vnc::connect_stream;
+use halo_proxmox_testserver::{
+    Power, Script, Step, TestPveServer, CT_RUNNING, TOKEN_ID, TOKEN_SECRET, VIEWER_ID,
+    VIEWER_SECRET, VM_RUNNING, VM_STOPPED, VM_TEMPLATE,
+};
+use halo_vnc_testserver::pattern;
+
+fn guest(vmid: u32, kind: Kind) -> GuestRef {
+    GuestRef {
+        node: "pve1".into(),
+        vmid,
+        kind,
+    }
+}
+
+fn vm(vmid: u32) -> GuestRef {
+    guest(vmid, Kind::Qemu)
+}
+
+fn api_with(server: &TestPveServer, id: &str, secret: &str) -> Api {
+    Api::new(
+        "127.0.0.1",
+        server.port(),
+        ApiToken::new(id, secret),
+        server.certificate_fingerprint(),
+    )
+    .with_poll_interval(Duration::from_millis(20))
+}
+
+fn api(server: &TestPveServer) -> Api {
+    api_with(server, TOKEN_ID, TOKEN_SECRET)
+}
+
+async fn started(script: Script) -> TestPveServer {
+    TestPveServer::start(script).await
+}
+
+#[tokio::test]
+async fn open_reports_the_certificate_and_checks_the_expected_one() {
+    let server = started(Script::default()).await;
+    let timeout = Duration::from_secs(5);
+    let (_tls, info) = tls::open("127.0.0.1", server.port(), timeout, None)
+        .await
+        .unwrap();
+    assert_eq!(info.sha256, server.certificate_fingerprint());
+    assert!(info.name_matches);
+    // The handshake never asks the OS.
+    assert!(!info.trusted_by_system);
+    let again = tls::open(
+        "127.0.0.1",
+        server.port(),
+        timeout,
+        Some(&server.certificate_fingerprint()),
+    )
+    .await;
+    assert!(again.is_ok());
+    let wrong = tls::open("127.0.0.1", server.port(), timeout, Some("AA:BB")).await;
+    assert_eq!(wrong.err(), Some(ProxmoxError::CertChanged));
+}
+
+#[tokio::test]
+async fn a_self_signed_certificate_is_not_trusted_by_the_system() {
+    let server = started(Script::default()).await;
+    let (_tls, _info, presented) =
+        tls::open_presented("127.0.0.1", server.port(), Duration::from_secs(5), None)
+            .await
+            .unwrap();
+    assert!(!tls::check_system_trust(&presented, "127.0.0.1").await);
+}
+
+#[tokio::test]
+async fn nothing_listening_is_refused() {
+    let server = started(Script::default()).await;
+    let port = server.port();
+    drop(server);
+    tokio::time::sleep(Duration::from_millis(100)).await;
+    let err = tls::open("127.0.0.1", port, Duration::from_secs(5), None)
+        .await
+        .err();
+    assert_eq!(err, Some(ProxmoxError::Refused));
+}
+
+#[tokio::test]
+async fn status_reports_a_running_vm_and_a_stopped_one() {
+    let server = started(Script::default()).await;
+    let api = api(&server);
+    let status = api.guest_status(&vm(VM_RUNNING)).await.unwrap();
+    assert_eq!(status.state, GuestState::Running);
+    assert_eq!(status.name.as_deref(), Some("web-01"));
+    assert!(status.uptime_secs >= 86_412);
+    let status = api.guest_status(&vm(VM_STOPPED)).await.unwrap();
+    assert_eq!(status.state, GuestState::Stopped);
+    let status = api
+        .guest_status(&guest(CT_RUNNING, Kind::Lxc))
+        .await
+        .unwrap();
+    assert_eq!(status.name.as_deref(), Some("dns"));
+}
+
+#[tokio::test]
+async fn a_paused_vm_is_paused() {
+    let server = started(Script::default()).await;
+    server.set_power(VM_RUNNING, Power::Paused);
+    let status = api(&server).guest_status(&vm(VM_RUNNING)).await.unwrap();
+    assert_eq!(status.state, GuestState::Paused);
+}
+
+#[tokio::test]
+async fn every_request_carries_the_token_and_the_log_has_no_secret() {
+    let server = started(Script::default()).await;
+    api(&server).guest_status(&vm(VM_RUNNING)).await.unwrap();
+    let requests = server.requests();
+    assert_eq!(requests.len(), 1);
+    assert_eq!(requests[0].token_id.as_deref(), Some(TOKEN_ID));
+    assert!(!server.log().report().contains(TOKEN_SECRET));
+}
+
+#[tokio::test]
+async fn a_bad_token_is_unauthorized() {
+    let server = started(Script::default()).await;
+    let err = api_with(&server, TOKEN_ID, "wrong")
+        .guest_status(&vm(VM_RUNNING))
+        .await
+        .err();
+    assert_eq!(err, Some(ProxmoxError::Unauthorized));
+    let err = api_with(&server, "nobody@pve!x", "wrong")
+        .guest_status(&vm(VM_RUNNING))
+        .await
+        .err();
+    assert_eq!(err, Some(ProxmoxError::Unauthorized));
+}
+
+#[tokio::test]
+async fn a_token_without_power_rights_is_forbidden_to_power() {
+    let server = started(Script::default()).await;
+    let viewer = api_with(&server, VIEWER_ID, VIEWER_SECRET);
+    match viewer.power(&vm(VM_STOPPED), PowerAction::Start).await {
+        Err(ProxmoxError::Forbidden(message)) => {
+            assert!(message.contains("Permission check failed"), "{message}")
+        }
+        other => panic!("{other:?}"),
+    }
+    // It can still look and open a console.
+    assert!(viewer.guest_status(&vm(VM_RUNNING)).await.is_ok());
+    assert!(viewer.vncproxy(&vm(VM_RUNNING), None).await.is_ok());
+}
+
+#[tokio::test]
+async fn a_missing_guest_is_no_such_guest() {
+    let server = started(Script::default()).await;
+    // Real Proxmox answers 500 "... does not exist".
+    let err = api(&server).guest_status(&vm(999)).await.err();
+    assert_eq!(err, Some(ProxmoxError::NoSuchGuest));
+    let err = api(&server)
+        .guest_status(&guest(VM_RUNNING, Kind::Lxc))
+        .await
+        .err();
+    assert_eq!(err, Some(ProxmoxError::NoSuchGuest));
+}
+
+#[tokio::test]
+async fn a_scripted_failure_is_a_server_error_with_proxmoxs_words() {
+    let server = started(Script {
+        fail: vec![(Step::Status, 500)],
+        ..Script::default()
+    })
+    .await;
+    let err = api(&server).guest_status(&vm(VM_RUNNING)).await.err();
+    assert_eq!(err, Some(ProxmoxError::Server("scripted failure".into())));
+}
+
+#[tokio::test]
+async fn start_returns_a_task_that_finishes() {
+    let server = started(Script::default()).await;
+    let api = api(&server);
+    let upid = api
+        .power(&vm(VM_STOPPED), PowerAction::Start)
+        .await
+        .unwrap();
+    assert!(upid.starts_with("UPID:pve1:"), "{upid}");
+    let state = api
+        .wait_task("pve1", &upid, Duration::from_secs(5))
+        .await
+        .unwrap();
+    assert_eq!(
+        state,
+        TaskState::Stopped {
+            ok: true,
+            exit_status: "OK".into()
+        }
+    );
+    assert_eq!(server.power(VM_STOPPED), Some(Power::Running));
+    let status = api.guest_status(&vm(VM_STOPPED)).await.unwrap();
+    assert_eq!(status.state, GuestState::Running);
+}
+
+#[tokio::test]
+async fn a_slow_start_is_waited_for() {
+    let server = started(Script {
+        start_delay: Duration::from_millis(300),
+        ..Script::default()
+    })
+    .await;
+    let api = api(&server);
+    let upid = api
+        .power(&vm(VM_STOPPED), PowerAction::Start)
+        .await
+        .unwrap();
+    assert_eq!(
+        api.task_status("pve1", &upid).await.unwrap(),
+        TaskState::Running
+    );
+    let state = api
+        .wait_task("pve1", &upid, Duration::from_secs(5))
+        .await
+        .unwrap();
+    assert!(matches!(state, TaskState::Stopped { ok: true, .. }));
+    assert_eq!(server.power(VM_STOPPED), Some(Power::Running));
+}
+
+#[tokio::test]
+async fn a_task_that_never_finishes_times_out() {
+    let server = started(Script {
+        ignore_shutdown: true,
+        ..Script::default()
+    })
+    .await;
+    let api = api(&server);
+    let upid = api
+        .power(&vm(VM_RUNNING), PowerAction::Shutdown)
+        .await
+        .unwrap();
+    let err = api
+        .wait_task("pve1", &upid, Duration::from_millis(200))
+        .await
+        .err();
+    assert_eq!(err, Some(ProxmoxError::Timeout));
+}
+
+#[tokio::test]
+async fn a_failed_task_is_reported_not_raised() {
+    let server = started(Script {
+        task_exit_status: Some("command 'qm start 101' failed".into()),
+        ..Script::default()
+    })
+    .await;
+    let api = api(&server);
+    let upid = api
+        .power(&vm(VM_STOPPED), PowerAction::Start)
+        .await
+        .unwrap();
+    let state = api
+        .wait_task("pve1", &upid, Duration::from_secs(5))
+        .await
+        .unwrap();
+    assert_eq!(
+        state,
+        TaskState::Stopped {
+            ok: false,
+            exit_status: "command 'qm start 101' failed".into()
+        }
+    );
+}
+
+#[tokio::test]
+async fn power_on_the_wrong_state_is_a_server_error() {
+    let server = started(Script::default()).await;
+    let err = api(&server)
+        .power(&vm(VM_RUNNING), PowerAction::Start)
+        .await
+        .err();
+    assert_eq!(
+        err,
+        Some(ProxmoxError::Server("VM 100 already running".into()))
+    );
+}
+
+#[tokio::test]
+async fn reset_is_refused_for_a_container_without_asking_the_server() {
+    let server = started(Script::default()).await;
+    let err = api(&server)
+        .power(&guest(CT_RUNNING, Kind::Lxc), PowerAction::Reset)
+        .await
+        .err();
+    assert!(matches!(err, Some(ProxmoxError::Protocol(_))), "{err:?}");
+    assert!(server.requests().is_empty());
+}
+
+#[tokio::test]
+async fn the_guest_list_leaves_out_templates() {
+    let server = started(Script::default()).await;
+    let list = api(&server).list_guests().await.unwrap();
+    let ids: Vec<u32> = list.iter().map(|g| g.vmid).collect();
+    assert!(ids.contains(&VM_RUNNING) && ids.contains(&VM_STOPPED) && ids.contains(&CT_RUNNING));
+    assert!(!ids.contains(&VM_TEMPLATE));
+    let ct = list.iter().find(|g| g.vmid == CT_RUNNING).unwrap();
+    assert_eq!(ct.kind, Kind::Lxc);
+    assert_eq!(ct.name.as_deref(), Some("dns"));
+}
+
+#[tokio::test]
+async fn vncproxy_gives_a_ticket_and_password() {
+    let server = started(Script::default()).await;
+    let proxy = api(&server).vncproxy(&vm(VM_RUNNING), None).await.unwrap();
+    assert!((5900..=5999).contains(&proxy.port));
+    assert_eq!(proxy.password.len(), 8);
+    assert!(proxy.ticket.contains(":PVEVNC:"));
+    assert_eq!(
+        server.requests()[0].param("websocket"),
+        Some("1"),
+        "websocket=1 is sent"
+    );
+}
+
+#[tokio::test]
+async fn an_old_server_without_a_password_is_too_old() {
+    let server = started(Script {
+        omit_password: true,
+        ..Script::default()
+    })
+    .await;
+    let err = api(&server).vncproxy(&vm(VM_RUNNING), None).await.err();
+    assert_eq!(err, Some(ProxmoxError::TooOld));
+}
+
+#[tokio::test]
+async fn a_container_gets_its_size_and_a_vm_does_not() {
+    let server = started(Script::default()).await;
+    let api = api(&server);
+    // A VM would be refused (400) if the size were sent.
+    api.vncproxy(&vm(VM_RUNNING), Some((1280, 720)))
+        .await
+        .unwrap();
+    api.vncproxy(&guest(CT_RUNNING, Kind::Lxc), Some((1280, 720)))
+        .await
+        .unwrap();
+    api.vncproxy(&guest(CT_RUNNING, Kind::Lxc), None)
+        .await
+        .unwrap();
+    let proxies: Vec<_> = server
+        .requests()
+        .into_iter()
+        .filter(|r| r.path.ends_with("vncproxy"))
+        .collect();
+    assert_eq!(proxies.len(), 3);
+    assert_eq!(proxies[0].param("width"), None);
+    assert_eq!(proxies[0].param("height"), None);
+    assert_eq!(proxies[1].param("width"), Some("1280"));
+    assert_eq!(proxies[1].param("height"), Some("720"));
+    assert_eq!(proxies[2].param("width"), None);
+}
+
+#[tokio::test]
+async fn a_container_size_is_clamped() {
+    let server = started(Script::default()).await;
+    let api = api(&server);
+    let ct = guest(CT_RUNNING, Kind::Lxc);
+    api.vncproxy(&ct, Some((1, 99_999))).await.unwrap();
+    api.vncproxy(&ct, Some((99_999, 1))).await.unwrap();
+    let proxies: Vec<_> = server
+        .requests()
+        .into_iter()
+        .filter(|r| r.path.ends_with("vncproxy"))
+        .collect();
+    assert_eq!(proxies[0].param("width"), Some("16"));
+    assert_eq!(proxies[0].param("height"), Some("2160"));
+    assert_eq!(proxies[1].param("width"), Some("4096"));
+    assert_eq!(proxies[1].param("height"), Some("16"));
+}
+
+#[tokio::test]
+async fn vncproxy_on_a_stopped_guest_is_a_server_error() {
+    let server = started(Script::default()).await;
+    let err = api(&server).vncproxy(&vm(VM_STOPPED), None).await.err();
+    assert_eq!(err, Some(ProxmoxError::Server("VM 101 not running".into())));
+}
+
+#[tokio::test]
+async fn a_changed_certificate_stops_every_call() {
+    let server = started(Script::default()).await;
+    let api = api(&server);
+    api.guest_status(&vm(VM_RUNNING)).await.unwrap();
+    server.rotate_cert();
+    assert_eq!(
+        api.guest_status(&vm(VM_RUNNING)).await.err(),
+        Some(ProxmoxError::CertChanged)
+    );
+    // Nothing was sent to the impostor.
+    assert_eq!(server.requests().len(), 1);
+}
+
+#[tokio::test]
+async fn the_console_carries_a_vnc_session() {
+    let server = started(Script::default()).await;
+    let api = api(&server);
+    let target = vm(VM_RUNNING);
+    let proxy = api.vncproxy(&target, None).await.unwrap();
+    let ws = connect_console(&api, &target, &proxy).await.unwrap();
+
+    let hs = connect_stream(ws, Duration::from_secs(5)).await.unwrap();
+    assert!(hs.offered().contains(&2), "{:?}", hs.offered());
+    let authed = hs.auth_vnc(&proxy.password).await.unwrap();
+    assert_eq!((authed.width, authed.height), (1024, 768));
+    assert_eq!(authed.name, "web-01");
+
+    let fb = Arc::new(Framebuffer::new(1, 1));
+    let (_reader, _writer) = authed.start(fb.clone());
+    let want = pattern(1024, 768);
+    for _ in 0..500 {
+        let shown = fb.size() == (1024, 768)
+            && fb.write(|p| {
+                [(10u32, 20u32), (700, 300)].iter().all(|&(x, y)| {
+                    let i = (y as usize * 1024 + x as usize) * 4;
+                    p.pixel(x, y)[..3] == want[i..i + 3]
+                })
+            });
+        if shown {
+            return;
+        }
+        tokio::time::sleep(Duration::from_millis(10)).await;
+    }
+    panic!("the first frame never arrived");
+}
+
+#[tokio::test]
+async fn the_container_console_has_the_asked_size() {
+    let server = started(Script::default()).await;
+    let api = api(&server);
+    let target = guest(CT_RUNNING, Kind::Lxc);
+    let proxy = api.vncproxy(&target, Some((800, 600))).await.unwrap();
+    let ws = connect_console(&api, &target, &proxy).await.unwrap();
+    let hs = connect_stream(ws, Duration::from_secs(5)).await.unwrap();
+    let authed = hs.auth_vnc(&proxy.password).await.unwrap();
+    assert_eq!((authed.width, authed.height), (800, 600));
+}
+
+#[tokio::test]
+async fn a_wrong_vnc_password_is_refused_over_the_console() {
+    let server = started(Script::default()).await;
+    let api = api(&server);
+    let target = vm(VM_RUNNING);
+    let proxy = api.vncproxy(&target, None).await.unwrap();
+    let ws = connect_console(&api, &target, &proxy).await.unwrap();
+    let hs = connect_stream(ws, Duration::from_secs(5)).await.unwrap();
+    assert!(hs.auth_vnc("nope1234").await.is_err());
+}
+
+#[tokio::test]
+async fn a_ticket_works_once() {
+    let server = started(Script::default()).await;
+    let api = api(&server);
+    let target = vm(VM_RUNNING);
+    let proxy = api.vncproxy(&target, None).await.unwrap();
+    connect_console(&api, &target, &proxy).await.unwrap();
+    let again = connect_console(&api, &target, &proxy).await.err();
+    assert_eq!(again, Some(ProxmoxError::Unauthorized));
+}
+
+#[tokio::test]
+async fn the_console_needs_a_valid_token() {
+    let server = started(Script::default()).await;
+    let target = vm(VM_RUNNING);
+    let proxy = api(&server).vncproxy(&target, None).await.unwrap();
+    let err = connect_console(&api_with(&server, TOKEN_ID, "wrong"), &target, &proxy)
+        .await
+        .err();
+    assert_eq!(err, Some(ProxmoxError::Unauthorized));
+}
+
+#[tokio::test]
+async fn the_console_refuses_a_changed_certificate() {
+    let server = started(Script::default()).await;
+    let api = api(&server);
+    let target = vm(VM_RUNNING);
+    let proxy = api.vncproxy(&target, None).await.unwrap();
+    server.rotate_cert();
+    let err = connect_console(&api, &target, &proxy).await.err();
+    assert_eq!(err, Some(ProxmoxError::CertChanged));
+}
+
+#[tokio::test]
+async fn a_failed_upgrade_is_a_server_error() {
+    let server = started(Script {
+        fail: vec![(Step::VncWebSocket, 500)],
+        ..Script::default()
+    })
+    .await;
+    let api = api(&server);
+    let target = vm(VM_RUNNING);
+    let proxy = api.vncproxy(&target, None).await.unwrap();
+    let err = connect_console(&api, &target, &proxy).await.err();
+    assert_eq!(err, Some(ProxmoxError::Server("scripted failure".into())));
+}
+
+#[tokio::test]
+async fn shutdown_ends_the_console_like_end_of_stream() {
+    let server = started(Script::default()).await;
+    let api = api(&server);
+    let target = vm(VM_RUNNING);
+    let proxy = api.vncproxy(&target, None).await.unwrap();
+    let ws = connect_console(&api, &target, &proxy).await.unwrap();
+    let hs = connect_stream(ws, Duration::from_secs(5)).await.unwrap();
+    let authed = hs.auth_vnc(&proxy.password).await.unwrap();
+    let fb = Arc::new(Framebuffer::new(1, 1));
+    let (mut reader, _writer) = authed.start(fb);
+    let upid = api.power(&target, PowerAction::Shutdown).await.unwrap();
+    api.wait_task("pve1", &upid, Duration::from_secs(5))
+        .await
+        .unwrap();
+    let lost = tokio::time::timeout(Duration::from_secs(5), async {
+        loop {
+            if let halo_proto_vnc::VncEvent::Lost(e) = reader.next().await {
+                return e;
+            }
+        }
+    })
+    .await
+    .expect("the console should end");
+    let _ = lost;
+}
diff --git a/crates/proto-proxmox/tests/capture.rs b/crates/proto-proxmox/tests/capture.rs
new file mode 100644
index 0000000..6edf8dc
--- /dev/null
+++ b/crates/proto-proxmox/tests/capture.rs
@@ -0,0 +1,82 @@
+//! Recorded fixtures must carry no secret: run the redaction on the test
+//! server's real bodies.
+#![cfg(feature = "capture")]
+
+use halo_proto_proxmox::capture::{redact, REDACTED};
+use halo_proto_proxmox::{Api, ApiToken};
+use halo_proxmox_testserver::{Script, TestPveServer, TOKEN_ID, TOKEN_SECRET};
+
+#[tokio::test]
+async fn redaction_leaves_no_secret_in_the_servers_replies() {
+    let server = TestPveServer::start(Script::default()).await;
+    let api = Api::new(
+        "127.0.0.1",
+        server.port(),
+        ApiToken::new(TOKEN_ID, TOKEN_SECRET),
+        server.certificate_fingerprint(),
+    );
+    let raw_proxy = api
+        .post_raw("/nodes/pve1/qemu/100/vncproxy", "websocket=1")
+        .await
+        .unwrap();
+    let upid = api
+        .post_raw("/nodes/pve1/qemu/101/status/start", "")
+        .await
+        .unwrap();
+    let bodies = [
+        raw_proxy.clone(),
+        upid,
+        api.get_raw("/nodes/pve1/qemu/100/status/current")
+            .await
+            .unwrap(),
+        api.get_raw("/cluster/resources?type=vm").await.unwrap(),
+    ];
+
+    let parsed: serde_json::Value = serde_json::from_slice(&raw_proxy).unwrap();
+    let secrets: Vec<String> = ["ticket", "password", "cert"]
+        .iter()
+        .map(|k| parsed["data"][k].as_str().unwrap().to_owned())
+        .collect();
+    for body in &bodies {
+        let text = redact(body, TOKEN_ID).unwrap();
+        for secret in &secrets {
+            assert!(!text.contains(secret.as_str()), "{text}");
+        }
+        for marker in ["PVEVNC:", "UPID:", TOKEN_ID, TOKEN_SECRET] {
+            assert!(!text.contains(marker), "{marker} in {text}");
+        }
+        // Structure survives: same keys, same shape.
+        let before: serde_json::Value = serde_json::from_slice(body).unwrap();
+        let after: serde_json::Value = serde_json::from_str(&text).unwrap();
+        assert_eq!(shape(&before), shape(&after));
+    }
+    let text = redact(&raw_proxy, TOKEN_ID).unwrap();
+    assert!(text.contains(REDACTED));
+    assert!(text.contains("\"port\""));
+}
+
+#[test]
+fn a_token_id_inside_text_is_replaced_and_other_text_kept() {
+    let body = br#"{"data":{"user":"halo@pve!test","note":"owner halo@pve!test here","n":5}}"#;
+    let text = redact(body, "halo@pve!test").unwrap();
+    assert!(!text.contains("halo@pve!test"), "{text}");
+    assert!(text.contains("owner <redacted> here"));
+    assert!(text.contains("\"n\": 5"));
+}
+
+#[test]
+fn a_body_that_is_not_json_is_not_saved() {
+    assert_eq!(redact(b"<html>", "x"), None);
+}
+
+/// The JSON with every string and number blanked, so keys and types remain.
+fn shape(v: &serde_json::Value) -> serde_json::Value {
+    use serde_json::Value;
+    match v {
+        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), shape(v))).collect()),
+        Value::Array(a) => Value::Array(a.iter().map(shape).collect()),
+        Value::String(_) => Value::String(String::new()),
+        Value::Number(_) => Value::Number(0.into()),
+        other => other.clone(),
+    }
+}
diff --git a/crates/proto-proxmox/tests/fixtures.rs b/crates/proto-proxmox/tests/fixtures.rs
new file mode 100644
index 0000000..93f0098
--- /dev/null
+++ b/crates/proto-proxmox/tests/fixtures.rs
@@ -0,0 +1,37 @@
+//! Real Proxmox replies recorded by the `capture` example parse with the
+//! matching parser. Skips when no fixture has been recorded yet.
+
+use std::fs;
+use std::path::PathBuf;
+
+use halo_proto_proxmox::model::{
+    parse_resources, parse_status, parse_task, parse_upid, parse_vncproxy,
+};
+
+#[test]
+fn every_recorded_fixture_parses() {
+    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
+    let mut checked = 0;
+    for entry in fs::read_dir(&dir).unwrap() {
+        let path = entry.unwrap().path();
+        if path.extension().and_then(|e| e.to_str()) != Some("json") {
+            continue;
+        }
+        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
+        // `qemu-status.json` and `lxc-status.json` are both a status reply.
+        let reply = name.rsplit('-').next().unwrap_or(&name);
+        let body = fs::read(&path).unwrap();
+        let outcome = match reply {
+            "status" => parse_status(&body).map(drop),
+            "guests" => parse_resources(&body).map(drop),
+            "vncproxy" => parse_vncproxy(&body).map(drop),
+            "task" => parse_task(&body).map(drop),
+            "upid" => parse_upid(&body).map(drop),
+            // Not a Proxmox reply (the VNC handshake summary).
+            _ => continue,
+        };
+        assert!(outcome.is_ok(), "{name}.json: {outcome:?}");
+        checked += 1;
+    }
+    println!("{checked} fixture(s) checked");
+}
diff --git a/crates/proto-proxmox/tests/fixtures/.gitkeep b/crates/proto-proxmox/tests/fixtures/.gitkeep
new file mode 100644
index 0000000..e69de29
````

- [ ] **Step 2: Run this task's tests.**

```bash
cargo test -p halo-proto-proxmox --locked
cargo test -p halo-proto-proxmox --features capture --locked
cargo clippy -p halo-proto-proxmox --all-targets --features capture --locked -- -D warnings
```

Expected: all pass: 31 API tests against the test server (a full console sign-in among them), and 3 more with `capture`; the fixtures test skips while `tests/fixtures` holds only `.gitkeep`.

- [ ] **Step 3: Gate.** Run the per-task gate (Global Constraints). Expected: 643 tests pass, none fail.

- [ ] **Step 4: Commit.** Stage every file in **Files** (and `Cargo.lock` if it changed), then commit with this message, ending with your session's attribution line:

```text
feat(proxmox): add the Proxmox TLS connection, API client and console

tls::open connects with TCP nodelay and keepalive, runs halo-tls's
handshake offering http/1.1 and returns the leaf's CertInfo; an expected
fingerprint that differs fails with CertChanged before anything is sent.
check_system_trust asks the OS only on demand, within SYSTEM_TRUST_LIMIT.

Api makes one HTTP/1.1 request per fresh, fingerprint-checked TLS
connection (4 MiB body cap, sensitive Authorization header): guest status,
power, task status, wait_task (1 s polls), vncproxy (width and height only
for containers, clamped, as Proxmox rejects unknown parameters) and the
guest list. connect_console upgrades a new connection to the binary
WebSocket for a ticket. Integration tests run against the test server,
including a full VNC sign-in and first frame over the console. The
capture example records redacted fixtures from a real server; it is
compiled but not run.
```


---

### Task 7: Session layer — the off state, the start prompt and power commands

**Files:**
- Modify: `crates/ffi/src/session.rs`, `crates/session/src/driver.rs`, `crates/session/src/events.rs`, `crates/session/src/lib.rs`, `crates/session/src/machine.rs`, `crates/session/src/manager.rs`, `crates/session/src/prompts.rs`, `crates/session/tests/machine.rs`

**Interfaces:**
- **Produces** (`halo_session`):
  - `SessionState::GuestOff`; `SessionEvent::StartGuestPrompt { prompt_id, name }` (answered with `answer_trust`); `SessionEvent::GuestStatus { state: GuestPower, uptime_secs }`; `GuestPower { Running, Stopped, Paused, Unknown }`; `CredentialPromptKind::ApiToken { id_hint }`; `PowerAction { Start, Reboot, Shutdown, Reset, Stop }`.
  - `Prompts::start_guest(name) -> bool`.
  - `ConnectError::GuestOff` (closes as `RemoteClosed { message: "The guest is off." }`), `ReadEvent::GuestOff`, `ConnectCtx.start`, `Writer::power(action)` (default: nothing).
  - `SessionHandle::power(action)`.
- **Produces** (`ffi`): mirrors of the new state, event, prompt kind and `GuestPower`.

Spec §7.2–§7.3, the protocol-neutral half. The off state is a new loop beside the reconnect loop. Power reaches the writer while connected, and Start is the only command that leaves the off state. A failed Start shows a Notice and then the off state again, because Connecting replaced the off screen. `PowerAction` and `GuestPower` are the session crate's own enums, as `CertificateKind` is.

- [ ] **Step 1: Apply the change.** Save this diff to `task-7.diff` and run `git apply task-7.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/crates/ffi/src/session.rs b/crates/ffi/src/session.rs
index 1a34ade..bc2f3ac 100644
--- a/crates/ffi/src/session.rs
+++ b/crates/ffi/src/session.rs
@@ -19,7 +19,21 @@ pub enum SessionState {
     Connecting,
     Authenticating,
     Connected,
-    Reconnecting { attempt: u32, next_retry_secs: u32 },
+    Reconnecting {
+        attempt: u32,
+        next_retry_secs: u32,
+    },
+    /// The remote machine is switched off (Proxmox); the session waits for Start or Close.
+    GuestOff,
+}
+
+/// Whether a remote machine is running, as its host says (Proxmox).
+#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
+pub enum GuestPower {
+    Running,
+    Stopped,
+    Paused,
+    Unknown,
 }
 
 #[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
@@ -85,6 +99,10 @@ pub enum CredentialPromptKind {
     PasswordOnly {
         max_len: Option<u8>,
     },
+    /// An API token for a hypervisor (Proxmox); `id_hint` is the token id, if known.
+    ApiToken {
+        id_hint: Option<String>,
+    },
 }
 
 #[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
@@ -169,6 +187,16 @@ pub enum SessionEvent {
         port: u16,
         kind: InsecureKind,
     },
+    /// Start this stopped guest before connecting (Proxmox)? Answer with `answer_trust`.
+    StartGuestPrompt {
+        prompt_id: u64,
+        name: String,
+    },
+    /// The remote machine's power state, when it changes (Proxmox).
+    GuestStatus {
+        state: GuestPower,
+        uptime_secs: u64,
+    },
     /// The remote desktop has a new size; the framebuffer has a new epoch.
     DesktopResized {
         width: u32,
@@ -253,6 +281,18 @@ impl From<hs::SessionState> for SessionState {
                 attempt,
                 next_retry_secs,
             },
+            hs::SessionState::GuestOff => Self::GuestOff,
+        }
+    }
+}
+
+impl From<hs::GuestPower> for GuestPower {
+    fn from(p: hs::GuestPower) -> Self {
+        match p {
+            hs::GuestPower::Running => Self::Running,
+            hs::GuestPower::Stopped => Self::Stopped,
+            hs::GuestPower::Paused => Self::Paused,
+            hs::GuestPower::Unknown => Self::Unknown,
         }
     }
 }
@@ -304,6 +344,9 @@ impl From<hs::SessionEvent> for SessionEvent {
                     hs::CredentialPromptKind::PasswordOnly { max_len } => {
                         CredentialPromptKind::PasswordOnly { max_len }
                     }
+                    hs::CredentialPromptKind::ApiToken { id_hint } => {
+                        CredentialPromptKind::ApiToken { id_hint }
+                    }
                 },
                 reason: match reason {
                     hs::PromptReason::Missing => PromptReason::Missing,
@@ -382,6 +425,13 @@ impl From<hs::SessionEvent> for SessionEvent {
                     hs::InsecureKind::NoPassword => InsecureKind::NoPassword,
                 },
             },
+            hs::SessionEvent::StartGuestPrompt { prompt_id, name } => {
+                Self::StartGuestPrompt { prompt_id, name }
+            }
+            hs::SessionEvent::GuestStatus { state, uptime_secs } => Self::GuestStatus {
+                state: state.into(),
+                uptime_secs,
+            },
             hs::SessionEvent::DesktopResized { width, height } => {
                 Self::DesktopResized { width, height }
             }
@@ -769,6 +819,39 @@ mod tests {
         assert!(matches!(e, super::SessionEvent::Notice { message } if message == "hi."));
     }
 
+    #[test]
+    fn the_guest_events_convert() {
+        let off: super::SessionEvent =
+            super::hs::SessionEvent::State(super::hs::SessionState::GuestOff).into();
+        assert_eq!(
+            off,
+            super::SessionEvent::State {
+                state: super::SessionState::GuestOff
+            }
+        );
+        let status: super::SessionEvent = super::hs::SessionEvent::GuestStatus {
+            state: super::hs::GuestPower::Paused,
+            uptime_secs: 42,
+        }
+        .into();
+        assert_eq!(
+            status,
+            super::SessionEvent::GuestStatus {
+                state: super::GuestPower::Paused,
+                uptime_secs: 42
+            }
+        );
+        let start: super::SessionEvent = super::hs::SessionEvent::StartGuestPrompt {
+            prompt_id: 7,
+            name: "web-01".into(),
+        }
+        .into();
+        assert!(matches!(
+            start,
+            super::SessionEvent::StartGuestPrompt { prompt_id: 7, name } if name == "web-01"
+        ));
+    }
+
     use halo_core_model::{Endpoint, Inheritable, Protocol, ProtocolSettings};
     use halo_ssh_testserver::{TestServer, TestUser};
 
diff --git a/crates/session/src/driver.rs b/crates/session/src/driver.rs
index 2c6e89f..743d7bf 100644
--- a/crates/session/src/driver.rs
+++ b/crates/session/src/driver.rs
@@ -1,7 +1,9 @@
 use std::future::Future;
 use std::sync::Arc;
 
-use crate::events::{CloseReason, InputEvent, NetworkKind, RemoteSize, SessionEvent, TermSize};
+use crate::events::{
+    CloseReason, InputEvent, NetworkKind, PowerAction, RemoteSize, SessionEvent, TermSize,
+};
 use crate::prompts::Prompts;
 use crate::queue::EventQueue;
 
@@ -15,6 +17,9 @@ pub enum ConnectError {
     Unsupported(String),
     /// The user cancelled a prompt.
     Cancelled,
+    /// The remote machine is switched off (Proxmox), so a reconnect has
+    /// nothing to connect to: the session waits for the user to start it.
+    GuestOff,
     Internal(String),
 }
 
@@ -32,6 +37,12 @@ impl ConnectError {
             ConnectError::HostKeyChanged => CloseReason::HostKeyChanged,
             ConnectError::Unsupported(what) => CloseReason::Unsupported(what),
             ConnectError::Cancelled => CloseReason::UserClosed,
+            // Only reached when the first connect finds the machine off;
+            // later the session waits in `GuestOff` instead of closing.
+            ConnectError::GuestOff => CloseReason::RemoteClosed {
+                exit_status: None,
+                message: Some("The guest is off.".into()),
+            },
             ConnectError::Internal(what) => CloseReason::Internal(what),
         }
     }
@@ -52,6 +63,9 @@ pub enum ReadEvent {
     Failed(ConnectError),
     /// Anything else for the UI (graphical sessions: size, cursor, clipboard, bell).
     Event(SessionEvent),
+    /// The remote machine was switched off (Proxmox): don't reconnect, wait in
+    /// the `GuestOff` state for the user to start it or close.
+    GuestOff,
 }
 
 /// What a connect attempt may use.
@@ -64,6 +78,9 @@ pub struct ConnectCtx<'a> {
     /// True for automatic reconnects: never prompt for credentials, and stay in
     /// the `Reconnecting` state (no `Authenticating`).
     pub reconnect: bool,
+    /// True when the user pressed Start in the off state: a driver starts a
+    /// stopped machine without asking.
+    pub start: bool,
 }
 
 /// One protocol. A driver is used by one session and may keep state between
@@ -103,6 +120,11 @@ pub trait Writer: Send + 'static {
     fn request_size(&mut self, _size: RemoteSize) -> impl Future<Output = ()> + Send {
         async {}
     }
+
+    /// Hypervisor sessions: power the remote machine on, off or around.
+    fn power(&mut self, _action: PowerAction) -> impl Future<Output = ()> + Send {
+        async {}
+    }
 }
 
 #[cfg(test)]
@@ -118,6 +140,7 @@ mod tests {
             ConnectError::HostKeyChanged,
             ConnectError::Cancelled,
             ConnectError::Unsupported("x".into()),
+            ConnectError::GuestOff,
             ConnectError::Internal("x".into()),
         ] {
             assert!(!e.is_retryable(), "{e:?}");
@@ -135,4 +158,15 @@ mod tests {
             CloseReason::Network(NetworkKind::Dns)
         );
     }
+
+    #[test]
+    fn a_guest_that_is_off_closes_as_a_remote_close_with_a_message() {
+        assert_eq!(
+            ConnectError::GuestOff.close_reason(),
+            CloseReason::RemoteClosed {
+                exit_status: None,
+                message: Some("The guest is off.".into()),
+            }
+        );
+    }
 }
diff --git a/crates/session/src/events.rs b/crates/session/src/events.rs
index 5478d0b..868449e 100644
--- a/crates/session/src/events.rs
+++ b/crates/session/src/events.rs
@@ -27,7 +27,33 @@ pub enum SessionState {
     Connecting,
     Authenticating,
     Connected,
-    Reconnecting { attempt: u32, next_retry_secs: u32 },
+    Reconnecting {
+        attempt: u32,
+        next_retry_secs: u32,
+    },
+    /// The remote machine is switched off (a Proxmox guest after Shut Down or
+    /// Stop). The session doesn't retry; it waits for `Power(Start)` or Close.
+    GuestOff,
+}
+
+/// What the user asks a remote machine's power to do (Proxmox). Mirrored here,
+/// like [`CertificateKind`], so this crate's public types don't name a protocol crate.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum PowerAction {
+    Start,
+    Reboot,
+    Shutdown,
+    Reset,
+    Stop,
+}
+
+/// Whether a remote machine is running, as far as its host says (Proxmox).
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum GuestPower {
+    Running,
+    Stopped,
+    Paused,
+    Unknown,
 }
 
 #[derive(Debug, Clone, Copy, PartialEq, Eq)]
@@ -96,6 +122,10 @@ pub enum CredentialPromptKind {
     PasswordOnly {
         max_len: Option<u8>,
     },
+    /// An API token for a hypervisor (Proxmox). `id_hint`: the token id, when one is known.
+    ApiToken {
+        id_hint: Option<String>,
+    },
 }
 
 /// Why a connection needs the user's one-time approval before it goes ahead.
@@ -206,6 +236,17 @@ pub enum SessionEvent {
         port: u16,
         kind: InsecureKind,
     },
+    /// Asks whether to start a stopped guest before connecting to it (Proxmox);
+    /// answered with `answer_trust`.
+    StartGuestPrompt {
+        prompt_id: u64,
+        name: String,
+    },
+    /// The remote machine's power state, when it changes (Proxmox).
+    GuestStatus {
+        state: GuestPower,
+        uptime_secs: u64,
+    },
     /// The remote desktop has a new size (and the framebuffer a new epoch).
     DesktopResized {
         width: u32,
diff --git a/crates/session/src/lib.rs b/crates/session/src/lib.rs
index 2cecf9a..c749e45 100644
--- a/crates/session/src/lib.rs
+++ b/crates/session/src/lib.rs
@@ -15,9 +15,9 @@ mod vnc;
 
 pub use driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
 pub use events::{
-    CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, InputEvent, InsecureKind,
-    KbdQuestion, MouseButton, NetworkKind, PromptReason, RemoteSize, SessionEvent, SessionState,
-    TermSize, TrustKind,
+    CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, GuestPower, InputEvent,
+    InsecureKind, KbdQuestion, MouseButton, NetworkKind, PowerAction, PromptReason, RemoteSize,
+    SessionEvent, SessionState, TermSize, TrustKind,
 };
 pub use machine::{BACKOFF_SECS, GIVE_UP_AFTER};
 pub use manager::{SessionHandle, SessionManager};
diff --git a/crates/session/src/machine.rs b/crates/session/src/machine.rs
index 887ed2a..ade54c3 100644
--- a/crates/session/src/machine.rs
+++ b/crates/session/src/machine.rs
@@ -7,7 +7,8 @@ use tokio::time::Instant;
 
 use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
 use crate::events::{
-    CloseReason, InputEvent, NetworkKind, RemoteSize, SessionEvent, SessionState, TermSize,
+    CloseReason, InputEvent, NetworkKind, PowerAction, RemoteSize, SessionEvent, SessionState,
+    TermSize,
 };
 use crate::prompts::Prompts;
 use crate::queue::EventQueue;
@@ -18,6 +19,7 @@ pub(crate) enum Command {
     Input(InputEvent),
     Clipboard(String),
     RequestSize(RemoteSize),
+    Power(PowerAction),
     /// Skip the current backoff wait.
     Reconnect,
     Close,
@@ -58,6 +60,7 @@ enum End {
     Exited(Option<u32>),
     Ended(Option<String>),
     Lost,
+    GuestOff,
     Failed(ConnectError),
     UserClosed,
 }
@@ -68,6 +71,7 @@ enum WriteOp {
     Input(InputEvent),
     Clipboard(String),
     RequestSize(RemoteSize),
+    Power(PowerAction),
     Close,
 }
 
@@ -90,6 +94,7 @@ impl WriterTask {
                     WriteOp::Input(event) => writer.input(event).await,
                     WriteOp::Clipboard(text) => writer.send_clipboard(text).await,
                     WriteOp::RequestSize(size) => writer.request_size(size).await,
+                    WriteOp::Power(action) => writer.power(action).await,
                     WriteOp::Close => return writer.close().await,
                 }
             }
@@ -126,7 +131,7 @@ struct Ctl<'a> {
 
 impl Ctl<'_> {
     /// A command while not connected: sizes are kept for the next connection;
-    /// input, clipboard and Reconnect mean nothing yet.
+    /// input, clipboard, power and Reconnect mean nothing yet.
     fn remember(&mut self, cmd: Command) {
         match cmd {
             Command::Resize(size) => self.size = size,
@@ -134,6 +139,7 @@ impl Ctl<'_> {
             Command::Send(_)
             | Command::Input(_)
             | Command::Clipboard(_)
+            | Command::Power(_)
             | Command::Reconnect
             | Command::Close => {}
         }
@@ -157,7 +163,7 @@ pub(crate) async fn run<D: Driver>(
     };
     let events = &shared.events;
     events.push(SessionEvent::State(SessionState::Connecting));
-    let (mut reader, mut writer) = match connect_once(&mut driver, &mut ctl, false).await {
+    let (mut reader, mut writer) = match connect_once(&mut driver, &mut ctl, false, false).await {
         Step::Ready(r, w) => (r, w),
         Step::Failed(e) => {
             events.close(e.close_reason());
@@ -170,7 +176,7 @@ pub(crate) async fn run<D: Driver>(
     };
     events.push(SessionEvent::State(SessionState::Connected));
     loop {
-        match pump(&mut reader, &writer, &mut ctl).await {
+        let step = match pump(&mut reader, &writer, &mut ctl).await {
             End::UserClosed => {
                 writer.close().await;
                 events.close(CloseReason::UserClosed);
@@ -191,13 +197,25 @@ pub(crate) async fn run<D: Driver>(
                 return;
             }
             // Drop the old connection's pending input now.
-            End::Lost => drop(writer),
+            End::Lost => {
+                drop(writer);
+                reconnect(&mut driver, &mut ctl).await
+            }
+            End::GuestOff => {
+                drop(writer);
+                Step::Failed(ConnectError::GuestOff)
+            }
             End::Failed(e) => {
                 events.close(e.close_reason());
                 return;
             }
-        }
-        match reconnect(&mut driver, &mut ctl).await {
+        };
+        // A machine found off, by its reader or by a reconnect, isn't retried.
+        let step = match step {
+            Step::Failed(ConnectError::GuestOff) => guest_off(&mut driver, &mut ctl).await,
+            other => other,
+        };
+        match step {
             Step::Ready(r, w) => {
                 (reader, writer) = (r, w);
                 events.push(SessionEvent::Reconnected { at_ms: now_ms() });
@@ -216,7 +234,12 @@ pub(crate) async fn run<D: Driver>(
 }
 
 /// One attempt, while still obeying Close and remembering Resize.
-async fn connect_once<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>, reconnect: bool) -> Step<D> {
+async fn connect_once<D: Driver>(
+    driver: &mut D,
+    ctl: &mut Ctl<'_>,
+    reconnect: bool,
+    start: bool,
+) -> Step<D> {
     let used = ctl.size;
     let result = {
         let attempt = driver.connect(ConnectCtx {
@@ -225,6 +248,7 @@ async fn connect_once<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>, reconnect: b
             size: used,
             wanted: ctl.wanted,
             reconnect,
+            start,
         });
         tokio::pin!(attempt);
         loop {
@@ -262,6 +286,7 @@ async fn pump<R: Reader>(reader: &mut R, writer: &WriterTask, ctl: &mut Ctl<'_>)
                 ReadEvent::Exited(status) => return End::Exited(status),
                 ReadEvent::Ended(message) => return End::Ended(message),
                 ReadEvent::Lost => return End::Lost,
+                ReadEvent::GuestOff => return End::GuestOff,
                 ReadEvent::Failed(e) => return End::Failed(e),
                 ReadEvent::Event(e) => ctl.shared.events.push(e),
             },
@@ -279,12 +304,63 @@ async fn pump<R: Reader>(reader: &mut R, writer: &WriterTask, ctl: &mut Ctl<'_>)
                     ctl.wanted = Some(size);
                     writer.send(WriteOp::RequestSize(size));
                 }
+                Some(Command::Power(action)) => writer.send(WriteOp::Power(action)),
                 Some(Command::Reconnect) => {}
             },
         }
     }
 }
 
+/// The machine is off: waits, without retrying, for Close or `Power(Start)`.
+/// Start connects as a reconnect would, but starts the machine without
+/// asking; a failure becomes a notice and the wait goes on.
+async fn guest_off<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>) -> Step<D> {
+    ctl.shared
+        .events
+        .push(SessionEvent::State(SessionState::GuestOff));
+    loop {
+        match ctl.cmds.recv().await {
+            None | Some(Command::Close) => return Step::UserClosed,
+            Some(Command::Power(PowerAction::Start)) => {
+                ctl.shared
+                    .events
+                    .push(SessionEvent::State(SessionState::Connecting));
+                match connect_once(driver, ctl, true, true).await {
+                    Step::Failed(e) => {
+                        ctl.shared.events.push(SessionEvent::Notice {
+                            message: failure_message(&e),
+                        });
+                        // Back to the off screen, which Connecting replaced.
+                        ctl.shared
+                            .events
+                            .push(SessionEvent::State(SessionState::GuestOff));
+                    }
+                    other => return other,
+                }
+            }
+            Some(cmd) => ctl.remember(cmd),
+        }
+    }
+}
+
+/// What a failed start says, for the banner. Never contains secrets.
+fn failure_message(e: &ConnectError) -> String {
+    match e {
+        ConnectError::Network(NetworkKind::Dns) => "The server's name couldn't be found.".into(),
+        ConnectError::Network(NetworkKind::Refused) => "The server refused the connection.".into(),
+        ConnectError::Network(NetworkKind::Timeout) => "The server didn't answer in time.".into(),
+        ConnectError::Network(NetworkKind::Unreachable) => "The server can't be reached.".into(),
+        ConnectError::Network(NetworkKind::Lost) => "The connection was lost.".into(),
+        ConnectError::AuthFailed(Some(message)) => message.clone(),
+        ConnectError::AuthFailed(None) => "The server refused the sign-in.".into(),
+        ConnectError::TrustRejected => "The server wasn't trusted.".into(),
+        ConnectError::HostKeyChanged => "The server's identity changed.".into(),
+        ConnectError::Unsupported(what) | ConnectError::Internal(what) => what.clone(),
+        ConnectError::Cancelled => "Starting was cancelled.".into(),
+        ConnectError::GuestOff => "The guest is still off.".into(),
+    }
+}
+
 /// Retries with backoff until connected, a non-network failure, Close, or
 /// [`GIVE_UP_AFTER`].
 async fn reconnect<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>) -> Step<D> {
@@ -318,7 +394,7 @@ async fn reconnect<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>) -> Step<D> {
                 },
             }
         }
-        match connect_once(driver, ctl, true).await {
+        match connect_once(driver, ctl, true, false).await {
             Step::Failed(e) if e.is_retryable() => continue,
             other => return other,
         }
diff --git a/crates/session/src/manager.rs b/crates/session/src/manager.rs
index cc8f46f..1700e98 100644
--- a/crates/session/src/manager.rs
+++ b/crates/session/src/manager.rs
@@ -5,7 +5,7 @@ use tokio::sync::{mpsc, watch};
 
 use crate::driver::Driver;
 use crate::events::{
-    CloseReason, CredentialAnswer, InputEvent, RemoteSize, SessionEvent, TermSize,
+    CloseReason, CredentialAnswer, InputEvent, PowerAction, RemoteSize, SessionEvent, TermSize,
 };
 use crate::machine::{run, Command, Shared};
 use crate::prompts::Prompts;
@@ -122,6 +122,12 @@ impl SessionHandle {
         let _ = self.cmds.send(Command::RequestSize(size));
     }
 
+    /// Powers the remote machine on, off or around (Proxmox). From the off
+    /// state, `Start` starts it and reconnects.
+    pub fn power(&self, action: PowerAction) {
+        let _ = self.cmds.send(Command::Power(action));
+    }
+
     /// Skips the current wait between reconnect attempts.
     pub fn reconnect(&self) {
         let _ = self.cmds.send(Command::Reconnect);
diff --git a/crates/session/src/prompts.rs b/crates/session/src/prompts.rs
index 1c1280a..6612df7 100644
--- a/crates/session/src/prompts.rs
+++ b/crates/session/src/prompts.rs
@@ -146,6 +146,18 @@ impl Prompts {
         rx.await.unwrap_or(false)
     }
 
+    /// Asks whether to start a stopped guest (Proxmox). Answered like a trust
+    /// prompt; `false` if declined or the prompt went away.
+    pub async fn start_guest(&self, name: String) -> bool {
+        let (tx, rx) = oneshot::channel();
+        let reg = self.register(Pending::Trust(tx));
+        self.queue.push(SessionEvent::StartGuestPrompt {
+            prompt_id: reg.id,
+            name,
+        });
+        rx.await.unwrap_or(false)
+    }
+
     /// `None` if cancelled.
     pub async fn credential(&self, req: CredentialRequest) -> Option<CredentialAnswer> {
         let (tx, rx) = oneshot::channel();
@@ -361,6 +373,24 @@ mod tests {
         assert!(waiter.await.unwrap());
     }
 
+    #[tokio::test]
+    async fn a_start_guest_prompt_is_answered_like_trust() {
+        let (queue, prompts) = setup();
+        for answer in [true, false] {
+            let waiter = tokio::spawn({
+                let prompts = prompts.clone();
+                async move { prompts.start_guest("web-01".into()).await }
+            });
+            let SessionEvent::StartGuestPrompt { prompt_id, name } = queue.next().await else {
+                panic!("expected a start-guest prompt");
+            };
+            assert_eq!(name, "web-01");
+            prompts.answer_trust(prompt_id, answer);
+            assert_eq!(waiter.await.unwrap(), answer);
+        }
+        assert_eq!(prompts.pending_count(), 0);
+    }
+
     #[tokio::test]
     async fn a_dropped_waiter_forgets_its_prompt() {
         let (_queue, prompts) = setup();
diff --git a/crates/session/tests/machine.rs b/crates/session/tests/machine.rs
index db19d39..1879fd9 100644
--- a/crates/session/tests/machine.rs
+++ b/crates/session/tests/machine.rs
@@ -6,9 +6,9 @@ use std::sync::{Arc, Mutex};
 use std::time::Duration;
 
 use halo_session::{
-    CloseReason, ConnectCtx, ConnectError, Driver, InputEvent, MouseButton, NetworkKind, ReadEvent,
-    Reader, RemoteSize, SessionEvent, SessionHandle, SessionManager, SessionState, TermSize,
-    TrustKind, TrustRequest, Writer,
+    CloseReason, ConnectCtx, ConnectError, Driver, InputEvent, MouseButton, NetworkKind,
+    PowerAction, ReadEvent, Reader, RemoteSize, SessionEvent, SessionHandle, SessionManager,
+    SessionState, TermSize, TrustKind, TrustRequest, Writer,
 };
 use tokio::sync::{mpsc, Notify};
 use tokio::time::{timeout, Instant};
@@ -82,8 +82,9 @@ impl Driver for Fake {
         let wanted = ctx.wanted.map_or(String::new(), |s| {
             format!(" wanted={}x{}@{}", s.width, s.height, s.scale_percent)
         });
+        let start = if ctx.start { " start=true" } else { "" };
         w.log.lock().unwrap().push(format!(
-            "connect {}x{} reconnect={}{wanted}",
+            "connect {}x{} reconnect={}{wanted}{start}",
             ctx.size.cols, ctx.size.rows, ctx.reconnect
         ));
         // An empty script keeps failing, like an unreachable server.
@@ -169,6 +170,10 @@ impl Writer for FakeWriter {
             size.width, size.height, size.scale_percent
         ));
     }
+
+    async fn power(&mut self, action: PowerAction) {
+        self.0.log.lock().unwrap().push(format!("power {action:?}"));
+    }
 }
 
 impl Drop for FakeWriter {
@@ -737,3 +742,199 @@ async fn the_requested_size_is_asked_again_after_a_reconnect() {
         ]
     );
 }
+
+fn guest_off() -> SessionEvent {
+    SessionEvent::State(SessionState::GuestOff)
+}
+
+#[tokio::test(start_paused = true)]
+async fn power_goes_to_the_writer_while_connected() {
+    let m = manager();
+    let world = World::new(&[Attempt::Ok]);
+    let h = open(&m, &world);
+    assert_eq!(next_state(&h).await, connecting());
+    assert_eq!(next_state(&h).await, connected());
+    h.power(PowerAction::Reboot);
+    h.send(b"after".to_vec());
+    h.power(PowerAction::Shutdown);
+    settle().await;
+    assert_eq!(
+        world.log()[1..],
+        ["power Reboot", "write after", "power Shutdown"]
+    );
+}
+
+#[tokio::test(start_paused = true)]
+async fn a_guest_switched_off_waits_and_close_ends_it() {
+    let m = manager();
+    let world = World::new(&[Attempt::Ok]);
+    let h = open(&m, &world);
+    assert_eq!(next_state(&h).await, connecting());
+    assert_eq!(next_state(&h).await, connected());
+    world.feed(ReadEvent::GuestOff);
+    assert_eq!(next_state(&h).await, guest_off());
+    // No retry, however long it waits.
+    tokio::time::sleep(Duration::from_secs(600)).await;
+    assert_eq!(world.connects(), 1);
+    assert_eq!(world.writers_dropped.load(Ordering::SeqCst), 1);
+    // Commands that mean nothing while off are ignored; other power actions too.
+    h.power(PowerAction::Reboot);
+    h.reconnect();
+    h.send(b"x".to_vec());
+    h.close();
+    assert_eq!(
+        next_state(&h).await,
+        SessionEvent::Closed(CloseReason::UserClosed)
+    );
+    assert_eq!(world.connects(), 1);
+    assert!(!world.log().iter().any(|l| l.starts_with("power")));
+}
+
+#[tokio::test(start_paused = true)]
+async fn a_reconnect_that_finds_the_guest_off_waits_instead_of_closing() {
+    let m = manager();
+    let world = World::new(&[Attempt::Ok, Attempt::Fail(ConnectError::GuestOff)]);
+    let h = open(&m, &world);
+    assert_eq!(next_state(&h).await, connecting());
+    assert_eq!(next_state(&h).await, connected());
+    world.feed(ReadEvent::Lost);
+    assert!(matches!(
+        next_state(&h).await,
+        SessionEvent::State(SessionState::Reconnecting { .. })
+    ));
+    assert_eq!(next_state(&h).await, guest_off());
+    tokio::time::sleep(Duration::from_secs(600)).await;
+    assert_eq!(world.connects(), 2);
+    h.close();
+    assert_eq!(
+        next_state(&h).await,
+        SessionEvent::Closed(CloseReason::UserClosed)
+    );
+}
+
+#[tokio::test(start_paused = true)]
+async fn start_from_the_off_state_reconnects_with_start_set() {
+    let m = manager();
+    let world = World::new(&[Attempt::Ok, Attempt::Ok]);
+    let h = open(&m, &world);
+    assert_eq!(next_state(&h).await, connecting());
+    assert_eq!(next_state(&h).await, connected());
+    world.feed(ReadEvent::GuestOff);
+    assert_eq!(next_state(&h).await, guest_off());
+    h.power(PowerAction::Start);
+    assert_eq!(next_state(&h).await, connecting());
+    assert!(matches!(
+        next_state(&h).await,
+        SessionEvent::Reconnected { .. }
+    ));
+    assert_eq!(next_state(&h).await, connected());
+    assert_eq!(
+        world.log(),
+        vec![
+            "connect 80x24 reconnect=false",
+            "connect 80x24 reconnect=true start=true",
+        ]
+    );
+    // The new connection works as usual.
+    h.power(PowerAction::Stop);
+    settle().await;
+    assert_eq!(world.log().last().map(String::as_str), Some("power Stop"));
+}
+
+#[tokio::test(start_paused = true)]
+async fn a_failed_start_says_why_and_stays_off() {
+    let m = manager();
+    let world = World::new(&[
+        Attempt::Ok,
+        Attempt::Fail(ConnectError::AuthFailed(Some("Token rejected".into()))),
+        Attempt::Fail(ConnectError::Network(NetworkKind::Timeout)),
+        Attempt::Ok,
+    ]);
+    let h = open(&m, &world);
+    assert_eq!(next_state(&h).await, connecting());
+    assert_eq!(next_state(&h).await, connected());
+    world.feed(ReadEvent::GuestOff);
+    assert_eq!(next_state(&h).await, guest_off());
+    h.power(PowerAction::Start);
+    assert_eq!(h.next_event().await, connecting());
+    assert_eq!(
+        h.next_event().await,
+        SessionEvent::Notice {
+            message: "Token rejected".into()
+        }
+    );
+    // The off screen comes back, and no retry follows.
+    assert_eq!(h.next_event().await, guest_off());
+    tokio::time::sleep(Duration::from_secs(600)).await;
+    assert_eq!(world.connects(), 2);
+    // A second failure is no different, and a later Start can still work.
+    h.power(PowerAction::Start);
+    assert_eq!(h.next_event().await, connecting());
+    assert!(matches!(h.next_event().await, SessionEvent::Notice { .. }));
+    assert_eq!(h.next_event().await, guest_off());
+    h.power(PowerAction::Start);
+    assert_eq!(next_state(&h).await, connecting());
+    assert!(matches!(
+        next_state(&h).await,
+        SessionEvent::Reconnected { .. }
+    ));
+    assert_eq!(next_state(&h).await, connected());
+}
+
+#[tokio::test(start_paused = true)]
+async fn close_while_starting_closes() {
+    let m = manager();
+    let world = World::new(&[Attempt::Ok, Attempt::AskTrust]);
+    let h = open(&m, &world);
+    assert_eq!(next_state(&h).await, connecting());
+    assert_eq!(next_state(&h).await, connected());
+    world.feed(ReadEvent::GuestOff);
+    assert_eq!(next_state(&h).await, guest_off());
+    h.power(PowerAction::Start);
+    assert!(matches!(
+        h.next_event().await,
+        SessionEvent::State(SessionState::Connecting)
+    ));
+    assert!(matches!(
+        h.next_event().await,
+        SessionEvent::TrustPrompt { .. }
+    ));
+    h.close();
+    assert_eq!(
+        next_state(&h).await,
+        SessionEvent::Closed(CloseReason::UserClosed)
+    );
+}
+
+#[tokio::test(start_paused = true)]
+async fn sizes_asked_for_while_off_are_used_by_the_start() {
+    let m = manager();
+    let world = World::new(&[Attempt::Ok, Attempt::Ok]);
+    let h = open(&m, &world);
+    assert_eq!(next_state(&h).await, connecting());
+    assert_eq!(next_state(&h).await, connected());
+    world.feed(ReadEvent::GuestOff);
+    assert_eq!(next_state(&h).await, guest_off());
+    h.resize(TermSize::new(100, 30));
+    h.request_size(RemoteSize {
+        width: 1024,
+        height: 768,
+        scale_percent: 100,
+    });
+    h.power(PowerAction::Start);
+    assert_eq!(next_state(&h).await, connecting());
+    assert!(matches!(
+        next_state(&h).await,
+        SessionEvent::Reconnected { .. }
+    ));
+    assert_eq!(next_state(&h).await, connected());
+    settle().await;
+    assert_eq!(
+        world.log(),
+        vec![
+            "connect 80x24 reconnect=false",
+            "connect 100x30 reconnect=true wanted=1024x768@100 start=true",
+            "size 1024x768@100",
+        ]
+    );
+}
````

- [ ] **Step 2: Run this task's tests.**

```bash
cargo test -p halo-session -p halo-ffi --locked
```

Expected: all pass, including the machine tests for each off-state path.

- [ ] **Step 3: Gate.** Run the per-task gate (Global Constraints). Expected: 653 tests pass, none fail.

- [ ] **Step 4: Commit.** Stage every file in **Files** (and `Cargo.lock` if it changed), then commit with this message, ending with your session's attribution line:

```text
feat(session): add the guest-off state, start prompt and power commands

Generic session machinery for a hypervisor-backed console. A reader's
GuestOff, or a reconnect that ends in ConnectError::GuestOff, moves the
session to SessionState::GuestOff, where it waits without retrying for
Close or Power(Start). Start reconnects with ConnectCtx.start set, so a
driver starts the machine without asking; a failed start sends a Notice
and returns to the off state.

Adds Command::Power routed to Writer::power while connected,
Prompts::start_guest, StartGuestPrompt and GuestStatus events, the
ApiToken credential prompt kind, and the FFI mirrors. PowerAction and
GuestPower are session's own enums, as CertificateKind is, so the
session's public types name no protocol crate.
```


---

### Task 8: Session layer — `ProxmoxDriver`

**Files:**
- Create: `crates/session/src/proxmox.rs`, `crates/session/tests/proxmox.rs`
- Modify: `Cargo.lock`, `crates/proto-proxmox/src/api.rs`, `crates/proto-proxmox/src/ws.rs`, `crates/proxmox-testserver/src/lib.rs`, `crates/session/Cargo.toml`, `crates/session/src/lib.rs`, `crates/session/src/vnc.rs`

**Interfaces:**
- **Consumes:** Tasks 6 and 7.
- **Produces** (`halo_session`):
  - `ProxmoxEnvironment { resolve() -> Result<ProxmoxTarget, EnvError>, pinned_cert, pin_cert, save_typed(&ApiToken) }`.
  - `ProxmoxTarget { host, port, guest: Option<ProxmoxGuestTarget>, token: Option<ApiToken>, view_only, save: SaveOffer }`, `ProxmoxGuestTarget { guest: GuestRef, name }`; `GuestRef`, `GuestKind` (proto's `Kind`) and `ApiToken` re-exported.
  - `ProxmoxDriver::new(env, fb, open: RemoteSize)` (`open` sizes a container's console when no size was asked for), `.with_limits(ProxmoxLimits { start: 60 s, shutdown: 120 s, other: 30 s, poll: 1 s, restart_grace: 120 s })`; `ProxmoxReader`, `ProxmoxWriter`.
  - The `ApiToken` prompt's answer: `username` is the token ID, `secret` the token secret.

Spec §7.1–§7.3. Certificate trust is RDP's: accepted in the session, pinned, or trusted by the system with a matching name; otherwise a prompt, and a reconnect never prompts. The token loop is VNC's. The VNC reader and writer come from a helper factored out of `vnc.rs`, with VNC's behaviour unchanged. Spec §13 records three changes:
- a pending power action holds back a dropped console until its result;
- a 120 s restart window after Reboot or Reset makes a reconnect that finds the guest stopped retry rather than show it off;
- a Start waits on its task before polling.

The task also makes two `proto-proxmox` futures `Send` (no behaviour change) and adds `Script.reboot_stopped_gap` to the test server.

- [ ] **Step 1: Apply the change.** Save this diff to `task-8.diff` and run `git apply task-8.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index d1809ed..fef0609 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1667,9 +1667,11 @@ name = "halo-session"
 version = "0.1.0"
 dependencies = [
  "halo-framebuffer",
+ "halo-proto-proxmox",
  "halo-proto-rdp",
  "halo-proto-ssh",
  "halo-proto-vnc",
+ "halo-proxmox-testserver",
  "halo-rdp-testserver",
  "halo-ssh-testserver",
  "halo-vnc-testserver",
diff --git a/crates/proto-proxmox/src/api.rs b/crates/proto-proxmox/src/api.rs
index f268a8a..4bf40e0 100644
--- a/crates/proto-proxmox/src/api.rs
+++ b/crates/proto-proxmox/src/api.rs
@@ -253,14 +253,19 @@ impl Api {
         guest: &GuestRef,
         size: Option<(u32, u32)>,
     ) -> Result<VncProxy, ProxmoxError> {
-        let mut form = form_urlencoded::Serializer::new(String::new());
-        form.append_pair("websocket", "1");
-        if let (Kind::Lxc, Some((width, height))) = (guest.kind, size) {
-            form.append_pair("width", &width.clamp(WIDTH.0, WIDTH.1).to_string());
-            form.append_pair("height", &height.clamp(HEIGHT.0, HEIGHT.1).to_string());
-        }
+        // Finished before the await: the serializer isn't `Send`, and the
+        // session driver's future must be.
+        let body = {
+            let mut form = form_urlencoded::Serializer::new(String::new());
+            form.append_pair("websocket", "1");
+            if let (Kind::Lxc, Some((width, height))) = (guest.kind, size) {
+                form.append_pair("width", &width.clamp(WIDTH.0, WIDTH.1).to_string());
+                form.append_pair("height", &height.clamp(HEIGHT.0, HEIGHT.1).to_string());
+            }
+            form.finish()
+        };
         let path = format!("{}/vncproxy", guest_path(guest));
-        parse_vncproxy(&self.call(Method::POST, &path, Some(form.finish())).await?)
+        parse_vncproxy(&self.call(Method::POST, &path, Some(body)).await?)
     }
 
     /// `GET /cluster/resources?type=vm`: the VMs and containers, templates left out.
diff --git a/crates/proto-proxmox/src/ws.rs b/crates/proto-proxmox/src/ws.rs
index a1182be..4f1c130 100644
--- a/crates/proto-proxmox/src/ws.rs
+++ b/crates/proto-proxmox/src/ws.rs
@@ -180,9 +180,13 @@ pub async fn connect_console(
     proxy: &VncProxy,
 ) -> Result<WsStream<TlsStream>, ProxmoxError> {
     let tls = api.connect().await?;
-    let mut query = form_urlencoded::Serializer::new(String::new());
-    query.append_pair("port", &proxy.port.to_string());
-    query.append_pair("vncticket", proxy.ticket.as_str());
+    // Built before any later await: the serializer isn't `Send`. It holds the ticket.
+    let query = Zeroizing::new({
+        let mut query = form_urlencoded::Serializer::new(String::new());
+        query.append_pair("port", &proxy.port.to_string());
+        query.append_pair("vncticket", proxy.ticket.as_str());
+        query.finish()
+    });
     let host = api.host();
     let host = if host.contains(':') && !host.starts_with('[') {
         format!("[{host}]")
@@ -196,7 +200,7 @@ pub async fn connect_console(
         form_urlencoded::byte_serialize(guest.node.as_bytes()).collect::<String>(),
         guest.kind.path_segment(),
         guest.vmid,
-        query.finish()
+        query.as_str()
     ));
     let mut request = uri
         .as_str()
diff --git a/crates/proxmox-testserver/src/lib.rs b/crates/proxmox-testserver/src/lib.rs
index f47b420..8a78944 100644
--- a/crates/proxmox-testserver/src/lib.rs
+++ b/crates/proxmox-testserver/src/lib.rs
@@ -92,6 +92,10 @@ pub struct Script {
     pub ignore_shutdown: bool,
     /// A reboot cuts the guest's console WebSockets (containers do).
     pub drop_ws_on_reboot: bool,
+    /// A reboot's task ends at once, but the guest then reports stopped (and
+    /// its console is cut) for this long before it runs again, as a real
+    /// reboot is a shutdown plus a start. Zero: the reboot is instant.
+    pub reboot_stopped_gap: Duration,
     /// `vncproxy` leaves out `password`, like a release before it was added.
     pub omit_password: bool,
     /// Power tasks end with this exit status instead of `OK` and change
@@ -936,6 +940,7 @@ impl Job {
         let exit = self.script.task_exit_status.clone();
         if exit.is_none() {
             let mut stopped = false;
+            let mut gap = false;
             {
                 let mut guests = lock(&state.guests);
                 if let Some(g) = guests
@@ -943,6 +948,11 @@ impl Job {
                     .find(|g| g.vmid == self.vmid && g.kind == self.kind)
                 {
                     match self.action.as_str() {
+                        "reboot" if !self.script.reboot_stopped_gap.is_zero() => {
+                            g.power = Power::Stopped;
+                            stopped = true;
+                            gap = true;
+                        }
                         "start" | "reboot" | "reset" => {
                             g.power = Power::Running;
                             g.restart();
@@ -957,6 +967,22 @@ impl Job {
             if stopped || (self.action == "reboot" && self.script.drop_ws_on_reboot) {
                 state.drop_sockets(self.kind, self.vmid);
             }
+            if gap {
+                let state = state.clone();
+                let (kind, vmid, wait) = (self.kind, self.vmid, self.script.reboot_stopped_gap);
+                tokio::spawn(async move {
+                    tokio::time::sleep(wait).await;
+                    if let Some(g) = lock(&state.guests)
+                        .iter_mut()
+                        .find(|g| g.vmid == vmid && g.kind == kind)
+                    {
+                        if g.power == Power::Stopped {
+                            g.power = Power::Running;
+                            g.restart();
+                        }
+                    }
+                });
+            }
         }
         if let Some(t) = lock(&state.tasks).get_mut(&self.upid) {
             t.exit_status = Some(exit.unwrap_or_else(|| "OK".into()));
diff --git a/crates/session/Cargo.toml b/crates/session/Cargo.toml
index ff0ab8d..377bac2 100644
--- a/crates/session/Cargo.toml
+++ b/crates/session/Cargo.toml
@@ -9,6 +9,7 @@ publish.workspace = true
 halo-proto-ssh.workspace = true
 halo-proto-vnc.workspace = true
 halo-proto-rdp.workspace = true
+halo-proto-proxmox.workspace = true
 halo-framebuffer.workspace = true
 tokio.workspace = true
 thiserror.workspace = true
@@ -18,4 +19,5 @@ zeroize.workspace = true
 halo-ssh-testserver.workspace = true
 halo-vnc-testserver.workspace = true
 halo-rdp-testserver.workspace = true
+halo-proxmox-testserver.workspace = true
 tokio = { workspace = true, features = ["test-util"] }
diff --git a/crates/session/src/lib.rs b/crates/session/src/lib.rs
index c749e45..3cb1b36 100644
--- a/crates/session/src/lib.rs
+++ b/crates/session/src/lib.rs
@@ -1,6 +1,6 @@
 //! Halo's session layer: one task per open connection, a pulled event stream
 //! for the UI, prompts, reconnects. Protocol-agnostic behind [`Driver`]; SSH
-//! and VNC / Screen Sharing drivers.
+//! VNC / Screen Sharing, RDP and Proxmox drivers.
 #![forbid(unsafe_code)]
 
 mod driver;
@@ -8,6 +8,7 @@ mod events;
 mod machine;
 mod manager;
 mod prompts;
+mod proxmox;
 mod queue;
 mod rdp;
 mod ssh;
@@ -22,6 +23,10 @@ pub use events::{
 pub use machine::{BACKOFF_SECS, GIVE_UP_AFTER};
 pub use manager::{SessionHandle, SessionManager};
 pub use prompts::{CertificateRequest, CredentialRequest, Prompts, TrustRequest};
+pub use proxmox::{
+    ApiToken, GuestKind, GuestRef, ProxmoxDriver, ProxmoxEnvironment, ProxmoxGuestTarget,
+    ProxmoxLimits, ProxmoxReader, ProxmoxTarget, ProxmoxWriter,
+};
 pub use queue::{EventQueue, MAX_BACKLOG, OUTPUT_CHUNK};
 pub use rdp::{
     Audio, PinnedCertInfo, RdpDriver, RdpEnvironment, RdpOpen, RdpSessionReader, RdpSessionWriter,
diff --git a/crates/session/src/proxmox.rs b/crates/session/src/proxmox.rs
new file mode 100644
index 0000000..3a2fcda
--- /dev/null
+++ b/crates/session/src/proxmox.rs
@@ -0,0 +1,901 @@
+//! Proxmox VE consoles for the session layer (spec §7): the server's
+//! certificate is trusted first, then the API token signs in, a stopped guest
+//! is started on request, and the guest's VNC console is opened over a
+//! WebSocket. Power actions run as one-off API calls beside the console.
+
+use std::collections::VecDeque;
+use std::sync::atomic::{AtomicU32, Ordering};
+use std::sync::{Arc, Mutex};
+use std::time::Duration;
+
+use halo_framebuffer::Framebuffer;
+use halo_proto_proxmox::model::{GuestState, GuestStatus, TaskState};
+use halo_proto_proxmox::{tls, ws, Api, ProxmoxError};
+use halo_proto_vnc::messages::SEC_VNC;
+use halo_proto_vnc::{connect_stream, VncError};
+use tokio::sync::mpsc;
+use tokio::time::Instant;
+
+pub use halo_proto_proxmox::model::{GuestRef, Kind as GuestKind};
+pub use halo_proto_proxmox::ApiToken;
+
+use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
+use crate::events::{
+    CertificateKind, CredentialPromptKind, GuestPower, InputEvent, NetworkKind, PowerAction,
+    PromptReason, RemoteSize, SessionEvent, SessionState, TermSize,
+};
+use crate::prompts::{CertificateRequest, CredentialRequest};
+use crate::rdp::PinnedCertInfo;
+use crate::ssh::{notice_text, EnvError, SaveOffer};
+use crate::vnc::{from_vnc, server_message, start_session, VncSessionReader, VncSessionWriter};
+use halo_proto_rdp::CertInfo;
+
+/// How long the TLS connection, the console's upgrade and the VNC greeting may take.
+const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
+
+/// A host and port: typed tokens and accepted certificates belong to one server.
+type Server = (String, u16);
+
+/// The guest a computer opens, and the name to show for it.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct ProxmoxGuestTarget {
+    pub guest: GuestRef,
+    /// Display only, from the picker; the guest's own name wins when Proxmox gives one.
+    pub name: Option<String>,
+}
+
+/// Everything one connect attempt needs, resolved from the vault.
+#[derive(Debug, Clone)]
+pub struct ProxmoxTarget {
+    pub host: String,
+    pub port: u16,
+    /// `None` until the user has chosen a guest.
+    pub guest: Option<ProxmoxGuestTarget>,
+    /// The saved API token, if any.
+    pub token: Option<ApiToken>,
+    /// No input or clipboard is sent.
+    pub view_only: bool,
+    pub save: SaveOffer,
+}
+
+/// The vault, as seen by a Proxmox session.
+pub trait ProxmoxEnvironment: Send + Sync + 'static {
+    /// Re-read before every attempt, so edits apply on the next reconnect.
+    fn resolve(&self) -> Result<ProxmoxTarget, EnvError>;
+    fn pinned_cert(&self, host: &str, port: u16) -> Result<Option<PinnedCertInfo>, EnvError>;
+    /// Pins `cert` for this server, replacing any pin.
+    fn pin_cert(&self, host: &str, port: u16, cert: &CertInfo) -> Result<(), EnvError>;
+    /// Called after a successful sign-in, only when the user chose "Save".
+    fn save_typed(&self, typed: &ApiToken) -> Result<(), EnvError>;
+}
+
+/// How long the driver waits for things. The defaults are the spec's; tests
+/// shorten them.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct ProxmoxLimits {
+    /// For a stopped guest to run after Start.
+    pub start: Duration,
+    /// For a Shut Down to finish.
+    pub shutdown: Duration,
+    /// For any other power action to finish.
+    pub other: Duration,
+    /// Between questions to Proxmox while waiting.
+    pub poll: Duration,
+    /// After this session's Reboot or Reset, how long a reconnect that finds
+    /// the guest stopped keeps retrying instead of giving up to the off state
+    /// (a reboot is a shutdown plus a start, so it shows stopped for a while).
+    pub restart_grace: Duration,
+}
+
+/// When this session's Reboot or Reset stops being a good reason for a guest
+/// to look stopped. Shared by the driver (reconnects) and the writer (actions).
+type Restarting = Arc<Mutex<Option<Instant>>>;
+
+impl Default for ProxmoxLimits {
+    fn default() -> Self {
+        Self {
+            start: Duration::from_secs(60),
+            shutdown: Duration::from_secs(120),
+            other: Duration::from_secs(30),
+            poll: Duration::from_secs(1),
+            restart_grace: Duration::from_secs(120),
+        }
+    }
+}
+
+/// Proxmox VE consoles for the session layer. Owns the session's framebuffer,
+/// which reconnects keep, and remembers what the user typed and accepted so
+/// reconnects never ask again.
+pub struct ProxmoxDriver<E: ProxmoxEnvironment> {
+    env: Arc<E>,
+    fb: Arc<Framebuffer>,
+    /// The size a container's console opens at when the app hasn't asked for another.
+    open: RemoteSize,
+    limits: ProxmoxLimits,
+    /// What the user typed (never a saved token, which is read afresh for
+    /// every attempt so edits apply).
+    typed: Option<(Server, ApiToken)>,
+    /// The certificate accepted in this session, whatever the vault says.
+    accepted: Option<(Server, CertInfo)>,
+    cached: Option<ProxmoxTarget>,
+    restarting: Restarting,
+}
+
+impl<E: ProxmoxEnvironment> ProxmoxDriver<E> {
+    /// `open`: the view's size, for a container's console (VMs keep their own).
+    pub fn new(env: Arc<E>, fb: Arc<Framebuffer>, open: RemoteSize) -> Self {
+        Self {
+            env,
+            fb,
+            open,
+            limits: ProxmoxLimits::default(),
+            typed: None,
+            accepted: None,
+            cached: None,
+            restarting: Arc::new(Mutex::new(None)),
+        }
+    }
+
+    pub fn with_limits(mut self, limits: ProxmoxLimits) -> Self {
+        self.limits = limits;
+        self
+    }
+
+    /// `Ok(())` when the certificate is already trusted; otherwise how to ask.
+    fn known(&mut self, target: &ProxmoxTarget, cert: &CertInfo) -> Result<(), CertificateKind> {
+        let server = server_of(target);
+        let earlier = self.accepted.as_ref().filter(|(s, _)| *s == server);
+        if earlier.is_some_and(|(_, c)| c.sha256 == cert.sha256) {
+            return Ok(());
+        }
+        // A certificate that differs from one accepted earlier in this session
+        // is a change, whatever the vault says (it may be locked).
+        let session_change = earlier.map(|(_, old)| CertificateKind::Changed {
+            old_sha256: old.sha256.clone(),
+            old_not_after_ms: old.not_after_ms,
+        });
+        match self.env.pinned_cert(&target.host, target.port) {
+            Ok(Some(pin)) if pin.sha256 == cert.sha256 => {
+                self.accepted = Some((server, cert.clone()));
+                Ok(())
+            }
+            Ok(Some(pin)) => Err(CertificateKind::Changed {
+                old_sha256: pin.sha256,
+                old_not_after_ms: pin.not_after_ms,
+            }),
+            Ok(None) | Err(_) => Err(session_change.unwrap_or(CertificateKind::New)),
+        }
+    }
+
+    /// Looks at the server's certificate and makes sure it is trusted, asking
+    /// if needed; returns its fingerprint, which every later call must
+    /// present. Nothing is sent and no connection is held while the user decides.
+    async fn trust(
+        &mut self,
+        ctx: &ConnectCtx<'_>,
+        target: &ProxmoxTarget,
+    ) -> Result<String, ConnectError> {
+        let (tls, cert, presented) =
+            tls::open_presented(&target.host, target.port, CONNECT_TIMEOUT, None)
+                .await
+                .map_err(|e| from_proxmox(&e))?;
+        drop(tls);
+        let kind = match self.known(target, &cert) {
+            Ok(()) => return Ok(cert.sha256),
+            Err(kind) => kind,
+        };
+        let trusted_by_system = tls::check_system_trust(&presented, &target.host).await;
+        if trusted_by_system && cert.name_matches {
+            self.accepted = Some((server_of(target), cert.clone()));
+            return Ok(cert.sha256);
+        }
+        // A reconnect never asks.
+        if ctx.reconnect {
+            return Err(match kind {
+                CertificateKind::New => ConnectError::TrustRejected,
+                CertificateKind::Changed { .. } => ConnectError::HostKeyChanged,
+            });
+        }
+        let trusted = ctx
+            .prompts
+            .certificate(CertificateRequest {
+                host: target.host.clone(),
+                port: target.port,
+                sha256: cert.sha256.clone(),
+                subject: cert.subject.clone(),
+                issuer: cert.issuer.clone(),
+                not_before_ms: cert.not_before_ms,
+                not_after_ms: cert.not_after_ms,
+                trusted_by_system,
+                name_matches: cert.name_matches,
+                kind,
+            })
+            .await;
+        if !trusted {
+            return Err(ConnectError::TrustRejected);
+        }
+        if let Err(e) = self.env.pin_cert(&target.host, target.port, &cert) {
+            ctx.events.push(SessionEvent::Notice {
+                message: notice_text("remember this certificate", &e),
+            });
+        }
+        self.accepted = Some((server_of(target), cert.clone()));
+        Ok(cert.sha256)
+    }
+
+    /// Asks Proxmox for the guest's status, which signs the token in. A
+    /// rejected token is asked for again (never on a reconnect); a typed one is
+    /// remembered for the session and saved if the user said so.
+    async fn sign_in(
+        &mut self,
+        ctx: &ConnectCtx<'_>,
+        target: &ProxmoxTarget,
+        guest: &ProxmoxGuestTarget,
+        sha256: &str,
+    ) -> Result<(Api, GuestStatus), ConnectError> {
+        let server = server_of(target);
+        let mut next = self
+            .typed
+            .as_ref()
+            .filter(|(s, _)| *s == server)
+            .map(|(_, token)| token.clone())
+            .or_else(|| target.token.clone());
+        let mut reason = PromptReason::Missing;
+        let mut rejected = false;
+        loop {
+            let (token, typed, save) = match next.take() {
+                Some(token) => (token, false, false),
+                // A reconnect never prompts.
+                None if ctx.reconnect => {
+                    return Err(ConnectError::AuthFailed(Some(
+                        if rejected {
+                            "The API token was rejected."
+                        } else {
+                            "There is no API token for this server."
+                        }
+                        .into(),
+                    )))
+                }
+                None => {
+                    let answer = ctx
+                        .prompts
+                        .credential(CredentialRequest {
+                            kind: CredentialPromptKind::ApiToken {
+                                id_hint: target.token.as_ref().map(|t| t.id.clone()),
+                            },
+                            reason,
+                            can_save: target.save.can_save,
+                            saving_replaces: target.save.replaces,
+                            message: None,
+                        })
+                        .await
+                        .ok_or(ConnectError::Cancelled)?;
+                    let token = ApiToken {
+                        id: answer.username,
+                        secret: answer.secret,
+                    };
+                    (token, true, answer.save && target.save.can_save)
+                }
+            };
+            let api = Api::new(
+                target.host.clone(),
+                target.port,
+                token.clone(),
+                sha256.to_owned(),
+            )
+            .with_poll_interval(self.limits.poll);
+            match api.guest_status(&guest.guest).await {
+                Ok(status) => {
+                    if typed && save {
+                        if let Err(e) = self.env.save_typed(&token) {
+                            ctx.events.push(SessionEvent::Notice {
+                                message: notice_text("save the token", &e),
+                            });
+                        }
+                    }
+                    if typed {
+                        self.typed = Some((server, token));
+                    }
+                    return Ok((api, status));
+                }
+                Err(ProxmoxError::Unauthorized) => {
+                    // What failed isn't tried again.
+                    self.typed = None;
+                    reason = PromptReason::Rejected;
+                    rejected = true;
+                }
+                Err(e) => return Err(from_status(&e, &guest.guest)),
+            }
+        }
+    }
+
+    fn set_restarting(&self, until: Option<Instant>) {
+        *self.restarting.lock().unwrap_or_else(|e| e.into_inner()) = until;
+    }
+
+    /// Whether this session's reboot is still a reason for the guest to be
+    /// stopped; an expired window is cleared.
+    fn restarting_now(&self) -> bool {
+        let mut until = self.restarting.lock().unwrap_or_else(|e| e.into_inner());
+        match *until {
+            Some(t) if Instant::now() < t => true,
+            _ => {
+                *until = None;
+                false
+            }
+        }
+    }
+
+    /// Starts the stopped guest and waits until it runs.
+    async fn start(&self, api: &Api, guest: &GuestRef, name: &str) -> Result<(), ConnectError> {
+        let limit = self.limits.start;
+        let deadline = Instant::now() + limit;
+        let too_slow = || ConnectError::Internal(format!("{name} didn't start in time."));
+        let upid = api
+            .power(guest, PowerAction::Start.into())
+            .await
+            .map_err(|e| start_error(&e, name))?;
+        match api.wait_task(&guest.node, &upid, limit).await {
+            Ok(TaskState::Stopped {
+                ok: false,
+                exit_status,
+            }) => {
+                return Err(ConnectError::Internal(format!(
+                    "Couldn't start {name}: {}",
+                    short(&exit_status)
+                )))
+            }
+            Ok(_) => {}
+            Err(ProxmoxError::Timeout) => return Err(too_slow()),
+            Err(e) => return Err(start_error(&e, name)),
+        }
+        // The task ends when the guest's process is up; wait for it to say so.
+        loop {
+            match api.guest_status(guest).await {
+                Ok(status) if status.state != GuestState::Stopped => return Ok(()),
+                Ok(_) => {}
+                Err(e) => return Err(start_error(&e, name)),
+            }
+            if Instant::now() + self.limits.poll >= deadline {
+                return Err(too_slow());
+            }
+            tokio::time::sleep(self.limits.poll).await;
+        }
+    }
+}
+
+fn server_of(target: &ProxmoxTarget) -> Server {
+    (target.host.clone(), target.port)
+}
+
+fn power_of(state: &GuestState) -> GuestPower {
+    match state {
+        GuestState::Running => GuestPower::Running,
+        GuestState::Stopped => GuestPower::Stopped,
+        GuestState::Paused => GuestPower::Paused,
+        GuestState::Other(_) => GuestPower::Unknown,
+    }
+}
+
+impl From<PowerAction> for halo_proto_proxmox::model::PowerAction {
+    fn from(action: PowerAction) -> Self {
+        use halo_proto_proxmox::model::PowerAction as P;
+        match action {
+            PowerAction::Start => P::Start,
+            PowerAction::Reboot => P::Reboot,
+            PowerAction::Shutdown => P::Shutdown,
+            PowerAction::Reset => P::Reset,
+            PowerAction::Stop => P::Stop,
+        }
+    }
+}
+
+/// Proxmox's own words, if short and printable; else a plain fallback.
+fn short(message: &str) -> String {
+    server_message(message).unwrap_or_else(|| "Proxmox reported an error".into())
+}
+
+/// The failure for errors that don't depend on what was being asked.
+fn from_proxmox(e: &ProxmoxError) -> ConnectError {
+    match e {
+        ProxmoxError::Dns => ConnectError::Network(NetworkKind::Dns),
+        ProxmoxError::Refused => ConnectError::Network(NetworkKind::Refused),
+        ProxmoxError::Timeout => ConnectError::Network(NetworkKind::Timeout),
+        ProxmoxError::Unreachable => ConnectError::Network(NetworkKind::Unreachable),
+        ProxmoxError::Lost => ConnectError::Network(NetworkKind::Lost),
+        ProxmoxError::CertChanged => ConnectError::HostKeyChanged,
+        ProxmoxError::Unauthorized => {
+            ConnectError::AuthFailed(Some("The API token was rejected.".into()))
+        }
+        ProxmoxError::Forbidden(_) => ConnectError::AuthFailed(Some(
+            "The token can't open this console (needs VM.Console).".into(),
+        )),
+        ProxmoxError::NoSuchGuest => ConnectError::Internal("That guest wasn't found.".into()),
+        ProxmoxError::TooOld => {
+            ConnectError::Unsupported("This Proxmox VE is too old for Halo's console.".into())
+        }
+        ProxmoxError::Server(message) => ConnectError::Internal(short(message)),
+        ProxmoxError::Protocol(_) => ConnectError::Internal(e.to_string()),
+    }
+}
+
+/// [`from_proxmox`], naming the guest that wasn't found.
+fn from_status(e: &ProxmoxError, guest: &GuestRef) -> ConnectError {
+    match e {
+        ProxmoxError::NoSuchGuest => ConnectError::Internal(format!(
+            "No guest {} on {}.",
+            guest.vmid,
+            short(&guest.node)
+        )),
+        e => from_proxmox(e),
+    }
+}
+
+/// The console's own steps: a ticket Proxmox no longer knows is a dropped
+/// connection, which the reconnect loop retries with a new one.
+fn from_console(e: &ProxmoxError) -> ConnectError {
+    match e {
+        ProxmoxError::Unauthorized => ConnectError::Network(NetworkKind::Lost),
+        e => from_proxmox(e),
+    }
+}
+
+/// A failed Start while connecting.
+fn start_error(e: &ProxmoxError, name: &str) -> ConnectError {
+    match e {
+        ProxmoxError::Forbidden(_) => ConnectError::AuthFailed(Some(power_denied(name))),
+        ProxmoxError::Server(_) | ProxmoxError::Protocol(_) => {
+            ConnectError::Internal(power_failed(e, name, PowerAction::Start))
+        }
+        e => from_proxmox(e),
+    }
+}
+
+fn power_denied(name: &str) -> String {
+    format!("This token can't power-manage {name} (needs VM.PowerMgmt)")
+}
+
+fn verb(action: PowerAction) -> &'static str {
+    match action {
+        PowerAction::Start => "start",
+        PowerAction::Reboot => "reboot",
+        PowerAction::Shutdown => "shut down",
+        PowerAction::Reset => "reset",
+        PowerAction::Stop => "stop",
+    }
+}
+
+/// What a failed power action says, for a notice.
+fn power_failed(e: &ProxmoxError, name: &str, action: PowerAction) -> String {
+    match e {
+        ProxmoxError::Forbidden(_) => power_denied(name),
+        ProxmoxError::Unauthorized => "The API token was rejected.".into(),
+        ProxmoxError::CertChanged => "The server's certificate changed.".into(),
+        ProxmoxError::NoSuchGuest => format!("{name} wasn't found."),
+        ProxmoxError::Server(message) => {
+            format!("Couldn't {} {name}: {}", verb(action), short(message))
+        }
+        e => format!("Couldn't {} {name}: {e}", verb(action)),
+    }
+}
+
+/// What a power action that outlasted its limit says.
+fn power_slow(name: &str, action: PowerAction) -> String {
+    match action {
+        PowerAction::Shutdown => format!(
+            "{name} is still running. It may be ignoring the shutdown request; Stop turns it off."
+        ),
+        _ => format!("{name} is taking too long to {}.", verb(action)),
+    }
+}
+
+impl<E: ProxmoxEnvironment> Driver for ProxmoxDriver<E> {
+    type Reader = ProxmoxReader;
+    type Writer = ProxmoxWriter;
+
+    async fn connect(
+        &mut self,
+        ctx: ConnectCtx<'_>,
+    ) -> Result<(ProxmoxReader, ProxmoxWriter), ConnectError> {
+        let target = match self.env.resolve() {
+            Ok(target) => {
+                self.cached = Some(target.clone());
+                target
+            }
+            Err(e) => match &self.cached {
+                Some(target) => target.clone(),
+                None => return Err(ConnectError::Internal(e.to_string())),
+            },
+        };
+        let Some(chosen) = target.guest.clone() else {
+            return Err(ConnectError::Internal(
+                "Choose a guest in the inspector first.".into(),
+            ));
+        };
+        let guest = chosen.guest.clone();
+
+        let sha256 = self.trust(&ctx, &target).await?;
+        if !ctx.reconnect {
+            ctx.events
+                .push(SessionEvent::State(SessionState::Authenticating));
+        }
+        let (api, status) = self.sign_in(&ctx, &target, &chosen, &sha256).await?;
+        let name = status
+            .name
+            .clone()
+            .or(chosen.name.clone())
+            .unwrap_or_else(|| default_name(&guest));
+        ctx.events.push(SessionEvent::GuestStatus {
+            state: power_of(&status.state),
+            uptime_secs: status.uptime_secs,
+        });
+
+        // Paused guests are connected as they are.
+        if status.state == GuestState::Stopped {
+            // Start pressed in the off state is the answer; a reconnect doesn't ask.
+            if !ctx.start {
+                if ctx.reconnect {
+                    // Mid-reboot, not off: try again shortly.
+                    if self.restarting_now() {
+                        return Err(ConnectError::Network(NetworkKind::Lost));
+                    }
+                    return Err(ConnectError::GuestOff);
+                }
+                if !ctx.prompts.start_guest(name.clone()).await {
+                    return Err(ConnectError::Cancelled);
+                }
+            }
+            self.set_restarting(None);
+            self.start(&api, &guest, &name).await?;
+            ctx.events.push(SessionEvent::GuestStatus {
+                state: GuestPower::Running,
+                uptime_secs: 0,
+            });
+        }
+
+        // The ticket is single-use and short-lived: the next two steps run back to back.
+        let size = ctx.wanted.unwrap_or(self.open);
+        let proxy = api
+            .vncproxy(&guest, Some((size.width, size.height)))
+            .await
+            .map_err(|e| from_status(&e, &guest))?;
+        let stream = ws::connect_console(&api, &guest, &proxy)
+            .await
+            .map_err(|e| from_console(&e))?;
+        let hs = connect_stream(stream, CONNECT_TIMEOUT)
+            .await
+            .map_err(from_vnc)?;
+        if !hs.offered().contains(&SEC_VNC) {
+            return Err(ConnectError::Unsupported("security type".into()));
+        }
+        let authed = hs.auth_vnc(&proxy.password).await.map_err(|e| match e {
+            VncError::AuthFailed(_) => {
+                ConnectError::Internal("Proxmox's console refused the sign-in.".into())
+            }
+            e => from_vnc(e),
+        })?;
+        drop(proxy);
+
+        self.set_restarting(None);
+        let (reader, writer) = start_session(authed, self.fb.clone(), target.view_only);
+        let (results, outcomes) = mpsc::unbounded_channel();
+        let pending = Arc::new(AtomicU32::new(0));
+        Ok((
+            ProxmoxReader {
+                inner: reader,
+                outcomes,
+                pending: pending.clone(),
+                queued: VecDeque::new(),
+                lost: None,
+            },
+            ProxmoxWriter {
+                inner: writer,
+                api,
+                guest,
+                name,
+                limits: self.limits,
+                restarting: self.restarting.clone(),
+                results,
+                pending,
+            },
+        ))
+    }
+}
+
+/// "VM 101" or "CT 200", for a guest Proxmox and the app gave no name.
+fn default_name(guest: &GuestRef) -> String {
+    match guest.kind {
+        GuestKind::Qemu => format!("VM {}", guest.vmid),
+        GuestKind::Lxc => format!("CT {}", guest.vmid),
+    }
+}
+
+/// How a power action ended.
+struct Outcome {
+    /// Whether the reader was waiting for it (see `ProxmoxReader::pending`).
+    counted: bool,
+    /// What the session sees, in order.
+    events: Vec<ReadEvent>,
+}
+
+/// Whether a power action takes the console down, so a drop that comes with
+/// it isn't a lost connection.
+fn ends_console(action: PowerAction) -> bool {
+    action != PowerAction::Start
+}
+
+/// The VNC reader, plus what the power actions report back. A power action's
+/// results travel through here so the session sees them in order with the
+/// console's own events.
+pub struct ProxmoxReader {
+    inner: VncSessionReader,
+    outcomes: mpsc::UnboundedReceiver<Outcome>,
+    /// Power actions that end the console and haven't finished.
+    pending: Arc<AtomicU32>,
+    queued: VecDeque<ReadEvent>,
+    /// The console dropped; held back while a power action is still running,
+    /// whose result says what the drop meant.
+    lost: Option<ReadEvent>,
+}
+
+impl Reader for ProxmoxReader {
+    async fn next(&mut self) -> ReadEvent {
+        loop {
+            if let Some(event) = self.queued.pop_front() {
+                return event;
+            }
+            if self.lost.is_some() && self.pending.load(Ordering::SeqCst) == 0 {
+                return self.lost.take().expect("checked above");
+            }
+            tokio::select! {
+                biased;
+                Some(outcome) = self.outcomes.recv() => {
+                    if outcome.counted {
+                        self.pending.fetch_sub(1, Ordering::SeqCst);
+                    }
+                    self.queued.extend(outcome.events);
+                }
+                event = self.inner.next(), if self.lost.is_none() => match event {
+                    ReadEvent::Lost | ReadEvent::Failed(_) => self.lost = Some(event),
+                    other => return other,
+                },
+            }
+        }
+    }
+}
+
+/// The VNC writer, plus power actions as one-off API calls.
+pub struct ProxmoxWriter {
+    inner: VncSessionWriter,
+    api: Api,
+    guest: GuestRef,
+    name: String,
+    limits: ProxmoxLimits,
+    restarting: Restarting,
+    results: mpsc::UnboundedSender<Outcome>,
+    pending: Arc<AtomicU32>,
+}
+
+impl Writer for ProxmoxWriter {
+    async fn write(&mut self, data: Vec<u8>) {
+        self.inner.write(data).await;
+    }
+
+    async fn resize(&mut self, size: TermSize) {
+        self.inner.resize(size).await;
+    }
+
+    async fn close(&mut self) {
+        self.inner.close().await;
+    }
+
+    async fn input(&mut self, event: InputEvent) {
+        self.inner.input(event).await;
+    }
+
+    async fn send_clipboard(&mut self, text: String) {
+        self.inner.send_clipboard(text).await;
+    }
+
+    async fn request_size(&mut self, size: RemoteSize) {
+        self.inner.request_size(size).await;
+    }
+
+    async fn power(&mut self, action: PowerAction) {
+        if !halo_proto_proxmox::model::PowerAction::from(action).allowed_for(self.guest.kind) {
+            let message = format!(
+                "{} is a container, which has no Reset. Use Reboot or Stop.",
+                self.name
+            );
+            let events = vec![ReadEvent::Event(SessionEvent::Notice { message })];
+            let _ = self.results.send(Outcome {
+                counted: false,
+                events,
+            });
+            return;
+        }
+        let counted = ends_console(action);
+        if counted {
+            self.pending.fetch_add(1, Ordering::SeqCst);
+        }
+        let job = PowerJob {
+            api: self.api.clone(),
+            guest: self.guest.clone(),
+            name: self.name.clone(),
+            limits: self.limits,
+            action,
+        };
+        // A reboot or reset explains a stopped guest for a while; a shutdown or
+        // stop is the user turning it off.
+        let window = match action {
+            PowerAction::Reboot | PowerAction::Reset => {
+                Some(Instant::now() + self.limits.restart_grace)
+            }
+            PowerAction::Shutdown | PowerAction::Stop => None,
+            PowerAction::Start => *self.restarting.lock().unwrap_or_else(|e| e.into_inner()),
+        };
+        *self.restarting.lock().unwrap_or_else(|e| e.into_inner()) = window;
+        let restarting = self.restarting.clone();
+        let results = self.results.clone();
+        tokio::spawn(async move {
+            let events = job.run().await;
+            // A reboot that failed isn't restarting anything.
+            let failed = events
+                .iter()
+                .any(|e| matches!(e, ReadEvent::Event(SessionEvent::Notice { .. })));
+            if failed && matches!(action, PowerAction::Reboot | PowerAction::Reset) {
+                *restarting.lock().unwrap_or_else(|e| e.into_inner()) = None;
+            }
+            let _ = results.send(Outcome { counted, events });
+        });
+    }
+}
+
+struct PowerJob {
+    api: Api,
+    guest: GuestRef,
+    name: String,
+    limits: ProxmoxLimits,
+    action: PowerAction,
+}
+
+impl PowerJob {
+    fn notice(&self, message: String) -> Vec<ReadEvent> {
+        vec![ReadEvent::Event(SessionEvent::Notice { message })]
+    }
+
+    /// Runs the action and waits for its task; the events say how it went.
+    async fn run(self) -> Vec<ReadEvent> {
+        let action = self.action;
+        let upid = match self.api.power(&self.guest, action.into()).await {
+            Ok(upid) => upid,
+            Err(e) => return self.notice(power_failed(&e, &self.name, action)),
+        };
+        let limit = if action == PowerAction::Shutdown {
+            self.limits.shutdown
+        } else {
+            self.limits.other
+        };
+        match self.api.wait_task(&self.guest.node, &upid, limit).await {
+            Ok(TaskState::Stopped { ok: true, .. }) => {}
+            Ok(TaskState::Stopped { exit_status, .. }) => {
+                return self.notice(format!(
+                    "Couldn't {} {}: {}",
+                    verb(action),
+                    self.name,
+                    short(&exit_status)
+                ))
+            }
+            Ok(TaskState::Running) | Err(ProxmoxError::Timeout) => {
+                return self.notice(power_slow(&self.name, action))
+            }
+            Err(e) => return self.notice(power_failed(&e, &self.name, action)),
+        }
+        if matches!(action, PowerAction::Shutdown | PowerAction::Stop) {
+            return vec![
+                ReadEvent::Event(SessionEvent::GuestStatus {
+                    state: GuestPower::Stopped,
+                    uptime_secs: 0,
+                }),
+                ReadEvent::GuestOff,
+            ];
+        }
+        // The menu's header shows what the guest is now.
+        match self.api.guest_status(&self.guest).await {
+            Ok(status) => vec![ReadEvent::Event(SessionEvent::GuestStatus {
+                state: power_of(&status.state),
+                uptime_secs: status.uptime_secs,
+            })],
+            Err(_) => Vec::new(),
+        }
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    fn guest() -> GuestRef {
+        GuestRef {
+            node: "pve2".into(),
+            vmid: 104,
+            kind: GuestKind::Qemu,
+        }
+    }
+
+    #[test]
+    fn errors_read_as_the_spec_words_them() {
+        assert_eq!(
+            from_status(&ProxmoxError::NoSuchGuest, &guest()),
+            ConnectError::Internal("No guest 104 on pve2.".into())
+        );
+        assert_eq!(
+            from_proxmox(&ProxmoxError::Forbidden("Permission check failed".into())),
+            ConnectError::AuthFailed(Some(
+                "The token can't open this console (needs VM.Console).".into()
+            ))
+        );
+        assert_eq!(
+            from_proxmox(&ProxmoxError::Unauthorized),
+            ConnectError::AuthFailed(Some("The API token was rejected.".into()))
+        );
+        assert_eq!(
+            from_proxmox(&ProxmoxError::TooOld),
+            ConnectError::Unsupported("This Proxmox VE is too old for Halo's console.".into())
+        );
+        assert_eq!(
+            from_proxmox(&ProxmoxError::CertChanged),
+            ConnectError::HostKeyChanged
+        );
+        assert_eq!(
+            from_console(&ProxmoxError::Unauthorized),
+            ConnectError::Network(NetworkKind::Lost)
+        );
+        assert_eq!(
+            from_proxmox(&ProxmoxError::Server("evil\u{202E}text".into())),
+            ConnectError::Internal("Proxmox reported an error".into())
+        );
+    }
+
+    #[test]
+    fn power_notices_name_the_guest() {
+        assert_eq!(
+            power_failed(
+                &ProxmoxError::Forbidden("x".into()),
+                "web-01",
+                PowerAction::Reboot
+            ),
+            "This token can't power-manage web-01 (needs VM.PowerMgmt)"
+        );
+        assert_eq!(
+            power_slow("web-01", PowerAction::Shutdown),
+            "web-01 is still running. It may be ignoring the shutdown request; Stop turns it off."
+        );
+        assert_eq!(
+            power_failed(
+                &ProxmoxError::Server("VM 100 already running".into()),
+                "web-01",
+                PowerAction::Start
+            ),
+            "Couldn't start web-01: VM 100 already running"
+        );
+    }
+
+    #[test]
+    fn unnamed_guests_get_a_kind_and_number() {
+        assert_eq!(default_name(&guest()), "VM 104");
+        let ct = GuestRef {
+            kind: GuestKind::Lxc,
+            ..guest()
+        };
+        assert_eq!(default_name(&ct), "CT 104");
+    }
+
+    #[test]
+    fn the_limits_default_to_the_spec() {
+        let l = ProxmoxLimits::default();
+        assert_eq!(l.start, Duration::from_secs(60));
+        assert_eq!(l.shutdown, Duration::from_secs(120));
+        assert_eq!(l.other, Duration::from_secs(30));
+    }
+}
diff --git a/crates/session/src/vnc.rs b/crates/session/src/vnc.rs
index 3d4ce39..49f9eda 100644
--- a/crates/session/src/vnc.rs
+++ b/crates/session/src/vnc.rs
@@ -194,7 +194,7 @@ fn server_of(target: &VncTarget) -> Server {
     (target.host.clone(), target.port)
 }
 
-fn from_vnc(e: VncError) -> ConnectError {
+pub(crate) fn from_vnc(e: VncError) -> ConnectError {
     match e {
         VncError::Dns => ConnectError::Network(NetworkKind::Dns),
         VncError::Refused => ConnectError::Network(NetworkKind::Refused),
@@ -361,24 +361,34 @@ impl<E: VncEnvironment> Driver for VncDriver<E> {
             }
         };
 
-        let (width, height) = (u32::from(authed.width), u32::from(authed.height));
-        let (reader, writer) = authed.start(self.fb.clone());
-        Ok((
-            VncSessionReader {
-                inner: reader,
-                first: Some(SessionEvent::DesktopResized { width, height }),
-            },
-            VncSessionWriter {
-                inner: writer,
-                view_only: target.view_only,
-                buttons: 0,
-                at: (0, 0),
-                scroll: ScrollAccumulator::default(),
-            },
-        ))
+        Ok(start_session(authed, self.fb.clone(), target.view_only))
     }
 }
 
+/// Starts the signed-in connection and wraps it for the session layer. Shared
+/// with the Proxmox console, which signs in over a WebSocket.
+pub(crate) fn start_session(
+    authed: Authed,
+    fb: Arc<Framebuffer>,
+    view_only: bool,
+) -> (VncSessionReader, VncSessionWriter) {
+    let (width, height) = (u32::from(authed.width), u32::from(authed.height));
+    let (reader, writer) = authed.start(fb);
+    (
+        VncSessionReader {
+            inner: reader,
+            first: Some(SessionEvent::DesktopResized { width, height }),
+        },
+        VncSessionWriter {
+            inner: writer,
+            view_only,
+            buttons: 0,
+            at: (0, 0),
+            scroll: ScrollAccumulator::default(),
+        },
+    )
+}
+
 pub struct VncSessionReader {
     inner: halo_proto_vnc::VncReader,
     /// The desktop size, reported first on every connection.
diff --git a/crates/session/tests/proxmox.rs b/crates/session/tests/proxmox.rs
new file mode 100644
index 0000000..ba69013
--- /dev/null
+++ b/crates/session/tests/proxmox.rs
@@ -0,0 +1,865 @@
+//! The Proxmox driver end to end against the in-process Proxmox test server.
+
+use std::sync::{Arc, Mutex};
+use std::time::Duration;
+
+use halo_framebuffer::Framebuffer;
+use halo_proxmox_testserver::{
+    Power, Script, Step, TestPveServer, CT_RUNNING, NODE, TOKEN_ID, TOKEN_SECRET, VIEWER_ID,
+    VIEWER_SECRET, VM_RUNNING, VM_STOPPED,
+};
+use halo_session::{
+    ApiToken, CertInfo, CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind,
+    EnvError, GuestKind, GuestPower, GuestRef, PinnedCertInfo, PowerAction, PromptReason,
+    ProxmoxDriver, ProxmoxEnvironment, ProxmoxGuestTarget, ProxmoxLimits, ProxmoxTarget,
+    RemoteSize, SaveOffer, SessionEvent, SessionHandle, SessionManager, SessionState, TermSize,
+};
+use zeroize::Zeroizing;
+
+struct Env {
+    target: Mutex<ProxmoxTarget>,
+    pins: Mutex<Vec<(u16, PinnedCertInfo)>>,
+    saved: Mutex<Vec<(String, String)>>,
+}
+
+impl Env {
+    fn new(target: ProxmoxTarget) -> Arc<Self> {
+        Arc::new(Self {
+            target: Mutex::new(target),
+            pins: Mutex::new(Vec::new()),
+            saved: Mutex::new(Vec::new()),
+        })
+    }
+
+    fn pin(&self, port: u16, sha256: String) {
+        self.pins.lock().unwrap().push((
+            port,
+            PinnedCertInfo {
+                sha256,
+                not_after_ms: i64::MAX,
+            },
+        ));
+    }
+
+    fn pinned(&self) -> Vec<String> {
+        self.pins
+            .lock()
+            .unwrap()
+            .iter()
+            .map(|(_, p)| p.sha256.clone())
+            .collect()
+    }
+
+    fn set_token(&self, token: Option<ApiToken>) {
+        self.target.lock().unwrap().token = token;
+    }
+}
+
+impl ProxmoxEnvironment for Env {
+    fn resolve(&self) -> Result<ProxmoxTarget, EnvError> {
+        Ok(self.target.lock().unwrap().clone())
+    }
+
+    fn pinned_cert(&self, _host: &str, port: u16) -> Result<Option<PinnedCertInfo>, EnvError> {
+        Ok(self
+            .pins
+            .lock()
+            .unwrap()
+            .iter()
+            .find(|(p, _)| *p == port)
+            .map(|(_, c)| c.clone()))
+    }
+
+    fn pin_cert(&self, _host: &str, port: u16, cert: &CertInfo) -> Result<(), EnvError> {
+        let mut pins = self.pins.lock().unwrap();
+        pins.retain(|(p, _)| *p != port);
+        pins.push((
+            port,
+            PinnedCertInfo {
+                sha256: cert.sha256.clone(),
+                not_after_ms: cert.not_after_ms,
+            },
+        ));
+        Ok(())
+    }
+
+    fn save_typed(&self, typed: &ApiToken) -> Result<(), EnvError> {
+        self.saved
+            .lock()
+            .unwrap()
+            .push((typed.id.clone(), typed.secret.to_string()));
+        Ok(())
+    }
+}
+
+fn guest(vmid: u32, kind: GuestKind) -> Option<ProxmoxGuestTarget> {
+    Some(ProxmoxGuestTarget {
+        guest: GuestRef {
+            node: NODE.into(),
+            vmid,
+            kind,
+        },
+        name: None,
+    })
+}
+
+fn token(id: &str, secret: &str) -> Option<ApiToken> {
+    Some(ApiToken::new(id, secret))
+}
+
+fn good_token() -> Option<ApiToken> {
+    token(TOKEN_ID, TOKEN_SECRET)
+}
+
+fn target(port: u16, vmid: u32, kind: GuestKind, token: Option<ApiToken>) -> ProxmoxTarget {
+    ProxmoxTarget {
+        host: "127.0.0.1".into(),
+        port,
+        guest: guest(vmid, kind),
+        token,
+        view_only: false,
+        save: SaveOffer {
+            can_save: true,
+            replaces: false,
+        },
+    }
+}
+
+fn answer(id: &str, secret: &str, save: bool) -> Option<CredentialAnswer> {
+    Some(CredentialAnswer {
+        username: id.into(),
+        secret: Zeroizing::new(secret.into()),
+        save,
+    })
+}
+
+const OPEN: RemoteSize = RemoteSize {
+    width: 800,
+    height: 600,
+    scale_percent: 100,
+};
+
+/// Short limits, so the waits that take minutes in the app take a moment here.
+const QUICK: ProxmoxLimits = ProxmoxLimits {
+    start: Duration::from_millis(400),
+    shutdown: Duration::from_millis(400),
+    other: Duration::from_millis(400),
+    poll: Duration::from_millis(20),
+    restart_grace: Duration::from_secs(30),
+};
+
+struct Open {
+    h: SessionHandle,
+    fb: Arc<Framebuffer>,
+    _m: SessionManager,
+}
+
+fn open_with(env: &Arc<Env>, limits: ProxmoxLimits) -> Open {
+    let m = SessionManager::with_handle(tokio::runtime::Handle::current());
+    let fb = Arc::new(Framebuffer::new(1, 1));
+    let driver = ProxmoxDriver::new(env.clone(), fb.clone(), OPEN).with_limits(limits);
+    let h = m.open(driver, TermSize::DEFAULT);
+    Open { h, fb, _m: m }
+}
+
+fn open(env: &Arc<Env>) -> Open {
+    open_with(env, QUICK)
+}
+
+/// A server, and an environment that already trusts its certificate.
+async fn trusted(
+    script: Script,
+    vmid: u32,
+    kind: GuestKind,
+    token: Option<ApiToken>,
+) -> (TestPveServer, Arc<Env>) {
+    let server = TestPveServer::start(script).await;
+    let env = Env::new(target(server.port(), vmid, kind, token));
+    env.pin(server.port(), server.certificate_fingerprint());
+    (server, env)
+}
+
+async fn next(h: &SessionHandle, what: &str) -> SessionEvent {
+    tokio::time::timeout(Duration::from_secs(30), h.next_event())
+        .await
+        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
+}
+
+/// Skips states and pointer shapes until something else arrives.
+async fn next_interesting(h: &SessionHandle, what: &str) -> SessionEvent {
+    loop {
+        match next(h, what).await {
+            SessionEvent::State(SessionState::Connecting | SessionState::Authenticating)
+            | SessionEvent::Cursor { .. } => continue,
+            e => return e,
+        }
+    }
+}
+
+/// Like `next_interesting`, but also skips guest status reports.
+async fn next_plain(h: &SessionHandle, what: &str) -> SessionEvent {
+    loop {
+        match next_interesting(h, what).await {
+            SessionEvent::GuestStatus { .. } => continue,
+            e => return e,
+        }
+    }
+}
+
+async fn connected_at(h: &SessionHandle, width: u32, height: u32) {
+    assert_eq!(
+        next_plain(h, "the connected state").await,
+        SessionEvent::State(SessionState::Connected)
+    );
+    assert_eq!(
+        next_plain(h, "the desktop size").await,
+        SessionEvent::DesktopResized { width, height }
+    );
+}
+
+async fn connected(h: &SessionHandle) {
+    connected_at(h, 1024, 768).await;
+}
+
+/// Waits, through reconnect attempts, for the session to close.
+async fn closed(h: &SessionHandle) -> CloseReason {
+    loop {
+        match next_plain(h, "the close").await {
+            SessionEvent::DesktopResized { .. }
+            | SessionEvent::State(SessionState::Reconnecting { .. }) => continue,
+            SessionEvent::Closed(reason) => return reason,
+            other => panic!("unexpected {other:?}"),
+        }
+    }
+}
+
+async fn notice(h: &SessionHandle) -> String {
+    loop {
+        match next_plain(h, "a notice").await {
+            SessionEvent::Notice { message } => return message,
+            SessionEvent::DesktopResized { .. } => continue,
+            other => panic!("expected a notice, got {other:?}"),
+        }
+    }
+}
+
+async fn wait_for_state(h: &SessionHandle, want: SessionState) {
+    loop {
+        match next_interesting(h, "a state").await {
+            SessionEvent::State(s) if s == want => return,
+            SessionEvent::Closed(reason) => panic!("closed instead: {reason:?}"),
+            _ => {}
+        }
+    }
+}
+
+/// The framebuffer follows the desktop on its own thread.
+async fn fb_size(fb: &Framebuffer, want: (u32, u32)) {
+    for _ in 0..500 {
+        if fb.size() == want {
+            return;
+        }
+        tokio::time::sleep(Duration::from_millis(10)).await;
+    }
+    panic!("the framebuffer stayed {:?}, not {want:?}", fb.size());
+}
+
+fn count(server: &TestPveServer, suffix: &str) -> usize {
+    server
+        .requests()
+        .iter()
+        .filter(|r| r.path.ends_with(suffix))
+        .count()
+}
+
+#[tokio::test]
+async fn the_certificate_and_token_are_asked_once_then_the_console_opens() {
+    let server = TestPveServer::start(Script::default()).await;
+    let env = Env::new(target(server.port(), VM_RUNNING, GuestKind::Qemu, None));
+    let s = open(&env);
+    let SessionEvent::CertificatePrompt {
+        prompt_id,
+        kind,
+        name_matches,
+        trusted_by_system,
+        sha256,
+        ..
+    } = next_interesting(&s.h, "the certificate prompt").await
+    else {
+        panic!("expected the certificate prompt");
+    };
+    assert_eq!(kind, CertificateKind::New);
+    assert!(name_matches && !trusted_by_system);
+    assert_eq!(sha256, server.certificate_fingerprint());
+    assert!(server.requests().is_empty(), "nothing is sent before trust");
+    s.h.answer_trust(prompt_id, true);
+
+    let SessionEvent::CredentialPrompt {
+        prompt_id,
+        kind,
+        reason,
+        can_save,
+        ..
+    } = next_interesting(&s.h, "the token prompt").await
+    else {
+        panic!("expected the token prompt");
+    };
+    assert_eq!(kind, CredentialPromptKind::ApiToken { id_hint: None });
+    assert_eq!(reason, PromptReason::Missing);
+    assert!(can_save);
+    s.h.answer_credential(prompt_id, answer(TOKEN_ID, TOKEN_SECRET, true));
+
+    assert_eq!(
+        next_interesting(&s.h, "the status").await,
+        SessionEvent::GuestStatus {
+            state: GuestPower::Running,
+            uptime_secs: 86412
+        }
+    );
+    connected(&s.h).await;
+    fb_size(&s.fb, (1024, 768)).await;
+    assert_eq!(env.pinned(), vec![server.certificate_fingerprint()]);
+    assert_eq!(
+        *env.saved.lock().unwrap(),
+        vec![(TOKEN_ID.to_owned(), TOKEN_SECRET.to_owned())]
+    );
+    // A VM's console is opened at the VM's own size: no size is sent.
+    let proxy = server
+        .requests()
+        .into_iter()
+        .find(|r| r.path.ends_with("vncproxy"))
+        .expect("a vncproxy call");
+    assert_eq!(proxy.param("width"), None);
+    assert_eq!(proxy.token_id.as_deref(), Some(TOKEN_ID));
+
+    // A second session finds the pin and the saved token: no prompts.
+    env.set_token(good_token());
+    let again = open(&env);
+    connected(&again.h).await;
+}
+
+#[tokio::test]
+async fn declining_the_certificate_closes_and_sends_nothing() {
+    let server = TestPveServer::start(Script::default()).await;
+    let env = Env::new(target(
+        server.port(),
+        VM_RUNNING,
+        GuestKind::Qemu,
+        good_token(),
+    ));
+    let s = open(&env);
+    let SessionEvent::CertificatePrompt { prompt_id, .. } =
+        next_interesting(&s.h, "the certificate prompt").await
+    else {
+        panic!("expected the certificate prompt");
+    };
+    s.h.answer_trust(prompt_id, false);
+    assert_eq!(closed(&s.h).await, CloseReason::TrustRejected);
+    assert!(env.pinned().is_empty());
+    assert!(server.requests().is_empty());
+}
+
+#[tokio::test]
+async fn a_changed_certificate_warns_and_declining_keeps_the_pin() {
+    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
+    let old = env.pinned()[0].clone();
+    server.rotate_cert();
+    let s = open(&env);
+    let SessionEvent::CertificatePrompt {
+        prompt_id, kind, ..
+    } = next_interesting(&s.h, "the certificate prompt").await
+    else {
+        panic!("expected the certificate prompt");
+    };
+    let CertificateKind::Changed { old_sha256, .. } = kind else {
+        panic!("expected Changed, got {kind:?}");
+    };
+    assert_eq!(old_sha256, old);
+    s.h.answer_trust(prompt_id, false);
+    assert_eq!(closed(&s.h).await, CloseReason::TrustRejected);
+    assert_eq!(env.pinned(), vec![old], "the old pin stays");
+    assert!(server.requests().is_empty());
+}
+
+#[tokio::test]
+async fn a_changed_certificate_on_reconnect_fails_without_asking() {
+    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
+    let s = open(&env);
+    connected(&s.h).await;
+    server.rotate_cert();
+    server.drop_connections();
+    assert_eq!(closed(&s.h).await, CloseReason::HostKeyChanged);
+    assert_eq!(
+        count(&server, "vncproxy"),
+        1,
+        "no second console was asked for"
+    );
+}
+
+#[tokio::test]
+async fn a_wrong_token_asks_again_and_a_typed_one_is_remembered_for_reconnects() {
+    let (server, env) = trusted(
+        Script::default(),
+        VM_RUNNING,
+        GuestKind::Qemu,
+        token(TOKEN_ID, "wrong"),
+    )
+    .await;
+    let s = open(&env);
+    let SessionEvent::CredentialPrompt {
+        prompt_id,
+        kind,
+        reason,
+        ..
+    } = next_interesting(&s.h, "the token prompt").await
+    else {
+        panic!("expected the token prompt");
+    };
+    assert_eq!(reason, PromptReason::Rejected);
+    assert_eq!(
+        kind,
+        CredentialPromptKind::ApiToken {
+            id_hint: Some(TOKEN_ID.into())
+        }
+    );
+    // Asked again when the typed one is wrong too.
+    s.h.answer_credential(prompt_id, answer(TOKEN_ID, "also wrong", false));
+    let SessionEvent::CredentialPrompt {
+        prompt_id, reason, ..
+    } = next_interesting(&s.h, "the second token prompt").await
+    else {
+        panic!("expected the token prompt again");
+    };
+    assert_eq!(reason, PromptReason::Rejected);
+    s.h.answer_credential(prompt_id, answer(TOKEN_ID, TOKEN_SECRET, false));
+    connected(&s.h).await;
+    assert!(
+        env.saved.lock().unwrap().is_empty(),
+        "not saved unless asked"
+    );
+
+    // The reconnect uses what was typed and never prompts.
+    server.drop_connections();
+    wait_for_state(&s.h, SessionState::Connected).await;
+    assert_eq!(
+        next_plain(&s.h, "the desktop size").await,
+        SessionEvent::DesktopResized {
+            width: 1024,
+            height: 768
+        }
+    );
+}
+
+#[tokio::test]
+async fn a_reconnect_with_a_rejected_token_never_prompts() {
+    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
+    let s = open(&env);
+    connected(&s.h).await;
+    // The saved token is revoked: the reconnect reads it afresh and closes.
+    env.set_token(token(TOKEN_ID, "revoked"));
+    server.drop_connections();
+    assert_eq!(
+        closed(&s.h).await,
+        CloseReason::AuthFailed(Some("The API token was rejected.".into()))
+    );
+}
+
+#[tokio::test]
+async fn no_guest_chosen_says_so_before_anything_is_sent() {
+    let server = TestPveServer::start(Script::default()).await;
+    let mut t = target(server.port(), VM_RUNNING, GuestKind::Qemu, good_token());
+    t.guest = None;
+    let env = Env::new(t);
+    let s = open(&env);
+    assert_eq!(
+        closed(&s.h).await,
+        CloseReason::Internal("Choose a guest in the inspector first.".into())
+    );
+    assert!(server.requests().is_empty());
+}
+
+#[tokio::test]
+async fn a_missing_guest_is_named() {
+    let (_server, env) = trusted(Script::default(), 999, GuestKind::Qemu, good_token()).await;
+    let s = open(&env);
+    assert_eq!(
+        closed(&s.h).await,
+        CloseReason::Internal("No guest 999 on pve1.".into())
+    );
+}
+
+#[tokio::test]
+async fn a_token_without_console_rights_is_told_what_it_needs() {
+    let script = Script {
+        fail: vec![(Step::Status, 403)],
+        ..Script::default()
+    };
+    let (_server, env) = trusted(script, VM_RUNNING, GuestKind::Qemu, good_token()).await;
+    let s = open(&env);
+    assert_eq!(
+        closed(&s.h).await,
+        CloseReason::AuthFailed(Some(
+            "The token can't open this console (needs VM.Console).".into()
+        ))
+    );
+}
+
+#[tokio::test]
+async fn an_old_server_without_a_console_password_is_unsupported() {
+    let script = Script {
+        omit_password: true,
+        ..Script::default()
+    };
+    let (_server, env) = trusted(script, VM_RUNNING, GuestKind::Qemu, good_token()).await;
+    let s = open(&env);
+    assert_eq!(
+        closed(&s.h).await,
+        CloseReason::Unsupported("This Proxmox VE is too old for Halo's console.".into())
+    );
+}
+
+#[tokio::test]
+async fn a_container_console_opens_at_the_view_size() {
+    let (server, env) = trusted(Script::default(), CT_RUNNING, GuestKind::Lxc, good_token()).await;
+    let s = open(&env);
+    connected_at(&s.h, 800, 600).await;
+    let proxy = server
+        .requests()
+        .into_iter()
+        .find(|r| r.path.ends_with("vncproxy"))
+        .expect("a vncproxy call");
+    assert_eq!(proxy.param("width"), Some("800"));
+    assert_eq!(proxy.param("height"), Some("600"));
+}
+
+#[tokio::test]
+async fn a_stopped_guest_asks_to_start_then_connects() {
+    let script = Script {
+        start_delay: Duration::from_millis(100),
+        ..Script::default()
+    };
+    let (server, env) = trusted(script, VM_STOPPED, GuestKind::Qemu, good_token()).await;
+    let s = open(&env);
+    assert_eq!(
+        next_interesting(&s.h, "the stopped status").await,
+        SessionEvent::GuestStatus {
+            state: GuestPower::Stopped,
+            uptime_secs: 0
+        }
+    );
+    let SessionEvent::StartGuestPrompt { prompt_id, name } =
+        next_interesting(&s.h, "the start prompt").await
+    else {
+        panic!("expected the start prompt");
+    };
+    assert_eq!(name, "db-01");
+    assert_eq!(count(&server, "vncproxy"), 0, "no console while it is off");
+    s.h.answer_trust(prompt_id, true);
+    connected(&s.h).await;
+    assert_eq!(server.power(VM_STOPPED), Some(Power::Running));
+}
+
+#[tokio::test]
+async fn cancelling_the_start_prompt_ends_the_session() {
+    let (server, env) = trusted(Script::default(), VM_STOPPED, GuestKind::Qemu, good_token()).await;
+    let s = open(&env);
+    let SessionEvent::StartGuestPrompt { prompt_id, .. } =
+        next_plain(&s.h, "the start prompt").await
+    else {
+        panic!("expected the start prompt");
+    };
+    s.h.answer_trust(prompt_id, false);
+    assert_eq!(closed(&s.h).await, CloseReason::UserClosed);
+    assert_eq!(server.power(VM_STOPPED), Some(Power::Stopped));
+    assert_eq!(count(&server, "start"), 0);
+}
+
+#[tokio::test]
+async fn a_guest_that_does_not_start_in_time_is_reported() {
+    let script = Script {
+        start_delay: Duration::from_secs(30),
+        ..Script::default()
+    };
+    let (_server, env) = trusted(script, VM_STOPPED, GuestKind::Qemu, good_token()).await;
+    let s = open(&env);
+    let SessionEvent::StartGuestPrompt { prompt_id, .. } =
+        next_plain(&s.h, "the start prompt").await
+    else {
+        panic!("expected the start prompt");
+    };
+    s.h.answer_trust(prompt_id, true);
+    assert_eq!(
+        closed(&s.h).await,
+        CloseReason::Internal("db-01 didn't start in time.".into())
+    );
+}
+
+#[tokio::test]
+async fn a_token_that_cannot_power_manage_says_so_when_starting() {
+    let (_server, env) = trusted(
+        Script::default(),
+        VM_STOPPED,
+        GuestKind::Qemu,
+        token(VIEWER_ID, VIEWER_SECRET),
+    )
+    .await;
+    let s = open(&env);
+    let SessionEvent::StartGuestPrompt { prompt_id, .. } =
+        next_plain(&s.h, "the start prompt").await
+    else {
+        panic!("expected the start prompt");
+    };
+    s.h.answer_trust(prompt_id, true);
+    assert_eq!(
+        closed(&s.h).await,
+        CloseReason::AuthFailed(Some(
+            "This token can't power-manage db-01 (needs VM.PowerMgmt)".into()
+        ))
+    );
+}
+
+#[tokio::test]
+async fn a_reboot_redraws_on_the_same_console() {
+    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
+    let s = open(&env);
+    connected(&s.h).await;
+    s.h.power(PowerAction::Reboot);
+    assert!(matches!(
+        next_interesting(&s.h, "the status after the reboot").await,
+        SessionEvent::GuestStatus {
+            state: GuestPower::Running,
+            ..
+        }
+    ));
+    assert_eq!(count(&server, "status/reboot"), 1);
+    assert_eq!(count(&server, "vncproxy"), 1, "the console was kept");
+    assert_eq!(server.power(VM_RUNNING), Some(Power::Running));
+}
+
+#[tokio::test]
+async fn a_containers_dropped_console_reconnects_after_a_reboot() {
+    let script = Script {
+        drop_ws_on_reboot: true,
+        power_delay: Duration::from_millis(150),
+        ..Script::default()
+    };
+    let (server, env) = trusted(script, CT_RUNNING, GuestKind::Lxc, good_token()).await;
+    let s = open(&env);
+    connected_at(&s.h, 800, 600).await;
+    s.h.power(PowerAction::Reboot);
+    // Reconnecting, never the off state, and then a new console.
+    let mut reconnecting = false;
+    loop {
+        match next_interesting(&s.h, "the reconnect").await {
+            SessionEvent::State(SessionState::Reconnecting { .. }) => reconnecting = true,
+            SessionEvent::State(SessionState::Connected) => break,
+            SessionEvent::State(SessionState::GuestOff) => panic!("went off"),
+            SessionEvent::Closed(reason) => panic!("closed: {reason:?}"),
+            _ => {}
+        }
+    }
+    assert!(reconnecting);
+    assert_eq!(count(&server, "vncproxy"), 2);
+}
+
+#[tokio::test]
+async fn shut_down_turns_off_and_start_brings_it_back() {
+    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
+    let s = open(&env);
+    connected(&s.h).await;
+    s.h.power(PowerAction::Shutdown);
+    assert_eq!(
+        next_interesting(&s.h, "the stopped status").await,
+        SessionEvent::GuestStatus {
+            state: GuestPower::Stopped,
+            uptime_secs: 0
+        }
+    );
+    assert_eq!(
+        next_interesting(&s.h, "the off state").await,
+        SessionEvent::State(SessionState::GuestOff)
+    );
+    assert_eq!(server.power(VM_RUNNING), Some(Power::Stopped));
+    // Off: no retries.
+    let before = server.requests().len();
+    tokio::time::sleep(Duration::from_millis(300)).await;
+    assert_eq!(server.requests().len(), before);
+
+    s.h.power(PowerAction::Start);
+    wait_for_state(&s.h, SessionState::Connected).await;
+    assert_eq!(
+        next_plain(&s.h, "the desktop size").await,
+        SessionEvent::DesktopResized {
+            width: 1024,
+            height: 768
+        }
+    );
+    assert_eq!(server.power(VM_RUNNING), Some(Power::Running));
+    // Started without asking again.
+    assert_eq!(count(&server, "status/start"), 1);
+}
+
+#[tokio::test]
+async fn a_guest_found_stopped_on_reconnect_goes_off_without_asking() {
+    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
+    let s = open(&env);
+    connected(&s.h).await;
+    // Stopped from outside (the host, another admin): the console is cut.
+    server.set_power(VM_RUNNING, Power::Stopped);
+    wait_for_state(&s.h, SessionState::GuestOff).await;
+    s.h.close();
+    assert_eq!(closed(&s.h).await, CloseReason::UserClosed);
+}
+
+#[tokio::test]
+async fn a_shutdown_the_guest_ignores_sends_the_notice() {
+    let script = Script {
+        ignore_shutdown: true,
+        ..Script::default()
+    };
+    let (server, env) = trusted(script, VM_RUNNING, GuestKind::Qemu, good_token()).await;
+    // Real time with a short limit (the test server's replies are real I/O,
+    // which paused time would race): the shutdown limit stands in for 2 minutes.
+    let s = open_with(
+        &env,
+        ProxmoxLimits {
+            shutdown: Duration::from_millis(300),
+            ..QUICK
+        },
+    );
+    connected(&s.h).await;
+    s.h.power(PowerAction::Shutdown);
+    assert_eq!(
+        notice(&s.h).await,
+        "web-01 is still running. It may be ignoring the shutdown request; Stop turns it off."
+    );
+    assert_eq!(server.power(VM_RUNNING), Some(Power::Running));
+    // Still connected: a Stop right after works.
+    server.update_script(|s| s.ignore_shutdown = false);
+    s.h.power(PowerAction::Stop);
+    wait_for_state(&s.h, SessionState::GuestOff).await;
+}
+
+#[tokio::test]
+async fn reset_on_a_container_is_refused_without_a_call() {
+    let (server, env) = trusted(Script::default(), CT_RUNNING, GuestKind::Lxc, good_token()).await;
+    let s = open(&env);
+    connected_at(&s.h, 800, 600).await;
+    s.h.power(PowerAction::Reset);
+    assert_eq!(
+        notice(&s.h).await,
+        "dns is a container, which has no Reset. Use Reboot or Stop."
+    );
+    assert_eq!(count(&server, "status/reset"), 0);
+}
+
+#[tokio::test]
+async fn a_token_without_power_rights_gets_a_notice_and_keeps_the_console() {
+    let (server, env) = trusted(
+        Script::default(),
+        VM_RUNNING,
+        GuestKind::Qemu,
+        token(VIEWER_ID, VIEWER_SECRET),
+    )
+    .await;
+    let s = open(&env);
+    connected(&s.h).await;
+    s.h.power(PowerAction::Reboot);
+    assert_eq!(
+        notice(&s.h).await,
+        "This token can't power-manage web-01 (needs VM.PowerMgmt)"
+    );
+    assert_eq!(count(&server, "vncproxy"), 1);
+}
+
+#[tokio::test]
+async fn a_failed_power_task_says_why() {
+    let script = Script {
+        task_exit_status: Some("VM quit/powerdown failed".into()),
+        ..Script::default()
+    };
+    let (_server, env) = trusted(script, VM_RUNNING, GuestKind::Qemu, good_token()).await;
+    let s = open(&env);
+    connected(&s.h).await;
+    s.h.power(PowerAction::Shutdown);
+    assert_eq!(
+        notice(&s.h).await,
+        "Couldn't shut down web-01: VM quit/powerdown failed"
+    );
+}
+
+#[test]
+fn the_target_never_shows_the_secret() {
+    let t = target(8006, VM_RUNNING, GuestKind::Qemu, good_token());
+    assert!(!format!("{t:?}").contains(TOKEN_SECRET));
+}
+
+#[tokio::test]
+async fn a_reconnect_in_the_gap_of_our_own_reboot_retries_instead_of_going_off() {
+    let script = Script {
+        reboot_stopped_gap: Duration::from_millis(1500),
+        ..Script::default()
+    };
+    let (server, env) = trusted(script, VM_RUNNING, GuestKind::Qemu, good_token()).await;
+    let s = open(&env);
+    connected(&s.h).await;
+    s.h.power(PowerAction::Reboot);
+    // The guest shows stopped for a while and its console is cut: the first
+    // reconnect lands in the gap and must not give up.
+    let mut reconnecting = false;
+    loop {
+        match next_interesting(&s.h, "the reconnect").await {
+            SessionEvent::State(SessionState::Reconnecting { .. }) => reconnecting = true,
+            SessionEvent::State(SessionState::Connected) => break,
+            SessionEvent::State(SessionState::GuestOff) => panic!("went off mid-reboot"),
+            SessionEvent::Closed(reason) => panic!("closed: {reason:?}"),
+            _ => {}
+        }
+    }
+    assert!(reconnecting);
+    assert_eq!(server.power(VM_RUNNING), Some(Power::Running));
+}
+
+#[tokio::test]
+async fn a_guest_stopped_from_outside_still_goes_off_even_after_an_old_reboot() {
+    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
+    // No reboot from this session: nothing explains the stop.
+    let s = open(&env);
+    connected(&s.h).await;
+    server.set_power(VM_RUNNING, Power::Stopped);
+    wait_for_state(&s.h, SessionState::GuestOff).await;
+
+    // A reboot whose window has passed doesn't hide a later stop either.
+    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
+    let s = open_with(
+        &env,
+        ProxmoxLimits {
+            restart_grace: Duration::from_millis(1),
+            ..QUICK
+        },
+    );
+    connected(&s.h).await;
+    s.h.power(PowerAction::Reboot);
+    assert!(matches!(
+        next_interesting(&s.h, "the status after the reboot").await,
+        SessionEvent::GuestStatus { .. }
+    ));
+    tokio::time::sleep(Duration::from_millis(20)).await;
+    server.set_power(VM_RUNNING, Power::Stopped);
+    wait_for_state(&s.h, SessionState::GuestOff).await;
+}
+
+#[tokio::test]
+async fn a_shutdown_ends_the_restart_window() {
+    let (server, env) = trusted(Script::default(), VM_RUNNING, GuestKind::Qemu, good_token()).await;
+    let s = open(&env);
+    connected(&s.h).await;
+    s.h.power(PowerAction::Reboot);
+    assert!(matches!(
+        next_interesting(&s.h, "the status after the reboot").await,
+        SessionEvent::GuestStatus { .. }
+    ));
+    s.h.power(PowerAction::Shutdown);
+    wait_for_state(&s.h, SessionState::GuestOff).await;
+    assert_eq!(server.power(VM_RUNNING), Some(Power::Stopped));
+}
````

- [ ] **Step 2: Run this task's tests.**

```bash
cargo test -p halo-session --test proxmox --locked
cargo test -p halo-proto-proxmox -p halo-proxmox-testserver --locked
```

Expected: 27 driver tests and 4 unit tests pass; `proto-proxmox` and the test server still pass.

- [ ] **Step 3: Gate.** Run the per-task gate (Global Constraints). Expected: 684 tests pass, none fail.

- [ ] **Step 4: Commit.** Stage every file in **Files** (and `Cargo.lock` if it changed), then commit with this message, ending with your session's attribution line:

```text
feat(session): add the Proxmox console driver

ProxmoxDriver trusts the server's certificate (system trust, pin, or the
certificate prompt; a reconnect never asks), signs in with an API token
through the same prompt loop VNC uses, asks before starting a stopped
guest, then opens the guest's VNC console over the WebSocket and hands
back the ordinary VNC reader and writer (shared via vnc::start_session).

Power actions run as one-off API calls from the writer and report back
through the reader as notices, guest status, or GuestOff. A console that
drops while a reboot, shutdown or stop is pending waits for the result
instead of reconnecting into a half-stopped guest.

proto-proxmox: build the form and query strings before the awaits so the
driver's future is Send.
```


---

### Task 9: FFI — open, power and list Proxmox guests; the Swift API record

**Files:**
- Create: `crates/ffi/src/proxmox.rs`, `docs/superpowers/plans/2026-11-03-halo-ffi-proxmox-swift-api.txt`
- Modify: `Cargo.lock`, `app/Halo/Graphics/GraphicalSettings.swift`, `app/Halo/Library/Display.swift`, `app/Halo/Sessions/SessionPromptSheet.swift`, `app/Halo/Sessions/SessionTab.swift`, `app/Halo/Sessions/TabPhase.swift`, `crates/ffi/Cargo.toml`, `crates/ffi/src/graphical.rs`, `crates/ffi/src/halo_core.rs`, `crates/ffi/src/lib.rs`, `crates/ffi/src/rdp.rs`

**Interfaces:**
- **Consumes:** Task 8's `ProxmoxDriver` and `ProxmoxEnvironment`; Task 3's inspector records.
- **Produces** (`ffi`):
  - `open_graphical` routes Proxmox endpoints to `ProxmoxDriver` (with `ProxmoxEnv`); `GraphicalSession::power(PowerActionRecord)`.
  - `HaloCore::list_proxmox_guests(endpoint_id) -> Result<Vec<GuestSummaryRecord>, ProxmoxListError>` (async), with `ProxmoxListError { NoGuestToken, Untrusted { certificate: ServerCertificate }, CertificateChanged { certificate, old_sha256, old_not_after_ms }, TokenRejected, Forbidden { message }, Network { kind }, Other { message } }`.
  - `HaloCore::trust_proxmox_certificate(endpoint_id, sha256)`.
  - `docs/superpowers/plans/2026-11-03-halo-ffi-proxmox-swift-api.txt` for Plan G2.

Spec §7.4. The token is the resolved credential, inheritance included, as for RDP. `list_proxmox_guests` never prompts (spec §13). It returns a typed error that the app answers with its own sheet, and `trust_proxmox_certificate` pins only the certificate this core last saw for that address, and only if the fingerprint matches. RDP's pin lookup and storing move into shared helpers. The Swift app gets the smallest changes that keep it compiling: Plan G2 builds the UI, so the new cases are handled as "not yet", and Proxmox isn't offered in the protocol picker.

`git apply` warns about three lines with trailing whitespace in the Swift API record. They come from UniFFI's generated Swift; that's expected.

- [ ] **Step 1: Apply the change.** Save this diff to `task-9.diff` and run `git apply task-9.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index fef0609..74de8b9 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1525,7 +1525,9 @@ dependencies = [
  "halo-core-store",
  "halo-core-vault",
  "halo-framebuffer",
+ "halo-proto-proxmox",
  "halo-proto-ssh",
+ "halo-proxmox-testserver",
  "halo-rdp-testserver",
  "halo-session",
  "halo-ssh-testserver",
diff --git a/app/Halo/Graphics/GraphicalSettings.swift b/app/Halo/Graphics/GraphicalSettings.swift
index 61ca430..53f92d6 100644
--- a/app/Halo/Graphics/GraphicalSettings.swift
+++ b/app/Halo/Graphics/GraphicalSettings.swift
@@ -62,6 +62,8 @@ struct GraphicalSettings: Equatable {
         case .screenSharing: "screen_sharing.scaling"
         case .rdp: "rdp.scaling"
         case .ssh: nil
+        // Plan G2 opens Proxmox consoles and reads "proxmox.scaling".
+        case .proxmox: nil
         }
     }
 }
diff --git a/app/Halo/Library/Display.swift b/app/Halo/Library/Display.swift
index 74ea5d0..e65a2ef 100644
--- a/app/Halo/Library/Display.swift
+++ b/app/Halo/Library/Display.swift
@@ -9,6 +9,8 @@ extension ProtocolTag {
         case .ssh: "SSH"
         case .vnc: "VNC"
         case .screenSharing: "Screen Sharing"
+        // Not offered in the picker yet; Plan G2 adds the Proxmox Console UI.
+        case .proxmox: "Proxmox Console"
         }
     }
 
@@ -18,6 +20,7 @@ extension ProtocolTag {
         case .ssh: "terminal"
         case .vnc: "display"
         case .screenSharing: "macwindow"
+        case .proxmox: "server.rack"
         }
     }
 }
diff --git a/app/Halo/Sessions/SessionPromptSheet.swift b/app/Halo/Sessions/SessionPromptSheet.swift
index 07fd992..5df09ea 100644
--- a/app/Halo/Sessions/SessionPromptSheet.swift
+++ b/app/Halo/Sessions/SessionPromptSheet.swift
@@ -264,6 +264,9 @@ struct CredentialPromptView: View {
                             .font(.footnote)
                             .foregroundStyle(.secondary)
                     }
+                case .apiToken:
+                    // Plan G2 adds the token sheet; until then Cancel is the only way out.
+                    Text("Signing in to Proxmox isn't available yet.")
                 }
                 if canSave {
                     Toggle(saveLabel, isOn: $save).accessibilityIdentifier("promptSave")
diff --git a/app/Halo/Sessions/SessionTab.swift b/app/Halo/Sessions/SessionTab.swift
index ec82eb9..afffe56 100644
--- a/app/Halo/Sessions/SessionTab.swift
+++ b/app/Halo/Sessions/SessionTab.swift
@@ -218,6 +218,12 @@ final class SessionTab: Identifiable {
             prompt = .certificate(promptId: id, details: CertificateDetails(
                 host: host, port: port, sha256: sha256, subject: subject, issuer: issuer, notBeforeMs: notBeforeMs,
                 notAfterMs: notAfterMs, trustedBySystem: trustedBySystem, nameMatches: nameMatches, kind: kind))
+        case .startGuestPrompt(let id, _):
+            // Plan G2 adds its sheet; until then a stopped guest is not started (Cancel).
+            session?.answerTrust(promptId: id, trust: false)
+        case .guestStatus:
+            // Plan G2 shows the power state.
+            break
         case .desktopResized(let width, let height):
             graphics?.desktopResized(width: width, height: height)
         case .cursor(let width, let height, let hotspotX, let hotspotY, let rgba):
diff --git a/app/Halo/Sessions/TabPhase.swift b/app/Halo/Sessions/TabPhase.swift
index 914fd5d..6db9e4f 100644
--- a/app/Halo/Sessions/TabPhase.swift
+++ b/app/Halo/Sessions/TabPhase.swift
@@ -18,6 +18,8 @@ enum TabPhase: Equatable {
         case .authenticating: self = .authenticating
         case .connected: self = .connected
         case .reconnecting(let attempt, let secs): self = .reconnecting(attempt: attempt, nextRetrySecs: secs)
+        // Plan G2 adds the off screen with its Start button; until then the tab only offers Close.
+        case .guestOff: self = .unavailable("This guest is off. Halo can't start it yet.")
         }
     }
 
diff --git a/crates/ffi/Cargo.toml b/crates/ffi/Cargo.toml
index d0da061..c583858 100644
--- a/crates/ffi/Cargo.toml
+++ b/crates/ffi/Cargo.toml
@@ -18,6 +18,7 @@ halo-core-model.workspace = true
 halo-core-vault.workspace = true
 halo-core-store.workspace = true
 halo-proto-ssh.workspace = true
+halo-proto-proxmox.workspace = true
 halo-session.workspace = true
 halo-framebuffer.workspace = true
 uniffi.workspace = true
@@ -30,5 +31,6 @@ halo-core-vault = { workspace = true, features = ["test-support"] }
 halo-ssh-testserver.workspace = true
 halo-vnc-testserver.workspace = true
 halo-rdp-testserver.workspace = true
+halo-proxmox-testserver.workspace = true
 tempfile.workspace = true
 tokio.workspace = true
diff --git a/crates/ffi/src/graphical.rs b/crates/ffi/src/graphical.rs
index b7d4aaf..a2712d7 100644
--- a/crates/ffi/src/graphical.rs
+++ b/crates/ffi/src/graphical.rs
@@ -13,6 +13,7 @@ use zeroize::Zeroizing;
 
 use crate::error::HaloError;
 use crate::halo_core::{ChangeSet, HaloCore};
+use crate::proxmox::{resolve_proxmox, PowerActionRecord, ProxmoxEnv};
 use crate::rdp::{resolve_rdp, RdpEnv};
 use crate::session::{
     env_error, host_of, is_password, openable, own_credential, save_typed, CredentialAnswer,
@@ -97,7 +98,7 @@ pub struct AudioChunk {
     pub pcm: Vec<u8>,
 }
 
-/// One open RDP, VNC or Screen Sharing session. Dropping it closes the connection.
+/// One open RDP, VNC, Screen Sharing or Proxmox Console session. Dropping it closes the connection.
 #[derive(uniffi::Object)]
 pub struct GraphicalSession {
     handle: hs::SessionHandle,
@@ -167,6 +168,12 @@ impl GraphicalSession {
         }
     }
 
+    /// Starts, reboots, shuts down, resets or stops the guest (Proxmox).
+    /// Other connections ignore it.
+    pub fn power(&self, action: PowerActionRecord) {
+        self.handle.power(action.into());
+    }
+
     pub fn input(&self, event: InputEvent) {
         self.handle.input(event.into());
     }
@@ -355,9 +362,16 @@ impl HaloCore {
         let endpoint = parse_id(&endpoint_id)?;
         let (host, protocol) = self.read(|tree, creds| {
             let host = host_of(tree, endpoint).ok_or_else(HaloError::not_found)?;
-            if let EffectiveSettings::Rdp(_) = openable(tree, host, endpoint)?.0.settings {
-                resolve_rdp(tree, creds, host, endpoint)?;
-                return Ok((host, Protocol::Rdp));
+            match openable(tree, host, endpoint)?.0.settings {
+                EffectiveSettings::Rdp(_) => {
+                    resolve_rdp(tree, creds, host, endpoint)?;
+                    return Ok((host, Protocol::Rdp));
+                }
+                EffectiveSettings::Proxmox(_) => {
+                    resolve_proxmox(tree, creds, host, endpoint)?;
+                    return Ok((host, Protocol::Proxmox));
+                }
+                _ => {}
             }
             let (_, protocol) = resolve_target(tree, creds, host, endpoint)?;
             Ok((host, protocol))
@@ -388,6 +402,26 @@ impl HaloCore {
                 audio: Some(audio),
             }));
         }
+        if protocol == Protocol::Proxmox {
+            let env = Arc::new(ProxmoxEnv {
+                core: Arc::downgrade(&self),
+                host,
+                endpoint,
+            });
+            // Only a container's console uses the size; a VM keeps its own.
+            let open = hs::RemoteSize {
+                width: view.width,
+                height: view.height,
+                scale_percent: 100,
+            };
+            let driver = hs::ProxmoxDriver::new(env, fb.clone(), open);
+            let handle = manager.open(driver, hs::TermSize::DEFAULT);
+            return Ok(Arc::new(GraphicalSession {
+                handle,
+                fb,
+                audio: None,
+            }));
+        }
         let env = Arc::new(GraphicalEnv {
             core: Arc::downgrade(&self),
             host,
@@ -477,13 +511,6 @@ mod tests {
             .err()
             .unwrap();
         assert_eq!(err.kind(), ErrorKind::Invalid);
-        let (_, proxmox) = add_host(&core, 8006, Protocol::Proxmox, None);
-        let err = core
-            .clone()
-            .open_graphical(proxmox.to_string(), view())
-            .err()
-            .unwrap();
-        assert_eq!(err.kind(), ErrorKind::Invalid);
         let (_, vnc) = add_host(&core, 5900, Protocol::Vnc, None);
         let err = core
             .clone()
diff --git a/crates/ffi/src/halo_core.rs b/crates/ffi/src/halo_core.rs
index 32487a0..b4ff928 100644
--- a/crates/ffi/src/halo_core.rs
+++ b/crates/ffi/src/halo_core.rs
@@ -1,4 +1,4 @@
-use std::collections::BTreeMap;
+use std::collections::{BTreeMap, HashMap};
 use std::fmt;
 use std::path::{Path, PathBuf};
 use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
@@ -110,6 +110,9 @@ pub struct HaloCore {
     /// Halo's data folder (snapshots go in `snapshots/` inside it).
     pub(crate) data_dir: PathBuf,
     pub(crate) sync_listener: Mutex<Option<Arc<dyn crate::sync::SyncListener>>>,
+    /// The certificate `list_proxmox_guests` last saw for each host and port;
+    /// `trust_proxmox_certificate` pins only one of these.
+    pub(crate) proxmox_seen: Mutex<HashMap<(String, u16), halo_session::CertInfo>>,
 }
 
 /// The header changed while a slow header update was running; retryable.
@@ -155,6 +158,7 @@ impl HaloCore {
             sessions: OnceLock::new(),
             data_dir: data_dir.to_path_buf(),
             sync_listener: Mutex::new(None),
+            proxmox_seen: Mutex::new(HashMap::new()),
         }))
     }
 
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index fa5e45e..fd5cc2a 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -13,6 +13,7 @@ mod graphical;
 mod halo_core;
 mod inspector;
 mod keys;
+mod proxmox;
 mod rdp;
 mod session;
 mod sync;
@@ -33,6 +34,7 @@ pub use inspector::{
     InspectorModel, InspectorSection, OriginModel, Target,
 };
 pub use keys::SshPublicKeyInfo;
+pub use proxmox::{GuestSummaryRecord, PowerActionRecord, ProxmoxListError, ServerCertificate};
 pub use session::{
     CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, InsecureKind,
     KbdQuestion, NetworkKind, PromptReason, SessionEvent, SessionState, SshSession, TrustKind,
diff --git a/crates/ffi/src/proxmox.rs b/crates/ffi/src/proxmox.rs
new file mode 100644
index 0000000..e4d0fd2
--- /dev/null
+++ b/crates/ffi/src/proxmox.rs
@@ -0,0 +1,755 @@
+//! The vault as a Proxmox session sees it (its settings, token, pinned
+//! certificate and what the user typed), plus the guest list the inspector's
+//! picker shows and the certificate it offers to trust.
+
+// The certificate details travel inside the error, so the app can show them;
+// boxing them would change the Swift API.
+#![allow(clippy::result_large_err)]
+
+use std::sync::{Arc, Weak};
+use std::time::Duration;
+
+use halo_core_model::{
+    CredRef, Credential, CredentialSecret, EffectiveSettings, GuestKind, Protocol, Tree,
+};
+use halo_proto_proxmox::model::{GuestState, Kind};
+use halo_proto_proxmox::{tls, Api, ApiToken, ProxmoxError};
+use halo_proto_ssh::Typed;
+use halo_session as hs;
+use halo_session::{EnvError, SaveOffer};
+use uuid::Uuid;
+
+use crate::error::HaloError;
+use crate::halo_core::{ChangeSet, HaloCore};
+use crate::inspector::GuestKindRecord;
+use crate::rdp::{find_pin, store_pin};
+use crate::session::{
+    env_error, host_of, is_password, openable, own_credential, save_typed, GuestPower, NetworkKind,
+};
+use crate::tree::parse_id;
+
+/// How long the guest list waits for the server to answer a connection.
+const LIST_TIMEOUT: Duration = Duration::from_secs(10);
+
+/// What the user can do to a running guest from the toolbar.
+#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
+pub enum PowerActionRecord {
+    Start,
+    Reboot,
+    Shutdown,
+    Reset,
+    Stop,
+}
+
+impl From<PowerActionRecord> for hs::PowerAction {
+    fn from(a: PowerActionRecord) -> Self {
+        match a {
+            PowerActionRecord::Start => Self::Start,
+            PowerActionRecord::Reboot => Self::Reboot,
+            PowerActionRecord::Shutdown => Self::Shutdown,
+            PowerActionRecord::Reset => Self::Reset,
+            PowerActionRecord::Stop => Self::Stop,
+        }
+    }
+}
+
+/// One guest in the picker. `name` is display only.
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct GuestSummaryRecord {
+    pub node: String,
+    pub vmid: u32,
+    pub kind: GuestKindRecord,
+    pub name: Option<String>,
+    pub state: GuestPower,
+}
+
+/// A server certificate the user is asked about. Times are Unix ms.
+#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
+pub struct ServerCertificate {
+    pub host: String,
+    pub port: u16,
+    pub sha256: String,
+    pub subject: String,
+    pub issuer: String,
+    pub not_before_ms: i64,
+    pub not_after_ms: i64,
+    pub trusted_by_system: bool,
+    pub name_matches: bool,
+}
+
+/// Why the guest list couldn't be had. The list never asks the user anything;
+/// the app answers each case itself and calls again.
+#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
+pub enum ProxmoxListError {
+    /// The connection has no API token to list with.
+    #[error("There is no API token for this server.")]
+    NoGuestToken,
+    /// No certificate is pinned and the system doesn't vouch for this one.
+    /// `trust_proxmox_certificate` pins it, once the user agrees.
+    #[error("Halo doesn't know this server's certificate yet.")]
+    Untrusted { certificate: ServerCertificate },
+    /// The server's certificate isn't the pinned one.
+    #[error("This server's certificate has changed.")]
+    CertificateChanged {
+        certificate: ServerCertificate,
+        old_sha256: String,
+        old_not_after_ms: i64,
+    },
+    #[error("The API token was rejected.")]
+    TokenRejected,
+    #[error("{message}")]
+    Forbidden { message: String },
+    #[error("Couldn't reach the server.")]
+    Network { kind: NetworkKind },
+    #[error("{message}")]
+    Other { message: String },
+}
+
+fn other(message: impl Into<String>) -> ProxmoxListError {
+    ProxmoxListError::Other {
+        message: message.into(),
+    }
+}
+
+impl From<HaloError> for ProxmoxListError {
+    fn from(e: HaloError) -> Self {
+        other(e.to_string())
+    }
+}
+
+fn kind_of(k: GuestKind) -> Kind {
+    match k {
+        GuestKind::Qemu => Kind::Qemu,
+        GuestKind::Lxc => Kind::Lxc,
+    }
+}
+
+fn api_token(c: &Credential) -> Option<ApiToken> {
+    match &c.secret {
+        // The token id is the credential's user name, the secret its password.
+        CredentialSecret::Password { password } => {
+            Some(ApiToken::new(c.username.clone(), password.expose()))
+        }
+        CredentialSecret::SshKey { .. } => None,
+    }
+}
+
+/// Resolves one Proxmox connection. Runs under the core lock. Like RDP, the
+/// token is the resolved credential, inherited or not.
+pub(crate) fn resolve_proxmox(
+    tree: &Tree,
+    credentials: &std::collections::BTreeMap<Uuid, Credential>,
+    host: Uuid,
+    endpoint: Uuid,
+) -> Result<hs::ProxmoxTarget, HaloError> {
+    let (eff, address) = openable(tree, host, endpoint)?;
+    let EffectiveSettings::Proxmox(p) = &eff.settings else {
+        return Err(HaloError::invalid("This isn't a Proxmox connection."));
+    };
+    let token = match eff.credential.value {
+        CredRef::Saved(id) => credentials.get(&id).and_then(api_token),
+        _ => None,
+    };
+    let own = own_credential(eff.credential.origin, eff.credential.value)
+        .and_then(|id| credentials.get(&id));
+    Ok(hs::ProxmoxTarget {
+        host: address,
+        port: eff.port.value,
+        guest: p.guest.as_ref().map(|g| hs::ProxmoxGuestTarget {
+            guest: hs::GuestRef {
+                node: g.node.clone(),
+                vmid: g.vmid,
+                kind: kind_of(g.kind),
+            },
+            name: g.name.clone(),
+        }),
+        token,
+        view_only: p.console.view_only.value,
+        save: SaveOffer {
+            can_save: true,
+            replaces: is_password(own),
+        },
+    })
+}
+
+pub(crate) struct ProxmoxEnv {
+    pub(crate) core: Weak<HaloCore>,
+    pub(crate) host: Uuid,
+    pub(crate) endpoint: Uuid,
+}
+
+impl ProxmoxEnv {
+    fn core(&self) -> Result<Arc<HaloCore>, EnvError> {
+        self.core
+            .upgrade()
+            .ok_or_else(|| EnvError::Other("Halo has closed.".into()))
+    }
+}
+
+impl hs::ProxmoxEnvironment for ProxmoxEnv {
+    fn resolve(&self) -> Result<hs::ProxmoxTarget, EnvError> {
+        self.core()?
+            .read(|tree, creds| resolve_proxmox(tree, creds, self.host, self.endpoint))
+            .map_err(env_error)
+    }
+
+    fn pinned_cert(&self, host: &str, port: u16) -> Result<Option<hs::PinnedCertInfo>, EnvError> {
+        find_pin(&*self.core()?, host, port).map_err(env_error)
+    }
+
+    fn pin_cert(&self, host: &str, port: u16, cert: &hs::CertInfo) -> Result<(), EnvError> {
+        store_pin(&*self.core()?, Protocol::Proxmox, host, port, cert).map_err(env_error)
+    }
+
+    fn save_typed(&self, typed: &ApiToken) -> Result<(), EnvError> {
+        let (host, endpoint) = (self.host, self.endpoint);
+        let typed = Typed::Password {
+            username: typed.id.clone(),
+            password: typed.secret.clone(),
+        };
+        self.core()?
+            .write(move |repo, tree, credentials, now| {
+                save_typed(repo, tree, credentials, host, endpoint, true, typed, now)?;
+                Ok((
+                    (),
+                    ChangeSet {
+                        nodes: vec![host.to_string()],
+                        credentials: true,
+                        ..ChangeSet::default()
+                    },
+                ))
+            })
+            .map_err(env_error)
+    }
+}
+
+fn details(host: &str, port: u16, c: &hs::CertInfo) -> ServerCertificate {
+    ServerCertificate {
+        host: host.to_owned(),
+        port,
+        sha256: c.sha256.clone(),
+        subject: c.subject.clone(),
+        issuer: c.issuer.clone(),
+        not_before_ms: c.not_before_ms,
+        not_after_ms: c.not_after_ms,
+        trusted_by_system: c.trusted_by_system,
+        name_matches: c.name_matches,
+    }
+}
+
+fn list_error(e: ProxmoxError) -> ProxmoxListError {
+    let network = |kind| ProxmoxListError::Network { kind };
+    match e {
+        ProxmoxError::Dns => network(NetworkKind::Dns),
+        ProxmoxError::Refused => network(NetworkKind::Refused),
+        ProxmoxError::Timeout => network(NetworkKind::Timeout),
+        ProxmoxError::Unreachable => network(NetworkKind::Unreachable),
+        ProxmoxError::Lost => network(NetworkKind::Lost),
+        ProxmoxError::Unauthorized => ProxmoxListError::TokenRejected,
+        ProxmoxError::Forbidden(message) => ProxmoxListError::Forbidden { message },
+        ProxmoxError::CertChanged => {
+            other("The server's certificate changed while Halo was asking. Try again.")
+        }
+        ProxmoxError::TooOld => other("This Proxmox VE is too old for Halo's console."),
+        ProxmoxError::NoSuchGuest => other("Proxmox couldn't find that."),
+        ProxmoxError::Server(message) => other(message),
+        ProxmoxError::Protocol(_) => other("Proxmox sent a reply Halo couldn't read."),
+    }
+}
+
+fn summary(g: halo_proto_proxmox::model::GuestSummary) -> GuestSummaryRecord {
+    GuestSummaryRecord {
+        node: g.node,
+        vmid: g.vmid,
+        kind: match g.kind {
+            Kind::Qemu => GuestKindRecord::Qemu,
+            Kind::Lxc => GuestKindRecord::Lxc,
+        },
+        name: g.name,
+        state: match g.state {
+            GuestState::Running => GuestPower::Running,
+            GuestState::Stopped => GuestPower::Stopped,
+            GuestState::Paused => GuestPower::Paused,
+            GuestState::Other(_) => GuestPower::Unknown,
+        },
+    }
+}
+
+/// The endpoint's server address and token, before anything is sent.
+fn resolve_server(
+    core: &HaloCore,
+    endpoint_id: &str,
+) -> Result<hs::ProxmoxTarget, ProxmoxListError> {
+    let endpoint = parse_id(endpoint_id)?;
+    Ok(core.read(|tree, creds| {
+        let host = host_of(tree, endpoint).ok_or_else(HaloError::not_found)?;
+        resolve_proxmox(tree, creds, host, endpoint)
+    })?)
+}
+
+async fn list_guests(
+    core: Arc<HaloCore>,
+    endpoint_id: String,
+) -> Result<Vec<GuestSummaryRecord>, ProxmoxListError> {
+    let target = resolve_server(&core, &endpoint_id)?;
+    let Some(token) = target.token else {
+        return Err(ProxmoxListError::NoGuestToken);
+    };
+    let (host, port) = (target.host, target.port);
+    let (tls, cert, presented) = tls::open_presented(&host, port, LIST_TIMEOUT, None)
+        .await
+        .map_err(list_error)?;
+    drop(tls);
+    core.proxmox_seen
+        .lock()
+        .unwrap_or_else(|e| e.into_inner())
+        .insert((host.clone(), port), cert.clone());
+    match find_pin(&core, &host, port)? {
+        Some(pin) if pin.sha256 == cert.sha256 => {}
+        Some(pin) => {
+            return Err(ProxmoxListError::CertificateChanged {
+                certificate: details(&host, port, &cert),
+                old_sha256: pin.sha256,
+                old_not_after_ms: pin.not_after_ms,
+            })
+        }
+        None => {
+            let trusted_by_system = tls::check_system_trust(&presented, &host).await;
+            if !(trusted_by_system && cert.name_matches) {
+                let mut certificate = details(&host, port, &cert);
+                certificate.trusted_by_system = trusted_by_system;
+                return Err(ProxmoxListError::Untrusted { certificate });
+            }
+        }
+    }
+    let guests = Api::new(&host, port, token, cert.sha256)
+        .list_guests()
+        .await
+        .map_err(list_error)?;
+    Ok(guests.into_iter().map(summary).collect())
+}
+
+#[uniffi::export]
+impl HaloCore {
+    /// The cluster's guests, for the inspector's picker. Never asks the user
+    /// anything: a missing token or an unknown or changed certificate comes
+    /// back as an error the app answers, then calls again.
+    pub async fn list_proxmox_guests(
+        self: Arc<Self>,
+        endpoint_id: String,
+    ) -> Result<Vec<GuestSummaryRecord>, ProxmoxListError> {
+        let runtime = self.session_manager()?.runtime().clone();
+        runtime
+            .spawn(list_guests(self, endpoint_id))
+            .await
+            .map_err(|_| other("Halo couldn't ask the server."))?
+    }
+
+    /// Pins the certificate the last `list_proxmox_guests` saw for this
+    /// connection's server, if `sha256` is that certificate's fingerprint.
+    pub fn trust_proxmox_certificate(
+        &self,
+        endpoint_id: String,
+        sha256: String,
+    ) -> Result<(), HaloError> {
+        let target = resolve_server(self, &endpoint_id).map_err(|e| match e {
+            ProxmoxListError::Other { message } => HaloError::invalid(&message),
+            e => HaloError::invalid(&e.to_string()),
+        })?;
+        let seen = self
+            .proxmox_seen
+            .lock()
+            .unwrap_or_else(|e| e.into_inner())
+            .get(&(target.host.clone(), target.port))
+            .cloned();
+        match seen {
+            Some(cert) if cert.sha256.eq_ignore_ascii_case(&sha256) => {
+                store_pin(self, Protocol::Proxmox, &target.host, target.port, &cert)
+            }
+            _ => Err(HaloError::invalid(
+                "That isn't the certificate Halo saw from this server. Check again.",
+            )),
+        }
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use halo_core_model::{Endpoint, Inheritable, Node, ProtocolSettings, SecretText};
+    use halo_proxmox_testserver::{Script, Step, TestPveServer};
+
+    use super::*;
+    use crate::graphical::{GraphicalOpen, GraphicalSession};
+    use crate::halo_core::unlocked_test_core;
+    use crate::session::{SessionEvent, SessionState};
+
+    fn token(id: &str, secret: &str) -> Credential {
+        Credential {
+            id: Uuid::new_v4(),
+            name: "pve".into(),
+            username: id.into(),
+            domain: None,
+            secret: CredentialSecret::Password {
+                password: SecretText::new(secret),
+            },
+        }
+    }
+
+    /// A host at 127.0.0.1:`port` with one Proxmox connection.
+    fn add_pve(core: &HaloCore, port: u16, credential: Option<Credential>) -> (Uuid, Uuid) {
+        core.write(move |repo, tree, creds, now| {
+            let mut node = Node::new_host("pve", None, "a", "127.0.0.1");
+            let host = node.as_host_mut().unwrap();
+            if let Some(c) = credential {
+                repo.save_credential(&c, now).unwrap();
+                host.credential = CredRef::Saved(c.id);
+                creds.insert(c.id, c);
+            }
+            let mut ep = Endpoint::new(ProtocolSettings::new_default(Protocol::Proxmox));
+            ep.port = Inheritable::Value(port);
+            let endpoint = host.add_endpoint(ep);
+            repo.save_node(&node, now).unwrap();
+            let ids = (node.id, endpoint);
+            tree.upsert(node);
+            Ok((ids, ChangeSet::default()))
+        })
+        .unwrap()
+    }
+
+    #[test]
+    fn the_resolved_credential_is_the_token() {
+        let (_d, core) = unlocked_test_core();
+        let (host, endpoint) = add_pve(&core, 8006, Some(token("halo@pve!test", "s3cret")));
+        let target = core
+            .read(|tree, creds| resolve_proxmox(tree, creds, host, endpoint))
+            .unwrap();
+        let t = target.token.unwrap();
+        assert_eq!(
+            (t.id.as_str(), t.secret.as_str()),
+            ("halo@pve!test", "s3cret")
+        );
+        assert_eq!((target.port, target.host.as_str()), (8006, "127.0.0.1"));
+        assert!(target.guest.is_none());
+        let (_, bare) = add_pve(&core, 8006, None);
+        let host = core
+            .read(|tree, _| Ok(host_of(tree, bare).unwrap()))
+            .unwrap();
+        let target = core
+            .read(|tree, creds| resolve_proxmox(tree, creds, host, bare))
+            .unwrap();
+        assert!(target.token.is_none());
+    }
+
+    #[test]
+    fn power_actions_map_one_to_one() {
+        use hs::PowerAction as P;
+        assert_eq!(P::from(PowerActionRecord::Start), P::Start);
+        assert_eq!(P::from(PowerActionRecord::Reboot), P::Reboot);
+        assert_eq!(P::from(PowerActionRecord::Shutdown), P::Shutdown);
+        assert_eq!(P::from(PowerActionRecord::Reset), P::Reset);
+        assert_eq!(P::from(PowerActionRecord::Stop), P::Stop);
+    }
+
+    #[tokio::test(flavor = "multi_thread")]
+    async fn without_a_token_the_list_says_so_before_any_network() {
+        let (_d, core) = unlocked_test_core();
+        let (_, endpoint) = add_pve(&core, 1, None);
+        let err = core
+            .clone()
+            .list_proxmox_guests(endpoint.to_string())
+            .await
+            .unwrap_err();
+        assert_eq!(err, ProxmoxListError::NoGuestToken);
+    }
+
+    #[tokio::test(flavor = "multi_thread")]
+    async fn an_unknown_certificate_is_offered_then_pinned_and_the_list_works() {
+        let server = TestPveServer::start(Script::default()).await;
+        let (_d, core) = unlocked_test_core();
+        let (_, endpoint) = add_pve(
+            &core,
+            server.port(),
+            Some(token("halo@pve!test", "halo-test-secret")),
+        );
+        let id = endpoint.to_string();
+        let ProxmoxListError::Untrusted { certificate } = core
+            .clone()
+            .list_proxmox_guests(id.clone())
+            .await
+            .unwrap_err()
+        else {
+            panic!("expected Untrusted");
+        };
+        assert_eq!(certificate.sha256, server.certificate_fingerprint());
+        assert_eq!(certificate.port, server.port());
+        assert!(
+            server.requests().is_empty(),
+            "nothing is sent to an untrusted server"
+        );
+
+        // Only the certificate this core saw can be pinned.
+        let err = core
+            .trust_proxmox_certificate(id.clone(), "00:11".into())
+            .unwrap_err();
+        assert_eq!(err.kind(), crate::error::ErrorKind::Invalid);
+        assert!(core
+            .with_repo(|repo, now| repo
+                .find_pinned_cert("127.0.0.1", server.port(), now)
+                .map_err(HaloError::from_repo))
+            .unwrap()
+            .is_none());
+
+        core.trust_proxmox_certificate(id.clone(), certificate.sha256.clone())
+            .unwrap();
+        let guests = core.clone().list_proxmox_guests(id.clone()).await.unwrap();
+        let web = guests.iter().find(|g| g.vmid == 100).unwrap();
+        assert_eq!(
+            (web.node.as_str(), web.kind, web.name.as_deref(), web.state),
+            (
+                "pve1",
+                GuestKindRecord::Qemu,
+                Some("web-01"),
+                GuestPower::Running
+            )
+        );
+        let db = guests.iter().find(|g| g.vmid == 101).unwrap();
+        assert_eq!(db.state, GuestPower::Stopped);
+        let ct = guests.iter().find(|g| g.vmid == 200).unwrap();
+        assert_eq!(ct.kind, GuestKindRecord::Lxc);
+        assert_eq!(guests.len(), 3, "templates are left out");
+
+        // The pin is Proxmox's and survives: a rotated certificate is a change.
+        server.rotate_cert();
+        let ProxmoxListError::CertificateChanged {
+            certificate: new,
+            old_sha256,
+            ..
+        } = core.clone().list_proxmox_guests(id).await.unwrap_err()
+        else {
+            panic!("expected CertificateChanged");
+        };
+        assert_eq!(old_sha256, certificate.sha256);
+        assert_eq!(new.sha256, server.certificate_fingerprint());
+        assert_ne!(new.sha256, old_sha256);
+    }
+
+    #[tokio::test(flavor = "multi_thread")]
+    async fn token_and_privilege_failures_and_a_closed_port_have_their_own_errors() {
+        let server = TestPveServer::start(Script::default()).await;
+        let (_d, core) = unlocked_test_core();
+        let (_, wrong) = add_pve(&core, server.port(), Some(token("halo@pve!test", "nope")));
+        let id = wrong.to_string();
+        let ProxmoxListError::Untrusted { certificate } = core
+            .clone()
+            .list_proxmox_guests(id.clone())
+            .await
+            .unwrap_err()
+        else {
+            panic!("expected Untrusted");
+        };
+        core.trust_proxmox_certificate(id.clone(), certificate.sha256)
+            .unwrap();
+        assert_eq!(
+            core.clone().list_proxmox_guests(id).await.unwrap_err(),
+            ProxmoxListError::TokenRejected
+        );
+
+        // A token without rights to list is told so, in Proxmox's words.
+        server.update_script(|s| s.fail.push((Step::Resources, 403)));
+        let (_, right) = add_pve(
+            &core,
+            server.port(),
+            Some(token("halo@pve!test", "halo-test-secret")),
+        );
+        let ProxmoxListError::Forbidden { message } = core
+            .clone()
+            .list_proxmox_guests(right.to_string())
+            .await
+            .unwrap_err()
+        else {
+            panic!("expected Forbidden");
+        };
+        assert!(!message.is_empty());
+
+        // The pin is per host and port, so a refused port is a network error
+        // before any certificate is seen.
+        let closed = {
+            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
+            l.local_addr().unwrap().port()
+        };
+        let (_, refused) = add_pve(
+            &core,
+            closed,
+            Some(token("halo@pve!test", "halo-test-secret")),
+        );
+        assert_eq!(
+            core.clone()
+                .list_proxmox_guests(refused.to_string())
+                .await
+                .unwrap_err(),
+            ProxmoxListError::Network {
+                kind: NetworkKind::Refused
+            }
+        );
+    }
+
+    #[test]
+    fn trusting_needs_a_certificate_this_core_has_seen() {
+        let (_d, core) = unlocked_test_core();
+        let (_, endpoint) = add_pve(&core, 8006, Some(token("a@pve!t", "s")));
+        let err = core
+            .trust_proxmox_certificate(endpoint.to_string(), "AA".into())
+            .unwrap_err();
+        assert_eq!(err.kind(), crate::error::ErrorKind::Invalid);
+    }
+
+    fn choose_guest(core: &HaloCore, host: Uuid, endpoint: Uuid, vmid: u32) {
+        core.set_proxmox_guest(
+            host.to_string(),
+            endpoint.to_string(),
+            Some(crate::inspector::ProxmoxGuestRecord {
+                node: "pve1".into(),
+                vmid,
+                kind: GuestKindRecord::Qemu,
+                name: None,
+            }),
+        )
+        .unwrap();
+    }
+
+    fn view() -> GraphicalOpen {
+        GraphicalOpen {
+            width: 640,
+            height: 480,
+            scale_percent: 100,
+            keyboard_layout: "en-US".into(),
+        }
+    }
+
+    /// The next event `pick` wants, within 10 s; others are skipped.
+    async fn until<T>(s: &GraphicalSession, mut pick: impl FnMut(SessionEvent) -> Option<T>) -> T {
+        loop {
+            let e = tokio::time::timeout(Duration::from_secs(10), s.next_event())
+                .await
+                .expect("an event in time");
+            if let Some(found) = pick(e) {
+                return found;
+            }
+        }
+    }
+
+    #[tokio::test(flavor = "multi_thread")]
+    async fn a_proxmox_console_opens_pins_its_certificate_and_follows_power() {
+        let server = TestPveServer::start(Script::default()).await;
+        let (_d, core) = unlocked_test_core();
+        let (host, endpoint) = add_pve(
+            &core,
+            server.port(),
+            Some(token("halo@pve!test", "halo-test-secret")),
+        );
+        choose_guest(&core, host, endpoint, 100);
+        let s = core
+            .clone()
+            .open_graphical(endpoint.to_string(), view())
+            .unwrap();
+
+        let (prompt_id, sha256) = until(&s, |e| match e {
+            SessionEvent::CertificatePrompt {
+                prompt_id, sha256, ..
+            } => Some((prompt_id, sha256)),
+            _ => None,
+        })
+        .await;
+        assert_eq!(sha256, server.certificate_fingerprint());
+        s.answer_trust(prompt_id, true);
+        until(&s, |e| {
+            matches!(
+                e,
+                SessionEvent::State {
+                    state: SessionState::Connected
+                }
+            )
+            .then_some(())
+        })
+        .await;
+        let pin = find_pin(&core, "127.0.0.1", server.port())
+            .unwrap()
+            .unwrap();
+        assert_eq!(pin.sha256, server.certificate_fingerprint());
+
+        s.power(PowerActionRecord::Shutdown);
+        until(&s, |e| {
+            matches!(
+                e,
+                SessionEvent::State {
+                    state: SessionState::GuestOff
+                }
+            )
+            .then_some(())
+        })
+        .await;
+        assert_eq!(
+            server.power(100),
+            Some(halo_proxmox_testserver::Power::Stopped)
+        );
+        s.close();
+    }
+
+    #[tokio::test(flavor = "multi_thread")]
+    async fn a_typed_token_is_saved_as_the_connections_credential() {
+        let server = TestPveServer::start(Script::default()).await;
+        let (_d, core) = unlocked_test_core();
+        let (host, endpoint) = add_pve(&core, server.port(), None);
+        choose_guest(&core, host, endpoint, 100);
+        let s = core
+            .clone()
+            .open_graphical(endpoint.to_string(), view())
+            .unwrap();
+        let prompt_id = until(&s, |e| match e {
+            SessionEvent::CertificatePrompt { prompt_id, .. } => Some(prompt_id),
+            _ => None,
+        })
+        .await;
+        s.answer_trust(prompt_id, true);
+        let (prompt_id, kind) = until(&s, |e| match e {
+            SessionEvent::CredentialPrompt {
+                prompt_id, kind, ..
+            } => Some((prompt_id, kind)),
+            _ => None,
+        })
+        .await;
+        assert_eq!(
+            kind,
+            crate::session::CredentialPromptKind::ApiToken { id_hint: None }
+        );
+        s.answer_credential(
+            prompt_id,
+            Some(crate::session::CredentialAnswer {
+                username: "halo@pve!test".into(),
+                secret: "halo-test-secret".into(),
+                save: true,
+            }),
+        );
+        until(&s, |e| {
+            matches!(
+                e,
+                SessionEvent::State {
+                    state: SessionState::Connected
+                }
+            )
+            .then_some(())
+        })
+        .await;
+        core.read(|tree, creds| {
+            let target = resolve_proxmox(tree, creds, host, endpoint)?;
+            let t = target.token.expect("the token was saved");
+            assert_eq!(
+                (t.id.as_str(), t.secret.as_str()),
+                ("halo@pve!test", "halo-test-secret")
+            );
+            Ok(())
+        })
+        .unwrap();
+        s.close();
+    }
+}
diff --git a/crates/ffi/src/rdp.rs b/crates/ffi/src/rdp.rs
index 88fec21..ab84045 100644
--- a/crates/ffi/src/rdp.rs
+++ b/crates/ffi/src/rdp.rs
@@ -86,6 +86,42 @@ fn vault_username(c: &hs::RdpCredential) -> String {
     }
 }
 
+/// The certificate pinned for `host:port`, if any (RDP and Proxmox share pins).
+pub(crate) fn find_pin(
+    core: &HaloCore,
+    host: &str,
+    port: u16,
+) -> Result<Option<hs::PinnedCertInfo>, HaloError> {
+    core.with_repo(|repo, now| {
+        repo.find_pinned_cert(host, port, now)
+            .map_err(HaloError::from_repo)
+    })
+    .map(|pin| {
+        pin.map(|p| hs::PinnedCertInfo {
+            sha256: p.sha256,
+            not_after_ms: p.not_after_ms,
+        })
+    })
+}
+
+/// Pins `cert` for `host:port`, replacing any pin.
+pub(crate) fn store_pin(
+    core: &HaloCore,
+    protocol: Protocol,
+    host: &str,
+    port: u16,
+    cert: &hs::CertInfo,
+) -> Result<(), HaloError> {
+    let (sha256, subject, not_after_ms) =
+        (cert.sha256.clone(), cert.subject.clone(), cert.not_after_ms);
+    core.with_repo(|repo, now| {
+        let pin = PinnedCert::new(host, port, protocol, sha256, subject, not_after_ms, now);
+        repo.pin_cert(pin, now)
+            .map(|_| ())
+            .map_err(HaloError::from_repo)
+    })
+}
+
 pub(crate) struct RdpEnv {
     pub(crate) core: Weak<HaloCore>,
     pub(crate) host: Uuid,
@@ -108,39 +144,11 @@ impl hs::RdpEnvironment for RdpEnv {
     }
 
     fn pinned_cert(&self, host: &str, port: u16) -> Result<Option<hs::PinnedCertInfo>, EnvError> {
-        self.core()?
-            .with_repo(|repo, now| {
-                repo.find_pinned_cert(host, port, now)
-                    .map_err(HaloError::from_repo)
-            })
-            .map(|pin| {
-                pin.map(|p| hs::PinnedCertInfo {
-                    sha256: p.sha256,
-                    not_after_ms: p.not_after_ms,
-                })
-            })
-            .map_err(env_error)
+        find_pin(&*self.core()?, host, port).map_err(env_error)
     }
 
     fn pin_cert(&self, host: &str, port: u16, cert: &hs::CertInfo) -> Result<(), EnvError> {
-        let (sha256, subject, not_after_ms) =
-            (cert.sha256.clone(), cert.subject.clone(), cert.not_after_ms);
-        self.core()?
-            .with_repo(|repo, now| {
-                let pin = PinnedCert::new(
-                    host,
-                    port,
-                    Protocol::Rdp,
-                    sha256,
-                    subject,
-                    not_after_ms,
-                    now,
-                );
-                repo.pin_cert(pin, now)
-                    .map(|_| ())
-                    .map_err(HaloError::from_repo)
-            })
-            .map_err(env_error)
+        store_pin(&*self.core()?, Protocol::Rdp, host, port, cert).map_err(env_error)
     }
 
     fn save_typed(&self, typed: &hs::RdpCredential) -> Result<(), EnvError> {
diff --git a/docs/superpowers/plans/2026-11-03-halo-ffi-proxmox-swift-api.txt b/docs/superpowers/plans/2026-11-03-halo-ffi-proxmox-swift-api.txt
new file mode 100644
index 0000000..18e15d7
--- /dev/null
+++ b/docs/superpowers/plans/2026-11-03-halo-ffi-proxmox-swift-api.txt
@@ -0,0 +1,56 @@
+902:    func power(action: PowerActionRecord) 
+1075:open func power(action: PowerActionRecord)  {try! rustCall() {
+1274:    func proxmoxGuest(host: String, endpoint: String) throws  -> ProxmoxGuestRecord?
+1283:    func setProxmoxGuest(host: String, endpoint: String, guest: ProxmoxGuestRecord?) throws 
+1308:    func listProxmoxGuests(endpointId: String) async throws  -> [GuestSummaryRecord]
+1314:    func trustProxmoxCertificate(endpointId: String, sha256: String) throws 
+1736:open func proxmoxGuest(host: String, endpoint: String)throws  -> ProxmoxGuestRecord?  {
+1834:open func listProxmoxGuests(endpointId: String)async throws  -> [GuestSummaryRecord]  {
+3971:public struct GuestSummaryRecord: Equatable, Hashable {
+3974:    public var kind: GuestKindRecord
+3976:    public var state: GuestPower
+3980:    public init(node: String, vmid: UInt32, kind: GuestKindRecord, name: String?, state: GuestPower) {
+3994:extension GuestSummaryRecord: Sendable {}
+4620:public struct ProxmoxGuestRecord: Equatable, Hashable {
+4623:    public var kind: GuestKindRecord
+4628:    public init(node: String, vmid: UInt32, kind: GuestKindRecord, name: String?) {
+4641:extension ProxmoxGuestRecord: Sendable {}
+4817:public struct ServerCertificate: Equatable, Hashable {
+4848:extension ServerCertificate: Sendable {}
+5294:    case network(kind: NetworkKind
+5586:    case apiToken(idHint: String?
+5644:        case let .apiToken(idHint):
+6268:public enum GuestKindRecord: Equatable, Hashable {
+6280:extension GuestKindRecord: Sendable {}
+6337:public enum GuestPower: Equatable, Hashable {
+6351:extension GuestPower: Sendable {}
+7186:public enum PowerActionRecord: Equatable, Hashable {
+7201:extension PowerActionRecord: Sendable {}
+7345:    case proxmox
+7375:        case 5: return .proxmox
+7401:        case .proxmox:
+7430:enum ProxmoxListError: Swift.Error, Equatable, Hashable, Foundation.LocalizedError {
+7437:    case NoGuestToken
+7442:    case Untrusted(certificate: ServerCertificate
+7447:    case CertificateChanged(certificate: ServerCertificate, oldSha256: String, oldNotAfterMs: Int64
+7449:    case TokenRejected
+7450:    case Forbidden(message: String
+7452:    case Network(kind: NetworkKind
+7454:    case Other(message: String
+7469:extension ProxmoxListError: Sendable {}
+7485:        case 1: return .NoGuestToken
+7486:        case 2: return .Untrusted(
+7489:        case 3: return .CertificateChanged(
+7494:        case 4: return .TokenRejected
+7516:        case .NoGuestToken:
+7520:        case let .Untrusted(certificate):
+7525:        case let .CertificateChanged(certificate,oldSha256,oldNotAfterMs):
+7532:        case .TokenRejected:
+7688:    case startGuestPrompt(promptId: UInt64, name: String
+7693:    case guestStatus(state: GuestPower, uptimeSecs: UInt64
+7863:        case let .startGuestPrompt(promptId,name):
+7869:        case let .guestStatus(state,uptimeSecs):
+7930:    case guestOff
+7961:        case 5: return .guestOff
+7989:        case .guestOff:
+8757:        var seq = [GuestSummaryRecord]()
````

- [ ] **Step 2: Run this task's tests.**

```bash
cargo test -p halo-ffi --locked
```

Expected: all pass, including the two end-to-end `open_graphical` tests against the test server.

- [ ] **Step 3: Build the XCFramework and the app.**

Run: `scripts/build-xcframework.sh`; expect it to end with `built …/HaloCore.xcframework`. Then, as CI does:

```bash
xcodegen generate --spec app/project.yml
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
xcodebuild build-for-testing -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

Expected: `TEST SUCCEEDED` (173 tests; 2 skip when the test servers aren't running) and `TEST BUILD SUCCEEDED`, with no warnings from Halo's own sources. Use whichever iOS runtime is installed if the default one isn't.

- [ ] **Step 4: Gate.** Run the per-task gate (Global Constraints). Expected: 692 tests pass, none fail.

- [ ] **Step 5: Commit.** Stage every file in **Files** (and `Cargo.lock` if it changed), then commit with this message, ending with your session's attribution line:

```text
feat(ffi): open Proxmox consoles, power them and list their guests

open_graphical routes a Proxmox endpoint to ProxmoxDriver, with an environment
on the core like RDP's: the token is the resolved credential (inherited or
not), certificates are pinned for Proxmox, and a typed token can be saved.
RDP's pin lookup and store move to shared helpers.

GraphicalSession::power takes a PowerActionRecord. HaloCore::list_proxmox_guests
never prompts: a missing token, an unknown or changed certificate, a rejected
token and network trouble come back as ProxmoxListError. The certificate it saw
is remembered per host and port, and trust_proxmox_certificate pins only that
one, and only if the sha256 matches.

The Swift app handles the new cases as "not yet" until Plan G2 builds the UI,
and the Swift API record for the Proxmox additions is saved.
```


---

### Task 10: CI and the spec's record of changes

**Files:**
- Modify: `.gitea/workflows/ci.yml`, `docs/superpowers/2026-10-20-core-foundation-followups.md`, `docs/superpowers/specs/2026-11-03-halo-proxmox-console-design.md`

**Interfaces:**
- **Produces:** CI with `test-pved` on 127.0.0.1:8007 (log 8008; 8009 rotates the certificate, so it isn't probed); spec §13 "Changes made while drafting G1"; follow-ups "Proxmox Console (from Plan G1)".

CI starts `test-pved` beside the other test servers and runs the `capture` feature's tests. The spec gains the bullets for what drafting changed, and the follow-ups file gains a Proxmox section.

- [ ] **Step 1: Apply the change.** Save this diff to `task-10.diff` and run `git apply task-10.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/.gitea/workflows/ci.yml b/.gitea/workflows/ci.yml
index df09aee..58948ef 100644
--- a/.gitea/workflows/ci.yml
+++ b/.gitea/workflows/ci.yml
@@ -27,6 +27,9 @@ jobs:
       # Golden-frame recordings: record a test-server session and replay it.
       - run: cargo clippy -p halo-proto-rdp --all-targets --features capture -- -D warnings
       - run: cargo test -p halo-proto-rdp --features capture --test capture
+      # The Proxmox capture feature (raw fixtures, redaction) is off by default.
+      - run: cargo test -p halo-proto-proxmox --features capture --locked
+      - run: cargo clippy -p halo-proto-proxmox --all-targets --features capture --locked -- -D warnings
 
   apple:
     # Runs alongside the rust job (a different machine) rather than after it.
@@ -54,26 +57,29 @@ jobs:
           key: apple-${{ hashFiles('Cargo.lock') }}
       - name: Build XCFramework
         run: scripts/build-xcframework.sh
-      - name: Build test-sshd, test-vncd and test-rdpd
+      - name: Build test-sshd, test-vncd, test-rdpd and test-pved
         run: |
           export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
           cargo build --locked -p halo-ssh-testserver --bin test-sshd -p halo-vnc-testserver --bin test-vncd \
-            -p halo-rdp-testserver --bin test-rdpd
-      - name: Start test-sshd, test-vncd and test-rdpd
+            -p halo-rdp-testserver --bin test-rdpd -p halo-proxmox-testserver --bin test-pved
+      - name: Start test-sshd, test-vncd, test-rdpd and test-pved
         # UI and session tests sign in to them (the simulator shares this network): test-sshd on
         # 127.0.0.1:2222, test-vncd on 127.0.0.1:5959 with the log the UI tests read on 5960, and
-        # test-rdpd on 127.0.0.1:3390 with its log on 3391 (3392 rotates its certificate, so don't probe it).
+        # test-rdpd on 127.0.0.1:3390 with its log on 3391 (3392 rotates its certificate, so don't probe it),
+        # and test-pved on 127.0.0.1:8007 with its log on 8008 (8009 rotates its certificate, so don't probe it).
         run: |
           mkdir -p build
           nohup target/debug/test-sshd --port 2222 > build/test-sshd.log 2>&1 &
           nohup target/debug/test-vncd --port 5959 > build/test-vncd.log 2>&1 &
           nohup target/debug/test-rdpd --port 3390 > build/test-rdpd.log 2>&1 &
+          nohup target/debug/test-pved --port 8007 > build/test-pved.log 2>&1 &
           for i in $(seq 1 40); do
             nc -z 127.0.0.1 2222 && nc -z 127.0.0.1 5959 && nc -z 127.0.0.1 5960 \
-              && nc -z 127.0.0.1 3390 && nc -z 127.0.0.1 3391 && exit 0
+              && nc -z 127.0.0.1 3390 && nc -z 127.0.0.1 3391 \
+              && nc -z 127.0.0.1 8007 && nc -z 127.0.0.1 8008 && exit 0
             sleep 0.5
           done
-          cat build/test-sshd.log build/test-vncd.log build/test-rdpd.log; exit 1
+          cat build/test-sshd.log build/test-vncd.log build/test-rdpd.log build/test-pved.log; exit 1
       - name: Metal Toolchain
         # SwiftTerm compiles a Metal shader. Since Xcode 26 the Metal toolchain is a separate
         # download; install it once on this runner if it's missing.
@@ -126,6 +132,7 @@ jobs:
           pkill -f "test-sshd --port 2222" || true
           pkill -f "test-vncd --port 5959" || true
           pkill -f "test-rdpd --port 3390" || true
+          pkill -f "test-pved --port 8007" || true
       - uses: actions/upload-artifact@v3
         if: failure()
         with:
diff --git a/docs/superpowers/2026-10-20-core-foundation-followups.md b/docs/superpowers/2026-10-20-core-foundation-followups.md
index 37bdecf..7287e87 100644
--- a/docs/superpowers/2026-10-20-core-foundation-followups.md
+++ b/docs/superpowers/2026-10-20-core-foundation-followups.md
@@ -69,3 +69,12 @@ These were found by the per-task and whole-branch reviews of `feat/core-foundati
 - **A hidden or inactive Halo on the Mac** keeps playing its front tab's sound. That matches §15 and the usual Mac clients; revisit if users ask.
 - **`test-rdpd`'s log lines are counted exactly** by the tests, so run one suite at a time per server.
 - **The end-to-end sound check has one block of margin,** because `FakeAudioOutput.now` stays 0. Tightening the jitter limit below 120 ms would turn it into a timeout.
+
+## Proxmox Console (from Plan G1)
+- **The QEMU reboot edge.** A VM's console survives a reboot, but a container's drops while the guest is briefly stopped. `restart_grace` (120 s) covers a reconnect in that gap only for Reboot or Reset pressed in Halo; a restart started elsewhere that stops the guest at the moment of a reconnect shows the off state until Start is pressed.
+- **System trust has no session test.** A certificate the OS trusts is accepted without a prompt, but the test server's certificate is self-signed and the OS store can't be extended in a test; only `check_system_trust` is covered, in `proto-proxmox`.
+- **VNC's RFB version isn't exposed.** `proto-vnc` agrees 3.8 with any 3.8 or later server and doesn't report the server's version, so the `capture` example prints "3.8 agreed".
+- **Golden fixtures.** `cargo run -p halo-proto-proxmox --features capture --example capture` against a real Proxmox VE still needs the user (it reads `~/.config/halo-spikes/.env`); `tests/fixtures/` holds only `.gitkeep` until then.
+- **The app's Proxmox screens are Plan G2's.** Until then the Swift app declines the start prompt, shows the off state as unavailable, stubs the API token sheet and leaves `.proxmox` out of `ProtocolTag.all` and `scalingKey`.
+- **The token's header bytes** inside hyper and tungstenite aren't zeroized; only Halo's own copies are.
+- **`Api` opens a connection per call** (`Connection: close`), so a Shut Down wait polls over a new TLS handshake each second.
diff --git a/docs/superpowers/specs/2026-11-03-halo-proxmox-console-design.md b/docs/superpowers/specs/2026-11-03-halo-proxmox-console-design.md
index 6cbec0e..e3e97f7 100644
--- a/docs/superpowers/specs/2026-11-03-halo-proxmox-console-design.md
+++ b/docs/superpowers/specs/2026-11-03-halo-proxmox-console-design.md
@@ -284,3 +284,19 @@ Read from Proxmox VE's source (`qemu-server` `src/PVE/API2/Qemu.pm` and `pve-con
 - **A container console takes a size.** The container `vncproxy` accepts `width` (16–4096) and `height` (16–2160), so a container console opens at the window's size, clamped to those limits; `vncterm` can't be resized afterwards. A VM's `vncproxy` takes no size (it refuses parameters it doesn't list), so Halo sends the size only for a container.
 - **Both calls go to the same host.** `vncproxy` starts its listener on the node that received the request (reaching another node's guest over SSH) and `vncwebsocket` connects to it on localhost, so Halo must send both to the same address — the computer's host, never a different node.
 - **`vncwebsocket` is a GET** whose `port` must be 5900–5999 and whose `vncticket` is at most 512 characters; anything else from `vncproxy` is a protocol error.
+
+Changes made while drafting G1:
+
+- **The schema stamp is per record.** `SCHEMA_VERSION` is 3, but a row is stamped 3 only when it's a computer with a Proxmox endpoint (`node_schema`); every other row, folders and deletions included, stays at `BASE_SCHEMA_VERSION` 2. A single bump would have made every record the new app writes unreadable on older apps. An older app keeps a Proxmox computer's row untouched and doesn't show it. Folders stay at 2: an older app ignores `Defaults.proxmox`, though if it re-saves the folder it drops those defaults.
+- **The guest is one value when syncing.** `core-sync` treats `/kind/endpoints/*/settings/guest` as atomic, because the guest has a `kind` key and would otherwise merge field by field with its `node` and `vmid` from different devices.
+- **`list_proxmox_guests` never prompts.** Rather than taking prompt objects, it returns `ProxmoxListError` (`NoGuestToken`, `Untrusted`, `CertificateChanged`, `TokenRejected`, `Forbidden`, `Network`, `Other`), and the app shows its own sheet. `trust_proxmox_certificate(endpoint_id, sha256)` pins the certificate last seen for that endpoint's address, and only if the fingerprint matches what was seen.
+- **`ServerCertificate`** is the record's name for a certificate in that error, because the app already has a `CertificateDetails` of its own.
+- **Pin lookup and storing are shared.** RDP and Proxmox both use `find_pin` and `store_pin`; RDP's behaviour is unchanged.
+- **A restart has a grace window.** After Reboot or Reset the driver expects the guest to show Stopped briefly (a container's console drops as it goes down). For `restart_grace` (120 s) a reconnect that finds the guest stopped retries instead of showing the guest as off. Shut Down, Stop, a successful connect or a Start end the window.
+- **A pending power action outlasts the console.** If the console drops while Reboot, Reset, Shut Down or Stop is waiting for its task, the reader holds the loss back until the result arrives, not only for Shut Down and Stop. A successful Shut Down or Stop then ends in the off state.
+- **A failed Start goes back to the off state.** Pressing Start replaces the off screen with Connecting, so a failure pushes a Notice and then `GuestOff` again.
+- **`GuestOff` closes as `RemoteClosed`** with the message "The guest is off.", so no new `CloseReason` reaches the app.
+- **Reset on a container is refused before any request.** `Api::power` returns an error for it, and the session shows a Notice ("dns is a container, which has no Reset. Use Reboot or Stop.") without calling Proxmox.
+- **Fixtures are raw.** A `capture` feature on `proto-proxmox` (as on `proto-rdp`) adds `Api::get_raw` and `post_raw` and a `redact` function; the `capture` example saves Proxmox's own bodies with tickets, passwords, UPIDs and the token id replaced. CI builds and tests it.
+- **`vncproxy`'s port is a string, and a missing guest is a 500.** Proxmox sends `"port": "5900"`, which the parser accepts as well as a number, and answers a guest that doesn't exist with HTTP 500 and "Configuration file ... does not exist", not 404. A "does not exist" message maps to `NoSuchGuest`, like a 404.
+- **A WebSocket that ends without a close frame is the end of the stream.** Proxmox cuts the console that way when a guest stops, so `WsStream` reads it as EOF rather than an error.
````

- [ ] **Step 2: Check the workflow and the server.**

```bash
ruby -ryaml -e 'YAML.load_file(".gitea/workflows/ci.yml")' && echo yaml ok
cargo build --locked -p halo-proxmox-testserver --bin test-pved
target/debug/test-pved --port 8007 & PVED=$!; sleep 1
nc -z 127.0.0.1 8007 && nc -z 127.0.0.1 8008 && echo ports ok
kill $PVED
```

Expected: `yaml ok` and `ports ok`.

- [ ] **Step 3: Gate.** Run the per-task gate (Global Constraints). Expected: 692 tests pass, none fail.

- [ ] **Step 4: Commit.** Stage every file in **Files** (and `Cargo.lock` if it changed), then commit with this message, ending with your session's attribution line:

```text
ci: start test-pved in CI and record the G1 changes

CI builds test-pved with the other test servers, starts it on 127.0.0.1:8007
(log on 8008; 8009 rotates its certificate, so it isn't probed), waits for both
ports, and runs proto-proxmox's capture feature tests and clippy beside
proto-rdp's. The Proxmox spec's section 13 lists what drafting changed, and the
follow-ups file gets a Proxmox Console section.
```


---

### Task 11: Fixtures from a real Proxmox VE (with the user present)

**Files:**
- Create: `crates/proto-proxmox/tests/fixtures/qemu-{status,guests,vncproxy,vnc}.json`, and `lxc-{…}.json` when the user has a container

**Interfaces:**
- **Consumes:** the `capture` example and `tests/fixtures.rs` (Task 6).
- **Produces:** redacted replies from a real server, which `tests/fixtures.rs` then parses on every run. This also confirms the one thing the test server can't (spec §12): that `pveproxy` accepts an API token on `vncwebsocket`.

Run this with the user present. They set up the token, which needs `VM.Console` and `VM.Audit` on the guest, and add these keys to `~/.config/halo-spikes/.env`. Never type, print or paste the token yourself:

```text
PROXMOX_HOST=…
PROXMOX_PORT=8006
PROXMOX_TOKEN_ID=…
PROXMOX_TOKEN_SECRET=…
PROXMOX_NODE=…
PROXMOX_VMID=…
PROXMOX_KIND=qemu
PROXMOX_FINGERPRINT=…
```

- [ ] **Step 1: Capture.** The first run, before `PROXMOX_FINGERPRINT` is set, sends nothing: it prints the server's certificate fingerprint and subject and stops, so confirm them with the user, then add the fingerprint (the `AB:CD:…` form) to the `.env` file and run again.

Run: `cargo run -p halo-proto-proxmox --features capture --example capture`
Expected: it prints the server's certificate fingerprint, "RFB version: 3.8 agreed", the offered security types (which include 2) and the desktop size, and writes the four files. If the console step fails with `Unauthorized`, `pveproxy` refused the token on the WebSocket: stop and report, because spec §12's fallback (ticket-cookie sign-in) is then needed.

- [ ] **Step 2: Check the redaction.** Read each file. No ticket, password, UPID, certificate or token ID may remain; each should show `<redacted>` in its place. If anything leaked, delete the files and report.

- [ ] **Step 3: Keep both kinds.** Rename the four files with a `qemu-` prefix (`qemu-status.json` and so on). If the user has a container, run Step 1 again with `PROXMOX_KIND=lxc` and its ID, check the files as in Step 2, and rename them with an `lxc-` prefix. `tests/fixtures.rs` picks the parser by the part after the last `-`.

- [ ] **Step 4: Run the fixture tests.**

Run: `cargo test -p halo-proto-proxmox --test fixtures --locked`
Expected: it passes and now parses every file. A parse failure means real Proxmox differs from the test server: fix the parser, add a matching case to the test server, and record the difference in spec §13.

- [ ] **Step 5: Gate and commit.** Run the gate, then commit the fixtures as `test(proxmox): record fixtures from a real Proxmox VE`.

---

## Spec coverage (G1)

| Spec | Tasks |
|---|---|
| §3 `halo-tls` | 1 |
| §4 `proto-vnc` over any stream | 2 |
| §5.1 TLS | 1, 6 |
| §5.2 API | 4 (parsing, errors), 6 (client) |
| §5.3 WebSocket | 4 (`WsStream`), 6 (`connect_console`) |
| §6 Model | 3 |
| §7.1 Connecting | 8 |
| §7.2 Power actions | 7 (commands), 8 (driver) |
| §7.3 Reboot, reset and the off state | 7 (machine), 8 (driver) |
| §7.4 FFI | 3 (inspector), 7 (mirrors), 9 |
| §9 Errors | 4, 6, 8 |
| §10 Testing (Rust, CI) | 5 (test server), every task's tests, 10 (CI), 11 (fixtures) |
| §11 G1 | 1–11 |
| §12 Risks | 11 (token on `vncwebsocket`) |
| §13 Changes | 10 |

§8 (the app) is Plan G2. Task 9 only keeps the app compiling.

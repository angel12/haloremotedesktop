# Halo VNC and Screen Sharing — Plan D1: Rust core

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Everything in Rust for viewing and controlling remote desktops over VNC and Apple Screen Sharing:
- a shared, zero-copy framebuffer with a C interface for the Metal view;
- an RFB 3.8 client with Apple's ARD sign-in (type 30), VNC passwords (type 2) and no password (type 1), ZRLE, CopyRect, Raw, a cursor shape, live resize and clipboard;
- a VNC session driver in the session layer, with "isn't encrypted" and "no password" approvals stored per server;
- `HaloCore.open_graphical` and a `GraphicalSession` for Swift;
- an in-process test server, and the `test-vncd` binary for Plan D2's UI tests.

Plan D2 builds the SwiftUI side (Metal view, display modes, input, toolbar, tabs) on top of this.

**Architecture:**
- **`framebuffer` crate:** one page-aligned BGRA buffer per session, with damage tracking and a raw lock that any thread can release (a Metal completion handler). A resize makes a new buffer with a new epoch; the old one lives until the UI acknowledges the new epoch.
- **`proto-vnc` crate:** the wire formats, sign-in math, decoders and the client. After sign-in, a reader task decodes updates into the framebuffer and reports other events over a channel; a writer task owns the socket's write half, so reading never waits on writing.
- **`vnc-testserver` crate:** a scriptable RFB server with a generated test pattern, used by the Rust tests, and the `test-vncd` binary.
- **`session` crate:** `VncDriver` plugs into the existing state machine (prompts, reconnects, the pulled event queue). The `Writer` trait gains graphical commands with no-op defaults, and `ReadEvent::Event` carries graphical events to the UI.
- **`ffi` crate:** `GraphicalSession`, `open_graphical`, `InputEvent`, the new `SessionEvent` cases, and the `halo_fb_*` C functions with their header in the XCFramework's module map.

**Tech Stack:** Rust 1.89+ (stable); tokio; num-bigint 0.4, md-5 0.10, aes 0.8 and des 0.8 for sign-in; flate2 for ZRLE; socket2 0.6 for TCP keepalive; libc for the page size; UniFFI 0.32.

**Spec:** `docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md` (§3–§6, §8 Rust mapping, §10, §11 Rust, §12 D1), with parent spec §6.

**Builds on:** `main` at `3e3c340` (SSH milestone done: Plans C1 and C2).

**Provenance:** Every code block in this plan was compiled and run before the plan was written, in a throwaway checkout of `3e3c340`, then replayed task by task from this document onto a fresh checkout, with the gate after each task:
- 310 Rust tests at the end (247 before), with the gate passing after every task;
- the XCFramework with `halo_fb.h` in its module map;
- the macOS and iOS Simulator app builds, with no warnings in Halo's sources;
- 58 macOS unit tests (one skipped without `test-sshd`), including the new C-interface test;
- the Swift API record, identical when regenerated from the replay.

Two existing tests look up `*.invalid` names and expect a DNS error. On a Mac whose resolver is slow to fail (Tailscale's, for one), they can time out after 15 s instead. If `an_unknown_name_is_a_dns_error` or `an_unknown_host_fails_without_retrying` fails that way, run the tests again; D1 doesn't touch them.

Copy code exactly. If something doesn't compile or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first. `rust-version` stays `1.89`.
- **Per-task gate (Rust):** after every task, these must pass:
  - `cargo build --workspace` (this also updates `Cargo.lock` when a task adds dependencies; commit the lock file with the task)
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
- **Applying diffs:** a step that says "Apply" gives a unified diff against the previous task's result. Save it to a file and run `git apply <file>`. If it doesn't apply cleanly, stop and report.
- **Unsafe code:** only `framebuffer` (the buffer itself, each block with a `// SAFETY:` comment) and `ffi` (the C functions, each documenting its contract under `# Safety`) contain `unsafe`. `proto-vnc` and `vnc-testserver` start with `#![forbid(unsafe_code)]`.
- **Secrets:** never print or log a password. `VncCredential` and `CredentialAnswer` have `Debug` impls that hide the secret; keep it that way. `Zeroizing` holds passwords in memory.
- **Test servers are test-only:** `vnc-testserver` is never a dependency of shipping code (only `[dev-dependencies]` and its own binary), and `test-vncd` binds 127.0.0.1 only.
- **Test credentials:** Screen Sharing user `halo` with password `halo-test`; VNC password `halotest`.
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec

- **No `GraphicalDriver`.** `VncDriver::new(env, fb)` takes the session's `Arc<Framebuffer>`, and the FFI keeps the same `Arc` for `framebuffer_handle`. The `Driver` trait is unchanged: `Writer` gains default no-op `input`, `send_clipboard` and `request_size`, and `ReadEvent::Event` passes graphical events through to the UI.
- **No initial size.** `open_graphical(endpoint_id)` takes no width or height. The framebuffer starts at 1×1 and takes the server's size at sign-in, and `DesktopResized` is the first event after `Connected`. The app then calls `request_size`. The session asks again after each reconnect, and the client holds a size asked for before the server has shown ExtendedDesktopSize support, sending it once support appears.
- **TCP keepalive instead of a 30 s silence timeout.** An idle desktop legitimately sends nothing while a request is outstanding, so a dead connection is found by TCP keepalive (30 s idle, then 3 probes 10 s apart).
- **Pointer coalescing moves to the app (D2).** Rust sends every `PointerMove` it gets; the app limits moves to 120 per second.
- **Framebuffer API.** `write(|pixels| …)` with `put_bgrx`, `fill` and `copy_rect` replaces `write(batch)` and `copy_rect(src, dst)`. `lock(max)` returns the damage, replacing `take_damage`. There's no "UI waiting" flag, because each write holds the lock for one rectangle only.
- **The C interface lives in `ffi`** (`crates/ffi/src/fb.rs`, header `crates/ffi/include/halo_fb.h`, added to the XCFramework's module map), so the `framebuffer` crate stays free of FFI concerns.
- **`proto-vnc` layout.** The decoders are in one `decode.rs`, the handshake is in `client.rs`, and errors are in `error.rs`.
- **Sign-in retries reconnect.** A VNC server closes the connection after a failed sign-in, so every retry opens a new connection, and no socket is held open while a prompt waits for the user.
- **Declining an insecure prompt** closes with `TrustRejected`, as declining a host key does.
- **View-only is enforced in Rust:** input and clipboard are dropped before they reach the writer. Screen Sharing has no view-only setting in the model, so it's VNC only.
- **A saved VNC password** becomes a password credential named "Password for <address>" with an empty user name.

---

### Task 1: Model and store — `resize_to_window` and `InsecureAck`

**Files:**
- Modify: `crates/core-model/src/protocol.rs`, `crates/core-model/src/resolve.rs`, `crates/core-model/src/trust.rs`, `crates/core-model/src/lib.rs`
- Modify: `crates/core-store/src/repository.rs`, `crates/core-store/src/lib.rs`
- Modify: `crates/ffi/src/inspector.rs`

**Interfaces:**
- **Produces:**
  - `VncSettings.resize_to_window` and `ScreenSharingSettings.resize_to_window: Inheritable<bool>`, `#[serde(default)]` so older records load; resolved into `EffectiveVnc.resize_to_window` and `EffectiveScreenSharing.resize_to_window: Resolved<bool>`, built-in default `true`.
  - Inspector toggles `vnc.resize_to_window` and `screen_sharing.resize_to_window`, labelled "Resize remote to window".
  - `halo_core_model::{InsecureKind { Unencrypted, NoPassword }, InsecureAck { id, host, port, protocol, kind, added_at_ms }}`, with `InsecureAck::new(host, port, protocol, kind, added_at_ms)` (normalizes the host like `KnownHost`) and `matches(host, port, kind)`.
  - `Repository::load_insecure_acks(now)`, `find_insecure_ack(host, port, kind, now) -> Option<InsecureAck>`, and `ack_insecure(host, port, protocol, kind, now) -> InsecureAck`, which keeps an existing record. Record type `RTYPE_INSECURE_ACK = "insecure_ack"`.

- [ ] **Step 1: The setting.** Apply to `crates/core-model/src/protocol.rs` (the fields and the test `records_written_before_resize_to_window_still_load`):

```diff
diff --git a/crates/core-model/src/protocol.rs b/crates/core-model/src/protocol.rs
index 6c7573b..b65ac58 100644
--- a/crates/core-model/src/protocol.rs
+++ b/crates/core-model/src/protocol.rs
@@ -110,6 +110,10 @@ pub struct VncSettings {
     pub view_only: Inheritable<bool>,
     pub clipboard: Inheritable<bool>,
     pub scaling: Inheritable<Scaling>,
+    /// Ask the server to match the window size (ExtendedDesktopSize). Added after
+    /// v1 records were written, so it defaults when missing.
+    #[serde(default)]
+    pub resize_to_window: Inheritable<bool>,
 }
 
 #[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
@@ -118,6 +122,9 @@ pub struct ScreenSharingSettings {
     pub quality: Inheritable<VncQuality>,
     pub clipboard: Inheritable<bool>,
     pub scaling: Inheritable<Scaling>,
+    /// As for VNC.
+    #[serde(default)]
+    pub resize_to_window: Inheritable<bool>,
 }
 
 /// An endpoint's own settings. The variant decides the endpoint's protocol.
@@ -196,6 +203,23 @@ mod tests {
     use super::*;
     use uuid::Uuid;
 
+    #[test]
+    fn records_written_before_resize_to_window_still_load() {
+        let old = r#"{"protocol":"vnc","quality":{"mode":"inherit"},"view_only":{"mode":"inherit"},"clipboard":{"mode":"inherit"},"scaling":{"mode":"inherit"}}"#;
+        let ProtocolSettings::Vnc(v) = serde_json::from_str::<ProtocolSettings>(old).unwrap()
+        else {
+            panic!("not vnc");
+        };
+        assert_eq!(v.resize_to_window, Inheritable::Inherit);
+        let old = r#"{"protocol":"screen_sharing","auth_mode":{"mode":"inherit"},"quality":{"mode":"inherit"},"clipboard":{"mode":"inherit"},"scaling":{"mode":"inherit"}}"#;
+        let ProtocolSettings::ScreenSharing(s) =
+            serde_json::from_str::<ProtocolSettings>(old).unwrap()
+        else {
+            panic!("not screen sharing");
+        };
+        assert_eq!(s.resize_to_window, Inheritable::Inherit);
+    }
+
     #[test]
     fn default_ports() {
         assert_eq!(Protocol::Rdp.default_port(), 3389);
```

Apply to `crates/core-model/src/resolve.rs` (resolution and the test `resize_to_window_defaults_on_and_inherits`):

```diff
diff --git a/crates/core-model/src/resolve.rs b/crates/core-model/src/resolve.rs
index f1975e9..90b9c45 100644
--- a/crates/core-model/src/resolve.rs
+++ b/crates/core-model/src/resolve.rs
@@ -56,6 +56,7 @@ pub struct EffectiveVnc {
     pub view_only: Resolved<bool>,
     pub clipboard: Resolved<bool>,
     pub scaling: Resolved<Scaling>,
+    pub resize_to_window: Resolved<bool>,
 }
 
 #[derive(Debug, Clone, PartialEq, Eq)]
@@ -64,6 +65,7 @@ pub struct EffectiveScreenSharing {
     pub quality: Resolved<VncQuality>,
     pub clipboard: Resolved<bool>,
     pub scaling: Resolved<Scaling>,
+    pub resize_to_window: Resolved<bool>,
 }
 
 /// First layer with a `Value` wins; otherwise the built-in default.
@@ -240,6 +242,7 @@ fn resolve_vnc(own: &VncSettings, folders: &[(Origin, &Defaults)]) -> EffectiveV
             layers.iter().map(|(o, s)| (*o, &s.scaling)),
             Scaling::SmartSizing,
         ),
+        resize_to_window: first_set(layers.iter().map(|(o, s)| (*o, &s.resize_to_window)), true),
     }
 }
 
@@ -268,6 +271,7 @@ fn resolve_screen_sharing(
             layers.iter().map(|(o, s)| (*o, &s.scaling)),
             Scaling::SmartSizing,
         ),
+        resize_to_window: first_set(layers.iter().map(|(o, s)| (*o, &s.resize_to_window)), true),
     }
 }
 
@@ -800,6 +804,31 @@ mod tests {
         );
     }
 
+    #[test]
+    fn resize_to_window_defaults_on_and_inherits() {
+        let mut fx = fixture();
+        let vnc = |fx: &Fx| match fx.tree.resolve(fx.db01, fx.db01_vnc).unwrap().settings {
+            EffectiveSettings::Vnc(v) => v.resize_to_window,
+            _ => panic!("not vnc"),
+        };
+        assert_eq!(
+            vnc(&fx),
+            Resolved {
+                value: true,
+                origin: Origin::BuiltIn
+            }
+        );
+        let linux = fx.tree.get_mut(fx.linux).unwrap().as_folder_mut().unwrap();
+        linux.defaults.vnc.settings.resize_to_window = Inheritable::Value(false);
+        assert_eq!(
+            vnc(&fx),
+            Resolved {
+                value: false,
+                origin: Origin::Folder(fx.linux)
+            }
+        );
+    }
+
     #[test]
     fn address_resolution() {
         let mut fx = fixture();
```

Apply to `crates/ffi/src/inspector.rs`:

```diff
diff --git a/crates/ffi/src/inspector.rs b/crates/ffi/src/inspector.rs
index 4b3c121..411183f 100644
--- a/crates/ffi/src/inspector.rs
+++ b/crates/ffi/src/inspector.rs
@@ -525,6 +525,7 @@ fn vnc_fields() -> Fields<VncSettings, EffectiveVnc> {
         field!("vnc.quality", "Quality", choice_kind(quality_options()), any, VncSettings, EffectiveVnc, quality; quality),
         field!("vnc.view_only", "View only", FieldKind::Toggle, any, VncSettings, EffectiveVnc, view_only; view_only),
         field!("vnc.clipboard", "Share clipboard", FieldKind::Toggle, any, VncSettings, EffectiveVnc, clipboard; clipboard),
+        field!("vnc.resize_to_window", "Resize remote to window", FieldKind::Toggle, any, VncSettings, EffectiveVnc, resize_to_window; resize_to_window),
         field!("vnc.scaling", "Scaling", choice_kind(scaling_options()), any, VncSettings, EffectiveVnc, scaling; scaling),
     ]
 }
@@ -534,6 +535,7 @@ fn screen_sharing_fields() -> Fields<ScreenSharingSettings, EffectiveScreenShari
         field!("screen_sharing.auth_mode", "Sign in with", choice_kind(ard_options()), any, ScreenSharingSettings, EffectiveScreenSharing, auth_mode; auth_mode),
         field!("screen_sharing.quality", "Quality", choice_kind(quality_options()), any, ScreenSharingSettings, EffectiveScreenSharing, quality; quality),
         field!("screen_sharing.clipboard", "Share clipboard", FieldKind::Toggle, any, ScreenSharingSettings, EffectiveScreenSharing, clipboard; clipboard),
+        field!("screen_sharing.resize_to_window", "Resize remote to window", FieldKind::Toggle, any, ScreenSharingSettings, EffectiveScreenSharing, resize_to_window; resize_to_window),
         field!("screen_sharing.scaling", "Scaling", choice_kind(scaling_options()), any, ScreenSharingSettings, EffectiveScreenSharing, scaling; scaling),
     ]
 }
```

- [ ] **Step 2: The trust record.** Apply to `crates/core-model/src/trust.rs` and `crates/core-model/src/lib.rs`:

```diff
diff --git a/crates/core-model/src/trust.rs b/crates/core-model/src/trust.rs
index d1f0b51..b077164 100644
--- a/crates/core-model/src/trust.rs
+++ b/crates/core-model/src/trust.rs
@@ -1,6 +1,8 @@
 use serde::{Deserialize, Serialize};
 use uuid::Uuid;
 
+use crate::protocol::Protocol;
+
 /// A server host key the user has trusted, keyed by `(host, port)`.
 #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
 pub struct KnownHost {
@@ -48,6 +50,52 @@ impl KnownHost {
     }
 }
 
+/// What an [`InsecureAck`] acknowledges.
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
+#[serde(rename_all = "snake_case")]
+pub enum InsecureKind {
+    /// The session isn't encrypted (RFB after sign-in).
+    Unencrypted,
+    /// The VNC server asks for no password at all.
+    NoPassword,
+}
+
+/// The user accepted connecting to `(host, port)` despite `kind`. Asked once per
+/// server, like a trusted host key.
+#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
+pub struct InsecureAck {
+    pub id: Uuid,
+    /// Normalized with [`KnownHost::normalize_host`].
+    pub host: String,
+    pub port: u16,
+    pub protocol: Protocol,
+    pub kind: InsecureKind,
+    pub added_at_ms: i64,
+}
+
+impl InsecureAck {
+    pub fn new(
+        host: &str,
+        port: u16,
+        protocol: Protocol,
+        kind: InsecureKind,
+        added_at_ms: i64,
+    ) -> Self {
+        Self {
+            id: Uuid::new_v4(),
+            host: KnownHost::normalize_host(host),
+            port,
+            protocol,
+            kind,
+            added_at_ms,
+        }
+    }
+
+    pub fn matches(&self, host: &str, port: u16, kind: InsecureKind) -> bool {
+        self.port == port && self.kind == kind && self.host == KnownHost::normalize_host(host)
+    }
+}
+
 #[cfg(test)]
 mod tests {
     use super::*;
@@ -78,4 +126,22 @@ mod tests {
         let json = serde_json::to_string(&k).unwrap();
         assert_eq!(serde_json::from_str::<KnownHost>(&json).unwrap(), k);
     }
+
+    #[test]
+    fn insecure_acks_match_on_host_port_and_kind() {
+        let a = InsecureAck::new(
+            " Mac-Mini ",
+            5900,
+            Protocol::ScreenSharing,
+            InsecureKind::Unencrypted,
+            1,
+        );
+        assert_eq!(a.host, "mac-mini");
+        assert!(a.matches("mac-mini", 5900, InsecureKind::Unencrypted));
+        assert!(!a.matches("mac-mini", 5900, InsecureKind::NoPassword));
+        assert!(!a.matches("mac-mini", 5901, InsecureKind::Unencrypted));
+        let json = serde_json::to_string(&a).unwrap();
+        assert!(json.contains("\"kind\":\"unencrypted\""), "{json}");
+        assert_eq!(serde_json::from_str::<InsecureAck>(&json).unwrap(), a);
+    }
 }
```

```diff
diff --git a/crates/core-model/src/lib.rs b/crates/core-model/src/lib.rs
index ed16a93..82d03ba 100644
--- a/crates/core-model/src/lib.rs
+++ b/crates/core-model/src/lib.rs
@@ -21,4 +21,4 @@ pub use resolve::*;
 pub use secret::SecretText;
 pub use sort_key::{key_between, SortKeyError};
 pub use tree::{Tree, TreeError};
-pub use trust::KnownHost;
+pub use trust::{InsecureAck, InsecureKind, KnownHost};
```

- [ ] **Step 3: Storing it.** Apply to `crates/core-store/src/repository.rs` (the three methods and the `insecure_ack_tests` module) and `crates/core-store/src/lib.rs`:

```diff
diff --git a/crates/core-store/src/repository.rs b/crates/core-store/src/repository.rs
index 88b95a7..1660165 100644
--- a/crates/core-store/src/repository.rs
+++ b/crates/core-store/src/repository.rs
@@ -1,4 +1,6 @@
-use halo_core_model::{Credential, KnownHost, Node, Tree, SCHEMA_VERSION};
+use halo_core_model::{
+    Credential, InsecureAck, InsecureKind, KnownHost, Node, Protocol, Tree, SCHEMA_VERSION,
+};
 use halo_core_vault::{open, seal, Envelope, RecordAad, VaultError, VaultKey};
 use serde::de::DeserializeOwned;
 use serde::Serialize;
@@ -10,6 +12,7 @@ use crate::{RecordRow, Store, StoreError};
 pub const RTYPE_NODE: &str = "node";
 pub const RTYPE_CREDENTIAL: &str = "credential";
 pub const RTYPE_KNOWN_HOST: &str = "known_host";
+pub const RTYPE_INSECURE_ACK: &str = "insecure_ack";
 
 #[derive(Debug, thiserror::Error)]
 pub enum RepoError {
@@ -200,6 +203,43 @@ impl Repository {
         self.delete_record(id, RTYPE_KNOWN_HOST, now_ms)
     }
 
+    /// Every live insecure-connection acknowledgement, with the same quarantine rules as [`Self::load_tree`].
+    pub fn load_insecure_acks(&mut self, now_ms: i64) -> Result<Vec<InsecureAck>, RepoError> {
+        let (acks, _) = self.load_rows::<InsecureAck>(RTYPE_INSECURE_ACK, now_ms, |a| a.id)?;
+        Ok(acks)
+    }
+
+    /// The acknowledgement of `kind` for `(host, port)`, if any.
+    pub fn find_insecure_ack(
+        &mut self,
+        host: &str,
+        port: u16,
+        kind: InsecureKind,
+        now_ms: i64,
+    ) -> Result<Option<InsecureAck>, RepoError> {
+        Ok(self
+            .load_insecure_acks(now_ms)?
+            .into_iter()
+            .find(|a| a.matches(host, port, kind)))
+    }
+
+    /// Records the acknowledgement; acknowledging again keeps the existing record.
+    pub fn ack_insecure(
+        &mut self,
+        host: &str,
+        port: u16,
+        protocol: Protocol,
+        kind: InsecureKind,
+        now_ms: i64,
+    ) -> Result<InsecureAck, RepoError> {
+        if let Some(existing) = self.find_insecure_ack(host, port, kind, now_ms)? {
+            return Ok(existing);
+        }
+        let record = InsecureAck::new(host, port, protocol, kind, now_ms);
+        self.put(record.id, RTYPE_INSECURE_ACK, &record, now_ms)?;
+        Ok(record)
+    }
+
     /// Replaces a record with a sync tombstone (empty envelope, `deleted = true`) and queues it.
     pub fn delete_record(&mut self, id: Uuid, rtype: &str, now_ms: i64) -> Result<(), RepoError> {
         let row = RecordRow {
@@ -692,3 +732,42 @@ mod known_host_tests {
         assert!(!row.envelope.windows(needle.len()).any(|w| w == needle));
     }
 }
+
+#[cfg(test)]
+mod insecure_ack_tests {
+    use super::*;
+
+    fn repo() -> Repository {
+        Repository::new_unverified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1)
+    }
+
+    #[test]
+    fn acks_are_found_by_kind_and_stored_once() {
+        let mut r = repo();
+        let kind = InsecureKind::Unencrypted;
+        assert_eq!(
+            r.find_insecure_ack("mac-mini", 5900, kind, 1).unwrap(),
+            None
+        );
+        let first = r
+            .ack_insecure("Mac-Mini", 5900, Protocol::ScreenSharing, kind, 1)
+            .unwrap();
+        let again = r
+            .ack_insecure("mac-mini", 5900, Protocol::ScreenSharing, kind, 2)
+            .unwrap();
+        assert_eq!(again, first, "acknowledging twice keeps one record");
+        assert_eq!(r.load_insecure_acks(3).unwrap().len(), 1);
+        assert_eq!(
+            r.find_insecure_ack("mac-mini", 5900, kind, 3).unwrap(),
+            Some(first.clone())
+        );
+        assert_eq!(
+            r.find_insecure_ack("mac-mini", 5900, InsecureKind::NoPassword, 3)
+                .unwrap(),
+            None
+        );
+        let row = r.store().get(first.id).unwrap().unwrap();
+        assert_eq!(row.rtype, RTYPE_INSECURE_ACK);
+        assert!(!row.envelope.windows(8).any(|w| w == b"mac-mini"));
+    }
+}
```

```diff
diff --git a/crates/core-store/src/lib.rs b/crates/core-store/src/lib.rs
index b32c68a..a45fc5d 100644
--- a/crates/core-store/src/lib.rs
+++ b/crates/core-store/src/lib.rs
@@ -9,8 +9,8 @@ mod store;
 pub use error::StoreError;
 pub use records::{QuarantinedRow, RecordRow};
 pub use repository::{
-    LoadedCredentials, LoadedTree, RepoError, Repository, RTYPE_CREDENTIAL, RTYPE_KNOWN_HOST,
-    RTYPE_NODE,
+    LoadedCredentials, LoadedTree, RepoError, Repository, RTYPE_CREDENTIAL, RTYPE_INSECURE_ACK,
+    RTYPE_KNOWN_HOST, RTYPE_NODE,
 };
 pub use snapshot::{list_snapshots, prune_snapshots, restore_snapshot, SNAPSHOT_PREFIX};
 pub use store::Store;
```

- [ ] **Step 4: Run the new tests, then the gate.**

Run: `cargo test -p halo-core-model resize_to_window && cargo test -p halo-core-model insecure && cargo test -p halo-core-store insecure`
Expected: all pass. Then the full gate: 247 tests pass.

- [ ] **Step 5: Commit.**
```bash
git add crates/core-model crates/core-store crates/ffi/src/inspector.rs
git commit -m "feat(model): resize_to_window setting and InsecureAck trust records"
```

---

### Task 2: The `framebuffer` crate

**Files:**
- Modify: `Cargo.toml` (workspace members and dependencies)
- Create: `crates/framebuffer/Cargo.toml`, `crates/framebuffer/src/lib.rs`, `crates/framebuffer/src/rect.rs`, `crates/framebuffer/src/buffer.rs`, `crates/framebuffer/src/framebuffer.rs`

**Interfaces:**
- **Produces** (`halo_framebuffer`):
  - `Rect { x, y, w, h: u32 }` with `new`, `is_empty`, `right`, `bottom`, `clipped(width, height)`, `touches`, `union`.
  - `page_size() -> usize` and `ROW_ALIGN = 256`.
  - `Framebuffer::new(w, h)` (opaque black, all damaged), `size() -> (u32, u32)`, `epoch() -> u64`, `write(|&mut PixelsMut| -> R) -> R`, `resize(w, h)`, `lock(max) -> (Snapshot, Vec<Rect>)`, `unlock()`, `ack_epoch(epoch)`, `retired_count()`, `damage_all()`, and `MAX_DAMAGE = 32`.
  - `PixelsMut`: `width()`, `height()`, `put_bgrx(rect, src)` (tightly packed BGRX rows; alpha forced to 255), `fill(rect, bgra)`, `copy_rect(src_x, src_y, dst)` (overlap-safe), `pixel(x, y) -> [u8; 4]`. Each records its damage.
  - `Snapshot { ptr: *mut u8, width, height, stride: usize, len, epoch }`.

- [ ] **Step 1: The workspace.** Apply to `Cargo.toml`:

```diff
diff --git a/Cargo.toml b/Cargo.toml
index b748961..b799356 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -4,6 +4,7 @@ members = [
     "crates/core-model",
     "crates/core-vault",
     "crates/core-store",
+    "crates/framebuffer",
     "crates/proto-ssh",
     "crates/ssh-testserver",
     "crates/session",
@@ -20,6 +21,7 @@ publish = false
 halo-core-model = { path = "crates/core-model" }
 halo-core-vault = { path = "crates/core-vault" }
 halo-core-store = { path = "crates/core-store" }
+halo-framebuffer = { path = "crates/framebuffer" }
 halo-proto-ssh = { path = "crates/proto-ssh" }
 halo-ssh-testserver = { path = "crates/ssh-testserver" }
 halo-session = { path = "crates/session" }
@@ -41,3 +43,4 @@ tempfile = "3"
 # ring only: no aws-lc or OpenSSL anywhere (spec §2).
 russh = { version = "0.64.1", default-features = false, features = ["ring", "rsa", "flate2"] }
 tokio = { version = "1", features = ["rt", "rt-multi-thread", "net", "time", "sync", "macros", "io-util"] }
+libc = "0.2"
```

- [ ] **Step 2: The crate.** Create `crates/framebuffer/Cargo.toml`:

```toml
[package]
name = "halo-framebuffer"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
libc.workspace = true
```

Create `crates/framebuffer/src/lib.rs`:

```rust
//! A BGRA8 framebuffer shared between a protocol decoder and the GPU: page-aligned
//! memory, merged damage, and a lock that can be released from any thread.

mod buffer;
mod framebuffer;
mod rect;

pub use buffer::{page_size, ROW_ALIGN};
pub use framebuffer::{Framebuffer, PixelsMut, Snapshot, MAX_DAMAGE};
pub use rect::Rect;
```

Create `crates/framebuffer/src/rect.rs`:

```rust
/// A rectangle in framebuffer pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub const fn new(x: u32, y: u32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    pub fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    pub fn right(&self) -> u32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> u32 {
        self.y + self.h
    }

    /// The part inside a `width` × `height` frame.
    pub fn clipped(&self, width: u32, height: u32) -> Rect {
        let x = self.x.min(width);
        let y = self.y.min(height);
        let right = self.x.saturating_add(self.w).min(width);
        let bottom = self.y.saturating_add(self.h).min(height);
        Rect::new(x, y, right - x, bottom - y)
    }

    /// Overlapping or sharing an edge: such rects merge into one.
    pub fn touches(&self, other: &Rect) -> bool {
        self.x <= other.right()
            && other.x <= self.right()
            && self.y <= other.bottom()
            && other.y <= self.bottom()
    }

    pub fn union(&self, other: &Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Rect::new(
            x,
            y,
            self.right().max(other.right()) - x,
            self.bottom().max(other.bottom()) - y,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipping_keeps_the_part_inside() {
        assert_eq!(
            Rect::new(10, 10, 50, 50).clipped(40, 30),
            Rect::new(10, 10, 30, 20)
        );
        assert!(Rect::new(50, 50, 10, 10).clipped(40, 30).is_empty());
        assert_eq!(
            Rect::new(0, 0, u32::MAX, 5).clipped(8, 8),
            Rect::new(0, 0, 8, 5)
        );
    }

    #[test]
    fn touching_and_union() {
        let a = Rect::new(0, 0, 10, 10);
        assert!(a.touches(&Rect::new(10, 0, 5, 5)), "shared edge");
        assert!(a.touches(&Rect::new(5, 5, 10, 10)), "overlap");
        assert!(!a.touches(&Rect::new(11, 0, 5, 5)), "gap");
        assert_eq!(a.union(&Rect::new(20, 30, 5, 5)), Rect::new(0, 0, 25, 35));
    }
}
```

Create `crates/framebuffer/src/buffer.rs` (page-aligned memory; the tests check alignment and stride rounding):

```rust
use std::alloc::{alloc, dealloc, Layout};
use std::ptr::NonNull;

/// Row strides are multiples of this, which Metal's buffer-to-texture copies accept.
pub const ROW_ALIGN: usize = 256;

/// The VM page size (16 KB on Apple Silicon). Never assume 4096.
pub fn page_size() -> usize {
    // SAFETY: sysconf has no preconditions.
    let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if n > 0 {
        n as usize
    } else {
        4096
    }
}

fn round_up(n: usize, to: usize) -> usize {
    n.div_ceil(to) * to
}

/// Page-aligned BGRA8 pixels: what `MTLBuffer(bytesNoCopy:)` requires.
pub(crate) struct Buffer {
    ptr: NonNull<u8>,
    layout: Layout,
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub epoch: u64,
}

// SAFETY: the buffer owns its allocation; access is serialized by the framebuffer lock.
unsafe impl Send for Buffer {}
unsafe impl Sync for Buffer {}

impl Buffer {
    /// Opaque black, `width` × `height` (at least 1 × 1).
    pub fn new(width: u32, height: u32, epoch: u64) -> Self {
        Self::with_page(width, height, epoch, page_size())
    }

    pub(crate) fn with_page(width: u32, height: u32, epoch: u64, page: usize) -> Self {
        let (width, height) = (width.max(1), height.max(1));
        let stride = round_up(width as usize * 4, ROW_ALIGN);
        let len = round_up(stride * height as usize, page);
        let layout = Layout::from_size_align(len, page).expect("framebuffer layout");
        // SAFETY: the layout has a non-zero size.
        let raw = unsafe { alloc(layout) };
        let ptr = NonNull::new(raw).unwrap_or_else(|| std::alloc::handle_alloc_error(layout));
        let buf = Self {
            ptr,
            layout,
            width,
            height,
            stride,
            epoch,
        };
        // SAFETY: freshly allocated, `len` bytes.
        let bytes = unsafe { std::slice::from_raw_parts_mut(buf.ptr.as_ptr(), len) };
        for px in bytes.as_chunks_mut::<4>().0 {
            *px = [0, 0, 0, 255];
        }
        buf
    }

    pub fn ptr(&self) -> *mut u8 {
        self.ptr.as_ptr()
    }

    pub fn len(&self) -> usize {
        self.layout.size()
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: allocated in `new` with this layout.
        unsafe { dealloc(self.ptr.as_ptr(), self.layout) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_page_aligned_with_256_byte_rows() {
        for page in [4096, 16384] {
            let b = Buffer::with_page(1921, 1081, 1, page);
            assert_eq!(b.ptr() as usize % page, 0, "base on a page");
            assert_eq!(b.len() % page, 0, "length is whole pages");
            assert_eq!(b.stride, 7936, "1921 px × 4 rounded up to 256");
            assert!(b.len() >= b.stride * 1081);
        }
    }

    #[test]
    fn starts_opaque_black_and_never_empty() {
        let b = Buffer::new(0, 0, 1);
        assert_eq!((b.width, b.height), (1, 1));
        // SAFETY: the buffer is at least one page long.
        let px = unsafe { std::slice::from_raw_parts(b.ptr(), 4) };
        assert_eq!(px, &[0, 0, 0, 255]);
    }

    #[test]
    fn the_page_size_is_sane() {
        let p = page_size();
        assert!(p.is_power_of_two() && p >= 4096, "{p}");
    }
}
```

Create `crates/framebuffer/src/framebuffer.rs` (the tests cover writes, damage merging and the collapse past 32 rects, overlapping copies, epochs kept until acknowledged, and unlocking from another thread):

```rust
use std::sync::{Condvar, Mutex, MutexGuard};

use crate::buffer::Buffer;
use crate::rect::Rect;

/// Damage rects kept before they collapse into one bounding box (spike 4).
pub const MAX_DAMAGE: usize = 32;

/// What the UI sees while it holds the lock. `ptr` stays valid until the UI
/// acknowledges a newer epoch with [`Framebuffer::ack_epoch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    pub ptr: *mut u8,
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub len: usize,
    pub epoch: u64,
}

struct State {
    /// Held by a writer batch or by the UI between `lock` and `unlock`.
    locked: bool,
    damage: Vec<Rect>,
    current: Buffer,
    /// Buffers replaced by a resize, kept until the UI acknowledges a newer epoch.
    retired: Vec<Buffer>,
}

/// A BGRA8 framebuffer written by a protocol decoder and read zero-copy by the GPU.
///
/// The lock is a flag guarded by a mutex and a condition variable, not a
/// `MutexGuard`, so [`Framebuffer::unlock`] may run on any thread (Metal's
/// completion handler).
pub struct Framebuffer {
    state: Mutex<State>,
    cond: Condvar,
}

/// Write access to the pixels during [`Framebuffer::write`]. Every change is
/// recorded as damage.
pub struct PixelsMut<'a> {
    bytes: &'a mut [u8],
    width: u32,
    height: u32,
    stride: usize,
    damage: Vec<Rect>,
}

impl PixelsMut<'_> {
    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Copies tightly packed BGRX rows (`rect.w * 4` bytes each) into `rect`,
    /// forcing alpha opaque. Parts outside the frame are skipped.
    pub fn put_bgrx(&mut self, rect: Rect, src: &[u8]) {
        let clip = rect.clipped(self.width, self.height);
        if clip.is_empty() {
            return;
        }
        let src_stride = rect.w as usize * 4;
        for row in 0..clip.h as usize {
            let sy = (clip.y - rect.y) as usize + row;
            let sx = (clip.x - rect.x) as usize * 4;
            let Some(src_row) =
                src.get(sy * src_stride + sx..sy * src_stride + sx + clip.w as usize * 4)
            else {
                break;
            };
            let dst_start = (clip.y as usize + row) * self.stride + clip.x as usize * 4;
            let dst = &mut self.bytes[dst_start..dst_start + clip.w as usize * 4];
            for (d, s) in dst
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src_row.as_chunks::<4>().0)
            {
                *d = [s[0], s[1], s[2], 255];
            }
        }
        self.damage.push(clip);
    }

    /// Fills `rect` with one BGRA colour.
    pub fn fill(&mut self, rect: Rect, bgra: [u8; 4]) {
        let clip = rect.clipped(self.width, self.height);
        if clip.is_empty() {
            return;
        }
        for row in clip.y..clip.bottom() {
            let start = row as usize * self.stride + clip.x as usize * 4;
            for px in self.bytes[start..start + clip.w as usize * 4]
                .as_chunks_mut::<4>()
                .0
            {
                *px = bgra;
            }
        }
        self.damage.push(clip);
    }

    /// RFB CopyRect: copies the `dst.w` × `dst.h` area at `(src_x, src_y)` to
    /// `dst`. Overlapping areas copy correctly.
    pub fn copy_rect(&mut self, src_x: u32, src_y: u32, dst: Rect) {
        let src = Rect::new(src_x, src_y, dst.w, dst.h).clipped(self.width, self.height);
        let dst = Rect::new(dst.x, dst.y, src.w, src.h).clipped(self.width, self.height);
        let (w, h) = (dst.w.min(src.w) as usize, dst.h.min(src.h) as usize);
        if w == 0 || h == 0 {
            return;
        }
        let rows: Box<dyn Iterator<Item = usize>> = if dst.y > src.y {
            Box::new((0..h).rev())
        } else {
            Box::new(0..h)
        };
        for row in rows {
            let from = (src.y as usize + row) * self.stride + src.x as usize * 4;
            let to = (dst.y as usize + row) * self.stride + dst.x as usize * 4;
            self.bytes.copy_within(from..from + w * 4, to);
        }
        self.damage
            .push(Rect::new(dst.x, dst.y, w as u32, h as u32));
    }

    /// The BGRA bytes of one pixel (for tests and cursor sampling).
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = y as usize * self.stride + x as usize * 4;
        [
            self.bytes[i],
            self.bytes[i + 1],
            self.bytes[i + 2],
            self.bytes[i + 3],
        ]
    }
}

fn add_damage(damage: &mut Vec<Rect>, rect: Rect) {
    if rect.is_empty() {
        return;
    }
    let mut merged = rect;
    let mut i = 0;
    while i < damage.len() {
        if damage[i].touches(&merged) {
            merged = merged.union(&damage.swap_remove(i));
            i = 0;
        } else {
            i += 1;
        }
    }
    damage.push(merged);
    if damage.len() > MAX_DAMAGE {
        let bounds = damage.iter().skip(1).fold(damage[0], |a, r| a.union(r));
        damage.clear();
        damage.push(bounds);
    }
}

impl Framebuffer {
    /// Opaque black, all damaged.
    pub fn new(width: u32, height: u32) -> Self {
        let current = Buffer::new(width, height, 1);
        let damage = vec![Rect::new(0, 0, current.width, current.height)];
        Self {
            state: Mutex::new(State {
                locked: false,
                damage,
                current,
                retired: Vec::new(),
            }),
            cond: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits for the lock flag and takes it.
    fn acquire(&self) -> MutexGuard<'_, State> {
        let mut state = self.state();
        while state.locked {
            state = self.cond.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.locked = true;
        state
    }

    fn release(&self) {
        self.state().locked = false;
        self.cond.notify_all();
    }

    pub fn size(&self) -> (u32, u32) {
        let s = self.state();
        (s.current.width, s.current.height)
    }

    pub fn epoch(&self) -> u64 {
        self.state().current.epoch
    }

    /// Runs `f` with write access to the pixels, then records its damage.
    /// Decoders call this briefly per batch, never across network reads.
    pub fn write<R>(&self, f: impl FnOnce(&mut PixelsMut<'_>) -> R) -> R {
        let state = self.acquire();
        let b = &state.current;
        let (width, height, stride, ptr, len) = (b.width, b.height, b.stride, b.ptr(), b.len());
        drop(state);
        // SAFETY: we hold the lock flag, so no one else touches these pixels, and
        // `current` isn't replaced (resize also takes the flag) until we release it.
        let bytes = unsafe { std::slice::from_raw_parts_mut(ptr, len) };
        let mut px = PixelsMut {
            bytes,
            width,
            height,
            stride,
            damage: Vec::new(),
        };
        let result = f(&mut px);
        let mut state = self.state();
        for rect in px.damage {
            add_damage(&mut state.damage, rect);
        }
        state.locked = false;
        drop(state);
        self.cond.notify_all();
        result
    }

    /// A new size: new memory, a new epoch, everything damaged. The old memory
    /// stays valid until the UI acknowledges the new epoch.
    pub fn resize(&self, width: u32, height: u32) {
        let mut state = self.acquire();
        let epoch = state.current.epoch + 1;
        let old = std::mem::replace(&mut state.current, Buffer::new(width, height, epoch));
        state.retired.push(old);
        state.damage = vec![Rect::new(0, 0, state.current.width, state.current.height)];
        drop(state);
        self.release();
    }

    /// The UI's lock: waits for any writer, then returns the pixels and the
    /// damage since the last call (at most `max` rects; more become one
    /// bounding box). Call [`Framebuffer::unlock`] when the GPU has copied them.
    pub fn lock(&self, max: usize) -> (Snapshot, Vec<Rect>) {
        let mut state = self.acquire();
        let mut damage = std::mem::take(&mut state.damage);
        if damage.len() > max.max(1) {
            let bounds = damage.iter().skip(1).fold(damage[0], |a, r| a.union(r));
            damage = vec![bounds];
        }
        let b = &state.current;
        let snapshot = Snapshot {
            ptr: b.ptr(),
            width: b.width,
            height: b.height,
            stride: b.stride,
            len: b.len(),
            epoch: b.epoch,
        };
        (snapshot, damage)
    }

    /// Ends the UI's lock. Callable from any thread.
    pub fn unlock(&self) {
        self.release();
    }

    /// The UI now uses `epoch`: memory from older epochs can go.
    pub fn ack_epoch(&self, epoch: u64) {
        self.state().retired.retain(|b| b.epoch >= epoch);
    }

    /// Buffers kept for an unacknowledged epoch (for tests).
    pub fn retired_count(&self) -> usize {
        self.state().retired.len()
    }

    /// Marks everything damaged, e.g. after a reconnect's full update.
    pub fn damage_all(&self) {
        let mut state = self.state();
        state.damage = vec![Rect::new(0, 0, state.current.width, state.current.height)];
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;

    fn bgrx(w: u32, h: u32, v: u8) -> Vec<u8> {
        vec![v; (w * h * 4) as usize]
    }

    #[test]
    fn writes_record_merged_damage() {
        let fb = Framebuffer::new(100, 100);
        let _ = fb.lock(32);
        fb.unlock();
        fb.write(|px| {
            px.put_bgrx(Rect::new(0, 0, 10, 10), &bgrx(10, 10, 7));
            px.put_bgrx(Rect::new(10, 0, 10, 10), &bgrx(10, 10, 7));
            px.fill(Rect::new(50, 50, 5, 5), [1, 2, 3, 255]);
        });
        let (snap, damage) = fb.lock(32);
        fb.unlock();
        assert_eq!(damage.len(), 2);
        assert!(damage.contains(&Rect::new(0, 0, 20, 10)), "{damage:?}");
        assert!(damage.contains(&Rect::new(50, 50, 5, 5)));
        assert_eq!((snap.width, snap.height, snap.epoch), (100, 100, 1));
        fb.write(|px| {
            assert_eq!(px.pixel(5, 5), [7, 7, 7, 255], "alpha forced opaque");
            assert_eq!(px.pixel(52, 52), [1, 2, 3, 255]);
        });
    }

    #[test]
    fn too_much_damage_collapses_to_a_bounding_box() {
        let fb = Framebuffer::new(1000, 1000);
        let _ = fb.lock(32);
        fb.unlock();
        fb.write(|px| {
            for i in 0..40 {
                px.fill(Rect::new(i * 20, i * 20, 5, 5), [0, 0, 0, 255]);
            }
        });
        let (_, damage) = fb.lock(32);
        fb.unlock();
        assert!(damage.len() <= MAX_DAMAGE, "{}", damage.len());
        assert_eq!(
            damage[0],
            Rect::new(0, 0, 645, 645),
            "the first 33 collapsed"
        );
        let bounds = damage.iter().skip(1).fold(damage[0], |a, r| a.union(r));
        assert_eq!(bounds, Rect::new(0, 0, 785, 785), "nothing lost");

        fb.write(|px| {
            for i in 0..5 {
                px.fill(Rect::new(i * 20, 0, 5, 5), [0, 0, 0, 255]);
            }
        });
        let (_, damage) = fb.lock(2);
        fb.unlock();
        assert_eq!(damage, vec![Rect::new(0, 0, 85, 5)], "the UI's own limit");
    }

    #[test]
    fn copy_rect_handles_overlap_both_ways() {
        let fb = Framebuffer::new(8, 8);
        fb.write(|px| {
            for y in 0..8 {
                px.fill(Rect::new(0, y, 8, 1), [y as u8, 0, 0, 255]);
            }
            // Down by 2, overlapping: rows 0..5 → 2..7.
            px.copy_rect(0, 0, Rect::new(0, 2, 8, 5));
            assert_eq!(px.pixel(0, 2)[0], 0);
            assert_eq!(px.pixel(0, 6)[0], 4);
            // Back up by 2: rows 2..7 → 0..5.
            px.copy_rect(0, 2, Rect::new(0, 0, 8, 5));
            assert_eq!(px.pixel(0, 0)[0], 0);
            assert_eq!(px.pixel(0, 4)[0], 4);
        });
    }

    #[test]
    fn writes_outside_the_frame_are_clipped() {
        let fb = Framebuffer::new(10, 10);
        let _ = fb.lock(32);
        fb.unlock();
        fb.write(|px| px.put_bgrx(Rect::new(8, 8, 4, 4), &bgrx(4, 4, 9)));
        let (_, damage) = fb.lock(32);
        fb.unlock();
        assert_eq!(damage, vec![Rect::new(8, 8, 2, 2)]);
        fb.write(|px| assert_eq!(px.pixel(9, 9), [9, 9, 9, 255]));
    }

    #[test]
    fn resize_bumps_the_epoch_and_keeps_old_memory_until_acknowledged() {
        let fb = Framebuffer::new(10, 10);
        let (old, _) = fb.lock(32);
        fb.unlock();
        fb.resize(20, 30);
        let (new, damage) = fb.lock(32);
        fb.unlock();
        assert_eq!((new.width, new.height, new.epoch), (20, 30, 2));
        assert_ne!(new.ptr, old.ptr);
        assert_eq!(damage, vec![Rect::new(0, 0, 20, 30)]);
        assert_eq!(fb.retired_count(), 1);
        fb.ack_epoch(1);
        assert_eq!(fb.retired_count(), 1, "an old ack frees nothing");
        fb.ack_epoch(2);
        assert_eq!(fb.retired_count(), 0);
    }

    #[test]
    fn writers_wait_for_the_ui_and_unlock_works_from_another_thread() {
        let fb = Arc::new(Framebuffer::new(10, 10));
        let _ = fb.lock(32);
        let writer = std::thread::spawn({
            let fb = fb.clone();
            move || fb.write(|px| px.fill(Rect::new(0, 0, 1, 1), [5, 5, 5, 255]))
        });
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !writer.is_finished(),
            "the writer waits while the UI holds the lock"
        );
        let unlocker = std::thread::spawn({
            let fb = fb.clone();
            move || fb.unlock()
        });
        unlocker.join().unwrap();
        writer.join().unwrap();
        let (_, damage) = fb.lock(32);
        fb.unlock();
        assert_eq!(damage, vec![Rect::new(0, 0, 1, 1)]);
    }
}
```

- [ ] **Step 3: Run the crate's tests, then the gate.**

Run: `cargo test -p halo-framebuffer`
Expected: all pass. Then the full gate: 258 tests pass.

- [ ] **Step 4: Commit.**
```bash
git add Cargo.toml Cargo.lock crates/framebuffer
git commit -m "feat(framebuffer): page-aligned shared framebuffer with damage and epochs"
```

---

### Task 3: `proto-vnc` — messages and input mapping

**Files:**
- Modify: `Cargo.toml`
- Create: `crates/proto-vnc/Cargo.toml`, `crates/proto-vnc/src/lib.rs`, `crates/proto-vnc/src/messages.rs`, `crates/proto-vnc/src/input.rs`

**Interfaces:**
- **Produces** (`halo_proto_vnc::messages`):
  - Encodings `ENC_RAW`, `ENC_COPYRECT`, `ENC_ZRLE`, `ENC_CURSOR` (−239), `ENC_DESKTOP_SIZE` (−223), `ENC_EXTENDED_DESKTOP_SIZE` (−308), and `CLIENT_ENCODINGS` in preference order.
  - Security types `SEC_NONE` (1), `SEC_VNC` (2), `SEC_ARD` (30). Message types `C_*` (client) and `S_*` (server), including `C_SET_DESKTOP_SIZE` (251).
  - `PixelFormat` with `BGRX`, `to_bytes`, `from_bytes`.
  - `to_latin1`, `from_latin1`, and encoders for both directions: `set_pixel_format`, `set_encodings`, `update_request`, `key_event`, `pointer_event`, `client_cut_text`, `set_desktop_size(w, h, screen_id, flags)`, `screen(...)`, `update_header`, `rect_header`, `server_cut_text`, `server_init`.
- **Produces** (`halo_proto_vnc::input`): `usage_to_keysym(usage) -> Option<u32>` (HID usage page 7 → X11 keysym; ⌘ → Super_L, ⌥ → Alt_L), `char_to_keysym(c)`, `MouseButton { Left, Middle, Right, Back, Forward }` with `mask()`, `WHEEL_UP/DOWN/LEFT/RIGHT`, `SCROLL_STEP = 10.0`, and `ScrollAccumulator::add(dx, dy) -> Vec<u8>` (one wheel mask per click, remainder carried).

- [ ] **Step 1: The workspace.** Apply to `Cargo.toml`:

```diff
diff --git a/Cargo.toml b/Cargo.toml
index b799356..37d4bf9 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -6,6 +6,7 @@ members = [
     "crates/core-store",
     "crates/framebuffer",
     "crates/proto-ssh",
+    "crates/proto-vnc",
     "crates/ssh-testserver",
     "crates/session",
     "crates/ffi",
@@ -23,6 +24,7 @@ halo-core-vault = { path = "crates/core-vault" }
 halo-core-store = { path = "crates/core-store" }
 halo-framebuffer = { path = "crates/framebuffer" }
 halo-proto-ssh = { path = "crates/proto-ssh" }
+halo-proto-vnc = { path = "crates/proto-vnc" }
 halo-ssh-testserver = { path = "crates/ssh-testserver" }
 halo-session = { path = "crates/session" }
 uniffi = { version = "0.32", features = ["cli"] }
@@ -44,3 +46,9 @@ tempfile = "3"
 russh = { version = "0.64.1", default-features = false, features = ["ring", "rsa", "flate2"] }
 tokio = { version = "1", features = ["rt", "rt-multi-thread", "net", "time", "sync", "macros", "io-util"] }
 libc = "0.2"
+flate2 = "1"
+num-bigint = { version = "0.4", features = ["rand"] }
+md-5 = "0.10"
+aes = "0.8"
+des = "0.8"
+socket2 = { version = "0.6", features = ["all"] }
```

- [ ] **Step 2: The crate.** Create `crates/proto-vnc/Cargo.toml`:

```toml
[package]
name = "halo-proto-vnc"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true

[dependencies]
halo-framebuffer.workspace = true
tokio.workspace = true
thiserror.workspace = true
```

Create `crates/proto-vnc/src/lib.rs`:

```rust
//! RFB (VNC) client for Halo, including Apple Screen Sharing's ARD sign-in.
#![forbid(unsafe_code)]

pub mod input;
pub mod messages;
```

Create `crates/proto-vnc/src/messages.rs`:

```rust
//! RFB 3.8 wire formats (RFC 6143), big-endian. Encoders for both directions,
//! so the client and the test server share one definition.

pub const ENC_RAW: i32 = 0;
pub const ENC_COPYRECT: i32 = 1;
pub const ENC_ZRLE: i32 = 16;
pub const ENC_CURSOR: i32 = -239;
pub const ENC_DESKTOP_SIZE: i32 = -223;
pub const ENC_EXTENDED_DESKTOP_SIZE: i32 = -308;

/// What the client asks for, in preference order.
pub const CLIENT_ENCODINGS: [i32; 6] = [
    ENC_ZRLE,
    ENC_COPYRECT,
    ENC_RAW,
    ENC_CURSOR,
    ENC_DESKTOP_SIZE,
    ENC_EXTENDED_DESKTOP_SIZE,
];

pub const SEC_NONE: u8 = 1;
pub const SEC_VNC: u8 = 2;
pub const SEC_ARD: u8 = 30;

// Client → server message types.
pub const C_SET_PIXEL_FORMAT: u8 = 0;
pub const C_SET_ENCODINGS: u8 = 2;
pub const C_UPDATE_REQUEST: u8 = 3;
pub const C_KEY: u8 = 4;
pub const C_POINTER: u8 = 5;
pub const C_CUT_TEXT: u8 = 6;
pub const C_SET_DESKTOP_SIZE: u8 = 251;

// Server → client message types.
pub const S_UPDATE: u8 = 0;
pub const S_COLOUR_MAP: u8 = 1;
pub const S_BELL: u8 = 2;
pub const S_CUT_TEXT: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelFormat {
    pub bits_per_pixel: u8,
    pub depth: u8,
    pub big_endian: bool,
    pub true_colour: bool,
    pub red_max: u16,
    pub green_max: u16,
    pub blue_max: u16,
    pub red_shift: u8,
    pub green_shift: u8,
    pub blue_shift: u8,
}

impl PixelFormat {
    /// 32 bpp, depth 24, little-endian, R at bits 16–23: bytes in memory are
    /// B, G, R, X — the framebuffer's BGRA layout. ZRLE then sends 3-byte
    /// CPIXELs (B, G, R).
    pub const BGRX: PixelFormat = PixelFormat {
        bits_per_pixel: 32,
        depth: 24,
        big_endian: false,
        true_colour: true,
        red_max: 255,
        green_max: 255,
        blue_max: 255,
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };

    pub fn to_bytes(&self) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[0] = self.bits_per_pixel;
        b[1] = self.depth;
        b[2] = self.big_endian as u8;
        b[3] = self.true_colour as u8;
        b[4..6].copy_from_slice(&self.red_max.to_be_bytes());
        b[6..8].copy_from_slice(&self.green_max.to_be_bytes());
        b[8..10].copy_from_slice(&self.blue_max.to_be_bytes());
        b[10] = self.red_shift;
        b[11] = self.green_shift;
        b[12] = self.blue_shift;
        b
    }

    pub fn from_bytes(b: &[u8; 16]) -> PixelFormat {
        PixelFormat {
            bits_per_pixel: b[0],
            depth: b[1],
            big_endian: b[2] != 0,
            true_colour: b[3] != 0,
            red_max: u16::from_be_bytes([b[4], b[5]]),
            green_max: u16::from_be_bytes([b[6], b[7]]),
            blue_max: u16::from_be_bytes([b[8], b[9]]),
            red_shift: b[10],
            green_shift: b[11],
            blue_shift: b[12],
        }
    }
}

/// RFB text is Latin-1; anything else becomes `?`.
pub fn to_latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .collect()
}

pub fn from_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

// ---------- client → server ----------

pub fn set_pixel_format(pf: &PixelFormat) -> Vec<u8> {
    let mut m = vec![C_SET_PIXEL_FORMAT, 0, 0, 0];
    m.extend_from_slice(&pf.to_bytes());
    m
}

pub fn set_encodings(encodings: &[i32]) -> Vec<u8> {
    let mut m = vec![C_SET_ENCODINGS, 0];
    m.extend_from_slice(&(encodings.len() as u16).to_be_bytes());
    for e in encodings {
        m.extend_from_slice(&e.to_be_bytes());
    }
    m
}

pub fn update_request(incremental: bool, x: u16, y: u16, w: u16, h: u16) -> Vec<u8> {
    let mut m = vec![C_UPDATE_REQUEST, incremental as u8];
    for v in [x, y, w, h] {
        m.extend_from_slice(&v.to_be_bytes());
    }
    m
}

pub fn key_event(down: bool, keysym: u32) -> Vec<u8> {
    let mut m = vec![C_KEY, down as u8, 0, 0];
    m.extend_from_slice(&keysym.to_be_bytes());
    m
}

pub fn pointer_event(mask: u8, x: u16, y: u16) -> Vec<u8> {
    let mut m = vec![C_POINTER, mask];
    m.extend_from_slice(&x.to_be_bytes());
    m.extend_from_slice(&y.to_be_bytes());
    m
}

pub fn client_cut_text(text: &str) -> Vec<u8> {
    let bytes = to_latin1(text);
    let mut m = vec![C_CUT_TEXT, 0, 0, 0];
    m.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    m.extend_from_slice(&bytes);
    m
}

/// SetDesktopSize with one screen covering the whole desktop.
pub fn set_desktop_size(w: u16, h: u16, screen_id: u32, flags: u32) -> Vec<u8> {
    let mut m = vec![C_SET_DESKTOP_SIZE, 0];
    m.extend_from_slice(&w.to_be_bytes());
    m.extend_from_slice(&h.to_be_bytes());
    m.extend_from_slice(&[1, 0]);
    m.extend_from_slice(&screen(screen_id, 0, 0, w, h, flags));
    m
}

/// One ExtendedDesktopSize screen entry: id, x, y, w, h, flags.
pub fn screen(id: u32, x: u16, y: u16, w: u16, h: u16, flags: u32) -> [u8; 16] {
    let mut s = [0u8; 16];
    s[0..4].copy_from_slice(&id.to_be_bytes());
    s[4..6].copy_from_slice(&x.to_be_bytes());
    s[6..8].copy_from_slice(&y.to_be_bytes());
    s[8..10].copy_from_slice(&w.to_be_bytes());
    s[10..12].copy_from_slice(&h.to_be_bytes());
    s[12..16].copy_from_slice(&flags.to_be_bytes());
    s
}

// ---------- server → client ----------

pub fn update_header(rects: u16) -> Vec<u8> {
    let mut m = vec![S_UPDATE, 0];
    m.extend_from_slice(&rects.to_be_bytes());
    m
}

pub fn rect_header(x: u16, y: u16, w: u16, h: u16, encoding: i32) -> Vec<u8> {
    let mut m = Vec::with_capacity(12);
    for v in [x, y, w, h] {
        m.extend_from_slice(&v.to_be_bytes());
    }
    m.extend_from_slice(&encoding.to_be_bytes());
    m
}

pub fn server_cut_text(text: &str) -> Vec<u8> {
    let bytes = to_latin1(text);
    let mut m = vec![S_CUT_TEXT, 0, 0, 0];
    m.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    m.extend_from_slice(&bytes);
    m
}

/// ServerInit: size, pixel format, name.
pub fn server_init(w: u16, h: u16, pf: &PixelFormat, name: &str) -> Vec<u8> {
    let mut m = Vec::new();
    m.extend_from_slice(&w.to_be_bytes());
    m.extend_from_slice(&h.to_be_bytes());
    m.extend_from_slice(&pf.to_bytes());
    m.extend_from_slice(&(name.len() as u32).to_be_bytes());
    m.extend_from_slice(name.as_bytes());
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_format_round_trips_and_bgrx_is_little_endian_r16() {
        let b = PixelFormat::BGRX.to_bytes();
        assert_eq!(&b[..4], &[32, 24, 0, 1]);
        assert_eq!(&b[10..13], &[16, 8, 0]);
        assert_eq!(PixelFormat::from_bytes(&b), PixelFormat::BGRX);
    }

    #[test]
    fn client_messages_match_rfc_6143() {
        assert_eq!(
            update_request(true, 1, 2, 640, 480),
            vec![3, 1, 0, 1, 0, 2, 0x02, 0x80, 0x01, 0xE0]
        );
        assert_eq!(key_event(true, 0xff0d), vec![4, 1, 0, 0, 0, 0, 0xff, 0x0d]);
        assert_eq!(pointer_event(0b101, 300, 7), vec![5, 5, 1, 44, 0, 7]);
        assert_eq!(
            set_encodings(&[16, -239]),
            vec![2, 0, 0, 2, 0, 0, 0, 16, 0xff, 0xff, 0xff, 0x11]
        );
        let m = set_desktop_size(1280, 720, 7, 0);
        assert_eq!(&m[..8], &[251, 0, 0x05, 0x00, 0x02, 0xD0, 1, 0]);
        assert_eq!(&m[8..12], &[0, 0, 0, 7]);
        assert_eq!(m.len(), 24);
    }

    #[test]
    fn text_is_latin_1() {
        assert_eq!(
            client_cut_text("é→a"),
            vec![6, 0, 0, 0, 0, 0, 0, 3, 0xE9, b'?', b'a']
        );
        assert_eq!(from_latin1(&[0x63, 0x61, 0x66, 0xE9]), "café");
    }
}
```

Create `crates/proto-vnc/src/input.rs`:

```rust
//! Keyboard and pointer input for RFB: USB HID usages → X11 keysyms, text →
//! keysyms, mouse buttons → button masks, scroll deltas → wheel clicks.

pub const XK_RETURN: u32 = 0xff0d;
pub const XK_TAB: u32 = 0xff09;
pub const XK_BACKSPACE: u32 = 0xff08;

/// The X11 keysym for a USB HID keyboard usage (page 7). Accepts a bare usage
/// (`0x04` for A) or one with the page in the high half (`0x0007_0004`).
pub fn usage_to_keysym(usage: u32) -> Option<u32> {
    let page = usage >> 16;
    if page != 0 && page != 7 {
        return None;
    }
    let u = usage & 0xffff;
    let sym = match u {
        0x04..=0x1d => u32::from(b'a') + (u - 0x04),
        0x1e..=0x26 => u32::from(b'1') + (u - 0x1e),
        0x27 => u32::from(b'0'),
        0x28 => XK_RETURN,
        0x29 => 0xff1b, // Escape
        0x2a => XK_BACKSPACE,
        0x2b => XK_TAB,
        0x2c => 0x20, // space
        0x2d => u32::from(b'-'),
        0x2e => u32::from(b'='),
        0x2f => u32::from(b'['),
        0x30 => u32::from(b']'),
        0x31 => u32::from(b'\\'),
        0x32 => u32::from(b'#'), // non-US #
        0x33 => u32::from(b';'),
        0x34 => u32::from(b'\''),
        0x35 => u32::from(b'`'),
        0x36 => u32::from(b','),
        0x37 => u32::from(b'.'),
        0x38 => u32::from(b'/'),
        0x39 => 0xffe5,                     // Caps_Lock
        0x3a..=0x45 => 0xffbe + (u - 0x3a), // F1–F12
        0x46 => 0xff61,                     // Print
        0x47 => 0xff14,                     // Scroll_Lock
        0x48 => 0xff13,                     // Pause
        0x49 => 0xff63,                     // Insert
        0x4a => 0xff50,                     // Home
        0x4b => 0xff55,                     // Page_Up
        0x4c => 0xffff,                     // Delete
        0x4d => 0xff57,                     // End
        0x4e => 0xff56,                     // Page_Down
        0x4f => 0xff53,                     // Right
        0x50 => 0xff51,                     // Left
        0x51 => 0xff54,                     // Down
        0x52 => 0xff52,                     // Up
        0x53 => 0xff7f,                     // Num_Lock
        0x54 => 0xffaf,                     // KP_Divide
        0x55 => 0xffaa,                     // KP_Multiply
        0x56 => 0xffad,                     // KP_Subtract
        0x57 => 0xffab,                     // KP_Add
        0x58 => 0xff8d,                     // KP_Enter
        0x59..=0x61 => 0xffb1 + (u - 0x59), // KP_1–KP_9
        0x62 => 0xffb0,                     // KP_0
        0x63 => 0xffae,                     // KP_Decimal
        0x64 => u32::from(b'<'),            // non-US backslash
        0x65 => 0xff67,                     // Menu
        0x67 => 0xffbd,                     // KP_Equal
        0x68..=0x73 => 0xffca + (u - 0x68), // F13–F24
        0xe0 => 0xffe3,                     // Control_L
        0xe1 => 0xffe1,                     // Shift_L
        0xe2 => 0xffe9,                     // Alt_L (⌥)
        0xe3 => 0xffeb,                     // Super_L (⌘ / Windows)
        0xe4 => 0xffe4,                     // Control_R
        0xe5 => 0xffe2,                     // Shift_R
        0xe6 => 0xffea,                     // Alt_R
        0xe7 => 0xffec,                     // Super_R
        _ => return None,
    };
    Some(sym)
}

/// The keysym that types `c`: Latin-1 directly, other Unicode as `0x0100_0000 | code point`.
pub fn char_to_keysym(c: char) -> u32 {
    match c {
        '\n' | '\r' => XK_RETURN,
        '\t' => XK_TAB,
        '\u{8}' => XK_BACKSPACE,
        _ => {
            let cp = u32::from(c);
            if (0x20..=0x7e).contains(&cp) || (0xa0..=0xff).contains(&cp) {
                cp
            } else {
                0x0100_0000 | cp
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

impl MouseButton {
    /// The RFB button-mask bit. Buttons 4–7 are the scroll wheel; Back is
    /// button 8. Forward has no bit in RFB's eight-button mask.
    pub fn mask(self) -> u8 {
        match self {
            MouseButton::Left => 1,
            MouseButton::Middle => 2,
            MouseButton::Right => 4,
            MouseButton::Back => 128,
            MouseButton::Forward => 0,
        }
    }
}

/// Wheel button masks.
pub const WHEEL_UP: u8 = 8;
pub const WHEEL_DOWN: u8 = 16;
pub const WHEEL_LEFT: u8 = 32;
pub const WHEEL_RIGHT: u8 = 64;

/// Points of trackpad travel per wheel click.
pub const SCROLL_STEP: f32 = 10.0;

/// Turns scroll deltas into wheel clicks, carrying the remainder forward.
/// Positive `dy` scrolls down, positive `dx` scrolls right.
#[derive(Debug, Default, Clone)]
pub struct ScrollAccumulator {
    x: f32,
    y: f32,
}

impl ScrollAccumulator {
    pub fn add(&mut self, dx: f32, dy: f32) -> Vec<u8> {
        let mut clicks = Vec::new();
        self.y += dy;
        self.x += dx;
        while self.y >= SCROLL_STEP {
            clicks.push(WHEEL_DOWN);
            self.y -= SCROLL_STEP;
        }
        while self.y <= -SCROLL_STEP {
            clicks.push(WHEEL_UP);
            self.y += SCROLL_STEP;
        }
        while self.x >= SCROLL_STEP {
            clicks.push(WHEEL_RIGHT);
            self.x -= SCROLL_STEP;
        }
        while self.x <= -SCROLL_STEP {
            clicks.push(WHEEL_LEFT);
            self.x += SCROLL_STEP;
        }
        clicks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hid_usages_map_to_keysyms() {
        let cases = [
            (0x04, 'a' as u32),
            (0x1d, 'z' as u32),
            (0x1e, '1' as u32),
            (0x27, '0' as u32),
            (0x28, XK_RETURN),
            (0x3a, 0xffbe),
            (0x45, 0xffc9),
            (0x68, 0xffca),
            (0x73, 0xffd5),
            (0x4c, 0xffff),
            (0x52, 0xff52),
            (0xe3, 0xffeb),
            (0x0007_00e2, 0xffe9),
        ];
        for (usage, sym) in cases {
            assert_eq!(usage_to_keysym(usage), Some(sym), "{usage:#x}");
        }
        assert_eq!(usage_to_keysym(0x01), None);
        assert_eq!(
            usage_to_keysym(0x000c_00e9),
            None,
            "other usage pages are refused"
        );
    }

    #[test]
    fn characters_map_to_keysyms() {
        assert_eq!(char_to_keysym('A'), 0x41);
        assert_eq!(char_to_keysym('é'), 0xe9);
        assert_eq!(char_to_keysym('€'), 0x0100_20ac);
        assert_eq!(char_to_keysym('\n'), XK_RETURN);
    }

    #[test]
    fn scrolling_carries_the_remainder() {
        let mut s = ScrollAccumulator::default();
        assert!(s.add(0.0, 6.0).is_empty());
        assert_eq!(s.add(0.0, 6.0), vec![WHEEL_DOWN]);
        assert_eq!(s.add(0.0, 18.0), vec![WHEEL_DOWN, WHEEL_DOWN]);
        assert_eq!(s.add(-25.0, -10.0), vec![WHEEL_UP, WHEEL_LEFT, WHEEL_LEFT]);
    }

    #[test]
    fn mouse_buttons_have_rfb_bits() {
        assert_eq!(MouseButton::Left.mask() | MouseButton::Right.mask(), 0b101);
        assert_eq!(MouseButton::Back.mask(), 128);
    }
}
```

- [ ] **Step 3: Run the crate's tests, then the gate.**

Run: `cargo test -p halo-proto-vnc`
Expected: all pass. Then the full gate: 265 tests pass.

- [ ] **Step 4: Commit.**
```bash
git add Cargo.toml Cargo.lock crates/proto-vnc
git commit -m "feat(proto-vnc): RFB messages and HID-to-keysym input mapping"
```

---

### Task 4: `proto-vnc` — sign-in math with known-answer vectors

**Files:**
- Modify: `crates/proto-vnc/Cargo.toml`, `crates/proto-vnc/src/lib.rs`
- Create: `crates/proto-vnc/src/auth.rs`, `crates/proto-vnc/tests/vectors/gen.py`, `crates/proto-vnc/tests/vectors/auth_vectors.rs`

**Interfaces:**
- **Produces** (`halo_proto_vnc::auth`):
  - `ARD_FIELD = 64`, `AuthError { TooLong, BadChallenge }`, `ArdChallenge { generator: u16, key_len: usize, prime, server_pub }`.
  - `ard_aes_key(secret, key_len) -> [u8; 16]` (MD5 of the secret left-padded to `key_len`), `ard_credentials(user, pass, filler)`.
  - `ard_response_with(ch, user, pass, private_key, filler)` and `ard_response(ch, user, pass)` (random key and filler): AES-128-ECB of `user[64] ‖ pass[64]`, then the client public key left-padded to `key_len`.
  - `ard_server_open(ch, server_private, reply) -> (user, pass)`, for the test server.
  - `vnc_response(challenge, password) -> [u8; 16]`: DES with each key byte's bits reversed; only 8 bytes of password count.

The vectors were generated independently of this code by `gen.py` (Python and the `openssl` command line), so the tests check the implementation against a second one. `gen.py` is kept for reference; the tests don't run it.

- [ ] **Step 1: Dependencies.** Apply to `crates/proto-vnc/Cargo.toml` and `crates/proto-vnc/src/lib.rs`:

```diff
diff --git a/crates/proto-vnc/Cargo.toml b/crates/proto-vnc/Cargo.toml
index 04074f8..98bef5e 100644
--- a/crates/proto-vnc/Cargo.toml
+++ b/crates/proto-vnc/Cargo.toml
@@ -9,3 +9,9 @@ publish.workspace = true
 halo-framebuffer.workspace = true
 tokio.workspace = true
 thiserror.workspace = true
+num-bigint.workspace = true
+md-5.workspace = true
+aes.workspace = true
+des.workspace = true
+rand.workspace = true
+zeroize.workspace = true
```

```diff
diff --git a/crates/proto-vnc/src/lib.rs b/crates/proto-vnc/src/lib.rs
index 759c40b..c1e86c4 100644
--- a/crates/proto-vnc/src/lib.rs
+++ b/crates/proto-vnc/src/lib.rs
@@ -1,5 +1,6 @@
 //! RFB (VNC) client for Halo, including Apple Screen Sharing's ARD sign-in.
 #![forbid(unsafe_code)]
 
+pub mod auth;
 pub mod input;
 pub mod messages;
```

- [ ] **Step 2: The vectors.** Create `crates/proto-vnc/tests/vectors/gen.py`:

```python
import hashlib, subprocess
def aes_ecb(key, data):
    return subprocess.run(["openssl","enc","-aes-128-ecb","-nopad","-K",key.hex()],input=data,capture_output=True,check=True).stdout
def des_ecb(key, data):
    return subprocess.run(["openssl","enc","-provider","legacy","-provider","default","-des-ecb","-nopad","-K",key.hex()],input=data,capture_output=True,check=True).stdout
def block(user, pw):
    filler = bytes((i*37+11) & 0xff for i in range(128))
    b = bytearray(filler)
    u = user.encode(); p = pw.encode()
    b[0:len(u)] = u; b[len(u)] = 0
    b[64:64+len(p)] = p; b[64+len(p)] = 0
    return bytes(b), filler
def vector(name, keylen, p, g, b_priv, a_seed, need_pad):
    server_pub = pow(g, b_priv, p)
    s = a_seed
    while True:
        a = int.from_bytes(hashlib.sha512(s.to_bytes(8,'big')).digest()* (keylen//64+1), 'big') % (1 << (8*keylen))
        cpub = pow(g, a, p); secret = pow(server_pub, a, p)
        if not need_pad or (cpub < (1 << (8*keylen-8)) and secret < (1 << (8*keylen-8))):
            break
        s += 1
    abytes = a.to_bytes(keylen,'big')
    sec = secret.to_bytes(keylen,'big'); key = hashlib.md5(sec).digest()
    blk, filler = block("halo", "halo-test")
    ct = aes_ecb(key, blk)
    resp = ct + cpub.to_bytes(keylen,'big')
    print(f"// {name}: key_len {keylen}, seed {s}")
    print(f'const {name}_PRIME: &str = "{p.to_bytes(keylen,"big").hex()}";')
    print(f'const {name}_SERVER_PUB: &str = "{server_pub.to_bytes(keylen,"big").hex()}";')
    print(f'const {name}_CLIENT_PRIV: &str = "{abytes.hex()}";')
    print(f'const {name}_AES_KEY: &str = "{key.hex()}";')
    print(f'const {name}_RESPONSE: &str = "{resp.hex()}";')
    print(f'const {name}_FILLER: &str = "{filler.hex()}";')
    return s
vector("SMALL", 64, (1<<512) - 569, 2, 0xC0FFEE1234567, 1, True)
vector("FULL", 512, (1<<4096) - 1557, 5, 0xABCDEF0123456789, 1, False)
# VNC DES
pw = b"halotest"; ch = bytes(range(16))
key = bytes(int(f"{c:08b}"[::-1], 2) for c in pw)
print(f'const VNC_CHALLENGE: &str = "{ch.hex()}";')
print(f'const VNC_RESPONSE: &str = "{des_ecb(key, ch).hex()}";')
pw2 = b"abc"; key2 = bytes(int(f"{c:08b}"[::-1],2) for c in (pw2 + b"\0"*5))
print(f'const VNC_SHORT_RESPONSE: &str = "{des_ecb(key2, ch).hex()}";')
```

Create `crates/proto-vnc/tests/vectors/auth_vectors.rs` (its output; the SMALL vector's shared secret needs left-padding, and FULL is 4096-bit like current macOS):

```rust
// Generated by tests/vectors/gen.py (Python + openssl), independently of this crate.
// SMALL: key_len 64, seed 44437
const SMALL_PRIME: &str = "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffdc7";
const SMALL_SERVER_PUB: &str = "3485b6c0642c2274634ec6b6a486fac5f1b5569b205e7374737f435c70afade80f0c8acc6e46c4a9634b0dca818a4f0e7425448d2f853f1bdaa75a5b3c3895bc";
const SMALL_CLIENT_PRIV: &str = "931a8a99e1873e02a96c057bca0542035b22880334537ac70b08dcfc46555bc1a4c018f8d836b888e82ca1c22ac4c51affc6693c99fed2e1845d5382bd4f02a5";
const SMALL_AES_KEY: &str = "f58461c4f9540b6538bf8cb907895b04";
const SMALL_RESPONSE: &str = "3f410f5f167d2aea9876d284a70af800c155faf1981eb909e9b83e8c216229212da33c00f4de7ee3c72a0c8e852ba7f53481212491f6e1242e1d74e9afca388451acfd8fda8c290b82002f836e30832022d2dd2aab4233e354596bbcb8bfce8802920c85e568918e877906e59f77fadc7a684a8469f3d6c46b67c2e6a518b88000ca7c2e6dfa3b8ae3f05cd52e2243396a7a7daa6ac1f1f366a0c98377008804af19b96ac28f32c99b787237c21c64e7289b94ab1b47f024aacdf14e3d02a840";
const SMALL_FILLER: &str = "0b30557a9fc4e90e33587da2c7ec11365b80a5caef14395e83a8cdf2173c6186abd0f51a3f6489aed3f81d42678cb1d6fb20456a8fb4d9fe23486d92b7dc01264b7095badf04294e7398bde2072c51769bc0e50a2f54799ec3e80d32577ca1c6eb10355a7fa4c9ee13385d82a7ccf1163b6085aacff4193e6388add2f71c4166";
// FULL: key_len 512, seed 1
const FULL_PRIME: &str = "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff9eb";
const FULL_SERVER_PUB: &str = "de32abbb6b97942f71c721427bd7e50e69dcb3d992e2b08585e35a82c601146a51cd8ef54a6d78e851d92701f4611f176d3e5c43cf19dfaa8d4c48ec930bc51c0491d114a1befe5e0ea32b464d85906243545ff04824701702640da1d8700207db0dcef73c84c4807433f74fc51ebc8900823abc2dad62379793246994cc4a5874b4e33fc2fb98a9db733eef73fae625bd38e7bef17d5ac16a8e34e159776d0d345e87bcc1d8c5ea95e2cc102f84349f7c6702bb67488555e65d9157d527966d50fbc45b8d4eef71aef53752c731f8727b746881669174d04c22621e335dced94d5d7bd3372b2cb613668870ee39da5d6ecf06c72c79d6b45bb54454c81a392d9f0b3d2836e73e28aa0bfe9ee78b2a24be700638d34cfa563881d72222a03ad53f64235a30b18b7e388063835c79a7f3697d243bf990cd9baadea3469dd5609aa0bcf9833ec4b9e08dd3360b5e595bb1c32cdb88735868ad5d6e4e1192cb89cdcd2e37da812bd28c246634c0a8ed745e52f5abaa062c4b2764360f299fa1cba58dd6dc9290afb87298600ffdabadf33baef4916d326a002f5b4903820f013847ba89f511714e3b55e0865e5ee63d92e0891cac8054a703bd4b88766a4570dc984d0d1898cd6203985e71cb3360f0c5f5efcddac0b1c7447776ac882ae44e214b17e2872f70d052a81e9722ff91763155d7e699d7ee363110ac3a893eaf8a5286";
const FULL_CLIENT_PRIV: &str = "df9c478c05321087b50a1d239b4aab290e9b793252758e706e24312aed21c29072285e436a20c3c6227f99b73638f0414fba5835586fee4e19231c1ec56d58eedf9c478c05321087b50a1d239b4aab290e9b793252758e706e24312aed21c29072285e436a20c3c6227f99b73638f0414fba5835586fee4e19231c1ec56d58eedf9c478c05321087b50a1d239b4aab290e9b793252758e706e24312aed21c29072285e436a20c3c6227f99b73638f0414fba5835586fee4e19231c1ec56d58eedf9c478c05321087b50a1d239b4aab290e9b793252758e706e24312aed21c29072285e436a20c3c6227f99b73638f0414fba5835586fee4e19231c1ec56d58eedf9c478c05321087b50a1d239b4aab290e9b793252758e706e24312aed21c29072285e436a20c3c6227f99b73638f0414fba5835586fee4e19231c1ec56d58eedf9c478c05321087b50a1d239b4aab290e9b793252758e706e24312aed21c29072285e436a20c3c6227f99b73638f0414fba5835586fee4e19231c1ec56d58eedf9c478c05321087b50a1d239b4aab290e9b793252758e706e24312aed21c29072285e436a20c3c6227f99b73638f0414fba5835586fee4e19231c1ec56d58eedf9c478c05321087b50a1d239b4aab290e9b793252758e706e24312aed21c29072285e436a20c3c6227f99b73638f0414fba5835586fee4e19231c1ec56d58ee";
const FULL_AES_KEY: &str = "7596eb4ce88973d0482e47fc040cad80";
const FULL_RESPONSE: &str = "c8db01292e8d748d3708ad10cbaef59571f9250aa64ebb3814fa56eb5417f87b00e367894aac057f8ef79e81a02f6419faeb0a7ca0b77dde398db991f41326df38339729edc3cd936620f17886cfdae84ac1b28a64c84b9f4eefa7ddf85d6e40aa74804a3c4f4fb24ca02ea4550e810a391974250417c5af96cb4a00d9552914c848e396ec49038030c25c7e5963bd866e3e60dfd2b6760aba8ac625c6e49ef36d314a21cc9b033c10585df611845f969d7f401c1a89c4e15fcc6c832df712f37c0cdcefed9b3136b195fe03a9e2d8c75698263febab4e39a159e93dac8042748b8ddc9d59d3a208adbaf1e47050c440a931d7330fca6d25e0dd7988375b87a6eac190e72f2e4a45dec595182b4c4e4c3cc25a48dc2ce53c678fd61a90314fbf3ff8d39f1e9b881fa66271823485dbd0540ddcd30bc68f5a15e9cece08aaff4163df96a3e1ee3b9048c6b7771a6132a7be112a208ac28a8e9225cee8969bcf4d2c11b3a7367f0827ce9a7a140ca51f47d1660c00b5c657cc03e5f8858f47446f818b395be1d93a43780dc604c7462f933942be7d56c8d14b076c039a376413ae161f2ed3382743aa12e7236a80a9933412d4038918ba17f755bb7f6d6bb89a41591c3b8e2b7f801e06a6a2b31e638889ead6da4480997dd303779267ea075118643cddfcedcfff35d116c6bd34874e8de0ed9f8d32040c66037a38c440127e2feca3b58aad4cca5970243d28bbb1209cc06046bf538a547a1ad5d743527d35bbc25928b753fb57f7c37ac2dea54a9a9fada246fa2ed8871778d2fe34a60ed4359ae2279da76f9a8ea1cbfb496997d1942fbc1a7af5017a22afc82bb410f0256aaac4cbd4cddb3db67d4339591af42653a9f6ed21ca085293df54cb847e6020a1";
const FULL_FILLER: &str = "0b30557a9fc4e90e33587da2c7ec11365b80a5caef14395e83a8cdf2173c6186abd0f51a3f6489aed3f81d42678cb1d6fb20456a8fb4d9fe23486d92b7dc01264b7095badf04294e7398bde2072c51769bc0e50a2f54799ec3e80d32577ca1c6eb10355a7fa4c9ee13385d82a7ccf1163b6085aacff4193e6388add2f71c4166";
const VNC_CHALLENGE: &str = "000102030405060708090a0b0c0d0e0f";
const VNC_RESPONSE: &str = "0fa0fa80afd2b0da08c2806e01fbef49";
const VNC_SHORT_RESPONSE: &str = "9c22b4f2088c3465a1562c4b9d6edb04";
```

- [ ] **Step 3: The sign-in math.** Create `crates/proto-vnc/src/auth.rs`:

```rust
//! RFB sign-in: Apple Remote Desktop (security type 30) and VNC password (type 2).
//! The math only; reading and writing the bytes is the client's job.

use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use des::Des;
use md5::{Digest, Md5};
use num_bigint::BigUint;
use rand::RngCore;
use zeroize::Zeroizing;

/// Each of the user name and password fields, including the NUL.
pub const ARD_FIELD: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("the user name or password is longer than 63 bytes")]
    TooLong,
    #[error("the server's sign-in parameters are invalid")]
    BadChallenge,
}

/// What a type-30 server sends after the client picks type 30.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArdChallenge {
    pub generator: u16,
    /// Bytes in the prime and in each public key (512 on current macOS).
    pub key_len: usize,
    pub prime: Vec<u8>,
    pub server_pub: Vec<u8>,
}

fn left_pad(n: &BigUint, len: usize) -> Result<Vec<u8>, AuthError> {
    let bytes = n.to_bytes_be();
    if bytes.len() > len {
        return Err(AuthError::BadChallenge);
    }
    let mut out = vec![0u8; len - bytes.len()];
    out.extend_from_slice(&bytes);
    Ok(out)
}

/// MD5 of the shared secret, left-padded to exactly `key_len` bytes.
pub fn ard_aes_key(secret: &BigUint, key_len: usize) -> Result<[u8; 16], AuthError> {
    let padded = Zeroizing::new(left_pad(secret, key_len)?);
    Ok(Md5::digest(&*padded).into())
}

/// `user[64] ‖ pass[64]`, each NUL-terminated, the rest from `filler`.
pub fn ard_credentials(
    user: &str,
    pass: &str,
    filler: &[u8; 128],
) -> Result<Zeroizing<[u8; 128]>, AuthError> {
    let (u, p) = (user.as_bytes(), pass.as_bytes());
    if u.len() >= ARD_FIELD || p.len() >= ARD_FIELD {
        return Err(AuthError::TooLong);
    }
    let mut block = Zeroizing::new(*filler);
    block[..u.len()].copy_from_slice(u);
    block[u.len()] = 0;
    block[ARD_FIELD..ARD_FIELD + p.len()].copy_from_slice(p);
    block[ARD_FIELD + p.len()] = 0;
    Ok(block)
}

/// The client's type-30 reply: AES-128-ECB(credentials) ‖ client public key,
/// using the given private key and filler (tests pass fixed ones).
pub fn ard_response_with(
    ch: &ArdChallenge,
    user: &str,
    pass: &str,
    private_key: &[u8],
    filler: &[u8; 128],
) -> Result<Vec<u8>, AuthError> {
    if ch.key_len == 0 || ch.prime.len() != ch.key_len || ch.server_pub.len() != ch.key_len {
        return Err(AuthError::BadChallenge);
    }
    let p = BigUint::from_bytes_be(&ch.prime);
    let g = BigUint::from(ch.generator);
    let server_pub = BigUint::from_bytes_be(&ch.server_pub);
    if p <= BigUint::from(2u8) {
        return Err(AuthError::BadChallenge);
    }
    let a = BigUint::from_bytes_be(private_key);
    let client_pub = g.modpow(&a, &p);
    let secret = server_pub.modpow(&a, &p);
    let key = ard_aes_key(&secret, ch.key_len)?;
    let mut block = ard_credentials(user, pass, filler)?;
    let cipher = Aes128::new(GenericArray::from_slice(&key));
    for chunk in block.chunks_mut(16) {
        cipher.encrypt_block(GenericArray::from_mut_slice(chunk));
    }
    let mut out = block.to_vec();
    out.extend_from_slice(&left_pad(&client_pub, ch.key_len)?);
    Ok(out)
}

/// The client's type-30 reply with a random private key and filler.
pub fn ard_response(ch: &ArdChallenge, user: &str, pass: &str) -> Result<Vec<u8>, AuthError> {
    let mut rng = rand::rngs::OsRng;
    let mut private_key = Zeroizing::new(vec![0u8; ch.key_len]);
    rng.fill_bytes(&mut private_key);
    let mut filler = [0u8; 128];
    rng.fill_bytes(&mut filler);
    ard_response_with(ch, user, pass, &private_key, &filler)
}

/// Server side of type 30 (the test server): the user name and password from
/// the client's reply, given the server's private key.
pub fn ard_server_open(
    ch: &ArdChallenge,
    server_private: &BigUint,
    reply: &[u8],
) -> Result<(String, String), AuthError> {
    if reply.len() != 128 + ch.key_len {
        return Err(AuthError::BadChallenge);
    }
    let p = BigUint::from_bytes_be(&ch.prime);
    let client_pub = BigUint::from_bytes_be(&reply[128..]);
    let secret = client_pub.modpow(server_private, &p);
    let key = ard_aes_key(&secret, ch.key_len)?;
    let cipher = Aes128::new(GenericArray::from_slice(&key));
    let mut block = Zeroizing::new([0u8; 128]);
    block.copy_from_slice(&reply[..128]);
    for chunk in block.chunks_mut(16) {
        cipher.decrypt_block(GenericArray::from_mut_slice(chunk));
    }
    let field = |b: &[u8]| {
        let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..end]).into_owned()
    };
    Ok((field(&block[..ARD_FIELD]), field(&block[ARD_FIELD..])))
}

/// VNC authentication (type 2): DES-ECB of the 16-byte challenge, keyed by the
/// first 8 bytes of the password with each byte's bits reversed.
pub fn vnc_response(challenge: &[u8; 16], password: &str) -> [u8; 16] {
    let mut key = Zeroizing::new([0u8; 8]);
    for (k, b) in key.iter_mut().zip(password.as_bytes()) {
        *k = b.reverse_bits();
    }
    let cipher = Des::new(GenericArray::from_slice(&*key));
    let mut out = *challenge;
    for chunk in out.chunks_mut(8) {
        cipher.encrypt_block(GenericArray::from_mut_slice(chunk));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    include!("../tests/vectors/auth_vectors.rs");

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn challenge(prime: &str, server_pub: &str, generator: u16) -> ArdChallenge {
        let prime = hex(prime);
        ArdChallenge {
            generator,
            key_len: prime.len(),
            prime,
            server_pub: hex(server_pub),
        }
    }

    fn filler(s: &str) -> [u8; 128] {
        hex(s).try_into().unwrap()
    }

    fn shared_secret(ch: &ArdChallenge, private_key: &str) -> BigUint {
        BigUint::from_bytes_be(&ch.server_pub).modpow(
            &BigUint::from_bytes_be(&hex(private_key)),
            &BigUint::from_bytes_be(&ch.prime),
        )
    }

    #[test]
    fn the_aes_key_is_md5_of_the_left_padded_secret() {
        let small = challenge(SMALL_PRIME, SMALL_SERVER_PUB, 2);
        let secret = shared_secret(&small, SMALL_CLIENT_PRIV);
        assert!(secret.to_bytes_be().len() < 64, "this vector needs padding");
        assert_eq!(
            ard_aes_key(&secret, 64).unwrap().to_vec(),
            hex(SMALL_AES_KEY)
        );
        let full = challenge(FULL_PRIME, FULL_SERVER_PUB, 5);
        let secret = shared_secret(&full, FULL_CLIENT_PRIV);
        assert_eq!(
            ard_aes_key(&secret, 512).unwrap().to_vec(),
            hex(FULL_AES_KEY)
        );
    }

    #[test]
    fn ard_matches_the_reference_with_left_padding() {
        let ch = challenge(SMALL_PRIME, SMALL_SERVER_PUB, 2);
        let out = ard_response_with(
            &ch,
            "halo",
            "halo-test",
            &hex(SMALL_CLIENT_PRIV),
            &filler(SMALL_FILLER),
        )
        .unwrap();
        assert_eq!(out.len(), 128 + 64);
        assert_eq!(out[128], 0, "the client key is left-padded");
        assert_eq!(out, hex(SMALL_RESPONSE));
    }

    #[test]
    fn ard_matches_the_reference_at_4096_bits() {
        let ch = challenge(FULL_PRIME, FULL_SERVER_PUB, 5);
        assert_eq!(ch.key_len, 512);
        let out = ard_response_with(
            &ch,
            "halo",
            "halo-test",
            &hex(FULL_CLIENT_PRIV),
            &filler(FULL_FILLER),
        )
        .unwrap();
        assert_eq!(out, hex(FULL_RESPONSE));
    }

    #[test]
    fn the_server_side_recovers_the_credentials() {
        let p = BigUint::from_bytes_be(&hex(SMALL_PRIME));
        let b = BigUint::from(0xC0FFEE1234567u64);
        let server_pub = BigUint::from(2u8).modpow(&b, &p);
        let ch = ArdChallenge {
            generator: 2,
            key_len: 64,
            prime: hex(SMALL_PRIME),
            server_pub: left_pad(&server_pub, 64).unwrap(),
        };
        let reply = ard_response(&ch, "spencer", "pässwörd").unwrap();
        assert_eq!(
            ard_server_open(&ch, &b, &reply).unwrap(),
            ("spencer".to_owned(), "pässwörd".to_owned())
        );
    }

    #[test]
    fn ard_rejects_long_fields_and_bad_challenges() {
        let ch = challenge(SMALL_PRIME, SMALL_SERVER_PUB, 2);
        let long = "x".repeat(64);
        assert_eq!(
            ard_response(&ch, &long, "p").err(),
            Some(AuthError::TooLong)
        );
        assert_eq!(
            ard_response(&ch, "u", &long).err(),
            Some(AuthError::TooLong)
        );
        let mut bad = ch.clone();
        bad.server_pub.pop();
        assert_eq!(
            ard_response(&bad, "u", "p").err(),
            Some(AuthError::BadChallenge)
        );
    }

    #[test]
    fn vnc_des_matches_the_reference() {
        let ch: [u8; 16] = hex(VNC_CHALLENGE).try_into().unwrap();
        assert_eq!(vnc_response(&ch, "halotest").to_vec(), hex(VNC_RESPONSE));
        assert_eq!(vnc_response(&ch, "abc").to_vec(), hex(VNC_SHORT_RESPONSE));
        assert_eq!(
            vnc_response(&ch, "halotest-and-more").to_vec(),
            hex(VNC_RESPONSE),
            "only the first 8 bytes count"
        );
    }
}
```

- [ ] **Step 4: Run the tests, then the gate.**

Run: `cargo test -p halo-proto-vnc auth`
Expected: all pass, including `ard_matches_the_reference_at_4096_bits` and `vnc_des_matches_the_reference`. Then the full gate: 271 tests pass.

- [ ] **Step 5: Commit.**
```bash
git add Cargo.lock crates/proto-vnc
git commit -m "feat(proto-vnc): ARD (type 30) and VNC (type 2) sign-in with known-answer vectors"
```

---

### Task 5: `proto-vnc` — ZRLE, Raw and cursor decoding

**Files:**
- Modify: `crates/proto-vnc/Cargo.toml`, `crates/proto-vnc/src/lib.rs`
- Create: `crates/proto-vnc/src/decode.rs`

**Interfaces:**
- **Produces** (`halo_proto_vnc::decode`):
  - `TILE = 64`, `DecodeError { Corrupt(&'static str), Inflate }`.
  - `ZrleDecoder::default()` and `decode(w, h, compressed) -> Vec<u8>` (tightly packed BGRX). One per session: the zlib stream runs across rectangles. Subencodings raw, solid, packed palette (2–16), plain RLE (128) and palette RLE (130–255), with 3-byte CPIXELs.
  - `ZrleEncoder::default()`, `encode(w, h, bgrx)` (solid or raw tiles, returns the body with its u32 length) and `compress(tiles)`, for the test server and tests.
  - `raw_len(w, h)`, `cursor_rgba(w, h, pixels, mask) -> Vec<u8>` (straight RGBA, hidden pixels transparent), `cursor_len(w, h)`.

- [ ] **Step 1: Dependencies.** Apply:

```diff
diff --git a/crates/proto-vnc/Cargo.toml b/crates/proto-vnc/Cargo.toml
index 98bef5e..087bdca 100644
--- a/crates/proto-vnc/Cargo.toml
+++ b/crates/proto-vnc/Cargo.toml
@@ -13,5 +13,6 @@ num-bigint.workspace = true
 md-5.workspace = true
 aes.workspace = true
 des.workspace = true
+flate2.workspace = true
 rand.workspace = true
 zeroize.workspace = true
```

```diff
diff --git a/crates/proto-vnc/src/lib.rs b/crates/proto-vnc/src/lib.rs
index c1e86c4..d449867 100644
--- a/crates/proto-vnc/src/lib.rs
+++ b/crates/proto-vnc/src/lib.rs
@@ -2,5 +2,6 @@
 #![forbid(unsafe_code)]
 
 pub mod auth;
+pub mod decode;
 pub mod input;
 pub mod messages;
```

- [ ] **Step 2: The decoders.** Create `crates/proto-vnc/src/decode.rs` (tests use hand-built tile streams for every subencoding, the zlib stream across rectangles, and a round trip through the encoder):

```rust
//! Pixel decoders for the BGRX format the client asks for (`PixelFormat::BGRX`):
//! ZRLE (RFC 6143 §7.7.6) with 3-byte CPIXELs, Raw, and the Cursor
//! pseudo-encoding. Decoders produce tightly packed BGRX rows for
//! `PixelsMut::put_bgrx`, so the framebuffer is locked only to copy.

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};

pub const TILE: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("corrupt ZRLE data: {0}")]
    Corrupt(&'static str),
    #[error("zlib error")]
    Inflate,
}

/// One ZRLE decoder per session: the zlib stream runs across every rectangle
/// and every update, so the inflater must persist.
pub struct ZrleDecoder {
    inflater: Decompress,
}

impl Default for ZrleDecoder {
    fn default() -> Self {
        Self {
            inflater: Decompress::new(true),
        }
    }
}

struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn u8(&mut self) -> Result<u8, DecodeError> {
        let b = *self
            .data
            .get(self.at)
            .ok_or(DecodeError::Corrupt("truncated"))?;
        self.at += 1;
        Ok(b)
    }

    fn cpixel(&mut self) -> Result<[u8; 4], DecodeError> {
        let p = self
            .data
            .get(self.at..self.at + 3)
            .ok_or(DecodeError::Corrupt("truncated pixel"))?;
        self.at += 3;
        Ok([p[0], p[1], p[2], 255])
    }

    fn run_length(&mut self) -> Result<usize, DecodeError> {
        let mut len = 1usize;
        loop {
            let b = self.u8()?;
            len += usize::from(b);
            if b != 255 {
                return Ok(len);
            }
        }
    }
}

impl ZrleDecoder {
    fn inflate(&mut self, compressed: &[u8]) -> Result<Vec<u8>, DecodeError> {
        let mut out = Vec::with_capacity(compressed.len() * 4 + 1024);
        let mut used = 0usize;
        loop {
            if out.len() == out.capacity() {
                out.reserve(64 * 1024);
            }
            let (in_before, out_before) = (self.inflater.total_in(), out.len());
            let status = self
                .inflater
                .decompress_vec(&compressed[used..], &mut out, FlushDecompress::Sync)
                .map_err(|_| DecodeError::Inflate)?;
            used += (self.inflater.total_in() - in_before) as usize;
            let progressed =
                used > 0 && (self.inflater.total_in() > in_before || out.len() > out_before);
            if status == Status::StreamEnd
                || (used == compressed.len() && out.len() < out.capacity())
            {
                return Ok(out);
            }
            if !progressed && out.len() < out.capacity() {
                return Err(DecodeError::Inflate);
            }
        }
    }

    /// Decodes one ZRLE rectangle (`compressed` is the data after its length
    /// field) into `w * h` BGRX pixels.
    pub fn decode(
        &mut self,
        w: usize,
        h: usize,
        compressed: &[u8],
    ) -> Result<Vec<u8>, DecodeError> {
        let data = self.inflate(compressed)?;
        let mut cur = Cursor { data: &data, at: 0 };
        let mut out = vec![0u8; w * h * 4];
        for ty in (0..h).step_by(TILE) {
            for tx in (0..w).step_by(TILE) {
                let (tw, th) = (TILE.min(w - tx), TILE.min(h - ty));
                let mut put = |i: usize, px: [u8; 4]| {
                    let (x, y) = (tx + i % tw, ty + i / tw);
                    out[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&px);
                };
                let n = tw * th;
                let sub = cur.u8()?;
                match sub {
                    0 => {
                        for i in 0..n {
                            put(i, cur.cpixel()?);
                        }
                    }
                    1 => {
                        let px = cur.cpixel()?;
                        for i in 0..n {
                            put(i, px);
                        }
                    }
                    2..=16 => {
                        let palette: Vec<[u8; 4]> =
                            (0..sub).map(|_| cur.cpixel()).collect::<Result<_, _>>()?;
                        let bits = match sub {
                            2 => 1,
                            3..=4 => 2,
                            _ => 4,
                        };
                        for row in 0..th {
                            let (mut byte, mut left) = (0u8, 0u32);
                            for col in 0..tw {
                                if left == 0 {
                                    byte = cur.u8()?;
                                    left = 8;
                                }
                                left -= bits;
                                let idx = usize::from((byte >> left) & ((1u8 << bits) - 1));
                                let px = *palette
                                    .get(idx)
                                    .ok_or(DecodeError::Corrupt("palette index"))?;
                                put(row * tw + col, px);
                            }
                        }
                    }
                    128 => {
                        let mut i = 0;
                        while i < n {
                            let px = cur.cpixel()?;
                            let run = cur.run_length()?;
                            if i + run > n {
                                return Err(DecodeError::Corrupt("run too long"));
                            }
                            for j in i..i + run {
                                put(j, px);
                            }
                            i += run;
                        }
                    }
                    130..=255 => {
                        let size = usize::from(sub - 128);
                        let palette: Vec<[u8; 4]> =
                            (0..size).map(|_| cur.cpixel()).collect::<Result<_, _>>()?;
                        let mut i = 0;
                        while i < n {
                            let b = cur.u8()?;
                            let px = *palette
                                .get(usize::from(b & 0x7f))
                                .ok_or(DecodeError::Corrupt("palette index"))?;
                            let run = if b & 0x80 != 0 { cur.run_length()? } else { 1 };
                            if i + run > n {
                                return Err(DecodeError::Corrupt("run too long"));
                            }
                            for j in i..i + run {
                                put(j, px);
                            }
                            i += run;
                        }
                    }
                    _ => return Err(DecodeError::Corrupt("unknown subencoding")),
                }
            }
        }
        Ok(out)
    }
}

/// ZRLE encoder for the test server and tests: solid tiles where a tile is one
/// colour, raw CPIXELs otherwise, one zlib stream with a sync flush per rect.
pub struct ZrleEncoder {
    deflater: Compress,
}

impl Default for ZrleEncoder {
    fn default() -> Self {
        Self {
            deflater: Compress::new(Compression::fast(), true),
        }
    }
}

impl ZrleEncoder {
    /// Encodes `w * h` BGRX pixels; returns the length-prefixed rect body.
    pub fn encode(&mut self, w: usize, h: usize, bgrx: &[u8]) -> Vec<u8> {
        let mut tiles = Vec::new();
        for ty in (0..h).step_by(TILE) {
            for tx in (0..w).step_by(TILE) {
                let (tw, th) = (TILE.min(w - tx), TILE.min(h - ty));
                let px = |x: usize, y: usize| {
                    let i = ((ty + y) * w + tx + x) * 4;
                    [bgrx[i], bgrx[i + 1], bgrx[i + 2]]
                };
                let first = px(0, 0);
                let solid = (0..th).all(|y| (0..tw).all(|x| px(x, y) == first));
                if solid {
                    tiles.push(1);
                    tiles.extend_from_slice(&first);
                } else {
                    tiles.push(0);
                    for y in 0..th {
                        for x in 0..tw {
                            tiles.extend_from_slice(&px(x, y));
                        }
                    }
                }
            }
        }
        self.compress(&tiles)
    }

    /// Compresses already-built tile data (tests use this for hand-built tiles).
    pub fn compress(&mut self, tiles: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(tiles.len() / 2 + 64);
        let start = self.deflater.total_in();
        loop {
            out.reserve(64 * 1024);
            let used = (self.deflater.total_in() - start) as usize;
            self.deflater
                .compress_vec(&tiles[used..], &mut out, FlushCompress::Sync)
                .expect("deflate");
            if (self.deflater.total_in() - start) as usize == tiles.len()
                && out.len() < out.capacity()
            {
                break;
            }
        }
        let mut body = (out.len() as u32).to_be_bytes().to_vec();
        body.extend_from_slice(&out);
        body
    }
}

/// Raw encoding in our format: BGRX already; only alpha is fixed by `put_bgrx`.
pub fn raw_len(w: usize, h: usize) -> usize {
    w * h * 4
}

/// The Cursor pseudo-encoding (`w*h` BGRX pixels then a 1-bit mask, rows
/// padded to bytes) as straight RGBA for the UI.
pub fn cursor_rgba(w: usize, h: usize, pixels: &[u8], mask: &[u8]) -> Result<Vec<u8>, DecodeError> {
    let row_bytes = w.div_ceil(8);
    if pixels.len() < w * h * 4 || mask.len() < row_bytes * h {
        return Err(DecodeError::Corrupt("cursor"));
    }
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let p = &pixels[(y * w + x) * 4..(y * w + x) * 4 + 4];
            let visible = mask[y * row_bytes + x / 8] & (0x80 >> (x % 8)) != 0;
            out.extend_from_slice(&[p[2], p[1], p[0], if visible { 255 } else { 0 }]);
        }
    }
    Ok(out)
}

/// Cursor bytes the server sends after the rect header.
pub fn cursor_len(w: usize, h: usize) -> usize {
    w * h * 4 + w.div_ceil(8) * h
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: [u8; 3] = [0, 0, 255];
    const G: [u8; 3] = [0, 255, 0];
    const B: [u8; 3] = [255, 0, 0];

    fn bgra(c: [u8; 3]) -> [u8; 4] {
        [c[0], c[1], c[2], 255]
    }

    fn pixel(out: &[u8], w: usize, x: usize, y: usize) -> [u8; 4] {
        let i = (y * w + x) * 4;
        [out[i], out[i + 1], out[i + 2], out[i + 3]]
    }

    fn decode(tiles: &[u8], w: usize, h: usize) -> Result<Vec<u8>, DecodeError> {
        let body = ZrleEncoder::default().compress(tiles);
        ZrleDecoder::default().decode(w, h, &body[4..])
    }

    #[test]
    fn raw_and_solid_tiles() {
        let mut tiles = vec![0];
        for c in [R, G, B, R] {
            tiles.extend_from_slice(&c);
        }
        let out = decode(&tiles, 2, 2).unwrap();
        assert_eq!(pixel(&out, 2, 1, 0), bgra(G));
        assert_eq!(pixel(&out, 2, 0, 1), bgra(B));
        let mut tiles = vec![1];
        tiles.extend_from_slice(&G);
        let out = decode(&tiles, 70, 3).unwrap_err();
        assert_eq!(
            out,
            DecodeError::Corrupt("truncated"),
            "70 wide is two tiles"
        );
        let mut tiles = vec![1];
        tiles.extend_from_slice(&G);
        tiles.push(1);
        tiles.extend_from_slice(&R);
        let out = decode(&tiles, 70, 3).unwrap();
        assert_eq!(pixel(&out, 70, 63, 2), bgra(G));
        assert_eq!(pixel(&out, 70, 64, 0), bgra(R));
    }

    #[test]
    fn packed_palettes_use_1_2_and_4_bits() {
        // 2 colours, 1 bit: rows padded to a byte. 3×2: 101 / 010.
        let mut t = vec![2];
        t.extend_from_slice(&R);
        t.extend_from_slice(&G);
        t.extend_from_slice(&[0b1010_0000, 0b0100_0000]);
        let out = decode(&t, 3, 2).unwrap();
        assert_eq!(pixel(&out, 3, 0, 0), bgra(G));
        assert_eq!(pixel(&out, 3, 1, 0), bgra(R));
        assert_eq!(pixel(&out, 3, 1, 1), bgra(G));
        // 3 colours, 2 bits: 2 pixels → 0b10_00_0000 = index 2, 0.
        let mut t = vec![3];
        for c in [R, G, B] {
            t.extend_from_slice(&c);
        }
        t.push(0b1000_0000);
        let out = decode(&t, 2, 1).unwrap();
        assert_eq!(pixel(&out, 2, 0, 0), bgra(B));
        assert_eq!(pixel(&out, 2, 1, 0), bgra(R));
        // 5 colours, 4 bits.
        let mut t = vec![5];
        for c in [R, G, B, R, G] {
            t.extend_from_slice(&c);
        }
        t.push(0x42);
        let out = decode(&t, 2, 1).unwrap();
        assert_eq!(pixel(&out, 2, 0, 0), bgra(G));
        assert_eq!(pixel(&out, 2, 1, 0), bgra(B));
    }

    #[test]
    fn plain_and_palette_rle() {
        // Plain RLE over one 20×16 tile (320 pixels): R × 300 (1 + 255 + 44), G × 20.
        let mut t = vec![128];
        t.extend_from_slice(&R);
        t.extend_from_slice(&[255, 44]);
        t.extend_from_slice(&G);
        t.push(19);
        let out = decode(&t, 20, 16).unwrap();
        assert_eq!(pixel(&out, 20, 19, 14), bgra(R), "pixel 299");
        assert_eq!(pixel(&out, 20, 0, 15), bgra(G), "pixel 300");
        assert!(
            decode(&t, 20, 14).is_err(),
            "a 300-pixel run in a 280-pixel tile is corrupt"
        );
        // Palette RLE: 2 colours; G alone, then R × 3.
        let mut t = vec![130];
        t.extend_from_slice(&R);
        t.extend_from_slice(&G);
        t.extend_from_slice(&[1, 0x80, 2]);
        let out = decode(&t, 2, 2).unwrap();
        assert_eq!(pixel(&out, 2, 0, 0), bgra(G));
        assert_eq!(pixel(&out, 2, 1, 1), bgra(R));
    }

    #[test]
    fn the_zlib_stream_runs_across_rectangles() {
        let mut enc = ZrleEncoder::default();
        let mut dec = ZrleDecoder::default();
        let frame: Vec<u8> = (0..100 * 70)
            .flat_map(|i| [(i % 251) as u8, (i % 7) as u8, 9, 0])
            .collect();
        for _ in 0..3 {
            let body = enc.encode(100, 70, &frame);
            let out = dec.decode(100, 70, &body[4..]).unwrap();
            for (a, b) in out.chunks(4).zip(frame.chunks(4)) {
                assert_eq!(&a[..3], &b[..3]);
                assert_eq!(a[3], 255);
            }
        }
        let fresh = ZrleEncoder::default().encode(100, 70, &frame);
        assert!(
            dec.decode(100, 70, &fresh[4..]).is_err(),
            "a new stream's header isn't valid mid-stream"
        );
    }

    #[test]
    fn unknown_subencodings_are_corrupt() {
        assert_eq!(
            decode(&[17], 1, 1).unwrap_err(),
            DecodeError::Corrupt("unknown subencoding")
        );
        assert_eq!(
            decode(&[129], 1, 1).unwrap_err(),
            DecodeError::Corrupt("unknown subencoding")
        );
    }

    #[test]
    fn cursor_mask_becomes_alpha() {
        let pixels: Vec<u8> = [B, G].iter().flat_map(|c| [c[0], c[1], c[2], 0]).collect();
        let rgba = cursor_rgba(2, 1, &pixels, &[0b1000_0000]).unwrap();
        assert_eq!(rgba, vec![0, 0, 255, 255, 0, 255, 0, 0]);
        assert_eq!(cursor_len(9, 2), 9 * 2 * 4 + 2 * 2);
    }
}
```

- [ ] **Step 3: Run the tests, then the gate.**

Run: `cargo test -p halo-proto-vnc decode`
Expected: all pass. Then the full gate: 277 tests pass.

- [ ] **Step 4: Commit.**
```bash
git add Cargo.lock crates/proto-vnc
git commit -m "feat(proto-vnc): ZRLE, Raw and cursor decoding"
```

---

### Task 6: `vnc-testserver` and `test-vncd`

**Files:**
- Modify: `Cargo.toml`
- Create: `crates/vnc-testserver/Cargo.toml`, `crates/vnc-testserver/src/lib.rs`, `crates/vnc-testserver/src/bin/test-vncd.rs`, `crates/vnc-testserver/tests/smoke.rs`

**Interfaces:**
- **Produces** (`halo_vnc_testserver`, test-only):
  - `TestVncConfig { apple_version, security, ard_user, ard_password, vnc_password, ard_key_len, width, height, extended_desktop_size, name }`, `Default`: types 30 and 2, `halo`/`halo-test`, `halotest`, a 128-byte DH prime, 320×200, ExtendedDesktopSize on.
  - `TestVncServer::start(config).await`, `start_on(addr, config).await`, `port()`, `log() -> VncLog`, `frame() -> (w, h, bgrx)`, `fill(x, y, w, h, bgr)`, `send_clipboard(text)`, `set_accepting(bool)`, `drop_connections()`.
  - `VncLog { connections, chosen_security, signed_in, pixel_format, encodings, keys: Vec<(bool, u32)>, pointer: Vec<(u8, u16, u16)>, cut_text, size_requests, updates_sent }`.
  - `pattern(w, h)`: pixel (x, y) is B = x, G = y, R = x ^ y (low bytes).
  - The first update carries a 2×2 cursor (hotspot 1, 1) and an ExtendedDesktopSize rect when the client asked for them; a SetDesktopSize is answered with reason 1 and status 0 (or 1 when unsupported).
- **Produces:** the `test-vncd` binary: `test-vncd [--port N] [--apple]`, 1024×768, 127.0.0.1:5900 by default.

The smoke tests drive the server with hand-written client bytes, so it's checked independently of Halo's client (Task 7).

- [ ] **Step 1: The workspace.** Apply to `Cargo.toml`:

```diff
diff --git a/Cargo.toml b/Cargo.toml
index 37d4bf9..019ec8f 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -8,6 +8,7 @@ members = [
     "crates/proto-ssh",
     "crates/proto-vnc",
     "crates/ssh-testserver",
+    "crates/vnc-testserver",
     "crates/session",
     "crates/ffi",
 ]
@@ -26,6 +27,7 @@ halo-framebuffer = { path = "crates/framebuffer" }
 halo-proto-ssh = { path = "crates/proto-ssh" }
 halo-proto-vnc = { path = "crates/proto-vnc" }
 halo-ssh-testserver = { path = "crates/ssh-testserver" }
+halo-vnc-testserver = { path = "crates/vnc-testserver" }
 halo-session = { path = "crates/session" }
 uniffi = { version = "0.32", features = ["cli"] }
 serde = { version = "1", features = ["derive"] }
```

- [ ] **Step 2: The crate.** Create `crates/vnc-testserver/Cargo.toml`:

```toml
[package]
name = "halo-vnc-testserver"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish.workspace = true
description = "In-process RFB (VNC/Screen Sharing) server for Halo's tests, and the test-vncd binary for UI tests. Never shipped."

[dependencies]
halo-proto-vnc.workspace = true
tokio.workspace = true
num-bigint.workspace = true
rand.workspace = true

[[bin]]
name = "test-vncd"
path = "src/bin/test-vncd.rs"
```

Create `crates/vnc-testserver/src/lib.rs`:

```rust
//! A scriptable RFB server for tests. TEST-ONLY: fixed passwords, a generated
//! test pattern, and nothing from the real screen.
#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use halo_proto_vnc::auth::{ard_server_open, vnc_response, ArdChallenge};
use halo_proto_vnc::decode::ZrleEncoder;
use halo_proto_vnc::messages::{self as m, PixelFormat};
use num_bigint::{BigUint, RandBigInt};
use rand::RngCore;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

#[derive(Debug, Clone)]
pub struct TestVncConfig {
    /// Announce Apple's `RFB 003.889` instead of `RFB 003.008`.
    pub apple_version: bool,
    /// Offered security types, in order.
    pub security: Vec<u8>,
    pub ard_user: String,
    pub ard_password: String,
    pub vnc_password: String,
    /// Bytes in the type-30 prime (macOS uses 512; tests use less for speed).
    pub ard_key_len: usize,
    pub width: u16,
    pub height: u16,
    pub extended_desktop_size: bool,
    pub name: String,
}

impl Default for TestVncConfig {
    fn default() -> Self {
        Self {
            apple_version: false,
            security: vec![m::SEC_ARD, m::SEC_VNC],
            ard_user: "halo".into(),
            ard_password: "halo-test".into(),
            vnc_password: "halotest".into(),
            ard_key_len: 128,
            width: 320,
            height: 200,
            extended_desktop_size: true,
            name: "Halo test".into(),
        }
    }
}

/// What clients sent, for assertions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VncLog {
    pub connections: u32,
    pub chosen_security: Vec<u8>,
    pub signed_in: u32,
    pub pixel_format: Option<PixelFormat>,
    pub encodings: Vec<i32>,
    pub keys: Vec<(bool, u32)>,
    pub pointer: Vec<(u8, u16, u16)>,
    pub cut_text: Vec<String>,
    pub size_requests: Vec<(u16, u16)>,
    pub updates_sent: u32,
}

/// The test pattern: B = x, G = y, R = x ^ y (low bytes), as BGRX.
pub fn pattern(w: u16, h: u16) -> Vec<u8> {
    let mut px = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
    for y in 0..h {
        for x in 0..w {
            px.extend_from_slice(&[x as u8, y as u8, (x ^ y) as u8, 0]);
        }
    }
    px
}

struct Frame {
    w: u16,
    h: u16,
    pixels: Vec<u8>,
}

enum Push {
    Request(bool),
    Changed,
    Clipboard(String),
    /// ExtendedDesktopSize reply to a SetDesktopSize: reason 1, `status`.
    Resized(u32),
}

struct State {
    config: TestVncConfig,
    frame: Mutex<Frame>,
    accepting: AtomicBool,
    sessions: Mutex<Vec<(AbortHandle, mpsc::UnboundedSender<Push>)>>,
    log: Mutex<VncLog>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl State {
    fn notify_all(&self, make: impl Fn() -> Push) {
        lock(&self.sessions).retain(|(_, tx)| tx.send(make()).is_ok());
    }
}

pub struct TestVncServer {
    port: u16,
    state: Arc<State>,
    accept_loop: AbortHandle,
}

impl Drop for TestVncServer {
    fn drop(&mut self) {
        self.accept_loop.abort();
        self.drop_connections();
    }
}

impl TestVncServer {
    pub async fn start(config: TestVncConfig) -> TestVncServer {
        Self::start_on("127.0.0.1:0", config)
            .await
            .expect("bind a local port")
    }

    pub async fn start_on(addr: &str, config: TestVncConfig) -> std::io::Result<TestVncServer> {
        let listener = TcpListener::bind(addr).await?;
        let port = listener.local_addr()?.port();
        let frame = Frame {
            w: config.width,
            h: config.height,
            pixels: pattern(config.width, config.height),
        };
        let state = Arc::new(State {
            config,
            frame: Mutex::new(frame),
            accepting: AtomicBool::new(true),
            sessions: Mutex::new(Vec::new()),
            log: Mutex::new(VncLog::default()),
        });
        let accept_state = state.clone();
        let accept_loop = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                if !accept_state.accepting.load(Ordering::SeqCst) {
                    drop(stream);
                    continue;
                }
                lock(&accept_state.log).connections += 1;
                // A pipe the server can cut, so tests can simulate a lost network.
                let (ours, theirs) = tokio::io::duplex(256 * 1024);
                let pipe = tokio::spawn(async move {
                    let (mut tcp, mut ours) = (stream, ours);
                    let _ = tokio::io::copy_bidirectional(&mut tcp, &mut ours).await;
                });
                let (tx, rx) = mpsc::unbounded_channel();
                lock(&accept_state.sessions).push((pipe.abort_handle(), tx.clone()));
                tokio::spawn(serve(accept_state.clone(), theirs, tx, rx));
            }
        })
        .abort_handle();
        Ok(TestVncServer {
            port,
            state,
            accept_loop,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn log(&self) -> VncLog {
        lock(&self.state.log).clone()
    }

    /// The current frame as BGRX (alpha bytes are 0).
    pub fn frame(&self) -> (u16, u16, Vec<u8>) {
        let f = lock(&self.state.frame);
        (f.w, f.h, f.pixels.clone())
    }

    /// Paints a rectangle and tells every client the screen changed.
    pub fn fill(&self, x: u16, y: u16, w: u16, h: u16, bgr: [u8; 3]) {
        {
            let mut f = lock(&self.state.frame);
            let fw = usize::from(f.w);
            for row in y..(y + h).min(f.h) {
                for col in x..(x + w).min(f.w) {
                    let i = (usize::from(row) * fw + usize::from(col)) * 4;
                    f.pixels[i..i + 3].copy_from_slice(&bgr);
                }
            }
        }
        self.state.notify_all(|| Push::Changed);
    }

    pub fn send_clipboard(&self, text: &str) {
        let text = text.to_owned();
        self.state.notify_all(|| Push::Clipboard(text.clone()));
    }

    pub fn set_accepting(&self, accepting: bool) {
        self.state.accepting.store(accepting, Ordering::SeqCst);
    }

    /// Cuts every live connection: clients see their TCP stream end.
    pub fn drop_connections(&self) {
        for (pipe, _) in lock(&self.state.sessions).drain(..) {
            pipe.abort();
        }
    }
}

async fn serve(
    state: Arc<State>,
    stream: DuplexStream,
    tx: mpsc::UnboundedSender<Push>,
    rx: mpsc::UnboundedReceiver<Push>,
) {
    let (mut rd, mut wr) = tokio::io::split(stream);
    if handshake(&state, &mut rd, &mut wr).await.is_err() {
        return;
    }
    let encodings = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(writer(state.clone(), wr, rx, encodings.clone()));
    let _ = reader(&state, &mut rd, &tx, &encodings).await;
}

async fn handshake(
    state: &State,
    rd: &mut ReadHalf<DuplexStream>,
    wr: &mut WriteHalf<DuplexStream>,
) -> std::io::Result<()> {
    let config = &state.config;
    let version: &[u8] = if config.apple_version {
        b"RFB 003.889\n"
    } else {
        b"RFB 003.008\n"
    };
    wr.write_all(version).await?;
    let mut client_version = [0u8; 12];
    rd.read_exact(&mut client_version).await?;
    if &client_version != b"RFB 003.008\n" {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut offer = vec![config.security.len() as u8];
    offer.extend_from_slice(&config.security);
    wr.write_all(&offer).await?;
    let chosen = rd.read_u8().await?;
    lock(&state.log).chosen_security.push(chosen);
    let ok = match chosen {
        m::SEC_NONE if config.security.contains(&m::SEC_NONE) => true,
        m::SEC_VNC if config.security.contains(&m::SEC_VNC) => {
            let mut challenge = [0u8; 16];
            rand::rngs::OsRng.fill_bytes(&mut challenge);
            wr.write_all(&challenge).await?;
            let mut reply = [0u8; 16];
            rd.read_exact(&mut reply).await?;
            reply == vnc_response(&challenge, &config.vnc_password)
        }
        m::SEC_ARD if config.security.contains(&m::SEC_ARD) => {
            let len = config.ard_key_len;
            let prime = vec![0xffu8; len];
            let p = BigUint::from_bytes_be(&prime);
            let b = rand::rngs::OsRng.gen_biguint_below(&p);
            let server_pub = BigUint::from(2u8).modpow(&b, &p).to_bytes_be();
            let mut padded = vec![0u8; len - server_pub.len()];
            padded.extend_from_slice(&server_pub);
            let mut msg = 2u16.to_be_bytes().to_vec();
            msg.extend_from_slice(&(len as u16).to_be_bytes());
            msg.extend_from_slice(&prime);
            msg.extend_from_slice(&padded);
            wr.write_all(&msg).await?;
            let mut reply = vec![0u8; 128 + len];
            rd.read_exact(&mut reply).await?;
            let ch = ArdChallenge {
                generator: 2,
                key_len: len,
                prime,
                server_pub: padded,
            };
            ard_server_open(&ch, &b, &reply)
                .is_ok_and(|(u, p)| u == config.ard_user && p == config.ard_password)
        }
        _ => return Err(std::io::ErrorKind::InvalidData.into()),
    };
    if !ok {
        let reason = b"Authentication failed";
        let mut msg = 1u32.to_be_bytes().to_vec();
        msg.extend_from_slice(&(reason.len() as u32).to_be_bytes());
        msg.extend_from_slice(reason);
        wr.write_all(&msg).await?;
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    wr.write_all(&0u32.to_be_bytes()).await?;
    lock(&state.log).signed_in += 1;
    let _shared = rd.read_u8().await?;
    let (w, h) = {
        let f = lock(&state.frame);
        (f.w, f.h)
    };
    wr.write_all(&m::server_init(w, h, &PixelFormat::BGRX, &config.name))
        .await?;
    Ok(())
}

async fn reader(
    state: &State,
    rd: &mut ReadHalf<DuplexStream>,
    tx: &mpsc::UnboundedSender<Push>,
    encodings: &Mutex<Vec<i32>>,
) -> std::io::Result<()> {
    loop {
        match rd.read_u8().await? {
            m::C_SET_PIXEL_FORMAT => {
                let mut b = [0u8; 19];
                rd.read_exact(&mut b).await?;
                let pf: [u8; 16] = b[3..].try_into().expect("16 bytes");
                lock(&state.log).pixel_format = Some(PixelFormat::from_bytes(&pf));
            }
            m::C_SET_ENCODINGS => {
                rd.read_u8().await?;
                let n = rd.read_u16().await?;
                let mut list = Vec::new();
                for _ in 0..n {
                    list.push(rd.read_i32().await?);
                }
                lock(&state.log).encodings = list.clone();
                *lock(encodings) = list;
            }
            m::C_UPDATE_REQUEST => {
                let incremental = rd.read_u8().await? != 0;
                let mut b = [0u8; 8];
                rd.read_exact(&mut b).await?;
                let _ = tx.send(Push::Request(incremental));
            }
            m::C_KEY => {
                let down = rd.read_u8().await? != 0;
                rd.read_u16().await?;
                let sym = rd.read_u32().await?;
                lock(&state.log).keys.push((down, sym));
            }
            m::C_POINTER => {
                let mask = rd.read_u8().await?;
                let (x, y) = (rd.read_u16().await?, rd.read_u16().await?);
                lock(&state.log).pointer.push((mask, x, y));
            }
            m::C_CUT_TEXT => {
                let mut pad = [0u8; 3];
                rd.read_exact(&mut pad).await?;
                let len = rd.read_u32().await? as usize;
                let mut text = vec![0u8; len];
                rd.read_exact(&mut text).await?;
                lock(&state.log).cut_text.push(m::from_latin1(&text));
            }
            m::C_SET_DESKTOP_SIZE => {
                rd.read_u8().await?;
                let (w, h) = (rd.read_u16().await?, rd.read_u16().await?);
                let screens = rd.read_u8().await?;
                rd.read_u8().await?;
                let mut s = vec![0u8; usize::from(screens) * 16];
                rd.read_exact(&mut s).await?;
                lock(&state.log).size_requests.push((w, h));
                let ok = state.config.extended_desktop_size
                    && (1..=8192).contains(&w)
                    && (1..=8192).contains(&h);
                if ok {
                    let mut f = lock(&state.frame);
                    *f = Frame {
                        w,
                        h,
                        pixels: pattern(w, h),
                    };
                }
                let _ = tx.send(Push::Resized(if ok { 0 } else { 1 }));
            }
            _ => return Err(std::io::ErrorKind::InvalidData.into()),
        }
    }
}

async fn writer(
    state: Arc<State>,
    mut wr: WriteHalf<DuplexStream>,
    mut rx: mpsc::UnboundedReceiver<Push>,
    encodings: Arc<Mutex<Vec<i32>>>,
) -> std::io::Result<()> {
    let mut zrle = ZrleEncoder::default();
    let mut pending: Option<bool> = None;
    let mut dirty = false;
    let mut first = true;
    let mut ext_status: Option<u32> = None;
    while let Some(push) = rx.recv().await {
        match push {
            Push::Request(incremental) => pending = Some(incremental),
            Push::Changed => dirty = true,
            Push::Resized(status) => ext_status = Some(status),
            Push::Clipboard(text) => {
                wr.write_all(&m::server_cut_text(&text)).await?;
                continue;
            }
        }
        let Some(incremental) = pending else { continue };
        if incremental && !dirty && !first && ext_status.is_none() {
            continue;
        }
        let encs = lock(&encodings).clone();
        let (w, h, pixels) = {
            let f = lock(&state.frame);
            (f.w, f.h, f.pixels.clone())
        };
        let mut rects: Vec<Vec<u8>> = Vec::new();
        if first && encs.contains(&m::ENC_CURSOR) {
            // A 2×2 cursor, hotspot (1, 1): white pixels, top-left one hidden.
            let mut r = m::rect_header(1, 1, 2, 2, m::ENC_CURSOR);
            r.extend_from_slice(&[255; 16]);
            r.extend_from_slice(&[0b0100_0000, 0b1100_0000]);
            rects.push(r);
        }
        let ext =
            state.config.extended_desktop_size && encs.contains(&m::ENC_EXTENDED_DESKTOP_SIZE);
        if ext && (first || ext_status.is_some()) {
            let (reason, status) = match ext_status {
                Some(s) => (1, s),
                None => (0, 0),
            };
            let mut r = m::rect_header(reason, status as u16, w, h, m::ENC_EXTENDED_DESKTOP_SIZE);
            r.extend_from_slice(&[1, 0, 0, 0]);
            r.extend_from_slice(&m::screen(1, 0, 0, w, h, 0));
            rects.push(r);
        }
        if encs.contains(&m::ENC_ZRLE) {
            let mut r = m::rect_header(0, 0, w, h, m::ENC_ZRLE);
            r.extend_from_slice(&zrle.encode(usize::from(w), usize::from(h), &pixels));
            rects.push(r);
        } else {
            let mut r = m::rect_header(0, 0, w, h, m::ENC_RAW);
            r.extend_from_slice(&pixels);
            rects.push(r);
        }
        let mut msg = m::update_header(rects.len() as u16);
        for r in rects {
            msg.extend_from_slice(&r);
        }
        wr.write_all(&msg).await?;
        lock(&state.log).updates_sent += 1;
        pending = None;
        dirty = false;
        first = false;
        ext_status = None;
    }
    Ok(())
}
```

Create `crates/vnc-testserver/src/bin/test-vncd.rs`:

```rust
//! TEST-ONLY VNC / Screen Sharing server for Halo's UI tests:
//! `test-vncd [--port N] [--apple]` (default 5900). Listens on 127.0.0.1 only.
//! Screen Sharing sign-in: user `halo`, password `halo-test`; VNC password `halotest`.
//! Shows a generated test pattern; logs nothing from any real screen.

use halo_vnc_testserver::{TestVncConfig, TestVncServer};

#[tokio::main]
async fn main() {
    let mut port: u16 = 5900;
    let mut config = TestVncConfig {
        width: 1024,
        height: 768,
        ..TestVncConfig::default()
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                port = args
                    .next()
                    .and_then(|p| p.parse().ok())
                    .expect("--port needs a number");
            }
            "--apple" => config.apple_version = true,
            other => panic!("unknown argument {other}"),
        }
    }
    let server = TestVncServer::start_on(&format!("127.0.0.1:{port}"), config)
        .await
        .expect("bind the test port");
    println!("test-vncd listening on 127.0.0.1:{}", server.port());
    std::future::pending::<()>().await;
}
```

Create `crates/vnc-testserver/tests/smoke.rs`:

```rust
//! Drives the test server with hand-written client bytes, so the server is
//! checked independently of Halo's own client.

use halo_proto_vnc::auth::{ard_response, vnc_response, ArdChallenge};
use halo_proto_vnc::decode::ZrleDecoder;
use halo_proto_vnc::messages as m;
use halo_vnc_testserver::{pattern, TestVncConfig, TestVncServer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

async fn greet(server: &TestVncServer) -> (TcpStream, Vec<u8>) {
    let mut s = TcpStream::connect(("127.0.0.1", server.port()))
        .await
        .unwrap();
    let mut version = [0u8; 12];
    s.read_exact(&mut version).await.unwrap();
    s.write_all(b"RFB 003.008\n").await.unwrap();
    let n = s.read_u8().await.unwrap();
    let mut types = vec![0u8; usize::from(n)];
    s.read_exact(&mut types).await.unwrap();
    (s, types)
}

async fn sign_in_vnc(s: &mut TcpStream, password: &str) -> u32 {
    s.write_all(&[m::SEC_VNC]).await.unwrap();
    let mut challenge = [0u8; 16];
    s.read_exact(&mut challenge).await.unwrap();
    s.write_all(&vnc_response(&challenge, password))
        .await
        .unwrap();
    s.read_u32().await.unwrap()
}

/// ClientInit, then reads ServerInit and returns the size.
async fn init(s: &mut TcpStream) -> (u16, u16) {
    s.write_all(&[1]).await.unwrap();
    let (w, h) = (s.read_u16().await.unwrap(), s.read_u16().await.unwrap());
    let mut pf = [0u8; 16];
    s.read_exact(&mut pf).await.unwrap();
    let len = s.read_u32().await.unwrap();
    let mut name = vec![0u8; len as usize];
    s.read_exact(&mut name).await.unwrap();
    (w, h)
}

/// Reads one rectangle header: (x, y, w, h, encoding).
async fn rect(s: &mut TcpStream) -> (u16, u16, u16, u16, i32) {
    let mut v = [0u16; 4];
    for x in &mut v {
        *x = s.read_u16().await.unwrap();
    }
    (v[0], v[1], v[2], v[3], s.read_i32().await.unwrap())
}

#[tokio::test]
async fn vnc_password_sign_in_and_a_wrong_password() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (mut s, types) = greet(&server).await;
    assert_eq!(types, vec![m::SEC_ARD, m::SEC_VNC]);
    assert_eq!(sign_in_vnc(&mut s, "halotest").await, 0);
    assert_eq!(init(&mut s).await, (320, 200));

    let (mut s, _) = greet(&server).await;
    assert_eq!(sign_in_vnc(&mut s, "wrong").await, 1);
    let len = s.read_u32().await.unwrap();
    let mut reason = vec![0u8; len as usize];
    s.read_exact(&mut reason).await.unwrap();
    assert_eq!(reason, b"Authentication failed");
    let log = server.log();
    assert_eq!(log.connections, 2);
    assert_eq!(log.signed_in, 1);
}

#[tokio::test]
async fn apple_version_and_ard_sign_in() {
    let server = TestVncServer::start(TestVncConfig {
        apple_version: true,
        ..TestVncConfig::default()
    })
    .await;
    let mut s = TcpStream::connect(("127.0.0.1", server.port()))
        .await
        .unwrap();
    let mut version = [0u8; 12];
    s.read_exact(&mut version).await.unwrap();
    assert_eq!(&version, b"RFB 003.889\n");
    s.write_all(b"RFB 003.008\n").await.unwrap();
    let n = s.read_u8().await.unwrap();
    let mut types = vec![0u8; usize::from(n)];
    s.read_exact(&mut types).await.unwrap();
    s.write_all(&[m::SEC_ARD]).await.unwrap();
    let generator = s.read_u16().await.unwrap();
    let key_len = usize::from(s.read_u16().await.unwrap());
    let mut prime = vec![0u8; key_len];
    let mut server_pub = vec![0u8; key_len];
    s.read_exact(&mut prime).await.unwrap();
    s.read_exact(&mut server_pub).await.unwrap();
    let ch = ArdChallenge {
        generator,
        key_len,
        prime,
        server_pub,
    };
    let reply = ard_response(&ch, "halo", "halo-test").unwrap();
    s.write_all(&reply).await.unwrap();
    assert_eq!(s.read_u32().await.unwrap(), 0);
    assert_eq!(init(&mut s).await, (320, 200));
    assert_eq!(server.log().chosen_security, vec![m::SEC_ARD]);
}

#[tokio::test]
async fn the_first_update_has_the_cursor_the_screen_layout_and_the_pattern() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (mut s, _) = greet(&server).await;
    sign_in_vnc(&mut s, "halotest").await;
    let (w, h) = init(&mut s).await;
    s.write_all(&m::set_encodings(&m::CLIENT_ENCODINGS))
        .await
        .unwrap();
    s.write_all(&m::update_request(false, 0, 0, w, h))
        .await
        .unwrap();

    assert_eq!(s.read_u8().await.unwrap(), m::S_UPDATE);
    s.read_u8().await.unwrap();
    assert_eq!(s.read_u16().await.unwrap(), 3);
    assert_eq!(rect(&mut s).await, (1, 1, 2, 2, m::ENC_CURSOR));
    let mut cursor = [0u8; 16 + 2];
    s.read_exact(&mut cursor).await.unwrap();
    assert_eq!(
        rect(&mut s).await,
        (0, 0, w, h, m::ENC_EXTENDED_DESKTOP_SIZE)
    );
    let mut layout = [0u8; 4 + 16];
    s.read_exact(&mut layout).await.unwrap();
    assert_eq!(layout[0], 1, "one screen");
    assert_eq!(rect(&mut s).await, (0, 0, w, h, m::ENC_ZRLE));
    let len = s.read_u32().await.unwrap();
    let mut body = vec![0u8; len as usize];
    s.read_exact(&mut body).await.unwrap();
    let pixels = ZrleDecoder::default()
        .decode(usize::from(w), usize::from(h), &body)
        .unwrap();
    let expected = pattern(w, h);
    for (got, want) in pixels.chunks(4).zip(expected.chunks(4)) {
        assert_eq!(got[..3], want[..3]);
    }
}

#[tokio::test]
async fn input_clipboard_and_resize_reach_the_log() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (mut s, _) = greet(&server).await;
    sign_in_vnc(&mut s, "halotest").await;
    init(&mut s).await;
    s.write_all(&m::set_encodings(&[
        m::ENC_RAW,
        m::ENC_EXTENDED_DESKTOP_SIZE,
    ]))
    .await
    .unwrap();
    s.write_all(&m::key_event(true, 0x61)).await.unwrap();
    s.write_all(&m::pointer_event(1, 10, 20)).await.unwrap();
    s.write_all(&m::client_cut_text("café")).await.unwrap();
    s.write_all(&m::set_desktop_size(64, 48, 1, 0))
        .await
        .unwrap();
    s.write_all(&m::update_request(true, 0, 0, 64, 48))
        .await
        .unwrap();

    assert_eq!(s.read_u8().await.unwrap(), m::S_UPDATE);
    s.read_u8().await.unwrap();
    assert_eq!(s.read_u16().await.unwrap(), 2);
    assert_eq!(
        rect(&mut s).await,
        (1, 0, 64, 48, m::ENC_EXTENDED_DESKTOP_SIZE),
        "reason 1 (this client asked), status 0"
    );
    let mut layout = [0u8; 4 + 16];
    s.read_exact(&mut layout).await.unwrap();
    assert_eq!(rect(&mut s).await, (0, 0, 64, 48, m::ENC_RAW));
    let mut raw = vec![0u8; 64 * 48 * 4];
    s.read_exact(&mut raw).await.unwrap();
    assert_eq!(raw, pattern(64, 48));

    server.send_clipboard("from the server");
    assert_eq!(s.read_u8().await.unwrap(), m::S_CUT_TEXT);
    let mut pad = [0u8; 3];
    s.read_exact(&mut pad).await.unwrap();
    let len = s.read_u32().await.unwrap();
    let mut text = vec![0u8; len as usize];
    s.read_exact(&mut text).await.unwrap();
    assert_eq!(text, b"from the server");

    let log = server.log();
    assert_eq!(log.keys, vec![(true, 0x61)]);
    assert_eq!(log.pointer, vec![(1, 10, 20)]);
    assert_eq!(log.cut_text, vec!["café".to_owned()]);
    assert_eq!(log.size_requests, vec![(64, 48)]);
    assert_eq!(server.frame().0, 64);
}

#[tokio::test]
async fn dropped_connections_end_the_stream() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (mut s, _) = greet(&server).await;
    sign_in_vnc(&mut s, "halotest").await;
    init(&mut s).await;
    server.drop_connections();
    let mut buf = [0u8; 1];
    assert_eq!(s.read(&mut buf).await.unwrap(), 0);

    server.set_accepting(false);
    let mut s = TcpStream::connect(("127.0.0.1", server.port()))
        .await
        .unwrap();
    assert_eq!(s.read(&mut buf).await.unwrap_or(0), 0);
}
```

- [ ] **Step 3: Run the tests and the binary, then the gate.**

Run: `cargo test -p halo-vnc-testserver`
Expected: 5 smoke tests pass.

Run: `cargo run -q -p halo-vnc-testserver --bin test-vncd -- --port 5977`, and in a second shell `nc -z 127.0.0.1 5977 && echo listening`. Stop it with Ctrl-C.
Expected: it prints `test-vncd listening on 127.0.0.1:5977`, and `nc` prints `listening`.

Then the full gate: 282 tests pass.

- [ ] **Step 4: Commit.**
```bash
git add Cargo.toml Cargo.lock crates/vnc-testserver
git commit -m "test(vnc): in-process RFB test server and test-vncd"
```

---

### Task 7: The `proto-vnc` client

**Files:**
- Modify: `crates/proto-vnc/Cargo.toml`, `crates/proto-vnc/src/lib.rs`, `crates/vnc-testserver/src/lib.rs`
- Create: `crates/proto-vnc/src/error.rs`, `crates/proto-vnc/src/client.rs`, `crates/proto-vnc/tests/client.rs`

**Interfaces:**
- **Consumes:** Tasks 2–6.
- **Produces** (`halo_proto_vnc`):
  - `VncError { Dns, Refused, Timeout, Unreachable, Lost, AuthFailed(String), Unsupported(String), Protocol(String) }`, with `From<io::Error>` and `From<DecodeError>`.
  - `ConnectParams::new(host, port)` (15 s `timeout` for lookup and connect, and for each sign-in step).
  - `connect(&params) -> Handshake`: TCP (no-delay, keepalive 30 s / 10 s × 3), version (any 3.x with minor ≥ 8 gets `RFB 003.008`), and the offered security types.
  - `Handshake::offered()`, `auth_none()`, `auth_vnc(password)`, `auth_ard(user, password) -> Authed`. Each reads SecurityResult (with the reason on failure, as `AuthFailed`), sends ClientInit (shared) and reads ServerInit. A type the server didn't offer is `Unsupported("security type")`.
  - `Authed { width, height, name }` and `Authed::start(fb: Arc<Framebuffer>) -> (VncReader, VncWriter)`: resizes `fb` to the server's size if needed, sends SetPixelFormat (BGRX), SetEncodings and a full update request, then starts the reader and writer tasks. Exactly one update request is outstanding: the reader asks again after each update (a full one after a resize).
  - `VncReader::next() -> VncEvent` (cancel-safe), with `VncEvent { Resized { width, height }, Cursor { width, height, hotspot_x, hotspot_y, rgba }, Bell, ClipboardText(String), Lost(VncError) }`.
  - `VncWriter`: `key(down, keysym)`, `pointer(mask, x, y)`, `cut_text(text)`, `set_desktop_size(w, h) -> bool` (false, and the size kept and sent later, until the server has shown ExtendedDesktopSize support), `close()`. Dropping it closes the connection.
  - `MAX_BODY` (64 MiB): larger cut text or ZRLE rectangles are a protocol error. Rectangles outside the desktop are too.
- **Produces** (test server): `TestVncServer::copy(src_x, src_y, x, y, w, h)`, sent as CopyRect.

`proto-vnc` takes `halo-vnc-testserver` as a dev-dependency. Cargo allows this cycle for integration tests, which link the same `halo_proto_vnc` the server does.

- [ ] **Step 1: Dependencies.** Apply:

```diff
diff --git a/crates/proto-vnc/Cargo.toml b/crates/proto-vnc/Cargo.toml
index 087bdca..7cbd90e 100644
--- a/crates/proto-vnc/Cargo.toml
+++ b/crates/proto-vnc/Cargo.toml
@@ -16,3 +16,7 @@ des.workspace = true
 flate2.workspace = true
 rand.workspace = true
 zeroize.workspace = true
+socket2.workspace = true
+
+[dev-dependencies]
+halo-vnc-testserver.workspace = true
```

```diff
diff --git a/crates/proto-vnc/src/lib.rs b/crates/proto-vnc/src/lib.rs
index d449867..51d61e3 100644
--- a/crates/proto-vnc/src/lib.rs
+++ b/crates/proto-vnc/src/lib.rs
@@ -2,6 +2,11 @@
 #![forbid(unsafe_code)]
 
 pub mod auth;
+pub mod client;
 pub mod decode;
+mod error;
 pub mod input;
 pub mod messages;
+
+pub use client::{connect, Authed, ConnectParams, Handshake, VncEvent, VncReader, VncWriter};
+pub use error::VncError;
```

- [ ] **Step 2: CopyRect in the test server.** Apply to `crates/vnc-testserver/src/lib.rs`:

```diff
diff --git a/crates/vnc-testserver/src/lib.rs b/crates/vnc-testserver/src/lib.rs
index 3673ad2..d81d00a 100644
--- a/crates/vnc-testserver/src/lib.rs
+++ b/crates/vnc-testserver/src/lib.rs
@@ -87,6 +87,8 @@ enum Push {
     Clipboard(String),
     /// ExtendedDesktopSize reply to a SetDesktopSize: reason 1, `status`.
     Resized(u32),
+    /// A CopyRect: source x, y and the destination rectangle.
+    Copied([u16; 6]),
 }
 
 struct State {
@@ -198,6 +200,23 @@ impl TestVncServer {
         self.state.notify_all(|| Push::Changed);
     }
 
+    /// Copies a rectangle within the frame and sends it as CopyRect.
+    pub fn copy(&self, src_x: u16, src_y: u16, x: u16, y: u16, w: u16, h: u16) {
+        {
+            let mut f = lock(&self.state.frame);
+            let fw = usize::from(f.w);
+            let src = f.pixels.clone();
+            for row in 0..usize::from(h) {
+                let s = ((usize::from(src_y) + row) * fw + usize::from(src_x)) * 4;
+                let d = ((usize::from(y) + row) * fw + usize::from(x)) * 4;
+                let n = usize::from(w) * 4;
+                f.pixels[d..d + n].copy_from_slice(&src[s..s + n]);
+            }
+        }
+        self.state
+            .notify_all(|| Push::Copied([src_x, src_y, x, y, w, h]));
+    }
+
     pub fn send_clipboard(&self, text: &str) {
         let text = text.to_owned();
         self.state.notify_all(|| Push::Clipboard(text.clone()));
@@ -394,18 +413,21 @@ async fn writer(
     let mut dirty = false;
     let mut first = true;
     let mut ext_status: Option<u32> = None;
+    let mut copies: Vec<[u16; 6]> = Vec::new();
     while let Some(push) = rx.recv().await {
         match push {
             Push::Request(incremental) => pending = Some(incremental),
             Push::Changed => dirty = true,
             Push::Resized(status) => ext_status = Some(status),
+            Push::Copied(c) => copies.push(c),
             Push::Clipboard(text) => {
                 wr.write_all(&m::server_cut_text(&text)).await?;
                 continue;
             }
         }
         let Some(incremental) = pending else { continue };
-        if incremental && !dirty && !first && ext_status.is_none() {
+        let only_copies = incremental && !dirty && !first && ext_status.is_none();
+        if only_copies && copies.is_empty() {
             continue;
         }
         let encs = lock(&encodings).clone();
@@ -433,7 +455,14 @@ async fn writer(
             r.extend_from_slice(&m::screen(1, 0, 0, w, h, 0));
             rects.push(r);
         }
-        if encs.contains(&m::ENC_ZRLE) {
+        if only_copies {
+            for [sx, sy, x, y, w, h] in copies.drain(..) {
+                let mut r = m::rect_header(x, y, w, h, m::ENC_COPYRECT);
+                r.extend_from_slice(&sx.to_be_bytes());
+                r.extend_from_slice(&sy.to_be_bytes());
+                rects.push(r);
+            }
+        } else if encs.contains(&m::ENC_ZRLE) {
             let mut r = m::rect_header(0, 0, w, h, m::ENC_ZRLE);
             r.extend_from_slice(&zrle.encode(usize::from(w), usize::from(h), &pixels));
             rects.push(r);
@@ -450,6 +479,7 @@ async fn writer(
         lock(&state.log).updates_sent += 1;
         pending = None;
         dirty = false;
+        copies.clear();
         first = false;
         ext_status = None;
     }
```

- [ ] **Step 3: Write the failing tests.** Create `crates/proto-vnc/tests/client.rs`:

```rust
//! The client against the in-process test server.

use std::sync::Arc;
use std::time::Duration;

use halo_framebuffer::Framebuffer;
use halo_proto_vnc::messages::{self as m, PixelFormat};
use halo_proto_vnc::{connect, ConnectParams, VncError, VncEvent, VncReader, VncWriter};
use halo_vnc_testserver::{TestVncConfig, TestVncServer};

fn params(server: &TestVncServer) -> ConnectParams {
    ConnectParams::new("127.0.0.1", server.port())
}

async fn open(server: &TestVncServer, fb: &Arc<Framebuffer>) -> (VncReader, VncWriter) {
    let hs = connect(&params(server)).await.unwrap();
    let authed = hs.auth_vnc("halotest").await.unwrap();
    authed.start(fb.clone())
}

/// True when the framebuffer shows the server's current frame.
fn shows(fb: &Framebuffer, server: &TestVncServer) -> bool {
    let (w, h, want) = server.frame();
    if fb.size() != (u32::from(w), u32::from(h)) {
        return false;
    }
    fb.write(|p| {
        (0..u32::from(h)).all(|y| {
            (0..u32::from(w)).all(|x| {
                let i = (y as usize * usize::from(w) + x as usize) * 4;
                p.pixel(x, y)[..3] == want[i..i + 3]
            })
        })
    })
}

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..500 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn next_matching(reader: &mut VncReader, f: impl Fn(&VncEvent) -> bool) -> VncEvent {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let e = reader.next().await;
            if f(&e) {
                return e;
            }
        }
    })
    .await
    .expect("event in time")
}

#[tokio::test]
async fn vnc_sign_in_draws_the_first_frame_and_sets_the_cursor() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let hs = connect(&params(&server)).await.unwrap();
    assert_eq!(hs.offered(), &[m::SEC_ARD, m::SEC_VNC]);
    let authed = hs.auth_vnc("halotest").await.unwrap();
    assert_eq!((authed.width, authed.height), (320, 200));
    assert_eq!(authed.name, "Halo test");
    let (mut reader, _writer) = authed.start(fb.clone());
    assert_eq!(fb.size(), (320, 200), "resized to the server's desktop");
    let cursor = next_matching(&mut reader, |e| matches!(e, VncEvent::Cursor { .. })).await;
    let VncEvent::Cursor {
        width,
        hotspot_x,
        rgba,
        ..
    } = cursor
    else {
        unreachable!()
    };
    assert_eq!((width, hotspot_x), (2, 1));
    assert_eq!(&rgba[..4], &[255, 255, 255, 0], "top-left pixel is hidden");
    assert_eq!(&rgba[4..8], &[255, 255, 255, 255]);
    until("the first frame", || shows(&fb, &server)).await;
    let log = server.log();
    assert_eq!(log.pixel_format, Some(PixelFormat::BGRX));
    assert_eq!(log.encodings, m::CLIENT_ENCODINGS.to_vec());
}

#[tokio::test]
async fn screen_sharing_signs_in_with_type_30_after_apples_version() {
    let server = TestVncServer::start(TestVncConfig {
        apple_version: true,
        ard_key_len: 512,
        ..TestVncConfig::default()
    })
    .await;
    let hs = connect(&params(&server)).await.unwrap();
    let authed = hs.auth_ard("halo", "halo-test").await.unwrap();
    assert_eq!(authed.width, 320);
    assert_eq!(server.log().chosen_security, vec![m::SEC_ARD]);
}

#[tokio::test]
async fn wrong_credentials_and_missing_types_are_reported() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let hs = connect(&params(&server)).await.unwrap();
    assert_eq!(
        hs.auth_ard("halo", "nope").await.err(),
        Some(VncError::AuthFailed("Authentication failed".into()))
    );
    let hs = connect(&params(&server)).await.unwrap();
    assert_eq!(
        hs.auth_vnc("nope").await.err(),
        Some(VncError::AuthFailed("Authentication failed".into()))
    );
    let hs = connect(&params(&server)).await.unwrap();
    assert_eq!(
        hs.auth_none().await.err(),
        Some(VncError::Unsupported("security type".into()))
    );

    let open = TestVncServer::start(TestVncConfig {
        security: vec![m::SEC_NONE],
        ..TestVncConfig::default()
    })
    .await;
    let hs = connect(&params(&open)).await.unwrap();
    assert_eq!(hs.offered(), &[m::SEC_NONE]);
    assert!(hs.auth_none().await.is_ok());
}

#[tokio::test]
async fn a_closed_port_is_refused() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let port = server.port();
    drop(server);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        connect(&ConnectParams::new("127.0.0.1", port)).await.err(),
        Some(VncError::Refused)
    );
}

#[tokio::test]
async fn changes_and_copies_reach_the_framebuffer() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (_reader, _writer) = open(&server, &fb).await;
    until("the first frame", || shows(&fb, &server)).await;

    server.fill(10, 10, 50, 30, [1, 2, 3]);
    until("the filled rectangle", || shows(&fb, &server)).await;

    let before = server.log().updates_sent;
    server.copy(0, 0, 100, 100, 40, 40);
    until("the copied rectangle", || shows(&fb, &server)).await;
    assert_eq!(server.log().updates_sent, before + 1);
}

#[tokio::test]
async fn set_desktop_size_resizes_with_a_new_epoch() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, writer) = open(&server, &fb).await;
    until("the first frame", || shows(&fb, &server)).await;
    let epoch = fb.epoch();
    assert!(writer.set_desktop_size(640, 360));
    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::Resized { .. })).await;
    assert_eq!(
        e,
        VncEvent::Resized {
            width: 640,
            height: 360
        }
    );
    assert!(fb.epoch() > epoch);
    until("the resized frame", || shows(&fb, &server)).await;
    assert_eq!(server.log().size_requests, vec![(640, 360)]);
}

#[tokio::test]
async fn a_size_asked_for_before_the_first_update_is_sent_once_supported() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, writer) = open(&server, &fb).await;
    // Nothing has arrived yet, so support isn't known.
    assert!(!writer.set_desktop_size(400, 300));
    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::Resized { .. })).await;
    assert_eq!(
        e,
        VncEvent::Resized {
            width: 400,
            height: 300
        }
    );
    assert_eq!(server.log().size_requests, vec![(400, 300)]);
}

#[tokio::test]
async fn without_extended_desktop_size_no_resize_is_sent() {
    let server = TestVncServer::start(TestVncConfig {
        extended_desktop_size: false,
        ..TestVncConfig::default()
    })
    .await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (_reader, writer) = open(&server, &fb).await;
    until("the first frame", || shows(&fb, &server)).await;
    assert!(!writer.set_desktop_size(640, 360));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(server.log().size_requests.is_empty());
}

#[tokio::test]
async fn input_and_clipboard_go_both_ways() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, writer) = open(&server, &fb).await;
    writer.key(true, 0xffeb);
    writer.key(false, 0xffeb);
    writer.pointer(0b1, 5, 6);
    writer.cut_text("hello");
    until("the input", || server.log().cut_text.len() == 1).await;
    let log = server.log();
    assert_eq!(log.keys, vec![(true, 0xffeb), (false, 0xffeb)]);
    assert_eq!(log.pointer, vec![(1, 5, 6)]);
    assert_eq!(log.cut_text, vec!["hello".to_owned()]);

    server.send_clipboard("from the Mac");
    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::ClipboardText(_))).await;
    assert_eq!(e, VncEvent::ClipboardText("from the Mac".into()));
}

#[tokio::test]
async fn a_dropped_connection_is_lost_and_close_ends_it() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (mut reader, _writer) = open(&server, &fb).await;
    until("the first frame", || shows(&fb, &server)).await;
    server.drop_connections();
    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::Lost(_))).await;
    assert_eq!(e, VncEvent::Lost(VncError::Lost));

    let (mut reader, writer) = open(&server, &fb).await;
    until("the reconnect's frame", || shows(&fb, &server)).await;
    writer.close();
    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::Lost(_))).await;
    assert_eq!(e, VncEvent::Lost(VncError::Lost));
}
```

Run: `cargo test -p halo-proto-vnc --test client`
Expected: FAIL to compile (`connect`, `ConnectParams`, `VncError` and the rest don't exist yet).

- [ ] **Step 4: The client.** Create `crates/proto-vnc/src/error.rs`:

```rust
use std::io;

/// Why a VNC connection failed or ended. Messages contain no secrets or addresses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VncError {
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
    /// The server rejected the sign-in; its reason, if it gave one.
    #[error("sign-in failed: {0}")]
    AuthFailed(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("VNC protocol error: {0}")]
    Protocol(String),
}

impl From<io::Error> for VncError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::ConnectionRefused => VncError::Refused,
            io::ErrorKind::TimedOut => VncError::Timeout,
            io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable => {
                VncError::Unreachable
            }
            _ => VncError::Lost,
        }
    }
}

impl From<crate::decode::DecodeError> for VncError {
    fn from(e: crate::decode::DecodeError) -> Self {
        VncError::Protocol(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_errors_are_classified() {
        let cases = [
            (io::ErrorKind::ConnectionRefused, VncError::Refused),
            (io::ErrorKind::TimedOut, VncError::Timeout),
            (io::ErrorKind::NetworkUnreachable, VncError::Unreachable),
            (io::ErrorKind::HostUnreachable, VncError::Unreachable),
            (io::ErrorKind::UnexpectedEof, VncError::Lost),
            (io::ErrorKind::ConnectionReset, VncError::Lost),
        ];
        for (kind, expected) in cases {
            assert_eq!(VncError::from(io::Error::from(kind)), expected, "{kind:?}");
        }
    }
}
```

Create `crates/proto-vnc/src/client.rs`:

```rust
//! The RFB client: connect, sign in, then a reader task that decodes updates
//! into a [`Framebuffer`] and a writer task that owns the socket's write half,
//! so reading never waits on writing.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_framebuffer::{Framebuffer, Rect};
use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;
use tokio::time::{timeout, timeout_at, Instant};

use crate::auth::{ard_response, vnc_response, ArdChallenge, AuthError};
use crate::decode::{cursor_len, cursor_rgba, raw_len, ZrleDecoder};
use crate::messages as m;
use crate::VncError;

/// Largest message body the client accepts (cut text, a ZRLE rectangle).
pub const MAX_BODY: usize = 64 * 1024 * 1024;
/// Largest key the type-30 sign-in accepts (macOS uses 512 bytes).
const MAX_ARD_KEY: usize = 1024;

#[derive(Debug, Clone)]
pub struct ConnectParams {
    pub host: String,
    pub port: u16,
    /// Covers name lookup, TCP connect, and each sign-in step.
    pub timeout: Duration,
}

impl ConnectParams {
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);

    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            timeout: Self::DEFAULT_TIMEOUT,
        }
    }
}

/// A connection that has agreed on the version and heard the server's
/// security types; the caller picks one.
pub struct Handshake {
    stream: TcpStream,
    offered: Vec<u8>,
    step: Duration,
}

/// Signed in and initialised: the server's desktop size and name.
pub struct Authed {
    stream: TcpStream,
    pub width: u16,
    pub height: u16,
    pub name: String,
}

/// Something the reader task saw, besides pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VncEvent {
    /// The desktop has a new size; the framebuffer has a new epoch.
    Resized {
        width: u32,
        height: u32,
    },
    /// A new cursor shape as straight RGBA; empty to hide it.
    Cursor {
        width: u32,
        height: u32,
        hotspot_x: u32,
        hotspot_y: u32,
        rgba: Vec<u8>,
    },
    Bell,
    ClipboardText(String),
    /// The connection ended; no more events follow.
    Lost(VncError),
}

/// Opens TCP, agrees on RFB 3.8 and reads the offered security types.
pub async fn connect(params: &ConnectParams) -> Result<Handshake, VncError> {
    let deadline = Instant::now() + params.timeout;
    let addrs: Vec<SocketAddr> = match timeout_at(
        deadline,
        tokio::net::lookup_host((params.host.as_str(), params.port)),
    )
    .await
    {
        Err(_) => return Err(VncError::Timeout),
        Ok(Err(_)) => return Err(VncError::Dns),
        Ok(Ok(addrs)) => addrs.collect(),
    };
    if addrs.is_empty() {
        return Err(VncError::Dns);
    }
    let mut last = VncError::Unreachable;
    let mut stream = None;
    for addr in addrs {
        match timeout_at(deadline, TcpStream::connect(addr)).await {
            Err(_) => return Err(VncError::Timeout),
            Ok(Err(e)) => last = e.into(),
            Ok(Ok(s)) => {
                stream = Some(s);
                break;
            }
        }
    }
    let mut stream = stream.ok_or(last)?;
    let _ = stream.set_nodelay(true);
    // A dead peer shows up within about a minute even while nothing is sent.
    let keepalive = TcpKeepalive::new()
        .with_time(Duration::from_secs(30))
        .with_interval(Duration::from_secs(10))
        .with_retries(3);
    let _ = SockRef::from(&stream).set_tcp_keepalive(&keepalive);
    let offered = match timeout_at(deadline, greet(&mut stream)).await {
        Err(_) => return Err(VncError::Timeout),
        Ok(r) => r?,
    };
    Ok(Handshake {
        stream,
        offered,
        step: params.timeout,
    })
}

async fn greet(s: &mut TcpStream) -> Result<Vec<u8>, VncError> {
    let mut version = [0u8; 12];
    s.read_exact(&mut version).await?;
    let major_minor = std::str::from_utf8(&version[4..11])
        .ok()
        .and_then(|v| v.split_once('.'))
        .and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?)));
    match (&version[..4], major_minor) {
        // 3.8 and Apple's 3.889 both get a 3.8 reply.
        (b"RFB ", Some((3, minor))) if minor >= 8 => {}
        _ => return Err(VncError::Unsupported("RFB version".into())),
    }
    s.write_all(b"RFB 003.008\n").await?;
    let n = s.read_u8().await?;
    if n == 0 {
        return Err(VncError::Protocol(read_reason(s).await?));
    }
    let mut offered = vec![0u8; usize::from(n)];
    s.read_exact(&mut offered).await?;
    Ok(offered)
}

/// A u32-length string (a failure reason, or the desktop name).
async fn read_reason(s: &mut TcpStream) -> Result<String, VncError> {
    let len = s.read_u32().await? as usize;
    if len > 4096 {
        return Err(VncError::Protocol("reason too long".into()));
    }
    let mut reason = vec![0u8; len];
    s.read_exact(&mut reason).await?;
    Ok(String::from_utf8_lossy(&reason).into_owned())
}

impl Handshake {
    /// The security types the server offered, in its order.
    pub fn offered(&self) -> &[u8] {
        &self.offered
    }

    fn pick(&self, ty: u8) -> Result<(), VncError> {
        if self.offered.contains(&ty) {
            Ok(())
        } else {
            Err(VncError::Unsupported("security type".into()))
        }
    }

    /// Type 1: no password.
    pub async fn auth_none(mut self) -> Result<Authed, VncError> {
        self.pick(m::SEC_NONE)?;
        let s = &mut self.stream;
        within(self.step, s.write_all(&[m::SEC_NONE])).await??;
        self.finish().await
    }

    /// Type 2: VNC password (only its first 8 bytes count).
    pub async fn auth_vnc(mut self, password: &str) -> Result<Authed, VncError> {
        self.pick(m::SEC_VNC)?;
        let s = &mut self.stream;
        within(self.step, async {
            s.write_all(&[m::SEC_VNC]).await?;
            let mut challenge = [0u8; 16];
            s.read_exact(&mut challenge).await?;
            s.write_all(&vnc_response(&challenge, password)).await?;
            Ok::<_, VncError>(())
        })
        .await??;
        self.finish().await
    }

    /// Type 30: Apple Remote Desktop (a Mac user name and password).
    pub async fn auth_ard(mut self, user: &str, password: &str) -> Result<Authed, VncError> {
        self.pick(m::SEC_ARD)?;
        let s = &mut self.stream;
        within(self.step, async {
            s.write_all(&[m::SEC_ARD]).await?;
            let generator = s.read_u16().await?;
            let key_len = usize::from(s.read_u16().await?);
            if key_len == 0 || key_len > MAX_ARD_KEY {
                return Err(VncError::Protocol("bad key length".into()));
            }
            let mut prime = vec![0u8; key_len];
            let mut server_pub = vec![0u8; key_len];
            s.read_exact(&mut prime).await?;
            s.read_exact(&mut server_pub).await?;
            let ch = ArdChallenge {
                generator,
                key_len,
                prime,
                server_pub,
            };
            let reply = ard_response(&ch, user, password).map_err(|e| match e {
                AuthError::TooLong => VncError::AuthFailed(e.to_string()),
                AuthError::BadChallenge => VncError::Protocol(e.to_string()),
            })?;
            s.write_all(&reply).await?;
            Ok(())
        })
        .await??;
        self.finish().await
    }

    /// Reads SecurityResult, then ClientInit / ServerInit.
    async fn finish(mut self) -> Result<Authed, VncError> {
        let s = &mut self.stream;
        let (w, h, name) = within(self.step, async {
            if s.read_u32().await? != 0 {
                let reason = read_reason(s).await.unwrap_or_default();
                return Err(VncError::AuthFailed(reason));
            }
            s.write_all(&[1]).await?; // shared
            let (w, h) = (s.read_u16().await?, s.read_u16().await?);
            let mut pf = [0u8; 16];
            s.read_exact(&mut pf).await?;
            Ok((w, h, read_reason(s).await?))
        })
        .await??;
        Ok(Authed {
            stream: self.stream,
            width: w,
            height: h,
            name,
        })
    }
}

async fn within<F: std::future::Future>(limit: Duration, f: F) -> Result<F::Output, VncError> {
    timeout(limit, f).await.map_err(|_| VncError::Timeout)
}

/// What the reader learned about SetDesktopSize support.
#[derive(Debug, Default)]
struct Layout {
    supported: bool,
    screen: Option<(u32, u32)>,
    /// A size asked for before support was known, sent once it is.
    wanted: Option<(u16, u16)>,
}

impl Authed {
    /// Sets the pixel format and encodings, asks for the first full update,
    /// and starts the reader and writer tasks. `fb` is resized to the
    /// server's size if it differs (a reconnect keeps the same framebuffer).
    pub fn start(self, fb: Arc<Framebuffer>) -> (VncReader, VncWriter) {
        let (w, h) = (self.width, self.height);
        if fb.size() != (u32::from(w), u32::from(h)) {
            fb.resize(u32::from(w), u32::from(h));
        }
        let (rd, wr) = self.stream.into_split();
        let (out_tx, out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let mut setup = m::set_pixel_format(&m::PixelFormat::BGRX);
        setup.extend_from_slice(&m::set_encodings(&m::CLIENT_ENCODINGS));
        setup.extend_from_slice(&m::update_request(false, 0, 0, w, h));
        let _ = out_tx.send(setup);
        let writer = tokio::spawn(write_loop(wr, out_rx)).abort_handle();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let layout = Arc::new(Mutex::new(Layout::default()));
        let reader =
            tokio::spawn(read_loop(rd, fb, out_tx.clone(), ev_tx, layout.clone())).abort_handle();
        (
            VncReader { events: ev_rx },
            VncWriter {
                out: out_tx,
                layout,
                tasks: [reader, writer],
            },
        )
    }
}

async fn write_loop(mut wr: OwnedWriteHalf, mut rx: mpsc::UnboundedReceiver<Vec<u8>>) {
    while let Some(bytes) = rx.recv().await {
        if wr.write_all(&bytes).await.is_err() {
            return;
        }
    }
    let _ = wr.shutdown().await;
}

/// Receives what the reader task saw. Cancel-safe.
pub struct VncReader {
    events: mpsc::UnboundedReceiver<VncEvent>,
}

impl VncReader {
    pub async fn next(&mut self) -> VncEvent {
        self.events
            .recv()
            .await
            .unwrap_or(VncEvent::Lost(VncError::Lost))
    }
}

/// Sends input and requests. Owns the connection: dropping it disconnects.
pub struct VncWriter {
    out: mpsc::UnboundedSender<Vec<u8>>,
    layout: Arc<Mutex<Layout>>,
    tasks: [AbortHandle; 2],
}

impl Drop for VncWriter {
    fn drop(&mut self) {
        self.close();
    }
}

impl VncWriter {
    fn send(&self, bytes: Vec<u8>) {
        let _ = self.out.send(bytes);
    }

    pub fn key(&self, down: bool, keysym: u32) {
        self.send(m::key_event(down, keysym));
    }

    pub fn pointer(&self, mask: u8, x: u16, y: u16) {
        self.send(m::pointer_event(mask, x, y));
    }

    pub fn cut_text(&self, text: &str) {
        self.send(m::client_cut_text(text));
    }

    /// Asks the server for a new desktop size. Until the server has shown
    /// ExtendedDesktopSize support, the latest size is kept and sent if it
    /// does, and this returns false.
    pub fn set_desktop_size(&self, width: u16, height: u16) -> bool {
        let mut layout = self.layout.lock().unwrap_or_else(|e| e.into_inner());
        if !layout.supported {
            layout.wanted = Some((width, height));
            return false;
        }
        let (id, flags) = layout.screen.unwrap_or((0, 0));
        drop(layout);
        self.send(m::set_desktop_size(width, height, id, flags));
        true
    }

    /// Closes the connection now; later calls do nothing.
    pub fn close(&self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

struct ReadCtx {
    rd: OwnedReadHalf,
    out: mpsc::UnboundedSender<Vec<u8>>,
    fb: Arc<Framebuffer>,
    zrle: ZrleDecoder,
    events: mpsc::UnboundedSender<VncEvent>,
    layout: Arc<Mutex<Layout>>,
}

async fn read_loop(
    rd: OwnedReadHalf,
    fb: Arc<Framebuffer>,
    out: mpsc::UnboundedSender<Vec<u8>>,
    events: mpsc::UnboundedSender<VncEvent>,
    layout: Arc<Mutex<Layout>>,
) {
    let mut cx = ReadCtx {
        rd,
        out,
        fb,
        zrle: ZrleDecoder::default(),
        events,
        layout,
    };
    let err = loop {
        match read_message(&mut cx).await {
            Ok(Some(resized)) => {
                // One request outstanding at a time: ask again after each update.
                let (w, h) = cx.fb.size();
                let _ = cx
                    .out
                    .send(m::update_request(!resized, 0, 0, w as u16, h as u16));
            }
            Ok(None) => {}
            Err(e) => break e,
        }
    };
    let _ = cx.events.send(VncEvent::Lost(err));
}

/// Reads one server message. `Some(resized)` after a FramebufferUpdate.
async fn read_message(cx: &mut ReadCtx) -> Result<Option<bool>, VncError> {
    let rd = &mut cx.rd;
    match rd.read_u8().await? {
        m::S_UPDATE => {
            rd.read_u8().await?;
            let n = rd.read_u16().await?;
            let mut resized = false;
            for _ in 0..n {
                resized |= read_rect(cx).await?;
            }
            Ok(Some(resized))
        }
        m::S_COLOUR_MAP => {
            // Ignored: the client always asks for true colour.
            let mut head = [0u8; 5];
            rd.read_exact(&mut head).await?;
            let n = usize::from(u16::from_be_bytes([head[3], head[4]]));
            let mut skip = vec![0u8; n * 6];
            rd.read_exact(&mut skip).await?;
            Ok(None)
        }
        m::S_BELL => {
            let _ = cx.events.send(VncEvent::Bell);
            Ok(None)
        }
        m::S_CUT_TEXT => {
            let mut pad = [0u8; 3];
            rd.read_exact(&mut pad).await?;
            let text = read_body(rd).await?;
            let _ = cx
                .events
                .send(VncEvent::ClipboardText(m::from_latin1(&text)));
            Ok(None)
        }
        other => Err(VncError::Protocol(format!("message type {other}"))),
    }
}

async fn read_body(rd: &mut OwnedReadHalf) -> Result<Vec<u8>, VncError> {
    let len = rd.read_u32().await? as usize;
    if len > MAX_BODY {
        return Err(VncError::Protocol("message too large".into()));
    }
    let mut body = vec![0u8; len];
    rd.read_exact(&mut body).await?;
    Ok(body)
}

/// Reads and applies one rectangle. True if it changed the desktop size.
async fn read_rect(cx: &mut ReadCtx) -> Result<bool, VncError> {
    let rd = &mut cx.rd;
    let (x, y) = (
        u32::from(rd.read_u16().await?),
        u32::from(rd.read_u16().await?),
    );
    let (w, h) = (
        u32::from(rd.read_u16().await?),
        u32::from(rd.read_u16().await?),
    );
    let encoding = rd.read_i32().await?;
    let rect = Rect::new(x, y, w, h);
    let inside = || {
        let (fw, fh) = cx.fb.size();
        if x + w <= fw && y + h <= fh {
            Ok(())
        } else {
            Err(VncError::Protocol("rectangle outside the desktop".into()))
        }
    };
    match encoding {
        m::ENC_RAW => {
            inside()?;
            let mut px = vec![0u8; raw_len(w as usize, h as usize)];
            rd.read_exact(&mut px).await?;
            cx.fb.write(|p| p.put_bgrx(rect, &px));
        }
        m::ENC_COPYRECT => {
            inside()?;
            let (sx, sy) = (
                u32::from(rd.read_u16().await?),
                u32::from(rd.read_u16().await?),
            );
            let (fw, fh) = cx.fb.size();
            if sx + w > fw || sy + h > fh {
                return Err(VncError::Protocol("copy source outside the desktop".into()));
            }
            cx.fb.write(|p| p.copy_rect(sx, sy, rect));
        }
        m::ENC_ZRLE => {
            inside()?;
            let body = read_body(rd).await?;
            let px = cx.zrle.decode(w as usize, h as usize, &body)?;
            cx.fb.write(|p| p.put_bgrx(rect, &px));
        }
        m::ENC_CURSOR => {
            let mut data = vec![0u8; cursor_len(w as usize, h as usize)];
            rd.read_exact(&mut data).await?;
            let (pixels, mask) = data.split_at(w as usize * h as usize * 4);
            let rgba = cursor_rgba(w as usize, h as usize, pixels, mask)?;
            let _ = cx.events.send(VncEvent::Cursor {
                width: w,
                height: h,
                hotspot_x: x,
                hotspot_y: y,
                rgba,
            });
        }
        m::ENC_DESKTOP_SIZE => return Ok(resize(cx, w, h)),
        m::ENC_EXTENDED_DESKTOP_SIZE => {
            // x is the reason, y the status; then the screen layout.
            let screens = rd.read_u8().await?;
            let mut pad = [0u8; 3];
            rd.read_exact(&mut pad).await?;
            let mut layout = vec![0u8; usize::from(screens) * 16];
            rd.read_exact(&mut layout).await?;
            {
                let mut l = cx.layout.lock().unwrap_or_else(|e| e.into_inner());
                l.supported = true;
                if let Some(s) = layout.first_chunk::<16>() {
                    let id = u32::from_be_bytes([s[0], s[1], s[2], s[3]]);
                    let flags = u32::from_be_bytes([s[12], s[13], s[14], s[15]]);
                    l.screen = Some((id, flags));
                }
                if let Some((w, h)) = l.wanted.take() {
                    let (id, flags) = l.screen.unwrap_or((0, 0));
                    let _ = cx.out.send(m::set_desktop_size(w, h, id, flags));
                }
            }
            if y == 0 {
                return Ok(resize(cx, w, h));
            }
        }
        other => return Err(VncError::Protocol(format!("encoding {other}"))),
    }
    Ok(false)
}

fn resize(cx: &mut ReadCtx, w: u32, h: u32) -> bool {
    if cx.fb.size() == (w, h) || w == 0 || h == 0 {
        return false;
    }
    cx.fb.resize(w, h);
    let _ = cx.events.send(VncEvent::Resized {
        width: w,
        height: h,
    });
    true
}
```

- [ ] **Step 5: Run the tests, then the gate.**

Run: `cargo test -p halo-proto-vnc --test client`
Expected: 10 tests pass. Run it five times; it must pass every time.

Then the full gate: 293 tests pass.

- [ ] **Step 6: Commit.**
```bash
git add Cargo.lock crates/proto-vnc crates/vnc-testserver
git commit -m "feat(proto-vnc): RFB client with reader and writer tasks"
```

---

### Task 8: Session layer — graphical events, commands and the insecure prompt

**Files:**
- Modify: `crates/session/src/events.rs`, `crates/session/src/driver.rs`, `crates/session/src/machine.rs`, `crates/session/src/manager.rs`, `crates/session/src/prompts.rs`, `crates/session/src/lib.rs`, `crates/session/tests/machine.rs`
- Modify: `crates/ffi/src/session.rs`

**Interfaces:**
- **Produces** (`halo_session`):
  - `CredentialPromptKind::PasswordOnly { max_len: Option<u8> }`.
  - `InsecureKind { Unencrypted, NoPassword }` (`Hash`), `MouseButton { Left, Middle, Right, Back, Forward }`, and `InputEvent { Key { usage, down }, Text { text }, PointerMove { x, y }, Button { button, down }, Scroll { dx, dy } }`.
  - New `SessionEvent` cases: `InsecurePrompt { prompt_id, host, port, kind }`, `DesktopResized { width, height }`, `Cursor { width, height, hotspot_x, hotspot_y, rgba }`, `Clipboard { text }`, `Bell`.
  - `Prompts::insecure(host, port, kind) -> bool`, answered by `answer_trust`.
  - `ReadEvent::Event(SessionEvent)`, pushed to the UI as is.
  - `Writer` gains `input(InputEvent)`, `send_clipboard(String)` and `request_size(w, h)`, each defaulting to a no-op, so `SshWriter` is unchanged.
  - `SessionHandle::input`, `send_clipboard`, `request_size`. While not connected, input and clipboard are dropped; the latest requested size is kept and sent after each connect, including reconnects.
- **Produces** (`halo_ffi`): the same `SessionEvent` cases and `CredentialPromptKind::PasswordOnly`, plus `InsecureKind`, mapped from the session's.

The FFI changes are here so the workspace keeps building; Swift is updated in Task 11.

- [ ] **Step 1: Events and the prompt.** Apply to `crates/session/src/events.rs`, `crates/session/src/prompts.rs` (with the test `an_insecure_prompt_is_answered_like_trust`) and `crates/session/src/lib.rs`:

```diff
diff --git a/crates/session/src/events.rs b/crates/session/src/events.rs
index ffa8fca..2ce33b9 100644
--- a/crates/session/src/events.rs
+++ b/crates/session/src/events.rs
@@ -59,8 +59,62 @@ pub enum TrustKind {
 
 #[derive(Debug, Clone, PartialEq, Eq)]
 pub enum CredentialPromptKind {
-    UsernamePassword { username_hint: Option<String> },
-    KeyPassphrase { key_name: String },
+    UsernamePassword {
+        username_hint: Option<String>,
+    },
+    KeyPassphrase {
+        key_name: String,
+    },
+    /// A password with no user name (VNC). `max_len`: only that many bytes count.
+    PasswordOnly {
+        max_len: Option<u8>,
+    },
+}
+
+/// Why a connection needs the user's one-time approval before it goes ahead.
+#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
+pub enum InsecureKind {
+    /// The protocol doesn't encrypt the session.
+    Unencrypted,
+    /// The server doesn't ask for a password.
+    NoPassword,
+}
+
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum MouseButton {
+    Left,
+    Middle,
+    Right,
+    Back,
+    Forward,
+}
+
+/// Input for a graphical session, in protocol-neutral terms.
+#[derive(Debug, Clone, PartialEq)]
+pub enum InputEvent {
+    /// A USB HID usage (page 7).
+    Key {
+        usage: u32,
+        down: bool,
+    },
+    /// Typed text (software keyboard, dictation, paste-as-keys).
+    Text {
+        text: String,
+    },
+    /// In framebuffer pixels.
+    PointerMove {
+        x: u32,
+        y: u32,
+    },
+    Button {
+        button: MouseButton,
+        down: bool,
+    },
+    /// In points; positive `dy` scrolls down.
+    Scroll {
+        dx: f32,
+        dy: f32,
+    },
 }
 
 pub use halo_proto_ssh::PromptReason;
@@ -100,6 +154,32 @@ pub enum SessionEvent {
         instructions: String,
         prompts: Vec<KbdQuestion>,
     },
+    /// Asks to go ahead with an unencrypted or passwordless connection;
+    /// answered with `answer_trust`.
+    InsecurePrompt {
+        prompt_id: u64,
+        host: String,
+        port: u16,
+        kind: InsecureKind,
+    },
+    /// The remote desktop has a new size (and the framebuffer a new epoch).
+    DesktopResized {
+        width: u32,
+        height: u32,
+    },
+    /// The remote cursor's shape as straight RGBA; empty to hide it.
+    Cursor {
+        width: u32,
+        height: u32,
+        hotspot_x: u32,
+        hotspot_y: u32,
+        rgba: Vec<u8>,
+    },
+    /// The remote clipboard changed.
+    Clipboard {
+        text: String,
+    },
+    Bell,
     Closed(CloseReason),
     /// A non-fatal message for the user, shown as a banner. Never contains secrets.
     Notice {
```

```diff
diff --git a/crates/session/src/prompts.rs b/crates/session/src/prompts.rs
index 908f807..21c1e09 100644
--- a/crates/session/src/prompts.rs
+++ b/crates/session/src/prompts.rs
@@ -6,7 +6,8 @@ use tokio::sync::oneshot;
 use zeroize::Zeroizing;
 
 use crate::events::{
-    CredentialAnswer, CredentialPromptKind, KbdQuestion, PromptReason, SessionEvent, TrustKind,
+    CredentialAnswer, CredentialPromptKind, InsecureKind, KbdQuestion, PromptReason, SessionEvent,
+    TrustKind,
 };
 use crate::queue::EventQueue;
 
@@ -93,6 +94,20 @@ impl Prompts {
         rx.await.unwrap_or(false)
     }
 
+    /// Asks to go ahead with an insecure connection. Answered like a trust
+    /// prompt; `false` if declined or the prompt went away.
+    pub async fn insecure(&self, host: String, port: u16, kind: InsecureKind) -> bool {
+        let (tx, rx) = oneshot::channel();
+        let reg = self.register(Pending::Trust(tx));
+        self.queue.push(SessionEvent::InsecurePrompt {
+            prompt_id: reg.id,
+            host,
+            port,
+            kind,
+        });
+        rx.await.unwrap_or(false)
+    }
+
     /// `None` if cancelled.
     pub async fn credential(&self, req: CredentialRequest) -> Option<CredentialAnswer> {
         let (tx, rx) = oneshot::channel();
@@ -248,6 +263,31 @@ mod tests {
         assert_eq!(answers[0].as_str(), "123");
     }
 
+    #[tokio::test]
+    async fn an_insecure_prompt_is_answered_like_trust() {
+        let (queue, prompts) = setup();
+        let waiter = tokio::spawn({
+            let prompts = prompts.clone();
+            async move {
+                prompts
+                    .insecure("mac".into(), 5900, InsecureKind::Unencrypted)
+                    .await
+            }
+        });
+        let SessionEvent::InsecurePrompt {
+            prompt_id,
+            port,
+            kind,
+            ..
+        } = queue.next().await
+        else {
+            panic!("expected an insecure prompt");
+        };
+        assert_eq!((port, kind), (5900, InsecureKind::Unencrypted));
+        prompts.answer_trust(prompt_id, true);
+        assert!(waiter.await.unwrap());
+    }
+
     #[tokio::test]
     async fn a_dropped_waiter_forgets_its_prompt() {
         let (_queue, prompts) = setup();
```

```diff
diff --git a/crates/session/src/lib.rs b/crates/session/src/lib.rs
index c8fa32d..1cd0866 100644
--- a/crates/session/src/lib.rs
+++ b/crates/session/src/lib.rs
@@ -12,8 +12,8 @@ mod ssh;
 
 pub use driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
 pub use events::{
-    CloseReason, CredentialAnswer, CredentialPromptKind, KbdQuestion, NetworkKind, PromptReason,
-    SessionEvent, SessionState, TermSize, TrustKind,
+    CloseReason, CredentialAnswer, CredentialPromptKind, InputEvent, InsecureKind, KbdQuestion,
+    MouseButton, NetworkKind, PromptReason, SessionEvent, SessionState, TermSize, TrustKind,
 };
 pub use machine::{BACKOFF_SECS, GIVE_UP_AFTER};
 pub use manager::{SessionHandle, SessionManager};
```

- [ ] **Step 2: Commands.** Apply to `crates/session/src/driver.rs`, `crates/session/src/machine.rs` and `crates/session/src/manager.rs`:

```diff
diff --git a/crates/session/src/driver.rs b/crates/session/src/driver.rs
index 1229ec2..af76f18 100644
--- a/crates/session/src/driver.rs
+++ b/crates/session/src/driver.rs
@@ -1,7 +1,7 @@
 use std::future::Future;
 use std::sync::Arc;
 
-use crate::events::{CloseReason, NetworkKind, TermSize};
+use crate::events::{CloseReason, InputEvent, NetworkKind, SessionEvent, TermSize};
 use crate::prompts::Prompts;
 use crate::queue::EventQueue;
 
@@ -43,6 +43,8 @@ pub enum ReadEvent {
     Exited(Option<u32>),
     /// The connection dropped.
     Lost,
+    /// Anything else for the UI (graphical sessions: size, cursor, clipboard, bell).
+    Event(SessionEvent),
 }
 
 /// What a connect attempt may use.
@@ -77,6 +79,21 @@ pub trait Writer: Send + 'static {
     fn write(&mut self, data: Vec<u8>) -> impl Future<Output = ()> + Send;
     fn resize(&mut self, size: TermSize) -> impl Future<Output = ()> + Send;
     fn close(&mut self) -> impl Future<Output = ()> + Send;
+
+    /// Graphical sessions: keyboard and pointer input.
+    fn input(&mut self, _event: InputEvent) -> impl Future<Output = ()> + Send {
+        async {}
+    }
+
+    /// Graphical sessions: the local clipboard, sent to the remote.
+    fn send_clipboard(&mut self, _text: String) -> impl Future<Output = ()> + Send {
+        async {}
+    }
+
+    /// Graphical sessions: ask the remote desktop to take this size in pixels.
+    fn request_size(&mut self, _width: u32, _height: u32) -> impl Future<Output = ()> + Send {
+        async {}
+    }
 }
 
 #[cfg(test)]
```

```diff
diff --git a/crates/session/src/machine.rs b/crates/session/src/machine.rs
index 910edb9..f66a84b 100644
--- a/crates/session/src/machine.rs
+++ b/crates/session/src/machine.rs
@@ -6,13 +6,16 @@ use tokio::task::JoinHandle;
 use tokio::time::Instant;
 
 use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
-use crate::events::{CloseReason, NetworkKind, SessionEvent, SessionState, TermSize};
+use crate::events::{CloseReason, InputEvent, NetworkKind, SessionEvent, SessionState, TermSize};
 use crate::prompts::Prompts;
 use crate::queue::EventQueue;
 
 pub(crate) enum Command {
     Send(Vec<u8>),
     Resize(TermSize),
+    Input(InputEvent),
+    Clipboard(String),
+    RequestSize(u32, u32),
     /// Skip the current backoff wait.
     Reconnect,
     Close,
@@ -58,6 +61,9 @@ enum End {
 enum WriteOp {
     Write(Vec<u8>),
     Resize(TermSize),
+    Input(InputEvent),
+    Clipboard(String),
+    RequestSize(u32, u32),
     Close,
 }
 
@@ -77,6 +83,9 @@ impl WriterTask {
                 match op {
                     WriteOp::Write(bytes) => writer.write(bytes).await,
                     WriteOp::Resize(size) => writer.resize(size).await,
+                    WriteOp::Input(event) => writer.input(event).await,
+                    WriteOp::Clipboard(text) => writer.send_clipboard(text).await,
+                    WriteOp::RequestSize(w, h) => writer.request_size(w, h).await,
                     WriteOp::Close => return writer.close().await,
                 }
             }
@@ -107,6 +116,24 @@ struct Ctl<'a> {
     cmds: &'a mut mpsc::UnboundedReceiver<Command>,
     network: &'a mut watch::Receiver<u64>,
     size: TermSize,
+    /// The last remote desktop size asked for; asked again after a reconnect.
+    wanted: Option<(u32, u32)>,
+}
+
+impl Ctl<'_> {
+    /// A command while not connected: sizes are kept for the next connection;
+    /// input, clipboard and Reconnect mean nothing yet.
+    fn remember(&mut self, cmd: Command) {
+        match cmd {
+            Command::Resize(size) => self.size = size,
+            Command::RequestSize(w, h) => self.wanted = Some((w, h)),
+            Command::Send(_)
+            | Command::Input(_)
+            | Command::Clipboard(_)
+            | Command::Reconnect
+            | Command::Close => {}
+        }
+    }
 }
 
 /// The session task: connect, relay, reconnect, until closed.
@@ -122,6 +149,7 @@ pub(crate) async fn run<D: Driver>(
         cmds: &mut cmds,
         network: &mut network,
         size,
+        wanted: None,
     };
     let events = &shared.events;
     events.push(SessionEvent::State(SessionState::Connecting));
@@ -185,8 +213,7 @@ async fn connect_once<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>, reconnect: b
                 r = &mut attempt => break r,
                 cmd = ctl.cmds.recv() => match cmd {
                     None | Some(Command::Close) => return Step::UserClosed,
-                    Some(Command::Resize(size)) => ctl.size = size,
-                    Some(Command::Send(_) | Command::Reconnect) => {}
+                    Some(cmd) => ctl.remember(cmd),
                 },
             }
         }
@@ -197,6 +224,9 @@ async fn connect_once<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>, reconnect: b
             if ctl.size != used {
                 writer.send(WriteOp::Resize(ctl.size));
             }
+            if let Some((w, h)) = ctl.wanted {
+                writer.send(WriteOp::RequestSize(w, h));
+            }
             Step::Ready(reader, writer)
         }
         Err(e) => Step::Failed(e),
@@ -212,6 +242,7 @@ async fn pump<R: Reader>(reader: &mut R, writer: &WriterTask, ctl: &mut Ctl<'_>)
                 ReadEvent::Data(bytes) => ctl.shared.events.push_output(&bytes),
                 ReadEvent::Exited(status) => return End::Exited(status),
                 ReadEvent::Lost => return End::Lost,
+                ReadEvent::Event(e) => ctl.shared.events.push(e),
             },
             _ = ctl.shared.events.wait_for_room(), if !room => {}
             cmd = ctl.cmds.recv() => match cmd {
@@ -221,6 +252,12 @@ async fn pump<R: Reader>(reader: &mut R, writer: &WriterTask, ctl: &mut Ctl<'_>)
                     ctl.size = size;
                     writer.send(WriteOp::Resize(size));
                 }
+                Some(Command::Input(event)) => writer.send(WriteOp::Input(event)),
+                Some(Command::Clipboard(text)) => writer.send(WriteOp::Clipboard(text)),
+                Some(Command::RequestSize(w, h)) => {
+                    ctl.wanted = Some((w, h));
+                    writer.send(WriteOp::RequestSize(w, h));
+                }
                 Some(Command::Reconnect) => {}
             },
         }
@@ -256,8 +293,7 @@ async fn reconnect<D: Driver>(driver: &mut D, ctl: &mut Ctl<'_>) -> Step<D> {
                 cmd = ctl.cmds.recv() => match cmd {
                     None | Some(Command::Close) => return Step::UserClosed,
                     Some(Command::Reconnect) => break,
-                    Some(Command::Resize(size)) => ctl.size = size,
-                    Some(Command::Send(_)) => {}
+                    Some(cmd) => ctl.remember(cmd),
                 },
             }
         }
```

```diff
diff --git a/crates/session/src/manager.rs b/crates/session/src/manager.rs
index d9cec60..d2d119e 100644
--- a/crates/session/src/manager.rs
+++ b/crates/session/src/manager.rs
@@ -4,7 +4,7 @@ use tokio::runtime::{Builder, Handle, Runtime};
 use tokio::sync::{mpsc, watch};
 
 use crate::driver::Driver;
-use crate::events::{CloseReason, CredentialAnswer, SessionEvent, TermSize};
+use crate::events::{CloseReason, CredentialAnswer, InputEvent, SessionEvent, TermSize};
 use crate::machine::{run, Command, Shared};
 use crate::prompts::Prompts;
 use crate::queue::EventQueue;
@@ -106,6 +106,19 @@ impl SessionHandle {
         let _ = self.cmds.send(Command::Resize(size));
     }
 
+    pub fn input(&self, event: InputEvent) {
+        let _ = self.cmds.send(Command::Input(event));
+    }
+
+    pub fn send_clipboard(&self, text: String) {
+        let _ = self.cmds.send(Command::Clipboard(text));
+    }
+
+    /// Asks the remote desktop for this size in pixels; asked again after a reconnect.
+    pub fn request_size(&self, width: u32, height: u32) {
+        let _ = self.cmds.send(Command::RequestSize(width, height));
+    }
+
     /// Skips the current wait between reconnect attempts.
     pub fn reconnect(&self) {
         let _ = self.cmds.send(Command::Reconnect);
```

- [ ] **Step 3: The FFI mapping.** Apply to `crates/ffi/src/session.rs`:

```diff
diff --git a/crates/ffi/src/session.rs b/crates/ffi/src/session.rs
index cefe706..d499884 100644
--- a/crates/ffi/src/session.rs
+++ b/crates/ffi/src/session.rs
@@ -50,8 +50,22 @@ pub enum TrustKind {
 
 #[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
 pub enum CredentialPromptKind {
-    UsernamePassword { username_hint: Option<String> },
-    KeyPassphrase { key_name: String },
+    UsernamePassword {
+        username_hint: Option<String>,
+    },
+    KeyPassphrase {
+        key_name: String,
+    },
+    /// A password with no user name (VNC). Only `max_len` bytes count, if set.
+    PasswordOnly {
+        max_len: Option<u8>,
+    },
+}
+
+#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
+pub enum InsecureKind {
+    Unencrypted,
+    NoPassword,
 }
 
 #[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
@@ -106,6 +120,31 @@ pub enum SessionEvent {
     Notice {
         message: String,
     },
+    /// Go ahead with an unencrypted or passwordless connection? Answer with `answer_trust`.
+    InsecurePrompt {
+        prompt_id: u64,
+        host: String,
+        port: u16,
+        kind: InsecureKind,
+    },
+    /// The remote desktop has a new size; the framebuffer has a new epoch.
+    DesktopResized {
+        width: u32,
+        height: u32,
+    },
+    /// The remote cursor as straight RGBA; empty `rgba` hides it.
+    Cursor {
+        width: u32,
+        height: u32,
+        hotspot_x: u32,
+        hotspot_y: u32,
+        rgba: Vec<u8>,
+    },
+    /// The remote clipboard changed.
+    Clipboard {
+        text: String,
+    },
+    Bell,
 }
 
 /// The user's answer to a credential prompt. For a key passphrase, `username` is ignored.
@@ -213,6 +252,9 @@ impl From<hs::SessionEvent> for SessionEvent {
                     hs::CredentialPromptKind::KeyPassphrase { key_name } => {
                         CredentialPromptKind::KeyPassphrase { key_name }
                     }
+                    hs::CredentialPromptKind::PasswordOnly { max_len } => {
+                        CredentialPromptKind::PasswordOnly { max_len }
+                    }
                 },
                 reason: match reason {
                     hs::PromptReason::Missing => PromptReason::Missing,
@@ -242,6 +284,38 @@ impl From<hs::SessionEvent> for SessionEvent {
                 reason: reason.into(),
             },
             hs::SessionEvent::Notice { message } => Self::Notice { message },
+            hs::SessionEvent::InsecurePrompt {
+                prompt_id,
+                host,
+                port,
+                kind,
+            } => Self::InsecurePrompt {
+                prompt_id,
+                host,
+                port,
+                kind: match kind {
+                    hs::InsecureKind::Unencrypted => InsecureKind::Unencrypted,
+                    hs::InsecureKind::NoPassword => InsecureKind::NoPassword,
+                },
+            },
+            hs::SessionEvent::DesktopResized { width, height } => {
+                Self::DesktopResized { width, height }
+            }
+            hs::SessionEvent::Cursor {
+                width,
+                height,
+                hotspot_x,
+                hotspot_y,
+                rgba,
+            } => Self::Cursor {
+                width,
+                height,
+                hotspot_x,
+                hotspot_y,
+                rgba,
+            },
+            hs::SessionEvent::Clipboard { text } => Self::Clipboard { text },
+            hs::SessionEvent::Bell => Self::Bell,
         }
     }
 }
```

- [ ] **Step 4: Tests.** Apply to `crates/session/tests/machine.rs` (the fake writer logs the new commands; two new tests):

```diff
diff --git a/crates/session/tests/machine.rs b/crates/session/tests/machine.rs
index 470f35c..2a6cb81 100644
--- a/crates/session/tests/machine.rs
+++ b/crates/session/tests/machine.rs
@@ -6,8 +6,9 @@ use std::sync::{Arc, Mutex};
 use std::time::Duration;
 
 use halo_session::{
-    CloseReason, ConnectCtx, ConnectError, Driver, NetworkKind, ReadEvent, Reader, SessionEvent,
-    SessionHandle, SessionManager, SessionState, TermSize, TrustKind, TrustRequest, Writer,
+    CloseReason, ConnectCtx, ConnectError, Driver, InputEvent, MouseButton, NetworkKind, ReadEvent,
+    Reader, SessionEvent, SessionHandle, SessionManager, SessionState, TermSize, TrustKind,
+    TrustRequest, Writer,
 };
 use tokio::sync::{mpsc, Notify};
 use tokio::time::{timeout, Instant};
@@ -150,6 +151,22 @@ impl Writer for FakeWriter {
     async fn close(&mut self) {
         self.0.log.lock().unwrap().push("close".into());
     }
+
+    async fn input(&mut self, event: InputEvent) {
+        self.0.log.lock().unwrap().push(format!("input {event:?}"));
+    }
+
+    async fn send_clipboard(&mut self, text: String) {
+        self.0.log.lock().unwrap().push(format!("clipboard {text}"));
+    }
+
+    async fn request_size(&mut self, width: u32, height: u32) {
+        self.0
+            .log
+            .lock()
+            .unwrap()
+            .push(format!("size {width}x{height}"));
+    }
 }
 
 impl Drop for FakeWriter {
@@ -606,3 +623,64 @@ async fn a_lost_connection_during_a_stuck_write_still_reconnects() {
     );
     assert!(!log.iter().any(|l| l == "write paste"), "{log:?}");
 }
+
+#[tokio::test(start_paused = true)]
+async fn graphical_input_and_events_are_relayed() {
+    let m = manager();
+    let world = World::new(&[Attempt::Ok]);
+    let h = open(&m, &world);
+    assert_eq!(next_state(&h).await, connecting());
+    assert_eq!(next_state(&h).await, connected());
+    let resized = SessionEvent::DesktopResized {
+        width: 1440,
+        height: 900,
+    };
+    world.feed(ReadEvent::Event(resized.clone()));
+    assert_eq!(h.next_event().await, resized);
+    h.input(InputEvent::Button {
+        button: MouseButton::Left,
+        down: true,
+    });
+    h.send_clipboard("copied".into());
+    h.request_size(1280, 800);
+    settle().await;
+    assert_eq!(
+        world.log()[1..],
+        [
+            "input Button { button: Left, down: true }",
+            "clipboard copied",
+            "size 1280x800",
+        ]
+    );
+}
+
+#[tokio::test(start_paused = true)]
+async fn the_requested_size_is_asked_again_after_a_reconnect() {
+    let m = manager();
+    let world = World::new(&[Attempt::Ok, Attempt::Ok]);
+    let h = open(&m, &world);
+    // Asked before the first connection is up: sent once it is.
+    h.request_size(800, 600);
+    assert_eq!(next_state(&h).await, connecting());
+    assert_eq!(next_state(&h).await, connected());
+    world.feed(ReadEvent::Lost);
+    assert!(matches!(
+        next_state(&h).await,
+        SessionEvent::State(SessionState::Reconnecting { .. })
+    ));
+    h.request_size(1024, 768);
+    assert!(matches!(
+        next_state(&h).await,
+        SessionEvent::Reconnected { .. }
+    ));
+    settle().await;
+    assert_eq!(
+        world.log(),
+        vec![
+            "connect 80x24 reconnect=false",
+            "size 800x600",
+            "connect 80x24 reconnect=true",
+            "size 1024x768",
+        ]
+    );
+}
```

Run: `cargo test -p halo-session`
Expected: all pass, including `graphical_input_and_events_are_relayed` and `the_requested_size_is_asked_again_after_a_reconnect`. Then the full gate: 296 tests pass.

- [ ] **Step 5: Commit.**
```bash
git add crates/session crates/ffi/src/session.rs
git commit -m "feat(session): graphical events, input commands and the insecure prompt"
```

---

### Task 9: `VncDriver`

**Files:**
- Modify: `crates/session/Cargo.toml`, `crates/session/src/lib.rs`, `crates/session/src/ssh.rs`
- Create: `crates/session/src/vnc.rs`, `crates/session/tests/vnc.rs`

**Interfaces:**
- **Consumes:** Task 7's client and Task 8's session additions.
- **Produces** (`halo_session`):
  - `VncKind { Vnc, ScreenSharing }`, `VncSignIn { MacUser, VncPassword }`, `VncCredential { username, password: Zeroizing<String> }` (hidden in `Debug`), `VNC_PASSWORD_LEN = 8`.
  - `VncTarget { host, port, kind, sign_in, view_only, credential: Option<VncCredential>, save: SaveOffer }`.
  - `trait VncEnvironment: Send + Sync + 'static { resolve(); insecure_acked(host, port, kind) -> Result<bool, EnvError>; ack_insecure(host, port, kind); save_typed(&VncCredential) }`.
  - `VncDriver::new(env: Arc<E>, fb: Arc<Framebuffer>)`, implementing `Driver` with `VncSessionReader` and `VncSessionWriter`.
- **Behaviour:**
  - Before connecting: the Unencrypted approval, from the vault or asked once (Continue stores it; declining closes with `TrustRejected`). A reconnect never asks.
  - Security type: Screen Sharing uses 30 or 2, as the setting says, and VNC uses 2, else 1. Anything else closes with `Unsupported("security type")`. Type 1 needs the NoPassword approval.
  - Credentials: what the user typed this session, else the saved credential, else a prompt (`UsernamePassword` for type 30, `PasswordOnly { max_len: Some(8) }` for type 2). A rejection asks again with `PromptReason::Rejected`. Every retry is a new connection, and no socket is held open while a prompt waits.
  - After sign-in, the first event is `DesktopResized` with the server's size; the framebuffer is kept across reconnects.
  - The writer turns `InputEvent`s into keysyms and pointer events (scroll as wheel press-release pairs). View-only drops input and clipboard.
- `notice_text` in `ssh.rs` becomes `pub(crate)` so both drivers word notices the same way.

- [ ] **Step 1: Dependencies.** Apply to `crates/session/Cargo.toml`, `crates/session/src/lib.rs` and `crates/session/src/ssh.rs`:

```diff
diff --git a/crates/session/Cargo.toml b/crates/session/Cargo.toml
index 14f6a43..604bd69 100644
--- a/crates/session/Cargo.toml
+++ b/crates/session/Cargo.toml
@@ -7,10 +7,13 @@ publish.workspace = true
 
 [dependencies]
 halo-proto-ssh.workspace = true
+halo-proto-vnc.workspace = true
+halo-framebuffer.workspace = true
 tokio.workspace = true
 thiserror.workspace = true
 zeroize.workspace = true
 
 [dev-dependencies]
 halo-ssh-testserver.workspace = true
+halo-vnc-testserver.workspace = true
 tokio = { workspace = true, features = ["test-util"] }
```

```diff
diff --git a/crates/session/src/lib.rs b/crates/session/src/lib.rs
index 1cd0866..bae2df3 100644
--- a/crates/session/src/lib.rs
+++ b/crates/session/src/lib.rs
@@ -1,5 +1,6 @@
 //! Halo's session layer: one task per open connection, a pulled event stream
-//! for the UI, prompts, reconnects. Protocol-agnostic behind [`Driver`].
+//! for the UI, prompts, reconnects. Protocol-agnostic behind [`Driver`]; SSH
+//! and VNC / Screen Sharing drivers.
 #![forbid(unsafe_code)]
 
 mod driver;
@@ -9,6 +10,7 @@ mod manager;
 mod prompts;
 mod queue;
 mod ssh;
+mod vnc;
 
 pub use driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
 pub use events::{
@@ -20,5 +22,9 @@ pub use manager::{SessionHandle, SessionManager};
 pub use prompts::{CredentialRequest, Prompts, TrustRequest};
 pub use queue::{EventQueue, MAX_BACKLOG, OUTPUT_CHUNK};
 pub use ssh::{EnvError, SaveOffer, SshDriver, SshEnvironment, SshReader, SshTarget, SshWriter};
+pub use vnc::{
+    VncCredential, VncDriver, VncEnvironment, VncKind, VncSessionReader, VncSessionWriter,
+    VncSignIn, VncTarget, VNC_PASSWORD_LEN,
+};
 // Credential types the environment builds and receives.
 pub use halo_proto_ssh::{HostKeyInfo, SavedCredential, SavedSecret, Typed};
```

```diff
diff --git a/crates/session/src/ssh.rs b/crates/session/src/ssh.rs
index 8719dc0..c65d1af 100644
--- a/crates/session/src/ssh.rs
+++ b/crates/session/src/ssh.rs
@@ -92,7 +92,7 @@ fn from_ssh(e: SshError) -> ConnectError {
 }
 
 /// "Halo couldn't <what>: <error>." with exactly one closing full stop.
-fn notice_text(what: &str, e: &EnvError) -> String {
+pub(crate) fn notice_text(what: &str, e: &EnvError) -> String {
     let reason = e.to_string();
     format!("Halo couldn't {what}: {}.", reason.trim_end_matches('.'))
 }
```

- [ ] **Step 2: Write the failing tests.** Create `crates/session/tests/vnc.rs`:

```rust
//! The VNC driver end to end against the in-process test server.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use halo_framebuffer::Framebuffer;
use halo_proto_vnc::messages::{SEC_ARD, SEC_NONE, SEC_VNC};
use halo_session::{
    CloseReason, CredentialAnswer, CredentialPromptKind, EnvError, InputEvent, InsecureKind,
    MouseButton, PromptReason, SaveOffer, SessionEvent, SessionHandle, SessionManager,
    SessionState, TermSize, VncCredential, VncDriver, VncEnvironment, VncKind, VncSignIn,
    VncTarget,
};
use halo_vnc_testserver::{TestVncConfig, TestVncServer};
use zeroize::Zeroizing;

struct Env {
    target: Mutex<VncTarget>,
    acks: Mutex<HashSet<(u16, InsecureKind)>>,
    saved: Mutex<Vec<VncCredential>>,
}

impl Env {
    fn new(target: VncTarget) -> Arc<Self> {
        Arc::new(Self {
            target: Mutex::new(target),
            acks: Mutex::new(HashSet::new()),
            saved: Mutex::new(Vec::new()),
        })
    }

    fn ack(&self, port: u16, kind: InsecureKind) {
        self.acks.lock().unwrap().insert((port, kind));
    }

    fn acks(&self) -> HashSet<(u16, InsecureKind)> {
        self.acks.lock().unwrap().clone()
    }
}

impl VncEnvironment for Env {
    fn resolve(&self) -> Result<VncTarget, EnvError> {
        Ok(self.target.lock().unwrap().clone())
    }

    fn insecure_acked(&self, _host: &str, port: u16, kind: InsecureKind) -> Result<bool, EnvError> {
        Ok(self.acks.lock().unwrap().contains(&(port, kind)))
    }

    fn ack_insecure(&self, _host: &str, port: u16, kind: InsecureKind) -> Result<(), EnvError> {
        self.ack(port, kind);
        Ok(())
    }

    fn save_typed(&self, typed: &VncCredential) -> Result<(), EnvError> {
        self.saved.lock().unwrap().push(typed.clone());
        Ok(())
    }
}

fn target(port: u16, kind: VncKind, sign_in: VncSignIn) -> VncTarget {
    VncTarget {
        host: "127.0.0.1".into(),
        port,
        kind,
        sign_in,
        view_only: false,
        credential: None,
        save: SaveOffer {
            can_save: true,
            replaces: false,
        },
    }
}

fn cred(user: &str, pw: &str) -> VncCredential {
    VncCredential {
        username: user.into(),
        password: Zeroizing::new(pw.into()),
    }
}

fn answer(user: &str, pw: &str, save: bool) -> Option<CredentialAnswer> {
    Some(CredentialAnswer {
        username: user.into(),
        secret: Zeroizing::new(pw.into()),
        save,
    })
}

fn manager() -> SessionManager {
    SessionManager::with_handle(tokio::runtime::Handle::current())
}

fn open(m: &SessionManager, env: &Arc<Env>, fb: &Arc<Framebuffer>) -> SessionHandle {
    m.open(VncDriver::new(env.clone(), fb.clone()), TermSize::DEFAULT)
}

async fn next(h: &SessionHandle) -> SessionEvent {
    tokio::time::timeout(Duration::from_secs(10), h.next_event())
        .await
        .expect("an event in time")
}

/// Skips states and cursor shapes until something else arrives.
async fn next_interesting(h: &SessionHandle) -> SessionEvent {
    loop {
        match next(h).await {
            SessionEvent::State(SessionState::Connecting | SessionState::Authenticating)
            | SessionEvent::Cursor { .. } => continue,
            e => return e,
        }
    }
}

fn shows(fb: &Framebuffer, server: &TestVncServer) -> bool {
    let (w, h, want) = server.frame();
    fb.size() == (u32::from(w), u32::from(h))
        && fb.write(|p| {
            (0..u32::from(h)).all(|y| {
                (0..u32::from(w)).all(|x| {
                    let i = (y as usize * usize::from(w) + x as usize) * 4;
                    p.pixel(x, y)[..3] == want[i..i + 3]
                })
            })
        })
}

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..500 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn screen_sharing_asks_once_signs_in_and_saves() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let env = Env::new(target(
        server.port(),
        VncKind::ScreenSharing,
        VncSignIn::MacUser,
    ));
    let fb = Arc::new(Framebuffer::new(1, 1));
    let m = manager();
    let h = open(&m, &env, &fb);

    let SessionEvent::InsecurePrompt {
        prompt_id, kind, ..
    } = next_interesting(&h).await
    else {
        panic!("expected the unencrypted prompt");
    };
    assert_eq!(kind, InsecureKind::Unencrypted);
    h.answer_trust(prompt_id, true);
    let SessionEvent::CredentialPrompt {
        prompt_id,
        kind,
        reason,
        can_save,
        ..
    } = next_interesting(&h).await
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
    assert!(can_save);
    h.answer_credential(prompt_id, answer("halo", "halo-test", true));
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::DesktopResized {
            width: 320,
            height: 200
        }
    );
    until("the first frame", || shows(&fb, &server)).await;
    assert_eq!(*env.saved.lock().unwrap(), vec![cred("halo", "halo-test")]);
    assert_eq!(
        env.acks(),
        HashSet::from([(server.port(), InsecureKind::Unencrypted)])
    );
    assert_eq!(server.log().chosen_security, vec![SEC_ARD]);

    // A second session neither asks about encryption nor (with the saved
    // credential) for a password.
    h.close();
    env.target.lock().unwrap().credential = Some(cred("halo", "halo-test"));
    let h = open(&m, &env, &Arc::new(Framebuffer::new(1, 1)));
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
}

#[tokio::test]
async fn a_rejected_vnc_password_asks_again() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let mut t = target(server.port(), VncKind::Vnc, VncSignIn::VncPassword);
    t.credential = Some(cred("", "wrong"));
    let env = Env::new(t);
    env.ack(server.port(), InsecureKind::Unencrypted);
    let fb = Arc::new(Framebuffer::new(1, 1));
    let m = manager();
    let h = open(&m, &env, &fb);
    let SessionEvent::CredentialPrompt {
        prompt_id,
        kind,
        reason,
        ..
    } = next_interesting(&h).await
    else {
        panic!("expected a credential prompt");
    };
    assert_eq!(
        kind,
        CredentialPromptKind::PasswordOnly { max_len: Some(8) }
    );
    assert_eq!(reason, PromptReason::Rejected);
    h.answer_credential(prompt_id, answer("ignored", "halotest", false));
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
    assert!(env.saved.lock().unwrap().is_empty(), "not asked to save");
    assert_eq!(server.log().chosen_security, vec![SEC_VNC, SEC_VNC]);
}

#[tokio::test]
async fn a_passwordless_server_is_approved_once() {
    let server = TestVncServer::start(TestVncConfig {
        security: vec![SEC_NONE],
        ..TestVncConfig::default()
    })
    .await;
    let env = Env::new(target(server.port(), VncKind::Vnc, VncSignIn::VncPassword));
    env.ack(server.port(), InsecureKind::Unencrypted);
    let m = manager();
    let h = open(&m, &env, &Arc::new(Framebuffer::new(1, 1)));
    let SessionEvent::InsecurePrompt {
        prompt_id, kind, ..
    } = next_interesting(&h).await
    else {
        panic!("expected the no-password prompt");
    };
    assert_eq!(kind, InsecureKind::NoPassword);
    h.answer_trust(prompt_id, true);
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
    assert!(env
        .acks()
        .contains(&(server.port(), InsecureKind::NoPassword)));
}

#[tokio::test]
async fn declining_or_a_missing_type_closes() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let env = Env::new(target(server.port(), VncKind::Vnc, VncSignIn::VncPassword));
    let m = manager();
    let h = open(&m, &env, &Arc::new(Framebuffer::new(1, 1)));
    let SessionEvent::InsecurePrompt { prompt_id, .. } = next_interesting(&h).await else {
        panic!("expected the unencrypted prompt");
    };
    h.answer_trust(prompt_id, false);
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::Closed(CloseReason::TrustRejected)
    );
    assert_eq!(server.log().connections, 0, "nothing was sent");

    let vnc_only = TestVncServer::start(TestVncConfig {
        security: vec![SEC_VNC],
        ..TestVncConfig::default()
    })
    .await;
    let env = Env::new(target(
        vnc_only.port(),
        VncKind::ScreenSharing,
        VncSignIn::MacUser,
    ));
    env.ack(vnc_only.port(), InsecureKind::Unencrypted);
    let h = open(&m, &env, &Arc::new(Framebuffer::new(1, 1)));
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::Closed(CloseReason::Unsupported("security type".into()))
    );
}

async fn connected_vnc(
    server: &TestVncServer,
    view_only: bool,
) -> (SessionManager, Arc<Env>, Arc<Framebuffer>, SessionHandle) {
    let mut t = target(server.port(), VncKind::Vnc, VncSignIn::VncPassword);
    t.credential = Some(cred("", "halotest"));
    t.view_only = view_only;
    let env = Env::new(t);
    env.ack(server.port(), InsecureKind::Unencrypted);
    let fb = Arc::new(Framebuffer::new(1, 1));
    let m = manager();
    let h = open(&m, &env, &fb);
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
    (m, env, fb, h)
}

#[tokio::test]
async fn input_becomes_keysyms_and_pointer_events() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (_m, _env, _fb, h) = connected_vnc(&server, false).await;
    h.input(InputEvent::Key {
        usage: 0x04,
        down: true,
    }); // a
    h.input(InputEvent::Key {
        usage: 0xE3,
        down: true,
    }); // ⌘ → Super_L
    h.input(InputEvent::Text { text: "é".into() });
    h.input(InputEvent::PointerMove { x: 30, y: 40 });
    h.input(InputEvent::Button {
        button: MouseButton::Left,
        down: true,
    });
    h.input(InputEvent::Button {
        button: MouseButton::Left,
        down: false,
    });
    h.input(InputEvent::Scroll { dx: 0.0, dy: 25.0 });
    h.send_clipboard("from Halo".into());
    until("the clipboard", || server.log().cut_text.len() == 1).await;
    let log = server.log();
    assert_eq!(
        log.keys,
        vec![(true, 0x61), (true, 0xffeb), (true, 0xe9), (false, 0xe9)]
    );
    assert_eq!(
        log.pointer,
        vec![
            (0, 30, 40),
            (1, 30, 40),
            (0, 30, 40),
            (16, 30, 40),
            (0, 30, 40),
            (16, 30, 40),
            (0, 30, 40),
        ]
    );
    assert_eq!(log.cut_text, vec!["from Halo".to_owned()]);

    server.send_clipboard("from the server");
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::DesktopResized {
            width: 320,
            height: 200
        }
    );
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::Clipboard {
            text: "from the server".into()
        }
    );
}

#[tokio::test]
async fn view_only_sends_nothing() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (_m, _env, fb, h) = connected_vnc(&server, true).await;
    until("the first frame", || shows(&fb, &server)).await;
    h.input(InputEvent::Key {
        usage: 0x04,
        down: true,
    });
    h.input(InputEvent::PointerMove { x: 1, y: 1 });
    h.send_clipboard("secret".into());
    tokio::time::sleep(Duration::from_millis(100)).await;
    let log = server.log();
    assert!(log.keys.is_empty() && log.pointer.is_empty() && log.cut_text.is_empty());
}

#[tokio::test]
async fn resize_and_reconnect_keep_the_framebuffer() {
    let server = TestVncServer::start(TestVncConfig::default()).await;
    let (_m, _env, fb, h) = connected_vnc(&server, false).await;
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::DesktopResized {
            width: 320,
            height: 200
        }
    );
    let epoch = fb.epoch();
    h.request_size(640, 480);
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::DesktopResized {
            width: 640,
            height: 480
        }
    );
    assert!(fb.epoch() > epoch);
    until("the resized frame", || shows(&fb, &server)).await;

    server.fill(0, 0, 20, 20, [9, 9, 9]);
    server.drop_connections();
    loop {
        match next_interesting(&h).await {
            SessionEvent::State(SessionState::Reconnecting { .. }) => continue,
            SessionEvent::Reconnected { .. } => break,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(
        next_interesting(&h).await,
        SessionEvent::State(SessionState::Connected)
    );
    until("the frame after reconnecting", || shows(&fb, &server)).await;
    // The size asked for is asked again (once the server shows support);
    // the server already has it.
    until("the size asked again", || {
        server.log().size_requests.len() == 2
    })
    .await;
    assert_eq!(server.log().size_requests, vec![(640, 480), (640, 480)]);
    assert_eq!(server.log().signed_in, 2);
}
```

- [ ] **Step 3: The driver.** Create `crates/session/src/vnc.rs`:

```rust
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use halo_framebuffer::Framebuffer;
use halo_proto_vnc::input::{char_to_keysym, usage_to_keysym, ScrollAccumulator};
use halo_proto_vnc::messages::{SEC_ARD, SEC_NONE, SEC_VNC};
use halo_proto_vnc::{connect, Authed, ConnectParams, Handshake, VncError, VncEvent};
use zeroize::Zeroizing;

use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
use crate::events::{
    CredentialPromptKind, InputEvent, InsecureKind, MouseButton, NetworkKind, PromptReason,
    SessionEvent, SessionState, TermSize,
};
use crate::prompts::CredentialRequest;
use crate::ssh::{notice_text, EnvError, SaveOffer};

/// VNC passwords: only the first 8 bytes count.
pub const VNC_PASSWORD_LEN: u8 = 8;

/// Which protocol the endpoint is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VncKind {
    Vnc,
    ScreenSharing,
}

/// How a Screen Sharing endpoint signs in (VNC always uses a VNC password).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VncSignIn {
    /// Security type 30: a Mac user name and password.
    MacUser,
    /// Security type 2: the VNC password set in Screen Sharing's settings.
    VncPassword,
}

/// A user name (empty for a VNC password) and password.
#[derive(Clone, PartialEq, Eq)]
pub struct VncCredential {
    pub username: String,
    pub password: Zeroizing<String>,
}

impl fmt::Debug for VncCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VncCredential")
            .field("username", &self.username)
            .field("password", &"***")
            .finish()
    }
}

/// Everything one connect attempt needs, resolved from the vault.
#[derive(Debug, Clone)]
pub struct VncTarget {
    pub host: String,
    pub port: u16,
    pub kind: VncKind,
    pub sign_in: VncSignIn,
    /// No input or clipboard is sent.
    pub view_only: bool,
    pub credential: Option<VncCredential>,
    pub save: SaveOffer,
}

impl VncTarget {
    fn uses_ard(&self) -> bool {
        self.kind == VncKind::ScreenSharing && self.sign_in == VncSignIn::MacUser
    }
}

/// The vault, as seen by a VNC or Screen Sharing session.
pub trait VncEnvironment: Send + Sync + 'static {
    /// Re-read before every attempt, so edits apply on the next reconnect.
    fn resolve(&self) -> Result<VncTarget, EnvError>;
    /// Whether the user already accepted `kind` for this server.
    fn insecure_acked(&self, host: &str, port: u16, kind: InsecureKind) -> Result<bool, EnvError>;
    fn ack_insecure(&self, host: &str, port: u16, kind: InsecureKind) -> Result<(), EnvError>;
    /// Called after a successful sign-in, only when the user chose "Save".
    fn save_typed(&self, typed: &VncCredential) -> Result<(), EnvError>;
}

/// VNC and Screen Sharing for the session layer. Owns the session's
/// framebuffer, which reconnects keep, and remembers what the user typed and
/// accepted so reconnects never ask again.
pub struct VncDriver<E: VncEnvironment> {
    env: Arc<E>,
    fb: Arc<Framebuffer>,
    typed: Option<VncCredential>,
    acked: HashSet<InsecureKind>,
    cached: Option<VncTarget>,
}

impl<E: VncEnvironment> VncDriver<E> {
    pub fn new(env: Arc<E>, fb: Arc<Framebuffer>) -> Self {
        Self {
            env,
            fb,
            typed: None,
            acked: HashSet::new(),
            cached: None,
        }
    }

    /// Asks once per server (and once per session if the vault can't say).
    async fn approve(
        &mut self,
        ctx: &ConnectCtx<'_>,
        target: &VncTarget,
        kind: InsecureKind,
    ) -> Result<(), ConnectError> {
        if self.acked.contains(&kind)
            || matches!(
                self.env.insecure_acked(&target.host, target.port, kind),
                Ok(true)
            )
        {
            self.acked.insert(kind);
            return Ok(());
        }
        if ctx.reconnect {
            return Err(ConnectError::TrustRejected);
        }
        if !ctx
            .prompts
            .insecure(target.host.clone(), target.port, kind)
            .await
        {
            return Err(ConnectError::TrustRejected);
        }
        if let Err(e) = self.env.ack_insecure(&target.host, target.port, kind) {
            ctx.events.push(SessionEvent::Notice {
                message: notice_text("remember this choice", &e),
            });
        }
        self.acked.insert(kind);
        Ok(())
    }
}

fn from_vnc(e: VncError) -> ConnectError {
    match e {
        VncError::Dns => ConnectError::Network(NetworkKind::Dns),
        VncError::Refused => ConnectError::Network(NetworkKind::Refused),
        VncError::Timeout => ConnectError::Network(NetworkKind::Timeout),
        VncError::Unreachable => ConnectError::Network(NetworkKind::Unreachable),
        VncError::Lost => ConnectError::Network(NetworkKind::Lost),
        VncError::AuthFailed(_) => ConnectError::AuthFailed,
        VncError::Unsupported(what) => ConnectError::Unsupported(what),
        VncError::Protocol(what) => ConnectError::Internal(what),
    }
}

/// The security type to use, given what the server offers.
fn choose(target: &VncTarget, offered: &[u8]) -> Result<u8, ConnectError> {
    let want = if target.uses_ard() { SEC_ARD } else { SEC_VNC };
    if offered.contains(&want) {
        Ok(want)
    } else if target.kind == VncKind::Vnc && offered.contains(&SEC_NONE) {
        Ok(SEC_NONE)
    } else {
        Err(ConnectError::Unsupported("security type".into()))
    }
}

async fn sign_in(hs: Handshake, ty: u8, cred: &VncCredential) -> Result<Authed, VncError> {
    match ty {
        SEC_ARD => hs.auth_ard(&cred.username, &cred.password).await,
        SEC_VNC => hs.auth_vnc(&cred.password).await,
        _ => hs.auth_none().await,
    }
}

impl<E: VncEnvironment> Driver for VncDriver<E> {
    type Reader = VncSessionReader;
    type Writer = VncSessionWriter;

    async fn connect(
        &mut self,
        ctx: ConnectCtx<'_>,
    ) -> Result<(VncSessionReader, VncSessionWriter), ConnectError> {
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
        // Before anything is sent: the session isn't encrypted.
        self.approve(&ctx, &target, InsecureKind::Unencrypted)
            .await?;

        let params = ConnectParams::new(target.host.clone(), target.port);
        let mut hs = connect(&params).await.map_err(from_vnc)?;
        let ty = choose(&target, hs.offered())?;
        if !ctx.reconnect {
            ctx.events
                .push(SessionEvent::State(SessionState::Authenticating));
        }

        // No socket is held open across a prompt: ask, then connect afresh.
        let authed = if ty == SEC_NONE {
            if !self.acked.contains(&InsecureKind::NoPassword) {
                drop(hs);
                self.approve(&ctx, &target, InsecureKind::NoPassword)
                    .await?;
                hs = connect(&params).await.map_err(from_vnc)?;
            }
            hs.auth_none().await.map_err(from_vnc)?
        } else {
            let mut next = self.typed.clone().or_else(|| target.credential.clone());
            let mut reason = PromptReason::Missing;
            let mut hs = Some(hs);
            loop {
                let (cred, typed, save) = match next.take() {
                    Some(cred) => (cred, false, false),
                    // A reconnect never prompts.
                    None if ctx.reconnect => return Err(ConnectError::AuthFailed),
                    None => {
                        hs = None;
                        let kind = if ty == SEC_ARD {
                            CredentialPromptKind::UsernamePassword {
                                username_hint: target
                                    .credential
                                    .as_ref()
                                    .map(|c| c.username.clone()),
                            }
                        } else {
                            CredentialPromptKind::PasswordOnly {
                                max_len: Some(VNC_PASSWORD_LEN),
                            }
                        };
                        let answer = ctx
                            .prompts
                            .credential(CredentialRequest {
                                kind,
                                reason,
                                can_save: target.save.can_save,
                                saving_replaces: target.save.replaces,
                            })
                            .await
                            .ok_or(ConnectError::Cancelled)?;
                        let cred = VncCredential {
                            username: if ty == SEC_ARD {
                                answer.username
                            } else {
                                String::new()
                            },
                            password: answer.secret,
                        };
                        (cred, true, answer.save && target.save.can_save)
                    }
                };
                let conn = match hs.take() {
                    Some(conn) => conn,
                    None => connect(&params).await.map_err(from_vnc)?,
                };
                match sign_in(conn, ty, &cred).await {
                    Ok(authed) => {
                        if typed && save {
                            if let Err(e) = self.env.save_typed(&cred) {
                                ctx.events.push(SessionEvent::Notice {
                                    message: notice_text("save the password", &e),
                                });
                            }
                        }
                        self.typed = Some(cred);
                        break authed;
                    }
                    Err(VncError::AuthFailed(_)) => {
                        // What failed isn't tried again.
                        self.typed = None;
                        reason = PromptReason::Rejected;
                    }
                    Err(e) => return Err(from_vnc(e)),
                }
            }
        };

        let (width, height) = (u32::from(authed.width), u32::from(authed.height));
        let (reader, writer) = authed.start(self.fb.clone());
        Ok((
            VncSessionReader {
                inner: reader,
                first: Some(SessionEvent::DesktopResized { width, height }),
            },
            VncSessionWriter {
                inner: writer,
                view_only: target.view_only,
                buttons: 0,
                at: (0, 0),
                scroll: ScrollAccumulator::default(),
            },
        ))
    }
}

pub struct VncSessionReader {
    inner: halo_proto_vnc::VncReader,
    /// The desktop size, reported first on every connection.
    first: Option<SessionEvent>,
}

impl Reader for VncSessionReader {
    async fn next(&mut self) -> ReadEvent {
        if let Some(e) = self.first.take() {
            return ReadEvent::Event(e);
        }
        match self.inner.next().await {
            VncEvent::Resized { width, height } => {
                ReadEvent::Event(SessionEvent::DesktopResized { width, height })
            }
            VncEvent::Cursor {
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
            VncEvent::Bell => ReadEvent::Event(SessionEvent::Bell),
            VncEvent::ClipboardText(text) => ReadEvent::Event(SessionEvent::Clipboard { text }),
            // Any end, even a protocol error, is retried like a drop.
            VncEvent::Lost(_) => ReadEvent::Lost,
        }
    }
}

pub struct VncSessionWriter {
    inner: halo_proto_vnc::VncWriter,
    view_only: bool,
    buttons: u8,
    at: (u16, u16),
    scroll: ScrollAccumulator,
}

fn button_mask(b: MouseButton) -> u8 {
    use halo_proto_vnc::input::MouseButton as M;
    match b {
        MouseButton::Left => M::Left,
        MouseButton::Middle => M::Middle,
        MouseButton::Right => M::Right,
        MouseButton::Back => M::Back,
        MouseButton::Forward => M::Forward,
    }
    .mask()
}

impl Writer for VncSessionWriter {
    async fn write(&mut self, _data: Vec<u8>) {}

    async fn resize(&mut self, _size: TermSize) {}

    async fn close(&mut self) {
        self.inner.close();
    }

    async fn input(&mut self, event: InputEvent) {
        if self.view_only {
            return;
        }
        let w = &self.inner;
        match event {
            InputEvent::Key { usage, down } => {
                if let Some(sym) = usage_to_keysym(usage) {
                    w.key(down, sym);
                }
            }
            InputEvent::Text { text } => {
                for c in text.chars() {
                    let sym = char_to_keysym(c);
                    w.key(true, sym);
                    w.key(false, sym);
                }
            }
            InputEvent::PointerMove { x, y } => {
                self.at = (x.min(u16::MAX.into()) as u16, y.min(u16::MAX.into()) as u16);
                w.pointer(self.buttons, self.at.0, self.at.1);
            }
            InputEvent::Button { button, down } => {
                let bit = button_mask(button);
                if down {
                    self.buttons |= bit;
                } else {
                    self.buttons &= !bit;
                }
                w.pointer(self.buttons, self.at.0, self.at.1);
            }
            InputEvent::Scroll { dx, dy } => {
                for wheel in self.scroll.add(dx, dy) {
                    w.pointer(self.buttons | wheel, self.at.0, self.at.1);
                    w.pointer(self.buttons, self.at.0, self.at.1);
                }
            }
        }
    }

    async fn send_clipboard(&mut self, text: String) {
        if !self.view_only {
            self.inner.cut_text(&text);
        }
    }

    async fn request_size(&mut self, width: u32, height: u32) {
        let clamp = |v: u32| v.clamp(1, 8192) as u16;
        self.inner.set_desktop_size(clamp(width), clamp(height));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(kind: VncKind, sign_in: VncSignIn) -> VncTarget {
        VncTarget {
            host: "mac".into(),
            port: 5900,
            kind,
            sign_in,
            view_only: false,
            credential: None,
            save: SaveOffer::default(),
        }
    }

    #[test]
    fn the_security_type_follows_the_setting() {
        let ss = target(VncKind::ScreenSharing, VncSignIn::MacUser);
        assert_eq!(choose(&ss, &[SEC_ARD, SEC_VNC]), Ok(SEC_ARD));
        assert_eq!(
            choose(&ss, &[SEC_VNC]),
            Err(ConnectError::Unsupported("security type".into()))
        );
        let ss_vnc = target(VncKind::ScreenSharing, VncSignIn::VncPassword);
        assert_eq!(choose(&ss_vnc, &[SEC_ARD, SEC_VNC]), Ok(SEC_VNC));
        assert!(
            choose(&ss_vnc, &[SEC_NONE]).is_err(),
            "Screen Sharing never uses type 1"
        );
        let vnc = target(VncKind::Vnc, VncSignIn::MacUser);
        assert_eq!(choose(&vnc, &[SEC_NONE, SEC_VNC]), Ok(SEC_VNC));
        assert_eq!(choose(&vnc, &[SEC_NONE]), Ok(SEC_NONE));
    }

    #[test]
    fn vnc_errors_map_to_connect_errors() {
        assert_eq!(
            from_vnc(VncError::Refused),
            ConnectError::Network(NetworkKind::Refused)
        );
        assert_eq!(
            from_vnc(VncError::AuthFailed("no".into())),
            ConnectError::AuthFailed
        );
        assert!(!from_vnc(VncError::Protocol("x".into())).is_retryable());
    }

    #[test]
    fn credentials_hide_the_password() {
        let c = VncCredential {
            username: "spencer".into(),
            password: Zeroizing::new("hunter2".into()),
        };
        assert!(!format!("{c:?}").contains("hunter2"));
    }
}
```

- [ ] **Step 4: Run the tests, then the gate.**

Run: `cargo test -p halo-session --test vnc`
Expected: 7 tests pass. Run it five times; it must pass every time.

Then the full gate: 306 tests pass.

- [ ] **Step 5: Commit.**
```bash
git add Cargo.lock crates/session
git commit -m "feat(session): VncDriver for VNC and Screen Sharing"
```

---

### Task 10: FFI — `GraphicalSession`, `open_graphical` and the framebuffer's C interface

**Files:**
- Modify: `crates/ffi/Cargo.toml`, `crates/ffi/src/lib.rs`, `crates/ffi/src/session.rs`
- Create: `crates/ffi/src/fb.rs`, `crates/ffi/include/halo_fb.h`, `crates/ffi/src/graphical.rs`

**Interfaces:**
- **Produces** (Swift, via UniFFI):
  - `HaloCore.openGraphical(endpointId:) throws -> GraphicalSession`. It refuses SSH and RDP endpoints with `Invalid`, as `openSsh` now refuses non-SSH ones ("This isn't an SSH connection.").
  - `GraphicalSession`: `nextEvent() async -> SessionEvent`, `answerTrust`, `answerCredential`, `reconnect`, `close`, `input(event:)`, `sendClipboard(text:)`, `requestSize(width:height:)`, and `framebufferHandle() -> UInt64`.
  - `InputEvent` and `MouseButton` enums.
- **Produces** (C, `crates/ffi/include/halo_fb.h`): `HaloFbHandle`, `HaloFb { ptr, width, height, stride, len, epoch }`, `HaloRect { x, y, w, h }`, `halo_fb_lock`, `halo_fb_unlock`, `halo_fb_ack_epoch`, `halo_fb_release`. Each `framebufferHandle()` call returns a new owned handle, which Swift turns into a pointer with `OpaquePointer(bitPattern:)` and releases exactly once.
- **Behaviour:** the vault settings become a `VncTarget`: VNC's `view_only`, Screen Sharing's `auth_mode` (`ArdUser` → `MacUser`), and a saved password credential (key credentials are ignored). Approvals are stored with the endpoint's protocol. A typed password the user chose to save becomes a credential on the host. With no user name, it's named "Password for <address>".
- `session.rs` shares `openable` (the Trash and address checks), `host_of`, `own_credential`, `is_password`, `env_error` and `save_typed` with `graphical.rs`.

- [ ] **Step 1: Dependencies and exports.** Apply to `crates/ffi/Cargo.toml` and `crates/ffi/src/lib.rs`:

```diff
diff --git a/crates/ffi/Cargo.toml b/crates/ffi/Cargo.toml
index ea5a7c9..102f568 100644
--- a/crates/ffi/Cargo.toml
+++ b/crates/ffi/Cargo.toml
@@ -19,6 +19,7 @@ halo-core-vault.workspace = true
 halo-core-store.workspace = true
 halo-proto-ssh.workspace = true
 halo-session.workspace = true
+halo-framebuffer.workspace = true
 uniffi.workspace = true
 thiserror.workspace = true
 zeroize.workspace = true
@@ -27,5 +28,6 @@ uuid.workspace = true
 [dev-dependencies]
 halo-core-vault = { workspace = true, features = ["test-support"] }
 halo-ssh-testserver.workspace = true
+halo-vnc-testserver.workspace = true
 tempfile.workspace = true
 tokio.workspace = true
```

```diff
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index 80ba49f..42a4468 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -7,6 +7,8 @@ uniffi::setup_scaffolding!();
 
 mod credentials;
 mod error;
+mod fb;
+mod graphical;
 mod halo_core;
 mod inspector;
 mod keys;
@@ -15,6 +17,8 @@ mod tree;
 
 pub use credentials::{CredKindTag, CredentialInput, CredentialRow, CredentialUpdate, SecretInput};
 pub use error::{ErrorKind, HaloError};
+pub use fb::{halo_fb_ack_epoch, halo_fb_lock, halo_fb_release, halo_fb_unlock, HaloFb, HaloRect};
+pub use graphical::{GraphicalSession, InputEvent, MouseButton};
 pub use halo_core::{
     ChangeSet, CoreListener, CoreStatus, HaloCore, KeyHandoff, NewVaultInfo, VaultState,
 };
@@ -24,7 +28,7 @@ pub use inspector::{
 };
 pub use keys::SshPublicKeyInfo;
 pub use session::{
-    CloseReason, CredentialAnswer, CredentialPromptKind, KbdQuestion, NetworkKind, PromptReason,
-    SessionEvent, SessionState, SshSession, TrustKind,
+    CloseReason, CredentialAnswer, CredentialPromptKind, InsecureKind, KbdQuestion, NetworkKind,
+    PromptReason, SessionEvent, SessionState, SshSession, TrustKind,
 };
 pub use tree::{EndpointRow, NodeKindTag, NodeRow, Position, ProtocolTag, SearchHit};
```

- [ ] **Step 2: Shared helpers.** Apply to `crates/ffi/src/session.rs`:

```diff
diff --git a/crates/ffi/src/session.rs b/crates/ffi/src/session.rs
index d499884..678d0d1 100644
--- a/crates/ffi/src/session.rs
+++ b/crates/ffi/src/session.rs
@@ -2,7 +2,8 @@ use std::fmt;
 use std::sync::{Arc, Weak};
 
 use halo_core_model::{
-    CredRef, Credential, CredentialSecret, EffectiveSettings, Node, Origin, SecretText, Tree,
+    CredRef, Credential, CredentialSecret, EffectiveConnection, EffectiveSettings, Node, Origin,
+    SecretText, Tree,
 };
 use halo_session as hs;
 use halo_session::{EnvError, HostKeyInfo, SaveOffer, SshEnvironment, SshTarget, Typed};
@@ -375,7 +376,7 @@ impl SshSession {
 }
 
 /// The host that owns `endpoint`, if any.
-fn host_of(tree: &Tree, endpoint: Uuid) -> Option<Uuid> {
+pub(crate) fn host_of(tree: &Tree, endpoint: Uuid) -> Option<Uuid> {
     tree.iter()
         .find(|n| {
             n.as_host()
@@ -407,14 +408,14 @@ fn saved_credential(c: &Credential) -> hs::SavedCredential {
 
 /// A credential a prompt may update in place: one set on this host or
 /// connection, never one inherited from a folder.
-fn own_credential(origin: Origin, cred: CredRef) -> Option<Uuid> {
+pub(crate) fn own_credential(origin: Origin, cred: CredRef) -> Option<Uuid> {
     match (cred, origin) {
         (CredRef::Saved(id), Origin::Own | Origin::Host) => Some(id),
         _ => None,
     }
 }
 
-fn is_password(c: Option<&Credential>) -> bool {
+pub(crate) fn is_password(c: Option<&Credential>) -> bool {
     matches!(
         c.map(|c| &c.secret),
         Some(CredentialSecret::Password { .. })
@@ -425,24 +426,18 @@ fn is_key(c: Option<&Credential>) -> bool {
     matches!(c.map(|c| &c.secret), Some(CredentialSecret::SshKey { .. }))
 }
 
-/// Resolves one SSH connection into a session target. Runs under the core lock.
-fn resolve_target(
+/// A live connection's effective settings and its trimmed address.
+pub(crate) fn openable(
     tree: &Tree,
-    credentials: &std::collections::BTreeMap<Uuid, Credential>,
     host: Uuid,
     endpoint: Uuid,
-) -> Result<SshTarget, HaloError> {
+) -> Result<(EffectiveConnection, String), HaloError> {
     if !tree.is_live(host) {
         return Err(HaloError::invalid("This connection is in the Trash."));
     }
     let eff = tree
         .resolve(host, endpoint)
         .map_err(|_| HaloError::not_found())?;
-    let EffectiveSettings::Ssh(ssh) = &eff.settings else {
-        return Err(HaloError::invalid(
-            "Only SSH connections can be opened so far.",
-        ));
-    };
     let address = eff.address.value.trim().to_owned();
     if address.is_empty() {
         return Err(HaloError::new(
@@ -451,6 +446,20 @@ fn resolve_target(
             false,
         ));
     }
+    Ok((eff, address))
+}
+
+/// Resolves one SSH connection into a session target. Runs under the core lock.
+fn resolve_target(
+    tree: &Tree,
+    credentials: &std::collections::BTreeMap<Uuid, Credential>,
+    host: Uuid,
+    endpoint: Uuid,
+) -> Result<SshTarget, HaloError> {
+    let (eff, address) = openable(tree, host, endpoint)?;
+    let EffectiveSettings::Ssh(ssh) = &eff.settings else {
+        return Err(HaloError::invalid("This isn't an SSH connection."));
+    };
     let cred = match eff.credential.value {
         CredRef::Saved(id) => credentials.get(&id),
         _ => None,
@@ -490,7 +499,7 @@ impl CoreEnv {
     }
 }
 
-fn env_error(e: HaloError) -> EnvError {
+pub(crate) fn env_error(e: HaloError) -> EnvError {
     match e.kind() {
         ErrorKind::Locked => EnvError::Locked,
         _ => EnvError::Other(e.to_string()),
@@ -550,7 +559,7 @@ impl SshEnvironment for CoreEnv {
 /// - a key passphrase updates the host's or connection's own key credential.
 ///
 /// A folder's credential is never changed.
-fn save_typed(
+pub(crate) fn save_typed(
     repo: &mut halo_core_store::Repository,
     tree: &mut Tree,
     credentials: &mut std::collections::BTreeMap<Uuid, Credential>,
@@ -577,7 +586,11 @@ fn save_typed(
             }
             let credential = Credential {
                 id: Uuid::new_v4(),
-                name: format!("{username}@{}", eff.address.value.trim()),
+                name: if username.is_empty() {
+                    format!("Password for {}", eff.address.value.trim())
+                } else {
+                    format!("{username}@{}", eff.address.value.trim())
+                },
                 username,
                 domain: None,
                 secret: CredentialSecret::Password {
```

- [ ] **Step 3: The C interface.** Create `crates/ffi/include/halo_fb.h`:

```c
// Zero-copy access to a graphical session's framebuffer, for the Metal view.
// Implemented in crates/ffi/src/fb.rs. Pixels are BGRA8, rows `stride` bytes
// apart, at a page-aligned `ptr` valid until the epoch after it is
// acknowledged.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct HaloFbHandle HaloFbHandle;

typedef struct {
    uint8_t *ptr;
    uint32_t width, height, stride;
    size_t len;
    uint64_t epoch;
} HaloFb;

typedef struct {
    uint32_t x, y, w, h;
} HaloRect;

// Locks the pixels and takes the damage since the last call (at most `max`
// rects; more become one bounding box). False if an argument is null.
bool halo_fb_lock(HaloFbHandle *h, HaloFb *out, HaloRect *rects, uint32_t max, uint32_t *n);
// Ends a lock; callable from any thread.
void halo_fb_unlock(HaloFbHandle *h);
// The UI now draws from `epoch`; older memory can go.
void halo_fb_ack_epoch(HaloFbHandle *h, uint64_t epoch);
// Frees the handle from framebuffer_handle(); call exactly once.
void halo_fb_release(HaloFbHandle *h);
```

Create `crates/ffi/src/fb.rs` (its test calls the functions as Swift does, with a handle that went through `u64`, and unlocks from another thread):

```rust
//! The C interface the Metal view uses to read a session's framebuffer
//! without copying (`include/halo_fb.h`). A handle is an owned
//! `Arc<Framebuffer>` from `GraphicalSession::framebuffer_handle`; Swift
//! passes it back to `halo_fb_release` exactly once.

use std::sync::Arc;

use halo_framebuffer::Framebuffer;

/// Opaque to C.
pub struct HaloFbHandle(Arc<Framebuffer>);

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HaloFb {
    pub ptr: *mut u8,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub len: usize,
    pub epoch: u64,
}

impl Default for HaloFb {
    fn default() -> Self {
        Self {
            ptr: std::ptr::null_mut(),
            width: 0,
            height: 0,
            stride: 0,
            len: 0,
            epoch: 0,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HaloRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// A new owned handle, as a `u64` for UniFFI.
pub(crate) fn new_handle(fb: Arc<Framebuffer>) -> u64 {
    Box::into_raw(Box::new(HaloFbHandle(fb))) as usize as u64
}

/// Locks the pixels for the GPU and takes the damage since the last call:
/// at most `max` rects into `rects`, their count into `n` (more become one
/// bounding box). Waits only for a decoder's brief write. Returns false (and
/// locks nothing) if an argument is null. Pair with `halo_fb_unlock`.
///
/// # Safety
/// `h` is a live handle; `out` and `n` are writable; `rects` has room for `max`.
#[no_mangle]
pub unsafe extern "C" fn halo_fb_lock(
    h: *mut HaloFbHandle,
    out: *mut HaloFb,
    rects: *mut HaloRect,
    max: u32,
    n: *mut u32,
) -> bool {
    if h.is_null() || out.is_null() || n.is_null() || (rects.is_null() && max > 0) {
        return false;
    }
    let fb = &(*h).0;
    let (snap, damage) = fb.lock(max as usize);
    *out = HaloFb {
        ptr: snap.ptr,
        width: snap.width,
        height: snap.height,
        stride: snap.stride as u32,
        len: snap.len,
        epoch: snap.epoch,
    };
    let count = damage.len().min(max as usize);
    for (i, r) in damage.iter().take(count).enumerate() {
        *rects.add(i) = HaloRect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: r.h,
        };
    }
    *n = count as u32;
    true
}

/// Ends a lock. Callable from any thread (a Metal completion handler).
///
/// # Safety
/// `h` is a live handle, locked by `halo_fb_lock`.
#[no_mangle]
pub unsafe extern "C" fn halo_fb_unlock(h: *mut HaloFbHandle) {
    if let Some(h) = h.as_ref() {
        h.0.unlock();
    }
}

/// The UI now draws from `epoch`: memory from older sizes can go.
///
/// # Safety
/// `h` is a live handle.
#[no_mangle]
pub unsafe extern "C" fn halo_fb_ack_epoch(h: *mut HaloFbHandle, epoch: u64) {
    if let Some(h) = h.as_ref() {
        h.0.ack_epoch(epoch);
    }
}

/// Frees the handle. The framebuffer itself lives while its session does.
///
/// # Safety
/// `h` came from `framebuffer_handle` and is released exactly once.
#[no_mangle]
pub unsafe extern "C" fn halo_fb_release(h: *mut HaloFbHandle) {
    if !h.is_null() {
        drop(Box::from_raw(h));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use halo_framebuffer::Rect;

    use super::*;

    /// Calls the C functions as Swift does, with a handle that went through `u64`.
    #[test]
    fn the_c_interface_locks_reports_damage_and_follows_epochs() {
        let fb = Arc::new(Framebuffer::new(64, 32));
        let h = new_handle(fb.clone()) as usize as *mut HaloFbHandle;
        let mut out = HaloFb::default();
        let mut rects = [HaloRect::default(); 4];
        let mut n = 0u32;
        unsafe {
            assert!(halo_fb_lock(h, &mut out, rects.as_mut_ptr(), 4, &mut n));
            assert_eq!((out.width, out.height, out.epoch), (64, 32, 1));
            assert_eq!(out.stride % 256, 0);
            assert_eq!(out.ptr as usize % halo_framebuffer::page_size(), 0);
            assert_eq!(n, 1, "a new framebuffer is all damaged");
            assert_eq!(
                rects[0],
                HaloRect {
                    x: 0,
                    y: 0,
                    w: 64,
                    h: 32
                }
            );
            // Unlocked from another thread, as a completion handler does.
            let raw = h as usize;
            std::thread::spawn(move || halo_fb_unlock(raw as *mut HaloFbHandle))
                .join()
                .unwrap();
        }
        fb.write(|p| p.fill(Rect::new(1, 2, 3, 4), [9, 9, 9, 255]));
        fb.resize(10, 10);
        unsafe {
            assert!(halo_fb_lock(h, &mut out, rects.as_mut_ptr(), 4, &mut n));
            assert_eq!((out.width, out.epoch, n), (10, 2, 1));
            halo_fb_unlock(h);
            assert_eq!(fb.retired_count(), 1);
            halo_fb_ack_epoch(h, 2);
            assert_eq!(fb.retired_count(), 0);
            assert!(!halo_fb_lock(h, &mut out, std::ptr::null_mut(), 4, &mut n));
            halo_fb_release(h);
        }
        assert_eq!(
            Arc::strong_count(&fb),
            1,
            "release dropped the handle's Arc"
        );
        // The framebuffer isn't left locked.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            fb.write(|_| ());
            tx.send(()).unwrap();
        });
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
    }
}
```

- [ ] **Step 4: The session object.** Create `crates/ffi/src/graphical.rs` (tests: protocol checks, Screen Sharing end to end with a saved password and the first frame read through the C interface, and a typed VNC password saved as a credential):

```rust
use std::sync::{Arc, Weak};

use halo_core_model::{
    ArdAuthMode, CredRef, Credential, CredentialSecret, EffectiveSettings, InsecureKind, Protocol,
    Tree,
};
use halo_framebuffer::Framebuffer;
use halo_proto_ssh::Typed;
use halo_session as hs;
use halo_session::{EnvError, SaveOffer, VncCredential, VncEnvironment, VncTarget};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::HaloError;
use crate::halo_core::{ChangeSet, HaloCore};
use crate::session::{
    env_error, host_of, is_password, openable, own_credential, save_typed, CredentialAnswer,
    SessionEvent,
};
use crate::tree::parse_id;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

/// Keyboard and pointer input for a graphical session.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum InputEvent {
    /// A USB HID usage (keyboard page).
    Key {
        usage: u32,
        down: bool,
    },
    /// Typed text, sent as key presses.
    Text {
        text: String,
    },
    /// In framebuffer pixels.
    PointerMove {
        x: u32,
        y: u32,
    },
    Button {
        button: MouseButton,
        down: bool,
    },
    /// In points; positive `dy` scrolls down.
    Scroll {
        dx: f32,
        dy: f32,
    },
}

impl From<InputEvent> for hs::InputEvent {
    fn from(e: InputEvent) -> Self {
        match e {
            InputEvent::Key { usage, down } => Self::Key { usage, down },
            InputEvent::Text { text } => Self::Text { text },
            InputEvent::PointerMove { x, y } => Self::PointerMove { x, y },
            InputEvent::Button { button, down } => Self::Button {
                button: match button {
                    MouseButton::Left => hs::MouseButton::Left,
                    MouseButton::Middle => hs::MouseButton::Middle,
                    MouseButton::Right => hs::MouseButton::Right,
                    MouseButton::Back => hs::MouseButton::Back,
                    MouseButton::Forward => hs::MouseButton::Forward,
                },
                down,
            },
            InputEvent::Scroll { dx, dy } => Self::Scroll { dx, dy },
        }
    }
}

/// One open VNC or Screen Sharing session. Dropping it closes the connection.
#[derive(uniffi::Object)]
pub struct GraphicalSession {
    handle: hs::SessionHandle,
    fb: Arc<Framebuffer>,
}

#[uniffi::export]
impl GraphicalSession {
    /// The next event. After `Closed`, returns `Closed` again forever.
    pub async fn next_event(&self) -> SessionEvent {
        self.handle.next_event().await.into()
    }

    /// Answers a trust or insecure-connection prompt.
    pub fn answer_trust(&self, prompt_id: u64, trust: bool) {
        self.handle.answer_trust(prompt_id, trust);
    }

    /// `None` cancels the prompt.
    pub fn answer_credential(&self, prompt_id: u64, answer: Option<CredentialAnswer>) {
        self.handle.answer_credential(
            prompt_id,
            answer.map(|a| hs::CredentialAnswer {
                username: a.username,
                secret: Zeroizing::new(a.secret),
                save: a.save,
            }),
        );
    }

    /// Skips the wait before the next reconnect attempt.
    pub fn reconnect(&self) {
        self.handle.reconnect();
    }

    pub fn close(&self) {
        self.handle.close();
    }

    pub fn input(&self, event: InputEvent) {
        self.handle.input(event.into());
    }

    pub fn send_clipboard(&self, text: String) {
        self.handle.send_clipboard(text);
    }

    /// Asks the remote desktop for this size in pixels (if it supports it).
    pub fn request_size(&self, width: u32, height: u32) {
        self.handle.request_size(width, height);
    }

    /// An owned `HaloFbHandle *` for `halo_fb_lock` and friends. Each call
    /// returns a new handle; pass each to `halo_fb_release` exactly once.
    pub fn framebuffer_handle(&self) -> u64 {
        crate::fb::new_handle(self.fb.clone())
    }
}

fn vnc_credential(c: &Credential) -> Option<VncCredential> {
    match &c.secret {
        CredentialSecret::Password { password } => Some(VncCredential {
            username: c.username.clone(),
            password: Zeroizing::new(password.expose().to_owned()),
        }),
        CredentialSecret::SshKey { .. } => None,
    }
}

/// Resolves one VNC or Screen Sharing connection. Runs under the core lock.
fn resolve_target(
    tree: &Tree,
    credentials: &std::collections::BTreeMap<Uuid, Credential>,
    host: Uuid,
    endpoint: Uuid,
) -> Result<(VncTarget, Protocol), HaloError> {
    let (eff, address) = openable(tree, host, endpoint)?;
    let (kind, sign_in, view_only, protocol) = match &eff.settings {
        EffectiveSettings::Vnc(v) => (
            hs::VncKind::Vnc,
            hs::VncSignIn::VncPassword,
            v.view_only.value,
            Protocol::Vnc,
        ),
        EffectiveSettings::ScreenSharing(s) => (
            hs::VncKind::ScreenSharing,
            match s.auth_mode.value {
                ArdAuthMode::ArdUser => hs::VncSignIn::MacUser,
                ArdAuthMode::VncPassword => hs::VncSignIn::VncPassword,
            },
            false,
            Protocol::ScreenSharing,
        ),
        _ => {
            return Err(HaloError::invalid(
                "This isn't a VNC or Screen Sharing connection.",
            ))
        }
    };
    let cred = match eff.credential.value {
        CredRef::Saved(id) => credentials.get(&id),
        _ => None,
    };
    let own = own_credential(eff.credential.origin, eff.credential.value)
        .and_then(|id| credentials.get(&id));
    Ok((
        VncTarget {
            host: address,
            port: eff.port.value,
            kind,
            sign_in,
            view_only,
            credential: cred.and_then(vnc_credential),
            save: SaveOffer {
                can_save: true,
                replaces: is_password(own),
            },
        },
        protocol,
    ))
}

/// The vault as one graphical session sees it.
struct GraphicalEnv {
    core: Weak<HaloCore>,
    host: Uuid,
    endpoint: Uuid,
    protocol: Protocol,
}

impl GraphicalEnv {
    fn core(&self) -> Result<Arc<HaloCore>, EnvError> {
        self.core
            .upgrade()
            .ok_or_else(|| EnvError::Other("Halo has closed.".into()))
    }
}

fn store_kind(kind: hs::InsecureKind) -> InsecureKind {
    match kind {
        hs::InsecureKind::Unencrypted => InsecureKind::Unencrypted,
        hs::InsecureKind::NoPassword => InsecureKind::NoPassword,
    }
}

impl VncEnvironment for GraphicalEnv {
    fn resolve(&self) -> Result<VncTarget, EnvError> {
        self.core()?
            .read(|tree, creds| resolve_target(tree, creds, self.host, self.endpoint))
            .map(|(target, _)| target)
            .map_err(env_error)
    }

    fn insecure_acked(
        &self,
        host: &str,
        port: u16,
        kind: hs::InsecureKind,
    ) -> Result<bool, EnvError> {
        self.core()?
            .with_repo(|repo, now| {
                repo.find_insecure_ack(host, port, store_kind(kind), now)
                    .map_err(HaloError::from_repo)
            })
            .map(|a| a.is_some())
            .map_err(env_error)
    }

    fn ack_insecure(&self, host: &str, port: u16, kind: hs::InsecureKind) -> Result<(), EnvError> {
        let protocol = self.protocol;
        self.core()?
            .with_repo(|repo, now| {
                repo.ack_insecure(host, port, protocol, store_kind(kind), now)
                    .map(|_| ())
                    .map_err(HaloError::from_repo)
            })
            .map_err(env_error)
    }

    fn save_typed(&self, typed: &VncCredential) -> Result<(), EnvError> {
        let (host, endpoint) = (self.host, self.endpoint);
        let typed = Typed::Password {
            username: typed.username.clone(),
            password: typed.password.clone(),
        };
        self.core()?
            .write(move |repo, tree, credentials, now| {
                save_typed(repo, tree, credentials, host, endpoint, typed, now)?;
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

#[uniffi::export]
impl HaloCore {
    /// Opens a VNC or Screen Sharing connection by its endpoint id. The first
    /// event is `State { Connecting }`; `DesktopResized` follows sign-in.
    pub fn open_graphical(
        self: Arc<Self>,
        endpoint_id: String,
    ) -> Result<Arc<GraphicalSession>, HaloError> {
        let endpoint = parse_id(&endpoint_id)?;
        let (host, protocol) = self.read(|tree, creds| {
            let host = host_of(tree, endpoint).ok_or_else(HaloError::not_found)?;
            let (_, protocol) = resolve_target(tree, creds, host, endpoint)?;
            Ok((host, protocol))
        })?;
        let env = Arc::new(GraphicalEnv {
            core: Arc::downgrade(&self),
            host,
            endpoint,
            protocol,
        });
        let fb = Arc::new(Framebuffer::new(1, 1));
        let handle = self
            .session_manager()?
            .open(hs::VncDriver::new(env, fb.clone()), hs::TermSize::DEFAULT);
        Ok(Arc::new(GraphicalSession { handle, fb }))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use halo_core_model::{Endpoint, Inheritable, Node, ProtocolSettings, SecretText};
    use halo_vnc_testserver::{TestVncConfig, TestVncServer};

    use super::*;
    use crate::error::ErrorKind;
    use crate::fb::{halo_fb_lock, halo_fb_release, halo_fb_unlock, HaloFb, HaloRect};
    use crate::halo_core::unlocked_test_core;
    use crate::session::SessionState;

    /// A host at 127.0.0.1:`port` with one connection of `protocol`, using
    /// `credential` if given.
    fn add_host(
        core: &HaloCore,
        port: u16,
        protocol: Protocol,
        credential: Option<Credential>,
    ) -> (Uuid, Uuid) {
        core.write(move |repo, tree, creds, now| {
            let mut node = Node::new_host("mac", None, "a", "127.0.0.1");
            let host = node.as_host_mut().unwrap();
            if let Some(c) = credential {
                repo.save_credential(&c, now).unwrap();
                host.credential = CredRef::Saved(c.id);
                creds.insert(c.id, c);
            }
            let mut ep = Endpoint::new(ProtocolSettings::new_default(protocol));
            ep.port = Inheritable::Value(port);
            let endpoint = host.add_endpoint(ep);
            repo.save_node(&node, now).unwrap();
            let ids = (node.id, endpoint);
            tree.upsert(node);
            Ok((ids, ChangeSet::default()))
        })
        .unwrap()
    }

    async fn next(s: &GraphicalSession) -> SessionEvent {
        loop {
            match tokio::time::timeout(Duration::from_secs(10), s.next_event())
                .await
                .expect("an event in time")
            {
                SessionEvent::Cursor { .. }
                | SessionEvent::State {
                    state: SessionState::Connecting | SessionState::Authenticating,
                } => continue,
                e => return e,
            }
        }
    }

    #[test]
    fn open_graphical_refuses_other_protocols() {
        let (_d, core) = unlocked_test_core();
        let (_, ssh) = add_host(&core, 22, Protocol::Ssh, None);
        let err = core.clone().open_graphical(ssh.to_string()).err().unwrap();
        assert_eq!(err.kind(), ErrorKind::Invalid);
        let (_, vnc) = add_host(&core, 5900, Protocol::Vnc, None);
        let err = core
            .clone()
            .open_ssh(vnc.to_string(), 80, 24)
            .err()
            .unwrap();
        assert_eq!(err.kind(), ErrorKind::Invalid);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn screen_sharing_end_to_end_with_a_saved_password_and_the_framebuffer() {
        let server = TestVncServer::start(TestVncConfig::default()).await;
        let (_d, core) = unlocked_test_core();
        let saved = Credential {
            id: Uuid::new_v4(),
            name: "mac".into(),
            username: "halo".into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new("halo-test"),
            },
        };
        let (_, endpoint) = add_host(&core, server.port(), Protocol::ScreenSharing, Some(saved));
        let s = core.clone().open_graphical(endpoint.to_string()).unwrap();

        let SessionEvent::InsecurePrompt {
            prompt_id, kind, ..
        } = next(&s).await
        else {
            panic!("expected the unencrypted prompt");
        };
        assert_eq!(kind, crate::session::InsecureKind::Unencrypted);
        s.answer_trust(prompt_id, true);
        assert_eq!(
            next(&s).await,
            SessionEvent::State {
                state: SessionState::Connected
            }
        );
        assert_eq!(
            next(&s).await,
            SessionEvent::DesktopResized {
                width: 320,
                height: 200
            }
        );
        let acked = core
            .with_repo(|repo, now| {
                repo.find_insecure_ack("127.0.0.1", server.port(), InsecureKind::Unencrypted, now)
                    .map_err(HaloError::from_repo)
            })
            .unwrap();
        assert_eq!(acked.unwrap().protocol, Protocol::ScreenSharing);

        // The first frame arrives through the C interface.
        let h = s.framebuffer_handle() as usize as *mut crate::fb::HaloFbHandle;
        let (_, _, want) = server.frame();
        let mut matched = false;
        for _ in 0..200 {
            let mut fb = HaloFb::default();
            let mut rects = [HaloRect::default(); 8];
            let mut n = 0;
            unsafe {
                assert!(halo_fb_lock(h, &mut fb, rects.as_mut_ptr(), 8, &mut n));
                let px = std::slice::from_raw_parts(fb.ptr, fb.len);
                let row = 7usize;
                let at = |x: usize| &px[row * fb.stride as usize + x * 4..][..3];
                matched =
                    fb.width == 320 && (0..320).all(|x| at(x) == &want[(row * 320 + x) * 4..][..3]);
                halo_fb_unlock(h);
            }
            if matched {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        unsafe { halo_fb_release(h) };
        assert!(matched, "row 7 of the test pattern");

        s.input(InputEvent::Key {
            usage: 0x04,
            down: true,
        });
        for _ in 0..200 {
            if !server.log().keys.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(server.log().keys, vec![(true, 0x61)]);
        s.close();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_typed_vnc_password_is_saved_as_a_credential() {
        let server = TestVncServer::start(TestVncConfig::default()).await;
        let (_d, core) = unlocked_test_core();
        let (host, endpoint) = add_host(&core, server.port(), Protocol::Vnc, None);
        core.with_repo(|repo, now| {
            repo.ack_insecure(
                "127.0.0.1",
                server.port(),
                Protocol::Vnc,
                InsecureKind::Unencrypted,
                now,
            )
            .map_err(HaloError::from_repo)
        })
        .unwrap();
        let s = core.clone().open_graphical(endpoint.to_string()).unwrap();
        let SessionEvent::CredentialPrompt {
            prompt_id, kind, ..
        } = next(&s).await
        else {
            panic!("expected a password prompt");
        };
        assert_eq!(
            kind,
            crate::session::CredentialPromptKind::PasswordOnly { max_len: Some(8) }
        );
        s.answer_credential(
            prompt_id,
            Some(CredentialAnswer {
                username: String::new(),
                secret: "halotest".into(),
                save: true,
            }),
        );
        assert_eq!(
            next(&s).await,
            SessionEvent::State {
                state: SessionState::Connected
            }
        );
        let (name, pw) = core
            .read(|tree, creds| {
                let CredRef::Saved(id) = tree.get(host).unwrap().as_host().unwrap().credential
                else {
                    panic!("no credential set on the host");
                };
                let c = &creds[&id];
                let CredentialSecret::Password { password } = &c.secret else {
                    panic!("not a password");
                };
                Ok((c.name.clone(), password.expose().to_owned()))
            })
            .unwrap();
        assert_eq!(name, "Password for 127.0.0.1");
        assert_eq!(pw, "halotest");
        s.close();
    }
}
```

- [ ] **Step 5: Run the tests, then the gate.**

Run: `cargo test -p halo-ffi`
Expected: all pass, including `the_c_interface_locks_reports_damage_and_follows_epochs` and `screen_sharing_end_to_end_with_a_saved_password_and_the_framebuffer`. Then the full gate: 310 tests pass.

- [ ] **Step 6: Commit.**
```bash
git add Cargo.lock crates/ffi
git commit -m "feat(ffi): GraphicalSession, open_graphical and the framebuffer C interface"
```

---

### Task 11: XCFramework header, Swift updates, API record, CI and docs

**Files:**
- Modify: `scripts/build-xcframework.sh`, `app/Halo/Sessions/SessionTab.swift`, `app/Halo/Sessions/SessionPromptSheet.swift`, `.gitea/workflows/ci.yml`, `docs/superpowers/2026-10-20-core-foundation-followups.md`, `docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md`
- Create: `app/HaloTests/FramebufferInterfaceTests.swift`, `docs/superpowers/plans/2026-10-23-halo-ffi-vnc-swift-api.txt`

**Interfaces:**
- **Produces:** `halo_fb.h` in the `halo_ffiFFI` module, so Swift calls `halo_fb_*` after `import halo_ffiFFI`; the generated Swift API record for Plan D2; and a CI `apple` job that builds `test-vncd` (D2 starts it).

- [ ] **Step 1: Put the header in the XCFramework.** Apply to `scripts/build-xcframework.sh`:

```diff
diff --git a/scripts/build-xcframework.sh b/scripts/build-xcframework.sh
index e216e68..2acb160 100755
--- a/scripts/build-xcframework.sh
+++ b/scripts/build-xcframework.sh
@@ -20,6 +20,10 @@ cargo run --locked --release -q -p halo-ffi --bin uniffi-bindgen -- generate \
 cp $out/gen/halo_ffiFFI.h $out/headers/
 # Xcode looks for module.modulemap inside each slice's Headers.
 cp $out/gen/halo_ffiFFI.modulemap $out/headers/module.modulemap
+# The framebuffer's C interface (crates/ffi/src/fb.rs) joins the same module.
+cp crates/ffi/include/halo_fb.h $out/headers/
+perl -0pi -e 's/(header "halo_ffiFFI.h"\n)/$1    header "halo_fb.h"\n/' $out/headers/module.modulemap
+grep -q 'header "halo_fb.h"' $out/headers/module.modulemap || { echo "halo_fb.h missing from the modulemap"; exit 1; }
 lipo -create target/aarch64-apple-darwin/release/$lib target/x86_64-apple-darwin/release/$lib \
   -output $out/macos/$lib
 xcodebuild -create-xcframework \
```

Run: `scripts/build-xcframework.sh`
Expected: it ends with `built …/HaloCore.xcframework`, and `target/xcframework/headers/module.modulemap` lists `header "halo_fb.h"` after `header "halo_ffiFFI.h"`.

- [ ] **Step 2: Keep the app building.** The new `SessionEvent` cases and `CredentialPromptKind.passwordOnly` break two exhaustive switches. Terminal tabs never see graphical events; the password-only prompt is ready for D2. Apply to `app/Halo/Sessions/SessionTab.swift` and `app/Halo/Sessions/SessionPromptSheet.swift`:

```diff
diff --git a/app/Halo/Sessions/SessionTab.swift b/app/Halo/Sessions/SessionTab.swift
index b9d0d0c..7a9bbd8 100644
--- a/app/Halo/Sessions/SessionTab.swift
+++ b/app/Halo/Sessions/SessionTab.swift
@@ -86,6 +86,8 @@ final class SessionTab: Identifiable {
             prompt = .kbd(promptId: id, name: name, instructions: instructions, prompts: prompts)
         case .notice(let message):
             notice = message
+        case .insecurePrompt, .desktopResized, .cursor, .clipboard, .bell:
+            break // Graphical sessions only; terminal tabs never see these.
         case .closed(let reason):
             prompt = nil
             session = nil
```

```diff
diff --git a/app/Halo/Sessions/SessionPromptSheet.swift b/app/Halo/Sessions/SessionPromptSheet.swift
index 8bfc5cd..e6b63e2 100644
--- a/app/Halo/Sessions/SessionPromptSheet.swift
+++ b/app/Halo/Sessions/SessionPromptSheet.swift
@@ -106,6 +106,11 @@ struct CredentialPromptView: View {
         return false
     }
 
+    private var needsUsername: Bool {
+        if case .usernamePassword = kind { return true }
+        return false
+    }
+
     var body: some View {
         Form {
             if reason == .rejected {
@@ -129,6 +134,14 @@ struct CredentialPromptView: View {
                     Text("The key \u{201C}\(keyName)\u{201D} is encrypted.")
                     SecureField("Passphrase", text: $secret)
                         .accessibilityIdentifier("promptSecret")
+                case .passwordOnly(let maxLen):
+                    SecureField("Password", text: $secret)
+                        .accessibilityIdentifier("promptSecret")
+                    if let maxLen {
+                        Text("Only the first \(maxLen) characters are used.")
+                            .font(.footnote)
+                            .foregroundStyle(.secondary)
+                    }
                 }
                 if canSave {
                     Toggle(saveLabel, isOn: $save).accessibilityIdentifier("promptSave")
@@ -147,7 +160,7 @@ struct CredentialPromptView: View {
             }
             ToolbarItem(placement: .confirmationAction) {
                 Button("Connect", action: connect)
-                    .disabled(secret.isEmpty || (!isPassphrase && username.isEmpty))
+                    .disabled(secret.isEmpty || (needsUsername && username.isEmpty))
                     .accessibilityIdentifier("promptConnect")
             }
         }
```

Create `app/HaloTests/FramebufferInterfaceTests.swift`:

```swift
import XCTest
import halo_ffiFFI

/// The framebuffer's C interface (halo_fb.h) is visible to Swift and linked.
final class FramebufferInterfaceTests: XCTestCase {
    func testNullArgumentsAreRefused() {
        var fb = HaloFb()
        var count: UInt32 = 0
        XCTAssertFalse(halo_fb_lock(nil, &fb, nil, 0, &count))
        XCTAssertNil(fb.ptr)
        halo_fb_unlock(nil)
        halo_fb_ack_epoch(nil, 1)
        halo_fb_release(nil)
    }
}
```

- [ ] **Step 3: Build and test the app.**

Run:
```bash
xcodegen generate --spec app/project.yml
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
```
Expected: both builds succeed with no `warning:` or `error:` lines from `app/Halo/`, and the macOS unit tests pass: 58 tests, 1 skipped (the live SSH sign-in test skips unless `test-sshd` is listening on 127.0.0.1:2222).

- [ ] **Step 4: Record the Swift API for Plan D2.**

Run:
```bash
grep -nE "^(public |open )?(func|class|struct|enum|protocol|extension|init)|^\s+(public )?(func|var|let|case|init)" app/Generated/halo_ffi.swift \
  | grep -iE "GraphicalSession|openGraphical|InputEvent|MouseButton|InsecureKind|insecurePrompt|desktopResized|cursor|clipboard|bell|passwordOnly|framebufferHandle|requestSize|sendClipboard|func input" \
  | grep -v FfiConverter > docs/superpowers/plans/2026-10-23-halo-ffi-vnc-swift-api.txt
wc -l < docs/superpowers/plans/2026-10-23-halo-ffi-vnc-swift-api.txt
```
Expected: about 30 lines, including `func openGraphical(endpointId: String) throws  -> GraphicalSession` and `func framebufferHandle()  -> UInt64`. If either is missing, fix the `grep`; don't hand-edit the result.

- [ ] **Step 5: CI.** Apply to `.gitea/workflows/ci.yml`:

```diff
diff --git a/.gitea/workflows/ci.yml b/.gitea/workflows/ci.yml
index 1516c31..88a03ca 100644
--- a/.gitea/workflows/ci.yml
+++ b/.gitea/workflows/ci.yml
@@ -42,10 +42,10 @@ jobs:
           key: apple-${{ hashFiles('Cargo.lock') }}
       - name: Build XCFramework
         run: scripts/build-xcframework.sh
-      - name: Build test-sshd
+      - name: Build test-sshd and test-vncd
         run: |
           export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
-          cargo build --locked -p halo-ssh-testserver --bin test-sshd
+          cargo build --locked -p halo-ssh-testserver --bin test-sshd -p halo-vnc-testserver --bin test-vncd
       - name: Start test-sshd
         # UI and session tests sign in to it on 127.0.0.1:2222 (the simulator shares this network).
         run: |
```

- [ ] **Step 6: Docs.**
  - **The follow-ups file:** apply

```diff
diff --git a/docs/superpowers/2026-10-20-core-foundation-followups.md b/docs/superpowers/2026-10-20-core-foundation-followups.md
index 24f0c2b..b2e6816 100644
--- a/docs/superpowers/2026-10-20-core-foundation-followups.md
+++ b/docs/superpowers/2026-10-20-core-foundation-followups.md
@@ -8,7 +8,7 @@ These were found by the per-task and whole-branch reviews of `feat/core-foundati
 - **Restore vs sync state.** `restore_snapshot` brings back old `remote_version` values and an old outbox. Decide how restore interacts with the next pull. Also take a "pre-restore" snapshot before replacing the database.
 - **Breaking cycles.** Nodes whose parents form a loop show neither as root children nor as orphans. The merge must break cycles as the spec (§3) describes, and the UI should show any that remain under "Unfiled".
 - **Remote apply path.** `put_local` always adds the record to the outbox. Applying remote records needs a path that doesn't.
-- **Purge Trash after 30 days**. Sync `KnownHost` records (stored since Plan C1) and add `PinnedCert`.
+- **Purge Trash after 30 days**. Sync `KnownHost` and `InsecureAck` records (stored since Plans C1 and D1) and add `PinnedCert`.
 
 ## Before the App Shell plan exposes vault creation
 - **Header MAC.** Authenticate the whole header, not just the wraps. Today tampering can't downgrade or bypass anything, but a MAC would detect it directly.
```

  - **The VNC spec:** add `## 13. Changes made while planning D1` at the end, listing this plan's "Deviations from the spec" bullets word for word:

```diff
diff --git a/docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md b/docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md
index 5a5b8cd..1471253 100644
--- a/docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md
+++ b/docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md
@@ -331,3 +331,17 @@ The `CloseReason` cases are reused:
   - UI tests, CI starting `test-vncd`, and the manual checklist.
 
 Each plan is written from code that has already been drafted and verified, then replayed task by task, as C1 and C2 were.
+
+## 13. Changes made while planning D1
+
+- **No `GraphicalDriver`.** `VncDriver::new(env, fb)` takes the session's `Arc<Framebuffer>`, and the FFI keeps the same `Arc` for `framebuffer_handle`. The `Driver` trait is unchanged: `Writer` gains default no-op `input`, `send_clipboard` and `request_size`, and `ReadEvent::Event` passes graphical events through to the UI.
+- **No initial size.** `open_graphical(endpoint_id)` takes no width or height. The framebuffer starts at 1×1 and takes the server's size at sign-in, and `DesktopResized` is the first event after `Connected`. The app then calls `request_size`. The session asks again after each reconnect, and the client holds a size asked for before the server has shown ExtendedDesktopSize support, sending it once support appears.
+- **TCP keepalive instead of a 30 s silence timeout.** An idle desktop legitimately sends nothing while a request is outstanding, so a dead connection is found by TCP keepalive (30 s idle, then 3 probes 10 s apart).
+- **Pointer coalescing moves to the app (D2).** Rust sends every `PointerMove` it gets; the app limits moves to 120 per second.
+- **Framebuffer API.** `write(|pixels| …)` with `put_bgrx`, `fill` and `copy_rect` replaces `write(batch)` and `copy_rect(src, dst)`. `lock(max)` returns the damage, replacing `take_damage`. There's no "UI waiting" flag, because each write holds the lock for one rectangle only.
+- **The C interface lives in `ffi`** (`crates/ffi/src/fb.rs`, header `crates/ffi/include/halo_fb.h`, added to the XCFramework's module map), so the `framebuffer` crate stays free of FFI concerns.
+- **`proto-vnc` layout.** The decoders are in one `decode.rs`, the handshake is in `client.rs`, and errors are in `error.rs`.
+- **Sign-in retries reconnect.** A VNC server closes the connection after a failed sign-in, so every retry opens a new connection, and no socket is held open while a prompt waits for the user.
+- **Declining an insecure prompt** closes with `TrustRejected`, as declining a host key does.
+- **View-only is enforced in Rust:** input and clipboard are dropped before they reach the writer. Screen Sharing has no view-only setting in the model, so it's VNC only.
+- **A saved VNC password** becomes a password credential named "Password for <address>" with an empty user name.
```

- [ ] **Step 7: Run the Rust gate one last time and commit.**

Run: the full gate (310 tests).
```bash
git add scripts app/Halo app/HaloTests .gitea/workflows/ci.yml docs/superpowers
git commit -m "chore: halo_fb.h in the XCFramework, Swift API record for D2, CI builds test-vncd"
```

---

## Spec coverage (D1)

| Spec | Where |
|---|---|
| §3 Framebuffer: page-aligned BGRA, 256-byte stride, damage merging and the 32-rect collapse, raw lock, epochs | Task 2 |
| §3 C interface: `halo_fb_lock/unlock/ack_epoch/release`, `framebuffer_handle` | Tasks 10, 11 |
| §4 Connect: 15 s timeouts, `RFB 003.008` even to `003.889` | Task 7 |
| §4 Security by protocol; type 30 (key length from the wire, left padding, AES-128-ECB, random filler); type 2 (bit-reversed DES, 8-byte limit); type 1 after approval | Tasks 4, 7, 9 |
| §4 Setup: shared ClientInit, BGRX, the six encodings | Tasks 3, 7 |
| §4 Update loop: one outstanding request, persistent zlib stream, 3-byte CPIXEL, Bell, cut text, colour map ignored | Tasks 5, 7 |
| §4 Writer task; dead-connection detection | Task 7 (TCP keepalive; see Deviations) |
| §5 Session: framebuffer kept across reconnects, full update after; new events, prompts, commands, `InputEvent` | Tasks 8, 9 |
| §5 FFI: `open_graphical`, `GraphicalSession`, `open_ssh` refusing graphical endpoints | Task 10 |
| §6 `InsecureAck`: Unencrypted before sign-in, NoPassword for type 1, stored once per (host, port, kind), locked-vault reconnects | Tasks 1, 9, 10 |
| §7 `resize_to_window` (default on) and live resize via ExtendedDesktopSize | Tasks 1, 7, 9. The view and its timing are D2. |
| §8 Rust mapping: keysym table, text, modifiers, pointer mask, scroll per 10 points | Tasks 3, 9. Move coalescing is D2. |
| §8 View-only | Task 9 |
| §10 Errors: close reasons, sign-in rejection re-prompt | Tasks 7, 9 |
| §11 Rust tests: framebuffer, known-answer vectors at 4096 bits, ZRLE streams, CopyRect, keysyms, test server (both versions, types 30/2/1, pattern, ExtendedDesktopSize, cut text, cursor, drop switch, log), end to end (handshakes, first frame, resize epoch, clipboard both ways, input, reconnect, approval once, re-prompt) | Tasks 2–10 |
| §11 `test-vncd` and CI | Tasks 6, 11 (CI builds it; D2 starts it for UI tests) |
| §7, §8 Mac/iOS, §9 and the app tests | Plan D2 |

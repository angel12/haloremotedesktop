# Halo VNC and Screen Sharing — Plan D2: Swift display

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Show remote desktops in Halo's tabs:
- a Metal renderer that copies only what changed from Rust's framebuffer, follows its epochs, and draws a cursor overlay;
- one long-lived view per graphical tab, with Smart sizing, Actual size, pinch zoom, panning and live resize;
- VNC and Screen Sharing tabs in `SessionStore`, with the "isn't encrypted" prompt, the server's sign-in message, and a toolbar shell;
- Mac pointer input, limited to 120 moves a second;
- the D1 carry-overs: the server's reason on `AuthFailed`, VNC decoding off the shared session runtime, and the deferred driver fixes.

Plan D3 adds keyboard capture, iOS touch, the extra keys, Send keys, clipboard, UI tests and CI.

**Architecture:**
- **Rust (Tasks 1–2):** `CloseReason::AuthFailed` and `CredentialPrompt` carry the server's message. The VNC driver keys approvals and typed passwords by server. Each VNC connection gets a pixel thread that decodes and writes into the framebuffer, so the two-worker session runtime only moves bytes.
- **`app/Halo/Graphics/` (Tasks 3–5, 7):** pure value types (`DisplayGeometry`, `PointerThrottle`, `RemoteCursor`, `GraphicalSettings`), `FramebufferSource` over the `halo_fb_*` C interface, `FrameRenderer` (Metal, shaders compiled at run time), `MetalSessionView` (a paused `MTKView` ticked by a display link) and `GraphicalController`, which a tab owns for its whole life as it owns a `TerminalController`.
- **Sessions (Tasks 6–7):** `SessionTab` holds either a terminal or a graphical controller and a `TabSession` (SSH or graphical). `SessionStore` opens, restores and closes graphical tabs; the toolbar sits in the window toolbar on Mac and iPad and floats on iPhone.

**Tech Stack:** Swift 6 (strict concurrency), SwiftUI, MetalKit, Synchronization (`Mutex`); Rust 1.89 with tokio; UniFFI 0.32; XcodeGen.

**Spec:** `docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md` (§7, §8 Mac pointer, §9, §10, §11 app tests, §12 D2, §13), with D1's rulings in its §13.

**Builds on:** `main` at `72689cf` (Plan D1 merged as PR #5).

**Provenance:** Every code block in this plan was compiled and run before the plan was written, in a throwaway checkout of `72689cf`, then replayed task by task from this document onto a fresh checkout, with the gate after each task:
- 330 Rust tests at the end (324 before), with the Rust gate passing after Tasks 1 and 2;
- 86 macOS unit tests at the end (58 before), 2 of them skipped while neither `test-sshd` nor `test-vncd` runs;
- the macOS and iOS Simulator app builds after every task, with no warnings or errors in Halo's sources;
- the end-to-end test against `test-vncd` (Screen Sharing sign-in, the first frame and a resized frame matching the test pattern pixel for pixel) passing with `test-vncd` running;
- the unit tests on the iPhone 17 Pro simulator once at the end (86 tests, the renderer's pixel tests included);
- the regenerated Swift API record, identical to the one in the draft.

As in D1, two existing Rust tests look up `*.invalid` names and expect a DNS error. On a Mac whose resolver is slow to fail (Tailscale's, for one), they can time out after 15 s instead. If `an_unknown_name_is_a_dns_error` or `an_unknown_host_fails_without_retrying` fails that way, run the tests again; D2 doesn't touch them.

Copy code exactly. If something doesn't compile or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` before cargo. `rust-version` stays `1.89`. Swift 6 with `SWIFT_STRICT_CONCURRENCY: complete`; deployment targets iOS 26 and macOS 26. The dev Mac has Xcode 27; CI's macOS runner has Xcode 26.5 (Swift 6.3), so use no API newer than the iOS 26 / macOS 26 SDKs.
- **Rust gate** (Tasks 1 and 2): these must pass.
  - `cargo build --workspace`
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
- **App gate** (every task): run `scripts/build-xcframework.sh` first whenever the task changed Rust (Task 1), and after a fresh checkout. Then:

```bash
xcodegen generate --spec app/project.yml
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
```

  Both builds must succeed with no `warning:` or `error:` lines from `app/Halo/` (SwiftTerm's "missing creator for mutated node" warning is Xcode's, not ours). The test counts below assume neither `test-sshd` (127.0.0.1:2222) nor `test-vncd` (127.0.0.1:5900) is running; each running server turns one skip into a pass.
- **Simulators:** never run two `xcodebuild test` runs on the same simulator at once.
- **Applying diffs:** a step that says "Apply" gives a unified diff against the previous task's result. Save it to a file and run `git apply <file>`. "Create" and "Replace" give a whole file. If a diff doesn't apply cleanly, stop and report.
- **Unsafe code:** none in Swift beyond the C calls in `FramebufferSource.swift` and the test framebuffer's memory. In Rust, `proto-vnc` keeps `#![forbid(unsafe_code)]`.
- **The framebuffer lock:** `halo_fb_lock` blocks while a previous lock is out. Every successful lock gets exactly one `unlock`; the renderer skips a tick while its upload holds the lock, unlocks in the upload's completion handler, and acknowledges a new epoch after that epoch's first upload.
- **Secrets:** never print or log a password. `CredentialAnswer` holds the secret; don't dump it.
- **Test credentials:** Screen Sharing user `halo` with password `halo-test`; VNC password `halotest`. `test-vncd` binds 127.0.0.1 only.
- **Agents** never use MCP or connector tools, and never push, merge or open a PR.

## Deviations from the spec

- **`AuthFailed` carries the server's message, and so does the re-prompt.** `CloseReason::AuthFailed { message }` and a new `message` on `CredentialPrompt` keep the server's reason when it's one short, printable line (at most 120 characters). A VNC server closes the connection after a failed sign-in, so the reason usually shows on the re-prompt ("The server said …"). A reconnect that fails closes with "Sign-in to db01 failed: …".
- **Approvals and typed passwords belong to one server.** The VNC driver keys them by host and port, so editing a connection's address never carries them to another server. A saved password is read afresh for every attempt; only a typed one is kept for reconnects.
- **View-only never resizes the remote:** `request_size` is dropped like input.
- **`InsecureAck` stays keyed by host, port and kind.** The protocol isn't part of the key: Screen Sharing and VNC on one host and port are the same server.
- **A pixel thread per connection.** ZRLE inflation, framebuffer writes and the resize allocation run on a dedicated thread (`halo-vnc-pixels`), fed through a queue four items deep, instead of on the shared session runtime. The reader checks each rectangle against the size the queued work will leave, and the next update request (and the `Resized` event) waits until the update is drawn. `Authed::start` no longer resizes the framebuffer before it returns.
- **Mac pointer input comes with D2:** moves (at most 120 a second), buttons and scrolling, because the cursor overlay follows the local pointer. Keyboard capture, iOS touch and clipboard stay in D3.
- **Actual size on the Mac pans with ⌥-scroll** (plain scrolling goes to the remote), with no scroll bars. On iOS, two fingers pan and a pinch zooms in both modes; D3 makes a two-finger drag scroll the remote in trackpad mode.
- **The cursor overlay on the Mac** draws the server's shape and hides the system cursor; until the server sends a shape, the system arrow shows. iOS draws a built-in arrow, used from D3's trackpad mode. Hotspots are clamped inside the shape.
- **The Simulator copies frames.** Its Metal can't wrap memory it didn't allocate (`makeBuffer(bytesNoCopy:)` traps there), so in the Simulator the renderer copies damaged rows into a Metal buffer before the blit. Devices and Macs read Rust's memory directly, as §7 says.
- **Shaders compile at run time** (`makeLibrary(source:)`), so neither Xcode nor CI needs the separately downloaded Metal toolchain.
- **Live resize asks for the drawable's size in pixels:** at once after a session's first `DesktopResized`, and 500 ms after the last layout change (rotation included). It never asks for the same size twice in a row, and only with Smart sizing, `resize_to_window` and not view-only.
- **Full screen:** the Mac uses window full screen. On iPhone and iPad the selected remote screen fills the window (the tab strip or tab bar, sidebar, inspector and status bar hide), and full screen ends when a terminal tab is selected.
- **The toolbar shell** has the display mode (with Save as Connection Default), full screen and the view-only lock. Send keys, Paste to remote, the keyboard button and the trackpad/touch toggle arrive with D3.
- **The Metal pixel test** runs offscreen against a Swift framebuffer laid out like Rust's, so it needs no server. An end-to-end test against `test-vncd` (first frame and after a resize) skips when the server isn't running; CI starts `test-vncd` in D3.
- **Low memory on iOS:** background graphical tabs drop their textures on a memory warning, and opening a seventh graphical tab shows a notice.
- **"Save password"** labels the save toggle of a password-only (VNC) prompt, which saves on the connection, not the computer.
- **The Swift API record** no longer has line numbers, and now includes `authFailed` and `credentialPrompt`.

## Files

| File | Task | Responsibility |
|---|---|---|
| `crates/session/src/{events,driver,prompts,ssh,vnc}.rs`, `crates/ffi/src/session.rs` | 1 | The server's message on `AuthFailed` and `CredentialPrompt`; per-server approvals and typed passwords; view-only resize |
| `crates/proto-vnc/src/pixels.rs`, `client.rs` | 2 | The pixel thread and the reader that feeds it |
| `app/Halo/Graphics/DisplayGeometry.swift` | 3 | `DisplayMode`, `PixelPoint`, `DisplayGeometry` (fit, zoom, pan, point mapping) |
| `app/Halo/Graphics/PointerThrottle.swift` | 3 | 120 moves a second |
| `app/Halo/Graphics/RemoteCursor.swift` | 3 | Cursor shapes, clamped hotspots, the default arrow |
| `app/Halo/Graphics/GraphicalSettings.swift` | 3 | Scaling, resize-to-window, view-only and clipboard from the inspector model |
| `app/Halo/Graphics/FramebufferSource.swift` | 4 | `FramebufferSource`, `LockedFrame`, `HaloFramebuffer` (the C interface) |
| `app/Halo/Graphics/FrameRenderer.swift` | 4 | Damage uploads, epochs, drawing the desktop and cursor |
| `app/Halo/Graphics/MetalSessionView.swift` | 5 | The paused `MTKView`, its display link, Mac pointer events, iOS pinch and pan |
| `app/Halo/Graphics/GraphicalController.swift` | 5 | A graphical tab's view, renderer and display state; input; live resize |
| `app/Halo/Graphics/GraphicalHostView.swift` | 5 | The SwiftUI wrapper |
| `app/Halo/Sessions/TabSession.swift`, `SessionTab.swift`, `SessionStore.swift` | 6 | Graphical tabs |
| `app/Halo/Sessions/SessionPromptSheet.swift`, `TabPhase.swift` | 1, 6 | The server's message; the insecure-connection prompt |
| `app/Halo/Graphics/SessionToolbar.swift` | 7 | The toolbar shell |

---

### Task 1: VNC driver — the server's sign-in message, per-server approvals, fresh saved passwords

**Files:**
- Modify: `crates/session/src/events.rs`, `driver.rs`, `prompts.rs`, `queue.rs`, `ssh.rs`, `vnc.rs`; `crates/session/tests/ssh.rs`, `tests/vnc.rs`
- Modify: `crates/ffi/src/session.rs`
- Modify: `app/Halo/Sessions/TabPhase.swift`, `SessionTab.swift`, `SessionPromptSheet.swift`; `app/HaloTests/SessionModelTests.swift`, `SessionStoreTests.swift`

**Interfaces:**
- **Produces (Rust):**
  - `halo_session::CloseReason::AuthFailed(Option<String>)` and `ConnectError::AuthFailed(Option<String>)`.
  - `SessionEvent::CredentialPrompt { …, message: Option<String> }` and `CredentialRequest { …, message: Option<String> }`; SSH always sends `None`.
  - `halo_session::vnc::server_message(&str) -> Option<String>` and `MAX_SERVER_MESSAGE = 120`.
  - `VncDriver` keeps typed passwords and approvals per `(host, port)`, keeps only typed passwords, and drops `request_size` when view-only.
- **Produces (Swift, generated):** `CloseReason.authFailed(message: String?)`; `SessionEvent.credentialPrompt(promptId:kind:reason:canSave:savingReplaces:message:)`.
- **Produces (Swift):** `TabPrompt.credential(promptId:kind:reason:canSave:savingReplaces:message:)`; `CloseReason.message(host:)` reads "Sign-in to db01 failed: <message>" when there is one.

- [ ] **Step 1: The message in the session layer.** Apply (the types, SSH passing `None`, and the test updates that follow from them):

```diff
diff --git a/crates/session/src/driver.rs b/crates/session/src/driver.rs
index 7a2320a..e7aa389 100644
--- a/crates/session/src/driver.rs
+++ b/crates/session/src/driver.rs
@@ -8,7 +8,8 @@ use crate::queue::EventQueue;
 #[derive(Debug, Clone, PartialEq, Eq)]
 pub enum ConnectError {
     Network(NetworkKind),
-    AuthFailed,
+    /// With the server's reason, when it gave one worth showing.
+    AuthFailed(Option<String>),
     TrustRejected,
     HostKeyChanged,
     Unsupported(String),
@@ -26,7 +27,7 @@ impl ConnectError {
     pub fn close_reason(self) -> CloseReason {
         match self {
             ConnectError::Network(kind) => CloseReason::Network(kind),
-            ConnectError::AuthFailed => CloseReason::AuthFailed,
+            ConnectError::AuthFailed(message) => CloseReason::AuthFailed(message),
             ConnectError::TrustRejected => CloseReason::TrustRejected,
             ConnectError::HostKeyChanged => CloseReason::HostKeyChanged,
             ConnectError::Unsupported(what) => CloseReason::Unsupported(what),
@@ -107,7 +108,7 @@ mod tests {
     fn only_network_errors_are_retryable() {
         assert!(ConnectError::Network(NetworkKind::Refused).is_retryable());
         for e in [
-            ConnectError::AuthFailed,
+            ConnectError::AuthFailed(None),
             ConnectError::TrustRejected,
             ConnectError::HostKeyChanged,
             ConnectError::Cancelled,
diff --git a/crates/session/src/events.rs b/crates/session/src/events.rs
index 2ce33b9..84204e1 100644
--- a/crates/session/src/events.rs
+++ b/crates/session/src/events.rs
@@ -42,11 +42,15 @@ pub enum NetworkKind {
 #[derive(Debug, Clone, PartialEq, Eq)]
 pub enum CloseReason {
     Network(NetworkKind),
-    AuthFailed,
+    /// The server refused the sign-in, with its reason when it gave one worth
+    /// showing (one short, printable line).
+    AuthFailed(Option<String>),
     TrustRejected,
     HostKeyChanged,
     Unsupported(String),
-    RemoteClosed { exit_status: Option<u32> },
+    RemoteClosed {
+        exit_status: Option<u32>,
+    },
     UserClosed,
     Internal(String),
 }
@@ -147,6 +151,8 @@ pub enum SessionEvent {
         reason: PromptReason,
         can_save: bool,
         saving_replaces: bool,
+        /// What the server said when it refused the last attempt (VNC).
+        message: Option<String>,
     },
     KbdInteractivePrompt {
         prompt_id: u64,
diff --git a/crates/session/src/prompts.rs b/crates/session/src/prompts.rs
index 21c1e09..db19a3d 100644
--- a/crates/session/src/prompts.rs
+++ b/crates/session/src/prompts.rs
@@ -26,6 +26,8 @@ pub struct CredentialRequest {
     pub reason: PromptReason,
     pub can_save: bool,
     pub saving_replaces: bool,
+    /// What the server said when it refused the last attempt, if anything.
+    pub message: Option<String>,
 }
 
 enum Pending {
@@ -118,6 +120,7 @@ impl Prompts {
             reason: req.reason,
             can_save: req.can_save,
             saving_replaces: req.saving_replaces,
+            message: req.message,
         });
         rx.await.ok().flatten()
     }
@@ -226,6 +229,7 @@ mod tests {
                         reason: PromptReason::Missing,
                         can_save: true,
                         saving_replaces: false,
+                        message: None,
                     })
                     .await
             }
diff --git a/crates/session/src/queue.rs b/crates/session/src/queue.rs
index b1d103d..7876ba9 100644
--- a/crates/session/src/queue.rs
+++ b/crates/session/src/queue.rs
@@ -189,7 +189,7 @@ mod tests {
         let q = EventQueue::new();
         q.push_output(b"bye");
         assert!(q.close(CloseReason::UserClosed));
-        assert!(!q.close(CloseReason::AuthFailed));
+        assert!(!q.close(CloseReason::AuthFailed(None)));
         q.push_output(b"ignored");
         q.push(SessionEvent::State(SessionState::Connected));
         assert_eq!(output(q.next().await), b"bye");
diff --git a/crates/session/src/ssh.rs b/crates/session/src/ssh.rs
index c65d1af..4bef717 100644
--- a/crates/session/src/ssh.rs
+++ b/crates/session/src/ssh.rs
@@ -207,6 +207,7 @@ impl Prompter for UiPrompter {
                     reason,
                     can_save: self.password.can_save,
                     saving_replaces: self.password.replaces,
+                    message: None,
                 })
                 .await?;
             self.save = answer.save && self.password.can_save;
@@ -227,6 +228,7 @@ impl Prompter for UiPrompter {
                     reason,
                     can_save: self.passphrase.can_save,
                     saving_replaces: self.passphrase.replaces,
+                    message: None,
                 })
                 .await?;
             self.save = answer.save && self.passphrase.can_save;
@@ -337,9 +339,9 @@ impl<E: SshEnvironment> Driver for SshDriver<E> {
                     self.typed = Some(typed);
                 }
             }
-            AuthOutcome::Failed => return Err(ConnectError::AuthFailed),
+            AuthOutcome::Failed => return Err(ConnectError::AuthFailed(None)),
             // A reconnect never prompts, so "cancelled" there means it needed to.
-            AuthOutcome::Cancelled if ctx.reconnect => return Err(ConnectError::AuthFailed),
+            AuthOutcome::Cancelled if ctx.reconnect => return Err(ConnectError::AuthFailed(None)),
             AuthOutcome::Cancelled => return Err(ConnectError::Cancelled),
         }
 
diff --git a/crates/session/tests/ssh.rs b/crates/session/tests/ssh.rs
index 363a9a0..254bfa2 100644
--- a/crates/session/tests/ssh.rs
+++ b/crates/session/tests/ssh.rs
@@ -270,6 +270,7 @@ async fn a_prompted_password_is_saved_only_when_asked() {
             reason,
             can_save,
             saving_replaces,
+            message,
         } = h.next_event().await
         else {
             panic!("expected a credential prompt");
@@ -283,6 +284,7 @@ async fn a_prompted_password_is_saved_only_when_asked() {
         assert_eq!(reason, PromptReason::Missing);
         assert!(can_save);
         assert!(!saving_replaces);
+        assert_eq!(message, None, "SSH servers give no reason");
         h.answer_credential(
             prompt_id,
             Some(CredentialAnswer {
```

- [ ] **Step 2: The VNC driver.** Apply to `crates/session/src/vnc.rs` (`server_message`, per-server keys, typed-only caching, view-only resize, and the unit test `only_short_printable_server_messages_are_kept`):

```diff
diff --git a/crates/session/src/vnc.rs b/crates/session/src/vnc.rs
index a6704b6..1f5d694 100644
--- a/crates/session/src/vnc.rs
+++ b/crates/session/src/vnc.rs
@@ -20,6 +20,26 @@ use crate::ssh::{notice_text, EnvError, SaveOffer};
 /// VNC passwords: only the first 8 bytes count.
 pub const VNC_PASSWORD_LEN: u8 = 8;
 
+/// Longest server sign-in message shown to the user, in characters.
+pub const MAX_SERVER_MESSAGE: usize = 120;
+
+/// The server's reason for refusing a sign-in, if it's worth showing: one
+/// short line of printable text (Apple sends reasons like "too many viewers").
+pub fn server_message(reason: &str) -> Option<String> {
+    let text = reason.trim();
+    if text.is_empty()
+        || text.chars().count() > MAX_SERVER_MESSAGE
+        || text.chars().any(char::is_control)
+    {
+        return None;
+    }
+    Some(text.to_owned())
+}
+
+/// A host and port: approvals and typed passwords belong to one server, so
+/// editing the connection's address never carries them to another.
+type Server = (String, u16);
+
 /// Which protocol the endpoint is.
 #[derive(Debug, Clone, Copy, PartialEq, Eq)]
 pub enum VncKind {
@@ -88,8 +108,10 @@ pub trait VncEnvironment: Send + Sync + 'static {
 pub struct VncDriver<E: VncEnvironment> {
     env: Arc<E>,
     fb: Arc<Framebuffer>,
-    typed: Option<VncCredential>,
-    acked: HashSet<InsecureKind>,
+    /// What the user typed (never a saved credential, which is read afresh
+    /// for every attempt so edits apply).
+    typed: Option<(Server, VncCredential)>,
+    acked: HashSet<(Server, InsecureKind)>,
     cached: Option<VncTarget>,
 }
 
@@ -107,13 +129,14 @@ impl<E: VncEnvironment> VncDriver<E> {
     /// Whether `kind` is already accepted, in this session or in the vault
     /// (remembered for the session, so a locked vault can't undo it).
     fn known(&mut self, target: &VncTarget, kind: InsecureKind) -> bool {
-        if self.acked.contains(&kind)
+        let key = (server_of(target), kind);
+        if self.acked.contains(&key)
             || matches!(
                 self.env.insecure_acked(&target.host, target.port, kind),
                 Ok(true)
             )
         {
-            self.acked.insert(kind);
+            self.acked.insert(key);
             return true;
         }
         false
@@ -144,11 +167,15 @@ impl<E: VncEnvironment> VncDriver<E> {
                 message: notice_text("remember this choice", &e),
             });
         }
-        self.acked.insert(kind);
+        self.acked.insert((server_of(target), kind));
         Ok(())
     }
 }
 
+fn server_of(target: &VncTarget) -> Server {
+    (target.host.clone(), target.port)
+}
+
 fn from_vnc(e: VncError) -> ConnectError {
     match e {
         VncError::Dns => ConnectError::Network(NetworkKind::Dns),
@@ -156,7 +183,7 @@ fn from_vnc(e: VncError) -> ConnectError {
         VncError::Timeout => ConnectError::Network(NetworkKind::Timeout),
         VncError::Unreachable => ConnectError::Network(NetworkKind::Unreachable),
         VncError::Lost => ConnectError::Network(NetworkKind::Lost),
-        VncError::AuthFailed(_) => ConnectError::AuthFailed,
+        VncError::AuthFailed(why) => ConnectError::AuthFailed(server_message(&why)),
         VncError::Unsupported(what) => ConnectError::Unsupported(what),
         VncError::Protocol(what) => ConnectError::Internal(what),
     }
@@ -236,14 +263,21 @@ impl<E: VncEnvironment> Driver for VncDriver<E> {
             }
             hs.auth_none().await.map_err(from_vnc)?
         } else {
-            let mut next = self.typed.clone().or_else(|| target.credential.clone());
+            let server = server_of(&target);
+            let mut next = self
+                .typed
+                .as_ref()
+                .filter(|(s, _)| *s == server)
+                .map(|(_, cred)| cred.clone())
+                .or_else(|| target.credential.clone());
             let mut reason = PromptReason::Missing;
+            let mut message = None;
             let mut hs = Some(hs);
             loop {
                 let (cred, typed, save) = match next.take() {
                     Some(cred) => (cred, false, false),
                     // A reconnect never prompts.
-                    None if ctx.reconnect => return Err(ConnectError::AuthFailed),
+                    None if ctx.reconnect => return Err(ConnectError::AuthFailed(message)),
                     None => {
                         hs = None;
                         let kind = if ty == SEC_ARD {
@@ -265,6 +299,7 @@ impl<E: VncEnvironment> Driver for VncDriver<E> {
                                 reason,
                                 can_save: target.save.can_save,
                                 saving_replaces: target.save.replaces,
+                                message: message.take(),
                             })
                             .await
                             .ok_or(ConnectError::Cancelled)?;
@@ -292,13 +327,16 @@ impl<E: VncEnvironment> Driver for VncDriver<E> {
                                 });
                             }
                         }
-                        self.typed = Some(cred);
+                        if typed {
+                            self.typed = Some((server.clone(), cred));
+                        }
                         break authed;
                     }
-                    Err(VncError::AuthFailed(_)) => {
+                    Err(VncError::AuthFailed(why)) => {
                         // What failed isn't tried again.
                         self.typed = None;
                         reason = PromptReason::Rejected;
+                        message = server_message(&why);
                     }
                     Err(e) => return Err(from_vnc(e)),
                 }
@@ -442,6 +480,10 @@ impl Writer for VncSessionWriter {
     }
 
     async fn request_size(&mut self, width: u32, height: u32) {
+        // View-only leaves the remote desktop as it is.
+        if self.view_only {
+            return;
+        }
         let clamp = |v: u32| v.clamp(1, MAX_DIMENSION) as u16;
         self.inner.set_desktop_size(clamp(width), clamp(height));
     }
@@ -489,12 +531,27 @@ mod tests {
             ConnectError::Network(NetworkKind::Refused)
         );
         assert_eq!(
-            from_vnc(VncError::AuthFailed("no".into())),
-            ConnectError::AuthFailed
+            from_vnc(VncError::AuthFailed("too many viewers".into())),
+            ConnectError::AuthFailed(Some("too many viewers".into()))
         );
         assert!(!from_vnc(VncError::Protocol("x".into())).is_retryable());
     }
 
+    #[test]
+    fn only_short_printable_server_messages_are_kept() {
+        assert_eq!(
+            server_message("  too many viewers \n"),
+            Some("too many viewers".into())
+        );
+        assert_eq!(server_message(""), None);
+        assert_eq!(server_message("bad\u{1b}[31mred"), None);
+        assert_eq!(
+            server_message(&"x".repeat(MAX_SERVER_MESSAGE)).map(|m| m.len()),
+            Some(MAX_SERVER_MESSAGE)
+        );
+        assert_eq!(server_message(&"x".repeat(MAX_SERVER_MESSAGE + 1)), None);
+    }
+
     #[test]
     fn credentials_hide_the_password() {
         let c = VncCredential {
```

- [ ] **Step 3: End-to-end tests.** Apply to `crates/session/tests/vnc.rs` (the message on the re-prompt; view-only never resizes; and the new tests `a_reconnect_reads_the_saved_password_again_and_shows_the_refusal` and `approvals_stay_with_their_server`):

```diff
diff --git a/crates/session/tests/vnc.rs b/crates/session/tests/vnc.rs
index 56e26f2..98245ce 100644
--- a/crates/session/tests/vnc.rs
+++ b/crates/session/tests/vnc.rs
@@ -225,6 +225,7 @@ async fn a_rejected_vnc_password_asks_again() {
         prompt_id,
         kind,
         reason,
+        message,
         ..
     } = next_interesting(&h).await
     else {
@@ -235,6 +236,7 @@ async fn a_rejected_vnc_password_asks_again() {
         CredentialPromptKind::PasswordOnly { max_len: Some(8) }
     );
     assert_eq!(reason, PromptReason::Rejected);
+    assert_eq!(message.as_deref(), Some("Authentication failed"));
     h.answer_credential(prompt_id, answer("ignored", "halotest", false));
     assert_eq!(
         next_interesting(&h).await,
@@ -396,9 +398,57 @@ async fn view_only_sends_nothing() {
     });
     h.input(InputEvent::PointerMove { x: 1, y: 1 });
     h.send_clipboard("secret".into());
+    h.request_size(640, 480);
     tokio::time::sleep(Duration::from_millis(100)).await;
     let log = server.log();
     assert!(log.keys.is_empty() && log.pointer.is_empty() && log.cut_text.is_empty());
+    assert!(
+        log.size_requests.is_empty(),
+        "view-only never resizes the remote"
+    );
+}
+
+/// Waits through a dropped connection's reconnect attempts for the close.
+async fn closed_after_reconnecting(h: &SessionHandle) -> CloseReason {
+    loop {
+        match next_interesting(h).await {
+            SessionEvent::DesktopResized { .. }
+            | SessionEvent::State(SessionState::Reconnecting { .. }) => continue,
+            SessionEvent::Closed(reason) => return reason,
+            other => panic!("unexpected {other:?}"),
+        }
+    }
+}
+
+#[tokio::test]
+async fn a_reconnect_reads_the_saved_password_again_and_shows_the_refusal() {
+    let server = TestVncServer::start(TestVncConfig::default()).await;
+    let (_m, env, _fb, h) = connected_vnc(&server, false).await;
+    // The saved password changes (or is wrong now): the reconnect uses it, not
+    // a copy from the first sign-in, and closes with the server's reason.
+    env.target.lock().unwrap().credential = Some(cred("", "changed"));
+    server.drop_connections();
+    assert_eq!(
+        closed_after_reconnecting(&h).await,
+        CloseReason::AuthFailed(Some("Authentication failed".into()))
+    );
+}
+
+#[tokio::test]
+async fn approvals_stay_with_their_server() {
+    let first = TestVncServer::start(TestVncConfig::default()).await;
+    let second = TestVncServer::start(TestVncConfig::default()).await;
+    let (_m, env, _fb, h) = connected_vnc(&first, false).await;
+    // The vault can't answer, and the connection now points elsewhere: the
+    // first server's approval doesn't carry over, and a reconnect can't ask.
+    *env.locked.lock().unwrap() = true;
+    env.target.lock().unwrap().port = second.port();
+    first.drop_connections();
+    assert_eq!(
+        closed_after_reconnecting(&h).await,
+        CloseReason::TrustRejected
+    );
+    assert_eq!(second.log().connections, 0, "nothing was sent");
 }
 
 #[tokio::test]
```

Run: `cargo test -p halo-session --test vnc`
Expected: 10 passed. The two new tests guard Step 2: with D1's driver, the reconnect reused the first sign-in's password, and the approval followed the connection to a new address.

- [ ] **Step 4: The FFI.** Apply to `crates/ffi/src/session.rs`:

```diff
diff --git a/crates/ffi/src/session.rs b/crates/ffi/src/session.rs
index 34299b5..94afb32 100644
--- a/crates/ffi/src/session.rs
+++ b/crates/ffi/src/session.rs
@@ -33,14 +33,25 @@ pub enum NetworkKind {
 
 #[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
 pub enum CloseReason {
-    Network { kind: NetworkKind },
-    AuthFailed,
+    Network {
+        kind: NetworkKind,
+    },
+    /// `message` is the server's reason, when it gave one worth showing.
+    AuthFailed {
+        message: Option<String>,
+    },
     TrustRejected,
     HostKeyChanged,
-    Unsupported { what: String },
-    RemoteClosed { exit_status: Option<u32> },
+    Unsupported {
+        what: String,
+    },
+    RemoteClosed {
+        exit_status: Option<u32>,
+    },
     UserClosed,
-    Internal { message: String },
+    Internal {
+        message: String,
+    },
 }
 
 #[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
@@ -107,6 +118,8 @@ pub enum SessionEvent {
         reason: PromptReason,
         can_save: bool,
         saving_replaces: bool,
+        /// What the server said when it refused the last attempt (VNC).
+        message: Option<String>,
     },
     KbdInteractivePrompt {
         prompt_id: u64,
@@ -182,7 +195,7 @@ impl From<hs::CloseReason> for CloseReason {
     fn from(r: hs::CloseReason) -> Self {
         match r {
             hs::CloseReason::Network(kind) => Self::Network { kind: kind.into() },
-            hs::CloseReason::AuthFailed => Self::AuthFailed,
+            hs::CloseReason::AuthFailed(message) => Self::AuthFailed { message },
             hs::CloseReason::TrustRejected => Self::TrustRejected,
             hs::CloseReason::HostKeyChanged => Self::HostKeyChanged,
             hs::CloseReason::Unsupported(what) => Self::Unsupported { what },
@@ -244,6 +257,7 @@ impl From<hs::SessionEvent> for SessionEvent {
                 reason,
                 can_save,
                 saving_replaces,
+                message,
             } => Self::CredentialPrompt {
                 prompt_id,
                 kind: match kind {
@@ -263,6 +277,7 @@ impl From<hs::SessionEvent> for SessionEvent {
                 },
                 can_save,
                 saving_replaces,
+                message,
             },
             hs::SessionEvent::KbdInteractivePrompt {
                 prompt_id,
```

Run: the Rust gate.
Expected: clean, **327** tests (324 before).

- [ ] **Step 5: Swift.** Rebuild the XCFramework (`scripts/build-xcframework.sh`), then apply the matching Swift changes: the close message, the prompt's new field and "The server said …", and "Save password" for a password-only prompt:

```diff
diff --git a/app/Halo/Sessions/SessionPromptSheet.swift b/app/Halo/Sessions/SessionPromptSheet.swift
index 3931958..0126f5b 100644
--- a/app/Halo/Sessions/SessionPromptSheet.swift
+++ b/app/Halo/Sessions/SessionPromptSheet.swift
@@ -12,9 +12,9 @@ struct SessionPromptSheet: View {
                 case .trust(_, let host, let port, let keyType, let fingerprint, let kind):
                     TrustPromptView(tab: tab, host: host, port: port, keyType: keyType,
                                     fingerprint: fingerprint, kind: kind)
-                case .credential(_, let kind, let reason, let canSave, let savingReplaces):
+                case .credential(_, let kind, let reason, let canSave, let savingReplaces, let message):
                     CredentialPromptView(tab: tab, kind: kind, reason: reason, canSave: canSave,
-                                         savingReplaces: savingReplaces)
+                                         savingReplaces: savingReplaces, message: message)
                 case .kbd(_, let name, let instructions, let prompts):
                     KbdPromptView(tab: tab, name: name, instructions: instructions, prompts: prompts)
                 }
@@ -97,6 +97,8 @@ struct CredentialPromptView: View {
     let reason: PromptReason
     let canSave: Bool
     let savingReplaces: Bool
+    /// What the server said when it refused the last attempt (VNC).
+    let message: String?
     @State private var username = ""
     @State private var secret = ""
     @State private var save = false
@@ -111,6 +113,11 @@ struct CredentialPromptView: View {
         return false
     }
 
+    private var isPasswordOnly: Bool {
+        if case .passwordOnly = kind { return true }
+        return false
+    }
+
     var body: some View {
         Form {
             if reason == .rejected {
@@ -118,6 +125,12 @@ struct CredentialPromptView: View {
                       systemImage: "exclamationmark.circle")
                     .foregroundStyle(.red)
                     .accessibilityIdentifier("promptRejected")
+                if let message {
+                    Text("The server said \u{201C}\(message)\u{201D}")
+                        .font(.footnote)
+                        .foregroundStyle(.secondary)
+                        .accessibilityIdentifier("promptServerMessage")
+                }
             }
             Section {
                 switch kind {
@@ -168,7 +181,9 @@ struct CredentialPromptView: View {
 
     private var saveLabel: String {
         if isPassphrase { return "Save passphrase" }
-        return savingReplaces ? "Update saved password" : "Save to this computer"
+        if savingReplaces { return "Update saved password" }
+        // A VNC password is saved on the connection, not the computer.
+        return isPasswordOnly ? "Save password" : "Save to this computer"
     }
 
     private func connect() {
diff --git a/app/Halo/Sessions/SessionTab.swift b/app/Halo/Sessions/SessionTab.swift
index 7a9bbd8..45ddc99 100644
--- a/app/Halo/Sessions/SessionTab.swift
+++ b/app/Halo/Sessions/SessionTab.swift
@@ -79,9 +79,9 @@ final class SessionTab: Identifiable {
             terminal.feedMarker("reconnected \(time.formatted(date: .omitted, time: .shortened))")
         case .trustPrompt(let id, let host, let port, let keyType, let fingerprint, let kind):
             prompt = .trust(promptId: id, host: host, port: port, keyType: keyType, fingerprint: fingerprint, kind: kind)
-        case .credentialPrompt(let id, let kind, let reason, let canSave, let savingReplaces):
+        case .credentialPrompt(let id, let kind, let reason, let canSave, let savingReplaces, let message):
             prompt = .credential(promptId: id, kind: kind, reason: reason, canSave: canSave,
-                                 savingReplaces: savingReplaces)
+                                 savingReplaces: savingReplaces, message: message)
         case .kbdInteractivePrompt(let id, let name, let instructions, let prompts):
             prompt = .kbd(promptId: id, name: name, instructions: instructions, prompts: prompts)
         case .notice(let message):
@@ -104,7 +104,7 @@ final class SessionTab: Identifiable {
 
     /// `nil` cancels, which ends the connection attempt.
     func answerCredential(_ answer: CredentialAnswer?) {
-        guard case .credential(let id, _, _, _, _)? = prompt else { return }
+        guard case .credential(let id, _, _, _, _, _)? = prompt else { return }
         prompt = nil
         session?.answerCredential(promptId: id, answer: answer)
     }
diff --git a/app/Halo/Sessions/TabPhase.swift b/app/Halo/Sessions/TabPhase.swift
index 89833db..018fad0 100644
--- a/app/Halo/Sessions/TabPhase.swift
+++ b/app/Halo/Sessions/TabPhase.swift
@@ -59,12 +59,13 @@ enum TabPhase: Equatable {
 /// A question a session is waiting on.
 enum TabPrompt: Equatable, Identifiable {
     case trust(promptId: UInt64, host: String, port: UInt16, keyType: String, fingerprint: String, kind: TrustKind)
-    case credential(promptId: UInt64, kind: CredentialPromptKind, reason: PromptReason, canSave: Bool, savingReplaces: Bool)
+    case credential(promptId: UInt64, kind: CredentialPromptKind, reason: PromptReason, canSave: Bool,
+                    savingReplaces: Bool, message: String?)
     case kbd(promptId: UInt64, name: String, instructions: String, prompts: [KbdQuestion])
 
     var id: UInt64 {
         switch self {
-        case .trust(let id, _, _, _, _, _), .credential(let id, _, _, _, _), .kbd(let id, _, _, _): id
+        case .trust(let id, _, _, _, _, _), .credential(let id, _, _, _, _, _), .kbd(let id, _, _, _): id
         }
     }
 }
@@ -80,7 +81,8 @@ extension CloseReason {
             case .timeout, .unreachable: "\(host) didn't respond."
             case .lost: "The connection to \(host) was lost."
             }
-        case .authFailed: "Sign-in to \(host) failed."
+        case .authFailed(let message):
+            if let message { "Sign-in to \(host) failed: \(message)" } else { "Sign-in to \(host) failed." }
         case .trustRejected, .hostKeyChanged: "Not connected: the host key wasn't trusted."
         case .unsupported(let what): "\(host) needs something Halo doesn't support yet: \(what)"
         case .remoteClosed(let status):
diff --git a/app/HaloTests/SessionModelTests.swift b/app/HaloTests/SessionModelTests.swift
index 3bf46f6..32c2a2e 100644
--- a/app/HaloTests/SessionModelTests.swift
+++ b/app/HaloTests/SessionModelTests.swift
@@ -14,7 +14,7 @@ final class SessionModelTests: XCTestCase {
         XCTAssertEqual(TabPhase.connected.dot, .green)
         XCTAssertEqual(TabPhase.connecting.dot, .amber)
         XCTAssertEqual(TabPhase.reconnecting(attempt: 1, nextRetrySecs: 1).dot, .amber)
-        XCTAssertEqual(TabPhase.closed(.authFailed).dot, .red)
+        XCTAssertEqual(TabPhase.closed(.authFailed(message: nil)).dot, .red)
         XCTAssertEqual(TabPhase.unavailable("x").dot, .red)
         XCTAssertEqual(TabPhase.notConnected.dot, .grey)
         XCTAssertTrue(TabPhase.authenticating.isLive)
@@ -27,12 +27,14 @@ final class SessionModelTests: XCTestCase {
         XCTAssertEqual(CloseReason.network(kind: .refused).message(host: "db01"), "db01 refused the connection.")
         XCTAssertEqual(CloseReason.network(kind: .timeout).message(host: "db01"), "db01 didn't respond.")
         XCTAssertEqual(CloseReason.network(kind: .lost).message(host: "db01"), "The connection to db01 was lost.")
-        XCTAssertEqual(CloseReason.authFailed.message(host: "db01"), "Sign-in to db01 failed.")
+        XCTAssertEqual(CloseReason.authFailed(message: nil).message(host: "db01"), "Sign-in to db01 failed.")
+        XCTAssertEqual(CloseReason.authFailed(message: "too many viewers").message(host: "db01"),
+                       "Sign-in to db01 failed: too many viewers")
         XCTAssertEqual(CloseReason.remoteClosed(exitStatus: 0).message(host: "db01"), "Session ended.")
         XCTAssertEqual(CloseReason.remoteClosed(exitStatus: 3).message(host: "db01"), "Session ended (exit status 3).")
         XCTAssertTrue(CloseReason.network(kind: .refused).offersEdit)
         XCTAssertFalse(CloseReason.network(kind: .lost).offersEdit)
-        XCTAssertTrue(CloseReason.authFailed.offersEdit)
+        XCTAssertTrue(CloseReason.authFailed(message: nil).offersEdit)
         XCTAssertFalse(CloseReason.hostKeyChanged.offersEdit)
     }
 
diff --git a/app/HaloTests/SessionStoreTests.swift b/app/HaloTests/SessionStoreTests.swift
index e284e07..1f97206 100644
--- a/app/HaloTests/SessionStoreTests.swift
+++ b/app/HaloTests/SessionStoreTests.swift
@@ -192,7 +192,7 @@ final class SessionStoreTests: XCTestCase {
         await waitUntil { if case .trust? = tab.prompt { true } else { false } }
         tab.answerTrust(true)
         await waitUntil { if case .credential? = tab.prompt { true } else { false } }
-        guard case .credential(_, _, let reason, let canSave, _)? = tab.prompt else {
+        guard case .credential(_, _, let reason, let canSave, _, _)? = tab.prompt else {
             return XCTFail("expected a credential prompt, got \(String(describing: tab.prompt))")
         }
         XCTAssertEqual(reason, .missing)
```

Run: the app gate.
Expected: both builds clean; macOS unit tests **58**, 1 skipped.

- [ ] **Step 6: Commit.**

```bash
git add crates/session crates/ffi app
git commit -m "feat(vnc): the server's sign-in message, per-server approvals, fresh saved passwords, no resize when view-only"
```

---

### Task 2: A pixel thread per VNC connection

**Files:**
- Create: `crates/proto-vnc/src/pixels.rs`
- Modify: `crates/proto-vnc/src/client.rs`, `crates/proto-vnc/src/lib.rs`, `crates/proto-vnc/tests/client.rs`

**Interfaces:**
- **Consumes:** `Framebuffer::{resize, write}`, `PixelsMut::{put_bgrx, copy_rect}`, `ZrleDecoder::decode` (D1).
- **Produces:** `pub(crate) pixels::{Work, spawn, stopped, QUEUE}`. The public `proto-vnc` API is unchanged, except that `Authed::start` now leaves the framebuffer's resize to the pixel thread (it happens before the first update is drawn).

- [ ] **Step 1: The pixel thread and its tests.** Create `crates/proto-vnc/src/pixels.rs`:

```rust
//! Each connection's pixel thread: it inflates ZRLE and writes into the
//! framebuffer, and allocates the new buffer when the desktop resizes, so this
//! CPU-heavy work never runs on the async runtime every session shares.

use std::sync::Arc;
use std::thread;

use halo_framebuffer::{Framebuffer, Rect};
use tokio::sync::{mpsc, oneshot};

use crate::decode::ZrleDecoder;
use crate::VncError;

/// Work for the pixel thread, in wire order. The reader has already checked
/// every rectangle against the desktop size that applies to it.
pub(crate) enum Work {
    Resize {
        width: u32,
        height: u32,
    },
    Raw {
        rect: Rect,
        pixels: Vec<u8>,
    },
    Copy {
        src_x: u32,
        src_y: u32,
        rect: Rect,
    },
    Zrle {
        rect: Rect,
        body: Vec<u8>,
    },
    /// Answers once everything sent before it is in the framebuffer, or with
    /// the first error since the last flush.
    Flush(oneshot::Sender<Result<(), VncError>>),
}

/// How much work may wait for the thread. Each piece is at most `MAX_BODY`
/// bytes, so a fast server can't make the queue grow without bound.
pub(crate) const QUEUE: usize = 4;

/// Starts the pixel thread for one connection. It ends when the sender is
/// dropped (the connection closed).
pub(crate) fn spawn(fb: Arc<Framebuffer>) -> mpsc::Sender<Work> {
    let (tx, mut rx) = mpsc::channel(QUEUE);
    // If the thread can't start, `rx` is dropped with the closure and the
    // reader's next send fails, which ends the connection.
    let _ = thread::Builder::new()
        .name("halo-vnc-pixels".into())
        .spawn(move || {
            let mut pixels = Pixels {
                fb,
                zrle: ZrleDecoder::default(),
                failed: None,
            };
            while let Some(work) = rx.blocking_recv() {
                pixels.apply(work);
            }
        });
    tx
}

/// The error when the pixel thread has gone (it couldn't start, or panicked).
pub(crate) fn stopped() -> VncError {
    VncError::Protocol("the pixel thread stopped".into())
}

struct Pixels {
    fb: Arc<Framebuffer>,
    /// One zlib stream for the whole connection.
    zrle: ZrleDecoder,
    /// After an error, work is skipped until the next flush reports it.
    failed: Option<VncError>,
}

impl Pixels {
    fn apply(&mut self, work: Work) {
        match work {
            Work::Flush(reply) => {
                let _ = reply.send(self.failed.take().map_or(Ok(()), Err));
            }
            _ if self.failed.is_some() => {}
            Work::Resize { width, height } => self.fb.resize(width, height),
            Work::Raw { rect, pixels } => self.fb.write(|p| p.put_bgrx(rect, &pixels)),
            Work::Copy { src_x, src_y, rect } => self.fb.write(|p| p.copy_rect(src_x, src_y, rect)),
            Work::Zrle { rect, body } => {
                match self.zrle.decode(rect.w as usize, rect.h as usize, &body) {
                    Ok(px) => self.fb.write(|p| p.put_bgrx(rect, &px)),
                    Err(e) => self.failed = Some(e.into()),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::ZrleEncoder;

    fn flush(tx: &mpsc::Sender<Work>) -> Result<(), VncError> {
        let (reply, rx) = oneshot::channel();
        tx.blocking_send(Work::Flush(reply)).unwrap();
        rx.blocking_recv().unwrap()
    }

    #[test]
    fn work_is_applied_in_order_off_the_caller_thread() {
        let fb = Arc::new(Framebuffer::new(1, 1));
        let tx = spawn(fb.clone());
        tx.blocking_send(Work::Resize {
            width: 4,
            height: 2,
        })
        .unwrap();
        tx.blocking_send(Work::Raw {
            rect: Rect::new(0, 0, 1, 1),
            pixels: vec![1, 2, 3, 0],
        })
        .unwrap();
        tx.blocking_send(Work::Copy {
            src_x: 0,
            src_y: 0,
            rect: Rect::new(3, 1, 1, 1),
        })
        .unwrap();
        // `encode` returns the body with its length field; the reader strips it.
        let body = ZrleEncoder::default().encode(1, 1, &[7, 8, 9, 0])[4..].to_vec();
        tx.blocking_send(Work::Zrle {
            rect: Rect::new(1, 0, 1, 1),
            body,
        })
        .unwrap();
        assert_eq!(flush(&tx), Ok(()));
        assert_eq!(fb.size(), (4, 2));
        fb.write(|p| {
            assert_eq!(p.pixel(0, 0)[..3], [1, 2, 3]);
            assert_eq!(p.pixel(3, 1)[..3], [1, 2, 3]);
            assert_eq!(p.pixel(1, 0)[..3], [7, 8, 9]);
        });
    }

    #[test]
    fn a_decoding_error_is_reported_at_the_next_flush() {
        let fb = Arc::new(Framebuffer::new(2, 2));
        let tx = spawn(fb.clone());
        tx.blocking_send(Work::Zrle {
            rect: Rect::new(0, 0, 2, 2),
            body: vec![0xFF; 16],
        })
        .unwrap();
        tx.blocking_send(Work::Raw {
            rect: Rect::new(0, 0, 1, 1),
            pixels: vec![1, 2, 3, 0],
        })
        .unwrap();
        assert!(flush(&tx).is_err());
        assert_eq!(
            fb.write(|p| p.pixel(0, 0))[..3],
            [0, 0, 0],
            "skipped after the error"
        );
        assert_eq!(flush(&tx), Ok(()), "reported once");
    }

    #[test]
    fn the_thread_ends_with_the_connection() {
        let fb = Arc::new(Framebuffer::new(1, 1));
        let tx = spawn(fb.clone());
        assert_eq!(flush(&tx), Ok(()));
        drop(tx);
        // The thread held the only other reference to the framebuffer.
        for _ in 0..500 {
            if Arc::strong_count(&fb) == 1 {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the pixel thread didn't end");
    }
}
```

- [ ] **Step 2: The reader feeds it.** Apply (the module, the reader, and the one client test that read the size straight after `start`):

```diff
diff --git a/crates/proto-vnc/src/client.rs b/crates/proto-vnc/src/client.rs
index e706f81..f5c22a2 100644
--- a/crates/proto-vnc/src/client.rs
+++ b/crates/proto-vnc/src/client.rs
@@ -1,6 +1,7 @@
-//! The RFB client: connect, sign in, then a reader task that decodes updates
-//! into a [`Framebuffer`] and a writer task that owns the socket's write half,
-//! so reading never waits on writing.
+//! The RFB client: connect, sign in, then a reader task that reads updates, a
+//! pixel thread that decodes them into a [`Framebuffer`] (off the async
+//! runtime), and a writer task that owns the socket's write half, so reading
+//! never waits on writing.
 
 use std::net::SocketAddr;
 use std::sync::{Arc, Mutex};
@@ -11,14 +12,15 @@ use socket2::{SockRef, TcpKeepalive};
 use tokio::io::{AsyncReadExt, AsyncWriteExt};
 use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
 use tokio::net::TcpStream;
-use tokio::sync::mpsc;
+use tokio::sync::{mpsc, oneshot};
 use tokio::task::AbortHandle;
 use tokio::time::{timeout, timeout_at, Instant};
 use zeroize::Zeroizing;
 
 use crate::auth::{ard_response, vnc_response, ArdChallenge, AuthError, MAX_ARD_KEY_LEN};
-use crate::decode::{cursor_len, cursor_rgba, raw_len, ZrleDecoder};
+use crate::decode::{cursor_len, cursor_rgba, raw_len};
 use crate::messages as m;
+use crate::pixels::{self, Work};
 use crate::VncError;
 
 /// Largest message body the client accepts (cut text, a ZRLE rectangle).
@@ -288,12 +290,19 @@ struct Layout {
 
 impl Authed {
     /// Sets the pixel format and encodings, asks for the first full update,
-    /// and starts the reader and writer tasks. `fb` is resized to the
-    /// server's size if it differs (a reconnect keeps the same framebuffer).
+    /// and starts the reader, writer and pixel thread. The pixel thread
+    /// resizes `fb` to the server's size first if it differs (a reconnect
+    /// keeps the same framebuffer).
     pub fn start(self, fb: Arc<Framebuffer>) -> (VncReader, VncWriter) {
         let (w, h) = (self.width, self.height);
-        if fb.size() != (u32::from(w), u32::from(h)) {
-            fb.resize(u32::from(w), u32::from(h));
+        let size = (u32::from(w), u32::from(h));
+        let pixels = pixels::spawn(fb.clone());
+        if fb.size() != size {
+            // The queue is new and empty, so this can't fail for lack of room.
+            let _ = pixels.try_send(Work::Resize {
+                width: size.0,
+                height: size.1,
+            });
         }
         let (rd, wr) = self.stream.into_split();
         let (out_tx, out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
@@ -304,8 +313,15 @@ impl Authed {
         let writer = tokio::spawn(write_loop(wr, out_rx)).abort_handle();
         let (ev_tx, ev_rx) = mpsc::unbounded_channel();
         let layout = Arc::new(Mutex::new(Layout::default()));
-        let reader =
-            tokio::spawn(read_loop(rd, fb, out_tx.clone(), ev_tx, layout.clone())).abort_handle();
+        let cx = ReadCtx {
+            rd,
+            out: out_tx.clone(),
+            pixels,
+            size,
+            events: ev_tx,
+            layout: layout.clone(),
+        };
+        let reader = tokio::spawn(read_loop(cx)).abort_handle();
         (
             VncReader { events: ev_rx },
             VncWriter {
@@ -396,32 +412,20 @@ impl VncWriter {
 struct ReadCtx {
     rd: OwnedReadHalf,
     out: mpsc::UnboundedSender<Vec<u8>>,
-    fb: Arc<Framebuffer>,
-    zrle: ZrleDecoder,
+    pixels: mpsc::Sender<Work>,
+    /// The desktop size once the queued work is done: rectangles are checked
+    /// against it before their pixels are read.
+    size: (u32, u32),
     events: mpsc::UnboundedSender<VncEvent>,
     layout: Arc<Mutex<Layout>>,
 }
 
-async fn read_loop(
-    rd: OwnedReadHalf,
-    fb: Arc<Framebuffer>,
-    out: mpsc::UnboundedSender<Vec<u8>>,
-    events: mpsc::UnboundedSender<VncEvent>,
-    layout: Arc<Mutex<Layout>>,
-) {
-    let mut cx = ReadCtx {
-        rd,
-        out,
-        fb,
-        zrle: ZrleDecoder::default(),
-        events,
-        layout,
-    };
+async fn read_loop(mut cx: ReadCtx) {
     let err = loop {
         match read_message(&mut cx).await {
             Ok(Some(resized)) => {
                 // One request outstanding at a time: ask again after each update.
-                let (w, h) = cx.fb.size();
+                let (w, h) = cx.size;
                 let _ = cx
                     .out
                     .send(m::update_request(!resized, 0, 0, w as u16, h as u16));
@@ -440,11 +444,21 @@ async fn read_message(cx: &mut ReadCtx) -> Result<Option<bool>, VncError> {
         m::S_UPDATE => {
             rd.read_u8().await?;
             let n = rd.read_u16().await?;
-            let mut resized = false;
+            let mut resized = None;
             for _ in 0..n {
-                resized |= read_rect(cx).await?;
+                if let Some(size) = read_rect(cx).await? {
+                    resized = Some(size);
+                }
             }
-            Ok(Some(resized))
+            // The update is drawn (and any new buffer allocated) before the
+            // next request goes out and before the UI hears of a new size.
+            let (reply, done) = oneshot::channel();
+            queue(&cx.pixels, Work::Flush(reply)).await?;
+            done.await.map_err(|_| pixels::stopped())??;
+            if let Some((width, height)) = resized {
+                let _ = cx.events.send(VncEvent::Resized { width, height });
+            }
+            Ok(Some(resized.is_some()))
         }
         m::S_COLOUR_MAP => {
             // Ignored: the client always asks for true colour.
@@ -505,8 +519,13 @@ async fn skip(rd: &mut OwnedReadHalf, mut n: u64) -> Result<(), VncError> {
     Ok(())
 }
 
-/// Reads and applies one rectangle. True if it changed the desktop size.
-async fn read_rect(cx: &mut ReadCtx) -> Result<bool, VncError> {
+async fn queue(pixels: &mpsc::Sender<Work>, work: Work) -> Result<(), VncError> {
+    pixels.send(work).await.map_err(|_| pixels::stopped())
+}
+
+/// Reads one rectangle and queues it for the pixel thread. The new desktop
+/// size if it changed the size.
+async fn read_rect(cx: &mut ReadCtx) -> Result<Option<(u32, u32)>, VncError> {
     let rd = &mut cx.rd;
     let (x, y) = (
         u32::from(rd.read_u16().await?),
@@ -518,8 +537,8 @@ async fn read_rect(cx: &mut ReadCtx) -> Result<bool, VncError> {
     );
     let encoding = rd.read_i32().await?;
     let rect = Rect::new(x, y, w, h);
+    let (fw, fh) = cx.size;
     let inside = || {
-        let (fw, fh) = cx.fb.size();
         if x + w <= fw && y + h <= fh {
             Ok(())
         } else {
@@ -529,9 +548,9 @@ async fn read_rect(cx: &mut ReadCtx) -> Result<bool, VncError> {
     match encoding {
         m::ENC_RAW => {
             inside()?;
-            let mut px = vec![0u8; raw_len(w as usize, h as usize)];
-            rd.read_exact(&mut px).await?;
-            cx.fb.write(|p| p.put_bgrx(rect, &px));
+            let mut pixels = vec![0u8; raw_len(w as usize, h as usize)];
+            rd.read_exact(&mut pixels).await?;
+            queue(&cx.pixels, Work::Raw { rect, pixels }).await?;
         }
         m::ENC_COPYRECT => {
             inside()?;
@@ -539,17 +558,20 @@ async fn read_rect(cx: &mut ReadCtx) -> Result<bool, VncError> {
                 u32::from(rd.read_u16().await?),
                 u32::from(rd.read_u16().await?),
             );
-            let (fw, fh) = cx.fb.size();
             if sx + w > fw || sy + h > fh {
                 return Err(VncError::Protocol("copy source outside the desktop".into()));
             }
-            cx.fb.write(|p| p.copy_rect(sx, sy, rect));
+            let work = Work::Copy {
+                src_x: sx,
+                src_y: sy,
+                rect,
+            };
+            queue(&cx.pixels, work).await?;
         }
         m::ENC_ZRLE => {
             inside()?;
             let body = read_body(rd).await?;
-            let px = cx.zrle.decode(w as usize, h as usize, &body)?;
-            cx.fb.write(|p| p.put_bgrx(rect, &px));
+            queue(&cx.pixels, Work::Zrle { rect, body }).await?;
         }
         m::ENC_CURSOR => {
             if w > MAX_CURSOR || h > MAX_CURSOR {
@@ -557,7 +579,7 @@ async fn read_rect(cx: &mut ReadCtx) -> Result<bool, VncError> {
                 // w, h <= 65535, so this can't overflow a u64.
                 let (w, h) = (u64::from(w), u64::from(h));
                 skip(rd, w * h * 4 + w.div_ceil(8) * h).await?;
-                return Ok(false);
+                return Ok(None);
             }
             let mut data = vec![0u8; cursor_len(w as usize, h as usize)];
             rd.read_exact(&mut data).await?;
@@ -571,7 +593,7 @@ async fn read_rect(cx: &mut ReadCtx) -> Result<bool, VncError> {
                 rgba,
             });
         }
-        m::ENC_DESKTOP_SIZE => return resize(cx, w, h),
+        m::ENC_DESKTOP_SIZE => return resize(cx, w, h).await,
         m::ENC_EXTENDED_DESKTOP_SIZE => {
             // x is the reason, y the status; then the screen layout.
             let screens = rd.read_u8().await?;
@@ -593,25 +615,26 @@ async fn read_rect(cx: &mut ReadCtx) -> Result<bool, VncError> {
                 }
             }
             if y == 0 {
-                return resize(cx, w, h);
+                return resize(cx, w, h).await;
             }
         }
         other => return Err(VncError::Protocol(format!("encoding {other}"))),
     }
-    Ok(false)
+    Ok(None)
 }
 
-fn resize(cx: &mut ReadCtx, w: u32, h: u32) -> Result<bool, VncError> {
+async fn resize(cx: &mut ReadCtx, w: u32, h: u32) -> Result<Option<(u32, u32)>, VncError> {
     if w > MAX_DIMENSION || h > MAX_DIMENSION {
         return Err(VncError::Protocol("desktop too large".into()));
     }
-    if cx.fb.size() == (w, h) || w == 0 || h == 0 {
-        return Ok(false);
+    if cx.size == (w, h) || w == 0 || h == 0 {
+        return Ok(None);
     }
-    cx.fb.resize(w, h);
-    let _ = cx.events.send(VncEvent::Resized {
+    cx.size = (w, h);
+    let work = Work::Resize {
         width: w,
         height: h,
-    });
-    Ok(true)
+    };
+    queue(&cx.pixels, work).await?;
+    Ok(Some((w, h)))
 }
diff --git a/crates/proto-vnc/src/lib.rs b/crates/proto-vnc/src/lib.rs
index 51d61e3..fee850e 100644
--- a/crates/proto-vnc/src/lib.rs
+++ b/crates/proto-vnc/src/lib.rs
@@ -7,6 +7,7 @@ pub mod decode;
 mod error;
 pub mod input;
 pub mod messages;
+mod pixels;
 
 pub use client::{connect, Authed, ConnectParams, Handshake, VncEvent, VncReader, VncWriter};
 pub use error::VncError;
diff --git a/crates/proto-vnc/tests/client.rs b/crates/proto-vnc/tests/client.rs
index 6d67380..324059c 100644
--- a/crates/proto-vnc/tests/client.rs
+++ b/crates/proto-vnc/tests/client.rs
@@ -71,7 +71,11 @@ async fn vnc_sign_in_draws_the_first_frame_and_sets_the_cursor() {
     assert_eq!((authed.width, authed.height), (320, 200));
     assert_eq!(authed.name, "Halo test");
     let (mut reader, _writer) = authed.start(fb.clone());
-    assert_eq!(fb.size(), (320, 200), "resized to the server's desktop");
+    // The pixel thread resizes the framebuffer, off the async runtime.
+    until("resized to the server's desktop", || {
+        fb.size() == (320, 200)
+    })
+    .await;
     let cursor = next_matching(&mut reader, |e| matches!(e, VncEvent::Cursor { .. })).await;
     let VncEvent::Cursor {
         width,
```

Run: `cargo test -p halo-proto-vnc`
Expected: all pass, including `pixels::tests::work_is_applied_in_order_off_the_caller_thread`, `a_decoding_error_is_reported_at_the_next_flush` and `the_thread_ends_with_the_connection`.

- [ ] **Step 3: Gate and commit.**

Run: the Rust gate.
Expected: clean, **330** tests. No Swift change, so the app gate needs no new XCFramework: macOS unit tests **58**, 1 skipped.

```bash
git add crates/proto-vnc
git commit -m "perf(vnc): decode and draw on a pixel thread per connection, off the shared session runtime"
```

---

### Task 3: The display model

**Files:**
- Create: `app/Halo/Graphics/DisplayGeometry.swift`, `PointerThrottle.swift`, `RemoteCursor.swift`, `GraphicalSettings.swift`
- Test: `app/HaloTests/GraphicsModelTests.swift`

**Interfaces:**
- **Produces:**
  - `enum DisplayMode: String { case smartSizing = "smart_sizing", actualSize = "actual_size" }` with `title`.
  - `struct PixelPoint: Equatable { var x: UInt32; var y: UInt32 }`.
  - `struct DisplayGeometry` with `desktop`, `view` (pixels), `mode`, read-only `zoom` and `pan`, `scale`, `frame`, `canPan`, `desktopPoint(at:) -> PixelPoint`, `viewPoint(x:y:) -> CGPoint`, `panBy(dx:dy:)`, `zoomBy(_:anchor:)`, `resetZoom()`, `settle()`, `static let maxZoom = 8`.
  - `struct PointerThrottle` with `static let interval = 1/120`, `move(to:at:) -> PixelPoint?`, `due(at:) -> PixelPoint?`, `flush(at:) -> PixelPoint?`.
  - `struct RemoteCursor: Equatable` with `width`, `height`, clamped `hotspotX`/`hotspotY`, `rgba`; failable `init(width:height:hotspotX:hotspotY:rgba:)` (nil for an empty shape); `static let arrow`.
  - `struct GraphicalSettings: Equatable` with `scaling`, `resizeToWindow`, `viewOnly`, `clipboard`, `static let standard`, `init(model: InspectorModel?)`, `static func scalingKey(for: ProtocolTag) -> String?`.

- [ ] **Step 1: Write the tests.** Create `app/HaloTests/GraphicsModelTests.swift`:

```swift
import XCTest
@testable import Halo

final class GraphicsModelTests: XCTestCase {
    func testSmartSizingLetterboxesAndActualSizeIsOneToOne() {
        var g = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: CGSize(width: 500, height: 500))
        XCTAssertEqual(g.scale, 0.5)
        XCTAssertEqual(g.frame, CGRect(x: 0, y: 125, width: 500, height: 250), "letterboxed top and bottom")
        XCTAssertFalse(g.canPan)
        g.mode = .actualSize
        XCTAssertEqual(g.scale, 1)
        XCTAssertEqual(g.frame, CGRect(x: -250, y: 0, width: 1000, height: 500), "centred, wider than the view")
        XCTAssertTrue(g.canPan)
    }

    func testPanningStopsAtTheDesktopsEdges() {
        var g = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: CGSize(width: 500, height: 500),
                                mode: .actualSize)
        g.panBy(dx: 100, dy: 40)
        XCTAssertEqual(g.frame.origin, CGPoint(x: -150, y: 0), "no vertical pan: the desktop fits")
        g.panBy(dx: 1000, dy: 0)
        XCTAssertEqual(g.frame.minX, 0, "the left edge stops at the view's")
        g.panBy(dx: -5000, dy: 0)
        XCTAssertEqual(g.frame.maxX, 500, "and the right edge too")
    }

    func testViewPointsMapToDesktopPixels() {
        var g = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: CGSize(width: 500, height: 500))
        XCTAssertEqual(g.desktopPoint(at: CGPoint(x: 250, y: 250)), PixelPoint(x: 500, y: 250))
        XCTAssertEqual(g.desktopPoint(at: CGPoint(x: -10, y: 10)), PixelPoint(x: 0, y: 0), "clamped into the desktop")
        XCTAssertEqual(g.desktopPoint(at: CGPoint(x: 600, y: 600)), PixelPoint(x: 999, y: 499))
        XCTAssertEqual(g.viewPoint(x: 500, y: 250), CGPoint(x: 250, y: 250))
        g.mode = .actualSize
        XCTAssertEqual(g.desktopPoint(at: CGPoint(x: 0, y: 0)), PixelPoint(x: 250, y: 0))
    }

    func testZoomKeepsTheAnchorStillAndResets() {
        var g = DisplayGeometry(desktop: CGSize(width: 400, height: 400), view: CGSize(width: 400, height: 400))
        let anchor = CGPoint(x: 100, y: 300)
        let under = g.desktopPoint(at: anchor)
        g.zoomBy(2, anchor: anchor)
        XCTAssertEqual(g.scale, 2)
        XCTAssertEqual(g.desktopPoint(at: anchor), under, "the point under the fingers stays put")
        g.zoomBy(100, anchor: anchor)
        XCTAssertEqual(g.scale, DisplayGeometry.maxZoom)
        g.zoomBy(0.001, anchor: anchor)
        XCTAssertEqual(g.scale, 1, "never smaller than the mode's own scale")
        g.zoomBy(3, anchor: anchor)
        g.resetZoom()
        XCTAssertEqual(g.frame, CGRect(x: 0, y: 0, width: 400, height: 400))
    }

    func testAShrinkingDesktopSettlesThePan() {
        var g = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: CGSize(width: 500, height: 500),
                                mode: .actualSize)
        g.panBy(dx: 250, dy: 0)
        g.desktop = CGSize(width: 400, height: 300)
        g.settle()
        XCTAssertEqual(g.frame, CGRect(x: 50, y: 100, width: 400, height: 300), "centred again")
    }

    func testPointerMovesAreLimitedTo120ASecond() {
        var t = PointerThrottle()
        XCTAssertEqual(t.move(to: PixelPoint(x: 1, y: 1), at: 0), PixelPoint(x: 1, y: 1), "the first move goes at once")
        XCTAssertNil(t.move(to: PixelPoint(x: 2, y: 2), at: 0.001))
        XCTAssertNil(t.move(to: PixelPoint(x: 3, y: 3), at: 0.002), "a newer move replaces the waiting one")
        XCTAssertNil(t.due(at: 0.005), "not yet")
        XCTAssertEqual(t.due(at: 0.009), PixelPoint(x: 3, y: 3))
        XCTAssertNil(t.due(at: 0.02), "nothing waits now")
        XCTAssertNil(t.move(to: PixelPoint(x: 4, y: 4), at: 0.0095))
        XCTAssertEqual(t.flush(at: 0.0096), PixelPoint(x: 4, y: 4), "a click takes the waiting move first")
        XCTAssertNil(t.flush(at: 0.0097))
        // 1000 moves over one second send at most 121 (one at each end).
        var t2 = PointerThrottle()
        var sent = 0
        for i in 0..<1000 {
            let now = Double(i) / 1000
            if t2.move(to: PixelPoint(x: UInt32(i), y: 0), at: now) != nil { sent += 1 }
            if t2.due(at: now) != nil { sent += 1 }
        }
        XCTAssertLessThanOrEqual(sent, 121)
        XCTAssertGreaterThanOrEqual(sent, 100)
    }

    func testCursorShapesKeepTheirHotspotInside() throws {
        let rgba = Data(repeating: 255, count: 4 * 3 * 2)
        let c = try XCTUnwrap(RemoteCursor(width: 4, height: 3, hotspotX: 9, hotspotY: 1, rgba: Data(count: 48)))
        XCTAssertEqual(c.hotspotX, 3, "clamped into the shape")
        XCTAssertEqual(c.hotspotY, 1)
        XCTAssertNil(RemoteCursor(width: 0, height: 0, hotspotX: 0, hotspotY: 0, rgba: Data()), "hidden")
        XCTAssertNil(RemoteCursor(width: 4, height: 3, hotspotX: 0, hotspotY: 0, rgba: rgba), "wrong length")
        let arrow = RemoteCursor.arrow
        XCTAssertEqual(arrow.rgba.count, arrow.width * arrow.height * 4)
        XCTAssertEqual(arrow.hotspotX, 0)
    }

    func testSettingsComeFromTheInspectorModel() {
        func model(_ fields: [(String, FieldValue)]) -> InspectorModel {
            InspectorModel(title: "t", sections: [InspectorSection(
                id: "s", title: "Screen Sharing",
                fields: fields.map { key, value in
                    FieldModel(key: key, label: key, kind: .toggle, value: value, origin: .own,
                               inheritable: true, overridden: true)
                })], links: [])
        }
        XCTAssertEqual(GraphicalSettings(model: nil), .standard)
        let s = GraphicalSettings(model: model([
            ("screen_sharing.scaling", .choice(id: "actual_size")),
            ("screen_sharing.resize_to_window", .bool(value: false)),
            ("screen_sharing.clipboard", .bool(value: false)),
            ("ssh.font_size", .integer(value: 3)),
        ]))
        XCTAssertEqual(s.scaling, .actualSize)
        XCTAssertFalse(s.resizeToWindow)
        XCTAssertFalse(s.clipboard)
        XCTAssertFalse(s.viewOnly)
        XCTAssertTrue(GraphicalSettings(model: model([("vnc.view_only", .bool(value: true))])).viewOnly)
        XCTAssertEqual(GraphicalSettings(model: model([("vnc.scaling", .choice(id: "stretch"))])).scaling,
                       .smartSizing, "unknown ids fall back")
        XCTAssertEqual(GraphicalSettings.scalingKey(for: .vnc), "vnc.scaling")
        XCTAssertNil(GraphicalSettings.scalingKey(for: .ssh))
    }
}
```

Run: the macOS unit tests.
Expected: the build fails: `DisplayGeometry`, `PointerThrottle`, `RemoteCursor` and `GraphicalSettings` don't exist yet.

- [ ] **Step 2: Geometry.** Create `app/Halo/Graphics/DisplayGeometry.swift`:

```swift
import CoreGraphics

/// How a remote desktop fits its view: the connection's `scaling` setting.
/// Raw values are the Rust inspector's choice ids.
enum DisplayMode: String, CaseIterable, Identifiable {
    case smartSizing = "smart_sizing"
    case actualSize = "actual_size"

    var id: String { rawValue }

    var title: String {
        switch self {
        case .smartSizing: "Smart Sizing"
        case .actualSize: "Actual Size"
        }
    }
}

/// A pixel on the remote desktop.
struct PixelPoint: Equatable {
    var x: UInt32
    var y: UInt32
}

/// Where the remote desktop sits in its view, all in pixels. Smart sizing
/// fits the whole desktop (letterboxed); actual size shows it 1:1. Pinch zoom
/// multiplies either, and `pan` moves a desktop larger than the view.
struct DisplayGeometry: Equatable {
    /// The remote desktop (framebuffer) size.
    var desktop: CGSize
    /// The view's drawable size.
    var view: CGSize
    var mode: DisplayMode = .smartSizing
    /// Local zoom on top of the mode's scale, 1...maxZoom.
    private(set) var zoom: CGFloat = 1
    /// How far the desktop is moved from centred; kept so no gap shows at an
    /// edge of a desktop larger than the view.
    private(set) var pan: CGPoint = .zero

    static let maxZoom: CGFloat = 8

    init(desktop: CGSize, view: CGSize, mode: DisplayMode = .smartSizing) {
        self.desktop = desktop
        self.view = view
        self.mode = mode
    }

    /// Desktop pixels to view pixels.
    var scale: CGFloat {
        guard desktop.width > 0, desktop.height > 0 else { return 1 }
        let base = mode == .smartSizing ? min(view.width / desktop.width, view.height / desktop.height) : 1
        return base * zoom
    }

    /// The desktop's rectangle in the view.
    var frame: CGRect {
        let size = CGSize(width: desktop.width * scale, height: desktop.height * scale)
        let p = clamped(pan, for: size)
        return CGRect(x: (view.width - size.width) / 2 + p.x, y: (view.height - size.height) / 2 + p.y,
                      width: size.width, height: size.height)
    }

    /// Whether the desktop is bigger than the view, so panning means something.
    var canPan: Bool { frame.width > view.width || frame.height > view.height }

    /// The desktop pixel under a view point, clamped to the desktop.
    func desktopPoint(at point: CGPoint) -> PixelPoint {
        let f = frame
        let x = ((point.x - f.minX) / scale).rounded(.down)
        let y = ((point.y - f.minY) / scale).rounded(.down)
        return PixelPoint(x: UInt32(min(max(x, 0), max(desktop.width - 1, 0))),
                          y: UInt32(min(max(y, 0), max(desktop.height - 1, 0))))
    }

    /// A desktop position in view pixels.
    func viewPoint(x: CGFloat, y: CGFloat) -> CGPoint {
        let f = frame
        return CGPoint(x: f.minX + x * scale, y: f.minY + y * scale)
    }

    mutating func panBy(dx: CGFloat, dy: CGFloat) {
        pan = clamped(CGPoint(x: pan.x + dx, y: pan.y + dy),
                      for: CGSize(width: desktop.width * scale, height: desktop.height * scale))
    }

    /// Zooms by `factor`, keeping the desktop point under `anchor` (view pixels) still.
    mutating func zoomBy(_ factor: CGFloat, anchor: CGPoint) {
        let before = frame
        let newZoom = min(max(zoom * factor, 1), Self.maxZoom)
        guard newZoom != zoom, before.width > 0, before.height > 0 else { return }
        let u = (anchor.x - before.minX) / before.width
        let v = (anchor.y - before.minY) / before.height
        zoom = newZoom
        let size = CGSize(width: desktop.width * scale, height: desktop.height * scale)
        // Put the anchor's desktop point back under the anchor.
        let centred = CGPoint(x: (view.width - size.width) / 2, y: (view.height - size.height) / 2)
        pan = clamped(CGPoint(x: anchor.x - u * size.width - centred.x,
                              y: anchor.y - v * size.height - centred.y), for: size)
    }

    /// Back to the mode's own scale, centred (a two-finger double-tap).
    mutating func resetZoom() {
        zoom = 1
        pan = .zero
    }

    /// Re-applies the pan limits after the view, desktop or mode changed.
    mutating func settle() {
        pan = clamped(pan, for: CGSize(width: desktop.width * scale, height: desktop.height * scale))
    }

    private func clamped(_ p: CGPoint, for size: CGSize) -> CGPoint {
        let limitX = max((size.width - view.width) / 2, 0)
        let limitY = max((size.height - view.height) / 2, 0)
        return CGPoint(x: min(max(p.x, -limitX), limitX), y: min(max(p.y, -limitY), limitY))
    }
}
```

- [ ] **Step 3: The pointer limit.** Create `app/Halo/Graphics/PointerThrottle.swift`:

```swift
import Foundation

/// Limits pointer moves to 120 a second (Rust sends every move it gets). A move
/// that comes too soon waits, and a newer one replaces it; the display tick
/// sends it when its time comes. Buttons and scrolls take the waiting move
/// first, so the remote sees them where the pointer is.
struct PointerThrottle {
    static let interval: TimeInterval = 1.0 / 120

    private var lastSent: TimeInterval = -.infinity
    private(set) var pending: PixelPoint?

    /// The move to send now, if any.
    mutating func move(to point: PixelPoint, at now: TimeInterval) -> PixelPoint? {
        if now - lastSent >= Self.interval {
            lastSent = now
            pending = nil
            return point
        }
        pending = point
        return nil
    }

    /// From the display tick: the waiting move, once its time has come.
    mutating func due(at now: TimeInterval) -> PixelPoint? {
        guard let p = pending, now - lastSent >= Self.interval else { return nil }
        lastSent = now
        pending = nil
        return p
    }

    /// Before a button or scroll: the waiting move, whatever the time.
    mutating func flush(at now: TimeInterval) -> PixelPoint? {
        guard let p = pending else { return nil }
        lastSent = now
        pending = nil
        return p
    }
}
```

- [ ] **Step 4: Cursor shapes.** Create `app/Halo/Graphics/RemoteCursor.swift`:

```swift
import Foundation

/// A cursor shape for the overlay: straight (not premultiplied) RGBA rows.
struct RemoteCursor: Equatable {
    let width: Int
    let height: Int
    /// Always inside the shape, whatever the server sent.
    let hotspotX: Int
    let hotspotY: Int
    let rgba: Data

    /// From a `SessionEvent.cursor`. `nil` when the server hides the cursor
    /// (an empty shape) or the pixels don't match the size.
    init?(width: UInt32, height: UInt32, hotspotX: UInt32, hotspotY: UInt32, rgba: Data) {
        let w = Int(width), h = Int(height)
        guard w > 0, h > 0, rgba.count == w * h * 4 else { return nil }
        self.width = w
        self.height = h
        // The server may put the hotspot outside the shape; drawing must not.
        self.hotspotX = min(Int(hotspotX), w - 1)
        self.hotspotY = min(Int(hotspotY), h - 1)
        self.rgba = rgba
    }

    /// The arrow shown until the server sends a shape: black with a white
    /// edge, hotspot at the tip.
    static let arrow: RemoteCursor = {
        let rows = [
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
            "X.....XXXXX ",
            "X..X..X     ",
            "X.X X..X    ",
            "XX  X..X    ",
            "X    X..X   ",
            "     X..X   ",
            "      XX    ",
        ]
        var rgba = Data()
        for row in rows {
            for c in row {
                switch c {
                case "X": rgba.append(contentsOf: [255, 255, 255, 255])
                case ".": rgba.append(contentsOf: [0, 0, 0, 255])
                default: rgba.append(contentsOf: [0, 0, 0, 0])
                }
            }
        }
        return RemoteCursor(width: 12, height: UInt32(rows.count), hotspotX: 0, hotspotY: 0, rgba: rgba)!
    }()
}
```

- [ ] **Step 5: Settings.** Create `app/Halo/Graphics/GraphicalSettings.swift`:

```swift
import Foundation

/// A VNC or Screen Sharing connection's display settings, from its effective
/// values in the inspector model (keys `vnc.*` or `screen_sharing.*`).
struct GraphicalSettings: Equatable {
    var scaling: DisplayMode = .smartSizing
    /// Ask the server to match the view's size (ExtendedDesktopSize).
    var resizeToWindow = true
    /// VNC only: Rust drops input and clipboard, and the toolbar shows a lock.
    var viewOnly = false
    var clipboard = true

    static let standard = GraphicalSettings()

    init() {}

    init(model: InspectorModel?) {
        guard let model else { return }
        for field in model.sections.flatMap(\.fields) {
            let key = field.key.split(separator: ".", maxSplits: 1).last.map(String.init) ?? ""
            guard field.key.hasPrefix("vnc.") || field.key.hasPrefix("screen_sharing.") else { continue }
            switch (key, field.value) {
            case ("scaling", .choice(let id)):
                scaling = DisplayMode(rawValue: id) ?? .smartSizing
            case ("resize_to_window", .bool(let on)):
                resizeToWindow = on
            case ("view_only", .bool(let on)):
                viewOnly = on
            case ("clipboard", .bool(let on)):
                clipboard = on
            default:
                break
            }
        }
    }

    /// The inspector key for the scaling setting of a connection's protocol.
    static func scalingKey(for tag: ProtocolTag) -> String? {
        switch tag {
        case .vnc: "vnc.scaling"
        case .screenSharing: "screen_sharing.scaling"
        case .ssh, .rdp: nil
        }
    }
}
```

- [ ] **Step 6: Gate and commit.**

Run: the app gate (XcodeGen picks up the new `Graphics` folder).
Expected: both builds clean; macOS unit tests **66**, 1 skipped.

```bash
git add app
git commit -m "feat(app): display geometry, pointer limit, cursor shapes and graphical settings"
```

---

### Task 4: The Metal renderer and the offscreen pixel test

**Files:**
- Create: `app/Halo/Graphics/FramebufferSource.swift`, `app/Halo/Graphics/FrameRenderer.swift`
- Test: `app/HaloTests/FrameRendererTests.swift`

**Interfaces:**
- **Consumes:** `halo_fb_lock/unlock/ack_epoch/release`, `HaloFb`, `HaloRect` from `halo_ffiFFI` (D1); `DisplayGeometry`, `RemoteCursor` (Task 3).
- **Produces:**
  - `struct DamageRect { x, y, width, height: Int }`; `struct LockedFrame { pixels, width, height, stride, length, epoch, damage }`.
  - `protocol FramebufferSource: AnyObject, Sendable { func lock(maxDamage: Int) -> LockedFrame?; func unlock(); func ackEpoch(_: UInt64) }`.
  - `final class HaloFramebuffer: FramebufferSource` with `init?(handle: UInt64)`; it calls `halo_fb_release` in `deinit`.
  - `struct CursorPlacement: Equatable { shape: RemoteCursor; x, y: CGFloat }`.
  - `@MainActor final class FrameRenderer` with `init?(device:)`, `device`, `commandQueue`, `texture`, `static let pixelFormat = .bgra8Unorm`, `static let maxDamage = 32`, `static let wrapsFramebuffer` (false only in the Simulator, which copies damaged rows instead), `reset()`, `dropTexture()`, `waitForUploads()`, `upload(from:) -> Bool`, `draw(into:pass:geometry:cursor:)`.
  - Test helpers (in the test target, used again by Tasks 5 and 6): `TestFramebuffer` (`init(width:height:)`, `resize`, `set(x:y:to:)`, `damage(_:)`, `snapshot`, `static pattern(x:y:)`) and `FrameRenderer.render(_:cursor:) -> [UInt8]`.

- [ ] **Step 1: Write the pixel tests.** Create `app/HaloTests/FrameRendererTests.swift`. `TestFramebuffer` lays out memory as Rust does (page-aligned, rows rounded to 256 bytes) and fills it with Rust's test pattern; `render` draws offscreen and reads the pixels back:

```swift
import Metal
import Synchronization
import XCTest
@testable import Halo

/// A framebuffer in Swift memory, laid out like Rust's: page-aligned, rows
/// 256-byte aligned. Records how the renderer locks it.
final class TestFramebuffer: FramebufferSource, @unchecked Sendable {
    struct Record {
        var locks = 0
        var unlocks = 0
        var lockedTwice = 0
        var acked: [UInt64] = []
        var held = false
        var damage: [DamageRect] = []
    }

    private(set) var width = 0
    private(set) var height = 0
    private(set) var stride = 0
    private(set) var epoch: UInt64 = 0
    private var memory: UnsafeMutableRawPointer?
    private var length = 0
    private let record = Mutex(Record())

    init(width: Int, height: Int) {
        resize(width: width, height: height)
    }

    deinit {
        free(memory)
    }

    var snapshot: Record { record.withLock { $0 } }

    /// A new epoch with new memory showing the test pattern. (The old memory
    /// is freed at once: tests only resize between uploads.)
    func resize(width: Int, height: Int) {
        free(memory)
        let page = Int(getpagesize())
        self.width = width
        self.height = height
        stride = (width * 4 + 255) / 256 * 256
        length = max((stride * height + page - 1) / page * page, page)
        var p: UnsafeMutableRawPointer?
        posix_memalign(&p, page, length)
        memory = p
        epoch += 1
        for y in 0..<height {
            for x in 0..<width {
                set(x: x, y: y, to: Self.pattern(x: x, y: y))
            }
        }
        record.withLock { $0.damage = [] }
    }

    /// Rust's test pattern: B = x, G = y, R = x ^ y (low bytes).
    static func pattern(x: Int, y: Int) -> [UInt8] {
        [UInt8(x & 0xFF), UInt8(y & 0xFF), UInt8((x ^ y) & 0xFF), 0]
    }

    func set(x: Int, y: Int, to bgrx: [UInt8]) {
        let p = memory!.advanced(by: y * stride + x * 4).assumingMemoryBound(to: UInt8.self)
        for i in 0..<4 { p[i] = bgrx[i] }
    }

    func damage(_ rect: DamageRect) {
        record.withLock { $0.damage.append(rect) }
    }

    func lock(maxDamage: Int) -> LockedFrame? {
        let damage: [DamageRect] = record.withLock {
            if $0.held { $0.lockedTwice += 1 }
            $0.held = true
            $0.locks += 1
            defer { $0.damage = [] }
            return $0.damage
        }
        return LockedFrame(pixels: memory!, width: width, height: height, stride: stride, length: length,
                           epoch: epoch, damage: damage)
    }

    func unlock() {
        record.withLock {
            $0.held = false
            $0.unlocks += 1
        }
    }

    func ackEpoch(_ epoch: UInt64) {
        record.withLock { $0.acked.append(epoch) }
    }
}

@MainActor
extension FrameRenderer {
    /// Draws into an offscreen texture of the geometry's view size and reads
    /// it back as BGRA rows.
    func render(_ geometry: DisplayGeometry, cursor: CursorPlacement? = nil) -> [UInt8] {
        let w = Int(geometry.view.width), h = Int(geometry.view.height)
        let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: Self.pixelFormat, width: w, height: h,
                                                         mipmapped: false)
        d.storageMode = .private
        d.usage = .renderTarget
        let target = device.makeTexture(descriptor: d)!
        let readback = device.makeBuffer(length: w * h * 4, options: .storageModeShared)!
        let commands = commandQueue.makeCommandBuffer()!
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = target
        pass.colorAttachments[0].storeAction = .store
        draw(into: commands, pass: pass, geometry: geometry, cursor: cursor)
        let blit = commands.makeBlitCommandEncoder()!
        blit.copy(from: target, sourceSlice: 0, sourceLevel: 0, sourceOrigin: MTLOrigin(),
                  sourceSize: MTLSize(width: w, height: h, depth: 1), to: readback, destinationOffset: 0,
                  destinationBytesPerRow: w * 4, destinationBytesPerImage: w * h * 4)
        blit.endEncoding()
        commands.commit()
        commands.waitUntilCompleted()
        return Array(UnsafeBufferPointer(start: readback.contents().assumingMemoryBound(to: UInt8.self),
                                         count: w * h * 4))
    }
}

/// The offscreen Metal pixel test (spec §11): what the renderer draws matches
/// the framebuffer exactly at actual size, through damage and resizes.
@MainActor
final class FrameRendererTests: XCTestCase {
    private func renderer() throws -> FrameRenderer {
        try XCTUnwrap(FrameRenderer(), "Metal is available")
    }

    private func oneToOne(_ fb: TestFramebuffer) -> DisplayGeometry {
        DisplayGeometry(desktop: CGSize(width: fb.width, height: fb.height),
                        view: CGSize(width: fb.width, height: fb.height), mode: .actualSize)
    }

    /// The pattern as the renderer should draw it: opaque BGRA.
    private func expected(_ fb: TestFramebuffer, changes: [(Int, Int, [UInt8])] = []) -> [UInt8] {
        var out = [UInt8]()
        out.reserveCapacity(fb.width * fb.height * 4)
        for y in 0..<fb.height {
            for x in 0..<fb.width {
                var px = TestFramebuffer.pattern(x: x, y: y)
                if let change = changes.first(where: { $0.0 == x && $0.1 == y }) { px = change.2 }
                px[3] = 255
                out.append(contentsOf: px)
            }
        }
        return out
    }

    private func uploaded(_ r: FrameRenderer, _ fb: TestFramebuffer) -> Bool {
        let done = r.upload(from: fb)
        r.waitForUploads()
        return done
    }

    func testTheFirstFrameMatchesTheFramebufferAndItsEpochIsAcknowledged() throws {
        let r = try renderer()
        let fb = TestFramebuffer(width: 300, height: 200)
        XCTAssertTrue(uploaded(r, fb))
        XCTAssertEqual(r.render(oneToOne(fb)), expected(fb))
        XCTAssertEqual(fb.snapshot.acked, [1], "acknowledged after its first upload")
        XCTAssertEqual(fb.snapshot.unlocks, 1, "unlocked by the completion handler")
        XCTAssertFalse(uploaded(r, fb), "nothing changed, nothing uploaded")
        XCTAssertEqual(fb.snapshot.unlocks, 2, "but the lock was still released")
        XCTAssertEqual(fb.snapshot.acked, [1], "acknowledged once")
    }

    func testOnlyDamagedPixelsAreCopied() throws {
        let r = try renderer()
        let fb = TestFramebuffer(width: 64, height: 64)
        XCTAssertTrue(uploaded(r, fb))
        let red: [UInt8] = [0, 0, 255, 0]
        fb.set(x: 5, y: 6, to: red)
        fb.set(x: 40, y: 40, to: red) // changed without damage: not uploaded
        fb.damage(DamageRect(x: 5, y: 6, width: 1, height: 1))
        XCTAssertTrue(uploaded(r, fb))
        XCTAssertEqual(r.render(oneToOne(fb)), expected(fb, changes: [(5, 6, red)]))
    }

    func testAResizeIsDrawnFromTheNewMemoryAndAcknowledged() throws {
        let r = try renderer()
        let fb = TestFramebuffer(width: 64, height: 48)
        XCTAssertTrue(uploaded(r, fb))
        fb.resize(width: 100, height: 70)
        XCTAssertTrue(uploaded(r, fb))
        XCTAssertEqual(r.texture?.width, 100)
        XCTAssertEqual(r.render(oneToOne(fb)), expected(fb))
        XCTAssertEqual(fb.snapshot.acked, [1, 2])
    }

    func testATickWhileAnUploadHoldsTheLockIsSkipped() throws {
        let r = try renderer()
        let fb = TestFramebuffer(width: 512, height: 512)
        // Back to back, without waiting: later calls either skip or find the
        // lock already released; none may lock twice.
        for _ in 0..<20 {
            fb.damage(DamageRect(x: 0, y: 0, width: 512, height: 512))
            _ = r.upload(from: fb)
        }
        r.waitForUploads()
        let s = fb.snapshot
        XCTAssertEqual(s.lockedTwice, 0)
        XCTAssertEqual(s.locks, s.unlocks)
        XCTAssertFalse(s.held)
    }

    func testADroppedTextureIsUploadedInFull() throws {
        let r = try renderer()
        let fb = TestFramebuffer(width: 32, height: 32)
        XCTAssertTrue(uploaded(r, fb))
        r.dropTexture()
        XCTAssertNil(r.texture)
        XCTAssertTrue(uploaded(r, fb), "everything again, though nothing was damaged")
        XCTAssertEqual(r.render(oneToOne(fb)), expected(fb))
        XCTAssertEqual(fb.snapshot.acked, [1], "same epoch, no new acknowledgement")
    }

    func testTheCursorIsDrawnAtItsHotspotOverTheDesktop() throws {
        let r = try renderer()
        let fb = TestFramebuffer(width: 32, height: 32)
        XCTAssertTrue(uploaded(r, fb))
        // 2×2 opaque green with the hotspot at its bottom-right pixel.
        let green = Data([0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255])
        let shape = try XCTUnwrap(RemoteCursor(width: 2, height: 2, hotspotX: 1, hotspotY: 1, rgba: green))
        let out = r.render(oneToOne(fb), cursor: CursorPlacement(shape: shape, x: 10, y: 10))
        let pixel = { (x: Int, y: Int) in Array(out[(y * 32 + x) * 4..<(y * 32 + x) * 4 + 4]) }
        XCTAssertEqual(pixel(9, 9), [0, 255, 0, 255], "BGRA green, up and left of the hotspot")
        XCTAssertEqual(pixel(10, 10), [0, 255, 0, 255])
        XCTAssertEqual(pixel(11, 11), [11, 11, 0, 255], "the desktop past the cursor")
    }

    func testSmartSizingLetterboxes() throws {
        let r = try renderer()
        let fb = TestFramebuffer(width: 40, height: 20)
        XCTAssertTrue(uploaded(r, fb))
        let out = r.render(DisplayGeometry(desktop: CGSize(width: 40, height: 20), view: CGSize(width: 80, height: 80)))
        let pixel = { (x: Int, y: Int) in Array(out[(y * 80 + x) * 4..<(y * 80 + x) * 4 + 4]) }
        XCTAssertEqual(pixel(40, 5), [20, 20, 20, 255], "the letterbox above the desktop")
        XCTAssertEqual(pixel(40, 40)[3], 255)
        XCTAssertNotEqual(pixel(40, 40), [20, 20, 20, 255], "the desktop in the middle")
    }
}
```

Run: the macOS unit tests.
Expected: the build fails: `FramebufferSource` and `FrameRenderer` don't exist yet.

- [ ] **Step 2: The source.** Create `app/Halo/Graphics/FramebufferSource.swift`:

```swift
import Foundation
import halo_ffiFFI

/// A damaged rectangle, in framebuffer pixels.
struct DamageRect: Equatable {
    var x: Int
    var y: Int
    var width: Int
    var height: Int
}

/// One lock of a framebuffer: where its pixels are and what changed since the
/// last lock. The pixels may only be read until `unlock`.
struct LockedFrame {
    /// Page-aligned BGRA (the fourth byte is unused); `length` is whole pages.
    let pixels: UnsafeMutableRawPointer
    let width: Int
    let height: Int
    /// Bytes from one row to the next.
    let stride: Int
    let length: Int
    /// Changes when the desktop is resized; the memory then moves.
    let epoch: UInt64
    let damage: [DamageRect]
}

/// What the renderer draws from: a graphical session's framebuffer (or a
/// test's). `unlock` and `ackEpoch` may be called from any thread.
protocol FramebufferSource: AnyObject, Sendable {
    /// Blocks while a previous lock is outstanding: call `unlock` exactly once
    /// after every frame returned, before locking again. `nil` locks nothing.
    func lock(maxDamage: Int) -> LockedFrame?
    func unlock()
    /// The renderer now draws from `epoch`, so older memory can go.
    func ackEpoch(_ epoch: UInt64)
}

/// A `GraphicalSession`'s framebuffer, through the `halo_fb_*` C interface.
/// Releases its handle when the last reference goes (the renderer keeps one
/// until its uploads finish).
final class HaloFramebuffer: FramebufferSource, @unchecked Sendable {
    // The C functions are thread-safe; the handle itself never changes.
    private let handle: OpaquePointer

    /// Takes ownership of a handle from `GraphicalSession.framebufferHandle()`.
    init?(handle: UInt64) {
        guard let pointer = OpaquePointer(bitPattern: UInt(handle)) else { return nil }
        self.handle = pointer
    }

    deinit {
        halo_fb_release(handle)
    }

    func lock(maxDamage: Int) -> LockedFrame? {
        var fb = HaloFb()
        var rects = [HaloRect](repeating: HaloRect(), count: max(maxDamage, 1))
        var count: UInt32 = 0
        let locked = rects.withUnsafeMutableBufferPointer {
            halo_fb_lock(handle, &fb, $0.baseAddress, UInt32($0.count), &count)
        }
        guard locked else { return nil }
        guard let pixels = fb.ptr else {
            halo_fb_unlock(handle)
            return nil
        }
        return LockedFrame(
            pixels: UnsafeMutableRawPointer(pixels), width: Int(fb.width), height: Int(fb.height),
            stride: Int(fb.stride), length: fb.len, epoch: fb.epoch,
            damage: rects.prefix(Int(count)).map {
                DamageRect(x: Int($0.x), y: Int($0.y), width: Int($0.w), height: Int($0.h))
            })
    }

    func unlock() {
        halo_fb_unlock(handle)
    }

    func ackEpoch(_ epoch: UInt64) {
        halo_fb_ack_epoch(handle, epoch)
    }
}
```

- [ ] **Step 3: The renderer.** Create `app/Halo/Graphics/FrameRenderer.swift`:

```swift
import CoreGraphics
import Metal
import Synchronization

/// Where to draw the cursor overlay: a shape whose hotspot sits on a desktop
/// position (in desktop pixels, fractions allowed).
struct CursorPlacement: Equatable {
    var shape: RemoteCursor
    var x: CGFloat
    var y: CGFloat
}

/// Copies a framebuffer into a private texture (only what changed) and draws
/// it, with the cursor overlay, into a render pass. The upload holds the
/// framebuffer's lock until the GPU has copied the pixels; while it does, new
/// uploads are skipped rather than waiting on the lock.
@MainActor
final class FrameRenderer {
    static let pixelFormat: MTLPixelFormat = .bgra8Unorm
    static let maxDamage = 32
    /// The Simulator's Metal can't wrap memory it didn't allocate itself
    /// (`makeBuffer(bytesNoCopy:)` traps there), so there damaged rows are
    /// copied into a Metal buffer first. Devices and Macs read Rust's memory directly.
    #if targetEnvironment(simulator)
    static let wrapsFramebuffer = false
    #else
    static let wrapsFramebuffer = true
    #endif

    let device: MTLDevice
    private let queue: MTLCommandQueue
    private let desktopPipeline: MTLRenderPipelineState
    private let cursorPipeline: MTLRenderPipelineState
    private let nearest: MTLSamplerState
    private let linear: MTLSamplerState

    /// The desktop as last uploaded; `nil` until the first upload or after `dropTexture`.
    private(set) var texture: MTLTexture?
    /// The framebuffer's memory for the epoch being drawn, wrapped without
    /// copying (or, in the Simulator, a copy of it).
    private var buffer: MTLBuffer?
    private var bufferEpoch: UInt64?
    private var needsFullUpload = true
    private let busy = UploadFlag()
    private var lastUpload: MTLCommandBuffer?
    private var cursorTexture: (shape: RemoteCursor, texture: MTLTexture)?

    /// `nil` without a Metal device (the view then shows nothing).
    init?(device: MTLDevice? = MTLCreateSystemDefaultDevice()) {
        guard let device, let queue = device.makeCommandQueue(),
              let library = try? device.makeLibrary(source: Self.shaders, options: nil),
              let vertex = library.makeFunction(name: "quad_vertex"),
              let desktop = library.makeFunction(name: "desktop_fragment"),
              let cursor = library.makeFunction(name: "cursor_fragment") else { return nil }
        let d = MTLRenderPipelineDescriptor()
        d.vertexFunction = vertex
        d.fragmentFunction = desktop
        d.colorAttachments[0].pixelFormat = Self.pixelFormat
        let c = MTLRenderPipelineDescriptor()
        c.vertexFunction = vertex
        c.fragmentFunction = cursor
        c.colorAttachments[0].pixelFormat = Self.pixelFormat
        // Cursor pixels are straight (not premultiplied) alpha.
        c.colorAttachments[0].isBlendingEnabled = true
        c.colorAttachments[0].sourceRGBBlendFactor = .sourceAlpha
        c.colorAttachments[0].destinationRGBBlendFactor = .oneMinusSourceAlpha
        c.colorAttachments[0].sourceAlphaBlendFactor = .one
        c.colorAttachments[0].destinationAlphaBlendFactor = .oneMinusSourceAlpha
        guard let desktopPipeline = try? device.makeRenderPipelineState(descriptor: d),
              let cursorPipeline = try? device.makeRenderPipelineState(descriptor: c),
              let nearest = Self.sampler(device, .nearest),
              let linear = Self.sampler(device, .linear) else { return nil }
        self.device = device
        self.queue = queue
        self.desktopPipeline = desktopPipeline
        self.cursorPipeline = cursorPipeline
        self.nearest = nearest
        self.linear = linear
    }

    var commandQueue: MTLCommandQueue { queue }

    /// A new framebuffer (a new session): forget the old memory.
    func reset() {
        waitForUploads()
        buffer = nil
        bufferEpoch = nil
        needsFullUpload = true
    }

    /// Low memory, tab in the background: free the texture. The next upload
    /// copies the whole frame again from the framebuffer, which keeps it.
    func dropTexture() {
        texture = nil
        cursorTexture = nil
        needsFullUpload = true
    }

    /// Blocks until uploads already committed have finished (and unlocked).
    func waitForUploads() {
        lastUpload?.waitUntilCompleted()
        lastUpload = nil
    }

    /// Copies what changed in `source` into the texture. Skips (returns false)
    /// while the previous upload still holds the lock. True when it committed
    /// an upload, so the next draw shows new pixels.
    func upload(from source: FramebufferSource) -> Bool {
        guard !busy.isSet else { return false }
        guard let frame = source.lock(maxDamage: Self.maxDamage) else { return false }
        let newEpoch = frame.epoch != bufferEpoch
        if newEpoch {
            // The memory stays put until a later epoch is acknowledged.
            buffer = Self.wrapsFramebuffer
                ? device.makeBuffer(bytesNoCopy: frame.pixels, length: frame.length,
                                    options: .storageModeShared, deallocator: nil)
                : device.makeBuffer(length: frame.length, options: .storageModeShared)
            bufferEpoch = buffer == nil ? nil : frame.epoch
            needsFullUpload = true
        }
        if texture?.width != frame.width || texture?.height != frame.height {
            texture = makeTexture(width: frame.width, height: frame.height)
            needsFullUpload = true
        }
        let rects = needsFullUpload
            ? [DamageRect(x: 0, y: 0, width: frame.width, height: frame.height)]
            : frame.damage
        guard !rects.isEmpty, let buffer, let texture,
              let commands = queue.makeCommandBuffer(),
              let blit = commands.makeBlitCommandEncoder() else {
            source.unlock()
            return false
        }
        for r in rects where r.width > 0 && r.height > 0
            && r.x + r.width <= frame.width && r.y + r.height <= frame.height {
            if !Self.wrapsFramebuffer {
                for row in r.y..<(r.y + r.height) {
                    let offset = row * frame.stride + r.x * 4
                    buffer.contents().advanced(by: offset)
                        .copyMemory(from: frame.pixels.advanced(by: offset), byteCount: r.width * 4)
                }
            }
            blit.copy(from: buffer, sourceOffset: r.y * frame.stride + r.x * 4,
                      sourceBytesPerRow: frame.stride, sourceBytesPerImage: frame.stride * r.height,
                      sourceSize: MTLSize(width: r.width, height: r.height, depth: 1),
                      to: texture, destinationSlice: 0, destinationLevel: 0,
                      destinationOrigin: MTLOrigin(x: r.x, y: r.y, z: 0))
        }
        blit.endEncoding()
        busy.set(true)
        let busy = busy, epoch = frame.epoch
        commands.addCompletedHandler { _ in
            source.unlock()
            // The first upload of a new epoch is done: the old memory can go.
            if newEpoch { source.ackEpoch(epoch) }
            busy.set(false)
        }
        commands.commit()
        lastUpload = commands
        needsFullUpload = false
        return true
    }

    /// Draws the desktop placed by `geometry` (whose `view` is the pass's
    /// target size) and the cursor, clearing around them.
    func draw(into commands: MTLCommandBuffer, pass: MTLRenderPassDescriptor,
              geometry: DisplayGeometry, cursor: CursorPlacement?) {
        pass.colorAttachments[0].loadAction = .clear
        pass.colorAttachments[0].clearColor = MTLClearColor(red: 0.08, green: 0.08, blue: 0.08, alpha: 1)
        guard let encoder = commands.makeRenderCommandEncoder(descriptor: pass) else { return }
        defer { encoder.endEncoding() }
        guard let texture, geometry.view.width > 0, geometry.view.height > 0 else { return }
        encoder.setRenderPipelineState(desktopPipeline)
        var quad = Self.ndc(geometry.frame, in: geometry.view)
        encoder.setVertexBytes(&quad, length: MemoryLayout<SIMD4<Float>>.size, index: 0)
        encoder.setFragmentTexture(texture, index: 0)
        encoder.setFragmentSamplerState(geometry.scale == 1 ? nearest : linear, index: 0)
        encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)

        guard let cursor, let cursorTexture = cursorTexture(for: cursor.shape) else { return }
        let s = geometry.scale
        let tip = geometry.viewPoint(x: cursor.x, y: cursor.y)
        let rect = CGRect(x: tip.x - CGFloat(cursor.shape.hotspotX) * s, y: tip.y - CGFloat(cursor.shape.hotspotY) * s,
                          width: CGFloat(cursor.shape.width) * s, height: CGFloat(cursor.shape.height) * s)
        encoder.setRenderPipelineState(cursorPipeline)
        var cursorQuad = Self.ndc(rect, in: geometry.view)
        encoder.setVertexBytes(&cursorQuad, length: MemoryLayout<SIMD4<Float>>.size, index: 0)
        encoder.setFragmentTexture(cursorTexture, index: 0)
        encoder.setFragmentSamplerState(s == 1 ? nearest : linear, index: 0)
        encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
    }

    private func makeTexture(width: Int, height: Int) -> MTLTexture? {
        guard width > 0, height > 0 else { return nil }
        let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: Self.pixelFormat, width: width,
                                                         height: height, mipmapped: false)
        d.storageMode = .private
        d.usage = .shaderRead
        return device.makeTexture(descriptor: d)
    }

    private func cursorTexture(for shape: RemoteCursor) -> MTLTexture? {
        if let cached = cursorTexture, cached.shape == shape { return cached.texture }
        let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .rgba8Unorm, width: shape.width,
                                                         height: shape.height, mipmapped: false)
        d.usage = .shaderRead
        guard let texture = device.makeTexture(descriptor: d) else { return nil }
        shape.rgba.withUnsafeBytes {
            texture.replace(region: MTLRegionMake2D(0, 0, shape.width, shape.height), mipmapLevel: 0,
                            withBytes: $0.baseAddress!, bytesPerRow: shape.width * 4)
        }
        cursorTexture = (shape, texture)
        return texture
    }

    /// A view rectangle (origin top-left, pixels) as (left, top, right, bottom) in clip space.
    private static func ndc(_ r: CGRect, in view: CGSize) -> SIMD4<Float> {
        SIMD4(Float(r.minX / view.width * 2 - 1), Float(1 - r.minY / view.height * 2),
              Float(r.maxX / view.width * 2 - 1), Float(1 - r.maxY / view.height * 2))
    }

    private static func sampler(_ device: MTLDevice, _ filter: MTLSamplerMinMagFilter) -> MTLSamplerState? {
        let d = MTLSamplerDescriptor()
        d.minFilter = filter
        d.magFilter = filter
        d.sAddressMode = .clampToEdge
        d.tAddressMode = .clampToEdge
        return device.makeSamplerState(descriptor: d)
    }

    /// Compiled at run time, so the build needs no Metal toolchain.
    private static let shaders = """
    #include <metal_stdlib>
    using namespace metal;

    struct VOut { float4 position [[position]]; float2 uv; };

    // A rectangle (left, top, right, bottom in clip space) as a 4-vertex strip.
    vertex VOut quad_vertex(uint vid [[vertex_id]], constant float4 &rect [[buffer(0)]]) {
        float2 corner = float2(vid & 1, vid >> 1);
        VOut out;
        out.position = float4(mix(rect.x, rect.z, corner.x), mix(rect.y, rect.w, corner.y), 0, 1);
        out.uv = corner;
        return out;
    }

    // The framebuffer's fourth byte is unused: the desktop is always opaque.
    fragment float4 desktop_fragment(VOut in [[stage_in]], texture2d<float> tex [[texture(0)]],
                                     sampler s [[sampler(0)]]) {
        return float4(tex.sample(s, in.uv).rgb, 1);
    }

    fragment float4 cursor_fragment(VOut in [[stage_in]], texture2d<float> tex [[texture(0)]],
                                    sampler s [[sampler(0)]]) {
        return tex.sample(s, in.uv);
    }
    """
}

/// Set while an upload holds the framebuffer's lock; cleared by the GPU's
/// completion handler on another thread.
private final class UploadFlag: Sendable {
    private let value = Mutex(false)

    var isSet: Bool { value.withLock { $0 } }

    func set(_ on: Bool) {
        value.withLock { $0 = on }
    }
}
```

- [ ] **Step 4: Gate and commit.**

Run: the app gate.
Expected: both builds clean; macOS unit tests **73**, 1 skipped. All seven `FrameRendererTests` pass: the frame matches the framebuffer exactly at actual size, damage copies only damaged pixels, a resize is drawn from the new memory and acknowledged (`acked == [1, 2]`), back-to-back uploads never lock twice, and the cursor lands on its hotspot.

```bash
git add app
git commit -m "feat(app): Metal renderer with damage uploads, epochs, cursor overlay and offscreen pixel tests"
```

---

### Task 5: `GraphicalController` and `MetalSessionView`

**Files:**
- Create: `app/Halo/Graphics/MetalSessionView.swift`, `GraphicalController.swift`, `GraphicalHostView.swift`
- Test: `app/HaloTests/GraphicalControllerTests.swift`

**Interfaces:**
- **Consumes:** Tasks 3 and 4; `InputEvent`, `MouseButton` (generated).
- **Produces:**
  - `final class MetalSessionView: MTKView` with `onTick`, `onDraw`, `onResize`, `stopDisplayLink()`; on macOS `onPointer`, `onPointerExit`, `onButton`, `onScroll`, `onPan`, `hidesSystemCursor`; on iOS `onPan`, `onPinch`, `onResetZoom`. Accessibility identifier `graphicalSession`.
  - `@MainActor final class GraphicalController` with `init(settings:)`, `view`, `renderer`, `canDraw`, `geometry`, `settings`, `cursor`, `cursorHidden`, `pointer`, `mode`, `cursorPlacement`, `lastRequestedSize`, `onInput: ((InputEvent) -> Void)?`, `onRequestSize: ((UInt32, UInt32) -> Void)?`, `update(settings:)`, `attach(_: FramebufferSource)`, `detach()`, `stop()`, `desktopResized(width:height:)`, `setCursor(_: RemoteCursor?)`, `dropTexture()`, `tick(now:)`, `viewResized(pixels:)`, `pointerMoved(to:at:)`, `pointerExited()`, `button(_:down:at:)`, `scroll(dx:dy:at:)`, `pan(dx:dy:)`, `zoom(by:anchor:)`, `resetZoom()`, `static let resizeDelay = .milliseconds(500)`, `static let drawsDefaultArrow`.
  - `struct GraphicalHostView` (`controller`, `focused`).

- [ ] **Step 1: Write the controller tests.** Create `app/HaloTests/GraphicalControllerTests.swift`:

```swift
import XCTest
@testable import Halo

@MainActor
final class GraphicalControllerTests: XCTestCase {
    private var inputs: [InputEvent] = []
    private var sizes: [PixelPoint] = []

    private func controller(_ settings: GraphicalSettings = .standard) -> GraphicalController {
        let c = GraphicalController(settings: settings)
        c.onInput = { [weak self] in self?.inputs.append($0) }
        c.onRequestSize = { [weak self] w, h in self?.sizes.append(PixelPoint(x: w, y: h)) }
        return c
    }

    private func settle() async {
        try? await Task.sleep(for: GraphicalController.resizeDelay + .milliseconds(200))
    }

    func testTheFirstDesktopSizeAsksForTheViewsSize() {
        let c = controller()
        c.viewResized(pixels: CGSize(width: 800, height: 600))
        c.attach(TestFramebuffer(width: 4, height: 4))
        c.desktopResized(width: 1024, height: 768)
        XCTAssertEqual(sizes, [PixelPoint(x: 800, y: 600)], "at once, not after the delay")
        c.desktopResized(width: 800, height: 600)
        XCTAssertEqual(sizes.count, 1, "the server's answer isn't asked about again")
        XCTAssertEqual(c.geometry.desktop, CGSize(width: 800, height: 600))
    }

    func testLayoutChangesAskOnceTheyStop() async {
        let c = controller()
        c.attach(TestFramebuffer(width: 4, height: 4))
        c.viewResized(pixels: CGSize(width: 900, height: 700))
        c.viewResized(pixels: CGSize(width: 1000, height: 700))
        XCTAssertTrue(sizes.isEmpty, "not while the window is still moving")
        await settle()
        XCTAssertEqual(sizes, [PixelPoint(x: 1000, y: 700)])
        c.viewResized(pixels: CGSize(width: 1000, height: 700))
        await settle()
        XCTAssertEqual(sizes.count, 1, "the same size isn't asked twice")
    }

    func testNoSizeIsAskedForInActualSizeViewOnlyOrWhenTurnedOff() async {
        var off = GraphicalSettings.standard
        off.resizeToWindow = false
        var viewOnly = GraphicalSettings.standard
        viewOnly.viewOnly = true
        var actual = GraphicalSettings.standard
        actual.scaling = .actualSize
        for settings in [off, viewOnly, actual] {
            let c = controller(settings)
            c.attach(TestFramebuffer(width: 4, height: 4))
            c.viewResized(pixels: CGSize(width: 900, height: 700))
            c.desktopResized(width: 1024, height: 768)
            await settle()
            XCTAssertTrue(sizes.isEmpty, "\(settings)")
        }
        // Switching to Smart sizing asks at once.
        let c = controller(actual)
        c.attach(TestFramebuffer(width: 4, height: 4))
        c.viewResized(pixels: CGSize(width: 900, height: 700))
        c.mode = .smartSizing
        XCTAssertEqual(sizes, [PixelPoint(x: 900, y: 700)])
    }

    func testPointerInputIsMappedLimitedAndOrdered() {
        let c = controller()
        c.attach(TestFramebuffer(width: 4, height: 4))
        c.viewResized(pixels: CGSize(width: 500, height: 500))
        c.desktopResized(width: 1000, height: 500) // scale 0.5, letterboxed 125 px top and bottom
        inputs = []
        c.pointerMoved(to: CGPoint(x: 100, y: 150), at: 10)
        c.pointerMoved(to: CGPoint(x: 101, y: 150), at: 10.001) // too soon: waits
        c.button(.left, down: true, at: 10.002)
        c.button(.left, down: false, at: 10.003)
        c.scroll(dx: 0, dy: 12, at: 10.004)
        XCTAssertEqual(inputs, [
            .pointerMove(x: 200, y: 50),
            .pointerMove(x: 202, y: 50), // the waiting move goes before the click
            .button(button: .left, down: true),
            .button(button: .left, down: false),
            .scroll(dx: 0, dy: 12),
        ])
        c.pointerMoved(to: CGPoint(x: 120, y: 150), at: 10.005)
        XCTAssertEqual(inputs.count, 5, "waits for the tick")
        c.tick(now: 10.02)
        XCTAssertEqual(inputs.last, .pointerMove(x: 240, y: 50))
    }

    func testTheCursorOverlayFollowsThePointer() throws {
        let c = controller()
        c.viewResized(pixels: CGSize(width: 100, height: 100))
        c.desktopResized(width: 100, height: 100)
        XCTAssertNil(c.cursorPlacement, "no pointer yet")
        c.pointerMoved(to: CGPoint(x: 10, y: 20), at: 1)
        XCTAssertEqual(c.cursorPlacement?.shape, GraphicalController.drawsDefaultArrow ? .arrow : nil)
        let shape = try XCTUnwrap(RemoteCursor(width: 1, height: 1, hotspotX: 0, hotspotY: 0, rgba: Data(count: 4)))
        c.setCursor(shape)
        XCTAssertEqual(c.cursorPlacement, CursorPlacement(shape: shape, x: 10, y: 20))
        c.setCursor(nil)
        XCTAssertNil(c.cursorPlacement, "the server hid it")
        c.setCursor(shape)
        c.pointerExited()
        XCTAssertNil(c.cursorPlacement)
    }

    func testTicksUploadAndDetachReleasesTheLock() throws {
        let c = controller()
        try XCTSkipUnless(c.canDraw, "no Metal device")
        let fb = TestFramebuffer(width: 64, height: 64)
        c.attach(fb)
        c.tick(now: 1)
        c.detach()
        let s = fb.snapshot
        XCTAssertEqual(s.locks, 1)
        XCTAssertEqual(s.unlocks, 1, "detach waits for the upload")
        XCTAssertEqual(s.acked, [1])
        c.tick(now: 2)
        XCTAssertEqual(fb.snapshot.locks, 1, "nothing after detach")
    }
}
```

Run: the macOS unit tests.
Expected: the build fails: `GraphicalController` doesn't exist yet.

- [ ] **Step 2: The view.** Create `app/Halo/Graphics/MetalSessionView.swift`. It never draws on its own; while it's in a window its display link ticks the controller:

```swift
import MetalKit
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// The view a graphical tab draws into. It doesn't draw on its own
/// (`isPaused`): while it's in a window, its display link calls `onTick`,
/// and the controller asks for a frame only when something changed. It turns
/// mouse and gesture input into calls on the controller; positions are in
/// drawable pixels from the top left.
final class MetalSessionView: MTKView {
    var onTick: ((TimeInterval) -> Void)?
    var onDraw: ((MetalSessionView) -> Void)?
    var onResize: ((CGSize) -> Void)?
    #if os(macOS)
    var onPointer: ((CGPoint) -> Void)?
    var onPointerExit: (() -> Void)?
    var onButton: ((MouseButton, Bool) -> Void)?
    var onScroll: ((CGFloat, CGFloat) -> Void)?
    /// ⌥-scroll: moves a desktop larger than the view instead of scrolling the remote.
    var onPan: ((CGFloat, CGFloat) -> Void)?
    /// True while the overlay draws the cursor, so the system one hides.
    var hidesSystemCursor = false {
        didSet {
            if hidesSystemCursor != oldValue { window?.invalidateCursorRects(for: self) }
        }
    }
    private static let blankCursor = NSCursor(image: NSImage(size: NSSize(width: 1, height: 1)), hotSpot: .zero)
    #else
    var onPan: ((CGFloat, CGFloat) -> Void)?
    var onPinch: ((CGFloat, CGPoint) -> Void)?
    var onResetZoom: (() -> Void)?
    #endif

    private var link: CADisplayLink?

    init(device: MTLDevice?) {
        super.init(frame: CGRect(x: 0, y: 0, width: 640, height: 400), device: device)
        colorPixelFormat = FrameRenderer.pixelFormat
        framebufferOnly = true
        isPaused = true
        enableSetNeedsDisplay = false
        autoResizeDrawable = true
        delegate = self
        #if os(macOS)
        setAccessibilityIdentifier("graphicalSession")
        setAccessibilityRole(.image)
        #else
        accessibilityIdentifier = "graphicalSession"
        isMultipleTouchEnabled = true
        addGestures()
        #endif
    }

    @available(*, unavailable)
    required init(coder: NSCoder) {
        fatalError("not used from storyboards")
    }

    // MARK: Display link: runs only while the view is on screen

    private func updateDisplayLink() {
        link?.invalidate()
        link = nil
        guard window != nil else { return }
        #if os(macOS)
        let link = displayLink(target: self, selector: #selector(step(_:)))
        #else
        let link = CADisplayLink(target: self, selector: #selector(step(_:)))
        #endif
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    /// Stops ticking for good (the tab is closing).
    func stopDisplayLink() {
        link?.invalidate()
        link = nil
        onTick = nil
    }

    @objc private func step(_ link: CADisplayLink) {
        onTick?(link.timestamp)
    }

    #if os(macOS)
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        updateDisplayLink()
    }

    // MARK: Mouse

    override var acceptsFirstResponder: Bool { true }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseMoved, .mouseEnteredAndExited,
                                                               .activeInKeyWindow, .inVisibleRect],
                                       owner: self))
    }

    override func resetCursorRects() {
        addCursorRect(bounds, cursor: hidesSystemCursor ? Self.blankCursor : .arrow)
    }

    private func pixels(_ event: NSEvent) -> CGPoint {
        let p = convertToBacking(convert(event.locationInWindow, from: nil))
        let height = convertToBacking(bounds).height
        // AppKit's y grows upward; the desktop's grows downward.
        return CGPoint(x: p.x, y: height - p.y)
    }

    override func mouseMoved(with event: NSEvent) { onPointer?(pixels(event)) }
    override func mouseDragged(with event: NSEvent) { onPointer?(pixels(event)) }
    override func rightMouseDragged(with event: NSEvent) { onPointer?(pixels(event)) }
    override func otherMouseDragged(with event: NSEvent) { onPointer?(pixels(event)) }
    override func mouseExited(with event: NSEvent) { onPointerExit?() }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        press(.left, true, event)
    }

    override func mouseUp(with event: NSEvent) { press(.left, false, event) }
    override func rightMouseDown(with event: NSEvent) { press(.right, true, event) }
    override func rightMouseUp(with event: NSEvent) { press(.right, false, event) }
    override func otherMouseDown(with event: NSEvent) { press(Self.button(event), true, event) }
    override func otherMouseUp(with event: NSEvent) { press(Self.button(event), false, event) }

    private func press(_ button: MouseButton, _ down: Bool, _ event: NSEvent) {
        onPointer?(pixels(event))
        onButton?(button, down)
    }

    private static func button(_ event: NSEvent) -> MouseButton {
        switch event.buttonNumber {
        case 3: .back
        case 4: .forward
        default: .middle
        }
    }

    override func scrollWheel(with event: NSEvent) {
        // Points for trackpads; a wheel's lines become 10 points (one notch).
        let factor: CGFloat = event.hasPreciseScrollingDeltas ? 1 : 10
        let dx = -event.scrollingDeltaX * factor, dy = -event.scrollingDeltaY * factor
        if event.modifierFlags.contains(.option) {
            let scale = window?.backingScaleFactor ?? 1
            onPan?(-dx * scale, -dy * scale)
        } else {
            onScroll?(dx, dy)
        }
    }
    #else
    override func didMoveToWindow() {
        super.didMoveToWindow()
        updateDisplayLink()
    }

    // MARK: Gestures (touch input to the remote comes with Plan D3)

    private func addGestures() {
        addGestureRecognizer(UIPinchGestureRecognizer(target: self, action: #selector(pinched(_:))))
        let pan = UIPanGestureRecognizer(target: self, action: #selector(panned(_:)))
        pan.minimumNumberOfTouches = 2
        pan.maximumNumberOfTouches = 2
        addGestureRecognizer(pan)
        let reset = UITapGestureRecognizer(target: self, action: #selector(doubleTapped))
        reset.numberOfTouchesRequired = 2
        reset.numberOfTapsRequired = 2
        addGestureRecognizer(reset)
    }

    private var scale: CGFloat { window?.screen.scale ?? contentScaleFactor }

    @objc private func pinched(_ g: UIPinchGestureRecognizer) {
        guard g.state == .changed else { return }
        let p = g.location(in: self)
        onPinch?(g.scale, CGPoint(x: p.x * scale, y: p.y * scale))
        g.scale = 1
    }

    @objc private func panned(_ g: UIPanGestureRecognizer) {
        guard g.state == .changed else { return }
        let t = g.translation(in: self)
        onPan?(t.x * scale, t.y * scale)
        g.setTranslation(.zero, in: self)
    }

    @objc private func doubleTapped() {
        onResetZoom?()
    }
    #endif
}

extension MetalSessionView: MTKViewDelegate {
    func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {
        onResize?(size)
    }

    func draw(in view: MTKView) {
        onDraw?(self)
    }
}
```

- [ ] **Step 3: The controller.** Create `app/Halo/Graphics/GraphicalController.swift`:

```swift
import CoreGraphics
import Foundation
import MetalKit

/// Owns one graphical tab's view, renderer and display state for the tab's
/// whole life (like `TerminalController`), so the last frame survives tab
/// switches and reconnects. Turns ticks into uploads and draws, pointer input
/// into `InputEvent`s, and view sizes into size requests.
@MainActor
final class GraphicalController {
    let view: MetalSessionView
    private let renderer: FrameRenderer?
    private var source: FramebufferSource?

    private(set) var geometry = DisplayGeometry(desktop: CGSize(width: 1, height: 1), view: .zero)
    private(set) var settings: GraphicalSettings
    /// The server's cursor; `nil` until it sends one (the default arrow shows).
    private(set) var cursor: RemoteCursor?
    /// The server hid its cursor.
    private(set) var cursorHidden = false
    /// Where the local pointer is, in desktop pixels; `nil` while it's outside.
    private(set) var pointer: PixelPoint?
    private var throttle = PointerThrottle()
    private var needsDraw = true
    private var resizeTask: Task<Void, Never>?
    private(set) var lastRequestedSize: PixelPoint?
    private var askedFirstSize = false

    /// Keyboard and pointer input for the session.
    var onInput: ((InputEvent) -> Void)?
    /// Asks the remote desktop for a size in pixels.
    var onRequestSize: ((UInt32, UInt32) -> Void)?

    /// How long the view's size must stay put before the remote is asked to match it.
    static let resizeDelay: Duration = .milliseconds(500)

    /// iOS draws its own arrow until the server sends a cursor; the Mac shows
    /// the system arrow instead.
    #if os(macOS)
    static let drawsDefaultArrow = false
    #else
    static let drawsDefaultArrow = true
    #endif

    init(settings: GraphicalSettings) {
        self.settings = settings
        renderer = FrameRenderer()
        view = MetalSessionView(device: renderer?.device)
        geometry.mode = settings.scaling
        geometry.view = view.drawableSize
        view.onTick = { [weak self] now in self?.tick(now: now) }
        view.onDraw = { [weak self] view in self?.draw(in: view) }
        view.onResize = { [weak self] size in self?.viewResized(pixels: size) }
        #if os(macOS)
        view.onPointer = { [weak self] p in self?.pointerMoved(to: p, at: ProcessInfo.processInfo.systemUptime) }
        view.onPointerExit = { [weak self] in self?.pointerExited() }
        view.onButton = { [weak self] b, down in self?.button(b, down: down, at: ProcessInfo.processInfo.systemUptime) }
        view.onScroll = { [weak self] dx, dy in self?.scroll(dx: dx, dy: dy, at: ProcessInfo.processInfo.systemUptime) }
        view.onPan = { [weak self] dx, dy in self?.pan(dx: dx, dy: dy) }
        #else
        view.onPan = { [weak self] dx, dy in self?.pan(dx: dx, dy: dy) }
        view.onPinch = { [weak self] factor, anchor in self?.zoom(by: factor, anchor: anchor) }
        view.onResetZoom = { [weak self] in self?.resetZoom() }
        #endif
    }

    /// Whether Metal is there to draw with.
    var canDraw: Bool { renderer != nil }

    var mode: DisplayMode {
        get { geometry.mode }
        set {
            guard newValue != geometry.mode else { return }
            geometry.mode = newValue
            geometry.resetZoom()
            needsDraw = true
            requestFittingSize()
        }
    }

    /// New settings, read again on every connect. The display mode stays as
    /// the user left it.
    func update(settings: GraphicalSettings) {
        self.settings = settings
    }

    // MARK: Session

    /// Starts drawing a new session's framebuffer.
    func attach(_ source: FramebufferSource) {
        renderer?.reset()
        self.source = source
        askedFirstSize = false
        lastRequestedSize = nil
        cursor = nil
        cursorHidden = false
        needsDraw = true
    }

    /// Stops drawing: no more ticks, uploads finished (and unlocked), the
    /// framebuffer released. The last frame stays in the texture.
    func detach() {
        resizeTask?.cancel()
        renderer?.waitForUploads()
        source = nil
    }

    /// The tab is closing for good.
    func stop() {
        view.stopDisplayLink()
        detach()
    }

    func desktopResized(width: UInt32, height: UInt32) {
        geometry.desktop = CGSize(width: Int(width), height: Int(height))
        geometry.settle()
        needsDraw = true
        // The first size of a session is the server's: ask for the view's now.
        if !askedFirstSize {
            askedFirstSize = true
            requestFittingSize()
        }
    }

    func setCursor(_ shape: RemoteCursor?) {
        cursor = shape
        cursorHidden = shape == nil
        cursorChanged()
    }

    /// Low memory while the tab is in the background.
    func dropTexture() {
        renderer?.dropTexture()
        needsDraw = true
    }

    // MARK: Drawing

    func tick(now: TimeInterval) {
        if let renderer, let source, renderer.upload(from: source) { needsDraw = true }
        if let p = throttle.due(at: now) { onInput?(.pointerMove(x: p.x, y: p.y)) }
        if needsDraw {
            needsDraw = false
            view.draw()
        }
    }

    private func draw(in view: MetalSessionView) {
        guard let renderer, let pass = view.currentRenderPassDescriptor, let drawable = view.currentDrawable,
              let commands = renderer.commandQueue.makeCommandBuffer() else { return }
        renderer.draw(into: commands, pass: pass, geometry: geometry, cursor: cursorPlacement)
        commands.present(drawable)
        commands.commit()
    }

    /// The overlay: the server's shape (or the default arrow) at the pointer.
    var cursorPlacement: CursorPlacement? {
        guard let pointer, !cursorHidden,
              let shape = cursor ?? (Self.drawsDefaultArrow ? .arrow : nil) else { return nil }
        return CursorPlacement(shape: shape, x: CGFloat(pointer.x), y: CGFloat(pointer.y))
    }

    private func cursorChanged() {
        #if os(macOS)
        view.hidesSystemCursor = cursor != nil || cursorHidden
        #endif
        needsDraw = true
    }

    // MARK: Size

    func viewResized(pixels: CGSize) {
        geometry.view = pixels
        geometry.settle()
        needsDraw = true
        resizeTask?.cancel()
        resizeTask = Task { [weak self] in
            try? await Task.sleep(for: Self.resizeDelay)
            guard !Task.isCancelled else { return }
            self?.requestFittingSize()
        }
    }

    /// Asks the remote to match the view, when the settings and mode say to
    /// (`resize_to_window`, Smart sizing, not view-only) and the size is new.
    private func requestFittingSize() {
        guard source != nil, settings.resizeToWindow, !settings.viewOnly, geometry.mode == .smartSizing,
              geometry.view.width >= 1, geometry.view.height >= 1 else { return }
        let size = PixelPoint(x: UInt32(geometry.view.width.rounded()), y: UInt32(geometry.view.height.rounded()))
        guard size != lastRequestedSize else { return }
        lastRequestedSize = size
        onRequestSize?(size.x, size.y)
    }

    // MARK: Pointer (positions in view pixels)

    func pointerMoved(to point: CGPoint, at now: TimeInterval) {
        let p = geometry.desktopPoint(at: point)
        guard p != pointer else { return }
        pointer = p
        if cursorPlacement != nil { needsDraw = true }
        if let send = throttle.move(to: p, at: now) { onInput?(.pointerMove(x: send.x, y: send.y)) }
    }

    func pointerExited() {
        pointer = nil
        needsDraw = true
    }

    func button(_ button: MouseButton, down: Bool, at now: TimeInterval) {
        if let p = throttle.flush(at: now) { onInput?(.pointerMove(x: p.x, y: p.y)) }
        onInput?(.button(button: button, down: down))
    }

    func scroll(dx: CGFloat, dy: CGFloat, at now: TimeInterval) {
        if let p = throttle.flush(at: now) { onInput?(.pointerMove(x: p.x, y: p.y)) }
        onInput?(.scroll(dx: Float(dx), dy: Float(dy)))
    }

    // MARK: Local zoom and pan

    func pan(dx: CGFloat, dy: CGFloat) {
        geometry.panBy(dx: dx, dy: dy)
        needsDraw = true
    }

    func zoom(by factor: CGFloat, anchor: CGPoint) {
        geometry.zoomBy(factor, anchor: anchor)
        needsDraw = true
    }

    func resetZoom() {
        geometry.resetZoom()
        needsDraw = true
    }
}
```

- [ ] **Step 4: The SwiftUI wrapper.** Create `app/Halo/Graphics/GraphicalHostView.swift`:

```swift
import SwiftUI

/// Shows a tab's long-lived Metal view. The view belongs to the tab's
/// `GraphicalController`, so it keeps its last frame when this wrapper is rebuilt.
#if os(macOS)
struct GraphicalHostView: NSViewRepresentable {
    let controller: GraphicalController
    let focused: Bool

    func makeNSView(context: Context) -> MetalSessionView {
        controller.view
    }

    func updateNSView(_ view: MetalSessionView, context: Context) {
        guard focused else { return }
        DispatchQueue.main.async {
            if let window = view.window, window.firstResponder !== view { window.makeFirstResponder(view) }
        }
    }
}
#else
struct GraphicalHostView: UIViewRepresentable {
    let controller: GraphicalController
    let focused: Bool

    func makeUIView(context: Context) -> MetalSessionView {
        controller.view
    }

    func updateUIView(_ view: MetalSessionView, context: Context) {}
}
#endif
```

- [ ] **Step 5: Gate and commit.**

Run: the app gate.
Expected: both builds clean; macOS unit tests **79**, 1 skipped.

```bash
git add app
git commit -m "feat(app): GraphicalController and MetalSessionView: display link, Mac pointer, pinch and pan, live resize"
```

---

### Task 6: VNC and Screen Sharing tabs

**Files:**
- Create: `app/Halo/Sessions/TabSession.swift`
- Replace: `app/Halo/Sessions/SessionTab.swift`
- Modify: `app/Halo/Sessions/SessionStore.swift`, `TabPhase.swift`, `SessionPromptSheet.swift`, `SessionContentView.swift`, `SessionTabBar.swift`, `CompactSessionsView.swift`, `ConnectActions.swift`; `app/Halo/HaloApp.swift`; `app/Halo/Core/CoreStore.swift`; `app/Halo/Graphics/GraphicalController.swift`
- Test: `app/HaloTests/SessionStoreTests.swift`, `app/HaloTests/TestSupport.swift`

**Interfaces:**
- **Consumes:** `HaloCore.openGraphical(endpointId:)`, `GraphicalSession` (D1); Tasks 3–5.
- **Produces:**
  - `enum TabSession { case ssh(SshSession), graphical(GraphicalSession) }` with `nextEvent`, `answerTrust`, `answerCredential`, `reconnect`, `close`.
  - `SessionTab`: `endpointProtocol`, `terminal: TerminalController?`, `graphics: GraphicalController?`, `session: TabSession?`, `displayMode` (pushes to the controller), `isScreenSharing`, `tooltip`, `attach(_: TabSession)`, `detach()`, `shutDown()`, and a second initializer `init(hostId:endpointId:hostName:graphical:settings:)`.
  - `TabPrompt.insecure(promptId:host:port:kind:)`; `InsecureKind.explanation(screenSharing:)` and `confirmTitle`.
  - `SessionStore.canConnect` true for everything but Remote Desktop; `isGraphical(_:)`; `startMemoryWarnings()`; `didReceiveMemoryWarning()`; `graphicalTabWarning = 6`.
  - `TestServer.vncIsRunning` (port 5900).

- [ ] **Step 1: The tab's session.** Create `app/Halo/Sessions/TabSession.swift`:

```swift
import Foundation

/// A tab's live Rust session: SSH for a terminal tab, VNC or Screen Sharing
/// for a graphical one. Both share the event stream and prompt answers.
enum TabSession {
    case ssh(SshSession)
    case graphical(GraphicalSession)

    func nextEvent() async -> SessionEvent {
        switch self {
        case .ssh(let s): await s.nextEvent()
        case .graphical(let s): await s.nextEvent()
        }
    }

    /// Answers a host-key prompt (SSH) or an insecure-connection prompt (graphical).
    func answerTrust(promptId: UInt64, trust: Bool) {
        switch self {
        case .ssh(let s): s.answerTrust(promptId: promptId, trust: trust)
        case .graphical(let s): s.answerTrust(promptId: promptId, trust: trust)
        }
    }

    func answerCredential(promptId: UInt64, answer: CredentialAnswer?) {
        switch self {
        case .ssh(let s): s.answerCredential(promptId: promptId, answer: answer)
        case .graphical(let s): s.answerCredential(promptId: promptId, answer: answer)
        }
    }

    func reconnect() {
        switch self {
        case .ssh(let s): s.reconnect()
        case .graphical(let s): s.reconnect()
        }
    }

    func close() {
        switch self {
        case .ssh(let s): s.close()
        case .graphical(let s): s.close()
        }
    }
}
```

- [ ] **Step 2: The tab.** Replace `app/Halo/Sessions/SessionTab.swift` with:

```swift
import Foundation
import Observation

/// One tab: a connection, its terminal or remote desktop view, and (while
/// connected) its Rust session. The view outlives sessions, so Reconnect keeps
/// the scrollback or the last frame.
@MainActor
@Observable
final class SessionTab: Identifiable {
    let id = UUID()
    let hostId: String
    let endpointId: String
    let endpointProtocol: ProtocolTag
    var hostName: String
    var protocolTitle: String
    var phase: TabPhase = .notConnected
    /// The question the session is waiting on, shown as a sheet over the tab.
    var prompt: TabPrompt?
    /// A bell rang while the tab was in the background.
    var bell = false
    /// The remote window title (OSC 0/2), for tooltips.
    var remoteTitle: String?
    /// Something went wrong that doesn't end the session (a save failed); shown as a banner.
    var notice: String?
    /// Graphical tabs: how the desktop fits the view (the toolbar changes it).
    var displayMode: DisplayMode = .smartSizing {
        didSet { graphics?.mode = displayMode }
    }

    /// SSH tabs.
    @ObservationIgnored let terminal: TerminalController?
    /// VNC and Screen Sharing tabs.
    @ObservationIgnored let graphics: GraphicalController?
    @ObservationIgnored private(set) var session: TabSession?
    @ObservationIgnored private var pump: Task<Void, Never>?
    /// The store decides whether a bell marks the tab (only when it isn't selected).
    @ObservationIgnored var onBell: (() -> Void)?

    var title: String { "\(hostName) · \(protocolTitle)" }

    /// Screen Sharing tabs say they aren't encrypted (in the tooltip and the iPhone menu).
    var isScreenSharing: Bool { endpointProtocol == .screenSharing }

    /// Mac and iPad tab tooltip: the remote title, and Screen Sharing's badge.
    var tooltip: String {
        let base = remoteTitle ?? title
        return isScreenSharing ? "\(base) — Not encrypted" : base
    }

    /// A terminal tab (SSH).
    init(hostId: String, endpointId: String, hostName: String, protocolTitle: String,
         appearance: TerminalAppearance) {
        self.hostId = hostId
        self.endpointId = endpointId
        endpointProtocol = .ssh
        self.hostName = hostName
        self.protocolTitle = protocolTitle
        let terminal = TerminalController(appearance: appearance)
        self.terminal = terminal
        graphics = nil
        terminal.onInput = { [weak self] bytes in self?.ssh?.send(bytes: Data(bytes)) }
        terminal.onResize = { [weak self] cols, rows in
            self?.ssh?.resize(cols: UInt16(clamping: cols), rows: UInt16(clamping: rows))
        }
        terminal.onTitle = { [weak self] title in self?.remoteTitle = title }
        terminal.onBell = { [weak self] in self?.onBell?() }
    }

    /// A remote desktop tab (VNC or Screen Sharing).
    init(hostId: String, endpointId: String, hostName: String, graphical tag: ProtocolTag,
         settings: GraphicalSettings) {
        self.hostId = hostId
        self.endpointId = endpointId
        endpointProtocol = tag
        self.hostName = hostName
        protocolTitle = tag.title
        displayMode = settings.scaling
        terminal = nil
        let graphics = GraphicalController(settings: settings)
        self.graphics = graphics
        graphics.onInput = { [weak self] event in self?.graphical?.input(event: event) }
        graphics.onRequestSize = { [weak self] w, h in self?.graphical?.requestSize(width: w, height: h) }
    }

    private var ssh: SshSession? {
        if case .ssh(let s)? = session { s } else { nil }
    }

    private var graphical: GraphicalSession? {
        if case .graphical(let s)? = session { s } else { nil }
    }

    /// Starts relaying a new session's events. Any previous session is closed.
    func attach(_ session: TabSession) {
        detach()
        self.session = session
        if case .graphical(let s) = session, let graphics,
           let framebuffer = HaloFramebuffer(handle: s.framebufferHandle()) {
            graphics.attach(framebuffer)
        }
        phase = .connecting
        prompt = nil
        pump = Task { [weak self] in
            while !Task.isCancelled {
                let event = await session.nextEvent()
                guard let self, !Task.isCancelled else { return }
                self.apply(event)
                if case .closed = event { return }
            }
        }
    }

    /// Closes the session (if any) and stops relaying its events. A graphical
    /// tab first finishes its uploads and releases the framebuffer.
    func detach() {
        pump?.cancel()
        pump = nil
        graphics?.detach()
        session?.close()
        session = nil
    }

    /// The tab is going away: also stops its display link.
    func shutDown() {
        graphics?.stop()
        detach()
    }

    func apply(_ event: SessionEvent) {
        switch event {
        case .state(let state):
            phase = TabPhase(state)
        case .output(let bytes):
            terminal?.feed(bytes)
        case .reconnected(let atMs):
            let time = Date(timeIntervalSince1970: TimeInterval(atMs) / 1000)
            terminal?.feedMarker("reconnected \(time.formatted(date: .omitted, time: .shortened))")
        case .trustPrompt(let id, let host, let port, let keyType, let fingerprint, let kind):
            prompt = .trust(promptId: id, host: host, port: port, keyType: keyType, fingerprint: fingerprint, kind: kind)
        case .credentialPrompt(let id, let kind, let reason, let canSave, let savingReplaces, let message):
            prompt = .credential(promptId: id, kind: kind, reason: reason, canSave: canSave,
                                 savingReplaces: savingReplaces, message: message)
        case .kbdInteractivePrompt(let id, let name, let instructions, let prompts):
            prompt = .kbd(promptId: id, name: name, instructions: instructions, prompts: prompts)
        case .notice(let message):
            notice = message
        case .insecurePrompt(let id, let host, let port, let kind):
            prompt = .insecure(promptId: id, host: host, port: port, kind: kind)
        case .desktopResized(let width, let height):
            graphics?.desktopResized(width: width, height: height)
        case .cursor(let width, let height, let hotspotX, let hotspotY, let rgba):
            // An empty shape hides the cursor.
            graphics?.setCursor(RemoteCursor(width: width, height: height, hotspotX: hotspotX,
                                             hotspotY: hotspotY, rgba: rgba))
        case .clipboard:
            break // Clipboard sync comes with Plan D3.
        case .bell:
            onBell?()
        case .closed(let reason):
            prompt = nil
            session = nil
            graphics?.detach()
            // Closing from a prompt (Cancel) leaves a tab the user can connect again.
            phase = reason == .userClosed ? .notConnected : .closed(reason)
        }
    }

    /// Answers a host-key or insecure-connection prompt.
    func answerTrust(_ trust: Bool) {
        let id: UInt64
        switch prompt {
        case .trust(let promptId, _, _, _, _, _)?, .insecure(let promptId, _, _, _)?: id = promptId
        default: return
        }
        prompt = nil
        session?.answerTrust(promptId: id, trust: trust)
    }

    /// `nil` cancels, which ends the connection attempt.
    func answerCredential(_ answer: CredentialAnswer?) {
        guard case .credential(let id, _, _, _, _, _)? = prompt else { return }
        prompt = nil
        session?.answerCredential(promptId: id, answer: answer)
    }

    func answerKbd(_ answers: [String]?) {
        guard case .kbd(let id, _, _, _)? = prompt else { return }
        prompt = nil
        ssh?.answerKbdInteractive(promptId: id, answers: answers)
    }

    /// Skips the wait before the next automatic reconnect attempt.
    func retryNow() {
        session?.reconnect()
    }
}
```

- [ ] **Step 3: The store, the prompt and the views.** Apply:

```diff
diff --git a/app/Halo/Core/CoreStore.swift b/app/Halo/Core/CoreStore.swift
index bbd080e..eaf3c7a 100644
--- a/app/Halo/Core/CoreStore.swift
+++ b/app/Halo/Core/CoreStore.swift
@@ -75,6 +75,7 @@ final class CoreStore {
             let core = try HaloCore.open(dataDir: config.dataDir.path(percentEncoded: false))
             let store = CoreStore(core: core, keyStore: config.keyStore, dataDir: config.dataDir)
             store.sessions?.startNetworkMonitor()
+            store.sessions?.startMemoryWarnings()
             return store
         } catch {
             return CoreStore(failure: presentableMessage(error))
diff --git a/app/Halo/Graphics/GraphicalController.swift b/app/Halo/Graphics/GraphicalController.swift
index f0cdef7..9895753 100644
--- a/app/Halo/Graphics/GraphicalController.swift
+++ b/app/Halo/Graphics/GraphicalController.swift
@@ -9,7 +9,8 @@ import MetalKit
 @MainActor
 final class GraphicalController {
     let view: MetalSessionView
-    private let renderer: FrameRenderer?
+    /// `nil` without Metal. Internal for the pixel tests.
+    let renderer: FrameRenderer?
     private var source: FramebufferSource?
 
     private(set) var geometry = DisplayGeometry(desktop: CGSize(width: 1, height: 1), view: .zero)
diff --git a/app/Halo/HaloApp.swift b/app/Halo/HaloApp.swift
index 2194809..43ec13c 100644
--- a/app/Halo/HaloApp.swift
+++ b/app/Halo/HaloApp.swift
@@ -91,13 +91,13 @@ struct SessionCommands: Commands {
                     .disabled(!hasTabs)
             }
             Divider()
-            Button("Bigger") { sessions?.selected?.terminal.adjustFont(by: 1) }
+            Button("Bigger") { sessions?.selected?.terminal?.adjustFont(by: 1) }
                 .keyboardShortcut("+", modifiers: .command)
                 .disabled(!canSize)
-            Button("Smaller") { sessions?.selected?.terminal.adjustFont(by: -1) }
+            Button("Smaller") { sessions?.selected?.terminal?.adjustFont(by: -1) }
                 .keyboardShortcut("-", modifiers: .command)
                 .disabled(!canSize)
-            Button("Actual Size") { sessions?.selected?.terminal.resetFont() }
+            Button("Actual Size") { sessions?.selected?.terminal?.resetFont() }
                 .keyboardShortcut("0", modifiers: .command)
                 .disabled(!canSize)
         }
@@ -107,7 +107,8 @@ struct SessionCommands: Commands {
         unlocked && sessions?.selected != nil && store.library?.sheet == nil
     }
 
-    private var canSize: Bool { unlocked && sessions?.selected != nil }
+    /// Font sizes are for terminal tabs.
+    private var canSize: Bool { unlocked && sessions?.selected?.terminal != nil }
 
     private var hasTabs: Bool { unlocked && !(sessions?.tabs.isEmpty ?? true) }
 
diff --git a/app/Halo/Sessions/CompactSessionsView.swift b/app/Halo/Sessions/CompactSessionsView.swift
index 8ee377a..167cc37 100644
--- a/app/Halo/Sessions/CompactSessionsView.swift
+++ b/app/Halo/Sessions/CompactSessionsView.swift
@@ -105,7 +105,13 @@ private struct TabChip: View {
         .padding(.vertical, 6)
         .background(selected ? Color.accentColor.opacity(0.2) : Color.secondary.opacity(0.12), in: Capsule())
         .onTapGesture { sessions.select(tab) }
-        .contextMenu { TabActions(tab: tab) }
+        .contextMenu {
+            if tab.isScreenSharing {
+                Section("Not encrypted") { TabActions(tab: tab) }
+            } else {
+                TabActions(tab: tab)
+            }
+        }
         .accessibilityElement(children: .combine)
         .accessibilityAddTraits(.isButton)
         .accessibilityIdentifier("tab-\(tab.hostName)")
diff --git a/app/Halo/Sessions/ConnectActions.swift b/app/Halo/Sessions/ConnectActions.swift
index a040be2..151e346 100644
--- a/app/Halo/Sessions/ConnectActions.swift
+++ b/app/Halo/Sessions/ConnectActions.swift
@@ -30,8 +30,8 @@ extension SessionStore {
     }
 }
 
-/// iPhone tree row for a computer: a tap connects its default connection (only SSH
-/// so far; other computers open their settings), swiping offers Edit.
+/// iPhone tree row for a computer: a tap connects its default connection (Remote
+/// Desktop ones open their settings for now), swiping offers Edit.
 struct CompactHostRow: View {
     @Environment(LibraryStore.self) private var library
     @Environment(SessionStore.self) private var sessions
diff --git a/app/Halo/Sessions/SessionContentView.swift b/app/Halo/Sessions/SessionContentView.swift
index 045b3af..0459295 100644
--- a/app/Halo/Sessions/SessionContentView.swift
+++ b/app/Halo/Sessions/SessionContentView.swift
@@ -1,6 +1,6 @@
 import SwiftUI
 
-/// One tab's terminal, its status overlay and its prompt sheets.
+/// One tab's terminal or remote desktop, its status overlay and its prompt sheets.
 struct SessionContentView: View {
     @Environment(SessionStore.self) private var sessions
     @Environment(LibraryStore.self) private var library
@@ -10,7 +10,15 @@ struct SessionContentView: View {
     var body: some View {
         @Bindable var tab = tab
         ZStack {
-            TerminalHostView(terminal: tab.terminal, focused: tab.phase == .connected && tab.prompt == nil)
+            if let terminal = tab.terminal {
+                TerminalHostView(terminal: terminal, focused: tab.phase == .connected && tab.prompt == nil)
+            } else if let graphics = tab.graphics {
+                GraphicalHostView(controller: graphics, focused: tab.phase == .connected && tab.prompt == nil)
+                if !graphics.canDraw {
+                    Text("This device can't draw remote screens (no Metal).")
+                        .foregroundStyle(.secondary)
+                }
+            }
             if tab.phase != .connected {
                 SessionStatusOverlay(tab: tab)
             }
@@ -26,15 +34,15 @@ struct SessionContentView: View {
             }
         }
         .background(Color(white: colorScheme == .dark ? 0.12 : 1))
-        .onAppear { tab.terminal.setDarkMode(colorScheme == .dark) }
-        .onChange(of: colorScheme) { _, scheme in tab.terminal.setDarkMode(scheme == .dark) }
+        .onAppear { tab.terminal?.setDarkMode(colorScheme == .dark) }
+        .onChange(of: colorScheme) { _, scheme in tab.terminal?.setDarkMode(scheme == .dark) }
         .sheet(item: Binding(get: { tab.prompt }, set: { _ in })) { prompt in
             SessionPromptSheet(tab: tab, prompt: prompt)
         }
     }
 }
 
-/// Connecting, reconnecting, closed and not-connected states, over the scrollback.
+/// Connecting, reconnecting, closed and not-connected states, over the scrollback or last frame.
 struct SessionStatusOverlay: View {
     @Environment(SessionStore.self) private var sessions
     @Environment(LibraryStore.self) private var library
diff --git a/app/Halo/Sessions/SessionPromptSheet.swift b/app/Halo/Sessions/SessionPromptSheet.swift
index 0126f5b..4d2a293 100644
--- a/app/Halo/Sessions/SessionPromptSheet.swift
+++ b/app/Halo/Sessions/SessionPromptSheet.swift
@@ -17,6 +17,8 @@ struct SessionPromptSheet: View {
                                          savingReplaces: savingReplaces, message: message)
                 case .kbd(_, let name, let instructions, let prompts):
                     KbdPromptView(tab: tab, name: name, instructions: instructions, prompts: prompts)
+                case .insecure(_, let host, let port, let kind):
+                    InsecurePromptView(tab: tab, host: host, port: port, kind: kind)
                 }
             }
             .formStyle(.grouped)
@@ -91,6 +93,37 @@ struct TrustPromptView: View {
     }
 }
 
+/// "This connection isn't encrypted" (asked once per server) and "doesn't ask
+/// for a password" (asked once per VNC server). Continue is remembered.
+struct InsecurePromptView: View {
+    let tab: SessionTab
+    let host: String
+    let port: UInt16
+    let kind: InsecureKind
+
+    var body: some View {
+        Form {
+            Section {
+                Label(kind.explanation(screenSharing: tab.isScreenSharing),
+                      systemImage: kind == .unencrypted ? "lock.open" : "key.slash")
+                    .accessibilityIdentifier("insecureExplanation")
+                LabeledContent("Server", value: "\(host):\(port)")
+            }
+        }
+        .navigationTitle(kind == .unencrypted ? "Not Encrypted" : "No Password")
+        .toolbar {
+            ToolbarItem(placement: .cancellationAction) {
+                Button("Cancel") { tab.answerTrust(false) }
+                    .accessibilityIdentifier("insecureCancel")
+            }
+            ToolbarItem(placement: .confirmationAction) {
+                Button(kind.confirmTitle) { tab.answerTrust(true) }
+                    .accessibilityIdentifier("insecureContinue")
+            }
+        }
+    }
+}
+
 struct CredentialPromptView: View {
     let tab: SessionTab
     let kind: CredentialPromptKind
diff --git a/app/Halo/Sessions/SessionStore.swift b/app/Halo/Sessions/SessionStore.swift
index d0fab02..6f6695a 100644
--- a/app/Halo/Sessions/SessionStore.swift
+++ b/app/Halo/Sessions/SessionStore.swift
@@ -37,11 +37,14 @@ final class SessionStore {
     @ObservationIgnored private var restored = false
     @ObservationIgnored private var monitor: NWPathMonitor?
     @ObservationIgnored private var networkAvailable: Bool?
+    @ObservationIgnored private var memoryWarnings: NSObjectProtocol?
     #if os(iOS)
     @ObservationIgnored private var backgroundTask: UIBackgroundTaskIdentifier = .invalid
     #endif
 
     static let confirmCloseKey = "confirmCloseConnectedTab"
+    /// iOS: more graphical tabs than this get a memory warning (spec §7).
+    static let graphicalTabWarning = 6
 
     /// `dataDir` nil keeps tabs in memory only (tests).
     init(core: HaloCore, dataDir: URL?, defaults: UserDefaults = .standard) {
@@ -67,8 +70,10 @@ final class SessionStore {
         row.endpoints.first(where: \.isDefault) ?? row.endpoints.first
     }
 
-    /// Only SSH can connect in this version.
-    static func canConnect(_ endpoint: EndpointRow) -> Bool { endpoint.protocol == .ssh }
+    /// SSH, VNC and Screen Sharing connect; Remote Desktop comes later.
+    static func canConnect(_ endpoint: EndpointRow) -> Bool { endpoint.protocol != .rdp }
+
+    static func isGraphical(_ tag: ProtocolTag) -> Bool { tag == .vnc || tag == .screenSharing }
 
     /// Opens a connection: focuses its existing tab unless `newTab`, else adds one and connects.
     func open(host: NodeRow, endpoint: EndpointRow, library: LibraryStore, newTab: Bool = false) {
@@ -82,18 +87,28 @@ final class SessionStore {
         tabs.append(tab)
         select(tab)
         connect(tab, library: library)
+        #if os(iOS)
+        if tab.graphics != nil, tabs.filter({ $0.graphics != nil }).count > Self.graphicalTabWarning {
+            tab.notice = "More than \(Self.graphicalTabWarning) screens are open. "
+                + "If memory runs short, background screens are redrawn when you return to them."
+        }
+        #endif
     }
 
-    /// Starts a new session for the tab (Connect, Reconnect). Its scrollback stays.
+    /// Starts a new session for the tab (Connect, Reconnect). Its scrollback or last frame stays.
     func connect(_ tab: SessionTab, library: LibraryStore) {
         if let row = library.row(tab.hostId) { tab.hostName = row.name }
-        tab.terminal.update(appearance: TerminalAppearance(
-            model: library.inspector(.endpoint(host: tab.hostId, endpoint: tab.endpointId))))
+        let model = library.inspector(.endpoint(host: tab.hostId, endpoint: tab.endpointId))
         do {
-            let session = try core.openSsh(endpointId: tab.endpointId,
-                                           cols: UInt16(clamping: tab.terminal.cols),
-                                           rows: UInt16(clamping: tab.terminal.rows))
-            tab.attach(session)
+            if let graphics = tab.graphics {
+                graphics.update(settings: GraphicalSettings(model: model))
+                tab.attach(.graphical(try core.openGraphical(endpointId: tab.endpointId)))
+            } else if let terminal = tab.terminal {
+                terminal.update(appearance: TerminalAppearance(model: model))
+                tab.attach(.ssh(try core.openSsh(endpointId: tab.endpointId,
+                                                 cols: UInt16(clamping: terminal.cols),
+                                                 rows: UInt16(clamping: terminal.rows))))
+            }
         } catch {
             tab.detach()
             tab.phase = .unavailable(presentableMessage(error))
@@ -108,8 +123,11 @@ final class SessionStore {
 
     private func makeTab(hostId: String, endpoint: EndpointRow, hostName: String, library: LibraryStore?) -> SessionTab {
         let model = library?.inspector(.endpoint(host: hostId, endpoint: endpoint.id))
-        let tab = SessionTab(hostId: hostId, endpointId: endpoint.id, hostName: hostName,
-                             protocolTitle: endpoint.protocol.title, appearance: TerminalAppearance(model: model))
+        let tab = Self.isGraphical(endpoint.protocol)
+            ? SessionTab(hostId: hostId, endpointId: endpoint.id, hostName: hostName, graphical: endpoint.protocol,
+                         settings: GraphicalSettings(model: model))
+            : SessionTab(hostId: hostId, endpointId: endpoint.id, hostName: hostName,
+                         protocolTitle: endpoint.protocol.title, appearance: TerminalAppearance(model: model))
         tab.onBell = { [weak self, weak tab] in
             guard let self, let tab, tab.id != self.selectedId else { return }
             tab.bell = true
@@ -130,7 +148,7 @@ final class SessionStore {
 
     func close(_ tab: SessionTab) {
         if pendingClose?.id == tab.id { pendingClose = nil }
-        tab.detach()
+        tab.shutDown()
         guard let index = tabs.firstIndex(where: { $0.id == tab.id }) else { return }
         tabs.remove(at: index)
         if selectedId == tab.id {
@@ -222,6 +240,25 @@ final class SessionStore {
         self.monitor = monitor
     }
 
+    /// iOS: on a low-memory warning, graphical tabs in the background free
+    /// their textures; Rust keeps the pixels, so they're redrawn when shown.
+    func startMemoryWarnings() {
+        #if os(iOS)
+        guard memoryWarnings == nil else { return }
+        memoryWarnings = NotificationCenter.default.addObserver(
+            forName: UIApplication.didReceiveMemoryWarningNotification, object: nil, queue: .main
+        ) { [weak self] _ in
+            MainActor.assumeIsolated { self?.didReceiveMemoryWarning() }
+        }
+        #endif
+    }
+
+    func didReceiveMemoryWarning() {
+        for tab in tabs where tab.id != selectedId {
+            tab.graphics?.dropTexture()
+        }
+    }
+
     func networkChanged(_ available: Bool) {
         guard available != networkAvailable else { return }
         networkAvailable = available
diff --git a/app/Halo/Sessions/SessionTabBar.swift b/app/Halo/Sessions/SessionTabBar.swift
index 0f64510..ed02e8e 100644
--- a/app/Halo/Sessions/SessionTabBar.swift
+++ b/app/Halo/Sessions/SessionTabBar.swift
@@ -88,7 +88,7 @@ private struct TabBarItem: View {
         .contentShape(Rectangle())
         .onTapGesture { sessions.select(tab) }
         .onHover { hovering = $0 }
-        .help(tab.remoteTitle ?? tab.title)
+        .help(tab.tooltip)
         .contextMenu { TabActions(tab: tab) }
         .draggable(tab.id.uuidString)
         .dropDestination(for: String.self) { items, _ in
@@ -140,11 +140,11 @@ struct SessionShortcuts: View {
                 Button("Tab \(n)") { sessions.selectNumber(n) }
                     .keyboardShortcut(KeyEquivalent(Character("\(n)")), modifiers: .command)
             }
-            Button("Bigger") { sessions.selected?.terminal.adjustFont(by: 1) }
+            Button("Bigger") { sessions.selected?.terminal?.adjustFont(by: 1) }
                 .keyboardShortcut("+", modifiers: .command)
-            Button("Smaller") { sessions.selected?.terminal.adjustFont(by: -1) }
+            Button("Smaller") { sessions.selected?.terminal?.adjustFont(by: -1) }
                 .keyboardShortcut("-", modifiers: .command)
-            Button("Actual Size") { sessions.selected?.terminal.resetFont() }
+            Button("Actual Size") { sessions.selected?.terminal?.resetFont() }
                 .keyboardShortcut("0", modifiers: .command)
         }
         .opacity(0)
diff --git a/app/Halo/Sessions/TabPhase.swift b/app/Halo/Sessions/TabPhase.swift
index 018fad0..0b45e90 100644
--- a/app/Halo/Sessions/TabPhase.swift
+++ b/app/Halo/Sessions/TabPhase.swift
@@ -62,10 +62,37 @@ enum TabPrompt: Equatable, Identifiable {
     case credential(promptId: UInt64, kind: CredentialPromptKind, reason: PromptReason, canSave: Bool,
                     savingReplaces: Bool, message: String?)
     case kbd(promptId: UInt64, name: String, instructions: String, prompts: [KbdQuestion])
+    /// VNC and Screen Sharing: go ahead unencrypted, or without a password?
+    case insecure(promptId: UInt64, host: String, port: UInt16, kind: InsecureKind)
 
     var id: UInt64 {
         switch self {
-        case .trust(let id, _, _, _, _, _), .credential(let id, _, _, _, _, _), .kbd(let id, _, _, _): id
+        case .trust(let id, _, _, _, _, _), .credential(let id, _, _, _, _, _), .kbd(let id, _, _, _),
+             .insecure(let id, _, _, _): id
+        }
+    }
+}
+
+extension InsecureKind {
+    /// What the insecure-connection prompt says (spec §6). Screen Sharing
+    /// protects the password; plain VNC doesn't.
+    func explanation(screenSharing: Bool) -> String {
+        switch self {
+        case .unencrypted:
+            screenSharing
+                ? "This connection isn't encrypted. Your password is protected, but the screen and keyboard "
+                    + "aren't. Use it on trusted networks or through a VPN."
+                : "This connection isn't encrypted. The screen, keyboard and password aren't protected. "
+                    + "Use it on trusted networks or through a VPN."
+        case .noPassword:
+            "This VNC server doesn't ask for a password."
+        }
+    }
+
+    var confirmTitle: String {
+        switch self {
+        case .unencrypted: "Continue"
+        case .noPassword: "Connect"
         }
     }
 }
```

- [ ] **Step 4: Tests.** Apply (a renamed Remote Desktop test, the graphical tab tests, and the end-to-end test against `test-vncd`):

```diff
diff --git a/app/HaloTests/SessionStoreTests.swift b/app/HaloTests/SessionStoreTests.swift
index 1f97206..2f84024 100644
--- a/app/HaloTests/SessionStoreTests.swift
+++ b/app/HaloTests/SessionStoreTests.swift
@@ -51,7 +51,7 @@ final class SessionStoreTests: XCTestCase {
     }
 
     private static func screen(of tab: SessionTab) -> String {
-        String(decoding: tab.terminal.view.getTerminal().getBufferAsData(), as: UTF8.self)
+        String(decoding: tab.terminal!.view.getTerminal().getBufferAsData(), as: UTF8.self)
     }
 
     // Port 9 (discard) is closed on test machines: connections are refused at once.
@@ -69,13 +69,77 @@ final class SessionStoreTests: XCTestCase {
         XCTAssertEqual(f.sessions.selectedId, f.sessions.tabs[1].id)
     }
 
-    func testOnlySSHConnects() async throws {
+    func testRemoteDesktopDoesntConnectYet() async throws {
         let f = try await fixture()
         let (host, endpoint) = try computer("rdp", port: 3389, protocol: .rdp, in: f)
         f.sessions.open(host: host, endpoint: endpoint, library: f.library)
         XCTAssertTrue(f.sessions.tabs.isEmpty)
     }
 
+    func testAVNCTabAsksAboutEncryptionFirst() async throws {
+        let f = try await fixture()
+        let (host, endpoint) = try computer("vnc", port: 9, protocol: .vnc, in: f)
+        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
+        let tab = try XCTUnwrap(f.sessions.selected)
+        XCTAssertEqual(tab.title, "vnc · VNC")
+        XCTAssertNotNil(tab.graphics)
+        XCTAssertNil(tab.terminal)
+        await waitUntil { tab.prompt != nil }
+        XCTAssertEqual(tab.prompt, .insecure(promptId: tab.prompt?.id ?? 0, host: "127.0.0.1", port: 9,
+                                             kind: .unencrypted))
+        tab.answerTrust(false)
+        await waitUntil { tab.phase == .closed(.trustRejected) }
+        XCTAssertEqual(tab.phase, .closed(.trustRejected), "declining closes, as for a host key")
+    }
+
+    func testGraphicalTabsComeBackAndKeepTheirKind() async throws {
+        let dir = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
+        do {
+            let f = try await fixture(dataDir: dir)
+            let (mac, sharing) = try computer("mac", port: 9, protocol: .screenSharing, in: f)
+            f.sessions.open(host: mac, endpoint: sharing, library: f.library)
+            let (db, ssh) = try computer("db", port: 9, in: f)
+            f.sessions.open(host: db, endpoint: ssh, library: f.library)
+        }
+        let f = try await fixture(dataDir: dir)
+        f.sessions.restoreIfNeeded(library: f.library)
+        XCTAssertEqual(f.sessions.tabs.map(\.title), ["mac · Screen Sharing", "db · SSH"])
+        let mac = f.sessions.tabs[0]
+        XCTAssertNotNil(mac.graphics)
+        XCTAssertTrue(mac.isScreenSharing)
+        XCTAssertTrue(mac.tooltip.hasSuffix("Not encrypted"))
+        XCTAssertNotNil(f.sessions.tabs[1].terminal)
+        f.sessions.close(mac)
+        XCTAssertEqual(f.sessions.tabs.map(\.hostName), ["db"])
+    }
+
+    func testGraphicalEventsReachTheView() throws {
+        let tab = SessionTab(hostId: "h", endpointId: "e", hostName: "mac", graphical: .screenSharing,
+                             settings: .standard)
+        let graphics = try XCTUnwrap(tab.graphics)
+        tab.apply(.desktopResized(width: 1440, height: 900))
+        XCTAssertEqual(graphics.geometry.desktop, CGSize(width: 1440, height: 900))
+        tab.apply(.cursor(width: 1, height: 1, hotspotX: 5, hotspotY: 5, rgba: Data(count: 4)))
+        XCTAssertEqual(graphics.cursor?.hotspotX, 0, "clamped")
+        tab.apply(.cursor(width: 0, height: 0, hotspotX: 0, hotspotY: 0, rgba: Data()))
+        XCTAssertTrue(graphics.cursorHidden)
+        tab.displayMode = .actualSize
+        XCTAssertEqual(graphics.mode, .actualSize)
+        tab.apply(.insecurePrompt(promptId: 7, host: "mac", port: 5900, kind: .noPassword))
+        XCTAssertEqual(tab.prompt?.id, 7)
+    }
+
+    func testInsecurePromptsSayWhatIsntProtected() {
+        XCTAssertTrue(InsecureKind.unencrypted.explanation(screenSharing: true)
+            .contains("Your password is protected, but the screen and keyboard aren't."))
+        XCTAssertTrue(InsecureKind.unencrypted.explanation(screenSharing: false)
+            .contains("The screen, keyboard and password aren't protected."))
+        XCTAssertEqual(InsecureKind.noPassword.explanation(screenSharing: false),
+                       "This VNC server doesn't ask for a password.")
+        XCTAssertEqual(InsecureKind.unencrypted.confirmTitle, "Continue")
+        XCTAssertEqual(InsecureKind.noPassword.confirmTitle, "Connect")
+    }
+
     func testARefusedConnectionShowsWhy() async throws {
         let f = try await fixture()
         let (host, endpoint) = try computer("closed", port: 9, in: f)
@@ -201,11 +265,68 @@ final class SessionStoreTests: XCTestCase {
         await waitUntil { tab.phase == .connected }
         XCTAssertEqual(tab.phase, .connected)
         // test-sshd echoes its input, so typed text must come back onto the screen.
-        tab.terminal.type(Array("echo hello\r".utf8))
+        tab.terminal?.type(Array("echo hello\r".utf8))
         await waitUntil { Self.screen(of: tab).contains("hello") }
         XCTAssertTrue(Self.screen(of: tab).contains("hello"))
         await waitUntil { f.library.credentials.contains { $0.name == "halo@127.0.0.1" } }
         XCTAssertTrue(f.library.credentials.contains { $0.name == "halo@127.0.0.1" })
         f.sessions.close(tab)
     }
+
+    /// Ticks the tab's controller until the renderer draws the test pattern at
+    /// the current desktop size, 1:1.
+    private func drawsThePattern(_ graphics: GraphicalController) async -> Bool {
+        for _ in 0..<200 {
+            graphics.tick(now: ProcessInfo.processInfo.systemUptime)
+            graphics.renderer?.waitForUploads()
+            let desktop = graphics.geometry.desktop
+            let (w, h) = (Int(desktop.width), Int(desktop.height))
+            if w > 1, let renderer = graphics.renderer, renderer.texture?.width == w,
+               renderer.texture?.height == h {
+                let out = renderer.render(DisplayGeometry(desktop: desktop, view: desktop, mode: .actualSize))
+                var want = [UInt8]()
+                want.reserveCapacity(w * h * 4)
+                for y in 0..<h {
+                    for x in 0..<w {
+                        var px = TestFramebuffer.pattern(x: x, y: y)
+                        px[3] = 255
+                        want.append(contentsOf: px)
+                    }
+                }
+                if out == want { return true }
+            }
+            try? await Task.sleep(for: .milliseconds(50))
+        }
+        return false
+    }
+
+    /// End to end against `test-vncd` (locally run
+    /// `cargo run -p halo-vnc-testserver --bin test-vncd`; CI starts it from Plan D3).
+    /// Skipped when it isn't running.
+    func testScreenSharingSignInDrawsTheTestPatternThroughAResize() async throws {
+        try XCTSkipUnless(TestServer.vncIsRunning, "test-vncd isn't listening on 127.0.0.1:5900")
+        let f = try await fixture()
+        let (host, endpoint) = try computer("vncd", port: 5900, protocol: .screenSharing, in: f)
+        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
+        let tab = try XCTUnwrap(f.sessions.selected)
+        let graphics = try XCTUnwrap(tab.graphics)
+        try XCTSkipUnless(graphics.canDraw, "no Metal device")
+
+        await waitUntil { if case .insecure? = tab.prompt { true } else { false } }
+        tab.answerTrust(true)
+        await waitUntil { if case .credential? = tab.prompt { true } else { false } }
+        tab.answerCredential(CredentialAnswer(username: "halo", secret: "halo-test", save: false))
+        await waitUntil { tab.phase == .connected }
+        XCTAssertEqual(tab.phase, .connected)
+        let first = await drawsThePattern(graphics)
+        XCTAssertTrue(first, "the first frame matches the test pattern")
+
+        // The view changes size: after the delay the remote follows, with a new epoch.
+        graphics.viewResized(pixels: CGSize(width: 640, height: 480))
+        await waitUntil { graphics.geometry.desktop == CGSize(width: 640, height: 480) }
+        XCTAssertEqual(graphics.geometry.desktop, CGSize(width: 640, height: 480))
+        let resized = await drawsThePattern(graphics)
+        XCTAssertTrue(resized, "the resized frame matches too")
+        f.sessions.close(tab)
+    }
 }
diff --git a/app/HaloTests/TestSupport.swift b/app/HaloTests/TestSupport.swift
index 699ce69..f3944f8 100644
--- a/app/HaloTests/TestSupport.swift
+++ b/app/HaloTests/TestSupport.swift
@@ -18,9 +18,11 @@ enum TestVault {
     }
 }
 
-/// `test-sshd` (from `crates/ssh-testserver`) on 127.0.0.1:2222, which CI starts before the tests.
+/// `test-sshd` (from `crates/ssh-testserver`) on 127.0.0.1:2222, which CI starts before the tests,
+/// and `test-vncd` (from `crates/vnc-testserver`) on 127.0.0.1:5900.
 enum TestServer {
     static var isRunning: Bool { portOpen(2222) }
+    static var vncIsRunning: Bool { portOpen(5900) }
 
     static func portOpen(_ port: UInt16) -> Bool {
         let fd = socket(AF_INET, SOCK_STREAM, 0)
```

- [ ] **Step 5: Gate.**

Run: the app gate.
Expected: both builds clean; macOS unit tests **84**, 2 skipped (`testSignInSavesTheCredentialAndConnects` without `test-sshd`, `testScreenSharingSignInDrawsTheTestPatternThroughAResize` without `test-vncd`).

- [ ] **Step 6: The end-to-end test against `test-vncd`.** Check that nothing else (such as macOS Screen Sharing) is listening on port 5900 (`nc -z 127.0.0.1 5900` should fail), then start the server in another terminal:

```bash
cargo run --locked -p halo-vnc-testserver --bin test-vncd
```

Run the macOS unit tests again.
Expected: 84 tests, 1 skipped; `testScreenSharingSignInDrawsTheTestPatternThroughAResize` passes. Stop `test-vncd` afterwards.

- [ ] **Step 7: Commit.**

```bash
git add app
git commit -m "feat(app): VNC and Screen Sharing tabs: open, restore, close, insecure prompt, Not encrypted badge"
```

---

### Task 7: The session toolbar shell and full screen

**Files:**
- Create: `app/Halo/Graphics/SessionToolbar.swift`
- Modify: `app/Halo/Sessions/SessionStore.swift`, `SessionTab.swift`, `SessionTabBar.swift`, `CompactSessionsView.swift`; `app/Halo/Main/MainView.swift`
- Test: `app/HaloTests/SessionStoreTests.swift`

**Interfaces:**
- **Consumes:** Task 6.
- **Produces:** `SessionToolbarItems(tab:)`, `DisplayModeMenu`, `FullScreenButton`, `FloatingSessionToolbar(tab:)`; `SessionStore.fullScreen` and `saveDisplayModeAsDefault(_:library:)`; `SessionTab.viewOnly`. Accessibility identifiers `displayMode`, `saveDisplayDefault`, `fullScreen`, `viewOnly`, `sessionToolbar` (D3's UI tests use them).

- [ ] **Step 1: Write the tests.** Apply to `app/HaloTests/SessionStoreTests.swift`:

```diff
diff --git a/app/HaloTests/SessionStoreTests.swift b/app/HaloTests/SessionStoreTests.swift
index 2f84024..e3fe7ae 100644
--- a/app/HaloTests/SessionStoreTests.swift
+++ b/app/HaloTests/SessionStoreTests.swift
@@ -129,6 +129,33 @@ final class SessionStoreTests: XCTestCase {
         XCTAssertEqual(tab.prompt?.id, 7)
     }
 
+    func testTheDisplayModeCanBecomeTheConnectionsDefault() async throws {
+        let f = try await fixture()
+        let (host, endpoint) = try computer("vnc", port: 9, protocol: .vnc, in: f)
+        let target = Target.endpoint(host: host.id, endpoint: endpoint.id)
+        f.library.setField(target, key: "vnc.view_only", input: .set(value: .bool(value: true)))
+        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
+        let tab = try XCTUnwrap(f.sessions.selected)
+        XCTAssertTrue(tab.viewOnly, "the toolbar shows the lock")
+        XCTAssertEqual(tab.displayMode, .smartSizing)
+        tab.displayMode = .actualSize
+        XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target)).scaling, .smartSizing,
+                       "changing the mode alone doesn't save it")
+        f.sessions.saveDisplayModeAsDefault(tab, library: f.library)
+        XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target)).scaling, .actualSize)
+    }
+
+    func testFullScreenEndsWhenATerminalTabIsShown() async throws {
+        let f = try await fixture()
+        let (mac, sharing) = try computer("mac", port: 9, protocol: .screenSharing, in: f)
+        let (db, ssh) = try computer("db", port: 9, in: f)
+        f.sessions.open(host: db, endpoint: ssh, library: f.library)
+        f.sessions.open(host: mac, endpoint: sharing, library: f.library)
+        f.sessions.fullScreen = true
+        f.sessions.selectNumber(1)
+        XCTAssertFalse(f.sessions.fullScreen)
+    }
+
     func testInsecurePromptsSayWhatIsntProtected() {
         XCTAssertTrue(InsecureKind.unencrypted.explanation(screenSharing: true)
             .contains("Your password is protected, but the screen and keyboard aren't."))
```

- [ ] **Step 2: The toolbar.** Create `app/Halo/Graphics/SessionToolbar.swift`:

```swift
import SwiftUI
#if os(macOS)
import AppKit
#endif

/// The graphical session's controls: display mode (with Save as Connection
/// Default), full screen and the view-only lock. Send keys, Paste to remote,
/// and the keyboard and trackpad buttons join them in Plan D3.
struct SessionToolbarItems: View {
    let tab: SessionTab

    var body: some View {
        DisplayModeMenu(tab: tab)
        FullScreenButton()
        if tab.viewOnly {
            Image(systemName: "lock.fill")
                .foregroundStyle(.secondary)
                .help("View only: Halo sends no input or clipboard")
                .accessibilityLabel("View only")
                .accessibilityIdentifier("viewOnly")
        }
    }
}

struct DisplayModeMenu: View {
    @Environment(SessionStore.self) private var sessions
    @Environment(LibraryStore.self) private var library
    @Bindable var tab: SessionTab

    var body: some View {
        Menu {
            Picker("Display", selection: $tab.displayMode) {
                ForEach(DisplayMode.allCases) { mode in
                    Text(mode.title).tag(mode)
                }
            }
            .pickerStyle(.inline)
            Divider()
            Button("Save as Connection Default") { sessions.saveDisplayModeAsDefault(tab, library: library) }
                .accessibilityIdentifier("saveDisplayDefault")
        } label: {
            Label("Display", systemImage: tab.displayMode == .smartSizing
                  ? "arrow.down.right.and.arrow.up.left" : "1.magnifyingglass")
        }
        .accessibilityIdentifier("displayMode")
    }
}

struct FullScreenButton: View {
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        Button {
            #if os(macOS)
            NSApp.keyWindow?.toggleFullScreen(nil)
            #else
            withAnimation { sessions.fullScreen.toggle() }
            #endif
        } label: {
            Label("Full Screen", systemImage: sessions.fullScreen
                  ? "arrow.down.right.and.arrow.up.left.rectangle" : "arrow.up.left.and.arrow.down.right.rectangle")
        }
        .accessibilityIdentifier("fullScreen")
    }
}

/// iPhone: the toolbar floats over the remote screen, and can be dragged
/// out of the way.
struct FloatingSessionToolbar: View {
    let tab: SessionTab
    @State private var offset: CGSize = .zero
    @GestureState private var drag: CGSize = .zero

    var body: some View {
        HStack(spacing: 16) {
            Image(systemName: "line.3.horizontal")
                .foregroundStyle(.secondary)
                .accessibilityHidden(true)
            SessionToolbarItems(tab: tab)
                .labelStyle(.iconOnly)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .background(.regularMaterial, in: Capsule())
        .offset(x: offset.width + drag.width, y: offset.height + drag.height)
        .gesture(
            DragGesture()
                .updating($drag) { value, state, _ in state = value.translation }
                .onEnded { value in
                    offset.width += value.translation.width
                    offset.height += value.translation.height
                }
        )
        .padding(.bottom, 12)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("sessionToolbar")
    }
}
```

- [ ] **Step 3: Wire it in.** Apply:

```diff
diff --git a/app/Halo/Main/MainView.swift b/app/Halo/Main/MainView.swift
index ece2692..89035c9 100644
--- a/app/Halo/Main/MainView.swift
+++ b/app/Halo/Main/MainView.swift
@@ -40,10 +40,11 @@ struct RegularMainView: View {
     @Environment(LibraryStore.self) private var library
     @Environment(SessionStore.self) private var sessions
     @State private var showInspector = true
+    @State private var columns = NavigationSplitViewVisibility.automatic
 
     var body: some View {
         @Bindable var library = library
-        NavigationSplitView {
+        NavigationSplitView(columnVisibility: $columns) {
             SidebarView()
                 .navigationSplitViewColumnWidth(min: 220, ideal: 260)
         } detail: {
@@ -73,6 +74,11 @@ struct RegularMainView: View {
             sessions.editRequest = nil
         }
         .onAppear { library.selectsNewItems = true }
+        // iPad full screen: only the remote screen.
+        .onChange(of: sessions.fullScreen) { _, full in
+            columns = full ? .detailOnly : .automatic
+            if full { showInspector = false }
+        }
     }
 }
 
diff --git a/app/Halo/Sessions/CompactSessionsView.swift b/app/Halo/Sessions/CompactSessionsView.swift
index 167cc37..ed9b63e 100644
--- a/app/Halo/Sessions/CompactSessionsView.swift
+++ b/app/Halo/Sessions/CompactSessionsView.swift
@@ -12,7 +12,7 @@ struct CompactSessionsView: View {
 
     var body: some View {
         VStack(spacing: 0) {
-            if !landscape || stripRevealed {
+            if (!landscape || stripRevealed) && !sessions.fullScreen {
                 TabStrip()
                     .transition(.move(edge: .top))
             }
@@ -22,7 +22,7 @@ struct CompactSessionsView: View {
                 } else {
                     Color.clear
                 }
-                if landscape && !stripRevealed {
+                if landscape && !stripRevealed && !sessions.fullScreen {
                     Button {
                         withAnimation { stripRevealed = true }
                     } label: {
@@ -36,6 +36,15 @@ struct CompactSessionsView: View {
                 }
             }
         }
+        .overlay(alignment: .bottom) {
+            if let tab = sessions.selected, tab.graphics != nil {
+                FloatingSessionToolbar(tab: tab)
+            }
+        }
+        #if os(iOS)
+        .statusBarHidden(sessions.fullScreen)
+        .persistentSystemOverlays(sessions.fullScreen ? .hidden : .automatic)
+        #endif
         .background { SessionShortcuts() }
         .closeTabConfirmation()
         .onChange(of: landscape) { _, _ in stripRevealed = false }
diff --git a/app/Halo/Sessions/SessionStore.swift b/app/Halo/Sessions/SessionStore.swift
index 6f6695a..a731255 100644
--- a/app/Halo/Sessions/SessionStore.swift
+++ b/app/Halo/Sessions/SessionStore.swift
@@ -21,9 +21,14 @@ final class SessionStore {
     var selectedId: SessionTab.ID? {
         didSet {
             selected?.bell = false
+            // Full screen is for remote screens.
+            if selected?.graphics == nil { fullScreen = false }
             save()
         }
     }
+    /// iPhone and iPad: the selected remote screen fills the window (tabs, the
+    /// sidebar and the status bar hide). The Mac uses window full screen.
+    var fullScreen = false
     /// iPhone: the sessions screen is in front of the tree.
     var showingSessions = false
     /// Set by Edit Connection; the main view shows that connection's settings.
@@ -101,7 +106,9 @@ final class SessionStore {
         let model = library.inspector(.endpoint(host: tab.hostId, endpoint: tab.endpointId))
         do {
             if let graphics = tab.graphics {
-                graphics.update(settings: GraphicalSettings(model: model))
+                let settings = GraphicalSettings(model: model)
+                graphics.update(settings: settings)
+                tab.viewOnly = settings.viewOnly
                 tab.attach(.graphical(try core.openGraphical(endpointId: tab.endpointId)))
             } else if let terminal = tab.terminal {
                 terminal.update(appearance: TerminalAppearance(model: model))
@@ -135,6 +142,14 @@ final class SessionStore {
         return tab
     }
 
+    /// The toolbar's Save as Connection Default: the tab's display mode
+    /// becomes the connection's own scaling setting.
+    func saveDisplayModeAsDefault(_ tab: SessionTab, library: LibraryStore) {
+        guard let key = GraphicalSettings.scalingKey(for: tab.endpointProtocol) else { return }
+        library.setField(.endpoint(host: tab.hostId, endpoint: tab.endpointId), key: key,
+                         input: .set(value: .choice(id: tab.displayMode.rawValue)))
+    }
+
     // MARK: Closing
 
     /// Closes a tab, first asking if it's connected and the setting says to.
diff --git a/app/Halo/Sessions/SessionTab.swift b/app/Halo/Sessions/SessionTab.swift
index 25c919f..5a6521e 100644
--- a/app/Halo/Sessions/SessionTab.swift
+++ b/app/Halo/Sessions/SessionTab.swift
@@ -26,6 +26,8 @@ final class SessionTab: Identifiable {
     var displayMode: DisplayMode = .smartSizing {
         didSet { graphics?.mode = displayMode }
     }
+    /// Graphical tabs: the VNC connection is view-only (the toolbar shows a lock).
+    var viewOnly = false
 
     /// SSH tabs.
     @ObservationIgnored let terminal: TerminalController?
@@ -75,6 +77,7 @@ final class SessionTab: Identifiable {
         self.hostName = hostName
         protocolTitle = tag.title
         displayMode = settings.scaling
+        viewOnly = settings.viewOnly
         terminal = nil
         let graphics = GraphicalController(settings: settings)
         self.graphics = graphics
diff --git a/app/Halo/Sessions/SessionTabBar.swift b/app/Halo/Sessions/SessionTabBar.swift
index ed02e8e..58a4965 100644
--- a/app/Halo/Sessions/SessionTabBar.swift
+++ b/app/Halo/Sessions/SessionTabBar.swift
@@ -110,8 +110,10 @@ struct SessionArea: View {
 
     var body: some View {
         VStack(spacing: 0) {
-            SessionTabBar()
-            Divider()
+            if !sessions.fullScreen {
+                SessionTabBar()
+                Divider()
+            }
             if let tab = sessions.selected {
                 SessionContentView(tab: tab).id(tab.id)
             } else {
@@ -119,6 +121,16 @@ struct SessionArea: View {
             }
         }
         .background { SessionShortcuts() }
+        .toolbar {
+            if let tab = sessions.selected, tab.graphics != nil {
+                ToolbarItemGroup {
+                    SessionToolbarItems(tab: tab)
+                }
+            }
+        }
+        #if os(iOS)
+        .statusBarHidden(sessions.fullScreen)
+        #endif
     }
 }
 
```

- [ ] **Step 4: Gate and commit.**

Run: the app gate.
Expected: both builds clean; macOS unit tests **86**, 2 skipped.

```bash
git add app
git commit -m "feat(app): session toolbar shell: display mode, Save as Connection Default, full screen, view-only lock"
```

---

### Task 8: The Swift API record, the spec, and a last full check

**Files:**
- Modify: `docs/superpowers/plans/2026-10-23-halo-ffi-vnc-swift-api.txt`, `docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md`

- [ ] **Step 1: Record the Swift API again.** `CloseReason` and `credentialPrompt` changed in Task 1. The record drops its line numbers (a D1 follow-up) and now covers both:

```bash
grep -E "^(public |open )?(func|class|struct|enum|protocol|extension|init)|^\s+(public )?(func|var|let|case|init)" app/Generated/halo_ffi.swift \
  | grep -iE "GraphicalSession|openGraphical|InputEvent|MouseButton|InsecureKind|insecurePrompt|desktopResized|cursor|clipboard|bell|passwordOnly|framebufferHandle|requestSize|sendClipboard|func input|authFailed|credentialPrompt" \
  | grep -v FfiConverter > docs/superpowers/plans/2026-10-23-halo-ffi-vnc-swift-api.txt
wc -l < docs/superpowers/plans/2026-10-23-halo-ffi-vnc-swift-api.txt
```

Expected: 38 lines, including `case authFailed(message: String?` and `func framebufferHandle()  -> UInt64`. If either is missing, fix the `grep`; don't hand-edit the result.

- [ ] **Step 2: The spec.** Add `## 14. Changes made while planning D2` at the end, listing this plan's "Deviations from the spec" bullets word for word:

```diff
diff --git a/docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md b/docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md
index 05295a5..2a2f25b 100644
--- a/docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md
+++ b/docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md
@@ -349,3 +349,23 @@ Each plan is written from code that has already been drafted and verified, then
 - **A clean server EOF counts as `Lost`.** RFB can't tell it apart from a dropped connection, so the session reconnects.
 - **Shift for software-keyboard text** (§8) isn't added yet; it comes in D3.
 - **Hardening limits.** The ARD key is at most 1024 bytes, and its Diffie-Hellman values are checked. The desktop is at most 16384 pixels per side. Cursors over 256 pixels per side are read and ignored. ZRLE inflation is bounded by the rectangle's worst case. Clipboard text from the server over 8 MiB is read and dropped. A type-2 (VNC) password comes only from the endpoint's own credential, never an inherited one. Passwords saved from a graphical session stay on the endpoint. Malformed data mid-session closes the session (`Internal`) instead of reconnecting.
+
+## 14. Changes made while planning D2
+
+- **`AuthFailed` carries the server's message, and so does the re-prompt.** `CloseReason::AuthFailed { message }` and a new `message` on `CredentialPrompt` keep the server's reason when it's one short, printable line (at most 120 characters). A VNC server closes the connection after a failed sign-in, so the reason usually shows on the re-prompt ("The server said …"). A reconnect that fails closes with "Sign-in to db01 failed: …".
+- **Approvals and typed passwords belong to one server.** The VNC driver keys them by host and port, so editing a connection's address never carries them to another server. A saved password is read afresh for every attempt; only a typed one is kept for reconnects.
+- **View-only never resizes the remote:** `request_size` is dropped like input.
+- **`InsecureAck` stays keyed by host, port and kind.** The protocol isn't part of the key: Screen Sharing and VNC on one host and port are the same server.
+- **A pixel thread per connection.** ZRLE inflation, framebuffer writes and the resize allocation run on a dedicated thread (`halo-vnc-pixels`), fed through a queue four items deep, instead of on the shared session runtime. The reader checks each rectangle against the size the queued work will leave, and the next update request (and the `Resized` event) waits until the update is drawn. `Authed::start` no longer resizes the framebuffer before it returns.
+- **Mac pointer input comes with D2:** moves (at most 120 a second), buttons and scrolling, because the cursor overlay follows the local pointer. Keyboard capture, iOS touch and clipboard stay in D3.
+- **Actual size on the Mac pans with ⌥-scroll** (plain scrolling goes to the remote), with no scroll bars. On iOS, two fingers pan and a pinch zooms in both modes; D3 makes a two-finger drag scroll the remote in trackpad mode.
+- **The cursor overlay on the Mac** draws the server's shape and hides the system cursor; until the server sends a shape, the system arrow shows. iOS draws a built-in arrow, used from D3's trackpad mode. Hotspots are clamped inside the shape.
+- **The Simulator copies frames.** Its Metal can't wrap memory it didn't allocate (`makeBuffer(bytesNoCopy:)` traps there), so in the Simulator the renderer copies damaged rows into a Metal buffer before the blit. Devices and Macs read Rust's memory directly, as §7 says.
+- **Shaders compile at run time** (`makeLibrary(source:)`), so neither Xcode nor CI needs the separately downloaded Metal toolchain.
+- **Live resize asks for the drawable's size in pixels:** at once after a session's first `DesktopResized`, and 500 ms after the last layout change (rotation included). It never asks for the same size twice in a row, and only with Smart sizing, `resize_to_window` and not view-only.
+- **Full screen:** the Mac uses window full screen. On iPhone and iPad the selected remote screen fills the window (the tab strip or tab bar, sidebar, inspector and status bar hide), and full screen ends when a terminal tab is selected.
+- **The toolbar shell** has the display mode (with Save as Connection Default), full screen and the view-only lock. Send keys, Paste to remote, the keyboard button and the trackpad/touch toggle arrive with D3.
+- **The Metal pixel test** runs offscreen against a Swift framebuffer laid out like Rust's, so it needs no server. An end-to-end test against `test-vncd` (first frame and after a resize) skips when the server isn't running; CI starts `test-vncd` in D3.
+- **Low memory on iOS:** background graphical tabs drop their textures on a memory warning, and opening a seventh graphical tab shows a notice.
+- **"Save password"** labels the save toggle of a password-only (VNC) prompt, which saves on the connection, not the computer.
+- **The Swift API record** no longer has line numbers, and now includes `authFailed` and `credentialPrompt`.
```

- [ ] **Step 3: The full check.** Run the Rust gate (330 tests) and the app gate (86 macOS unit tests, 2 skipped). Then run the unit tests once on the iPhone simulator:

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

Expected: 86 tests, 2 skipped without the test servers. The renderer's pixel tests pass here too, through the Simulator's copy path.

- [ ] **Step 4: Commit.**

```bash
git add docs
git commit -m "docs: spec §14 for D2's changes; Swift API record without line numbers"
```

---

## Spec coverage (D2)

| Spec | Where |
|---|---|
| §7 `MetalSessionView`: one long-lived view per tab, paused `MTKView` driven by a display link | Task 5 |
| §7 Each tick: lock and take damage; blit damaged rects from the `bytesNoCopy` buffer into a `.private` texture; unlock in the completion handler; draw in a second command buffer with the cursor | Tasks 4, 5 |
| §7 Epoch change: re-wrap, new texture, full blit, `halo_fb_ack_epoch`; never hold the lock while waiting for a drawable | Task 4 (the lock is released by the GPU's completion handler, never by code waiting for a drawable) |
| §7 Closing: stop the display link, wait for in-flight uploads, release, then `close()` | Tasks 5, 6 (`SessionTab.shutDown`) |
| §7 Display modes, pinch zoom, two-finger double-tap reset, Save as connection default | Tasks 3, 5, 7 (Mac panning: see Deviations) |
| §7 Live resize, 500 ms after the last layout change and on rotation; refusal leaves Smart sizing to scale | Tasks 1 (view-only), 5 |
| §7 Cursor overlay at the local pointer; default arrow | Tasks 3, 4, 5 |
| §7 Memory on iOS: warn above 6 tabs, drop background textures on a warning | Tasks 4, 6 |
| §8 Pointer moves limited to 120 a second (D1 moved this to the app) | Tasks 3, 5 |
| §8 Mac pointer: buttons, scrolling | Task 5 (see Deviations) |
| §9 Graphical tabs reuse the store, tab bar, iPhone strip, overlays, prompts, persistence, close confirmation and notices; "db01 · VNC" titles; `canConnect` | Task 6 |
| §9 Session toolbar: display mode, full screen, view-only indicator; floating and draggable on iPhone | Task 7 (the D3 buttons: see Deviations) |
| §9 Screen Sharing "Not encrypted" badge in the tooltip and the iPhone chip's menu header | Task 6 |
| §6 The insecure prompts' wording and buttons | Task 6 |
| §10 `AuthFailed` with the server's reason, "Sign-in to db01 failed: …" | Task 1 |
| §11 App unit tests: transforms, graphical tabs open/restore/close | Tasks 3, 5, 6, 7 |
| §11 Offscreen Metal pixel test, including after a resize | Tasks 4, 6 |
| §13 carry-overs: lock contract, ack after first upload, 120 moves a second, `AuthFailed` reason, decoding off the session runtime, oversized cursors (hotspot clamp) | Tasks 1–5 |
| §8 keyboard and touch, extra keys, Send keys, clipboard; §11 UI tests; CI starting `test-vncd`; the manual checklist | Plan D3 |

## D1 follow-ups

| Follow-up | Ruling |
|---|---|
| Approvals and typed passwords keyed by kind, not server | Fixed (Task 1) |
| Typed passwords cached a vault credential across reconnects | Fixed (Task 1) |
| `request_size` sent in view-only sessions | Fixed (Task 1) |
| `InsecureAck` not keyed by protocol | Kept, deliberately (see Deviations) |
| The password-only prompt's "Save to this computer" label | Fixed: "Save password" (Task 1) |
| The Swift API record's raw line numbers | Fixed (Task 8) |
| Unbounded writer and event channels; an 8K incompressible ZRLE frame can exceed `MAX_BODY` | Still open; neither blocks D2 |

# Halo VNC and Screen Sharing — Plan D3: Swift input, UI tests and CI

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Control remote desktops, not just watch them:
- the Mac's keyboard captured while a screen has focus, with the ⌃⌥⌘ escape and a Send Keys menu;
- iOS trackpad and direct touch, two fingers scrolling the remote, the built-in cursor arrow, the software and hardware keyboards and an extra keys row with ⌘ and ⌥;
- the clipboard both ways, and Paste to Remote;
- Shift for software-keyboard text that needs it, and the D1 follow-up on control characters;
- iPhone UI tests against `test-vncd`, and CI starting it beside `test-sshd`.

This finishes the VNC and Screen Sharing milestone (spec §12, D3).

**Architecture:**
- **Rust (Task 1):** `proto-vnc::input::text_keys` turns typed text into key events, holding Shift where a US keyboard needs it; the VNC writer uses it. `test-vncd` gains a log port that reports what clients sent, for the UI tests.
- **Input model (Task 2):** plain value types in `app/Halo/Graphics/`: `HIDUsage`, `HeldKeys` (held keys and the ⌃⌥⌘ chord), `KeyCombo` (Send Keys), `StickyModifiers`, `MacKeyCodes`, `TouchMode`, `TrackpadMotion`, `DisplayGeometry.reveal` and `ClipboardSync`.
- **Controller and view (Task 3):** `GraphicalController` turns keys, touches and the pasteboard into `InputEvent`s and clipboard text. `MetalSessionView` captures Mac keys through a local event monitor while it has focus, and on iOS adds the touch gestures, `UIKeyInput`, hardware key presses and a `GraphicalKeysBar`.
- **Tabs and toolbar (Task 4):** `SessionTab` carries the touch mode, the keyboard state and the hint, and sends the remote's clipboard to the controller. The toolbar gains Send Keys, Paste to Remote, the keyboard button and the trackpad/touch toggle.
- **Tests and CI (Task 5):** iPhone UI tests read `test-vncd`'s log port to see what reached the server; CI starts `test-vncd`.

**Tech Stack:** Swift 6 (strict concurrency), SwiftUI, UIKit, AppKit, MetalKit, GameController; Rust 1.89 with tokio; UniFFI 0.32; XcodeGen; XCTest and XCUITest.

**Spec:** `docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md` (§8, §9, §11, §12 D3), with D1's and D2's changes in its §13 and §14.

**Builds on:** `main` at `2e212ea` (Plan D2 merged as PR #6).

**Provenance:** Every code block in this plan was compiled and run before the plan was written, in a throwaway checkout of `2e212ea`, then replayed task by task from this document onto a fresh checkout, with the gate after each task:
- 336 Rust tests at the end (333 before), with the Rust gate passing after Task 1;
- 115 macOS unit tests at the end (93 before), 2 of them skipped while neither `test-sshd` nor `test-vncd` runs, and none skipped while both run;
- the macOS and iOS Simulator app builds after every task, with no warnings or errors in Halo's sources;
- the whole iPhone 17 Pro simulator run at the end (unit and UI tests) with both test servers running: 115 unit tests and 12 UI tests, none skipped;
- the Swift API record, unchanged (no FFI change).

As in D1 and D2, two existing Rust tests look up `*.invalid` names and expect a DNS error. On a Mac whose resolver is slow to fail (Tailscale's, for one), they can time out after 15 s instead. If `an_unknown_name_is_a_dns_error` or `an_unknown_host_fails_without_retrying` fails that way, run the tests again; D3 doesn't touch them.

Copy code exactly. If something doesn't compile or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` before cargo. `rust-version` stays `1.89`. Swift 6 with `SWIFT_STRICT_CONCURRENCY: complete`; deployment targets iOS 26 and macOS 26. The dev Mac has Xcode 27; CI's macOS runner has Xcode 26.5 (Swift 6.3), so use no API newer than the iOS 26 / macOS 26 SDKs.
- **Rust gate** (Task 1): these must pass.
  - `cargo build --workspace`
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
- **App gate** (every task): run `scripts/build-xcframework.sh` first after a fresh checkout and after Task 1 (it changes Rust the app links). Then:

```bash
xcodegen generate --spec app/project.yml
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
```

  Both builds must succeed with no `warning:` or `error:` lines from `app/Halo/` (SwiftTerm's "missing creator for mutated node" warning is Xcode's, not ours). The test counts below assume neither `test-sshd` (127.0.0.1:2222) nor `test-vncd` (127.0.0.1:5959) is running; each running server turns one skip into a pass.
- **Simulators:** never run two `xcodebuild test` runs on the same simulator at once. A UI test run takes several minutes; run it in the background. The Simulator passes the Mac's keyboard through as a hardware keyboard, so the iOS software keyboard doesn't appear there.
- **Test servers** (Task 5 and the last check): build them with `cargo build --locked -p halo-ssh-testserver --bin test-sshd -p halo-vnc-testserver --bin test-vncd`, then start `target/debug/test-sshd --port 2222` and `target/debug/test-vncd --port 5959` in the background. Ports 2222, 5959 and 5960 must be free (macOS Screen Sharing uses 5900, not these). Stop them afterwards.
- **Applying diffs:** a step that says "Apply" gives a unified diff against the previous task's result. Save it to a file and run `git apply <file>`. "Create" and "Replace" give a whole file. If a diff doesn't apply cleanly, stop and report.
- **Unsafe code:** none in Swift beyond what D2 has. In Rust, `proto-vnc` and `vnc-testserver` keep `#![forbid(unsafe_code)]`.
- **Pasteboard privacy:** iOS code never reads the pasteboard on its own: only from the system paste button (Paste to Remote) and the `paste(_:)` action (⌘V), so the system's paste prompt never appears.
- **Secrets:** never print or log a password. Test credentials: Screen Sharing user `halo` with password `halo-test`; VNC password `halotest`. `test-vncd` binds 127.0.0.1 only.
- **Agents** never use MCP or connector tools, and never push, merge or open a PR.

## Deviations from the spec

- **⌘Tab stays with macOS.** Halo is sandboxed, and a sandboxed app can't install the event tap that would take ⌘Tab, so it switches apps as usual and Send Keys has it. Every other key, ⌘Q, ⌘W and ⌘H included, reaches the remote through a local event monitor, which sees keys before the menus do.
- **When keys go to the remote:** only while the screen is connected, has the keyboard and isn't view-only, so ⌘W still closes a tab that isn't connected. Losing the keyboard (another window or app, or ⌃⌥⌘) lets go of every key still held on the remote. ⌃⌥⌘ with another key (⌃⌥⌘Q, say) is a shortcut for the remote, not the escape.
- **iOS hardware keyboards** get the keyboard when a connected screen comes to the front; the software keyboard waits for the toolbar's keyboard button. ⌘V on a hardware keyboard sends the pasteboard, then ⌘V.
- **Fingers on iOS:** two fingers scroll the remote in both touch modes, replacing D2's two-finger panning. Trackpad mode pans a zoomed or actual-size desktop when the cursor nears an edge; direct touch pans it with one finger. The trackpad cursor starts in the middle of the screen.
- **iPad trackpads and mice** move the pointer and scroll the remote; their clicks arrive as touches, so they follow the touch mode. Locking the pointer in full screen is left for later: SwiftUI has no way to ask for it.
- **The extra keys row for screens** has Esc, ⌃, ⌥, ⌘, Tab and the arrows, with the terminal row's second page. It leaves out `| ~ / -`, which the software keyboard types, so it fits an iPhone.
- **Paste to Remote is the system paste button**, so iOS reads the pasteboard without asking; its label is the system's. It's hidden when the connection's clipboard setting is off, and that setting also keeps the remote's text off the pasteboard.
- **Control characters in typed text:** Escape and Delete type those keys; other control characters are dropped instead of becoming Unicode keysyms. Shift is held around capitals and the shifted symbols of a US keyboard.
- **`test-vncd` has a log port** (5960, the next one up), which reports the keys, pointer events and clipboard text it received, so UI tests can check what reached the server.
- **UI tests run on iPhone only,** as the SSH ones do: the Mac and iPad layout has no UI tests yet, and CI doesn't run Mac UI tests. The Mac's keyboard capture is covered by unit tests and the manual checklist (`docs/superpowers/2026-10-27-vnc-manual-checklist.md`).

## Files

| File | Task | Responsibility |
|---|---|---|
| `crates/proto-vnc/src/input.rs` | 1 | Control characters, `needs_shift`, `text_keys` |
| `crates/session/src/vnc.rs` | 1 | Typed text through `text_keys` |
| `crates/vnc-testserver/src/lib.rs`, `src/bin/test-vncd.rs` | 1 | `VncLog::report` and the log port |
| `app/Halo/Graphics/KeyInput.swift` | 2 | `HIDUsage`, `MacKeyKind`, `HeldKeys`, `KeyCombo`, `StickyModifiers`, `ExtraKey.usage` |
| `app/Halo/Graphics/MacKeyCodes.swift` | 2 | Mac key codes → HID usages, modifier flags |
| `app/Halo/Graphics/TouchInput.swift` | 2 | `TouchMode`, `TrackpadMotion`, `DisplayGeometry.reveal` |
| `app/Halo/Graphics/ClipboardSync.swift` | 2 | `PasteboardAccess`, `SystemPasteboard`, `ClipboardSync` |
| `app/Halo/Graphics/GraphicalController.swift`, `PointerThrottle.swift` | 3 | Keys, clipboard and touch for a graphical tab; a queued move for the iOS cursor |
| `app/Halo/Graphics/MetalSessionView.swift` | 3 | Mac key capture; iOS gestures, keyboard and presses |
| `app/Halo/Graphics/GraphicalKeysBar.swift`, `app/Halo/Sessions/ExtraKeysBar.swift` | 3 | The screen's extra keys row, sharing the terminal row's buttons |
| `app/Halo/Graphics/GraphicalHostView.swift` | 3 | Taking the keyboard when a tab comes to the front |
| `app/Halo/Sessions/SessionTab.swift`, `SessionStore.swift`, `SessionContentView.swift` | 4 | Clipboard events, touch mode, keyboard state and hint |
| `app/Halo/Graphics/SessionToolbar.swift` | 4 | Send Keys, Paste to Remote, keyboard, trackpad/touch |
| `app/HaloUITests/*`, `.gitea/workflows/ci.yml`, `docs/superpowers/2026-10-27-vnc-manual-checklist.md` | 5 | UI tests, CI, the manual checklist |
| `docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md` | 6 | Spec §15 |

---

### Task 1: Typed text holds Shift; `test-vncd` reports what it received

**Files:**
- Modify: `crates/proto-vnc/src/input.rs`, `crates/session/src/vnc.rs`, `crates/session/tests/vnc.rs`
- Modify: `crates/vnc-testserver/src/lib.rs`, `crates/vnc-testserver/src/bin/test-vncd.rs`

**Interfaces:**
- **Produces (Rust):**
  - `halo_proto_vnc::input::char_to_keysym(char) -> Option<u32>` (was `u32`): Escape and Delete map to `XK_ESCAPE` (0xff1b) and `XK_DELETE` (0xffff); other C0 and C1 control characters give `None`.
  - `needs_shift(char) -> bool` and `text_keys(&str) -> Vec<(bool, u32)>`; constants `XK_ESCAPE`, `XK_DELETE`, `XK_SHIFT_L`.
  - `VncSessionWriter` sends `InputEvent::Text` through `text_keys`.
  - `halo_vnc_testserver::VncLog::report() -> String`: lines `key <1|0> <keysym hex>`, `ptr <mask> <x> <y>`, `cut <text>`.
  - `test-vncd` serves that report on the port after its own (5960 by default) and closes each connection.
- **No FFI change:** the Swift API record stays as it is.

- [ ] **Step 1: Keys for typed text.** Apply:

```diff
diff --git a/crates/proto-vnc/src/input.rs b/crates/proto-vnc/src/input.rs
index 1ce1e6d..2d8476c 100644
--- a/crates/proto-vnc/src/input.rs
+++ b/crates/proto-vnc/src/input.rs
@@ -4,6 +4,9 @@
 pub const XK_RETURN: u32 = 0xff0d;
 pub const XK_TAB: u32 = 0xff09;
 pub const XK_BACKSPACE: u32 = 0xff08;
+pub const XK_ESCAPE: u32 = 0xff1b;
+pub const XK_DELETE: u32 = 0xffff;
+pub const XK_SHIFT_L: u32 = 0xffe1;
 
 /// The X11 keysym for a USB HID keyboard usage (page 7). Accepts a bare usage
 /// (`0x04` for A) or one with the page in the high half (`0x0007_0004`).
@@ -18,7 +21,7 @@ pub fn usage_to_keysym(usage: u32) -> Option<u32> {
         0x1e..=0x26 => u32::from(b'1') + (u - 0x1e),
         0x27 => u32::from(b'0'),
         0x28 => XK_RETURN,
-        0x29 => 0xff1b, // Escape
+        0x29 => XK_ESCAPE,
         0x2a => XK_BACKSPACE,
         0x2b => XK_TAB,
         0x2c => 0x20, // space
@@ -42,7 +45,7 @@ pub fn usage_to_keysym(usage: u32) -> Option<u32> {
         0x49 => 0xff63,                     // Insert
         0x4a => 0xff50,                     // Home
         0x4b => 0xff55,                     // Page_Up
-        0x4c => 0xffff,                     // Delete
+        0x4c => XK_DELETE,
         0x4d => 0xff57,                     // End
         0x4e => 0xff56,                     // Page_Down
         0x4f => 0xff53,                     // Right
@@ -75,21 +78,52 @@ pub fn usage_to_keysym(usage: u32) -> Option<u32> {
     Some(sym)
 }
 
-/// The keysym that types `c`: Latin-1 directly, other Unicode as `0x0100_0000 | code point`.
-pub fn char_to_keysym(c: char) -> u32 {
-    match c {
+/// The keysym that types `c`: Latin-1 directly, other Unicode as
+/// `0x0100_0000 | code point`. The control characters with a key of their
+/// own (Backspace, Tab, Return, Escape, Delete) map to it, as X11 does;
+/// other control characters have no key and give `None`.
+pub fn char_to_keysym(c: char) -> Option<u32> {
+    let cp = u32::from(c);
+    let sym = match c {
         '\n' | '\r' => XK_RETURN,
         '\t' => XK_TAB,
         '\u{8}' => XK_BACKSPACE,
-        _ => {
-            let cp = u32::from(c);
-            if (0x20..=0x7e).contains(&cp) || (0xa0..=0xff).contains(&cp) {
-                cp
-            } else {
-                0x0100_0000 | cp
-            }
+        '\u{1b}' => XK_ESCAPE,
+        '\u{7f}' => XK_DELETE,
+        _ if cp < 0x20 || (0x80..0xa0).contains(&cp) => return None,
+        _ if cp <= 0xff => cp,
+        _ => 0x0100_0000 | cp,
+    };
+    Some(sym)
+}
+
+/// Whether typing `c` on a US keyboard takes Shift: capitals and the
+/// shifted symbols. Servers that turn keysyms back into key presses (Apple's
+/// among them) type the unshifted key without it.
+pub fn needs_shift(c: char) -> bool {
+    c.is_ascii_uppercase() || "~!@#$%^&*()_+{}|:\"<>?".contains(c)
+}
+
+/// The key events that type `text` from a software keyboard: each character
+/// pressed and released, inside a Shift press when it needs one. Control
+/// characters with no key are skipped.
+pub fn text_keys(text: &str) -> Vec<(bool, u32)> {
+    let mut keys = Vec::with_capacity(text.len() * 2);
+    for c in text.chars() {
+        let Some(sym) = char_to_keysym(c) else {
+            continue;
+        };
+        let shift = needs_shift(c);
+        if shift {
+            keys.push((true, XK_SHIFT_L));
+        }
+        keys.push((true, sym));
+        keys.push((false, sym));
+        if shift {
+            keys.push((false, XK_SHIFT_L));
         }
     }
+    keys
 }
 
 #[derive(Debug, Clone, Copy, PartialEq, Eq)]
@@ -201,10 +235,45 @@ mod tests {
 
     #[test]
     fn characters_map_to_keysyms() {
-        assert_eq!(char_to_keysym('A'), 0x41);
-        assert_eq!(char_to_keysym('é'), 0xe9);
-        assert_eq!(char_to_keysym('€'), 0x0100_20ac);
-        assert_eq!(char_to_keysym('\n'), XK_RETURN);
+        assert_eq!(char_to_keysym('A'), Some(0x41));
+        assert_eq!(char_to_keysym('é'), Some(0xe9));
+        assert_eq!(char_to_keysym('€'), Some(0x0100_20ac));
+        assert_eq!(char_to_keysym('\n'), Some(XK_RETURN));
+    }
+
+    #[test]
+    fn control_characters_use_their_keys_or_none() {
+        assert_eq!(char_to_keysym('\u{1b}'), Some(XK_ESCAPE));
+        assert_eq!(char_to_keysym('\u{7f}'), Some(XK_DELETE));
+        assert_eq!(char_to_keysym('\u{8}'), Some(XK_BACKSPACE));
+        assert_eq!(char_to_keysym('\u{0}'), None);
+        assert_eq!(char_to_keysym('\u{3}'), None);
+        assert_eq!(char_to_keysym('\u{85}'), None, "C1 controls too");
+        assert_eq!(char_to_keysym('\u{a0}'), Some(0xa0));
+    }
+
+    #[test]
+    fn text_holds_shift_only_where_needed() {
+        assert_eq!(
+            text_keys("aB!"),
+            vec![
+                (true, 0x61),
+                (false, 0x61),
+                (true, XK_SHIFT_L),
+                (true, 0x42),
+                (false, 0x42),
+                (false, XK_SHIFT_L),
+                (true, XK_SHIFT_L),
+                (true, 0x21),
+                (false, 0x21),
+                (false, XK_SHIFT_L),
+            ]
+        );
+        assert_eq!(
+            text_keys("é\u{3}1"),
+            vec![(true, 0xe9), (false, 0xe9), (true, 0x31), (false, 0x31)],
+            "no Shift outside US ASCII; no key for ^C"
+        );
     }
 
     #[test]
diff --git a/crates/session/src/vnc.rs b/crates/session/src/vnc.rs
index 390ecdd..82e3d31 100644
--- a/crates/session/src/vnc.rs
+++ b/crates/session/src/vnc.rs
@@ -4,7 +4,7 @@ use std::sync::Arc;
 
 use halo_framebuffer::Framebuffer;
 use halo_proto_vnc::client::MAX_DIMENSION;
-use halo_proto_vnc::input::{char_to_keysym, usage_to_keysym, ScrollAccumulator};
+use halo_proto_vnc::input::{text_keys, usage_to_keysym, ScrollAccumulator};
 use halo_proto_vnc::messages::{SEC_ARD, SEC_NONE, SEC_VNC};
 use halo_proto_vnc::{connect, Authed, ConnectParams, Handshake, VncError, VncEvent};
 use zeroize::Zeroizing;
@@ -463,10 +463,8 @@ impl Writer for VncSessionWriter {
                 }
             }
             InputEvent::Text { text } => {
-                for c in text.chars() {
-                    let sym = char_to_keysym(c);
-                    w.key(true, sym);
-                    w.key(false, sym);
+                for (down, sym) in text_keys(&text) {
+                    w.key(down, sym);
                 }
             }
             InputEvent::PointerMove { x, y } => {
diff --git a/crates/session/tests/vnc.rs b/crates/session/tests/vnc.rs
index 98245ce..a73fd76 100644
--- a/crates/session/tests/vnc.rs
+++ b/crates/session/tests/vnc.rs
@@ -339,7 +339,7 @@ async fn input_becomes_keysyms_and_pointer_events() {
         usage: 0xE3,
         down: true,
     }); // ⌘ → Super_L
-    h.input(InputEvent::Text { text: "é".into() });
+    h.input(InputEvent::Text { text: "éA".into() });
     h.input(InputEvent::PointerMove { x: 30, y: 40 });
     h.input(InputEvent::Button {
         button: MouseButton::Left,
@@ -355,7 +355,16 @@ async fn input_becomes_keysyms_and_pointer_events() {
     let log = server.log();
     assert_eq!(
         log.keys,
-        vec![(true, 0x61), (true, 0xffeb), (true, 0xe9), (false, 0xe9)]
+        vec![
+            (true, 0x61),
+            (true, 0xffeb),
+            (true, 0xe9),
+            (false, 0xe9),
+            (true, 0xffe1),
+            (true, 0x41),
+            (false, 0x41),
+            (false, 0xffe1)
+        ]
     );
     assert_eq!(
         log.pointer,
```

- [ ] **Step 2: The log port.** Apply:

```diff
diff --git a/crates/vnc-testserver/src/bin/test-vncd.rs b/crates/vnc-testserver/src/bin/test-vncd.rs
index afd3a8d..fa6354a 100644
--- a/crates/vnc-testserver/src/bin/test-vncd.rs
+++ b/crates/vnc-testserver/src/bin/test-vncd.rs
@@ -2,8 +2,15 @@
 //! `test-vncd [--port N] [--apple]` (default 5959, clear of macOS Screen Sharing on 5900). Listens on 127.0.0.1 only.
 //! Screen Sharing sign-in: user `halo`, password `halo-test`; VNC password `halotest`.
 //! Shows a generated test pattern; logs nothing from any real screen.
+//!
+//! The next port up (5960 by default) is the log port: each connection to it
+//! gets the keys, pointer events and clipboard text clients have sent so far (see
+//! `VncLog::report`), then the server closes it.
 
 use halo_vnc_testserver::{TestVncConfig, TestVncServer};
+use std::sync::Arc;
+use tokio::io::AsyncWriteExt;
+use tokio::net::TcpListener;
 
 #[tokio::main]
 async fn main() {
@@ -26,9 +33,24 @@ async fn main() {
             other => panic!("unknown argument {other}"),
         }
     }
-    let server = TestVncServer::start_on(&format!("127.0.0.1:{port}"), config)
+    let server = Arc::new(
+        TestVncServer::start_on(&format!("127.0.0.1:{port}"), config)
+            .await
+            .expect("bind the test port"),
+    );
+    let log_port = server.port() + 1;
+    let logs = TcpListener::bind(("127.0.0.1", log_port))
         .await
-        .expect("bind the test port");
-    println!("test-vncd listening on 127.0.0.1:{}", server.port());
-    std::future::pending::<()>().await;
+        .expect("bind the log port");
+    println!(
+        "test-vncd listening on 127.0.0.1:{}, log on {log_port}",
+        server.port()
+    );
+    while let Ok((mut stream, _)) = logs.accept().await {
+        let report = server.log().report();
+        tokio::spawn(async move {
+            let _ = stream.write_all(report.as_bytes()).await;
+            let _ = stream.shutdown().await;
+        });
+    }
 }
diff --git a/crates/vnc-testserver/src/lib.rs b/crates/vnc-testserver/src/lib.rs
index d81d00a..c1adc56 100644
--- a/crates/vnc-testserver/src/lib.rs
+++ b/crates/vnc-testserver/src/lib.rs
@@ -64,6 +64,26 @@ pub struct VncLog {
     pub updates_sent: u32,
 }
 
+impl VncLog {
+    /// What `test-vncd` reports on its log port for UI tests: one line per
+    /// key event (`key <1 down|0 up> <keysym in hex>`), per pointer event
+    /// (`ptr <button mask> <x> <y>`) and per clipboard text (`cut <text>`,
+    /// with line breaks shown as `\n`).
+    pub fn report(&self) -> String {
+        let mut out = String::new();
+        for (down, sym) in &self.keys {
+            out.push_str(&format!("key {} {sym:x}\n", u8::from(*down)));
+        }
+        for (mask, x, y) in &self.pointer {
+            out.push_str(&format!("ptr {mask} {x} {y}\n"));
+        }
+        for text in &self.cut_text {
+            out.push_str(&format!("cut {}\n", text.replace('\n', "\\n")));
+        }
+        out
+    }
+}
+
 /// The test pattern: B = x, G = y, R = x ^ y (low bytes), as BGRX.
 pub fn pattern(w: u16, h: u16) -> Vec<u8> {
     let mut px = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
@@ -485,3 +505,22 @@ async fn writer(
     }
     Ok(())
 }
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn the_report_lists_keys_and_clipboard_text() {
+        let log = VncLog {
+            keys: vec![(true, 0xffe1), (false, 0x41)],
+            pointer: vec![(1, 30, 40)],
+            cut_text: vec!["two\nlines".into()],
+            ..VncLog::default()
+        };
+        assert_eq!(
+            log.report(),
+            "key 1 ffe1\nkey 0 41\nptr 1 30 40\ncut two\\nlines\n"
+        );
+    }
+}
```

- [ ] **Step 3: Gate and commit.**

Run: the Rust gate.
Expected: clean, **336** tests (333 before: `control_characters_use_their_keys_or_none`, `text_holds_shift_only_where_needed` and `the_report_lists_keys_and_clipboard_text` are new; `characters_map_to_keysyms` and `input_becomes_keysyms_and_pointer_events` changed).
Then `scripts/build-xcframework.sh` and the app gate: macOS unit tests **93**, 2 skipped.

```bash
git add crates
git commit -m "feat(vnc): Shift for typed capitals and symbols, control-character keys, test-vncd log port"
```

---

### Task 2: The input model

**Files:**
- Create: `app/Halo/Graphics/KeyInput.swift`, `MacKeyCodes.swift`, `TouchInput.swift`, `ClipboardSync.swift`
- Create: `app/HaloTests/InputModelTests.swift`

**Interfaces:**
- **Consumes:** `InputEvent` (`.key(usage:down:)`, `.text(text:)`, …), `ExtraKey`, `StickyState`, `DisplayGeometry` from D2.
- **Produces:**
  - `HIDUsage` constants (`a`, `q`, `v`, `escape`, `deleteBackward`, `deleteForward`, `tab`, `space`, `capsLock`, arrows, `home`/`end`/`pageUp`/`pageDown`, the eight modifiers), `HIDUsage.function(_ n: Int) -> UInt32` (F1–F24), `HIDUsage.isModifier(_:)`.
  - `enum MacKeyKind { case down, up, flagsChanged }`.
  - `struct HeldKeys`: `mutating func key(_ usage: UInt32, down: Bool) -> (event: InputEvent?, releaseKeyboard: Bool)`, `func isHeld(_:) -> Bool`, `mutating func releaseAll() -> [InputEvent]`.
  - `struct KeyCombo: Identifiable` with `title`, `usages`, `events`; `KeyCombo.sendKeys` (⌘Q, ⌘Tab, ⌃⌥Delete, ⌘Space) and `KeyCombo.functionKeys` (F1–F12).
  - `struct StickyModifiers` (`control`, `option`, `command`: `StickyState`), `mutating func wrap(_ events: [InputEvent]) -> [InputEvent]`.
  - `ExtraKey.usage: UInt32?`, `ExtraKey.remoteEvents: [InputEvent]`.
  - `MacKeyCodes.usage(_ keyCode: UInt16) -> UInt32?`, `MacKeyCodes.flag(for usage: UInt32) -> UInt?`.
  - `enum TouchMode { case trackpad, direct }` with `title`; `TrackpadMotion.travel(dx:dy:dt:) -> CGVector`; `DisplayGeometry.reveal(_ point: CGPoint, margin: CGFloat)`.
  - `@MainActor protocol PasteboardAccess` (`changeCount`, `string`, `setString(_:)`), `SystemPasteboard.shared`; `struct ClipboardSync` (`enabled`, `automatic`, `ClipboardSync.platform`, `shouldSend(changeCount:)`, `shouldWrite(isFront:)`, `wrote(changeCount:)`, `reset()`).

- [ ] **Step 1: Keys.**

**Create `app/Halo/Graphics/KeyInput.swift`:**

```swift
import Foundation

/// USB HID keyboard usages (page 7), which `InputEvent.key` carries. iOS
/// hardware keys report them directly; the Mac's key codes map to them
/// through `MacKeyCodes`.
enum HIDUsage {
    static let a: UInt32 = 0x04
    static let q: UInt32 = 0x14
    static let v: UInt32 = 0x19
    static let returnKey: UInt32 = 0x28
    static let escape: UInt32 = 0x29
    static let deleteBackward: UInt32 = 0x2a
    static let tab: UInt32 = 0x2b
    static let space: UInt32 = 0x2c
    static let capsLock: UInt32 = 0x39
    static let f1: UInt32 = 0x3a
    static let home: UInt32 = 0x4a
    static let pageUp: UInt32 = 0x4b
    static let deleteForward: UInt32 = 0x4c
    static let end: UInt32 = 0x4d
    static let pageDown: UInt32 = 0x4e
    static let right: UInt32 = 0x4f
    static let left: UInt32 = 0x50
    static let down: UInt32 = 0x51
    static let up: UInt32 = 0x52
    static let leftControl: UInt32 = 0xe0
    static let leftShift: UInt32 = 0xe1
    static let leftAlt: UInt32 = 0xe2
    static let leftGUI: UInt32 = 0xe3
    static let rightControl: UInt32 = 0xe4
    static let rightShift: UInt32 = 0xe5
    static let rightAlt: UInt32 = 0xe6
    static let rightGUI: UInt32 = 0xe7

    /// F1–F24.
    static func function(_ n: Int) -> UInt32 {
        n <= 12 ? f1 + UInt32(n - 1) : 0x68 + UInt32(n - 13)
    }

    static func isModifier(_ usage: UInt32) -> Bool { (leftControl...rightGUI).contains(usage) }
}

/// A Mac key event's kind: a key went down or up, or the modifier flags changed.
enum MacKeyKind {
    case down, up, flagsChanged
}

/// The keys held down on the remote, so they can be let go when Halo stops
/// sending keys (focus moves, the app goes to the background), and the
/// ⌃⌥⌘ chord that gives the keyboard back to Halo: press all three together,
/// then let go of them, with no other key in between.
struct HeldKeys {
    private(set) var held: [UInt32] = []
    /// ⌃, ⌥ and ⌘ are all down, with no other key so far.
    private var chord = false
    /// Another key went down while one of them was held: a shortcut for the remote.
    private var spoiled = false

    /// A key went down or up. Returns the event to send (a repeat of a held
    /// key is sent again, as autorepeat) and whether the ⌃⌥⌘ chord just ended.
    mutating func key(_ usage: UInt32, down: Bool) -> (event: InputEvent?, releaseKeyboard: Bool) {
        if down {
            if !HIDUsage.isModifier(usage), held.contains(where: Self.isChordKey) {
                spoiled = true
                chord = false
            }
            if !held.contains(usage) { held.append(usage) }
            if holdsChord, !spoiled { chord = true }
            return (.key(usage: usage, down: true), false)
        }
        guard let i = held.firstIndex(of: usage) else { return (nil, false) }
        held.remove(at: i)
        let noneLeft = !held.contains(where: Self.isChordKey)
        let ended = chord && noneLeft
        if noneLeft {
            chord = false
            spoiled = false
        }
        return (.key(usage: usage, down: false), ended)
    }

    func isHeld(_ usage: UInt32) -> Bool { held.contains(usage) }

    /// Lets go of everything, most recent first.
    mutating func releaseAll() -> [InputEvent] {
        defer {
            held = []
            chord = false
            spoiled = false
        }
        return held.reversed().map { .key(usage: $0, down: false) }
    }

    private var holdsChord: Bool {
        held.contains { $0 == HIDUsage.leftControl || $0 == HIDUsage.rightControl }
            && held.contains { $0 == HIDUsage.leftAlt || $0 == HIDUsage.rightAlt }
            && held.contains { $0 == HIDUsage.leftGUI || $0 == HIDUsage.rightGUI }
    }

    private static func isChordKey(_ usage: UInt32) -> Bool {
        [HIDUsage.leftControl, HIDUsage.rightControl, HIDUsage.leftAlt, HIDUsage.rightAlt,
         HIDUsage.leftGUI, HIDUsage.rightGUI].contains(usage)
    }
}

/// A shortcut the Send Keys menu sends: its keys pressed in order, then
/// released in reverse.
struct KeyCombo: Identifiable, Equatable {
    let title: String
    let usages: [UInt32]

    var id: String { title }

    var events: [InputEvent] {
        usages.map { .key(usage: $0, down: true) } + usages.reversed().map { .key(usage: $0, down: false) }
    }

    /// The Send Keys menu: shortcuts the local system would keep for itself.
    static let sendKeys: [KeyCombo] = [
        KeyCombo(title: "⌘Q", usages: [HIDUsage.leftGUI, HIDUsage.q]),
        KeyCombo(title: "⌘Tab", usages: [HIDUsage.leftGUI, HIDUsage.tab]),
        KeyCombo(title: "⌃⌥Delete", usages: [HIDUsage.leftControl, HIDUsage.leftAlt, HIDUsage.deleteForward]),
        KeyCombo(title: "⌘Space", usages: [HIDUsage.leftGUI, HIDUsage.space]),
    ]

    static let functionKeys: [KeyCombo] = (1...12).map { KeyCombo(title: "F\($0)", usages: [HIDUsage.function($0)]) }
}

/// The extra keys row's modifiers for a remote screen (⌃, ⌥ and ⌘): a tap
/// latches one for the next key, a second locks it, a third turns it off.
/// A key typed while any is on is sent inside its presses.
struct StickyModifiers: Equatable {
    var control: StickyState = .off
    var option: StickyState = .off
    var command: StickyState = .off

    var isEmpty: Bool { control == .off && option == .off && command == .off }

    /// The events for one typed key (or piece of text), inside the modifiers
    /// that are on. Latched ones then turn off.
    mutating func wrap(_ events: [InputEvent]) -> [InputEvent] {
        let usages = [(control, HIDUsage.leftControl), (option, HIDUsage.leftAlt), (command, HIDUsage.leftGUI)]
            .filter { $0.0 != .off }.map(\.1)
        control = control.afterKey
        option = option.afterKey
        command = command.afterKey
        return usages.map { .key(usage: $0, down: true) } + events
            + usages.reversed().map { .key(usage: $0, down: false) }
    }
}

extension ExtraKey {
    /// The key a remote screen gets for this extra key; `nil` for the ones
    /// that are characters (`| ~ / -`), which are typed as text.
    var usage: UInt32? {
        switch self {
        case .esc: HIDUsage.escape
        case .tab: HIDUsage.tab
        case .up: HIDUsage.up
        case .down: HIDUsage.down
        case .left: HIDUsage.left
        case .right: HIDUsage.right
        case .home: HIDUsage.home
        case .end: HIDUsage.end
        case .pageUp: HIDUsage.pageUp
        case .pageDown: HIDUsage.pageDown
        case .pipe, .tilde, .slash, .dash: nil
        case .f1: HIDUsage.function(1)
        case .f2: HIDUsage.function(2)
        case .f3: HIDUsage.function(3)
        case .f4: HIDUsage.function(4)
        case .f5: HIDUsage.function(5)
        case .f6: HIDUsage.function(6)
        case .f7: HIDUsage.function(7)
        case .f8: HIDUsage.function(8)
        case .f9: HIDUsage.function(9)
        case .f10: HIDUsage.function(10)
        case .f11: HIDUsage.function(11)
        case .f12: HIDUsage.function(12)
        }
    }

    /// The events a remote screen gets for this key: a press, or the text.
    var remoteEvents: [InputEvent] {
        if let usage { return [.key(usage: usage, down: true), .key(usage: usage, down: false)] }
        return [.text(text: title)]
    }
}
```

**Create `app/Halo/Graphics/MacKeyCodes.swift`:**

```swift
import Foundation

/// The Mac's virtual key codes (`NSEvent.keyCode`, the `kVK_` constants)
/// as USB HID usages. Plain data, so it builds and is tested on every platform.
enum MacKeyCodes {
    private static let table: [UInt16: UInt32] = [
        // Letters
        0x00: 0x04, 0x0B: 0x05, 0x08: 0x06, 0x02: 0x07, 0x0E: 0x08, 0x03: 0x09, 0x05: 0x0A,
        0x04: 0x0B, 0x22: 0x0C, 0x26: 0x0D, 0x28: 0x0E, 0x25: 0x0F, 0x2E: 0x10, 0x2D: 0x11,
        0x1F: 0x12, 0x23: 0x13, 0x0C: 0x14, 0x0F: 0x15, 0x01: 0x16, 0x11: 0x17, 0x20: 0x18,
        0x09: 0x19, 0x0D: 0x1A, 0x07: 0x1B, 0x10: 0x1C, 0x06: 0x1D,
        // Digits
        0x12: 0x1E, 0x13: 0x1F, 0x14: 0x20, 0x15: 0x21, 0x17: 0x22, 0x16: 0x23, 0x1A: 0x24,
        0x1C: 0x25, 0x19: 0x26, 0x1D: 0x27,
        // Return, Escape, Delete, Tab, Space and punctuation
        0x24: 0x28, 0x35: 0x29, 0x33: 0x2A, 0x30: 0x2B, 0x31: 0x2C, 0x1B: 0x2D, 0x18: 0x2E,
        0x21: 0x2F, 0x1E: 0x30, 0x2A: 0x31, 0x29: 0x33, 0x27: 0x34, 0x32: 0x35, 0x2B: 0x36,
        0x2F: 0x37, 0x2C: 0x38, 0x0A: 0x64, // ISO §
        0x39: 0x39, // Caps Lock
        // F1–F20
        0x7A: 0x3A, 0x78: 0x3B, 0x63: 0x3C, 0x76: 0x3D, 0x60: 0x3E, 0x61: 0x3F, 0x62: 0x40,
        0x64: 0x41, 0x65: 0x42, 0x6D: 0x43, 0x67: 0x44, 0x6F: 0x45, 0x69: 0x68, 0x6B: 0x69,
        0x71: 0x6A, 0x6A: 0x6B, 0x40: 0x6C, 0x4F: 0x6D, 0x50: 0x6E, 0x5A: 0x6F,
        // Help (Insert), navigation and arrows
        0x72: 0x49, 0x73: 0x4A, 0x74: 0x4B, 0x75: 0x4C, 0x77: 0x4D, 0x79: 0x4E,
        0x7C: 0x4F, 0x7B: 0x50, 0x7D: 0x51, 0x7E: 0x52,
        // Keypad
        0x47: 0x53, 0x4B: 0x54, 0x43: 0x55, 0x4E: 0x56, 0x45: 0x57, 0x4C: 0x58, 0x53: 0x59,
        0x54: 0x5A, 0x55: 0x5B, 0x56: 0x5C, 0x57: 0x5D, 0x58: 0x5E, 0x59: 0x5F, 0x5B: 0x60,
        0x5C: 0x61, 0x52: 0x62, 0x41: 0x63, 0x51: 0x67,
        0x6E: 0x65, // context menu
        // Modifiers
        0x3B: 0xE0, 0x38: 0xE1, 0x3A: 0xE2, 0x37: 0xE3, 0x3E: 0xE4, 0x3C: 0xE5, 0x3D: 0xE6, 0x36: 0xE7,
    ]

    static func usage(_ keyCode: UInt16) -> UInt32? { table[keyCode] }

    /// The `NSEvent.ModifierFlags` bit that is set while either key of a
    /// modifier is down (raw values, so this stays plain data).
    static func flag(for usage: UInt32) -> UInt? {
        switch usage {
        case HIDUsage.leftShift, HIDUsage.rightShift: 1 << 17
        case HIDUsage.leftControl, HIDUsage.rightControl: 1 << 18
        case HIDUsage.leftAlt, HIDUsage.rightAlt: 1 << 19
        case HIDUsage.leftGUI, HIDUsage.rightGUI: 1 << 20
        default: nil
        }
    }
}
```

- [ ] **Step 2: Touch and the clipboard rules.**

**Create `app/Halo/Graphics/TouchInput.swift`:**

```swift
import CoreGraphics
import Foundation

/// How touches drive the remote pointer on iPhone and iPad (the toolbar
/// switches it). Trackpad moves a cursor relatively; direct touch clicks
/// where the finger is.
enum TouchMode: String, CaseIterable, Identifiable {
    case trackpad
    case direct

    var id: String { rawValue }

    var title: String {
        switch self {
        case .trackpad: "Trackpad"
        case .direct: "Direct Touch"
        }
    }
}

/// Trackpad acceleration: slow finger movements move the cursor as far as
/// the finger went, faster ones further (up to `maxGain` times).
enum TrackpadMotion {
    /// Points a second below which the cursor follows the finger 1:1.
    static let slowSpeed: CGFloat = 150
    /// Points a second over `slowSpeed` that add one to the gain.
    static let speedPerGain: CGFloat = 500
    static let maxGain: CGFloat = 3

    /// How far the cursor moves, in points, for a finger movement of
    /// `dx`, `dy` points over `dt` seconds.
    static func travel(dx: CGFloat, dy: CGFloat, dt: TimeInterval) -> CGVector {
        let speed = hypot(dx, dy) / CGFloat(max(dt, 1.0 / 240))
        let gain = min(1 + max(speed - slowSpeed, 0) / speedPerGain, maxGain)
        return CGVector(dx: dx * gain, dy: dy * gain)
    }
}

extension DisplayGeometry {
    /// Pans a zoomed or actual-size desktop so a view point stays at least
    /// `margin` pixels inside the view (the trackpad cursor pushing an edge).
    mutating func reveal(_ point: CGPoint, margin: CGFloat) {
        func push(_ v: CGFloat, _ size: CGFloat) -> CGFloat {
            let m = min(margin, size / 2)
            if v < m { return m - v }
            if v > size - m { return size - m - v }
            return 0
        }
        panBy(dx: push(point.x, view.width), dy: push(point.y, view.height))
    }
}
```

**Create `app/Halo/Graphics/ClipboardSync.swift`:**

```swift
import Foundation
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// The system pasteboard as the clipboard sync sees it (tests use a fake).
@MainActor
protocol PasteboardAccess: AnyObject {
    var changeCount: Int { get }
    /// Reading it on iOS can show the system's paste prompt: only on request.
    var string: String? { get }
    func setString(_ text: String)
}

@MainActor
final class SystemPasteboard: PasteboardAccess {
    static let shared = SystemPasteboard()

    #if os(macOS)
    var changeCount: Int { NSPasteboard.general.changeCount }
    var string: String? { NSPasteboard.general.string(forType: .string) }

    func setString(_ text: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }
    #else
    var changeCount: Int { UIPasteboard.general.changeCount }
    var string: String? { UIPasteboard.general.string }

    func setString(_ text: String) {
        UIPasteboard.general.string = text
    }
    #endif
}

/// When text moves between the pasteboard and the remote clipboard (spec §8).
/// Nothing moves when the connection's clipboard setting is off or it's
/// view-only. The Mac sends the pasteboard when the screen gains focus and
/// whenever it changes while focused, and takes remote text at any time. iOS
/// sends only on request (Paste to Remote, ⌘V), so its paste prompt shows
/// only then, and takes remote text only while the tab is in front.
struct ClipboardSync {
    var enabled = true
    /// The Mac's rules; iOS's otherwise.
    let automatic: Bool
    /// The pasteboard change last sent, or written from the remote: it isn't sent (again).
    private(set) var seen: Int?

    #if os(macOS)
    static let platform = ClipboardSync(automatic: true)
    #else
    static let platform = ClipboardSync(automatic: false)
    #endif

    init(automatic: Bool) {
        self.automatic = automatic
    }

    /// With focus (Mac): whether to send the pasteboard as it is now.
    mutating func shouldSend(changeCount: Int) -> Bool {
        guard enabled, automatic, changeCount != seen else { return false }
        seen = changeCount
        return true
    }

    /// Text from the remote: whether to put it on the pasteboard.
    func shouldWrite(isFront: Bool) -> Bool {
        enabled && (automatic || isFront)
    }

    /// The pasteboard now holds the remote's text; don't send it back.
    mutating func wrote(changeCount: Int) {
        seen = changeCount
    }

    /// A new session: its remote hasn't seen the pasteboard yet.
    mutating func reset() {
        seen = nil
    }
}
```

- [ ] **Step 3: Tests.**

**Create `app/HaloTests/InputModelTests.swift`:**

```swift
import XCTest
@testable import Halo

final class InputModelTests: XCTestCase {
    func testHeldKeysAreLetGoMostRecentFirst() {
        var keys = HeldKeys()
        XCTAssertEqual(keys.key(HIDUsage.leftShift, down: true).event, .key(usage: HIDUsage.leftShift, down: true))
        _ = keys.key(HIDUsage.a, down: true)
        XCTAssertEqual(keys.key(HIDUsage.a, down: true).event, .key(usage: HIDUsage.a, down: true), "autorepeat")
        XCTAssertEqual(keys.held, [HIDUsage.leftShift, HIDUsage.a])
        XCTAssertNil(keys.key(HIDUsage.q, down: false).event, "a key that wasn't down isn't let go")
        XCTAssertEqual(keys.releaseAll(), [.key(usage: HIDUsage.a, down: false),
                                           .key(usage: HIDUsage.leftShift, down: false)])
        XCTAssertTrue(keys.held.isEmpty)
    }

    func testControlOptionCommandTogetherGiveTheKeyboardBack() {
        var keys = HeldKeys()
        for usage in [HIDUsage.leftControl, HIDUsage.rightAlt, HIDUsage.leftGUI] {
            XCTAssertFalse(keys.key(usage, down: true).releaseKeyboard)
        }
        XCTAssertFalse(keys.key(HIDUsage.leftControl, down: false).releaseKeyboard, "not until all three are up")
        XCTAssertFalse(keys.key(HIDUsage.rightAlt, down: false).releaseKeyboard)
        let last = keys.key(HIDUsage.leftGUI, down: false)
        XCTAssertEqual(last.event, .key(usage: HIDUsage.leftGUI, down: false), "the remote sees every key let go")
        XCTAssertTrue(last.releaseKeyboard)

        // ⌃⌥⌘ with another key is a shortcut for the remote.
        for usage in [HIDUsage.leftControl, HIDUsage.leftAlt, HIDUsage.leftGUI, HIDUsage.q] {
            _ = keys.key(usage, down: true)
        }
        let released = [HIDUsage.q, HIDUsage.leftControl, HIDUsage.leftAlt, HIDUsage.leftGUI]
            .map { keys.key($0, down: false).releaseKeyboard }
        XCTAssertEqual(released, [false, false, false, false])

        // And the chord works again afterwards.
        for usage in [HIDUsage.leftControl, HIDUsage.leftAlt, HIDUsage.leftGUI] { _ = keys.key(usage, down: true) }
        let again = [HIDUsage.leftGUI, HIDUsage.leftAlt, HIDUsage.leftControl].map { keys.key($0, down: false).releaseKeyboard }
        XCTAssertEqual(again, [false, false, true])
    }

    func testMacKeyCodesAreHIDUsages() {
        XCTAssertEqual(MacKeyCodes.usage(0x00), HIDUsage.a)
        XCTAssertEqual(MacKeyCodes.usage(0x0C), HIDUsage.q)
        XCTAssertEqual(MacKeyCodes.usage(0x33), HIDUsage.deleteBackward)
        XCTAssertEqual(MacKeyCodes.usage(0x75), HIDUsage.deleteForward)
        XCTAssertEqual(MacKeyCodes.usage(0x7A), HIDUsage.function(1))
        XCTAssertEqual(MacKeyCodes.usage(0x5A), HIDUsage.function(20))
        XCTAssertEqual(MacKeyCodes.usage(0x37), HIDUsage.leftGUI)
        XCTAssertEqual(MacKeyCodes.usage(0x3D), HIDUsage.rightAlt)
        XCTAssertNil(MacKeyCodes.usage(0x3F), "fn stays on the Mac")
        XCTAssertEqual(MacKeyCodes.flag(for: HIDUsage.rightShift), 1 << 17)
        XCTAssertNil(MacKeyCodes.flag(for: HIDUsage.a))
    }

    func testSendKeysPressInOrderAndReleaseInReverse() {
        let delete = KeyCombo.sendKeys.first { $0.title == "⌃⌥Delete" }
        XCTAssertEqual(delete?.events, [
            .key(usage: HIDUsage.leftControl, down: true), .key(usage: HIDUsage.leftAlt, down: true),
            .key(usage: HIDUsage.deleteForward, down: true), .key(usage: HIDUsage.deleteForward, down: false),
            .key(usage: HIDUsage.leftAlt, down: false), .key(usage: HIDUsage.leftControl, down: false),
        ])
        XCTAssertEqual(KeyCombo.sendKeys.map(\.title), ["⌘Q", "⌘Tab", "⌃⌥Delete", "⌘Space"])
        XCTAssertEqual(KeyCombo.functionKeys.last?.usages, [0x45])
    }

    func testStickyModifiersBecomeKeyPresses() {
        var sticky = StickyModifiers()
        XCTAssertEqual(sticky.wrap([.text(text: "c")]), [.text(text: "c")])
        sticky.control = .latched
        sticky.command = .locked
        XCTAssertEqual(sticky.wrap([.text(text: "c")]), [
            .key(usage: HIDUsage.leftControl, down: true), .key(usage: HIDUsage.leftGUI, down: true),
            .text(text: "c"),
            .key(usage: HIDUsage.leftGUI, down: false), .key(usage: HIDUsage.leftControl, down: false),
        ])
        XCTAssertEqual(sticky.control, .off, "a latch lasts one key")
        XCTAssertEqual(sticky.command, .locked, "a lock stays")
    }

    func testExtraKeysArePressesOrText() {
        XCTAssertEqual(ExtraKey.esc.remoteEvents, [.key(usage: HIDUsage.escape, down: true),
                                                   .key(usage: HIDUsage.escape, down: false)])
        XCTAssertEqual(ExtraKey.f12.usage, 0x45)
        XCTAssertEqual(ExtraKey.tilde.remoteEvents, [.text(text: "~")])
    }

    func testTrackpadAccelerationGrowsWithSpeedUpToALimit() {
        let slow = TrackpadMotion.travel(dx: 1, dy: 0, dt: 0.1) // 10 pt/s
        XCTAssertEqual(slow.dx, 1)
        let fast = TrackpadMotion.travel(dx: 10, dy: 0, dt: 0.01) // 1000 pt/s
        XCTAssertEqual(fast.dx, 10 * (1 + 850 / 500), accuracy: 0.001)
        let faster = TrackpadMotion.travel(dx: 100, dy: 0, dt: 0.01)
        XCTAssertEqual(faster.dx, 100 * TrackpadMotion.maxGain)
        let instant = TrackpadMotion.travel(dx: 0, dy: -2, dt: 0)
        XCTAssertTrue(instant.dy.isFinite && instant.dy < -2, "a zero interval counts as a very short one")
    }

    func testRevealPansAnEdgeIntoView() {
        var g = DisplayGeometry(desktop: CGSize(width: 1000, height: 1000), view: CGSize(width: 500, height: 500),
                                mode: .actualSize)
        XCTAssertEqual(g.frame.origin, CGPoint(x: -250, y: -250))
        g.reveal(CGPoint(x: 490, y: 250), margin: 40)
        XCTAssertEqual(g.frame.origin, CGPoint(x: -280, y: -250), "the right edge came 30 px in")
        g.reveal(CGPoint(x: 250, y: 250), margin: 40)
        XCTAssertEqual(g.frame.origin, CGPoint(x: -280, y: -250), "nothing near an edge: no pan")
        g.reveal(CGPoint(x: 250, y: -1000), margin: 40)
        XCTAssertEqual(g.frame.minY, 0, "no further than the desktop's edge")
    }

    func testTheMacSyncsTheClipboardOnItsOwn() {
        var sync = ClipboardSync(automatic: true)
        XCTAssertTrue(sync.shouldSend(changeCount: 4))
        XCTAssertFalse(sync.shouldSend(changeCount: 4), "the same contents aren't sent twice")
        sync.wrote(changeCount: 5)
        XCTAssertFalse(sync.shouldSend(changeCount: 5), "the remote's own text isn't sent back")
        XCTAssertTrue(sync.shouldSend(changeCount: 6))
        XCTAssertTrue(sync.shouldWrite(isFront: false), "the remote's text arrives in the background too")
        sync.reset()
        XCTAssertTrue(sync.shouldSend(changeCount: 6), "a new session gets the pasteboard")
        sync.enabled = false
        XCTAssertFalse(sync.shouldSend(changeCount: 7))
        XCTAssertFalse(sync.shouldWrite(isFront: true))
    }

    func testIOSSendsOnlyOnRequestAndTakesTextOnlyInFront() {
        var sync = ClipboardSync(automatic: false)
        XCTAssertFalse(sync.shouldSend(changeCount: 1))
        XCTAssertFalse(sync.shouldWrite(isFront: false))
        XCTAssertTrue(sync.shouldWrite(isFront: true))
    }
}
```

- [ ] **Step 4: Gate and commit.**

Run: the app gate (XcodeGen picks up the new files).
Expected: both builds clean; macOS unit tests **103**, 2 skipped.

```bash
git add app
git commit -m "feat(app): input model for keys, Send Keys, sticky modifiers, trackpad motion and clipboard rules"
```

---

### Task 3: Keys, touch and the clipboard in `GraphicalController` and `MetalSessionView`

**Files:**
- Modify: `app/Halo/Graphics/GraphicalController.swift`, `PointerThrottle.swift`, `app/Halo/Sessions/ExtraKeysBar.swift`, `app/HaloTests/GraphicalControllerTests.swift`
- Replace: `app/Halo/Graphics/MetalSessionView.swift`, `app/Halo/Graphics/GraphicalHostView.swift`
- Create: `app/Halo/Graphics/GraphicalKeysBar.swift`

**Interfaces:**
- **Consumes:** everything Task 2 produces.
- **Produces (`GraphicalController`):**
  - state: `hasFocus`, `capturing` (focused, live and not view-only), `sticky: StickyModifiers`, `touchMode: TouchMode`, `pasteboard: PasteboardAccess` (tests swap it);
  - callbacks: `onClipboard: ((String) -> Void)?`, `onCaptureStarted: (() -> Void)?`, `onKeyboardChanged: ((Bool) -> Void)?`, `onStickyChanged: (() -> Void)?`;
  - keys: `focusChanged(_:)`, `key(_:down:)`, `macKey(code:kind:flags:)`, `releaseKeys()`, `type(_:)`, `tapKey(_:)`, `extraKey(_:)`, `send(_ combo: KeyCombo)`, `toggleKeyboard()`;
  - clipboard: `pasteToRemote(_:)`, `pasteFromKeyboard()`, `remoteClipboard(_:isFront:)`;
  - touch: `touchTap(at:button:pointScale:at:)`, `touchPress(down:at:now:)`, `touchDragged(to:dx:dy:dt:pointScale:at:)`, `oneFingerDrag(dx:dy:dt:pointScale:at:)`, `trackpadMoved(dx:dy:dt:pointScale:at:)`;
  - `static let clipboardInterval: TimeInterval = 0.5`, `static let edgeMargin: CGFloat = 40`.
- **Produces (`PointerThrottle`):** `mutating func queue(_ point: PixelPoint)`: a move that waits for the next tick without stamping the throttle's clock (the iOS cursor appearing in the middle).
- **Produces (`MetalSessionView`):** `onFocus`, `capturesKeys`, `onPointer` (now on both platforms), `releaseKeyboard()`, `toggleKeyboard()`; Mac `onKey: ((UInt16, MacKeyKind, UInt) -> Void)?`; iOS `onTap`, `onPress`, `onDrag`, `onOneFingerDrag`, `onScrollRemote`, `onKey: ((UInt32, Bool) -> Void)?`, `onText`, `onKeyTap`, `onPaste`, `keysBar`. D2's iOS `onPan` is gone: two fingers scroll the remote.
- **Produces (tests):** `FakePasteboard` in `GraphicalControllerTests.swift`, used again in Task 4.
- `ExtraKeysBar.button(_:_:action:)` and `ExtraKeysBar.modifierButton(_:_:_:action:)` become `static` so `GraphicalKeysBar` shares them.

- [ ] **Step 1: The controller.** Apply:

```diff
diff --git a/app/Halo/Graphics/GraphicalController.swift b/app/Halo/Graphics/GraphicalController.swift
index b5d51b7..3f13d7d 100644
--- a/app/Halo/Graphics/GraphicalController.swift
+++ b/app/Halo/Graphics/GraphicalController.swift
@@ -4,8 +4,9 @@ import MetalKit
 
 /// Owns one graphical tab's view, renderer and display state for the tab's
 /// whole life (like `TerminalController`), so the last frame survives tab
-/// switches and reconnects. Turns ticks into uploads and draws, pointer input
-/// into `InputEvent`s, and view sizes into size requests.
+/// switches and reconnects. Turns ticks into uploads and draws; keys, pointer
+/// and touch input into `InputEvent`s; the clipboard into text for the remote;
+/// and view sizes into size requests.
 @MainActor
 final class GraphicalController {
     let view: MetalSessionView
@@ -15,7 +16,12 @@ final class GraphicalController {
     /// Whether the session is connected. Off, the system cursor shows and the
     /// Metal cursor doesn't draw (over the status overlay there's no remote pointer).
     var live = false {
-        didSet { if live != oldValue { cursorChanged() } }
+        didSet {
+            if live != oldValue {
+                cursorChanged()
+                updateCapture()
+            }
+        }
     }
     /// A session's framebuffer is attached, so a dropped texture can be uploaded again.
     var hasSource: Bool { source != nil }
@@ -34,10 +40,40 @@ final class GraphicalController {
     private(set) var lastRequestedSize: PixelPoint?
     private var askedFirstSize = false
 
+    /// The view has the keyboard: it's first responder (and, on the Mac, its window is key).
+    private(set) var hasFocus = false
+    /// Keys go to the remote: focused, connected and not view-only.
+    private(set) var capturing = false
+    private var keys = HeldKeys()
+    /// The extra keys row's ⌃, ⌥ and ⌘ (iOS).
+    var sticky = StickyModifiers() {
+        didSet { if sticky != oldValue { onStickyChanged?() } }
+    }
+    /// iPhone and iPad: trackpad or direct touch (the toolbar switches it).
+    var touchMode: TouchMode = .trackpad
+    /// The trackpad cursor in desktop pixels, kept fractional so slow moves add up.
+    private var trackpadAt: CGPoint?
+    private var clipboard = ClipboardSync.platform
+    private var lastClipboardCheck: TimeInterval = -.infinity
+    /// Where the clipboard sync reads and writes; tests swap in a fake.
+    var pasteboard: PasteboardAccess = SystemPasteboard.shared
+
     /// Keyboard and pointer input for the session.
     var onInput: ((InputEvent) -> Void)?
     /// Asks the remote desktop for a size in pixels.
     var onRequestSize: ((UInt32, UInt32) -> Void)?
+    /// Text for the remote clipboard.
+    var onClipboard: ((String) -> Void)?
+    /// Keys started going to the remote (the Mac shows how to get them back).
+    var onCaptureStarted: (() -> Void)?
+    /// The view gained or lost the keyboard (iOS: the keyboard button shows it).
+    var onKeyboardChanged: ((Bool) -> Void)?
+    var onStickyChanged: (() -> Void)?
+
+    /// How often the Mac looks at the pasteboard while the screen has focus.
+    static let clipboardInterval: TimeInterval = 0.5
+    /// How close, in points, the trackpad cursor gets to an edge before the view pans.
+    static let edgeMargin: CGFloat = 40
 
     /// How long the view's size must stay put before the remote is asked to match it.
     static let resizeDelay: Duration = .milliseconds(500)
@@ -52,6 +88,7 @@ final class GraphicalController {
 
     init(settings: GraphicalSettings) {
         self.settings = settings
+        clipboard.enabled = settings.clipboard && !settings.viewOnly
         renderer = FrameRenderer()
         view = MetalSessionView(device: renderer?.device)
         geometry.mode = settings.scaling
@@ -59,8 +96,11 @@ final class GraphicalController {
         view.onTick = { [weak self] now in self?.tick(now: now) }
         view.onDraw = { [weak self] view in self?.draw(in: view) }
         view.onResize = { [weak self] size in self?.viewResized(pixels: size) }
-        #if os(macOS)
+        view.onFocus = { [weak self] focused in self?.focusChanged(focused) }
+        view.capturesKeys = { [weak self] in self?.capturing ?? false }
         view.onPointer = { [weak self] p in self?.pointerMoved(to: p, at: ProcessInfo.processInfo.systemUptime) }
+        #if os(macOS)
+        view.onKey = { [weak self] code, kind, flags in self?.macKey(code: code, kind: kind, flags: flags) }
         view.onPointerExit = { [weak self] in self?.pointerExited() }
         view.onButton = { [weak self] b, down in self?.button(b, down: down, at: ProcessInfo.processInfo.systemUptime) }
         view.onScroll = { [weak self] dx, dy in self?.scroll(dx: dx, dy: dy, at: ProcessInfo.processInfo.systemUptime) }
@@ -68,9 +108,31 @@ final class GraphicalController {
             self?.optionScroll(panX: px, panY: py, scrollX: sx, scrollY: sy, at: ProcessInfo.processInfo.systemUptime)
         }
         #else
-        view.onPan = { [weak self] dx, dy in self?.pan(dx: dx, dy: dy) }
         view.onPinch = { [weak self] factor, anchor in self?.zoom(by: factor, anchor: anchor) }
         view.onResetZoom = { [weak self] in self?.resetZoom() }
+        view.onTap = { [weak self] point, button, scale in
+            self?.touchTap(at: point, button: button, pointScale: scale, at: ProcessInfo.processInfo.systemUptime)
+        }
+        view.onPress = { [weak self] down, point in
+            self?.touchPress(down: down, at: point, now: ProcessInfo.processInfo.systemUptime)
+        }
+        view.onDrag = { [weak self] point, dx, dy, dt, scale in
+            self?.touchDragged(to: point, dx: dx, dy: dy, dt: dt, pointScale: scale,
+                               at: ProcessInfo.processInfo.systemUptime)
+        }
+        view.onOneFingerDrag = { [weak self] dx, dy, dt, scale in
+            self?.oneFingerDrag(dx: dx, dy: dy, dt: dt, pointScale: scale, at: ProcessInfo.processInfo.systemUptime)
+        }
+        view.onScrollRemote = { [weak self] dx, dy in
+            self?.scroll(dx: dx, dy: dy, at: ProcessInfo.processInfo.systemUptime)
+        }
+        view.onKey = { [weak self] usage, down in self?.key(usage, down: down) }
+        view.onText = { [weak self] text in self?.type(text) }
+        view.onKeyTap = { [weak self] usage in self?.tapKey(usage) }
+        view.onPaste = { [weak self] in self?.pasteFromKeyboard() }
+        let bar = GraphicalKeysBar(controller: self)
+        view.keysBar = bar
+        onStickyChanged = { [weak bar] in bar?.rebuild() }
         #endif
     }
 
@@ -92,6 +154,8 @@ final class GraphicalController {
     /// the user left it.
     func update(settings: GraphicalSettings) {
         self.settings = settings
+        clipboard.enabled = settings.clipboard && !settings.viewOnly
+        updateCapture()
     }
 
     // MARK: Session
@@ -106,6 +170,8 @@ final class GraphicalController {
         cursorHidden = false
         throttle = PointerThrottle()
         pointer = nil
+        trackpadAt = nil
+        clipboard.reset()
         cursorChanged()
     }
 
@@ -116,6 +182,8 @@ final class GraphicalController {
         renderer?.waitForUploads()
         throttle = PointerThrottle()
         pointer = nil
+        trackpadAt = nil
+        keys = HeldKeys()
         source = nil
     }
 
@@ -129,6 +197,13 @@ final class GraphicalController {
         geometry.desktop = CGSize(width: Int(width), height: Int(height))
         geometry.settle()
         needsDraw = true
+        // iOS shows the trackpad cursor from the start, in the middle; the
+        // remote's pointer goes there on the next tick.
+        if Self.drawsDefaultArrow, touchMode == .trackpad, pointer == nil, source != nil {
+            let middle = PixelPoint(x: width / 2, y: height / 2)
+            pointer = middle
+            throttle.queue(middle)
+        }
         // The first size of a session is the server's: ask for the view's now.
         if !askedFirstSize {
             askedFirstSize = true
@@ -153,6 +228,10 @@ final class GraphicalController {
     func tick(now: TimeInterval) {
         if let renderer, let source, renderer.upload(from: source) { needsDraw = true }
         if let p = throttle.due(at: now) { onInput?(.pointerMove(x: p.x, y: p.y)) }
+        if capturing, now - lastClipboardCheck >= Self.clipboardInterval {
+            lastClipboardCheck = now
+            sendPasteboardIfChanged()
+        }
         if needsDraw {
             needsDraw = false
             view.draw()
@@ -212,7 +291,11 @@ final class GraphicalController {
     // MARK: Pointer (positions in view pixels)
 
     func pointerMoved(to point: CGPoint, at now: TimeInterval) {
-        let p = geometry.desktopPoint(at: point)
+        trackpadAt = nil
+        setPointer(geometry.desktopPoint(at: point), at: now)
+    }
+
+    private func setPointer(_ p: PixelPoint, at now: TimeInterval) {
         guard p != pointer else { return }
         pointer = p
         if cursorPlacement != nil { needsDraw = true }
@@ -260,4 +343,175 @@ final class GraphicalController {
         geometry.resetZoom()
         needsDraw = true
     }
+
+    // MARK: Keyboard
+
+    /// The view gained or lost the keyboard.
+    func focusChanged(_ focused: Bool) {
+        hasFocus = focused
+        onKeyboardChanged?(focused)
+        updateCapture()
+    }
+
+    private func updateCapture() {
+        let now = hasFocus && live && !settings.viewOnly
+        guard now != capturing else { return }
+        capturing = now
+        if now {
+            onCaptureStarted?()
+            sendPasteboardIfChanged()
+        } else {
+            releaseKeys()
+        }
+    }
+
+    /// A hardware key (a HID usage) went down or up.
+    func key(_ usage: UInt32, down: Bool) {
+        let (event, release) = keys.key(usage, down: down)
+        if let event { onInput?(event) }
+        if release { view.releaseKeyboard() }
+    }
+
+    /// A Mac key event: a key's down or up, or a modifier's change (whose
+    /// direction comes from the flags).
+    func macKey(code: UInt16, kind: MacKeyKind, flags: UInt) {
+        guard let usage = MacKeyCodes.usage(code) else { return }
+        switch kind {
+        case .down: key(usage, down: true)
+        case .up: key(usage, down: false)
+        case .flagsChanged:
+            if usage == HIDUsage.capsLock {
+                // Caps Lock reports its state, not the key: a press each time it changes.
+                key(usage, down: true)
+                key(usage, down: false)
+            } else if let flag = MacKeyCodes.flag(for: usage) {
+                // Set and not yet held: this key went down. Otherwise it came
+                // up (the flag stays set while the other side is held).
+                key(usage, down: flags & flag != 0 && !keys.isHeld(usage))
+            }
+        }
+    }
+
+    /// Lets go of every key the remote thinks is held.
+    func releaseKeys() {
+        for event in keys.releaseAll() { onInput?(event) }
+    }
+
+    /// Text from the software keyboard, inside any sticky modifiers.
+    func type(_ text: String) {
+        for event in sticky.wrap([.text(text: text)]) { onInput?(event) }
+    }
+
+    /// A key pressed and released (the software keyboard's ⌫), inside any sticky modifiers.
+    func tapKey(_ usage: UInt32) {
+        for event in sticky.wrap([.key(usage: usage, down: true), .key(usage: usage, down: false)]) {
+            onInput?(event)
+        }
+    }
+
+    /// The extra keys row.
+    func extraKey(_ key: ExtraKey) {
+        for event in sticky.wrap(key.remoteEvents) { onInput?(event) }
+    }
+
+    /// Send Keys.
+    func send(_ combo: KeyCombo) {
+        for event in combo.events { onInput?(event) }
+    }
+
+    func toggleKeyboard() {
+        view.toggleKeyboard()
+    }
+
+    // MARK: Clipboard
+
+    /// Mac, with focus: the pasteboard goes to the remote when it changed.
+    private func sendPasteboardIfChanged() {
+        guard clipboard.shouldSend(changeCount: pasteboard.changeCount), let text = pasteboard.string else { return }
+        onClipboard?(text)
+    }
+
+    /// Paste to Remote: the text goes to the remote clipboard.
+    func pasteToRemote(_ text: String) {
+        guard clipboard.enabled else { return }
+        onClipboard?(text)
+    }
+
+    /// iOS ⌘V: the pasteboard goes to the remote clipboard, then the remote
+    /// gets ⌘V. ⌘ is usually held already (its press came through).
+    func pasteFromKeyboard() {
+        if let text = pasteboard.string { pasteToRemote(text) }
+        let v: [InputEvent] = [.key(usage: HIDUsage.v, down: true), .key(usage: HIDUsage.v, down: false)]
+        if keys.isHeld(HIDUsage.leftGUI) || keys.isHeld(HIDUsage.rightGUI) {
+            for event in v { onInput?(event) }
+        } else {
+            send(KeyCombo(title: "⌘V", usages: [HIDUsage.leftGUI, HIDUsage.v]))
+        }
+    }
+
+    /// Text the remote copied. `isFront`: the tab is the one on screen.
+    func remoteClipboard(_ text: String, isFront: Bool) {
+        guard clipboard.shouldWrite(isFront: isFront) else { return }
+        pasteboard.setString(text)
+        clipboard.wrote(changeCount: pasteboard.changeCount)
+    }
+
+    // MARK: Touch (positions in view pixels, finger travel in points)
+
+    /// A tap: in trackpad mode a click where the cursor is, in direct touch
+    /// a click where the finger is.
+    func touchTap(at point: CGPoint, button: MouseButton, pointScale: CGFloat, at now: TimeInterval) {
+        if touchMode == .direct {
+            pointerMoved(to: point, at: now)
+        } else if pointer == nil {
+            trackpadMoved(dx: 0, dy: 0, dt: 1, pointScale: pointScale, at: now)
+        }
+        self.button(button, down: true, at: now)
+        self.button(button, down: false, at: now)
+    }
+
+    /// A long press starting (`down`) or ending: the left button. In direct
+    /// touch it starts where the finger is.
+    func touchPress(down: Bool, at point: CGPoint, now: TimeInterval) {
+        if down, touchMode == .direct { pointerMoved(to: point, at: now) }
+        button(.left, down: down, at: now)
+    }
+
+    /// The finger moving during a long press: a drag.
+    func touchDragged(to point: CGPoint, dx: CGFloat, dy: CGFloat, dt: TimeInterval, pointScale: CGFloat,
+                      at now: TimeInterval) {
+        if touchMode == .direct {
+            pointerMoved(to: point, at: now)
+        } else {
+            trackpadMoved(dx: dx, dy: dy, dt: dt, pointScale: pointScale, at: now)
+        }
+    }
+
+    /// One finger moving: the trackpad cursor, or in direct touch the view
+    /// (when there's something to pan).
+    func oneFingerDrag(dx: CGFloat, dy: CGFloat, dt: TimeInterval, pointScale: CGFloat, at now: TimeInterval) {
+        if touchMode == .direct {
+            pan(dx: dx * pointScale, dy: dy * pointScale)
+        } else {
+            trackpadMoved(dx: dx, dy: dy, dt: dt, pointScale: pointScale, at: now)
+        }
+    }
+
+    /// Moves the trackpad cursor by an accelerated finger movement, and pans
+    /// a desktop larger than the view when the cursor nears its edge.
+    func trackpadMoved(dx: CGFloat, dy: CGFloat, dt: TimeInterval, pointScale: CGFloat, at now: TimeInterval) {
+        let travel = TrackpadMotion.travel(dx: dx, dy: dy, dt: dt)
+        let start = trackpadAt ?? pointer.map { CGPoint(x: CGFloat($0.x), y: CGFloat($0.y)) }
+            ?? CGPoint(x: geometry.desktop.width / 2, y: geometry.desktop.height / 2)
+        let scale = geometry.scale > 0 ? geometry.scale : 1
+        let maxX = max(geometry.desktop.width - 1, 0), maxY = max(geometry.desktop.height - 1, 0)
+        let at = CGPoint(x: min(max(start.x + travel.dx * pointScale / scale, 0), maxX),
+                         y: min(max(start.y + travel.dy * pointScale / scale, 0), maxY))
+        trackpadAt = at
+        setPointer(PixelPoint(x: UInt32(at.x), y: UInt32(at.y)), at: now)
+        if geometry.canPan {
+            geometry.reveal(geometry.viewPoint(x: at.x, y: at.y), margin: Self.edgeMargin * pointScale)
+            needsDraw = true
+        }
+    }
 }
diff --git a/app/Halo/Graphics/PointerThrottle.swift b/app/Halo/Graphics/PointerThrottle.swift
index 7802a06..0d2350d 100644
--- a/app/Halo/Graphics/PointerThrottle.swift
+++ b/app/Halo/Graphics/PointerThrottle.swift
@@ -21,6 +21,12 @@ struct PointerThrottle {
         return nil
     }
 
+    /// A move with no hurry (the iOS cursor appearing in the middle): it waits
+    /// for the next tick, or for a newer move, button or scroll.
+    mutating func queue(_ point: PixelPoint) {
+        pending = point
+    }
+
     /// From the display tick: the waiting move, once its time has come.
     mutating func due(at now: TimeInterval) -> PixelPoint? {
         guard let p = pending, now - lastSent >= Self.interval else { return nil }
```

- [ ] **Step 2: The view.**

**Replace `app/Halo/Graphics/MetalSessionView.swift` with:**

```swift
import MetalKit
#if os(macOS)
import AppKit
#else
import GameController
import UIKit
#endif

/// The view a graphical tab draws into. It doesn't draw on its own
/// (`isPaused`): while it's in a window, its display link calls `onTick`,
/// and the controller asks for a frame only when something changed. It turns
/// keyboard, mouse and gesture input into calls on the controller; positions
/// are in drawable pixels from the top left.
final class MetalSessionView: MTKView {
    var onTick: ((TimeInterval) -> Void)?
    var onDraw: ((MetalSessionView) -> Void)?
    var onResize: ((CGSize) -> Void)?
    /// The view gained or lost the keyboard.
    var onFocus: ((Bool) -> Void)?
    /// Whether keys go to the remote now (the controller decides).
    var capturesKeys: () -> Bool = { false }
    /// The pointer's position: the Mac's mouse, an iPad's trackpad or mouse.
    var onPointer: ((CGPoint) -> Void)?
    #if os(macOS)
    /// A key event: the Mac key code, its kind and the raw modifier flags.
    var onKey: ((UInt16, MacKeyKind, UInt) -> Void)?
    var onPointerExit: (() -> Void)?
    var onButton: ((MouseButton, Bool) -> Void)?
    var onScroll: ((CGFloat, CGFloat) -> Void)?
    /// ⌥-scroll: pan amounts in pixels, then the scroll amounts. The controller
    /// pans a desktop larger than the view and otherwise scrolls the remote.
    var onOptionScroll: ((CGFloat, CGFloat, CGFloat, CGFloat) -> Void)?
    /// True while the overlay draws the cursor, so the system one hides.
    var hidesSystemCursor = false {
        didSet {
            if hidesSystemCursor != oldValue { window?.invalidateCursorRects(for: self) }
        }
    }
    private static let blankCursor = NSCursor(image: NSImage(size: NSSize(width: 1, height: 1)), hotSpot: .zero)
    private var keyMonitor: Any?
    private var windowObservers: [NSObjectProtocol] = []
    #else
    var onPinch: ((CGFloat, CGPoint) -> Void)?
    var onResetZoom: (() -> Void)?
    /// A tap: where (pixels), which button, and pixels per point.
    var onTap: ((CGPoint, MouseButton, CGFloat) -> Void)?
    /// A long press starting (true) or ending, and where.
    var onPress: ((Bool, CGPoint) -> Void)?
    /// The finger moving during a long press: where (pixels), how far (points), over how long, pixels per point.
    var onDrag: ((CGPoint, CGFloat, CGFloat, TimeInterval, CGFloat) -> Void)?
    /// One finger moving: how far (points), over how long, pixels per point.
    var onOneFingerDrag: ((CGFloat, CGFloat, TimeInterval, CGFloat) -> Void)?
    /// Two fingers, a trackpad or a mouse wheel scrolling: points, positive down and right.
    var onScrollRemote: ((CGFloat, CGFloat) -> Void)?
    /// A hardware key (a HID usage) went down or up.
    var onKey: ((UInt32, Bool) -> Void)?
    /// Text from the software keyboard.
    var onText: ((String) -> Void)?
    /// A key the software keyboard pressed and released (⌫).
    var onKeyTap: ((UInt32) -> Void)?
    /// ⌘V on a hardware keyboard.
    var onPaste: (() -> Void)?
    /// The extra keys row, shown above the software keyboard.
    var keysBar: UIView?
    private var lastMove: TimeInterval = 0
    private var lastDrag: (point: CGPoint, time: TimeInterval)?
    private var keyboardObservers: [NSObjectProtocol] = []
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
        let center = NotificationCenter.default
        for name in [Notification.Name.GCKeyboardDidConnect, .GCKeyboardDidDisconnect] {
            keyboardObservers.append(center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.reloadInputViews() }
            })
        }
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
        windowObservers.forEach(NotificationCenter.default.removeObserver)
        windowObservers = []
        guard let window else { return }
        // Switching apps or windows (⌘Tab included) takes the keyboard away:
        // keys still held on the remote are let go.
        for name in [NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification] {
            windowObservers.append(NotificationCenter.default.addObserver(forName: name, object: window, queue: .main) {
                [weak self] _ in
                MainActor.assumeIsolated { self?.focusMayHaveChanged() }
            })
        }
    }

    // MARK: Keyboard: while the view has focus, every key goes to the remote

    override func becomeFirstResponder() -> Bool {
        let ok = super.becomeFirstResponder()
        if ok { focusMayHaveChanged(firstResponder: true) }
        return ok
    }

    override func resignFirstResponder() -> Bool {
        let ok = super.resignFirstResponder()
        if ok { focusMayHaveChanged(firstResponder: false) }
        return ok
    }

    private func focusMayHaveChanged(firstResponder: Bool? = nil) {
        let focused = (firstResponder ?? (window?.firstResponder === self)) && window?.isKeyWindow == true
        if focused, keyMonitor == nil {
            // A local monitor sees key events before the menus do, so ⌘Q,
            // ⌘W and the rest reach the remote too.
            keyMonitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp, .flagsChanged]) {
                [weak self] event in
                let kind: MacKeyKind = switch event.type {
                case .keyDown: .down
                case .keyUp: .up
                default: .flagsChanged
                }
                let (window, code, flags) = (event.windowNumber, event.keyCode, event.modifierFlags.rawValue)
                let captured = MainActor.assumeIsolated {
                    self?.capture(window: window, code: code, kind: kind, flags: flags) == true
                }
                return captured ? nil : event
            }
        } else if !focused, let monitor = keyMonitor {
            NSEvent.removeMonitor(monitor)
            keyMonitor = nil
        }
        onFocus?(focused)
    }

    /// Sends a key event to the remote when keys are captured; true if it did.
    private func capture(window number: Int, code: UInt16, kind: MacKeyKind, flags: UInt) -> Bool {
        guard let window, window.windowNumber == number, window.firstResponder === self, capturesKeys() else {
            return false
        }
        onKey?(code, kind, flags)
        return true
    }

    /// The ⌃⌥⌘ chord: the window takes the keyboard back.
    func releaseKeyboard() {
        if window?.firstResponder === self { window?.makeFirstResponder(nil) }
    }

    // Keys that aren't captured (not connected, view-only) go nowhere, without a beep.
    override func keyDown(with event: NSEvent) {}
    override func keyUp(with event: NSEvent) {}
    override func flagsChanged(with event: NSEvent) {}

    func toggleKeyboard() {}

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
            onOptionScroll?(-dx * scale, -dy * scale, dx, dy)
        } else {
            onScroll?(dx, dy)
        }
    }
    #else
    override func didMoveToWindow() {
        super.didMoveToWindow()
        updateDisplayLink()
    }

    // MARK: Gestures

    private func addGestures() {
        addGestureRecognizer(UIPinchGestureRecognizer(target: self, action: #selector(pinched(_:))))
        let reset = UITapGestureRecognizer(target: self, action: #selector(doubleTapped))
        reset.numberOfTouchesRequired = 2
        reset.numberOfTapsRequired = 2
        addGestureRecognizer(reset)
        let rightClick = UITapGestureRecognizer(target: self, action: #selector(twoFingerTapped(_:)))
        rightClick.numberOfTouchesRequired = 2
        rightClick.require(toFail: reset)
        addGestureRecognizer(rightClick)
        let click = UITapGestureRecognizer(target: self, action: #selector(tapped(_:)))
        addGestureRecognizer(click)
        let press = UILongPressGestureRecognizer(target: self, action: #selector(pressed(_:)))
        press.minimumPressDuration = 0.35
        addGestureRecognizer(press)
        let move = UIPanGestureRecognizer(target: self, action: #selector(oneFingerPanned(_:)))
        move.maximumNumberOfTouches = 1
        addGestureRecognizer(move)
        let scroll = UIPanGestureRecognizer(target: self, action: #selector(scrolled(_:)))
        scroll.minimumNumberOfTouches = 2
        scroll.maximumNumberOfTouches = 2
        addGestureRecognizer(scroll)
        // An iPad's trackpad or mouse: its wheel and two-finger scrolls, and the pointer.
        let wheel = UIPanGestureRecognizer(target: self, action: #selector(scrolled(_:)))
        wheel.allowedScrollTypesMask = .all
        wheel.allowedTouchTypes = []
        addGestureRecognizer(wheel)
        addGestureRecognizer(UIHoverGestureRecognizer(target: self, action: #selector(hovered(_:))))
    }

    private var scale: CGFloat { window?.screen.scale ?? contentScaleFactor }

    private func pixels(_ g: UIGestureRecognizer) -> CGPoint {
        let p = g.location(in: self)
        return CGPoint(x: p.x * scale, y: p.y * scale)
    }

    @objc private func pinched(_ g: UIPinchGestureRecognizer) {
        guard g.state == .changed else { return }
        onPinch?(g.scale, pixels(g))
        g.scale = 1
    }

    @objc private func doubleTapped() {
        onResetZoom?()
    }

    @objc private func tapped(_ g: UITapGestureRecognizer) {
        onTap?(pixels(g), .left, scale)
    }

    @objc private func twoFingerTapped(_ g: UITapGestureRecognizer) {
        onTap?(pixels(g), .right, scale)
    }

    @objc private func pressed(_ g: UILongPressGestureRecognizer) {
        let now = CACurrentMediaTime()
        switch g.state {
        case .began:
            lastDrag = (g.location(in: self), now)
            onPress?(true, pixels(g))
        case .changed:
            let p = g.location(in: self)
            if let last = lastDrag {
                onDrag?(pixels(g), p.x - last.point.x, p.y - last.point.y, now - last.time, scale)
            }
            lastDrag = (p, now)
        case .ended, .cancelled, .failed:
            lastDrag = nil
            onPress?(false, pixels(g))
        default:
            break
        }
    }

    @objc private func oneFingerPanned(_ g: UIPanGestureRecognizer) {
        let now = CACurrentMediaTime()
        if g.state == .began { lastMove = now }
        guard g.state == .changed else { return }
        let t = g.translation(in: self)
        onOneFingerDrag?(t.x, t.y, now - lastMove, scale)
        lastMove = now
        g.setTranslation(.zero, in: self)
    }

    @objc private func scrolled(_ g: UIPanGestureRecognizer) {
        guard g.state == .changed else { return }
        let t = g.translation(in: self)
        // Fingers moving up scroll the content up: the remote scrolls down.
        onScrollRemote?(-t.x, -t.y)
        g.setTranslation(.zero, in: self)
    }

    @objc private func hovered(_ g: UIHoverGestureRecognizer) {
        guard g.state == .began || g.state == .changed else { return }
        onPointer?(pixels(g))
    }

    // MARK: Keyboard

    override var canBecomeFirstResponder: Bool { true }

    override var inputAccessoryView: UIView? {
        GCKeyboard.coalesced == nil ? keysBar : nil
    }

    override func becomeFirstResponder() -> Bool {
        let ok = super.becomeFirstResponder()
        if ok { onFocus?(true) }
        return ok
    }

    override func resignFirstResponder() -> Bool {
        let ok = super.resignFirstResponder()
        if ok { onFocus?(false) }
        return ok
    }

    /// The toolbar's keyboard button.
    func toggleKeyboard() {
        if isFirstResponder {
            _ = resignFirstResponder()
        } else {
            _ = becomeFirstResponder()
        }
    }

    /// The ⌃⌥⌘ chord on a hardware keyboard.
    func releaseKeyboard() {
        if isFirstResponder { _ = resignFirstResponder() }
    }

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        var rest = Set<UIPress>()
        for press in presses {
            guard let key = press.key, capturesKeys() else {
                rest.insert(press)
                continue
            }
            // ⌘V pastes to the remote (through `paste(_:)`); don't send the V twice.
            if key.keyCode == .keyboardV, key.modifierFlags.contains(.command) { continue }
            onKey?(UInt32(key.keyCode.rawValue), true)
        }
        if !rest.isEmpty { super.pressesBegan(rest, with: event) }
    }

    override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        release(presses, with: event, super.pressesEnded)
    }

    override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        release(presses, with: event, super.pressesCancelled)
    }

    private func release(_ presses: Set<UIPress>, with event: UIPressesEvent?,
                         _ next: (Set<UIPress>, UIPressesEvent?) -> Void) {
        var rest = Set<UIPress>()
        for press in presses {
            guard let key = press.key, capturesKeys() else {
                rest.insert(press)
                continue
            }
            onKey?(UInt32(key.keyCode.rawValue), false)
        }
        if !rest.isEmpty { next(rest, event) }
    }

    override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
        if action == #selector(paste(_:)) { return capturesKeys() }
        return super.canPerformAction(action, withSender: sender)
    }

    override func paste(_ sender: Any?) {
        onPaste?()
    }

    // The software keyboard types plain text: no corrections or smart punctuation.
    var autocorrectionType: UITextAutocorrectionType = .no
    var autocapitalizationType: UITextAutocapitalizationType = .none
    var spellCheckingType: UITextSpellCheckingType = .no
    var smartQuotesType: UITextSmartQuotesType = .no
    var smartDashesType: UITextSmartDashesType = .no
    var smartInsertDeleteType: UITextSmartInsertDeleteType = .no
    #endif
}

#if os(iOS)
extension MetalSessionView: UIKeyInput {
    var hasText: Bool { true }

    func insertText(_ text: String) {
        onText?(text)
    }

    func deleteBackward() {
        onKeyTap?(HIDUsage.deleteBackward)
    }
}
#endif

extension MetalSessionView: MTKViewDelegate {
    func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {
        onResize?(size)
    }

    func draw(in view: MTKView) {
        onDraw?(self)
    }
}
```

**Replace `app/Halo/Graphics/GraphicalHostView.swift` with:**

```swift
import SwiftUI
#if os(iOS)
import GameController
#endif

/// Shows a tab's long-lived Metal view. The view belongs to the tab's
/// `GraphicalController`, so it keeps its last frame when this wrapper is rebuilt.
/// When the tab becomes `focused` (connected, no prompt) the view takes the
/// keyboard: always on the Mac, and on iOS when a hardware keyboard is
/// attached (the software keyboard waits for the toolbar's button). After
/// that the user decides: ⌃⌥⌘ gives it back, a click takes it again.
#if os(macOS)
struct GraphicalHostView: NSViewRepresentable {
    let controller: GraphicalController
    let focused: Bool

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeNSView(context: Context) -> MetalSessionView {
        controller.view
    }

    func updateNSView(_ view: MetalSessionView, context: Context) {
        let became = focused && !context.coordinator.focused
        context.coordinator.focused = focused
        guard became else { return }
        DispatchQueue.main.async {
            if let window = view.window, window.firstResponder !== view { window.makeFirstResponder(view) }
        }
    }

    final class Coordinator {
        var focused = false
    }
}
#else
struct GraphicalHostView: UIViewRepresentable {
    let controller: GraphicalController
    let focused: Bool

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> MetalSessionView {
        controller.view
    }

    func updateUIView(_ view: MetalSessionView, context: Context) {
        let became = focused && !context.coordinator.focused
        context.coordinator.focused = focused
        if !focused {
            // A prompt or a lost connection takes the keyboard away.
            if view.isFirstResponder { DispatchQueue.main.async { view.releaseKeyboard() } }
        } else if became, GCKeyboard.coalesced != nil {
            DispatchQueue.main.async { _ = view.becomeFirstResponder() }
        }
    }

    final class Coordinator {
        var focused = false
    }
}
#endif
```

- [ ] **Step 3: The extra keys row for screens.** Apply:

```diff
diff --git a/app/Halo/Sessions/ExtraKeysBar.swift b/app/Halo/Sessions/ExtraKeysBar.swift
index 287d742..d1c9ac7 100644
--- a/app/Halo/Sessions/ExtraKeysBar.swift
+++ b/app/Halo/Sessions/ExtraKeysBar.swift
@@ -71,23 +71,24 @@ final class ExtraKeysBar: UIInputView {
     private func rebuild() {
         stack.arrangedSubviews.forEach { $0.removeFromSuperview() }
         if secondPage {
-            for key in ExtraKey.secondPage { stack.addArrangedSubview(button(key.title, key.accessibilityLabel) { [weak self] in self?.send(key) }) }
+            for key in ExtraKey.secondPage { stack.addArrangedSubview(Self.button(key.title, key.accessibilityLabel) { [weak self] in self?.send(key) }) }
         } else {
-            stack.addArrangedSubview(button("esc", "Escape") { [weak self] in self?.send(.esc) })
-            stack.addArrangedSubview(modifierButton("ctrl", "Control", ctrl) { [weak self] in self?.ctrl = (self?.ctrl ?? .off).next })
-            stack.addArrangedSubview(modifierButton("alt", "Alt", alt) { [weak self] in self?.alt = (self?.alt ?? .off).next })
+            stack.addArrangedSubview(Self.button("esc", "Escape") { [weak self] in self?.send(.esc) })
+            stack.addArrangedSubview(Self.modifierButton("ctrl", "Control", ctrl) { [weak self] in self?.ctrl = (self?.ctrl ?? .off).next })
+            stack.addArrangedSubview(Self.modifierButton("alt", "Alt", alt) { [weak self] in self?.alt = (self?.alt ?? .off).next })
             for key in ExtraKey.firstPage where key != .esc {
-                stack.addArrangedSubview(button(key.title, key.accessibilityLabel) { [weak self] in self?.send(key) })
+                stack.addArrangedSubview(Self.button(key.title, key.accessibilityLabel) { [weak self] in self?.send(key) })
             }
         }
-        stack.addArrangedSubview(button(secondPage ? "abc" : "fn", secondPage ? "Main keys" : "More keys") { [weak self] in
+        stack.addArrangedSubview(Self.button(secondPage ? "abc" : "fn", secondPage ? "Main keys" : "More keys") { [weak self] in
             guard let self else { return }
             secondPage.toggle()
             rebuild()
         })
     }
 
-    private func button(_ title: String, _ label: String, action: @escaping () -> Void) -> UIButton {
+    /// A key on an extra keys row (this one, or a remote screen's).
+    static func button(_ title: String, _ label: String, action: @escaping () -> Void) -> UIButton {
         var config = UIButton.Configuration.gray()
         config.title = title
         config.contentInsets = NSDirectionalEdgeInsets(top: 2, leading: 2, bottom: 2, trailing: 2)
@@ -105,9 +106,9 @@ final class ExtraKeysBar: UIInputView {
         return b
     }
 
-    private func modifierButton(_ title: String, _ label: String, _ state: StickyState,
-                                action: @escaping () -> Void) -> UIButton {
-        let b = button(title, label, action: action)
+    static func modifierButton(_ title: String, _ label: String, _ state: StickyState,
+                               action: @escaping () -> Void) -> UIButton {
+        let b = Self.button(title, label, action: action)
         b.configuration?.baseBackgroundColor = switch state {
         case .off: nil
         case .latched: .systemBlue.withAlphaComponent(0.4)
```

**Create `app/Halo/Graphics/GraphicalKeysBar.swift`:**

```swift
#if os(iOS)
import UIKit

/// A remote screen's extra keys row above the software keyboard: Esc, the
/// sticky ⌃, ⌥ and ⌘, Tab and the arrows, with a second page of F1–F12,
/// Home, End, PgUp and PgDn. Keys go to the remote as key presses. The view
/// hides it while a hardware keyboard is attached.
@MainActor
final class GraphicalKeysBar: UIInputView {
    private weak var controller: GraphicalController?
    private var secondPage = false
    private let stack = UIStackView()

    static let firstPage: [ExtraKey] = [.tab, .left, .up, .down, .right]

    init(controller: GraphicalController) {
        self.controller = controller
        super.init(frame: CGRect(x: 0, y: 0, width: 320, height: 44), inputViewStyle: .keyboard)
        allowsSelfSizing = true
        stack.axis = .horizontal
        stack.distribution = .fillEqually
        stack.spacing = 4
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 4),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -4),
            stack.topAnchor.constraint(equalTo: topAnchor, constant: 4),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -4),
            heightAnchor.constraint(equalToConstant: 44),
        ])
        rebuild()
    }

    required init?(coder: NSCoder) { nil }

    /// Shows the modifiers' states again (the controller changed them).
    func rebuild() {
        stack.arrangedSubviews.forEach { $0.removeFromSuperview() }
        let keys = secondPage ? ExtraKey.secondPage : [.esc] + Self.firstPage
        if !secondPage {
            add(key: .esc)
            let sticky = controller?.sticky ?? StickyModifiers()
            stack.addArrangedSubview(ExtraKeysBar.modifierButton("ctrl", "Control", sticky.control) { [weak self] in
                self?.controller?.sticky.control = sticky.control.next
            })
            stack.addArrangedSubview(ExtraKeysBar.modifierButton("⌥", "Option", sticky.option) { [weak self] in
                self?.controller?.sticky.option = sticky.option.next
            })
            stack.addArrangedSubview(ExtraKeysBar.modifierButton("⌘", "Command", sticky.command) { [weak self] in
                self?.controller?.sticky.command = sticky.command.next
            })
        }
        for key in keys where key != .esc { add(key: key) }
        stack.addArrangedSubview(ExtraKeysBar.button(secondPage ? "abc" : "fn", secondPage ? "Main keys" : "More keys") {
            [weak self] in
            guard let self else { return }
            secondPage.toggle()
            rebuild()
        })
    }

    private func add(key: ExtraKey) {
        stack.addArrangedSubview(ExtraKeysBar.button(key.title, key.accessibilityLabel) { [weak self] in
            self?.controller?.extraKey(key)
        })
    }
}
#endif
```

- [ ] **Step 4: Tests.** Apply:

```diff
diff --git a/app/HaloTests/GraphicalControllerTests.swift b/app/HaloTests/GraphicalControllerTests.swift
index b449ce6..ee067b4 100644
--- a/app/HaloTests/GraphicalControllerTests.swift
+++ b/app/HaloTests/GraphicalControllerTests.swift
@@ -179,6 +179,7 @@ final class GraphicalControllerTests: XCTestCase {
         c.attach(TestFramebuffer(width: 4, height: 4))
         c.viewResized(pixels: CGSize(width: 500, height: 500))
         c.desktopResized(width: 500, height: 500)
+        c.tick(now: 0) // iOS: the cursor's first move, to the middle
         inputs = []
         c.optionScroll(panX: 5, panY: 6, scrollX: -5, scrollY: -6, at: 1)
         XCTAssertEqual(inputs, [.scroll(dx: -5, dy: -6)])
@@ -191,4 +192,208 @@ final class GraphicalControllerTests: XCTestCase {
         XCTAssertTrue(inputs.isEmpty)
         XCTAssertNotEqual(c.geometry.frame, before)
     }
+
+    // MARK: Keyboard
+
+    private func connected(_ settings: GraphicalSettings = .standard) -> (GraphicalController, FakePasteboard) {
+        let c = controller(settings)
+        let board = FakePasteboard()
+        c.pasteboard = board
+        c.attach(TestFramebuffer(width: 4, height: 4))
+        c.viewResized(pixels: CGSize(width: 500, height: 500))
+        c.desktopResized(width: 500, height: 500)
+        c.live = true
+        c.tick(now: 0) // iOS: the cursor's first move, to the middle
+        inputs = []
+        return (c, board)
+    }
+
+    func testFocusCapturesKeysAndLosingItLetsThemGo() {
+        let (c, _) = connected()
+        var started = 0
+        c.onCaptureStarted = { started += 1 }
+        XCTAssertFalse(c.capturing)
+        c.focusChanged(true)
+        XCTAssertTrue(c.capturing)
+        XCTAssertEqual(started, 1)
+        c.macKey(code: 0x37, kind: .flagsChanged, flags: 1 << 20) // ⌘ down
+        c.macKey(code: 0x00, kind: .down, flags: 1 << 20) // A
+        c.focusChanged(false)
+        XCTAssertFalse(c.capturing)
+        XCTAssertEqual(inputs, [
+            .key(usage: HIDUsage.leftGUI, down: true), .key(usage: HIDUsage.a, down: true),
+            .key(usage: HIDUsage.a, down: false), .key(usage: HIDUsage.leftGUI, down: false),
+        ])
+    }
+
+    func testMacModifierFlagsBecomePressesAndReleases() {
+        let (c, _) = connected()
+        let shift: UInt = 1 << 17
+        c.macKey(code: 0x38, kind: .flagsChanged, flags: shift) // left ⇧ down
+        c.macKey(code: 0x3C, kind: .flagsChanged, flags: shift) // right ⇧ down
+        c.macKey(code: 0x38, kind: .flagsChanged, flags: shift) // left up, right still held
+        c.macKey(code: 0x3C, kind: .flagsChanged, flags: 0) // right up
+        c.macKey(code: 0x39, kind: .flagsChanged, flags: 1 << 16) // Caps Lock
+        XCTAssertEqual(inputs, [
+            .key(usage: HIDUsage.leftShift, down: true), .key(usage: HIDUsage.rightShift, down: true),
+            .key(usage: HIDUsage.leftShift, down: false), .key(usage: HIDUsage.rightShift, down: false),
+            .key(usage: HIDUsage.capsLock, down: true), .key(usage: HIDUsage.capsLock, down: false),
+        ])
+    }
+
+    func testViewOnlyCapturesNothing() {
+        var settings = GraphicalSettings.standard
+        settings.viewOnly = true
+        let (c, board) = connected(settings)
+        board.text = "secret"
+        var sent: [String] = []
+        c.onClipboard = { sent.append($0) }
+        c.focusChanged(true)
+        XCTAssertFalse(c.capturing)
+        c.pasteToRemote("x")
+        c.remoteClipboard("from the remote", isFront: true)
+        XCTAssertTrue(sent.isEmpty)
+        XCTAssertEqual(board.text, "secret")
+    }
+
+    func testSoftwareKeyboardTextAndKeysTakeTheStickyModifiers() {
+        let (c, _) = connected()
+        c.type("a")
+        c.sticky.control = .latched
+        c.type("c")
+        c.tapKey(HIDUsage.deleteBackward)
+        c.extraKey(.left)
+        XCTAssertEqual(inputs, [
+            .text(text: "a"),
+            .key(usage: HIDUsage.leftControl, down: true), .text(text: "c"),
+            .key(usage: HIDUsage.leftControl, down: false),
+            .key(usage: HIDUsage.deleteBackward, down: true), .key(usage: HIDUsage.deleteBackward, down: false),
+            .key(usage: HIDUsage.left, down: true), .key(usage: HIDUsage.left, down: false),
+        ])
+    }
+
+    // MARK: Clipboard
+
+    func testTheMacSendsThePasteboardOnFocusAndWhenItChanges() {
+        let (c, board) = connected()
+        var sent: [String] = []
+        c.onClipboard = { sent.append($0) }
+        board.text = "one"
+        c.tick(now: 1)
+        XCTAssertTrue(sent.isEmpty, "not without focus")
+        c.focusChanged(true)
+        if ClipboardSync.platform.automatic {
+            XCTAssertEqual(sent, ["one"])
+            c.tick(now: 2)
+            XCTAssertEqual(sent, ["one"], "unchanged")
+            board.text = "two"
+            c.tick(now: 3)
+            XCTAssertEqual(sent, ["one", "two"])
+            c.remoteClipboard("three", isFront: false)
+            XCTAssertEqual(board.text, "three")
+            c.tick(now: 4)
+            XCTAssertEqual(sent, ["one", "two"], "the remote's text isn't echoed")
+        } else {
+            XCTAssertTrue(sent.isEmpty, "iOS sends only on request")
+        }
+        c.pasteToRemote("asked")
+        XCTAssertEqual(sent.last, "asked")
+    }
+
+    func testCommandVPastesThenSendsTheShortcut() {
+        let (c, board) = connected()
+        board.text = "copied"
+        var sent: [String] = []
+        c.onClipboard = { sent.append($0) }
+        c.key(HIDUsage.leftGUI, down: true)
+        inputs = []
+        c.pasteFromKeyboard()
+        XCTAssertEqual(sent, ["copied"])
+        XCTAssertEqual(inputs, [.key(usage: HIDUsage.v, down: true), .key(usage: HIDUsage.v, down: false)],
+                       "⌘ is already held")
+        c.key(HIDUsage.leftGUI, down: false)
+        inputs = []
+        c.pasteFromKeyboard()
+        XCTAssertEqual(inputs.first, .key(usage: HIDUsage.leftGUI, down: true), "otherwise ⌘ is pressed too")
+        XCTAssertEqual(inputs.count, 4)
+    }
+
+    // MARK: Touch
+
+    func testAQueuedMoveWaitsForTheTickOrANewerMove() {
+        var throttle = PointerThrottle()
+        throttle.queue(PixelPoint(x: 1, y: 2))
+        XCTAssertEqual(throttle.due(at: 0), PixelPoint(x: 1, y: 2))
+        throttle.queue(PixelPoint(x: 3, y: 4))
+        XCTAssertEqual(throttle.move(to: PixelPoint(x: 5, y: 6), at: 1), PixelPoint(x: 5, y: 6),
+                       "a real move replaces it at once")
+        XCTAssertNil(throttle.flush(at: 1))
+    }
+
+    func testTrackpadMovesTheCursorRelativelyAndTapsClickThere() {
+        let (c, _) = connected()
+        c.viewResized(pixels: CGSize(width: 250, height: 250)) // scale 0.5
+        c.trackpadMoved(dx: 5, dy: 10, dt: 0.1, pointScale: 2, at: 10) // slow: 1:1, 10 by 20 view px
+        XCTAssertEqual(c.pointer, PixelPoint(x: 270, y: 290), "from the middle (iOS shows the cursor there)")
+        c.trackpadMoved(dx: -1000, dy: 0, dt: 0.1, pointScale: 2, at: 11)
+        XCTAssertEqual(c.pointer?.x, 0, "clamped to the desktop")
+        inputs = []
+        c.touchTap(at: CGPoint(x: 200, y: 200), button: .right, pointScale: 2, at: 12)
+        XCTAssertEqual(inputs, [.button(button: .right, down: true), .button(button: .right, down: false)],
+                       "where the cursor is, not the finger")
+    }
+
+    func testDirectTouchClicksAndDragsWhereTheFingerIs() {
+        let (c, _) = connected()
+        c.touchMode = .direct
+        c.touchTap(at: CGPoint(x: 100, y: 50), button: .left, pointScale: 2, at: 10)
+        c.touchPress(down: true, at: CGPoint(x: 10, y: 10), now: 11)
+        c.touchDragged(to: CGPoint(x: 30, y: 10), dx: 99, dy: 99, dt: 0.1, pointScale: 2, at: 12)
+        c.touchPress(down: false, at: CGPoint(x: 30, y: 10), now: 13)
+        XCTAssertEqual(inputs, [
+            .pointerMove(x: 100, y: 50), .button(button: .left, down: true), .button(button: .left, down: false),
+            .pointerMove(x: 10, y: 10), .button(button: .left, down: true),
+            .pointerMove(x: 30, y: 10), .button(button: .left, down: false),
+        ])
+    }
+
+    func testOneFingerPansInDirectTouchAndTwoFingersScroll() {
+        let (c, _) = connected()
+        c.mode = .actualSize
+        c.desktopResized(width: 1000, height: 1000)
+        c.touchMode = .direct
+        inputs = []
+        let before = c.geometry.frame
+        c.oneFingerDrag(dx: 10, dy: 0, dt: 0.1, pointScale: 2, at: 1)
+        XCTAssertEqual(c.geometry.frame.minX, before.minX + 20)
+        XCTAssertTrue(inputs.isEmpty)
+        c.scroll(dx: 0, dy: 15, at: 2)
+        XCTAssertEqual(inputs, [.scroll(dx: 0, dy: 15)])
+    }
+
+    func testTheTrackpadCursorPansAZoomedDesktopAtTheEdge() {
+        let (c, _) = connected()
+        c.mode = .actualSize
+        c.desktopResized(width: 1000, height: 1000) // the view shows 250...750
+        c.pointerMoved(to: CGPoint(x: 250, y: 250), at: 1) // desktop (500, 500)
+        let before = c.geometry.frame
+        c.trackpadMoved(dx: 230, dy: 0, dt: 10, pointScale: 1, at: 2) // slowly to view x 480, inside the margin
+        XCTAssertEqual(c.pointer, PixelPoint(x: 730, y: 500))
+        XCTAssertEqual(c.geometry.frame.minX, before.minX - 20, "panned so the cursor is 40 px in")
+    }
+}
+
+/// A pasteboard the tests own.
+@MainActor
+final class FakePasteboard: PasteboardAccess {
+    private(set) var changeCount = 0
+    var text: String? {
+        didSet { changeCount += 1 }
+    }
+
+    var string: String? { text }
+
+    func setString(_ text: String) {
+        self.text = text
+    }
 }
```

- [ ] **Step 5: Gate and commit.**

Run: the app gate.
Expected: both builds clean; macOS unit tests **114**, 2 skipped.

The controller has iOS-only paths (the trackpad cursor appearing in the middle, its first move queued for the next tick) that the macOS run doesn't reach, so also run the unit tests on the iPhone simulator, in the background:

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

Expected: the same tests pass there, 2 skipped.

```bash
git add app
git commit -m "feat(app): keyboard capture, touch input and clipboard sync for remote screens"
```

---

### Task 4: Tabs and the toolbar

**Files:**
- Modify: `app/Halo/Sessions/SessionTab.swift`, `SessionStore.swift`, `SessionContentView.swift`
- Modify: `app/Halo/Graphics/SessionToolbar.swift`
- Modify: `app/HaloTests/SessionStoreTests.swift`

**Interfaces:**
- **Consumes:** Task 3's controller API and `FakePasteboard`.
- **Produces:**
  - `SessionTab`: `sendsClipboard`, `touchMode` (forwarded to the controller), `keyboardHint`, `hasKeyboard`, `isFront: () -> Bool` (the store sets it); `.clipboard(text)` events go to `GraphicalController.remoteClipboard`.
  - `SessionStore.connect` refreshes `sendsClipboard`; `makeTab` sets `isFront` (selected, and on iOS the app active).
  - `KeyboardHint` (Mac) over the screen for 3 s when keys start going to the remote.
  - Toolbar views `SendKeysMenu`, `PasteToRemoteButton`, `KeyboardButton` and `TouchModeButton` (iOS), shown unless view-only; accessibility ids `sendKeys`, `pasteToRemote`, `keyboardButton` (value `shown`/`hidden`), `touchMode` (value `Trackpad`/`Direct Touch`); `displayMode` gains the mode's title as its value.

- [ ] **Step 1: The tab and the store.** Apply:

```diff
diff --git a/app/Halo/Sessions/SessionContentView.swift b/app/Halo/Sessions/SessionContentView.swift
index 0459295..47fefa8 100644
--- a/app/Halo/Sessions/SessionContentView.swift
+++ b/app/Halo/Sessions/SessionContentView.swift
@@ -24,13 +24,24 @@ struct SessionContentView: View {
             }
         }
         .overlay(alignment: .top) {
-            if let notice = tab.notice {
-                NoticeBanner(message: notice) { tab.notice = nil }
-                    // Notices are informational: they fade after a while.
-                    .task(id: notice) {
-                        try? await Task.sleep(for: .seconds(10))
-                        if tab.notice == notice { tab.notice = nil }
-                    }
+            VStack(spacing: 0) {
+                #if os(macOS)
+                if tab.keyboardHint {
+                    KeyboardHint(host: tab.hostName)
+                        .task {
+                            try? await Task.sleep(for: .seconds(3))
+                            tab.keyboardHint = false
+                        }
+                }
+                #endif
+                if let notice = tab.notice {
+                    NoticeBanner(message: notice) { tab.notice = nil }
+                        // Notices are informational: they fade after a while.
+                        .task(id: notice) {
+                            try? await Task.sleep(for: .seconds(10))
+                            if tab.notice == notice { tab.notice = nil }
+                        }
+                }
             }
         }
         .background(Color(white: colorScheme == .dark ? 0.12 : 1))
@@ -105,6 +116,22 @@ struct SessionStatusOverlay: View {
     }
 }
 
+/// Mac: shown for a few seconds when keys start going to the remote screen.
+struct KeyboardHint: View {
+    let host: String
+
+    var body: some View {
+        Label("Keys go to \(host). Press ⌃⌥⌘ together to use them in Halo.", systemImage: "keyboard")
+            .font(.callout)
+            .padding(.horizontal, 12)
+            .padding(.vertical, 8)
+            .background(.regularMaterial, in: Capsule())
+            .padding(8)
+            .allowsHitTesting(false)
+            .accessibilityIdentifier("keyboardHint")
+    }
+}
+
 /// A dismissible line over the terminal, for `SessionEvent.notice`.
 struct NoticeBanner: View {
     let message: String
diff --git a/app/Halo/Sessions/SessionStore.swift b/app/Halo/Sessions/SessionStore.swift
index e8c2a82..15ee99a 100644
--- a/app/Halo/Sessions/SessionStore.swift
+++ b/app/Halo/Sessions/SessionStore.swift
@@ -109,6 +109,7 @@ final class SessionStore {
                 let settings = GraphicalSettings(model: model)
                 graphics.update(settings: settings)
                 tab.viewOnly = settings.viewOnly
+                tab.sendsClipboard = settings.clipboard
                 tab.attach(.graphical(try core.openGraphical(endpointId: tab.endpointId)))
             } else if let terminal = tab.terminal {
                 terminal.update(appearance: TerminalAppearance(model: model))
@@ -139,6 +140,14 @@ final class SessionStore {
             guard let self, let tab, tab.id != self.selectedId else { return }
             tab.bell = true
         }
+        tab.isFront = { [weak self, weak tab] in
+            guard let self, let tab, tab.id == self.selectedId else { return false }
+            #if os(iOS)
+            return UIApplication.shared.applicationState == .active
+            #else
+            return true
+            #endif
+        }
         return tab
     }
 
diff --git a/app/Halo/Sessions/SessionTab.swift b/app/Halo/Sessions/SessionTab.swift
index 2bfe6b1..d0c43ff 100644
--- a/app/Halo/Sessions/SessionTab.swift
+++ b/app/Halo/Sessions/SessionTab.swift
@@ -30,6 +30,16 @@ final class SessionTab: Identifiable {
     }
     /// Graphical tabs: the VNC connection is view-only (the toolbar shows a lock).
     var viewOnly = false
+    /// Graphical tabs: the connection's clipboard setting (Paste to Remote shows when on).
+    var sendsClipboard = true
+    /// Graphical tabs on iPhone and iPad: trackpad or direct touch (the toolbar switches it).
+    var touchMode: TouchMode = .trackpad {
+        didSet { graphics?.touchMode = touchMode }
+    }
+    /// Mac: keys just started going to the remote; the view says how to get them back.
+    var keyboardHint = false
+    /// Graphical tabs: the screen has the keyboard (iOS: the software keyboard is up).
+    var hasKeyboard = false
 
     /// SSH tabs.
     @ObservationIgnored let terminal: TerminalController?
@@ -39,6 +49,8 @@ final class SessionTab: Identifiable {
     @ObservationIgnored private var pump: Task<Void, Never>?
     /// The store decides whether a bell marks the tab (only when it isn't selected).
     @ObservationIgnored var onBell: (() -> Void)?
+    /// Whether the tab is the one on screen (iOS takes the remote's clipboard only then).
+    @ObservationIgnored var isFront: () -> Bool = { true }
 
     var title: String { "\(hostName) · \(protocolTitle)" }
 
@@ -80,11 +92,15 @@ final class SessionTab: Identifiable {
         protocolTitle = tag.title
         displayMode = settings.scaling
         viewOnly = settings.viewOnly
+        sendsClipboard = settings.clipboard
         terminal = nil
         let graphics = GraphicalController(settings: settings)
         self.graphics = graphics
         graphics.onInput = { [weak self] event in self?.graphical?.input(event: event) }
         graphics.onRequestSize = { [weak self] w, h in self?.graphical?.requestSize(width: w, height: h) }
+        graphics.onClipboard = { [weak self] text in self?.graphical?.sendClipboard(text: text) }
+        graphics.onCaptureStarted = { [weak self] in self?.keyboardHint = true }
+        graphics.onKeyboardChanged = { [weak self] focused in self?.hasKeyboard = focused }
     }
 
     private var ssh: SshSession? {
@@ -157,8 +173,8 @@ final class SessionTab: Identifiable {
             // An empty shape hides the cursor.
             graphics?.setCursor(RemoteCursor(width: width, height: height, hotspotX: hotspotX,
                                              hotspotY: hotspotY, rgba: rgba))
-        case .clipboard:
-            break // Clipboard sync comes with Plan D3.
+        case .clipboard(let text):
+            graphics?.remoteClipboard(text, isFront: isFront())
         case .bell:
             onBell?()
         case .closed(let reason):
```

- [ ] **Step 2: The toolbar.** Apply:

```diff
diff --git a/app/Halo/Graphics/SessionToolbar.swift b/app/Halo/Graphics/SessionToolbar.swift
index 2df985e..548ef70 100644
--- a/app/Halo/Graphics/SessionToolbar.swift
+++ b/app/Halo/Graphics/SessionToolbar.swift
@@ -4,13 +4,22 @@ import AppKit
 #endif
 
 /// The graphical session's controls: display mode (with Save as Connection
-/// Default), full screen and the view-only lock. Send keys, Paste to remote,
-/// and the keyboard and trackpad buttons join them in Plan D3.
+/// Default), Send Keys, Paste to Remote, the keyboard and trackpad/touch
+/// buttons (iOS), full screen and the view-only lock. A view-only session
+/// gets no input controls.
 struct SessionToolbarItems: View {
     let tab: SessionTab
 
     var body: some View {
         DisplayModeMenu(tab: tab)
+        if !tab.viewOnly {
+            SendKeysMenu(tab: tab)
+            if tab.sendsClipboard { PasteToRemoteButton(tab: tab) }
+            #if os(iOS)
+            KeyboardButton(tab: tab)
+            TouchModeButton(tab: tab)
+            #endif
+        }
         FullScreenButton()
         if tab.viewOnly {
             Image(systemName: "lock.fill")
@@ -22,6 +31,76 @@ struct SessionToolbarItems: View {
     }
 }
 
+/// Shortcuts the local system keeps for itself, sent to the remote.
+struct SendKeysMenu: View {
+    let tab: SessionTab
+
+    var body: some View {
+        Menu {
+            ForEach(KeyCombo.sendKeys) { combo in
+                Button(combo.title) { tab.graphics?.send(combo) }
+            }
+            Menu("Function Keys") {
+                ForEach(KeyCombo.functionKeys) { combo in
+                    Button(combo.title) { tab.graphics?.send(combo) }
+                }
+            }
+        } label: {
+            Label("Send Keys", systemImage: "command")
+        }
+        .help("Send Keys")
+        .accessibilityIdentifier("sendKeys")
+    }
+}
+
+/// Sends the pasteboard's text to the remote clipboard. A system paste
+/// button, so iOS doesn't ask before Halo reads the pasteboard.
+struct PasteToRemoteButton: View {
+    let tab: SessionTab
+
+    var body: some View {
+        PasteButton(payloadType: String.self) { strings in
+            let text = strings.joined(separator: "\n")
+            Task { @MainActor in tab.graphics?.pasteToRemote(text) }
+        }
+        .help("Paste to Remote")
+        .accessibilityIdentifier("pasteToRemote")
+    }
+}
+
+#if os(iOS)
+/// Shows or hides the software keyboard (and its extra keys).
+struct KeyboardButton: View {
+    let tab: SessionTab
+
+    var body: some View {
+        Button {
+            tab.graphics?.toggleKeyboard()
+        } label: {
+            Label("Keyboard", systemImage: tab.hasKeyboard ? "keyboard.chevron.compact.down" : "keyboard")
+        }
+        .accessibilityValue(tab.hasKeyboard ? "shown" : "hidden")
+        .accessibilityIdentifier("keyboardButton")
+    }
+}
+
+/// Switches between trackpad and direct touch.
+struct TouchModeButton: View {
+    @Bindable var tab: SessionTab
+
+    var body: some View {
+        Button {
+            tab.touchMode = tab.touchMode == .trackpad ? .direct : .trackpad
+        } label: {
+            Label(tab.touchMode.title, systemImage: tab.touchMode == .trackpad
+                  ? "rectangle.and.hand.point.up.left" : "hand.point.up.left")
+        }
+        .accessibilityValue(tab.touchMode.title)
+        .accessibilityIdentifier("touchMode")
+    }
+}
+#endif
+
 struct DisplayModeMenu: View {
     @Environment(SessionStore.self) private var sessions
     @Environment(LibraryStore.self) private var library
@@ -42,6 +121,7 @@ struct DisplayModeMenu: View {
             Label("Display", systemImage: tab.displayMode == .smartSizing
                   ? "arrow.down.right.and.arrow.up.left" : "1.magnifyingglass")
         }
+        .accessibilityValue(tab.displayMode.title)
         .accessibilityIdentifier("displayMode")
     }
 }
```

- [ ] **Step 3: Tests.** Apply:

```diff
diff --git a/app/HaloTests/SessionStoreTests.swift b/app/HaloTests/SessionStoreTests.swift
index e1c00dd..fb924af 100644
--- a/app/HaloTests/SessionStoreTests.swift
+++ b/app/HaloTests/SessionStoreTests.swift
@@ -150,6 +150,25 @@ final class SessionStoreTests: XCTestCase {
         XCTAssertEqual(tab.prompt?.id, 7)
     }
 
+    func testTheRemoteClipboardReachesThePasteboard() async throws {
+        let f = try await fixture()
+        let (host, endpoint) = try computer("vnc", port: 9, protocol: .vnc, in: f)
+        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
+        let back = try XCTUnwrap(f.sessions.selected)
+        f.sessions.open(host: host, endpoint: endpoint, library: f.library, newTab: true)
+        XCTAssertFalse(back.isFront())
+        XCTAssertTrue(try XCTUnwrap(f.sessions.selected).isFront())
+
+        let board = FakePasteboard()
+        try XCTUnwrap(back.graphics).pasteboard = board
+        back.apply(.clipboard(text: "copied"))
+        XCTAssertEqual(board.text, ClipboardSync.platform.automatic ? "copied" : nil,
+                       "iOS takes it only for the tab in front")
+        f.sessions.select(back)
+        back.apply(.clipboard(text: "again"))
+        XCTAssertEqual(board.text, "again")
+    }
+
     func testTheDisplayModeCanBecomeTheConnectionsDefault() async throws {
         let f = try await fixture()
         let (host, endpoint) = try computer("vnc", port: 9, protocol: .vnc, in: f)
@@ -158,6 +177,7 @@ final class SessionStoreTests: XCTestCase {
         f.sessions.open(host: host, endpoint: endpoint, library: f.library)
         let tab = try XCTUnwrap(f.sessions.selected)
         XCTAssertTrue(tab.viewOnly, "the toolbar shows the lock")
+        XCTAssertTrue(tab.sendsClipboard, "the clipboard setting is on by default")
         XCTAssertEqual(tab.displayMode, .smartSizing)
         tab.displayMode = .actualSize
         XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target)).scaling, .smartSizing,
```

- [ ] **Step 4: Gate and commit.**

Run: the app gate.
Expected: both builds clean; macOS unit tests **115**, 2 skipped.

```bash
git add app
git commit -m "feat(app): Send Keys, Paste to Remote, keyboard and touch buttons; remote clipboard to the pasteboard"
```

---

### Task 5: UI tests against `test-vncd`, CI, and the manual checklist

**Files:**
- Modify: `app/HaloUITests/UITestSupport.swift`, `app/HaloUITests/SessionFlowTests.swift`, `.gitea/workflows/ci.yml`
- Create: `app/HaloUITests/ScreenFlowTests.swift`, `docs/superpowers/2026-10-27-vnc-manual-checklist.md`

**Interfaces:**
- **Consumes:** the accessibility ids from Task 4, `test-vncd`'s log port from Task 1, and these existing ids: `protocol-ssh` and `protocol-screenSharing` (New Computer's switches), `link-Screen Sharing (default)`, `input-port`, `insecureContinue`, `promptUser`, `promptSecret`, `promptSave`, `promptConnect`, `tab-<name>`, `graphicalSession`, `sessionToolbar`, `displayMode`.
- **Produces:** `TestServer.vncIsRunning`, `TestServer.vncLog() -> [String]`, `TestServer.waitForVncLog(timeout:_:) -> Bool`; `XCTestCase.addScreenSharingComputer(_:in:)`, `connectScreenFirstTime(_:save:in:)`, `waitUntilConnected(_:in:)` (iOS).

- [ ] **Step 1: Test support.** Apply:

```diff
diff --git a/app/HaloUITests/UITestSupport.swift b/app/HaloUITests/UITestSupport.swift
index 835b42d..e8c6541 100644
--- a/app/HaloUITests/UITestSupport.swift
+++ b/app/HaloUITests/UITestSupport.swift
@@ -76,20 +76,124 @@ extension XCUIElement {
     }
 }
 
-/// `test-sshd` (from `crates/ssh-testserver`) on 127.0.0.1:2222. The simulator shares the Mac's network.
+/// `test-sshd` (from `crates/ssh-testserver`) on 127.0.0.1:2222, and `test-vncd`
+/// (from `crates/vnc-testserver`) on 127.0.0.1:5959 with its log on 5960.
+/// The simulator shares the Mac's network.
 enum TestServer {
-    static var isRunning: Bool {
+    static var isRunning: Bool { portOpen(2222) }
+    static var vncIsRunning: Bool { portOpen(5959) }
+
+    private static func connected(to port: UInt16) -> Int32? {
         let fd = socket(AF_INET, SOCK_STREAM, 0)
-        guard fd >= 0 else { return false }
-        defer { close(fd) }
+        guard fd >= 0 else { return nil }
         var addr = sockaddr_in()
         addr.sin_family = sa_family_t(AF_INET)
-        addr.sin_port = UInt16(2222).bigEndian
+        addr.sin_port = port.bigEndian
         addr.sin_addr.s_addr = inet_addr("127.0.0.1")
-        return withUnsafePointer(to: &addr) {
+        let ok = withUnsafePointer(to: &addr) {
             $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                 connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) == 0
             }
         }
+        if ok { return fd }
+        close(fd)
+        return nil
+    }
+
+    static func portOpen(_ port: UInt16) -> Bool {
+        guard let fd = connected(to: port) else { return false }
+        close(fd)
+        return true
+    }
+
+    /// What `test-vncd` has received so far: `key <1|0> <keysym hex>`,
+    /// `ptr <mask> <x> <y>` and `cut <text>` lines (its log port sends them and closes).
+    static func vncLog() -> [String] {
+        guard let fd = connected(to: 5960) else { return [] }
+        defer { close(fd) }
+        var data = Data()
+        var buffer = [UInt8](repeating: 0, count: 4096)
+        while true {
+            let n = read(fd, &buffer, buffer.count)
+            if n <= 0 { break }
+            data.append(contentsOf: buffer[0..<n])
+        }
+        return String(decoding: data, as: UTF8.self).split(separator: "\n").map(String.init)
+    }
+
+    /// Waits until `test-vncd`'s log passes `check`.
+    static func waitForVncLog(timeout: TimeInterval = 10, _ check: ([String]) -> Bool) -> Bool {
+        let deadline = Date().addingTimeInterval(timeout)
+        repeat {
+            if check(vncLog()) { return true }
+            Thread.sleep(forTimeInterval: 0.25)
+        } while Date() < deadline
+        return false
+    }
+}
+
+#if os(iOS)
+extension XCTestCase {
+    /// Adds a computer at 127.0.0.1 with one connection, Screen Sharing on
+    /// port 5959 (`test-vncd`).
+    @MainActor
+    func addScreenSharingComputer(_ name: String, in app: XCUIApplication) {
+        app.buttons["addMenu"].tap()
+        app.buttons["newComputer"].tap()
+        let n = app.textFields["newComputerName"]
+        XCTAssertTrue(n.waitForExistence(timeout: 5))
+        n.tap(); n.typeText(name)
+        let a = app.textFields["newComputerAddress"]
+        a.tap(); a.typeText("127.0.0.1")
+        app.switches["protocol-ssh"].switches.firstMatch.tap()
+        app.switches["protocol-screenSharing"].switches.firstMatch.tap()
+        app.buttons["createComputer"].tap()
+        let row = app.buttons["node-\(name)"]
+        XCTAssertTrue(row.waitForExistence(timeout: 5))
+        row.swipeLeft()
+        app.buttons["edit-\(name)"].tap()
+        let link = app.buttons["link-Screen Sharing (default)"]
+        link.scrollIntoView(in: app)
+        link.tap()
+        let port = app.textFields["input-port"]
+        XCTAssertTrue(port.waitForExistence(timeout: 5))
+        port.tap()
+        port.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 6) + "5959")
+        // Number pad has no Return: commit by moving focus to another field.
+        let other = app.textFields.allElementsBoundByIndex.first { $0.identifier != "input-port" && $0.exists && $0.isHittable }
+        other?.tap()
+        app.navigationBars.buttons.element(boundBy: 0).tap()
+        app.navigationBars.buttons.element(boundBy: 0).tap()
+        XCTAssertTrue(row.waitForExistence(timeout: 5))
+    }
+
+    /// Taps a Screen Sharing computer, accepts "isn't encrypted" and signs in.
+    @MainActor
+    func connectScreenFirstTime(_ name: String, save: Bool, in app: XCUIApplication) {
+        app.buttons["node-\(name)"].tap()
+        let insecure = app.buttons["insecureContinue"]
+        XCTAssertTrue(insecure.waitForExistence(timeout: 10), app.debugDescription)
+        insecure.tap()
+        let user = app.textFields["promptUser"]
+        XCTAssertTrue(user.waitForExistence(timeout: 10))
+        user.tap(); user.typeText("halo")
+        let secret = app.secureTextFields["promptSecret"]
+        secret.tap(); secret.typeText("halo-test")
+        if save {
+            let toggle = app.switches["promptSave"]
+            toggle.switches.firstMatch.tap()
+            XCTAssertEqual(toggle.value as? String, "1", "Save should be on")
+        }
+        app.buttons["promptConnect"].tap()
+        waitUntilConnected(name, in: app)
+    }
+
+    @MainActor
+    func waitUntilConnected(_ name: String, in app: XCUIApplication) {
+        let tab = app.descendants(matching: .any)["tab-\(name)"]
+        XCTAssertTrue(tab.waitForExistence(timeout: 10))
+        expectation(for: NSPredicate(format: "value == 'connected'"), evaluatedWith: tab)
+        waitForExpectations(timeout: 15)
     }
 }
+#endif
```

- [ ] **Step 2: The tests.**

**Create `app/HaloUITests/ScreenFlowTests.swift`:**

```swift
import XCTest

/// Screen Sharing on iPhone, against `test-vncd` on 127.0.0.1:5959 (user
/// `halo`, password `halo-test`), whose log port shows what reached it. CI
/// starts the server; these skip when it isn't running.
final class ScreenFlowTests: XCTestCase {
    #if os(iOS)
    @MainActor
    func testSignInIsSavedAndTheEncryptionWarningIsAskedOnce() throws {
        try XCTSkipUnless(TestServer.vncIsRunning, "test-vncd isn't listening on 127.0.0.1:5959")
        let app = XCUIApplication.freshUnlocked()
        addScreenSharingComputer("mac", in: app)
        connectScreenFirstTime("mac", save: true, in: app)
        XCTAssertTrue(app.descendants(matching: .any)["graphicalSession"].exists)
        XCTAssertTrue(app.descendants(matching: .any)["sessionToolbar"].exists)

        // Close the tab and connect again: nothing is asked.
        let tab = app.descendants(matching: .any)["tab-mac"]
        tab.press(forDuration: 1.0)
        app.buttons["Close"].tap()
        let confirm = app.buttons["confirmCloseTab"].firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 5))
        confirm.tap()
        let row = app.buttons["node-mac"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.tap()
        waitUntilConnected("mac", in: app)
        XCTAssertFalse(app.buttons["insecureContinue"].exists)
        XCTAssertFalse(app.textFields["promptUser"].exists)
    }

    @MainActor
    func testDisplayModeKeysAndPasteReachTheRemote() throws {
        try XCTSkipUnless(TestServer.vncIsRunning, "test-vncd isn't listening on 127.0.0.1:5959")
        let app = XCUIApplication.freshUnlocked()
        addScreenSharingComputer("mac", in: app)
        connectScreenFirstTime("mac", save: false, in: app)

        let display = app.buttons["displayMode"]
        XCTAssertEqual(display.value as? String, "Smart Sizing")
        display.tap()
        // The menu's item, not the picker's hidden copy.
        app.buttons.matching(identifier: "Actual Size").allElementsBoundByIndex.first { $0.isHittable }?.tap()
        XCTAssertEqual(display.value as? String, "Actual Size")

        // The keyboard button shows and hides the keyboard. (The Simulator passes
        // the Mac's keyboard through as a hardware one, which the screen takes on
        // connecting, so it may already be shown.)
        let keyboard = app.buttons["keyboardButton"]
        let before = keyboard.value as? String
        keyboard.tap()
        XCTAssertNotEqual(keyboard.value as? String, before)
        keyboard.tap()
        XCTAssertEqual(keyboard.value as? String, before)

        // Send Keys: ⌘Tab reaches the remote.
        app.buttons["sendKeys"].tap()
        app.buttons["⌘Tab"].tap()
        let commandTab = ["key 1 ffeb", "key 1 ff09", "key 0 ff09", "key 0 ffeb"]
        XCTAssertTrue(TestServer.waitForVncLog { $0.filter { $0.hasPrefix("key") }.suffix(4) == commandTab[...] },
                      "\(TestServer.vncLog().suffix(8))")

        // Paste to Remote sends the pasteboard's text.
        let text = "halo-\(UUID().uuidString.prefix(8))"
        UIPasteboard.general.string = text
        app.buttons["pasteToRemote"].tap()
        XCTAssertTrue(TestServer.waitForVncLog { $0.contains("cut \(text)") })
    }

    @MainActor
    func testTrackpadAndDirectTouchClick() throws {
        try XCTSkipUnless(TestServer.vncIsRunning, "test-vncd isn't listening on 127.0.0.1:5959")
        let app = XCUIApplication.freshUnlocked()
        addScreenSharingComputer("mac", in: app)
        connectScreenFirstTime("mac", save: false, in: app)
        let screen = app.descendants(matching: .any)["graphicalSession"]
        /// Taps the screen and returns where the remote saw the click.
        func click(at x: CGFloat, _ y: CGFloat) -> String? {
            let clicks = { TestServer.vncLog().filter { $0.hasPrefix("ptr 1 ") } }
            let before = clicks().count
            screen.coordinate(withNormalizedOffset: CGVector(dx: x, dy: y)).tap()
            XCTAssertTrue(TestServer.waitForVncLog { $0.filter { $0.hasPrefix("ptr 1 ") }.count > before })
            return clicks().last
        }

        // Trackpad (the default): taps click where the cursor is, wherever the finger is.
        let first = click(at: 0.2, 0.3)
        XCTAssertNotNil(first)
        XCTAssertEqual(click(at: 0.7, 0.6), first)

        // Direct touch: where the finger is.
        let mode = app.buttons["touchMode"]
        XCTAssertEqual(mode.value as? String, "Trackpad")
        mode.tap()
        XCTAssertEqual(mode.value as? String, "Direct Touch")
        let left = click(at: 0.2, 0.3)
        let right = click(at: 0.7, 0.6)
        XCTAssertNotEqual(left, right)
        XCTAssertNotEqual(left, first)
    }
    #endif
}
```

Apply:

```diff
diff --git a/app/HaloUITests/SessionFlowTests.swift b/app/HaloUITests/SessionFlowTests.swift
index 50ed7f3..1b542bd 100644
--- a/app/HaloUITests/SessionFlowTests.swift
+++ b/app/HaloUITests/SessionFlowTests.swift
@@ -1,7 +1,8 @@
 import XCTest
 
 /// SSH sessions on iPhone, against `test-sshd` on 127.0.0.1:2222 (user `halo`,
-/// password `halo-test`). CI starts the server; these skip when it isn't running.
+/// password `halo-test`), and one beside a Screen Sharing tab on `test-vncd`.
+/// CI starts the servers; these skip when they aren't running.
 final class SessionFlowTests: XCTestCase {
     #if os(iOS)
     /// Adds a computer at 127.0.0.1 whose SSH connection uses port 2222.
@@ -119,6 +120,41 @@ final class SessionFlowTests: XCTestCase {
         XCTAssertTrue(app.buttons["overlayConnect"].exists)
     }
 
+    @MainActor
+    func testATerminalAndARemoteScreenSideBySideComeBackAfterRelaunch() throws {
+        try XCTSkipUnless(TestServer.isRunning && TestServer.vncIsRunning, "needs test-sshd and test-vncd")
+        let dataName = "uitest-\(UUID().uuidString)"
+        var app = XCUIApplication.freshUnlocked(dataName: dataName)
+        addLocalComputer("term", in: app)
+        connectFirstTime("term", save: false, in: app)
+        app.buttons["backToTree"].tap()
+        XCTAssertTrue(app.buttons["sessionsPill"].waitForExistence(timeout: 5))
+        addScreenSharingComputer("screen", in: app)
+        connectScreenFirstTime("screen", save: false, in: app)
+
+        // Switching between them leaves both connected; the toolbar is the screen's.
+        let term = app.descendants(matching: .any)["tab-term"]
+        let screen = app.descendants(matching: .any)["tab-screen"]
+        term.tap()
+        XCTAssertEqual(term.value as? String, "connected")
+        XCTAssertFalse(app.descendants(matching: .any)["sessionToolbar"].exists)
+        screen.tap()
+        XCTAssertEqual(screen.value as? String, "connected")
+        XCTAssertTrue(app.descendants(matching: .any)["sessionToolbar"].waitForExistence(timeout: 5))
+        app.terminate()
+
+        app = XCUIApplication.relaunchUnlocked(dataName: dataName)
+        let pill = app.buttons["sessionsPill"]
+        XCTAssertTrue(pill.waitForExistence(timeout: 5))
+        XCTAssertEqual(pill.label, "2 sessions")
+        pill.tap()
+        for name in ["term", "screen"] {
+            let tab = app.descendants(matching: .any)["tab-\(name)"]
+            XCTAssertTrue(tab.waitForExistence(timeout: 5))
+            XCTAssertEqual(tab.value as? String, "not connected")
+        }
+    }
+
     @MainActor
     func testGeneratedKeyShowsItsPublicKey() throws {
         let app = XCUIApplication.freshUnlocked()
```

- [ ] **Step 3: Run them.** Build and start both test servers (Global Constraints), regenerate the project, then in the background:

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -only-testing:HaloUITests/ScreenFlowTests -only-testing:HaloUITests/SessionFlowTests -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

Expected: 7 tests, all passing: `ScreenFlowTests`' three and `SessionFlowTests`' four (three from C2, and `testATerminalAndARemoteScreenSideBySideComeBackAfterRelaunch`). Without the servers, the ones that need them skip.

- [ ] **Step 4: CI starts `test-vncd` beside `test-sshd`.** Apply:

```diff
diff --git a/.gitea/workflows/ci.yml b/.gitea/workflows/ci.yml
index 0db04a7..4b13eff 100644
--- a/.gitea/workflows/ci.yml
+++ b/.gitea/workflows/ci.yml
@@ -46,13 +46,18 @@ jobs:
         run: |
           export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
           cargo build --locked -p halo-ssh-testserver --bin test-sshd -p halo-vnc-testserver --bin test-vncd
-      - name: Start test-sshd
-        # UI and session tests sign in to it on 127.0.0.1:2222 (the simulator shares this network).
+      - name: Start test-sshd and test-vncd
+        # UI and session tests sign in to them (the simulator shares this network): test-sshd on
+        # 127.0.0.1:2222, test-vncd on 127.0.0.1:5959 with the log the UI tests read on 5960.
         run: |
           mkdir -p build
           nohup target/debug/test-sshd --port 2222 > build/test-sshd.log 2>&1 &
-          for i in $(seq 1 40); do nc -z 127.0.0.1 2222 && exit 0; sleep 0.5; done
-          cat build/test-sshd.log; exit 1
+          nohup target/debug/test-vncd --port 5959 > build/test-vncd.log 2>&1 &
+          for i in $(seq 1 40); do
+            nc -z 127.0.0.1 2222 && nc -z 127.0.0.1 5959 && nc -z 127.0.0.1 5960 && exit 0
+            sleep 0.5
+          done
+          cat build/test-sshd.log build/test-vncd.log; exit 1
       - name: Metal Toolchain
         # SwiftTerm compiles a Metal shader. Since Xcode 26 the Metal toolchain is a separate
         # download; install it once on this runner if it's missing.
@@ -74,9 +79,11 @@ jobs:
           -skipPackagePluginValidation
           -resultBundlePath build/ios.xcresult
           CODE_SIGNING_ALLOWED=NO
-      - name: Stop test-sshd
+      - name: Stop the test servers
         if: always()
-        run: pkill -f "test-sshd --port 2222" || true
+        run: |
+          pkill -f "test-sshd --port 2222" || true
+          pkill -f "test-vncd --port 5959" || true
       - uses: actions/upload-artifact@v3
         if: failure()
         with:
```

- [ ] **Step 5: The manual checklist.**

**Create `docs/superpowers/2026-10-27-vnc-manual-checklist.md`:**

```markdown
# VNC and Screen Sharing — manual checklist

Run on real hardware before calling the VNC and Screen Sharing milestone done. Note the device, OS and
result for each. The servers: a Mac with Screen Sharing turned on (System Settings ▸ General ▸ Sharing),
and a Linux VNC server (for example TigerVNC's `x0vncserver` or `x11vnc`), one with ExtendedDesktopSize
and, if possible, one without.

**Result:** not yet run.

**Sign-in and trust**
- [ ] Screen Sharing with "Sign in with" set to the Mac user: the "isn't encrypted" prompt once, then
      user name and password; Save keeps both, and the next connect asks nothing.
- [ ] Screen Sharing with "Sign in with" set to the VNC password, and plain VNC with a password: the
      prompt says the password is at most 8 characters.
- [ ] A VNC server with no password: "doesn't ask for a password" once, then never again.
- [ ] A wrong password: the prompt comes back with the server's reason when it gives one.

**Display**
- [ ] Full-screen video on the Mac at 60 fps; note the CPU use in Instruments (Time Profiler).
- [ ] 1080p on an iPhone; note the CPU use.
- [ ] Resizing the Mac window or rotating the iPhone resizes the remote (with ExtendedDesktopSize);
      without it, Smart Sizing scales.
- [ ] Actual Size: ⌥-scroll pans on the Mac; on iPhone the trackpad cursor pans at the edges, and in
      direct touch one finger pans.
- [ ] Pinch zooms; a two-finger double tap resets the zoom.

**Keyboard (Mac)**
- [ ] Clicking the screen shows the "Press ⌃⌥⌘ together" hint for 3 s; ⌘Q, ⌘W and ⌘H go to the remote, not Halo.
- [ ] Pressing ⌃⌥⌘ together and letting go gives the keyboard back: ⌘W then closes the tab.
- [ ] ⌘Tab away while holding ⌘: the remote doesn't keep ⌘ held when you come back.
- [ ] Send Keys: ⌘Q, ⌘Tab, ⌃⌥Delete, ⌘Space and F1–F12 reach the remote.
- [ ] ⌘C and ⌘V on the remote Mac copy and paste there.

**Touch and keyboard (iPhone and iPad)**
- [ ] Trackpad (the default): one finger moves the cursor, faster flicks move it further; tap clicks;
      two-finger tap right-clicks; long press then drag drags; two fingers scroll the remote.
- [ ] Direct touch: a tap clicks under the finger; long press then drag drags; two fingers scroll.
- [ ] The keyboard button shows the software keyboard with the extra keys row; capitals and symbols
      such as `!` type correctly on the remote Mac; ⌃, ⌥ and ⌘ latch for one key and lock on a
      second tap; ⌘ + C copies on the remote.
- [ ] iPad with a hardware keyboard: keys go to the remote as soon as the screen is in front; the extra
      keys row hides; ⌘V pastes the iPad's clipboard on the remote.
- [ ] iPad with a trackpad or mouse: the pointer moves the remote cursor; clicks and scrolling work.

**Clipboard**
- [ ] Mac: copy on the Mac, then click into the screen: ⌘V on the remote pastes it. Copy on the remote:
      it's on the Mac's pasteboard.
- [ ] iPhone: Paste to Remote sends the iPhone's clipboard without the system's paste prompt; text
      copied on the remote reaches the iPhone's clipboard while its tab is in front.
- [ ] The connection's Clipboard setting off: nothing moves either way, and Paste to Remote is gone.
- [ ] View only (VNC): no input or clipboard is sent, and the toolbar shows the lock and no input buttons.

**Sessions**
- [ ] Wi-Fi to cellular mid-session: the tab shows Reconnecting, then the screen again.
- [ ] Six or more screens open on an iPhone, then a low-memory warning (Simulator ▸ Debug ▸ Simulate
      Memory Warning): background screens redraw when you return to them.
```

- [ ] **Step 6: Gate and commit.** Run the app gate with the servers stopped (macOS unit tests **115**, 2 skipped), then stop the servers if they're still running.

```bash
git add app .gitea docs
git commit -m "test: Screen Sharing UI tests against test-vncd; CI starts test-vncd; manual checklist"
```

---

### Task 6: The spec, and a last full check

**Files:**
- Modify: `docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md`

- [ ] **Step 1: The spec.** Add `## 15. Changes made while planning D3`, listing this plan's "Deviations from the spec" bullets word for word. Apply:

```diff
diff --git a/docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md b/docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md
index 4e1a373..477dfd3 100644
--- a/docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md
+++ b/docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md
@@ -372,3 +372,16 @@ Each plan is written from code that has already been drafted and verified, then
 - **The Swift API record** no longer has line numbers, and now includes `authFailed` and `credentialPrompt`.
 - **The pixel queue is bounded by bytes as well as items.** The reader takes a share of a 64 MiB budget before it allocates a rectangle's pixels or a ZRLE body, and the pixel thread gives it back once the rectangle is drawn. A rectangle bigger than the budget waits for an empty queue, so a hostile server can't make Halo hold more than about one large rectangle beyond the budget.
 - **⌥-scroll pans only when there's something to pan** (Actual size, or zoomed in). Otherwise it goes to the remote as an ordinary scroll.
+
+## 15. Changes made while planning D3
+
+- **⌘Tab stays with macOS.** Halo is sandboxed, and a sandboxed app can't install the event tap that would take ⌘Tab, so it switches apps as usual and Send Keys has it. Every other key, ⌘Q, ⌘W and ⌘H included, reaches the remote through a local event monitor, which sees keys before the menus do.
+- **When keys go to the remote:** only while the screen is connected, has the keyboard and isn't view-only, so ⌘W still closes a tab that isn't connected. Losing the keyboard (another window or app, or ⌃⌥⌘) lets go of every key still held on the remote. ⌃⌥⌘ with another key (⌃⌥⌘Q, say) is a shortcut for the remote, not the escape.
+- **iOS hardware keyboards** get the keyboard when a connected screen comes to the front; the software keyboard waits for the toolbar's keyboard button. ⌘V on a hardware keyboard sends the pasteboard, then ⌘V.
+- **Fingers on iOS:** two fingers scroll the remote in both touch modes, replacing D2's two-finger panning. Trackpad mode pans a zoomed or actual-size desktop when the cursor nears an edge; direct touch pans it with one finger. The trackpad cursor starts in the middle of the screen.
+- **iPad trackpads and mice** move the pointer and scroll the remote; their clicks arrive as touches, so they follow the touch mode. Locking the pointer in full screen is left for later: SwiftUI has no way to ask for it.
+- **The extra keys row for screens** has Esc, ⌃, ⌥, ⌘, Tab and the arrows, with the terminal row's second page. It leaves out `| ~ / -`, which the software keyboard types, so it fits an iPhone.
+- **Paste to Remote is the system paste button**, so iOS reads the pasteboard without asking; its label is the system's. It's hidden when the connection's clipboard setting is off, and that setting also keeps the remote's text off the pasteboard.
+- **Control characters in typed text:** Escape and Delete type those keys; other control characters are dropped instead of becoming Unicode keysyms. Shift is held around capitals and the shifted symbols of a US keyboard.
+- **`test-vncd` has a log port** (5960, the next one up), which reports the keys, pointer events and clipboard text it received, so UI tests can check what reached the server.
+- **UI tests run on iPhone only,** as the SSH ones do: the Mac and iPad layout has no UI tests yet, and CI doesn't run Mac UI tests. The Mac's keyboard capture is covered by unit tests and the manual checklist (`docs/superpowers/2026-10-27-vnc-manual-checklist.md`).
```

- [ ] **Step 2: The Swift API record.** D3 changes no FFI, so regenerating the record changes nothing:

```bash
grep -E "^(public |open )?(func|class|struct|enum|protocol|extension|init)|^\s+(public )?(func|var|let|case|init)" app/Generated/halo_ffi.swift \
  | grep -iE "GraphicalSession|openGraphical|InputEvent|MouseButton|InsecureKind|insecurePrompt|desktopResized|cursor|clipboard|bell|passwordOnly|framebufferHandle|requestSize|sendClipboard|func input|authFailed|credentialPrompt" \
  | grep -v FfiConverter > docs/superpowers/plans/2026-10-23-halo-ffi-vnc-swift-api.txt
git diff --exit-code docs/superpowers/plans/2026-10-23-halo-ffi-vnc-swift-api.txt
```

Expected: no difference.

- [ ] **Step 3: The full check.** Run the Rust gate (**336** tests) and the app gate (**115** macOS unit tests, 2 skipped). Then start both test servers and run the macOS unit tests again (**115**, none skipped: the live SSH and Screen Sharing tests run), and the whole iPhone simulator suite, unit and UI tests, in the background:

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

Expected: **115** unit tests and **12** UI tests, none skipped and none failing. Stop the servers afterwards.

- [ ] **Step 4: Commit.**

```bash
git add docs
git commit -m "docs: spec §15 for D3's changes"
```

---

## Spec coverage (D3)

| Spec | Where |
|---|---|
| §8 Keys: HID usage → keysym (D1); text → keysyms with Shift for software-keyboard text that needs it | Task 1 |
| §8 Modifiers ⌘ → Super_L, ⌥ → Alt_L, ⌃ → Control_L, ⇧ → Shift_L | D1's table; Tasks 2–3 send the modifier usages |
| §8 Mac: every key to the remote while focused, ⌘Q and ⌘W included; ⌃⌥⌘ returns the keyboard; a 3 s hint | Tasks 2, 3, 4 (⌘Tab: see Deviations) |
| §8 Send Keys: ⌘Q, ⌘Tab, ⌃⌥Delete, ⌘Space, F1–F12 | Tasks 2, 4 |
| §8 iOS trackpad mode: relative moves with acceleration, edge panning when zoomed, tap, two-finger tap, long press then drag, two-finger scroll, pinch | Tasks 2, 3 |
| §8 Direct touch: tap where you touch, long press then drag, two-finger gestures as trackpad | Task 3 (one-finger panning: see Deviations) |
| §8 Hardware keyboard and trackpad on iPad | Task 3 (pointer lock: see Deviations) |
| §8 Extra keys row gains ⌘/Win and ⌥ and sends `Key` events; keyboard button | Tasks 3, 4 |
| §8 Clipboard: remote → local (iOS only in front, Mac always); local → remote (Mac on focus and change, iOS on Paste to Remote or ⌘V); setting off sends nothing | Tasks 2, 3, 4 |
| §8 Clipboard Latin-1, others as `?` | D1 (`to_latin1`) |
| §8 View-only: no input or clipboard; the toolbar shows a lock | D1 (Rust), Tasks 3, 4 (no input controls) |
| §7 In trackpad mode the overlay is the trackpad cursor; iOS's built-in arrow | Task 3 (the cursor starts in the middle) |
| §9 Toolbar: Send Keys, Paste to Remote, keyboard (iOS), trackpad/touch (iOS) | Task 4 |
| §11 Unit tests: trackpad acceleration and edge panning, sticky modifiers into `Key` events, the clipboard rules | Tasks 2, 3, 4 |
| §11 UI tests: Screen Sharing sign-in with Save; the "isn't encrypted" prompt once; display mode; Paste to Remote in the server log; an SSH tab and a graphical tab side by side; tabs restored after relaunch | Task 5 (iPhone only: see Deviations) |
| §11 CI: the `apple` job starts `test-vncd` next to `test-sshd` | Task 5 |
| §11 Manual checklist | Task 5 |
| §14 "D3 makes a two-finger drag scroll the remote in trackpad mode"; "iOS draws a built-in arrow, used from D3's trackpad mode"; "CI starts `test-vncd` in D3" | Tasks 3, 5 |

## Follow-ups from D1 and D2

| Follow-up | Ruling |
|---|---|
| Approvals and typed passwords keyed by kind, not server (D1) | Fixed in D2 (Task 1) |
| `request_size` sent in view-only sessions (D1) | Fixed in D2 (Task 1) |
| `InsecureAck` not keyed by protocol (D1) | Kept by D2's decision (spec §14): Screen Sharing and VNC on one host and port are the same server |
| ESC, DEL and C0 control characters through the Unicode keysym path (D1) | Fixed (Task 1) |
| The password-only prompt's "Save to this computer" label (D1) | Fixed in D2: "Save password" |
| Unbounded writer and event channels; an 8K incompressible ZRLE frame can exceed `MAX_BODY` (D1) | Still open; not input work, and neither blocks D3 |
| A per-device shader and pipeline cache; `halo_fb_try_lock`, so the UI never waits on a huge resize; joining the old pixel thread before the next connection starts (D2's final review) | Still open; none is a correctness bug in normal use |
| Pointer lock on iPad in full screen | New, deferred (see Deviations) |
| Mac and iPad UI tests | New, deferred (see Deviations) |

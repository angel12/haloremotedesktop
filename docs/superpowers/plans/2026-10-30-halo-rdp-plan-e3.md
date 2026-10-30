# Halo RDP — Plan E3: Swift input, sound and finish

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Finish Remote Desktop in Halo, on Plans E1 and E2:
- RDP's Send Keys (Ctrl+Alt+Del, Win, Win+R, Win+L, Alt+Tab, Alt+F4 and F1–F12) and a "Win" key in the extra keys row, reusing D3's input model unchanged;
- sound: an `AudioPlayer` per RDP tab, fed from `next_audio()`, through AVAudioEngine with a 100 ms jitter buffer that drops late audio, played only by the tab in front;
- an end-to-end test of input and sound against `test-rdpd`, iPhone UI tests against it, and CI starting it;
- E2's loose ends: Canadian and Brazilian keyboard layouts, one name for display scaling, and two test gaps;
- the manual checklist for the Windows 11 Pro PC, including recording the golden fixtures.

This finishes the RDP milestone (spec §11, E3).

**Architecture:**
- **Rust (Tasks 1, 6):** `proto-rdp::layout` fixes two Canadian layout ids and gains two private-use tags; the inspector's RDP field reads "Display scaling" with "Auto"; `test-rdpd` rotates its certificate when asked on a third port. No FFI changes.
- **Keys (Task 2):** `KeyCombo.sendKeys(for:)` gives RDP tabs Windows shortcuts; `CommandKeyLabel` names the extra keys row's ⌘ "Win" on RDP tabs. Both follow the tab's protocol (`SessionTab.endpointProtocol`), not its settings.
- **Sound (Tasks 3, 4):** a pure `AudioJitterBuffer` decides when each block plays on the output's sample clock, or drops it; `PCM16` turns 16-bit interleaved PCM into floats per channel. `AudioPlayer` joins them to an `AudioOutput`: `EngineOutput` (AVAudioEngine and an AVAudioPlayerNode) in the app, a fake in tests. `SessionTab` reads `next_audio()` from `attach` until `detach` or the session's close, and asks for each block whether it's in front.
- **Tests and CI (Tasks 5, 6):** a macOS end-to-end test sends keys, text, a click and the clipboard to `test-rdpd` and checks its log, and receives its tone into a fake output; iPhone UI tests cover the certificate prompt (New and Changed), sign-in with Save, Display Scaling, Send Keys, Paste to Remote and an RDP tab beside a Screen Sharing tab. CI starts `test-rdpd` beside `test-sshd` and `test-vncd`.

**Tech Stack:** Swift 6 (strict concurrency), SwiftUI, UIKit, AVFoundation (AVAudioEngine, AVAudioSession on iOS); Rust 1.89 with tokio; XcodeGen; XCTest and XCUITest; the E1 XCFramework (UniFFI 0.32), rebuilt in Task 1.

**Spec:** `docs/superpowers/specs/2026-10-27-halo-rdp-design.md` (§6 Input, Sound and Clipboard; §8 keys, `AudioPlayer` and Send Keys; §10 app tests and UI tests; §11 E3), with E1's changes in its §13 and E2's in its §14.

**Builds on:** `b6bf046` (Plan E2 done, plus its review fixes).

**Provenance:** Every code block in this plan was compiled and run before the plan was written, in a throwaway checkout of `b6bf046`, with the app gate after every task:
- 153 macOS unit tests at the end (139 before): 139, 141, 146, 152, 153, 153 and 153 after Tasks 1–7, with the macOS and iOS Simulator builds clean of warnings and errors in Halo's sources after every task;
- 410 Rust tests, with the Rust gate passing after Tasks 1 and 6 (both add assertions or a test binary's port, not tests), and the XCFramework rebuilt after Task 1;
- the end-to-end tests against `test-rdpd` passing, twice on one server, with its tone going to a fake output: E2's display test, and Task 5's input and sound test (Ctrl+Alt+Del as Ctrl, Alt and extended Delete, `é` as Unicode, a click at 100, 50, "Grüße 你好" on the clipboard, and the server's 44.1 kHz stereo tone scheduled while the tab is in front and discarded behind);
- Task 6's four UI tests passing on the iPhone 17 Pro simulator against `test-rdpd` and `test-vncd`;
- the whole iPhone 17 Pro simulator suite at the end with all three test servers running: 153 unit tests and 16 UI tests (4 of them new), none skipped and none failing, in about 16 minutes;
- the Swift API record, unchanged (no FFI change).
- then replayed task by task from this document onto a fresh checkout of `b6bf046`, with every gate: every step applied cleanly, the macOS test totals matched each task's expected count (139, 141, 146, 152, 153, 153, 153), the Rust gate passed with 410 tests, the end-to-end tests and UI tests against `test-rdpd` and the full iPhone 17 Pro simulator run passed, and the final tree was identical to the draft's.

While the draft's tests ran, `test-sshd` and `test-vncd` happened to be running (another session's), so their end-to-end tests passed instead of skipping. The totals below don't depend on that: each running server only turns a skip into a pass.

As in E1, two existing Rust tests look up `*.invalid` names and expect a DNS error. On a Mac whose resolver is slow to fail (Tailscale's, for one), they can time out after 15 s instead. If `an_unknown_name_is_a_dns_error` or `an_unknown_host_fails_without_retrying` fails that way, run the tests again; E3 doesn't touch them.

Copy code exactly. If something doesn't compile or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** Swift 6 with `SWIFT_STRICT_CONCURRENCY: complete`; deployment targets iOS 26 and macOS 26. CI's macOS runner and the dev Mac have Xcode 27.0 (CI tests on the iOS 27.0 simulator), but the deployment targets stay iOS 26 and macOS 26, so use no API newer than those SDKs. For cargo, run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first. `rust-version` stays `1.89`.
- **Rust gate** (Tasks 1 and 6): these must pass.
  - `cargo build --workspace`
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked` (**410** tests: add up the `test result` lines)
- **XCFramework:** build it once after a fresh checkout, and again after Task 1 (it changes Rust the app links), from the repository root with `CARGO_TARGET_DIR` unset: `scripts/build-xcframework.sh` (it ends with `built …/HaloCore.xcframework`).
- **App gate** (every task):

```bash
xcodegen generate --spec app/project.yml
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
```

  Both builds must succeed with no `warning:` or `error:` lines from `app/Halo/` (SwiftTerm's "missing creator for mutated node" warning is Xcode's, not ours). Each task gives the macOS test total (`Executed N tests`). Tests that need `test-sshd` (127.0.0.1:2222), `test-vncd` (127.0.0.1:5959) or `test-rdpd` (127.0.0.1:3390) skip when that server isn't running; run the gate with `test-rdpd` stopped.
- **Test servers** (Tasks 5–7): build them with `cargo build --locked -p halo-ssh-testserver --bin test-sshd -p halo-vnc-testserver --bin test-vncd -p halo-rdp-testserver --bin test-rdpd`, then start what a step needs in the background: `target/debug/test-sshd --port 2222`, `target/debug/test-vncd --port 5959`, `target/debug/test-rdpd --port 3390` (it prints `test-rdpd listening on 127.0.0.1:3390, log on 3391` when ready). Ports 2222, 5959, 5960 and 3390–3392 must be free, or already have these servers. Their logs cover their whole life, so the tests compare counts and pass on a server that earlier runs used. Stop the servers you started afterwards.
- **Simulators:** never run two `xcodebuild test` runs on the same simulator at once. A UI test run takes several minutes; run it in the background. The Simulator passes the Mac's keyboard through as a hardware keyboard.
- **Sound:** no test plays sound, from Task 4 on. Both macOS end-to-end tests against `test-rdpd` play into a fake output, and the UI tests turn the connection's Audio off.
- **Applying diffs:** a step that says "Apply" gives a unified diff against the previous step's result. Save it to a file and run `git apply <file>`. "Create" gives a whole new file. If a diff doesn't apply cleanly, stop and report.
- **Secrets:** never print or log a password. `CredentialAnswer` holds the secret; don't dump it. Never read `~/.config/halo-spikes/.env`: recording the golden fixtures is the user's step in the manual checklist.
- **Test credentials:** `test-rdpd`'s user `halo` with password `halo-test`; Screen Sharing on `test-vncd` the same. The servers bind 127.0.0.1 only.
- **Agents** never use MCP or connector tools, and never push, merge or open a PR.

## Deviations from the spec

- **Ctrl+Alt+Del is sent as Ctrl+Alt+Del, not Ctrl+Alt+End.** Over RDP the server takes Ctrl, Alt and Delete as the secure attention sequence; Ctrl+Alt+End is only Windows' own client's local shortcut, which it turns into Ctrl+Alt+Delete before sending (IronRDP's mstsc-compatible control does the same). So Send Keys' Ctrl+Alt+Del sends Ctrl, Alt and Delete, and the tests check those arrive.
- **Send Keys for RDP** lists Ctrl+Alt+Del, Win, Win+R, Win+L, Alt+Tab and Alt+F4, with F1–F12 in its Function Keys submenu as for VNC. The tab's protocol chooses the list and the "Win" label (VoiceOver: "Windows key"), so an RDP tab without its settings still gets them.
- **The jitter buffer.** Sound is scheduled on the player's own sample clock, so it can't drift. The first block after the start or a gap waits 100 ms; once more than 200 ms is queued, blocks are dropped until the queue is back to 100 ms. A new format, or an output that stopped (another device), starts the output again; one that won't start is tried again after 1 s. Two seconds after the queued sound runs out, the output stops, so the engine and the iOS audio session don't stay on while the remote is quiet; the next block starts it again.
- **Only the tab in front plays.** Each block asks whether its tab is the selected one (on iOS, also whether Halo is active), so switching tabs stops the sound within a block, and the output stops until the tab is in front again. A session's sound is read from `attach` until `detach` or its close, so a tab that waited for its layout starts reading once.
- **Sound is read only with "Play on this device".** With "Play on the remote computer" (which behaves as Off, §13) or Off, the tab doesn't read `next_audio` at all.
- **Keyboard layouts.** Rust's table now maps en-CA to US (0x0409; 0x1009 is Canadian French) and fr-CA to Canadian French (0x1009, Windows' default; 0x0c0c is its legacy layout), and has two private-use tags for layouts no language names: `en-US-x-intl` (United States-International, 0x20409) and `fr-CA-x-csa` (Canadian Multilingual Standard, 0x11009). The Mac sends Canadian – PC as fr-CA, Canadian – CSA as `fr-CA-x-csa`, Brazilian and U.S. International – PC (US keys with dead accents) as `en-US-x-intl`, and Brazilian – Legacy (US keys) as en-US. Brazilian – ABNT2 stays pt-BR. A private-use part Rust doesn't know (`fr-CA-x-other`) is ignored, so the region still counts.
- **One name for display scaling.** The inspector's field is "Display scaling" and its first choice "Auto", as in the toolbar's Display Scaling menu.
- **`test-rdpd` rotates its certificate on request:** each connection to the port after its log port (3392) gives later connections a new certificate, so UI tests can see the Changed prompt. CI doesn't probe that port.
- **UI tests run on iPhone only,** as for VNC, with the connection's sound off so the simulator stays quiet. Return and Escape on a changed certificate are left to the manual checklist: the simulator's synthesized keys don't reach the sheet's shortcuts. The macOS end-to-end tests run against `test-rdpd`, whose tone plays into a fake output; the new one checks input and sound.
- **No FFI changes**, so the Swift API record from E1 stands.

## Files

| File | Task | Responsibility |
|---|---|---|
| `crates/proto-rdp/src/layout.rs` | 1 | en-CA → US, fr-CA → Canadian French, `en-US-x-intl` and `fr-CA-x-csa` |
| `crates/ffi/src/inspector.rs` | 1 | "Display scaling" and "Auto" |
| `app/Halo/Graphics/KeyboardLayout.swift` | 1 | Canadian – PC and CSA, Brazilian, Brazilian – Legacy, U.S. International – PC |
| `app/Halo/Main/SessionPlaceholderView.swift` | 1 | Without the unreachable "arrives in a later update" line |
| `app/Halo/Graphics/KeyInput.swift`, `GraphicalController.swift`, `GraphicalKeysBar.swift`, `SessionToolbar.swift` | 2 | `KeyCombo.windowsKeys`, `sendKeys(for:)`, `CommandKeyLabel`, `GraphicalController(settings:protocol:)` |
| `app/Halo/Graphics/AudioJitterBuffer.swift` | 3 | `AudioJitterBuffer`, `PCM16` |
| `app/Halo/Graphics/AudioPlayer.swift` | 4 | `AudioOutput`, `AudioPlayer`, `EngineOutput` |
| `app/Halo/Graphics/GraphicalSettings.swift` | 4 | `playsSound` from `rdp.audio` |
| `app/Halo/Sessions/SessionTab.swift` | 2, 4 | The controller's protocol; `audio`, reading `next_audio()`, `readsAudio`, `audioStarts` |
| `app/HaloTests/*` | 1–5 | Unit tests; `AudioTests` with `FakeAudioOutput`; the input and sound end-to-end test |
| `crates/rdp-testserver/src/bin/test-rdpd.rs` | 6 | Certificate rotation on port 3392 |
| `app/HaloUITests/UITestSupport.swift`, `RemoteDesktopFlowTests.swift` | 6 | `test-rdpd` helpers and the RDP UI tests |
| `.gitea/workflows/ci.yml` | 6 | CI starts `test-rdpd` |
| `docs/superpowers/2026-10-30-rdp-manual-checklist.md` | 7 | The manual checklist |
| `docs/superpowers/specs/2026-10-27-halo-rdp-design.md`, `docs/superpowers/2026-10-20-core-foundation-followups.md` | 7 | §15, this plan's changes; E3's follow-ups |

---

### Task 1: E2's loose ends: keyboard layouts, the scaling labels and two tests

**Files:**
- Modify: `crates/proto-rdp/src/layout.rs`, `crates/ffi/src/inspector.rs`, `app/Halo/Graphics/KeyboardLayout.swift`, `app/Halo/Main/SessionPlaceholderView.swift`
- Test: `app/HaloTests/GraphicsModelTests.swift`, `app/HaloTests/SessionModelTests.swift`, `app/HaloTests/SessionStoreTests.swift`

**Interfaces:**
- **Consumes:** E1's `layout_id(tag)` and inspector fields; E2's `KeyboardLayout.macRegions`, `testACertificatePromptIsAnsweredAsTrust` and `testARemoteDesktopTabWaitsForItsViewBeforeConnecting`.
- **Produces:**
  - `layout_id`: `en-CA` → 0x0409, `fr-CA` → 0x1009, `en-US-x-intl` → 0x0002_0409, `fr-CA-x-csa` → 0x0001_1009; an unknown private-use part (`fr-CA-x-other`) is dropped before the exact table is tried again, so the region still counts.
  - `KeyboardLayout.macRegions` gains `Brazilian-Pro` and `USInternational-PC` (`en-US-x-intl`), `Brazilian` (`en-US`), `CanadianFrench-PC` (`fr-CA`) and `Canadian-CSA` (`fr-CA-x-csa`).
  - The inspector's `rdp.dpi_scale` field is labelled "Display scaling", and its `auto` choice "Auto".
  - The certificate-prompt wiring test also answers a Changed prompt; the close-while-waiting test checks the phase stays `.connecting`.

These were checked against the Mac's own layouts (Text Input Sources, translating every key with and without Shift, and finding the dead keys): "Brazilian" (`Brazilian-Pro`) is US keys with the same dead accents as U.S. International – PC; "Brazilian – Legacy" (`Brazilian`) is plain US keys; Canadian – PC follows Windows' Canadian French; Canadian – CSA is Canadian Multilingual Standard. The layout ids are Windows' (Microsoft's keyboard identifiers, as FreeRDP lists them).

- [ ] **Step 1: Rust.** Apply:

```diff
diff --git a/crates/ffi/src/inspector.rs b/crates/ffi/src/inspector.rs
index b9d8283..3b4365a 100644
--- a/crates/ffi/src/inspector.rs
+++ b/crates/ffi/src/inspector.rs
@@ -305,7 +305,7 @@ choice!(
     DpiScale,
     dpi_options,
     [
-        (DpiScale::Auto, "auto", "Automatic"),
+        (DpiScale::Auto, "auto", "Auto"),
         (DpiScale::Percent(100), "100", "100%"),
         (DpiScale::Percent(125), "125", "125%"),
         (DpiScale::Percent(150), "150", "150%"),
@@ -499,7 +499,7 @@ fn rdp_fields() -> Fields<RdpSettings, EffectiveRdp> {
     vec![
         field!("rdp.resolution", "Resolution", FieldKind::Resolution, any, RdpSettings, EffectiveRdp, display.resolution; resolution),
         field!("rdp.scaling", "Scaling", choice_kind(scaling_options()), any, RdpSettings, EffectiveRdp, display.scaling; scaling),
-        field!("rdp.dpi_scale", "Display scale", choice_kind(dpi_options()), any, RdpSettings, EffectiveRdp, display.dpi_scale; dpi_scale),
+        field!("rdp.dpi_scale", "Display scaling", choice_kind(dpi_options()), any, RdpSettings, EffectiveRdp, display.dpi_scale; dpi_scale),
         field!("rdp.color_depth", "Color depth", choice_kind(color_depth_options()), any, RdpSettings, EffectiveRdp, color_depth; color_depth),
         field!("rdp.nla", "Network Level Authentication", FieldKind::Toggle, any, RdpSettings, EffectiveRdp, nla; nla),
         field!("rdp.audio", "Audio", choice_kind(audio_options()), any, RdpSettings, EffectiveRdp, audio; audio),
@@ -1349,6 +1349,13 @@ mod tests {
             panic!("not a choice")
         };
         assert_eq!(options.len(), 2);
+        // The toolbar's Display Scaling menu uses the same words.
+        let dpi = field(&m, "rdp.dpi_scale");
+        assert_eq!(dpi.label, "Display scaling");
+        let FieldKind::Choice { options } = &dpi.kind else {
+            panic!("not a choice")
+        };
+        assert_eq!(options[0].label, "Auto");
         let tiny = FieldValue::Resolution {
             mode: "fixed".into(),
             width: 10,
diff --git a/crates/proto-rdp/src/layout.rs b/crates/proto-rdp/src/layout.rs
index ce440e6..9998035 100644
--- a/crates/proto-rdp/src/layout.rs
+++ b/crates/proto-rdp/src/layout.rs
@@ -1,20 +1,27 @@
 //! Keyboard layouts: a BCP-47 language tag (what the app reports for the
-//! hardware keyboard, or the connection's setting) → a Windows layout id.
+//! hardware keyboard, or the connection's setting) → a Windows layout id
+//! (KLID). Two private-use tags name layouts a language can't: `en-US-x-intl`
+//! (United States-International) and `fr-CA-x-csa` (Canadian Multilingual
+//! Standard).
 
 /// US English, used when a tag isn't known.
 pub const US: u32 = 0x0409;
 
 const EXACT: &[(&str, u32)] = &[
     ("en-us", 0x0409),
+    ("en-us-x-intl", 0x0002_0409),
     ("en-gb", 0x0809),
-    ("en-ca", 0x1009),
+    // Canadian English keyboards are US ones; 0x1009 is Canadian French.
+    ("en-ca", 0x0409),
     ("en-au", 0x0409),
     ("en-ie", 0x1809),
     ("de-de", 0x0407),
     ("de-ch", 0x0807),
     ("de-at", 0x0c07),
     ("fr-fr", 0x040c),
-    ("fr-ca", 0x0c0c),
+    // Canadian French, Windows' default for fr-CA (0x0c0c is its legacy layout).
+    ("fr-ca", 0x1009),
+    ("fr-ca-x-csa", 0x0001_1009),
     ("fr-ch", 0x100c),
     ("fr-be", 0x080c),
     ("es-es", 0x040a),
@@ -60,8 +67,13 @@ const LANGUAGE: &[(&str, u32)] = &[
 /// [`US`] when it isn't known.
 pub fn layout_id(tag: &str) -> u32 {
     let tag = tag.trim().replace('_', "-").to_ascii_lowercase();
-    if let Some((_, id)) = EXACT.iter().find(|(t, _)| *t == tag) {
-        return *id;
+    let exact = |tag: &str| EXACT.iter().find(|(t, _)| *t == tag).map(|(_, id)| *id);
+    if let Some(id) = exact(&tag) {
+        return id;
+    }
+    // An unknown private-use part (`fr-CA-x-other`) still has its region.
+    if let Some(id) = tag.split_once("-x-").and_then(|(base, _)| exact(base)) {
+        return id;
     }
     let language = tag.split('-').next().unwrap_or_default();
     LANGUAGE
@@ -82,6 +94,16 @@ mod tests {
         assert_eq!(layout_id("de"), 0x0407);
         assert_eq!(layout_id("sv-SE"), 0x041d);
         assert_eq!(layout_id("pt-BR"), 0x0416);
+        assert_eq!(layout_id("en-CA"), 0x0409, "Canadian English is US-like");
+        assert_eq!(layout_id("fr-CA"), 0x1009);
+        assert_eq!(layout_id("fr-CA-x-csa"), 0x0001_1009);
+        assert_eq!(layout_id("en-US-x-intl"), 0x0002_0409);
+        assert_eq!(
+            layout_id("fr-CA-x-other"),
+            0x1009,
+            "the region, not just the language"
+        );
+        assert_eq!(layout_id("de-x-other"), 0x0407);
         assert_eq!(layout_id("ja-JP"), 0x0411);
         assert_eq!(layout_id("xx-YY"), US);
         assert_eq!(layout_id(""), US);
```

- [ ] **Step 2: Run the Rust gate** (Global Constraints). Expected: clean, **410** tests (the new checks are in existing tests). Then rebuild the XCFramework: `scripts/build-xcframework.sh`.

- [ ] **Step 3: The app and its tests.** Apply:

```diff
diff --git a/app/Halo/Graphics/KeyboardLayout.swift b/app/Halo/Graphics/KeyboardLayout.swift
index 67d1aa8..791c17e 100644
--- a/app/Halo/Graphics/KeyboardLayout.swift
+++ b/app/Halo/Graphics/KeyboardLayout.swift
@@ -26,6 +26,11 @@ enum KeyboardLayout {
         "SwissGerman": "de-CH", // 0x0807 Swiss German
         "Belgian": "fr-BE", // 0x080c Belgian French
         "Brazilian-ABNT2": "pt-BR", // 0x0416 Portuguese (Brazil ABNT)
+        // "Brazilian" is US keys with dead accents, as US International – PC is.
+        "Brazilian-Pro": "en-US-x-intl", "USInternational-PC": "en-US-x-intl", // 0x20409 US-International
+        "Brazilian": "en-US", // "Brazilian – Legacy": US keys, 0x0409
+        "CanadianFrench-PC": "fr-CA", // 0x1009 Canadian French
+        "Canadian-CSA": "fr-CA-x-csa", // 0x11009 Canadian Multilingual Standard
         "LatinAmerican": "es-MX", // 0x080a Latin American
     ]
 
diff --git a/app/Halo/Main/SessionPlaceholderView.swift b/app/Halo/Main/SessionPlaceholderView.swift
index cb87cc4..e4001d9 100644
--- a/app/Halo/Main/SessionPlaceholderView.swift
+++ b/app/Halo/Main/SessionPlaceholderView.swift
@@ -37,11 +37,6 @@ struct SessionPlaceholderView: View {
                             .buttonStyle(.borderedProminent)
                             .disabled(!SessionStore.canConnect(ep))
                             .accessibilityIdentifier("connect-\(ep.protocol.title)")
-                            if !SessionStore.canConnect(ep) {
-                                Text("\(ep.protocol.title) arrives in a later update.")
-                                    .font(.caption)
-                                    .foregroundStyle(.secondary)
-                            }
                             if let credential = library.effectiveCredential(host: row.id, endpoint: ep.id) {
                                 Label(credential, systemImage: "key")
                                     .font(.caption)
diff --git a/app/HaloTests/GraphicsModelTests.swift b/app/HaloTests/GraphicsModelTests.swift
index 926fea7..96ebf11 100644
--- a/app/HaloTests/GraphicsModelTests.swift
+++ b/app/HaloTests/GraphicsModelTests.swift
@@ -249,6 +249,15 @@ final class GraphicsModelTests: XCTestCase {
         XCTAssertEqual(KeyboardLayout.tag(macSource: "com.apple.keylayout.Canadian", languages: ["en", "af"]), "en",
                        "Canadian English is US-like")
         XCTAssertEqual(KeyboardLayout.tag(macSource: "com.apple.keylayout.US", languages: []), "en-US")
+        // Layouts whose first language ("pt", "fr") would pick another country's keys.
+        let regions = [
+            "Brazilian-Pro": "en-US-x-intl", "Brazilian": "en-US", "Brazilian-ABNT2": "pt-BR",
+            "CanadianFrench-PC": "fr-CA", "Canadian-CSA": "fr-CA-x-csa", "USInternational-PC": "en-US-x-intl",
+        ]
+        for (layout, tag) in regions {
+            XCTAssertEqual(KeyboardLayout.tag(macSource: "com.apple.keylayout.\(layout)", languages: ["pt", "fr"]), tag,
+                           layout)
+        }
         XCTAssertFalse(KeyboardLayout.hardware.isEmpty)
     }
 }
diff --git a/app/HaloTests/SessionModelTests.swift b/app/HaloTests/SessionModelTests.swift
index 0bd767e..140e0eb 100644
--- a/app/HaloTests/SessionModelTests.swift
+++ b/app/HaloTests/SessionModelTests.swift
@@ -164,5 +164,15 @@ final class SessionModelTests: XCTestCase {
         XCTAssertEqual(tab.prompt?.id, 7)
         tab.answerTrust(true)
         XCTAssertNil(tab.prompt)
+
+        // A changed certificate carries the pin it replaces; Cancel answers it too.
+        let changed = CertificateKind.changed(oldSha256: "EF", oldNotAfterMs: 1_792_454_400_000)
+        tab.apply(.certificatePrompt(promptId: 8, host: "pc01.local", port: 3389, sha256: "AB:CD", subject: "CN=PC01",
+                                     issuer: "CN=PC01", notBeforeMs: 1_790_812_800_000,
+                                     notAfterMs: 1_806_537_600_000, trustedBySystem: false, nameMatches: true,
+                                     kind: changed))
+        XCTAssertEqual(tab.prompt, .certificate(promptId: 8, details: Self.certificate(kind: changed)))
+        tab.answerTrust(false)
+        XCTAssertNil(tab.prompt)
     }
 }
diff --git a/app/HaloTests/SessionStoreTests.swift b/app/HaloTests/SessionStoreTests.swift
index 7c6f4d2..1ac4897 100644
--- a/app/HaloTests/SessionStoreTests.swift
+++ b/app/HaloTests/SessionStoreTests.swift
@@ -120,6 +120,7 @@ final class SessionStoreTests: XCTestCase {
         waiting.graphics?.viewResized(pixels: CGSize(width: 1000, height: 700))
         try await Task.sleep(for: .milliseconds(200))
         XCTAssertNil(waiting.session)
+        XCTAssertEqual(waiting.phase, .connecting, "nothing connected, so nothing changed")
         // VNC doesn't wait.
         let (mac, vnc) = try computer("mac", port: 9, protocol: .vnc, in: f)
         f.sessions.open(host: mac, endpoint: vnc, library: f.library)
```

- [ ] **Step 4: Run the app gate.** Expected: both builds clean; macOS unit tests **139**.

- [ ] **Step 5: Commit.**

```bash
git add crates app
git commit -m "fix: Canadian and Brazilian keyboard layouts, Display scaling labels, E2's test gaps"
```

---

### Task 2: Windows shortcuts in Send Keys, and the Win key

**Files:**
- Modify: `app/Halo/Graphics/KeyInput.swift`, `app/Halo/Graphics/GraphicalController.swift`, `app/Halo/Graphics/GraphicalKeysBar.swift`, `app/Halo/Graphics/SessionToolbar.swift`, `app/Halo/Sessions/SessionTab.swift`
- Test: `app/HaloTests/InputModelTests.swift`

**Interfaces:**
- **Consumes:** D3's `KeyCombo`, `HIDUsage`, `StickyModifiers`, `GraphicalKeysBar` and `SendKeysMenu`; `SessionTab.endpointProtocol`.
- **Produces:**
  - `HIDUsage.l` (0x0f) and `HIDUsage.r` (0x15).
  - `KeyCombo.windowsKeys: [KeyCombo]` (Ctrl+Alt+Del, Win, Win+R, Win+L, Alt+Tab, Alt+F4) and `KeyCombo.sendKeys(for: ProtocolTag) -> [KeyCombo]` (VNC and Screen Sharing keep `sendKeys`). The Function Keys submenu is shared.
  - `struct CommandKeyLabel: Equatable { title, accessibilityLabel; init(for: ProtocolTag) }`: "Win" / "Windows key" for RDP, "⌘" / "Command" otherwise.
  - `GraphicalController.init(settings:protocol:)` (`protocol` defaults to `.vnc`) and `commandKey: CommandKeyLabel`, which the iOS keys bar shows. `SessionTab` passes its protocol.

- [ ] **Step 1: Keys, the toolbar and the tests.** The new tests are `testRemoteDesktopSendsWindowsShortcuts` and `testRemoteDesktopTabsCallCommandWin`. Apply:

```diff
diff --git a/app/Halo/Graphics/GraphicalController.swift b/app/Halo/Graphics/GraphicalController.swift
index fc2edde..0c96a58 100644
--- a/app/Halo/Graphics/GraphicalController.swift
+++ b/app/Halo/Graphics/GraphicalController.swift
@@ -92,8 +92,12 @@ final class GraphicalController {
     static let drawsDefaultArrow = true
     #endif
 
-    init(settings: GraphicalSettings) {
+    /// What the extra keys row calls ⌘: "Win" on RDP tabs.
+    let commandKey: CommandKeyLabel
+
+    init(settings: GraphicalSettings, protocol tag: ProtocolTag = .vnc) {
         self.settings = settings
+        commandKey = CommandKeyLabel(for: tag)
         clipboard.enabled = settings.clipboard && !settings.viewOnly
         renderer = FrameRenderer()
         view = MetalSessionView(device: renderer?.device)
diff --git a/app/Halo/Graphics/GraphicalKeysBar.swift b/app/Halo/Graphics/GraphicalKeysBar.swift
index 36d2cd4..e4e5ab6 100644
--- a/app/Halo/Graphics/GraphicalKeysBar.swift
+++ b/app/Halo/Graphics/GraphicalKeysBar.swift
@@ -2,7 +2,7 @@
 import UIKit
 
 /// A remote screen's extra keys row above the software keyboard: Esc, the
-/// sticky ⌃, ⌥ and ⌘, Tab and the arrows, with a second page of F1–F12,
+/// sticky ⌃, ⌥ and ⌘ ("Win" on RDP tabs), Tab and the arrows, with a second page of F1–F12,
 /// Home, End, PgUp and PgDn. Keys go to the remote as key presses. The view
 /// hides it while a hardware keyboard is attached.
 @MainActor
@@ -35,7 +35,9 @@ final class GraphicalKeysBar: UIInputView {
             stack.addArrangedSubview(ExtraKeysBar.modifierButton("⌥", "Option", sticky.option) { [weak self] in
                 self?.controller?.sticky.option = sticky.option.next
             })
-            stack.addArrangedSubview(ExtraKeysBar.modifierButton("⌘", "Command", sticky.command) { [weak self] in
+            let command = controller?.commandKey ?? CommandKeyLabel(for: .vnc)
+            stack.addArrangedSubview(ExtraKeysBar.modifierButton(command.title, command.accessibilityLabel,
+                                                                 sticky.command) { [weak self] in
                 self?.controller?.sticky.command = sticky.command.next
             })
         }
diff --git a/app/Halo/Graphics/KeyInput.swift b/app/Halo/Graphics/KeyInput.swift
index 37be948..62afe57 100644
--- a/app/Halo/Graphics/KeyInput.swift
+++ b/app/Halo/Graphics/KeyInput.swift
@@ -5,7 +5,9 @@ import Foundation
 /// through `MacKeyCodes`.
 enum HIDUsage {
     static let a: UInt32 = 0x04
+    static let l: UInt32 = 0x0f
     static let q: UInt32 = 0x14
+    static let r: UInt32 = 0x15
     static let v: UInt32 = 0x19
     static let returnKey: UInt32 = 0x28
     static let escape: UInt32 = 0x29
@@ -123,9 +125,37 @@ struct KeyCombo: Identifiable, Equatable {
         KeyCombo(title: "⌘Space", usages: [HIDUsage.leftGUI, HIDUsage.space]),
     ]
 
+    /// RDP's Send Keys menu: Windows shortcuts. Ctrl+Alt+Del is sent as
+    /// those keys, which Windows takes as the secure attention sequence over
+    /// RDP; its own client sends them when you press Ctrl+Alt+End.
+    static let windowsKeys: [KeyCombo] = [
+        KeyCombo(title: "Ctrl+Alt+Del", usages: [HIDUsage.leftControl, HIDUsage.leftAlt, HIDUsage.deleteForward]),
+        KeyCombo(title: "Win", usages: [HIDUsage.leftGUI]),
+        KeyCombo(title: "Win+R", usages: [HIDUsage.leftGUI, HIDUsage.r]),
+        KeyCombo(title: "Win+L", usages: [HIDUsage.leftGUI, HIDUsage.l]),
+        KeyCombo(title: "Alt+Tab", usages: [HIDUsage.leftAlt, HIDUsage.tab]),
+        KeyCombo(title: "Alt+F4", usages: [HIDUsage.leftAlt, HIDUsage.function(4)]),
+    ]
+
+    /// The Send Keys menu for a connection's protocol. Every one also has F1–F12.
+    static func sendKeys(for tag: ProtocolTag) -> [KeyCombo] {
+        tag == .rdp ? windowsKeys : sendKeys
+    }
+
     static let functionKeys: [KeyCombo] = (1...12).map { KeyCombo(title: "F\($0)", usages: [HIDUsage.function($0)]) }
 }
 
+/// What the extra keys row calls its ⌘ key, which sends the Windows key on
+/// RDP (Super on VNC): RDP tabs call it "Win".
+struct CommandKeyLabel: Equatable {
+    let title: String
+    let accessibilityLabel: String
+
+    init(for tag: ProtocolTag) {
+        (title, accessibilityLabel) = tag == .rdp ? ("Win", "Windows key") : ("⌘", "Command")
+    }
+}
+
 /// The extra keys row's modifiers for a remote screen (⌃, ⌥ and ⌘): a tap
 /// latches one for the next key, a second locks it, a third turns it off.
 /// A key typed while any is on is sent inside its presses.
diff --git a/app/Halo/Graphics/SessionToolbar.swift b/app/Halo/Graphics/SessionToolbar.swift
index c9f5ae5..8f9ae24 100644
--- a/app/Halo/Graphics/SessionToolbar.swift
+++ b/app/Halo/Graphics/SessionToolbar.swift
@@ -32,13 +32,14 @@ struct SessionToolbarItems: View {
     }
 }
 
-/// Shortcuts the local system keeps for itself, sent to the remote.
+/// Shortcuts the local system keeps for itself, sent to the remote: Windows
+/// shortcuts on RDP tabs.
 struct SendKeysMenu: View {
     let tab: SessionTab
 
     var body: some View {
         Menu {
-            ForEach(KeyCombo.sendKeys) { combo in
+            ForEach(KeyCombo.sendKeys(for: tab.endpointProtocol)) { combo in
                 Button(combo.title) { tab.graphics?.send(combo) }
             }
             Menu("Function Keys") {
diff --git a/app/Halo/Sessions/SessionTab.swift b/app/Halo/Sessions/SessionTab.swift
index cea5026..9699413 100644
--- a/app/Halo/Sessions/SessionTab.swift
+++ b/app/Halo/Sessions/SessionTab.swift
@@ -102,7 +102,7 @@ final class SessionTab: Identifiable {
         viewOnly = settings.viewOnly
         sendsClipboard = settings.clipboard
         terminal = nil
-        let graphics = GraphicalController(settings: settings)
+        let graphics = GraphicalController(settings: settings, protocol: tag)
         self.graphics = graphics
         graphics.onInput = { [weak self] event in self?.graphical?.input(event: event) }
         graphics.onRequestSize = { [weak self] size in
diff --git a/app/HaloTests/InputModelTests.swift b/app/HaloTests/InputModelTests.swift
index 9a174ab..16a2414 100644
--- a/app/HaloTests/InputModelTests.swift
+++ b/app/HaloTests/InputModelTests.swift
@@ -64,6 +64,37 @@ final class InputModelTests: XCTestCase {
         XCTAssertEqual(KeyCombo.functionKeys.last?.usages, [0x45])
     }
 
+    func testRemoteDesktopSendsWindowsShortcuts() {
+        XCTAssertEqual(KeyCombo.sendKeys(for: .rdp).map(\.title),
+                       ["Ctrl+Alt+Del", "Win", "Win+R", "Win+L", "Alt+Tab", "Alt+F4"])
+        XCTAssertEqual(KeyCombo.sendKeys(for: .rdp)[0].events, [
+            .key(usage: HIDUsage.leftControl, down: true), .key(usage: HIDUsage.leftAlt, down: true),
+            .key(usage: HIDUsage.deleteForward, down: true), .key(usage: HIDUsage.deleteForward, down: false),
+            .key(usage: HIDUsage.leftAlt, down: false), .key(usage: HIDUsage.leftControl, down: false),
+        ], "Ctrl+Alt+Del itself, as Windows' own client sends it")
+        let usages = Dictionary(uniqueKeysWithValues: KeyCombo.windowsKeys.map { ($0.title, $0.usages) })
+        XCTAssertEqual(usages["Win"], [0xe3])
+        XCTAssertEqual(usages["Win+R"], [0xe3, 0x15])
+        XCTAssertEqual(usages["Win+L"], [0xe3, 0x0f])
+        XCTAssertEqual(usages["Alt+Tab"], [0xe2, 0x2b])
+        XCTAssertEqual(usages["Alt+F4"], [0xe2, 0x3d])
+        XCTAssertEqual(KeyCombo.sendKeys(for: .vnc), KeyCombo.sendKeys)
+        XCTAssertEqual(KeyCombo.sendKeys(for: .screenSharing), KeyCombo.sendKeys)
+    }
+
+    /// The tab's protocol decides, not its settings: an RDP tab without them is still RDP.
+    @MainActor
+    func testRemoteDesktopTabsCallCommandWin() {
+        let rdp = SessionTab(hostId: "h", endpointId: "e", hostName: "pc01", graphical: .rdp, settings: .standard)
+        XCTAssertEqual(rdp.graphics?.commandKey, CommandKeyLabel(for: .rdp))
+        XCTAssertEqual(rdp.graphics?.commandKey.title, "Win")
+        XCTAssertEqual(rdp.graphics?.commandKey.accessibilityLabel, "Windows key")
+        for tag in [ProtocolTag.vnc, .screenSharing] {
+            let tab = SessionTab(hostId: "h", endpointId: "e", hostName: "mac", graphical: tag, settings: .standard)
+            XCTAssertEqual(tab.graphics?.commandKey.title, "⌘")
+        }
+    }
+
     func testStickyModifiersBecomeKeyPresses() {
         var sticky = StickyModifiers()
         XCTAssertEqual(sticky.wrap([.text(text: "c")]), [.text(text: "c")])
```

- [ ] **Step 2: Run the app gate.** Expected: both builds clean; macOS unit tests **141**.

- [ ] **Step 3: Commit.**

```bash
git add app
git commit -m "feat(app): Windows shortcuts in Send Keys and a Win key on RDP tabs"
```

---

### Task 3: The jitter buffer and 16-bit PCM

**Files:**
- Create: `app/Halo/Graphics/AudioJitterBuffer.swift`, `app/HaloTests/AudioTests.swift`

**Interfaces:**
- **Consumes:** nothing new.
- **Produces:**
  - `struct AudioJitterBuffer: Equatable` with `init(sampleRate:channels:)`, `sampleRate`, `channels`, `delay`, `limit` and `idle` (frames for `delaySeconds` 0.1, `limitSeconds` 0.2 and `idleSeconds` 2), `end`, `catchingUp`, `plays(sampleRate:channels:) -> Bool`, `mutating place(frames:now:) -> Int64?` (the start frame, or `nil` to drop) and `isIdle(now:) -> Bool` (2 s past the end of the queued audio).
  - `enum PCM16 { static func channels(_ pcm: Data, count: Int) -> [[Float]] }`.

- [ ] **Step 1: The buffer.** Create `app/Halo/Graphics/AudioJitterBuffer.swift`:

```swift
import Foundation

/// When each block of an RDP session's sound plays, on the output's clock
/// (frames at `sampleRate`). The first block after a start or a gap waits
/// `delay`, about 100 ms, so blocks that arrive a little late still follow
/// on without a gap. Audio that arrives too late to keep up is dropped
/// instead of drifting: once more than `limit` is queued, blocks are dropped
/// until the queue is back down to `delay`. Two seconds after the queued
/// audio ran out, the sound is idle and the output can stop.
struct AudioJitterBuffer: Equatable {
    let sampleRate: Double
    let channels: Int
    /// Where the audio queued so far ends; `nil` before the first block.
    private(set) var end: Int64?
    /// Dropping blocks until the queue is back down to `delay`.
    private(set) var catchingUp = false

    static let delaySeconds = 0.1
    static let limitSeconds = 0.2
    static let idleSeconds = 2.0

    init(sampleRate: Double, channels: Int) {
        self.sampleRate = sampleRate
        self.channels = channels
    }

    var delay: Int64 { Int64((sampleRate * Self.delaySeconds).rounded()) }
    var limit: Int64 { Int64((sampleRate * Self.limitSeconds).rounded()) }
    var idle: Int64 { Int64((sampleRate * Self.idleSeconds).rounded()) }

    /// No block has been queued for `idle` past the end of the last one.
    func isIdle(now: Int64) -> Bool {
        guard let end else { return false }
        return now - end >= idle
    }

    /// Whether a block in this format can join the queue (or the output starts again).
    func plays(sampleRate: Double, channels: Int) -> Bool {
        self.sampleRate == sampleRate && self.channels == channels
    }

    /// Where a block of `frames` starts, with the output at `now`; `nil` drops it.
    mutating func place(frames: Int, now: Int64) -> Int64? {
        let start: Int64
        if let end, end > now {
            let queued = end - now
            if queued > limit { catchingUp = true }
            if catchingUp, queued > delay { return nil }
            catchingUp = false
            start = end
        } else {
            // Nothing left to play: start again `delay` ahead.
            catchingUp = false
            start = now + delay
        }
        end = start + Int64(frames)
        return start
    }
}

/// 16-bit PCM as RDP sends it.
enum PCM16 {
    /// Little-endian interleaved samples as floats from −1 to 1, one array per
    /// channel (AVAudioEngine's standard format). A trailing partial frame is ignored.
    static func channels(_ pcm: Data, count channels: Int) -> [[Float]] {
        guard channels > 0 else { return [] }
        let frames = pcm.count / (2 * channels)
        var out = [[Float]](repeating: [Float](repeating: 0, count: frames), count: channels)
        pcm.withUnsafeBytes { raw in
            for frame in 0..<frames {
                for channel in 0..<channels {
                    let offset = (frame * channels + channel) * 2
                    let sample = Int16(littleEndian: raw.loadUnaligned(fromByteOffset: offset, as: Int16.self))
                    out[channel][frame] = Float(sample) / 32768
                }
            }
        }
        return out
    }
}
```

- [ ] **Step 2: The tests.** Create `app/HaloTests/AudioTests.swift`:

```swift
import XCTest
@testable import Halo

@MainActor
final class AudioTests: XCTestCase {
    /// 48 kHz: 100 ms is 4800 frames, 200 ms 9600; blocks of 20 ms are 960.
    private func buffer() -> AudioJitterBuffer { AudioJitterBuffer(sampleRate: 48_000, channels: 2) }

    func testTheFirstBlockWaitsAndTheNextFollowOn() {
        var b = buffer()
        XCTAssertEqual(b.delay, 4800)
        XCTAssertEqual(b.limit, 9600)
        XCTAssertEqual(b.place(frames: 960, now: 1000), 5800, "100 ms ahead")
        XCTAssertEqual(b.place(frames: 960, now: 1960), 6760, "straight after the first")
        XCTAssertEqual(b.place(frames: 960, now: 2920), 7720)
    }

    func testAGapStartsAgainWithTheDelay() {
        var b = buffer()
        XCTAssertEqual(b.place(frames: 960, now: 0), 4800)
        // The block ended at 5760; the next one is late, so it waits again.
        XCTAssertEqual(b.place(frames: 960, now: 6000), 10_800)
    }

    func testLateAudioIsDroppedUntilTheQueueIsBackToTheDelay() {
        var b = buffer()
        // A burst: 15 blocks at once, after a stall.
        var placed: [Int64?] = []
        for _ in 0..<15 { placed.append(b.place(frames: 960, now: 0)) }
        // 100 ms of delay, then 200 ms queued is the limit: blocks 1–6 fit
        // (ending at 4800 + 6 × 960 = 10560), and the rest are dropped.
        XCTAssertEqual(placed.prefix(6).compactMap { $0 }.count, 6)
        XCTAssertEqual(placed.prefix(6).last, 4800 + 5 * 960)
        XCTAssertTrue(placed.dropFirst(6).allSatisfy { $0 == nil }, "\(placed)")
        XCTAssertTrue(b.catchingUp)
        // Played down to 120 ms queued: still above the delay, still dropped.
        XCTAssertNil(b.place(frames: 960, now: 10_560 - 5760))
        // Back to 100 ms queued: blocks join again, straight after the queue.
        XCTAssertEqual(b.place(frames: 960, now: 10_560 - 4800), 10_560)
        XCTAssertFalse(b.catchingUp)
    }

    func testTwoSecondsOfSilenceIsIdle() {
        var b = buffer()
        XCTAssertFalse(b.isIdle(now: 1_000_000), "nothing queued yet")
        XCTAssertEqual(b.place(frames: 960, now: 0), 4800)
        XCTAssertEqual(b.idle, 96_000)
        XCTAssertFalse(b.isIdle(now: 5760 + 95_999))
        XCTAssertTrue(b.isIdle(now: 5760 + 96_000), "2 s after the last block ended")
    }

    func testPCMBecomesFloatsPerChannel() {
        // Two frames of stereo: (0, -32768), (16384, 32767), then half a frame.
        let pcm = Data([0x00, 0x00, 0x00, 0x80, 0x00, 0x40, 0xff, 0x7f, 0x01])
        let out = PCM16.channels(pcm, count: 2)
        XCTAssertEqual(out.count, 2)
        XCTAssertEqual(out[0], [0, 0.5])
        XCTAssertEqual(out[1], [-1, Float(32767) / 32768])
        XCTAssertEqual(PCM16.channels(Data([0x00, 0x40]), count: 1), [[0.5]])
        XCTAssertEqual(PCM16.channels(pcm, count: 0), [])
    }
}
```

- [ ] **Step 3: Run the app gate.** Expected: both builds clean; macOS unit tests **146**.

- [ ] **Step 4: Commit.**

```bash
git add app
git commit -m "feat(app): a jitter buffer for RDP sound that drops late audio, and 16-bit PCM to floats"
```

---

### Task 4: `AudioPlayer`, and sound in RDP tabs

**Files:**
- Create: `app/Halo/Graphics/AudioPlayer.swift`
- Modify: `app/Halo/Graphics/GraphicalSettings.swift`, `app/Halo/Sessions/SessionTab.swift`
- Test: `app/HaloTests/AudioTests.swift`, `app/HaloTests/SessionStoreTests.swift`

**Interfaces:**
- **Consumes:** Task 3; `GraphicalSession.nextAudio() async -> AudioChunk?` and `AudioChunk(sampleRate:channels:pcm:)` (E1); `SessionTab.isFront`.
- **Produces:**
  - `@MainActor protocol AudioOutput: AnyObject` with `start(sampleRate:channels:) -> Bool`, `isRunning`, `now: Int64` (frames), `schedule(_ samples: [[Float]], at frame: Int64)` and `stop()`.
  - `@MainActor final class AudioPlayer` with `init(output: AudioOutput = EngineOutput())`, `output` (tests swap it), `play(_ chunk: AudioChunk, front: Bool, at time: TimeInterval)`, `stop()`, `stopIfIdle()` (which a task calls every `idleCheck`, 500 ms, while the output runs), `isPlaying`, `received`, `dropped`, `static let retryDelay` (1 s).
  - `@MainActor final class EngineOutput: AudioOutput`: AVAudioEngine with an AVAudioPlayerNode into the main mixer, in the standard float format at the block's rate; iOS sets the audio session to `.ambient`.
  - `GraphicalSettings.playsSound`: true for RDP unless `rdp.audio` isn't `local`; false for VNC and Screen Sharing.
  - `SessionTab.audio: AudioPlayer?` (RDP tabs), `readsAudio: Bool`, `audioStarts: Int` (tests). `attach` starts reading a graphical session's sound when `playsSound`; `detach` and `.closed` stop it.

- [ ] **Step 1: The player.** Create `app/Halo/Graphics/AudioPlayer.swift`:

```swift
import AVFoundation
import Foundation

/// Where an `AudioPlayer`'s sound goes: AVAudioEngine in the app, a recorder in tests.
@MainActor
protocol AudioOutput: AnyObject {
    /// Starts (or restarts) playing, at this rate and channel count. False if it can't.
    func start(sampleRate: Double, channels: Int) -> Bool
    var isRunning: Bool { get }
    /// The output's clock, in frames since it started.
    var now: Int64 { get }
    /// Plays these samples (one array per channel) from frame `at`.
    func schedule(_ samples: [[Float]], at frame: Int64)
    func stop()
}

/// One RDP tab's sound (spec §8): blocks from `next_audio()` play through an
/// `AudioOutput`, timed by an `AudioJitterBuffer`, while the tab is in front.
/// A tab that isn't in front reads its sound and discards it. The output
/// stops when the remote has been quiet for two seconds.
@MainActor
final class AudioPlayer {
    /// Where the sound goes; tests swap in a fake.
    var output: AudioOutput
    private var buffer: AudioJitterBuffer?
    /// When an output that couldn't start may be tried again.
    private var retryAt: TimeInterval = -.infinity
    /// Looks for silence while the output runs.
    private var idleWatch: Task<Void, Never>?
    /// Blocks received, and those dropped for arriving too late (tests read them).
    private(set) var received = 0
    private(set) var dropped = 0

    /// How long to wait before trying an output that couldn't start again.
    static let retryDelay: TimeInterval = 1
    /// How often a running output looks for silence.
    static let idleCheck: Duration = .milliseconds(500)

    init(output: AudioOutput = EngineOutput()) {
        self.output = output
    }

    /// A block of the remote's sound. `front`: the tab is the one on screen.
    func play(_ chunk: AudioChunk, front: Bool, at time: TimeInterval) {
        received += 1
        guard front else { return stop() }
        let channels = Int(chunk.channels)
        let rate = Double(chunk.sampleRate)
        guard channels > 0, rate > 0, chunk.pcm.count >= 2 * channels else { return }
        if buffer?.plays(sampleRate: rate, channels: channels) != true || !output.isRunning {
            guard time >= retryAt else { return }
            guard output.start(sampleRate: rate, channels: channels) else {
                buffer = nil
                retryAt = time + Self.retryDelay
                return
            }
            buffer = AudioJitterBuffer(sampleRate: rate, channels: channels)
            watchForIdle()
        }
        let samples = PCM16.channels(chunk.pcm, count: channels)
        guard let start = buffer?.place(frames: samples[0].count, now: output.now) else {
            dropped += 1
            return
        }
        output.schedule(samples, at: start)
    }

    /// Stops the output once the remote has been quiet for two seconds
    /// (`AudioJitterBuffer.isIdle`), so the engine and, on iOS, the audio
    /// session don't stay on. The next block starts it again.
    func stopIfIdle() {
        guard let buffer, buffer.isIdle(now: output.now) else { return }
        stop()
    }

    private func watchForIdle() {
        idleWatch?.cancel()
        idleWatch = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: Self.idleCheck)
                guard let self, !Task.isCancelled else { return }
                self.stopIfIdle()
            }
        }
    }

    /// Stops the sound (the tab went to the back, its session ended, or it went quiet).
    func stop() {
        idleWatch?.cancel()
        idleWatch = nil
        guard buffer != nil else { return }
        buffer = nil
        output.stop()
    }

    /// Whether sound is playing (tests read it).
    var isPlaying: Bool { buffer != nil }
}

/// An `AudioOutput` on AVAudioEngine: a player node feeding the main mixer,
/// which converts to the device's rate. On iOS the audio session is ambient:
/// it mixes with other apps and respects the silent switch.
@MainActor
final class EngineOutput: AudioOutput {
    private var engine: AVAudioEngine?
    private var node: AVAudioPlayerNode?
    private var format: AVAudioFormat?

    func start(sampleRate: Double, channels: Int) -> Bool {
        stop()
        #if os(iOS)
        let session = AVAudioSession.sharedInstance()
        try? session.setCategory(.ambient)
        try? session.setActive(true)
        #endif
        guard let format = AVAudioFormat(standardFormatWithSampleRate: sampleRate,
                                         channels: AVAudioChannelCount(channels)) else { return false }
        let engine = AVAudioEngine()
        let node = AVAudioPlayerNode()
        engine.attach(node)
        engine.connect(node, to: engine.mainMixerNode, format: format)
        do {
            try engine.start()
        } catch {
            return false
        }
        node.play()
        self.engine = engine
        self.node = node
        self.format = format
        return true
    }

    var isRunning: Bool { engine?.isRunning ?? false }

    var now: Int64 {
        guard let node, let render = node.lastRenderTime, let time = node.playerTime(forNodeTime: render) else {
            return 0
        }
        return time.sampleTime
    }

    func schedule(_ samples: [[Float]], at frame: Int64) {
        guard let node, let format, let frames = samples.first?.count,
              let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frames)),
              let channels = buffer.floatChannelData else { return }
        buffer.frameLength = AVAudioFrameCount(frames)
        for (i, channel) in samples.enumerated() where i < Int(format.channelCount) {
            channel.withUnsafeBufferPointer { channels[i].update(from: $0.baseAddress!, count: frames) }
        }
        node.scheduleBuffer(buffer, at: AVAudioTime(sampleTime: frame, atRate: format.sampleRate))
    }

    func stop() {
        node?.stop()
        engine?.stop()
        engine = nil
        node = nil
        format = nil
    }
}
```

- [ ] **Step 2: Sound in the tab, and the tests.** E2's `test-rdpd` test now plays the server's tone into `FakeAudioOutput`. The new tests are `testOnlyTheTabInFrontPlays`, `testTheOutputStopsAfterTwoSecondsOfSilence`, `testANewFormatOrAStoppedOutputStartsAgain`, `testAnOutputThatWontStartIsTriedAgainLater`, `testABurstPlaysWhatKeepsUpAndDropsTheRest` (with `FakeAudioOutput`) and `testAWaitingRemoteDesktopTabStartsItsSoundOnce`. Apply:

```diff
diff --git a/app/Halo/Graphics/GraphicalSettings.swift b/app/Halo/Graphics/GraphicalSettings.swift
index d6ebc36..61ca430 100644
--- a/app/Halo/Graphics/GraphicalSettings.swift
+++ b/app/Halo/Graphics/GraphicalSettings.swift
@@ -13,6 +13,9 @@ struct GraphicalSettings: Equatable {
     var rdp: RdpDisplay?
     /// RDP: the keyboard layout setting ("auto": the hardware keyboard's).
     var keyboardLayout = "auto"
+    /// RDP: sound plays on this device (`rdp.audio` "local", the built-in
+    /// default). With "remote" or "off" Windows sends none here.
+    var playsSound = false
 
     static let standard = GraphicalSettings()
 
@@ -21,7 +24,10 @@ struct GraphicalSettings: Equatable {
     /// RDP gets its display defaults even without a model (the inspector
     /// failed, or the connection is in the Trash).
     init(model: InspectorModel?, protocol tag: ProtocolTag) {
-        if tag == .rdp { rdp = RdpDisplay() }
+        if tag == .rdp {
+            rdp = RdpDisplay()
+            playsSound = true
+        }
         guard let model else { return }
         for field in model.sections.flatMap(\.fields) {
             let key = field.key.split(separator: ".", maxSplits: 1).last.map(String.init) ?? ""
@@ -41,6 +47,8 @@ struct GraphicalSettings: Equatable {
                 rdp?.scaling = DisplayScaling(id: id) ?? .auto
             case ("keyboard_layout", .text(let value)):
                 keyboardLayout = value
+            case ("audio", .choice(let id)) where rdp != nil:
+                playsSound = id == "local"
             default:
                 break
             }
diff --git a/app/Halo/Sessions/SessionTab.swift b/app/Halo/Sessions/SessionTab.swift
index 9699413..ec82eb9 100644
--- a/app/Halo/Sessions/SessionTab.swift
+++ b/app/Halo/Sessions/SessionTab.swift
@@ -50,8 +50,14 @@ final class SessionTab: Identifiable {
     @ObservationIgnored let terminal: TerminalController?
     /// Remote Desktop, VNC and Screen Sharing tabs.
     @ObservationIgnored let graphics: GraphicalController?
+    /// Remote Desktop tabs: the remote's sound, played while the tab is in front.
+    @ObservationIgnored let audio: AudioPlayer?
     @ObservationIgnored private(set) var session: TabSession?
     @ObservationIgnored private var pump: Task<Void, Never>?
+    /// RDP: reads the session's sound (`next_audio`).
+    @ObservationIgnored private var audioPump: Task<Void, Never>?
+    /// RDP: how many sessions' sound the tab has started reading (tests read it).
+    @ObservationIgnored private(set) var audioStarts = 0
     /// RDP: a connect waiting for the view's first layout (the store starts it).
     @ObservationIgnored var pendingConnect: Task<Void, Never>?
     /// The store decides whether a bell marks the tab (only when it isn't selected).
@@ -61,6 +67,9 @@ final class SessionTab: Identifiable {
 
     var title: String { "\(hostName) · \(protocolTitle)" }
 
+    /// RDP: the session's sound is being read.
+    var readsAudio: Bool { audioPump != nil }
+
     /// Screen Sharing tabs say they aren't encrypted (in the tooltip and the iPhone menu).
     var isScreenSharing: Bool { endpointProtocol == .screenSharing }
 
@@ -81,6 +90,7 @@ final class SessionTab: Identifiable {
         let terminal = TerminalController(appearance: appearance)
         self.terminal = terminal
         graphics = nil
+        audio = nil
         terminal.onInput = { [weak self] bytes in self?.ssh?.send(bytes: Data(bytes)) }
         terminal.onResize = { [weak self] cols, rows in
             self?.ssh?.resize(cols: UInt16(clamping: cols), rows: UInt16(clamping: rows))
@@ -104,6 +114,7 @@ final class SessionTab: Identifiable {
         terminal = nil
         let graphics = GraphicalController(settings: settings, protocol: tag)
         self.graphics = graphics
+        audio = tag == .rdp ? AudioPlayer() : nil
         graphics.onInput = { [weak self] event in self?.graphical?.input(event: event) }
         graphics.onRequestSize = { [weak self] size in
             self?.graphical?.requestSize(width: size.width, height: size.height, scalePercent: size.scalePercent)
@@ -129,6 +140,7 @@ final class SessionTab: Identifiable {
            let framebuffer = HaloFramebuffer(handle: s.framebufferHandle()) {
             graphics.attach(framebuffer)
         }
+        if case .graphical(let s) = session { startAudio(s) }
         phase = .connecting
         prompt = nil
         pump = Task { [weak self] in
@@ -148,11 +160,33 @@ final class SessionTab: Identifiable {
         pendingConnect = nil
         pump?.cancel()
         pump = nil
+        stopAudio()
         graphics?.detach()
         session?.close()
         session = nil
     }
 
+    /// RDP with sound played here: reads the session's sound until it closes.
+    /// Each block asks whether the tab is in front, so only that tab plays;
+    /// the others read and discard theirs. `attach` stops any earlier reading
+    /// first, so a tab that waited for its layout starts once.
+    private func startAudio(_ session: GraphicalSession) {
+        guard let audio, graphics?.settings.playsSound == true else { return }
+        audioStarts += 1
+        audioPump = Task { [weak self] in
+            while let chunk = await session.nextAudio() {
+                guard let self, !Task.isCancelled else { return }
+                audio.play(chunk, front: self.isFront(), at: ProcessInfo.processInfo.systemUptime)
+            }
+        }
+    }
+
+    private func stopAudio() {
+        audioPump?.cancel()
+        audioPump = nil
+        audio?.stop()
+    }
+
     /// The tab is going away: also stops its display link.
     func shutDown() {
         graphics?.stop()
@@ -197,6 +231,7 @@ final class SessionTab: Identifiable {
         case .closed(let reason):
             prompt = nil
             session = nil
+            stopAudio()
             graphics?.detach()
             // Closing from a prompt (Cancel) leaves a tab the user can connect again.
             phase = reason == .userClosed ? .notConnected : .closed(reason)
diff --git a/app/HaloTests/AudioTests.swift b/app/HaloTests/AudioTests.swift
index 696b91a..58c3b22 100644
--- a/app/HaloTests/AudioTests.swift
+++ b/app/HaloTests/AudioTests.swift
@@ -59,4 +59,104 @@ final class AudioTests: XCTestCase {
         XCTAssertEqual(PCM16.channels(Data([0x00, 0x40]), count: 1), [[0.5]])
         XCTAssertEqual(PCM16.channels(pcm, count: 0), [])
     }
+
+    /// 20 ms of 48 kHz stereo silence.
+    private let block = AudioChunk(sampleRate: 48_000, channels: 2, pcm: Data(count: 960 * 4))
+
+    func testOnlyTheTabInFrontPlays() {
+        let output = FakeAudioOutput()
+        let player = AudioPlayer(output: output)
+        player.play(block, front: false, at: 0)
+        XCTAssertTrue(output.starts.isEmpty, "a tab in the back discards its sound")
+        XCTAssertEqual(player.received, 1)
+        player.play(block, front: true, at: 0)
+        output.now = 960
+        player.play(block, front: true, at: 0.02)
+        XCTAssertEqual(output.starts.count, 1)
+        XCTAssertEqual(output.starts.first?.0, 48_000)
+        XCTAssertEqual(output.starts.first?.1, 2)
+        XCTAssertEqual(output.scheduled, [4800, 5760], "100 ms ahead, then straight after")
+        XCTAssertTrue(player.isPlaying)
+        player.play(block, front: false, at: 0.04)
+        XCTAssertEqual(output.stops, 1, "going to the back stops the sound")
+        XCTAssertFalse(player.isPlaying)
+        player.stop()
+        XCTAssertEqual(output.stops, 1)
+    }
+
+    func testTheOutputStopsAfterTwoSecondsOfSilence() {
+        let output = FakeAudioOutput()
+        let player = AudioPlayer(output: output)
+        player.play(block, front: true, at: 0) // plays from 4800 to 5760
+        output.now = 5760 + 95_999
+        player.stopIfIdle()
+        XCTAssertTrue(player.isPlaying)
+        output.now = 5760 + 96_000
+        player.stopIfIdle()
+        XCTAssertFalse(player.isPlaying, "2 s of silence")
+        XCTAssertEqual(output.stops, 1)
+        player.play(block, front: true, at: 3)
+        XCTAssertEqual(output.starts.count, 2, "the next block starts it again")
+    }
+
+    func testANewFormatOrAStoppedOutputStartsAgain() {
+        let output = FakeAudioOutput()
+        let player = AudioPlayer(output: output)
+        player.play(block, front: true, at: 0)
+        player.play(AudioChunk(sampleRate: 44_100, channels: 2, pcm: Data(count: 882 * 4)), front: true, at: 0)
+        XCTAssertEqual(output.starts.count, 2, "a new rate")
+        XCTAssertEqual(output.scheduled.last, 4410, "100 ms at 44.1 kHz")
+        output.isRunning = false // the device changed
+        player.play(AudioChunk(sampleRate: 44_100, channels: 2, pcm: Data(count: 882 * 4)), front: true, at: 0)
+        XCTAssertEqual(output.starts.count, 3)
+        player.play(AudioChunk(sampleRate: 44_100, channels: 2, pcm: Data(count: 3)), front: true, at: 0)
+        XCTAssertEqual(output.scheduled.count, 3, "less than a frame plays nothing")
+    }
+
+    func testAnOutputThatWontStartIsTriedAgainLater() {
+        let output = FakeAudioOutput()
+        output.canStart = false
+        let player = AudioPlayer(output: output)
+        player.play(block, front: true, at: 10)
+        player.play(block, front: true, at: 10.5)
+        XCTAssertEqual(output.starts.count, 1, "not again for a second")
+        XCTAssertTrue(output.scheduled.isEmpty)
+        output.canStart = true
+        player.play(block, front: true, at: 11)
+        XCTAssertEqual(output.starts.count, 2)
+        XCTAssertEqual(output.scheduled.count, 1)
+        XCTAssertEqual(player.received, 3)
+    }
+
+    func testABurstPlaysWhatKeepsUpAndDropsTheRest() {
+        let output = FakeAudioOutput()
+        let player = AudioPlayer(output: output)
+        for _ in 0..<15 { player.play(block, front: true, at: 0) }
+        XCTAssertEqual(output.scheduled.count, 6)
+        XCTAssertEqual(player.dropped, 9)
+    }
+}
+
+/// An `AudioOutput` that records what it's asked to play.
+@MainActor
+final class FakeAudioOutput: AudioOutput {
+    var starts: [(Double, Int)] = []
+    var scheduled: [Int64] = []
+    var stops = 0
+    var canStart = true
+    var isRunning = false
+    var now: Int64 = 0
+
+    func start(sampleRate: Double, channels: Int) -> Bool {
+        starts.append((sampleRate, channels))
+        isRunning = canStart
+        return canStart
+    }
+
+    func schedule(_ samples: [[Float]], at frame: Int64) { scheduled.append(frame) }
+
+    func stop() {
+        stops += 1
+        isRunning = false
+    }
 }
diff --git a/app/HaloTests/SessionStoreTests.swift b/app/HaloTests/SessionStoreTests.swift
index 1ac4897..bfa3802 100644
--- a/app/HaloTests/SessionStoreTests.swift
+++ b/app/HaloTests/SessionStoreTests.swift
@@ -127,6 +127,44 @@ final class SessionStoreTests: XCTestCase {
         XCTAssertNotNil(f.sessions.selected?.session)
     }
 
+    /// Sound starts with the session that connects, once, however often
+    /// Connect was asked while the tab waited for its layout; only with
+    /// "Play on this device".
+    func testAWaitingRemoteDesktopTabStartsItsSoundOnce() async throws {
+        let f = try await fixture()
+        f.sessions.layoutWait = .seconds(30)
+        let (host, endpoint) = try computer("pc01", port: 9, protocol: .rdp, in: f)
+        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
+        let tab = try XCTUnwrap(f.sessions.selected)
+        XCTAssertNotNil(tab.audio)
+        XCTAssertFalse(tab.readsAudio, "no sound before the session")
+        f.sessions.connect(tab, library: f.library)
+        f.sessions.connect(tab, library: f.library)
+        XCTAssertEqual(tab.audioStarts, 0)
+        tab.graphics?.viewResized(pixels: CGSize(width: 1000, height: 700))
+        await waitUntil(5) { tab.phase == .closed(.network(kind: .refused)) }
+        XCTAssertEqual(tab.phase, .closed(.network(kind: .refused)))
+        XCTAssertEqual(tab.audioStarts, 1, "one session, one reader")
+        XCTAssertFalse(tab.readsAudio, "a closed session's sound stops")
+
+        // Reconnecting reads the new session's sound; "Off" reads none.
+        f.sessions.connect(tab, library: f.library)
+        XCTAssertTrue(tab.readsAudio)
+        XCTAssertEqual(tab.audioStarts, 2)
+        await waitUntil { tab.phase == .closed(.network(kind: .refused)) }
+        let target = Target.endpoint(host: host.id, endpoint: endpoint.id)
+        XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target), protocol: .rdp).playsSound, true)
+        f.library.setField(target, key: "rdp.audio", input: .set(value: .choice(id: "off")))
+        XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target), protocol: .rdp).playsSound, false)
+        f.sessions.connect(tab, library: f.library)
+        XCTAssertFalse(tab.readsAudio)
+        XCTAssertEqual(tab.audioStarts, 2)
+        XCTAssertFalse(GraphicalSettings.standard.playsSound, "VNC has no sound")
+        let (mac, vnc) = try computer("mac", port: 9, protocol: .vnc, in: f)
+        f.sessions.open(host: mac, endpoint: vnc, library: f.library)
+        XCTAssertNil(f.sessions.selected?.audio)
+    }
+
     /// Only the selected tab's view is in a window, so a laid-out tab that
     /// connects again from elsewhere starts at its last size, not the screen's.
     func testALaidOutRemoteDesktopTabReconnectsAtItsLastSize() async throws {
@@ -479,6 +517,8 @@ final class SessionStoreTests: XCTestCase {
         let before = TestServer.rdpLog()
         f.sessions.open(host: host, endpoint: endpoint, library: f.library)
         let tab = try XCTUnwrap(f.sessions.selected)
+        // test-rdpd sends a tone: into a fake output, so nothing sounds.
+        try XCTUnwrap(tab.audio).output = FakeAudioOutput()
         let graphics = try XCTUnwrap(tab.graphics)
         try XCTSkipUnless(graphics.canDraw, "no Metal device")
         // The tab waits for its view; laid out at 800 × 600 pixels at 100%,
```

- [ ] **Step 3: Run the app gate.** Expected: both builds clean; macOS unit tests **152**.

- [ ] **Step 4: Commit.**

```bash
git add app
git commit -m "feat(app): RDP sound through AVAudioEngine, played by the tab in front"
```

---

### Task 5: Input and sound end to end against `test-rdpd`

**Files:**
- Test: `app/HaloTests/SessionStoreTests.swift`

**Interfaces:**
- **Consumes:** Tasks 2–4; E2's `TestServer.rdpIsRunning` and `rdpLog()`; `test-rdpd`'s log lines `key <1|0> <scancode hex> <1 extended|0>`, `uni <1|0> <unit hex>`, `ptr <button> <1|0> <x> <y>` and `cut <text>`.
- **Produces:** `testRemoteDesktopInputReachesTheServerAndItsSoundPlaysInFront`.

- [ ] **Step 1: The test.** Apply:

```diff
diff --git a/app/HaloTests/SessionStoreTests.swift b/app/HaloTests/SessionStoreTests.swift
index bfa3802..35f8409 100644
--- a/app/HaloTests/SessionStoreTests.swift
+++ b/app/HaloTests/SessionStoreTests.swift
@@ -560,6 +560,70 @@ final class SessionStoreTests: XCTestCase {
         f.sessions.close(tab)
     }
 
+    /// End to end against `test-rdpd` (CI starts it from Plan E3): Send Keys,
+    /// typed text, a click and Paste to Remote reach the server, as its log
+    /// shows, and its tone reaches the tab in front, which plays it (here into
+    /// a fake output, so nothing sounds). Skipped when it isn't running.
+    func testRemoteDesktopInputReachesTheServerAndItsSoundPlaysInFront() async throws {
+        try XCTSkipUnless(TestServer.rdpIsRunning, "test-rdpd isn't listening on 127.0.0.1:3390")
+        let f = try await fixture()
+        let (host, endpoint) = try computer("rdpd", port: 3390, protocol: .rdp, in: f)
+        let before = TestServer.rdpLog()
+        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
+        let tab = try XCTUnwrap(f.sessions.selected)
+        let graphics = try XCTUnwrap(tab.graphics)
+        let audio = try XCTUnwrap(tab.audio)
+        let output = FakeAudioOutput()
+        audio.output = output
+        graphics.space = { DisplaySpace(view: CGSize(width: 800, height: 600), screen: .zero, pointScale: 1) }
+        graphics.viewResized(pixels: CGSize(width: 800, height: 600))
+        await waitUntil { if case .certificate? = tab.prompt { true } else { false } }
+        tab.answerTrust(true)
+        await waitUntil { if case .credential? = tab.prompt { true } else { false } }
+        tab.answerCredential(CredentialAnswer(username: "halo", secret: "halo-test", save: false))
+        await waitUntil { tab.phase == .connected }
+        XCTAssertEqual(tab.phase, .connected)
+        await waitUntil { graphics.geometry.desktop == CGSize(width: 800, height: 600) }
+
+        // The server's 44.1 kHz stereo tone plays while the tab is in front...
+        await waitUntil { output.scheduled.count >= 5 }
+        XCTAssertGreaterThanOrEqual(output.scheduled.count, 5)
+        XCTAssertEqual(output.starts.first?.0, 44_100)
+        XCTAssertEqual(output.starts.first?.1, 2)
+        XCTAssertTrue(tab.readsAudio)
+        // ...and a tab in the back reads its sound and discards it.
+        tab.isFront = { false }
+        let received = audio.received
+        await waitUntil { audio.received >= received + 5 }
+        XCTAssertGreaterThanOrEqual(audio.received, received + 5)
+        XCTAssertFalse(audio.isPlaying)
+        XCTAssertEqual(output.stops, 1)
+
+        // Ctrl+Alt+Del from Send Keys, typed text, a click and Paste to Remote.
+        let now = ProcessInfo.processInfo.systemUptime
+        graphics.send(KeyCombo.windowsKeys[0])
+        graphics.type("é")
+        graphics.pointerMoved(to: CGPoint(x: 100, y: 50), at: now)
+        graphics.button(.left, down: true, at: now)
+        graphics.button(.left, down: false, at: now)
+        let text = "Grüße 你好 \(UUID().uuidString.prefix(8))"
+        graphics.pasteToRemote(text)
+        let expected = [
+            "key 1 1d 0", "key 1 38 0", "key 1 53 1", "key 0 53 1", "key 0 38 0", "key 0 1d 0",
+            "uni 1 e9", "uni 0 e9", "ptr left 1 100 50", "ptr left 0 100 50", "cut \(text)",
+        ]
+        func added(_ line: String) -> Int {
+            let count = { (log: String) in log.split(separator: "\n").filter { $0 == line }.count }
+            return count(TestServer.rdpLog()) - count(before)
+        }
+        await waitUntil { expected.allSatisfy { added($0) >= 1 } }
+        for line in expected {
+            XCTAssertEqual(added(line), 1, "\(line) in \(TestServer.rdpLog().suffix(400))")
+        }
+        f.sessions.close(tab)
+        XCTAssertFalse(tab.readsAudio)
+    }
+
     /// Ticks the tab's controller until the renderer draws the test pattern at
     /// the current desktop size, 1:1.
     private func drawsThePattern(_ graphics: GraphicalController) async -> Bool {
```

- [ ] **Step 2: Run the app gate** with `test-rdpd` not running. Expected: both builds clean; macOS unit tests **153**, with the two `test-rdpd` tests skipped.

- [ ] **Step 3: Run both RDP end-to-end tests against `test-rdpd`.** Start it (Global Constraints), then:

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests/SessionStoreTests/testRemoteDesktopInputReachesTheServerAndItsSoundPlaysInFront -only-testing:HaloTests/SessionStoreTests/testRemoteDesktopTrustsSignsInAndDrawsTheTestPatternThroughAResize -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
```

Expected: `Executed 2 tests, with 0 failures`, in a few seconds, and the same again on the same server. Stop `test-rdpd` afterwards.

- [ ] **Step 4: Commit.**

```bash
git add app
git commit -m "test(app): RDP input and sound end to end against test-rdpd"
```

---

### Task 6: UI tests against `test-rdpd`, and CI

**Files:**
- Modify: `crates/rdp-testserver/src/bin/test-rdpd.rs`, `app/HaloUITests/UITestSupport.swift`, `.gitea/workflows/ci.yml`
- Create: `app/HaloUITests/RemoteDesktopFlowTests.swift`

**Interfaces:**
- **Consumes:** Tasks 2 and 5; `TestRdpServer::rotate_certificate` (E1); these accessibility ids: `protocol-ssh` and `protocol-rdp` (New Computer's switches), `link-Remote Desktop (RDP) (default)`, `input-port`, `field-rdp.audio`, `certificateConnect`, `certificateCancel`, `certificateWarning`, `certificatePrevious`, `certificateAuthority`, `promptUser`, `promptSecret`, `promptSave`, `promptConnect`, `tab-<name>`, `graphicalSession`, `sessionToolbar`, `displayScaling`, `sendKeys`, `pasteToRemote`, `overlayMessage`, `overlayReconnect`.
- **Produces:**
  - `test-rdpd`: each connection to its port + 2 (3392) rotates the certificate for later connections and answers `rotated`.
  - `TestServer.rdpIsRunning`, `rdpLog() -> [String]`, `rotateRdpCertificate()`, `waitForRdpLog(timeout:_:) -> Bool` (UI tests); `XCTestCase.addRemoteDesktopComputer(_:in:)` (port 3390, Audio off), `connectRemoteDesktopFirstTime(_:save:in:)`, `signInToRemoteDesktop(save:in:)` (iOS).
  - `RemoteDesktopFlowTests`: `testTheCertificateIsAskedOnceAndSignInIsSaved`, `testAChangedCertificateWarnsAndConnectReplacesThePin`, `testDisplayScalingSendKeysAndPasteReachTheServer`, `testARemoteDesktopTabBesideAScreenSharingTab`.
  - CI's `apple` job starts `test-rdpd` with the other servers and stops it afterwards.

- [ ] **Step 1: `test-rdpd` rotates its certificate on request.** Apply:

```diff
diff --git a/crates/rdp-testserver/src/bin/test-rdpd.rs b/crates/rdp-testserver/src/bin/test-rdpd.rs
index ac08392..5d12215 100644
--- a/crates/rdp-testserver/src/bin/test-rdpd.rs
+++ b/crates/rdp-testserver/src/bin/test-rdpd.rs
@@ -1,12 +1,17 @@
 //! TEST-ONLY RDP server for Halo's UI tests: `test-rdpd [--port N] [--tls]`
 //! (default 3390, clear of a Windows machine's own 3389). Listens on
-//! 127.0.0.1 only. Sign-in: user `halo`, password `halo-test`, with NLA
+//! 127.0.0.1 only, on that port and the next two (3391 and 3392), which must
+//! be free too. Sign-in: user `halo`, password `halo-test`, with NLA
 //! unless `--tls`. Shows a generated test pattern; logs nothing from any real
 //! screen.
 //!
 //! The next port up (3391 by default) is the log port: each connection to it
 //! gets the keys, pointer events, clipboard text and size requests clients
 //! have sent so far (see `RdpLog::report`), then the server closes it.
+//!
+//! The one after (3392) rotates the certificate: each connection to it gives
+//! the server a new one for later connections, so UI tests can see Halo's
+//! "Certificate Changed" prompt. It answers `rotated` and closes.
 
 use halo_rdp_testserver::{Security, TestRdpConfig, TestRdpServer};
 use std::sync::Arc;
@@ -39,8 +44,20 @@ async fn main() {
     let logs = TcpListener::bind(("127.0.0.1", log_port))
         .await
         .expect("bind the log port");
+    let rotate_port = log_port + 1;
+    let rotations = TcpListener::bind(("127.0.0.1", rotate_port))
+        .await
+        .expect("bind the rotate port");
+    let rotating = server.clone();
+    tokio::spawn(async move {
+        while let Ok((mut stream, _)) = rotations.accept().await {
+            rotating.rotate_certificate();
+            let _ = stream.write_all(b"rotated\n").await;
+            let _ = stream.shutdown().await;
+        }
+    });
     println!(
-        "test-rdpd listening on 127.0.0.1:{}, log on {log_port}",
+        "test-rdpd listening on 127.0.0.1:{}, log on {log_port}, certificate rotation on {rotate_port}",
         server.port()
     );
     while let Ok((mut stream, _)) = logs.accept().await {
```

- [ ] **Step 2: Run the Rust gate.** Expected: clean, **410** tests.

- [ ] **Step 3: Test support.** Apply:

```diff
diff --git a/app/HaloUITests/UITestSupport.swift b/app/HaloUITests/UITestSupport.swift
index e8c6541..492444d 100644
--- a/app/HaloUITests/UITestSupport.swift
+++ b/app/HaloUITests/UITestSupport.swift
@@ -76,12 +76,14 @@ extension XCUIElement {
     }
 }
 
-/// `test-sshd` (from `crates/ssh-testserver`) on 127.0.0.1:2222, and `test-vncd`
-/// (from `crates/vnc-testserver`) on 127.0.0.1:5959 with its log on 5960.
-/// The simulator shares the Mac's network.
+/// `test-sshd` (from `crates/ssh-testserver`) on 127.0.0.1:2222, `test-vncd`
+/// (from `crates/vnc-testserver`) on 127.0.0.1:5959 with its log on 5960, and
+/// `test-rdpd` (from `crates/rdp-testserver`) on 127.0.0.1:3390 with its log on
+/// 3391 and certificate rotation on 3392. The simulator shares the Mac's network.
 enum TestServer {
     static var isRunning: Bool { portOpen(2222) }
     static var vncIsRunning: Bool { portOpen(5959) }
+    static var rdpIsRunning: Bool { portOpen(3390) }
 
     private static func connected(to port: UInt16) -> Int32? {
         let fd = socket(AF_INET, SOCK_STREAM, 0)
@@ -108,8 +110,21 @@ enum TestServer {
 
     /// What `test-vncd` has received so far: `key <1|0> <keysym hex>`,
     /// `ptr <mask> <x> <y>` and `cut <text>` lines (its log port sends them and closes).
-    static func vncLog() -> [String] {
-        guard let fd = connected(to: 5960) else { return [] }
+    static func vncLog() -> [String] { log(port: 5960) }
+
+    /// What `test-rdpd` has received so far: `key <1|0> <scancode hex> <1 extended|0>`,
+    /// `uni <1|0> <unit hex>`, `ptr …`, `cut <text>` and `size <w> <h> <scale>`
+    /// lines. The log covers the server's whole life, so tests compare counts.
+    static func rdpLog() -> [String] { log(port: 3391) }
+
+    /// Gives `test-rdpd` a new certificate for later connections.
+    static func rotateRdpCertificate() {
+        _ = log(port: 3392)
+    }
+
+    /// Reads a log port until the server closes it.
+    private static func log(port: UInt16) -> [String] {
+        guard let fd = connected(to: port) else { return [] }
         defer { close(fd) }
         var data = Data()
         var buffer = [UInt8](repeating: 0, count: 4096)
@@ -123,9 +138,18 @@ enum TestServer {
 
     /// Waits until `test-vncd`'s log passes `check`.
     static func waitForVncLog(timeout: TimeInterval = 10, _ check: ([String]) -> Bool) -> Bool {
+        wait(timeout, for: vncLog, check)
+    }
+
+    /// Waits until `test-rdpd`'s log passes `check`.
+    static func waitForRdpLog(timeout: TimeInterval = 10, _ check: ([String]) -> Bool) -> Bool {
+        wait(timeout, for: rdpLog, check)
+    }
+
+    private static func wait(_ timeout: TimeInterval, for log: () -> [String], _ check: ([String]) -> Bool) -> Bool {
         let deadline = Date().addingTimeInterval(timeout)
         repeat {
-            if check(vncLog()) { return true }
+            if check(log()) { return true }
             Thread.sleep(forTimeInterval: 0.25)
         } while Date() < deadline
         return false
@@ -188,6 +212,70 @@ extension XCTestCase {
         waitUntilConnected(name, in: app)
     }
 
+    /// Adds a computer at 127.0.0.1 with one connection, Remote Desktop on
+    /// port 3390 (`test-rdpd`), with its sound off so the tests stay quiet.
+    @MainActor
+    func addRemoteDesktopComputer(_ name: String, in app: XCUIApplication) {
+        app.buttons["addMenu"].tap()
+        app.buttons["newComputer"].tap()
+        let n = app.textFields["newComputerName"]
+        XCTAssertTrue(n.waitForExistence(timeout: 5))
+        n.tap(); n.typeText(name)
+        let a = app.textFields["newComputerAddress"]
+        a.tap(); a.typeText("127.0.0.1")
+        app.switches["protocol-ssh"].switches.firstMatch.tap()
+        app.switches["protocol-rdp"].switches.firstMatch.tap()
+        app.buttons["createComputer"].tap()
+        let row = app.buttons["node-\(name)"]
+        XCTAssertTrue(row.waitForExistence(timeout: 5))
+        row.swipeLeft()
+        app.buttons["edit-\(name)"].tap()
+        let link = app.buttons["link-Remote Desktop (RDP) (default)"]
+        link.scrollIntoView(in: app)
+        link.tap()
+        let port = app.textFields["input-port"]
+        XCTAssertTrue(port.waitForExistence(timeout: 5))
+        port.tap()
+        port.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 6) + "3390")
+        // Number pad has no Return: commit by moving focus to another field.
+        let other = app.textFields.allElementsBoundByIndex.first { $0.identifier != "input-port" && $0.exists && $0.isHittable }
+        other?.tap()
+        let audio = app.descendants(matching: .any)["field-rdp.audio"]
+        audio.scrollIntoView(in: app)
+        audio.buttons.firstMatch.tap()
+        app.buttons["Off"].tap()
+        app.navigationBars.buttons.element(boundBy: 0).tap()
+        app.navigationBars.buttons.element(boundBy: 0).tap()
+        XCTAssertTrue(row.waitForExistence(timeout: 5))
+    }
+
+    /// Taps a Remote Desktop computer, trusts its certificate and signs in.
+    @MainActor
+    func connectRemoteDesktopFirstTime(_ name: String, save: Bool, in app: XCUIApplication) {
+        app.buttons["node-\(name)"].tap()
+        let trust = app.buttons["certificateConnect"]
+        XCTAssertTrue(trust.waitForExistence(timeout: 10), app.debugDescription)
+        trust.tap()
+        signInToRemoteDesktop(save: save, in: app)
+        waitUntilConnected(name, in: app)
+    }
+
+    /// Answers `test-rdpd`'s sign-in prompt.
+    @MainActor
+    func signInToRemoteDesktop(save: Bool, in app: XCUIApplication) {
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
+    }
+
     @MainActor
     func waitUntilConnected(_ name: String, in app: XCUIApplication) {
         let tab = app.descendants(matching: .any)["tab-\(name)"]
```

- [ ] **Step 4: The tests.** Create `app/HaloUITests/RemoteDesktopFlowTests.swift`:

```swift
import XCTest

/// Remote Desktop on iPhone, against `test-rdpd` on 127.0.0.1:3390 (user
/// `halo`, password `halo-test`), whose log port shows what reached it. Its
/// log covers the server's whole life, so the tests compare counts from
/// before and after. CI starts the server; these skip when it isn't running.
final class RemoteDesktopFlowTests: XCTestCase {
    #if os(iOS)
    /// How many of `test-rdpd`'s log lines are `line`.
    private func count(_ line: String) -> Int {
        TestServer.rdpLog().filter { $0 == line }.count
    }

    @MainActor
    func testTheCertificateIsAskedOnceAndSignInIsSaved() throws {
        try XCTSkipUnless(TestServer.rdpIsRunning, "test-rdpd isn't listening on 127.0.0.1:3390")
        let app = XCUIApplication.freshUnlocked()
        addRemoteDesktopComputer("pc", in: app)
        app.buttons["node-pc"].tap()
        let trust = app.buttons["certificateConnect"]
        XCTAssertTrue(trust.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertEqual(app.staticTexts["certificateAuthority"].label, "Self-signed, or not trusted by this device")
        trust.tap()
        signInToRemoteDesktop(save: true, in: app)
        waitUntilConnected("pc", in: app)
        XCTAssertTrue(app.descendants(matching: .any)["graphicalSession"].exists)
        XCTAssertTrue(app.descendants(matching: .any)["sessionToolbar"].exists)

        // Close the tab and connect again: nothing is asked.
        let tab = app.descendants(matching: .any)["tab-pc"]
        tab.press(forDuration: 1.0)
        app.buttons["Close"].tap()
        let confirm = app.buttons["confirmCloseTab"].firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 5))
        confirm.tap()
        let row = app.buttons["node-pc"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.tap()
        waitUntilConnected("pc", in: app)
        XCTAssertFalse(app.buttons["certificateConnect"].exists)
        XCTAssertFalse(app.textFields["promptUser"].exists)
    }

    /// A changed certificate after `test-rdpd` rotates its own: the warning,
    /// the previous fingerprint, Cancel, then Connect replacing the pin. (The
    /// iPhone simulator's synthesized Return and Escape don't reach the sheet,
    /// so the manual checklist covers them.)
    @MainActor
    func testAChangedCertificateWarnsAndConnectReplacesThePin() throws {
        try XCTSkipUnless(TestServer.rdpIsRunning, "test-rdpd isn't listening on 127.0.0.1:3390")
        let app = XCUIApplication.freshUnlocked()
        addRemoteDesktopComputer("pc", in: app)
        connectRemoteDesktopFirstTime("pc", save: true, in: app)
        let tab = app.descendants(matching: .any)["tab-pc"]
        tab.press(forDuration: 1.0)
        app.buttons["Close"].tap()
        let confirm = app.buttons["confirmCloseTab"].firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 5))
        confirm.tap()

        TestServer.rotateRdpCertificate()
        let row = app.buttons["node-pc"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.tap()
        let connect = app.buttons["certificateConnect"]
        XCTAssertTrue(connect.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertEqual(app.staticTexts["certificateWarning"].label,
                       "This could mean someone is intercepting the connection.")
        XCTAssertTrue(app.staticTexts["certificatePrevious"].exists)
        app.buttons["certificateCancel"].tap()
        let message = app.staticTexts["overlayMessage"]
        XCTAssertTrue(message.waitForExistence(timeout: 5))
        XCTAssertEqual(message.label, "Not connected: the certificate wasn't trusted.")

        // Reconnect asks again; Connect replaces the pin and signs in with the saved password.
        app.buttons["overlayReconnect"].tap()
        XCTAssertTrue(connect.waitForExistence(timeout: 10))
        connect.tap()
        waitUntilConnected("pc", in: app)
        XCTAssertFalse(app.textFields["promptUser"].exists)
    }

    @MainActor
    func testDisplayScalingSendKeysAndPasteReachTheServer() throws {
        try XCTSkipUnless(TestServer.rdpIsRunning, "test-rdpd isn't listening on 127.0.0.1:3390")
        let app = XCUIApplication.freshUnlocked()
        addRemoteDesktopComputer("pc", in: app)
        connectRemoteDesktopFirstTime("pc", save: false, in: app)

        // Display Scaling at 150%: Windows is asked for it at once.
        let scaled = { TestServer.rdpLog().filter { $0.hasPrefix("size ") && $0.hasSuffix(" 150") }.count }
        let before = scaled()
        let scaling = app.buttons["displayScaling"]
        XCTAssertEqual(scaling.value as? String, "Auto")
        scaling.tap()
        // The menu's item, not the picker's hidden copy.
        let item = app.buttons.matching(identifier: "150%").allElementsBoundByIndex.first { $0.isHittable }
        try XCTUnwrap(item, "the menu's 150%").tap()
        expectation(for: NSPredicate(format: "value == '150%'"), evaluatedWith: scaling)
        waitForExpectations(timeout: 5)
        XCTAssertTrue(TestServer.waitForRdpLog { _ in scaled() > before }, "\(TestServer.rdpLog().suffix(8))")

        // Send Keys: Ctrl+Alt+Del reaches Windows as Ctrl, Alt and Delete.
        let keys = ["key 1 1d 0", "key 1 38 0", "key 1 53 1", "key 0 53 1", "key 0 38 0", "key 0 1d 0"]
        let keysBefore = keys.map(count)
        app.buttons["sendKeys"].tap()
        app.buttons["Ctrl+Alt+Del"].tap()
        XCTAssertTrue(TestServer.waitForRdpLog { _ in keys.map(self.count) == keysBefore.map { $0 + 1 } },
                      "\(TestServer.rdpLog().filter { $0.hasPrefix("key") }.suffix(8))")

        // Paste to Remote sends the pasteboard's text, beyond Latin-1.
        let text = "Grüße 你好 \(UUID().uuidString.prefix(8))"
        UIPasteboard.general.string = text
        app.buttons["pasteToRemote"].tap()
        XCTAssertTrue(TestServer.waitForRdpLog { $0.contains("cut \(text)") })
    }

    @MainActor
    func testARemoteDesktopTabBesideAScreenSharingTab() throws {
        try XCTSkipUnless(TestServer.rdpIsRunning && TestServer.vncIsRunning, "needs test-rdpd and test-vncd")
        let app = XCUIApplication.freshUnlocked()
        addRemoteDesktopComputer("pc", in: app)
        connectRemoteDesktopFirstTime("pc", save: false, in: app)
        app.buttons["backToTree"].tap()
        XCTAssertTrue(app.buttons["sessionsPill"].waitForExistence(timeout: 5))
        addScreenSharingComputer("mac", in: app)
        connectScreenFirstTime("mac", save: false, in: app)

        // Both stay connected; only Remote Desktop has Display Scaling.
        let pc = app.descendants(matching: .any)["tab-pc"]
        let mac = app.descendants(matching: .any)["tab-mac"]
        XCTAssertFalse(app.buttons["displayScaling"].exists)
        pc.tap()
        XCTAssertEqual(pc.value as? String, "connected")
        XCTAssertTrue(app.buttons["displayScaling"].waitForExistence(timeout: 5))
        mac.tap()
        XCTAssertEqual(mac.value as? String, "connected")
        XCTAssertFalse(app.buttons["displayScaling"].waitForExistence(timeout: 2))
    }
    #endif
}
```

- [ ] **Step 5: CI starts `test-rdpd`.** Apply:

```diff
diff --git a/.gitea/workflows/ci.yml b/.gitea/workflows/ci.yml
index 6adf47e..e122a2c 100644
--- a/.gitea/workflows/ci.yml
+++ b/.gitea/workflows/ci.yml
@@ -50,18 +50,21 @@ jobs:
           export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
           cargo build --locked -p halo-ssh-testserver --bin test-sshd -p halo-vnc-testserver --bin test-vncd \
             -p halo-rdp-testserver --bin test-rdpd
-      - name: Start test-sshd and test-vncd
+      - name: Start test-sshd, test-vncd and test-rdpd
         # UI and session tests sign in to them (the simulator shares this network): test-sshd on
-        # 127.0.0.1:2222, test-vncd on 127.0.0.1:5959 with the log the UI tests read on 5960.
+        # 127.0.0.1:2222, test-vncd on 127.0.0.1:5959 with the log the UI tests read on 5960, and
+        # test-rdpd on 127.0.0.1:3390 with its log on 3391 (3392 rotates its certificate, so don't probe it).
         run: |
           mkdir -p build
           nohup target/debug/test-sshd --port 2222 > build/test-sshd.log 2>&1 &
           nohup target/debug/test-vncd --port 5959 > build/test-vncd.log 2>&1 &
+          nohup target/debug/test-rdpd --port 3390 > build/test-rdpd.log 2>&1 &
           for i in $(seq 1 40); do
-            nc -z 127.0.0.1 2222 && nc -z 127.0.0.1 5959 && nc -z 127.0.0.1 5960 && exit 0
+            nc -z 127.0.0.1 2222 && nc -z 127.0.0.1 5959 && nc -z 127.0.0.1 5960 \
+              && nc -z 127.0.0.1 3390 && nc -z 127.0.0.1 3391 && exit 0
             sleep 0.5
           done
-          cat build/test-sshd.log build/test-vncd.log; exit 1
+          cat build/test-sshd.log build/test-vncd.log build/test-rdpd.log; exit 1
       - name: Metal Toolchain
         # SwiftTerm compiles a Metal shader. Since Xcode 26 the Metal toolchain is a separate
         # download; install it once on this runner if it's missing.
@@ -88,6 +91,7 @@ jobs:
         run: |
           pkill -f "test-sshd --port 2222" || true
           pkill -f "test-vncd --port 5959" || true
+          pkill -f "test-rdpd --port 3390" || true
       - uses: actions/upload-artifact@v3
         if: failure()
         with:
```

- [ ] **Step 6: Run the UI tests.** Build the test servers and start `test-rdpd` and `test-vncd` (Global Constraints), regenerate the project, then in the background:

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -only-testing:HaloUITests/RemoteDesktopFlowTests -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

Expected: 4 tests, all passing, in about 4–6 minutes. Without `test-rdpd` they skip, and the last one also needs `test-vncd`.

- [ ] **Step 7: Run the app gate** with `test-rdpd` stopped. Expected: both builds clean; macOS unit tests **153**.

- [ ] **Step 8: Commit.**

```bash
git add app crates .gitea
git commit -m "test: Remote Desktop UI tests against test-rdpd; CI starts test-rdpd; test-rdpd rotates its certificate on request"
```

---

### Task 7: The manual checklist, the spec, and a last full check

**Files:**
- Create: `docs/superpowers/2026-10-30-rdp-manual-checklist.md`
- Modify: `docs/superpowers/specs/2026-10-27-halo-rdp-design.md`, `docs/superpowers/2026-10-20-core-foundation-followups.md`

**Interfaces:**
- **Produces:** the manual checklist; the spec's §15, listing this plan's Deviations word for word; E3's follow-ups.

- [ ] **Step 1: The manual checklist.** Create `docs/superpowers/2026-10-30-rdp-manual-checklist.md`:

```markdown
# Remote Desktop — manual checklist

Run on real hardware before calling the RDP milestone done. Note the device, OS and result for each.
The server: the Windows 11 Pro PC, with Remote Desktop turned on (Settings ▸ System ▸ Remote Desktop),
"Require devices to use Network Level Authentication" on, and a local account and a Microsoft account
that may sign in remotely. Run each section on the Mac, an iPad (with and without a hardware keyboard)
and an iPhone unless it says otherwise.

**Result:** not yet run.

**Certificates**
- [ ] First connection: "Trust This Computer?" with "Halo hasn't seen this computer's certificate
      before.", the PC's name as "Issued to", "Self-signed, or not trusted by this device", and "It's
      issued to PC01, not pc01.local. Windows names its certificate after the computer, so this is
      usual." when the address differs. Connect pins it; the next connection asks nothing.
- [ ] Cancel on the first prompt: "Not connected: the certificate wasn't trusted."
- [ ] A changed certificate (on the PC: delete the Remote Desktop certificate under Certificates (Local
      Computer) ▸ Remote Desktop and restart the Remote Desktop Services service): "Certificate Changed",
      the previous fingerprint, Cancel as the default button. Return cancels and Escape cancels, on the
      Mac and on an iPad with a hardware keyboard; then Connect replaces the pin without asking again.
      *Note for the iPad: when a prompt appears, `GraphicalHostView` resigns `MetalSessionView`'s first
      responder, and nothing in the certificate sheet becomes first responder, so the `UIKeyCommand`s
      that `.keyboardShortcut` makes may never be reached (the UI tests' synthesized keys weren't). If
      this fails on the iPad, the follow-up is to give the sheet a first responder.*
- [ ] A renewal: when the PC's certificate is near its expiry (it renews itself about every six
      months; check its "Valid" dates in the prompt), the Changed prompt reads "The previous certificate
      expires on <date>" (or "expired on") and "Windows renews its own certificate, so this is expected if
      nothing else changed."
- [ ] A certificate that changes during a reconnect (drop Wi-Fi, change it, bring Wi-Fi back): the tab
      closes with "The certificate changed. Reconnect to check the new one.", and Reconnect asks as Changed.
- [ ] A prompt on a tab in the background (open two RDP tabs, switch away while the second connects):
      the prompt is there when you return to the tab, and answering it connects. Note whether anything
      tells you a background tab is waiting (nothing does yet).

**Sign-in (NLA)**
- [ ] A local account as `PCNAME\user` and as `.\user`; Save keeps it, and the next connect asks nothing.
- [ ] A Microsoft account as `user@outlook.com` with its password.
- [ ] The user-name field hints "DOMAIN\user or user@domain".
- [ ] A wrong password: the prompt comes back once with "The user name or password is incorrect.".
- [ ] If you can arrange them: an expired password ("The password has expired."), a locked account
      ("The account is locked."), a disabled account ("The account is disabled.") and an account not in
      Remote Desktop Users ("This account isn't allowed to sign in remotely.").
- [ ] NLA off for the connection while the PC requires it: "This computer requires Network Level
      Authentication. Turn on NLA for this connection."
- [ ] NLA off on both: Windows shows its own sign-in screen, or signs in with the saved credential.

**Display**
- [ ] The first size: a new tab opens at the window's size (Mac), the iPad's and the iPhone's screen
      area, with no resize just after connecting; Windows' text is sharp at Auto (200% on a Retina Mac
      or iPad, 300% on iPhone).
- [ ] The Display Scaling menu: Auto, 100%, 125%, 150%, 200%, 300% and Low resolution each apply live
      with Fit window in Smart Sizing; Low resolution makes a quarter-size desktop scaled up.
- [ ] With Actual Size, or with Fixed or Match display, the menu says "Applies in Smart Sizing or the
      next time you connect" or "Applies the next time you connect", and the change waits.
- [ ] Save as Connection Default: the inspector's "Display scaling" shows the choice, with "Auto" for
      Auto, and the next new tab uses it.
- [ ] Resizing the Mac window and rotating the iPad and iPhone resize the desktop after a moment.
- [ ] Fixed (1280 × 720) and Match display start at those sizes and never resize.
- [ ] iPhone: the floating toolbar with every control (Display, Display Scaling, Send Keys, Paste to
      Remote, Keyboard, Trackpad, Full Screen) fits in portrait and landscape, or note what's cut off.
- [ ] 32 bpp (RemoteFX) and 16 bpp (bitmaps, the connection's Color depth) both draw correctly; the
      golden fixtures below show which codec Windows used.
- [ ] RemoteFX confirmed in a verbose log, which counts the codec for each update (spec §10).
- [ ] 4K on the Mac and 1080p video on the iPhone; note fps and CPU in Instruments.

**Pointer and touch**
- [ ] Windows' pointer shapes (arrow, I-beam over text, resize arrows) follow on the Mac and iPad;
      large pointers at 300% stay sharp.
- [ ] iPhone and iPad trackpad and direct touch, two-finger scroll and right-click, as for VNC.
- [ ] Mouse back and forward buttons go back and forward in Edge.

**Keys**
- [ ] Mac: ⌘ is the Windows key: ⌘ alone opens Start, ⌘R opens Run, ⌘E opens Explorer. ⌃⌥⌘ gives the
      keyboard back.
- [ ] Send Keys: Ctrl+Alt+Del shows Windows' security screen (Lock, Switch user, Sign out, Task
      Manager). Win, Win+R, Win+L (locks the PC), Alt+Tab, Alt+F4 and F1–F12 work.
- [ ] iPhone and iPad: the extra keys row says "Win" instead of ⌘ on RDP tabs, and ⌘ on VNC tabs; Win
      latched then R opens Run.
- [ ] Keyboard layouts, with "Keyboard layout" left at auto: a British, a German and a French (AZERTY)
      Mac layout type the right characters in Notepad; Canadian – PC, Canadian – CSA and Brazilian type
      their accents (dead keys) correctly. An explicit setting (`de-CH`) overrides the Mac's layout.
- [ ] iPad with a hardware keyboard set to a non-US layout: keys type that layout's characters.
- [ ] Typed text from the software keyboard, including emoji and accented letters, appears as typed.

**Clipboard**
- [ ] Mac: copy non-Latin text (Grüße, 你好, emoji) on the Mac, then ⌘V on the PC; copy on the PC, then
      ⌘V on the Mac.
- [ ] iPhone: Paste to Remote sends the clipboard; text copied on the PC reaches the iPhone while its
      tab is in front.
- [ ] The connection's "Share clipboard" off: nothing moves either way, and Paste to Remote is gone.

**Sound**
- [ ] Audio "Play on this device": a YouTube video on the PC plays on the Mac, iPad and iPhone, in sync
      with the picture within about a tenth of a second, with no growing delay after ten minutes.
- [ ] Only the tab in front plays: switch to another tab and the sound stops; switch back and it starts
      within a moment.
- [ ] iPhone: the silent switch silences Halo's sound, and music from another app keeps playing with it.
- [ ] Audio "Play on the remote computer" and "Off": nothing plays on the device. (Remote also plays
      nothing on the PC until IronRDP can ask for it; note what happens.)
- [ ] Unplugging headphones on the Mac or iPhone: sound continues on the speaker.

**Bandwidth**
- [ ] With Activity Monitor (Mac) or the iPhone's Settings ▸ Cellular, note the data used per minute
      watching a video at Auto, 100% and Low resolution, and with Audio on and off (PCM is about
      1.4 Mbit/s).

**Sessions**
- [ ] Wi-Fi to cellular mid-session: the tab shows Reconnecting, then the desktop again without asking
      for the password or certificate (the auto-reconnect cookie).
- [ ] The PC sleeping, then waking: the tab reconnects.
- [ ] Windows' reasons for ending a session: Start ▸ Sign out reads "You signed out of Windows.";
      signing in at the PC itself reads "Someone else signed in to this computer."; an administrator's
      disconnect (`logoff` or Task Manager ▸ Users ▸ Disconnect from another session) and an idle timeout
      (Group Policy) show their messages. None of them reconnects.

**Golden fixtures (E1 Task 10 Step 5)**

Recorded once from the Windows 11 Pro PC, with the user present. Plan E1's `record` example reads the
host and sign-in from `~/.config/halo-spikes/.env` (`HALO_RDP_HOST`, `HALO_RDP_USER`,
`HALO_RDP_PASSWORD`, optionally `HALO_RDP_PORT`), which only the user creates, so nothing secret is
typed, printed or put on a command line. Until then the golden test passes with no recordings.
- [ ] The user creates the `.env` file, signs in on the PC and leaves a plain desktop with nothing
      private on it, then moves a window around while each recording runs.
- [ ] Follow E1 Task 10 Step 5 (`docs/superpowers/plans/2026-10-27-halo-rdp-plan-e1.md`): record
      `win11-32bpp.hrdpcap` (RemoteFX) and `win11-16bpp.hrdpcap` (interleaved and planar) into
      `crates/proto-rdp/tests/fixtures`, then write each one's `.sha256` with the `replay` example.
- [ ] `cargo test -p halo-proto-rdp --test golden -- --nocapture` prints `2 golden recordings checked`.
- [ ] The 32 bpp recording is clearly smaller than the 16 bpp one; if not, Windows didn't use
      RemoteFX (spec §12, first risk). Note both sizes here.
```

- [ ] **Step 2: The spec and the follow-ups.** Apply:

```diff
diff --git a/docs/superpowers/2026-10-20-core-foundation-followups.md b/docs/superpowers/2026-10-20-core-foundation-followups.md
index 7f7c97c..20356bf 100644
--- a/docs/superpowers/2026-10-20-core-foundation-followups.md
+++ b/docs/superpowers/2026-10-20-core-foundation-followups.md
@@ -54,3 +54,11 @@ These were found by the per-task and whole-branch reviews of `feat/core-foundati
 - **Audio "Remote".** Needs IronRDP to let a client set `INFO_REMOTECONSOLEAUDIO`; until then it behaves as Off.
 - **`ironrdp-server` from git.** Move `rdp-testserver` to crates.io once IronRDP publishes a server for the release `proto-rdp` uses.
 - **zlib.** If VNC's CPU use rises with Apple's zlib, give `flate2`'s C backend `libz-rs-sys` symbols instead of the system library.
+
+## RDP (from Plan E3)
+- **Golden fixtures.** E1 Task 10 Step 5, recording them from the Windows 11 Pro PC, still needs the user (`docs/superpowers/2026-10-30-rdp-manual-checklist.md` has the steps).
+- **The iPhone toolbar** has seven controls on an RDP tab. If the checklist finds it cut off, move the less used ones into a menu.
+- **A prompt on a tab in the background** has no sign on the tab, for any protocol.
+- **Return and Escape in sheets on iOS** have no UI test (the simulator's synthesized keys don't reach the sheet's shortcuts); the checklist tries them on an iPad with a hardware keyboard.
+- **A first responder for prompt sheets on iOS.** When a prompt appears, `GraphicalHostView` resigns `MetalSessionView`'s first responder and nothing in the sheet takes it, so `.keyboardShortcut`'s key commands may never be reached. If the iPad checklist item fails, give the sheet a first responder.
+- **The remote's clipboard reaching the app** is tested in Rust only, because `test-rdpd` can't be told to copy text from outside.
diff --git a/docs/superpowers/specs/2026-10-27-halo-rdp-design.md b/docs/superpowers/specs/2026-10-27-halo-rdp-design.md
index 2e8e628..769ff7a 100644
--- a/docs/superpowers/specs/2026-10-27-halo-rdp-design.md
+++ b/docs/superpowers/specs/2026-10-27-halo-rdp-design.md
@@ -447,3 +447,16 @@ Each plan is written from code that has already been drafted and verified, then
 - **`canConnect` is true for every protocol.** Its call sites stay, so a later protocol can opt out again.
 - **The end-to-end test** lays the view out at 800 × 600 pixels at 100%, so the session starts at that size, then resizes to 640 × 480 at 150% and checks `test-rdpd`'s log: the resize's size and scale appear once more than before the tab opened, and requests for 800 × 600 don't grow, since the session started at it. The log covers the server's whole life, so the test compares counts and passes on a reused server. It doesn't save the credential.
 - **No FFI changes**, so the Swift API record from E1 stands.
+
+## 15. Changes made while planning E3
+
+- **Ctrl+Alt+Del is sent as Ctrl+Alt+Del, not Ctrl+Alt+End.** Over RDP the server takes Ctrl, Alt and Delete as the secure attention sequence; Ctrl+Alt+End is only Windows' own client's local shortcut, which it turns into Ctrl+Alt+Delete before sending (IronRDP's mstsc-compatible control does the same). So Send Keys' Ctrl+Alt+Del sends Ctrl, Alt and Delete, and the tests check those arrive.
+- **Send Keys for RDP** lists Ctrl+Alt+Del, Win, Win+R, Win+L, Alt+Tab and Alt+F4, with F1–F12 in its Function Keys submenu as for VNC. The tab's protocol chooses the list and the "Win" label (VoiceOver: "Windows key"), so an RDP tab without its settings still gets them.
+- **The jitter buffer.** Sound is scheduled on the player's own sample clock, so it can't drift. The first block after the start or a gap waits 100 ms; once more than 200 ms is queued, blocks are dropped until the queue is back to 100 ms. A new format, or an output that stopped (another device), starts the output again; one that won't start is tried again after 1 s. Two seconds after the queued sound runs out, the output stops, so the engine and the iOS audio session don't stay on while the remote is quiet; the next block starts it again.
+- **Only the tab in front plays.** Each block asks whether its tab is the selected one (on iOS, also whether Halo is active), so switching tabs stops the sound within a block, and the output stops until the tab is in front again. A session's sound is read from `attach` until `detach` or its close, so a tab that waited for its layout starts reading once.
+- **Sound is read only with "Play on this device".** With "Play on the remote computer" (which behaves as Off, §13) or Off, the tab doesn't read `next_audio` at all.
+- **Keyboard layouts.** Rust's table now maps en-CA to US (0x0409; 0x1009 is Canadian French) and fr-CA to Canadian French (0x1009, Windows' default; 0x0c0c is its legacy layout), and has two private-use tags for layouts no language names: `en-US-x-intl` (United States-International, 0x20409) and `fr-CA-x-csa` (Canadian Multilingual Standard, 0x11009). The Mac sends Canadian – PC as fr-CA, Canadian – CSA as `fr-CA-x-csa`, Brazilian and U.S. International – PC (US keys with dead accents) as `en-US-x-intl`, and Brazilian – Legacy (US keys) as en-US. Brazilian – ABNT2 stays pt-BR. A private-use part Rust doesn't know (`fr-CA-x-other`) is ignored, so the region still counts.
+- **One name for display scaling.** The inspector's field is "Display scaling" and its first choice "Auto", as in the toolbar's Display Scaling menu.
+- **`test-rdpd` rotates its certificate on request:** each connection to the port after its log port (3392) gives later connections a new certificate, so UI tests can see the Changed prompt. CI doesn't probe that port.
+- **UI tests run on iPhone only,** as for VNC, with the connection's sound off so the simulator stays quiet. Return and Escape on a changed certificate are left to the manual checklist: the simulator's synthesized keys don't reach the sheet's shortcuts. The macOS end-to-end tests run against `test-rdpd`, whose tone plays into a fake output; the new one checks input and sound.
+- **No FFI changes**, so the Swift API record from E1 stands.
```

- [ ] **Step 3: The Swift API record.** E3 changes no FFI, so regenerating the record changes nothing:

```bash
grep -nE "^(public |open )?(func|class|struct|enum|protocol|extension|init)|^\s+(public )?(func|var|let|case|init)" app/Generated/halo_ffi.swift \
  | grep -iE "GraphicalOpen|openGraphical|AudioChunk|nextAudio|requestSize|CertificateKind|certificatePrompt|remoteClosed|sampleRate|scalePercent|keyboardLayout|oldSha256" \
  | grep -v FfiConverter > docs/superpowers/plans/2026-10-27-halo-ffi-rdp-swift-api.txt
git diff --exit-code docs/superpowers/plans/2026-10-27-halo-ffi-rdp-swift-api.txt
```

Expected: no difference.

- [ ] **Step 4: The full check.** Run the Rust gate (**410** tests) and the app gate (**153** macOS unit tests). Then start all three test servers and run the macOS unit tests again (**153**, none skipped), and the whole iPhone simulator suite, unit and UI tests, in the background:

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

Expected: **153** unit tests and **16** UI tests, none skipped and none failing (about 20 minutes). Stop the servers afterwards.

- [ ] **Step 5: Commit.**

```bash
git add docs
git commit -m "docs: RDP manual checklist; spec §15 for E3's changes; E3 follow-ups"
```

---

## Spec coverage (E3)

| Spec | Where |
|---|---|
| §8 Keys: the extra keys row labels ⌘ as "Win" on RDP tabs | Task 2 (by the tab's protocol) |
| §8 Send Keys for RDP: Ctrl+Alt+Del, Win, Win+R, Win+L, Alt+Tab, Alt+F4 and F1–F12 | Task 2 (Ctrl+Alt+Del's keys: see Deviations) |
| §8 Mac capture, the ⌃⌥⌘ escape, iOS touch modes, `PointerThrottle` and `ClipboardSync` reused unchanged | D3's code, unchanged; Task 5 checks keys, text, a click and the clipboard reach `test-rdpd` |
| §6 Input: scancodes with the extended flag, Unicode text, pointer buttons | E1 (Rust); Task 5 end to end |
| §6 Clipboard: Unicode text local to remote | Task 5 ("Grüße 你好"), Task 6 (Paste to Remote); remote to local is E1's Rust test (see the follow-ups) |
| §8 `AudioPlayer`: one per RDP tab, fed by a task awaiting `next_audio()` | Task 4 |
| §8 AVAudioEngine and AVAudioPlayerNode, 16-bit interleaved PCM to the node's float format | Tasks 3 (`PCM16`), 4 (`EngineOutput`) |
| §8 A jitter buffer of about 100 ms; late audio dropped rather than drifting | Task 3 (see Deviations for the limits, and for stopping after 2 s of silence) |
| §8 Only the tab in front plays; other tabs read and discard | Task 4; Task 5 end to end |
| §8 iOS audio session `.ambient` | Task 4 |
| §6 Sound: Local plays; Remote and Off send none | Task 4 (`playsSound`); E1 treats Remote as Off |
| §10 App unit tests: `AudioPlayer` buffering and dropping late audio | Tasks 3, 4 |
| §10 UI tests: the certificate prompt asked once; sign-in with Save; the Display Scaling menu reaching the server log; Ctrl+Alt+Del; Paste to Remote; an RDP tab next to a VNC tab | Task 6 (iPhone; Screen Sharing on `test-vncd` as the VNC tab; a Changed certificate too) |
| §10 CI: the `apple` job starts `test-rdpd` next to `test-vncd` and `test-sshd` | Task 6 |
| §10 Manual checklist, run on Windows 11 Pro, including RemoteFX confirmed in a verbose log that counts the codec for each update | Task 7 |
| §4 Keyboard layouts: the hardware keyboard's layout as a tag Rust maps | Task 1 (Canadian and Brazilian: see Deviations) |
| §7 The inspector shows "Display scaling" as Auto, a percentage or Low resolution | Task 1 |

**Manual checklist items that need the user:** all of `docs/superpowers/2026-10-30-rdp-manual-checklist.md` runs against the Windows 11 Pro PC with the user present. These were never seen running in E2 or E3 and need it most: the certificate sheet on the Mac and iPad, Return and Escape on a changed certificate, the Display Scaling menu live, the crowded iPhone toolbar, the first size of a new tab, a prompt on a tab in the background, sound in sync with video, Ctrl+Alt+Del showing Windows' security screen, the keyboard layouts, and recording the golden fixtures (which needs `~/.config/halo-spikes/.env`).

## Follow-ups from E2

| Follow-up | Ruling |
|---|---|
| Canadian-CSA not mapped, so it sent French (France) (E2 Task 1) | Fixed (Task 1), with Rust's en-CA and fr-CA ids |
| Brazilian (not ABNT2) sent Portuguese (Portugal) | Fixed (Task 1) |
| The unreachable "arrives in a later update" line (E2 Task 4) | Removed (Task 1); `canConnect`'s call sites stay |
| "Automatic" and "Display scale" against the menu's "Auto" and "Display Scaling" (E2 final review #6) | Fixed (Task 1) |
| The certificate-prompt wiring test covers New only (E2 Task 3) | Fixed (Task 1) |
| The close-while-waiting test doesn't check the phase (E2 Task 4) | Fixed (Task 1) |
| Return, Escape and the destructive Connect on a changed certificate untested (E2 Task 3) | The UI test covers the warning, Cancel and Connect; Return and Escape are in the manual checklist (see Deviations). On iOS nothing in the sheet may be first responder, so if the iPad item fails, the follow-up is to give the sheet one |
| Use `endpointProtocol` for the Win label; hook `AudioPlayer` into `attach` and `detach` (E2 final review #9) | Done (Tasks 2, 4) |
| The crowded iPhone toolbar (E2 final review #7) | In the manual checklist; a follow-up if it's cut off |
| No sign of a prompt on a background tab (E2 final review #8) | In the manual checklist; a follow-up for every protocol |
| `NaN` point scale; a transient first layout; reading `space()` per request; the "Applies next time" note not observable (E2 minors) | Still open; none is reachable in normal use |

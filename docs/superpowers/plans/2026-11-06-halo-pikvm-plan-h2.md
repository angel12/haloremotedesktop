# Halo GL.iNet / PiKVM — Plan H2: the app

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** GL.iNet / PiKVM in Halo's app, on the Rust core from Plan H1:
- "GL.iNet / PiKVM" in New Computer and Add Connection, opening a graphical tab that reads `pikvm.*`;
- tabs that follow `GraphicalSession.capabilities()`: no cursor overlay, no remote resize and no Paste to Remote on a KVM;
- **Type Clipboard** in the session toolbar, which asks first above 1,024 characters or when characters will be skipped;
- "No video from the computer" over the last frame while `videoSignal(online: false)`;
- the certificate prompt worded for a KVM, the KVM's own sentences in the closed overlay, and sign-in help;
- `test-kvmd` log and signal ports, an iPhone UI test, the manual checklist, and spec §14.

**Architecture:**
- **Capabilities (Task 2):** `GraphicalCapabilities.desktop`, `.kvm` and `.expected(for:)` in Swift. `SessionTab.capabilities` starts at the protocol's expected set, becomes the session's on `attach`, and is pushed to `GraphicalController.capabilities`, which gates the cursor overlay, size requests and clipboard sync. The toolbar reads `tab.capabilities`.
- **Wording (Task 2):** `CertificateServer.kvm` (`init(for:)` picks it). `CloseReason.message(…, explainsUnsupported:)` shows a KVM's "unsupported" sentence as it is.
- **Signal (Task 3):** `SessionTab.videoSignal` from `SessionEvent.videoSignal`; `NoSignalOverlay` in `SessionContentView`.
- **Type Clipboard (Task 4):** pure checks in `TypeClipboard` (using Rust's `pikvmUntypableCharacters`); `SessionTab.typeClipboard(_:)`, `pendingType` and `type(_:)`; `GraphicalController.typeText(_:)` sends `InputEvent.text`, which Rust's PiKVM driver posts to `/api/hid/print`. `TypeClipboardButton` (a `PasteButton` on iOS) with its alert.
- **Help (Task 5):** `PiKvmHelp` and `PiKvmHelpButton` in the credential prompt; `SetupHelpView` shared with Proxmox's help.
- **Tests (Tasks 1, 6):** `test-kvmd` gets a log port (8444) and a signal port (8445); `PiKvmFlowTests` drives the whole flow on iPhone.
- **No FFI changes.** The app uses H1's `openGraphical`, `capabilities()`, `SessionEvent.videoSignal` and `pikvmUntypableCharacters` (`docs/superpowers/plans/2026-11-05-halo-ffi-pikvm-swift-api.txt`). The only Rust change is in the test server's binary and library (Task 1).

**Tech Stack:** Swift 6 (strict concurrency), SwiftUI, XCTest and XCUITest; XcodeGen; the H1 XCFramework (UniFFI); Rust for `halo-pikvm-testserver`.

**Spec:** `docs/superpowers/specs/2026-11-05-halo-pikvm-design.md` (§1.3 decisions, §7 App, §8 Errors, §9 manual checklist, §10 H2), with H1's changes in §12 and §13. Task 7 adds §14, this plan's changes.

**Builds on:** `main` at `a861bc9` (H1, the Comet fixtures and the VNC test fix merged).

Unlike G2, these diffs were not run before the plan was written. If something doesn't compile or a test fails, fix it in the task's own spirit and note the difference in the ledger and in Task 7's §14 when it changes behaviour.

## Global Constraints

- **Toolchain:** Swift 6 with `SWIFT_STRICT_CONCURRENCY: complete`; deployment targets iOS 26 and macOS 26. CI's macOS runner has Xcode 26.5, so use no API newer than the iOS 26 / macOS 26 SDKs. For cargo, run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first.
- **XCFramework:** after a fresh checkout, from the repository root with `CARGO_TARGET_DIR` unset: `scripts/build-xcframework.sh`. No task changes `crates/ffi`, so it is built once.
- **App gate** (every Swift task):

```bash
xcodegen generate --spec app/project.yml
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
```

  Both builds must have no `warning:` or `error:` lines from `app/Halo/` (SwiftTerm's "missing creator for mutated node" warning is Xcode's). Tests that need a test server skip when it isn't running.
- **Rust gate** (Task 1): `cargo fmt --all --check`, `cargo clippy --locked -p halo-pikvm-testserver --all-targets -- -D warnings`, `cargo test --locked -p halo-pikvm-testserver`.
- **`test-kvmd`:** `cargo build --locked -p halo-pikvm-testserver --bin test-kvmd`, then `target/debug/test-kvmd --port 8443` (log on 8444, signal on 8445 from Task 1). It binds 127.0.0.1 only. Test account `admin` / `halo-test-password` (test-only values).
- **The real KVM** (10.99.1.149) is only for the manual checklist, which the user runs. Its login stays in `~/.config/halo-spikes/.env`; H2 never reads it.
- **Copy:** the protocol is "GL.iNet / PiKVM"; the overlay says "No video from the computer"; the toolbar action is "Type Clipboard".
- **Simulators:** never run two `xcodebuild test` runs on the same simulator at once.
- **Agents** never use MCP or connector tools, and never push, merge or open a PR.

## Deviations from the spec

Task 7 records each of these in spec §14:
- **The Mac keeps its own pointer** over a KVM tab; iOS draws none (the target's pointer is in the video). §1.3 says only that Halo's overlay is hidden (Task 2).
- **"Unsupported" closes show the KVM's sentence alone**, such as "This KVM doesn't offer H.264 video.", not "*host* needs something Halo doesn't support yet: …" (Task 2).
- **The certificate prompt says "KVM"**: "Trust This KVM?", port 443 left out, and its own renewal and name hints (Task 2).
- **Type Clipboard refuses text over 1 MiB** with Paste to Remote's notice, and on iOS is a system paste button, so iOS shows no paste prompt (Task 4).
- **The sign-in help is in the credential prompt** for KVM tabs, as Proxmox's is (Task 5).
- **`test-kvmd` has a log port and a signal port** for the UI test (Task 1).

## File structure

| File | Task | Responsibility |
|---|---|---|
| `crates/pikvm-testserver/src/lib.rs` | 1 | `TestKvmd::log_report()` |
| `crates/pikvm-testserver/src/bin/test-kvmd.rs` | 1 | log port (port + 1), signal port (port + 2) |
| `crates/pikvm-testserver/tests/server.rs` | 1 | the report's lines |
| `.gitea/workflows/ci.yml` | 1 | wait for 8444 |
| `app/Halo/Library/Display.swift` | 2 | `.piKvm` in `ProtocolTag.all` |
| `app/Halo/Graphics/GraphicalCapabilities.swift` (new) | 2 | `.desktop`, `.kvm`, `.expected(for:)` |
| `app/Halo/Graphics/GraphicalController.swift` | 2, 4 | `capabilities` gates; `typeText(_:)` |
| `app/Halo/Sessions/SessionTab.swift` | 2–4 | `capabilities`, certificates, `videoSignal`, Type Clipboard state |
| `app/Halo/Sessions/CertificateDetails.swift` | 2 | `CertificateServer.kvm` |
| `app/Halo/Sessions/TabPhase.swift` | 2 | `explainsUnsupported` |
| `app/Halo/Sessions/SessionContentView.swift` | 2, 3 | closed-overlay wording; `NoSignalOverlay` |
| `app/Halo/Graphics/SessionToolbar.swift` | 2, 4 | Paste to Remote by capability; `TypeClipboardButton` |
| `app/Halo/Graphics/TypeClipboard.swift` (new) | 4 | pure checks and wording |
| `app/Halo/Sessions/SetupHelp.swift` (new) | 5 | `SetupHelpView`, `PiKvmHelp`, `PiKvmHelpButton` |
| `app/Halo/Sessions/ProxmoxHelp.swift` | 5 | uses `SetupHelpView` |
| `app/Halo/Sessions/SessionPromptSheet.swift` | 5 | help button for KVM tabs |
| `app/HaloTests/PiKvmTests.swift` (new) | 2–4 | unit tests |
| `app/HaloTests/GraphicalControllerTests.swift` | 2 | KVM controller test |
| `app/HaloUITests/UITestSupport.swift` | 6 | `TestServer.kvmd*`, `addKvmComputer` |
| `app/HaloUITests/PiKvmFlowTests.swift` (new) | 6 | the iPhone flow |
| `docs/superpowers/2026-11-06-pikvm-manual-checklist.md` (new) | 7 | the manual checklist |
| `docs/superpowers/specs/2026-11-05-halo-pikvm-design.md` | 7 | §14 |

---

### Task 1: `test-kvmd` log and signal ports

**Files:**
- Modify: `crates/pikvm-testserver/src/lib.rs` (add `log_report` next to `printed`)
- Modify: `crates/pikvm-testserver/src/bin/test-kvmd.rs`
- Modify: `crates/pikvm-testserver/tests/server.rs`
- Modify: `.gitea/workflows/ci.yml` (the start step)

**Interfaces:**
- Produces: `TestKvmd::log_report(&self) -> String`; `test-kvmd --port N` listens on N, logs on N+1, toggles the signal on N+2. Log lines: `login <user> <ok|refused>`, `print <text>` (`\` as `\\`, line feeds as `\n`, carriage returns as `\r`), `key <name> <1|0>`, `button <name> <1|0>`, `move <x> <y>`, `wheel <dx> <dy>`, `unknown <hex>`, then `streams <n>`. The signal port answers `offline` or `online` (the new state) and closes.

- [ ] **Step 1: Write the failing test** at the end of `tests/server.rs`:

```rust
#[tokio::test]
async fn the_log_report_lists_sign_ins_printed_text_and_input() {
    let server = TestKvmd::start(Script::default()).await;
    assert_eq!(sign_in(&server, USER, "wrong").await.status, 403);
    let token = login(&server).await;
    let answer = call(&server, "POST", "/api/hid/print?limit=0", Some(&token), "a\\b\nc").await;
    assert_eq!(answer.status, 200);
    let mut ws = control(&server).await;
    ws.send(Message::Binary(vec![1, 1, b'K', b'e', b'y', b'A'].into()))
        .await
        .unwrap();
    eventually("the key is recorded", || !server.hid_events().is_empty()).await;
    let report = server.log_report();
    let lines: Vec<&str> = report.lines().collect();
    assert!(lines.contains(&"login admin refused"), "{report}");
    assert!(lines.contains(&"login admin ok"), "{report}");
    assert!(lines.contains(&"print a\\\\b\\nc"), "{report}");
    assert!(lines.contains(&"key KeyA 1"), "{report}");
    assert_eq!(lines.last(), Some(&"streams 1"), "{report}");
}
```

  `USER` is the file's test-account constant. If `control()` already opens `/api/ws?stream=1`, `streams 1` holds; if it opens `stream=0`, expect `streams 0`. Check the helper and use what it opens. If `sign_in` with a wrong password answers 401 rather than 403, match what `a_wrong_password_is_forbidden_and_logged_without_it` asserts.

- [ ] **Step 2: Run it to see it fail**

Run: `cargo test --locked -p halo-pikvm-testserver --test server the_log_report`
Expected: compile error, `no method named log_report`.

- [ ] **Step 3: Add `log_report`** after `printed()` in `lib.rs` (add `use std::fmt::Write as _;` at the top if it isn't there):

```rust
    /// One line per thing clients have done so far, for `test-kvmd`'s log
    /// port: `login <user> <ok|refused>`, `print <text>` (backslashes,
    /// line feeds and carriage returns escaped as `\\`, `\n` and `\r`),
    /// `key|button <name> <1|0>`, `move <x> <y>`, `wheel <dx> <dy>` and
    /// `unknown <hex>`, then `streams <n>` (control sockets asking for video).
    pub fn log_report(&self) -> String {
        let mut out = String::new();
        {
            let record = lock(&self.state.record);
            for login in &record.logins {
                let verdict = if login.ok { "ok" } else { "refused" };
                let _ = writeln!(out, "login {} {verdict}", login.user);
            }
            for text in &record.printed {
                let escaped = text
                    .replace('\\', "\\\\")
                    .replace('\n', "\\n")
                    .replace('\r', "\\r");
                let _ = writeln!(out, "print {escaped}");
            }
            for event in &record.hid {
                let _ = match event {
                    HidEvent::Key { name, down } => writeln!(out, "key {name} {}", u8::from(*down)),
                    HidEvent::Button { name, down } => {
                        writeln!(out, "button {name} {}", u8::from(*down))
                    }
                    HidEvent::Move { x, y } => writeln!(out, "move {x} {y}"),
                    HidEvent::Wheel { dx, dy } => writeln!(out, "wheel {dx} {dy}"),
                    HidEvent::Unknown(bytes) => {
                        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                        writeln!(out, "unknown {hex}")
                    }
                };
            }
        }
        let _ = writeln!(out, "streams {}", self.stream_clients());
        out
    }
```

- [ ] **Step 4: The binary.** Replace `test-kvmd.rs`'s doc comment, `HELP` and the end of `main` (from `let server = …`) so it serves the two ports, in the manner of `test-pved`:

```rust
//! TEST-ONLY fake kvmd for Halo's UI tests: `test-kvmd [--port N]` (default
//! 8443). Listens on 127.0.0.1 only, over HTTPS with a self-signed
//! certificate, and on the next two ports, which must be free too. Sign in
//! as `admin` with the password `halo-test-password` (test-only values). The
//! video is the 320x240 test clip from `halo-h264`'s fixtures, at 30 frames
//! a second.
//!
//! The next port up (8444 by default) is the log port: each connection to it
//! gets `TestKvmd::log_report`'s lines (sign-ins, typed text, input), then
//! the server closes it.
//!
//! The one after (8445) is the signal port: each connection turns the video
//! signal off if it was on and on if it was off, answers `offline` or
//! `online`, and closes.
//!
//! Once it is listening it prints one line:
//! `test-kvmd listening on 127.0.0.1:<port>, log on <port+1>, signal on <port+2>, certificate sha256 <AB:CD:…>`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use halo_pikvm_testserver::{Script, TestKvmd};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

const HELP: &str = "\
test-kvmd: a fake GL.iNet / PiKVM (kvmd 4.82) for Halo's UI tests.

Usage: test-kvmd [--port N]

  --port N   listen on 127.0.0.1:N (default 8443), with the log on N+1
             and the signal switch on N+2

Sign in as user `admin` with password `halo-test-password` (test-only values).";
```

  and, after the argument loop:

```rust
    let server = Arc::new(
        TestKvmd::start_on(&format!("127.0.0.1:{port}"), Script::default())
            .await
            .expect("bind the test port"),
    );
    let log_port = server.port() + 1;
    let logs = TcpListener::bind(("127.0.0.1", log_port))
        .await
        .expect("bind the log port");
    let signal_port = log_port + 1;
    let signals = TcpListener::bind(("127.0.0.1", signal_port))
        .await
        .expect("bind the signal port");
    let switching = server.clone();
    tokio::spawn(async move {
        let online = AtomicBool::new(true);
        while let Ok((mut stream, _)) = signals.accept().await {
            let now = !online.fetch_xor(true, Ordering::SeqCst);
            switching.set_signal(now);
            let answer: &[u8] = if now { b"online\n" } else { b"offline\n" };
            let _ = stream.write_all(answer).await;
            let _ = stream.shutdown().await;
        }
    });
    println!(
        "test-kvmd listening on 127.0.0.1:{}, log on {log_port}, signal on {signal_port}, certificate sha256 {}",
        server.port(),
        server.certificate_fingerprint()
    );
    while let Ok((mut stream, _)) = logs.accept().await {
        let report = server.log_report();
        tokio::spawn(async move {
            let _ = stream.write_all(report.as_bytes()).await;
            let _ = stream.shutdown().await;
        });
    }
```

  If `TestKvmd` isn't `Send + Sync` (so `Arc` won't cross into `tokio::spawn`), report it rather than working around it.

- [ ] **Step 5: CI.** In `.gitea/workflows/ci.yml`'s start step, change the comment's last clause to `and test-kvmd on 127.0.0.1:8443 with its log on 8444 (8445 switches its video signal, so don't probe it).` and add `&& nc -z 127.0.0.1 8444` after the `8008` probe.

- [ ] **Step 6: Rust gate.** Expect the new test to pass, then run the gate. Then run the binary once, check its line and the log port, and stop it:

```bash
target/debug/test-kvmd --port 8443 & sleep 1; nc 127.0.0.1 8444; nc 127.0.0.1 8445; nc 127.0.0.1 8445; kill %1
```

  Expected: `streams 0`, then `offline`, then `online`.

- [ ] **Step 7: Commit** `test(pikvm): test-kvmd log and signal ports for the UI tests`.

---

### Task 2: KVM tabs follow their capabilities; certificate and error wording

**Files:**
- Modify: `app/Halo/Library/Display.swift:4`
- Create: `app/Halo/Graphics/GraphicalCapabilities.swift`
- Modify: `app/Halo/Graphics/GraphicalController.swift`
- Modify: `app/Halo/Sessions/SessionTab.swift`
- Modify: `app/Halo/Sessions/CertificateDetails.swift`
- Modify: `app/Halo/Sessions/TabPhase.swift` (`CloseReason.message`)
- Modify: `app/Halo/Sessions/SessionContentView.swift` (closed case)
- Modify: `app/Halo/Graphics/SessionToolbar.swift` (Paste to Remote)
- Modify: `app/Halo/Sessions/SessionStore.swift:78` (comment only)
- Create: `app/HaloTests/PiKvmTests.swift`
- Modify: `app/HaloTests/GraphicalControllerTests.swift`

**Interfaces:**
- Consumes: generated `GraphicalCapabilities(cursorOverlay:remoteResize:clipboardSync:typeText:)`, `GraphicalSession.capabilities()`.
- Produces: `GraphicalCapabilities.desktop`, `.kvm`, `.expected(for: ProtocolTag)`; `GraphicalController.capabilities`; `SessionTab.capabilities`, `SessionTab.explainsUnsupported`; `CertificateServer.kvm`, `CertificateServer(for:)`, `CertificateServer.titleNoun`; `CloseReason.message(host:certificates:explained:explainsUnsupported:)`.

- [ ] **Step 1: Write the failing tests.** Create `app/HaloTests/PiKvmTests.swift`:

```swift
import XCTest
@testable import Halo

/// GL.iNet / PiKVM tabs (spec §7).
@MainActor
final class PiKvmTests: XCTestCase {
    private func kvmTab() -> SessionTab {
        SessionTab(hostId: "h", endpointId: "e", hostName: "kvm", graphical: .piKvm, settings: .standard)
    }

    func testAKvmIsOfferedAndItsTabStartsWithTheKvmsCapabilities() {
        XCTAssertTrue(ProtocolTag.all.contains(.piKvm), "offered in New Computer and Add Connection")
        let tab = kvmTab()
        XCTAssertEqual(tab.capabilities, .kvm)
        XCTAssertEqual(tab.graphics?.capabilities, .kvm)
        XCTAssertTrue(tab.usesCertificates)
        XCTAssertTrue(tab.explainsUnsupported)
        let vnc = SessionTab(hostId: "h", endpointId: "v", hostName: "mac", graphical: .vnc, settings: .standard)
        XCTAssertEqual(vnc.capabilities, .desktop)
        XCTAssertEqual(vnc.graphics?.capabilities, .desktop)
        XCTAssertFalse(vnc.explainsUnsupported)
        XCTAssertEqual(GraphicalCapabilities.expected(for: .proxmox), .desktop)
    }

    func testTheCertificatePromptSaysKvm() {
        var details = CertificateDetails(
            host: "10.99.1.149", port: 443, sha256: "AB:CD", subject: "CN=glkvm", issuer: "CN=glkvm",
            notBeforeMs: 0, notAfterMs: 0, trustedBySystem: false, nameMatches: false, kind: .new)
        details.server = CertificateServer(for: .piKvm)
        let wording = details.wording(now: Date(timeIntervalSince1970: 0))
        XCTAssertEqual(wording.title, "Trust This KVM?")
        XCTAssertEqual(wording.headline, "Halo hasn't seen this KVM's certificate before.")
        XCTAssertEqual(wording.server, "10.99.1.149", "443 is the KVM's usual port")
        XCTAssertEqual(wording.name, "It's issued to glkvm, not 10.99.1.149. A KVM names its own certificate "
                       + "after itself, so this is usual.")
        XCTAssertEqual(CertificateServer(for: .rdp), .windows)
        XCTAssertEqual(CertificateServer(for: .proxmox), .proxmox)
        details.server = .proxmox
        XCTAssertEqual(details.wording(now: Date(timeIntervalSince1970: 0)).title, "Trust This Server?")
    }

    func testAKvmsUnsupportedSentenceStandsAlone() {
        let noH264 = CloseReason.unsupported(what: "This KVM doesn't offer H.264 video.")
        XCTAssertEqual(noH264.message(host: "kvm", explainsUnsupported: true), "This KVM doesn't offer H.264 video.")
        XCTAssertEqual(noH264.message(host: "kvm"),
                       "kvm needs something Halo doesn't support yet: This KVM doesn't offer H.264 video.")
    }
}
```

  And in `GraphicalControllerTests.swift`, after `testTheRemoteCopyingWhatWeSentAfterSomethingElseReachesThePasteboard`:

```swift
    func testAKvmDrawsNoCursorAsksForNoSizeAndSendsNoClipboard() async throws {
        let (c, board) = connected()
        c.capabilities = .kvm
        let shape = try XCTUnwrap(RemoteCursor(width: 1, height: 1, hotspotX: 0, hotspotY: 0, rgba: Data(count: 4)))
        c.setCursor(shape)
        c.pointerMoved(to: CGPoint(x: 10, y: 20), at: 1)
        XCTAssertNil(c.cursorPlacement, "the KVM's pointer is in the video")
        #if os(macOS)
        XCTAssertFalse(c.view.hidesSystemCursor, "the Mac keeps its own pointer")
        #endif
        requests = []
        c.viewResized(pixels: CGSize(width: 900, height: 700))
        await settle()
        XCTAssertTrue(requests.isEmpty, "a KVM's size is the computer's")
        var sent: [String] = []
        c.onClipboard = { sent.append($0); return true }
        board.text = "copied"
        XCTAssertFalse(c.pasteToRemote("copied"))
        c.focusChanged(true)
        c.tick(now: 10)
        XCTAssertTrue(sent.isEmpty, "a KVM has no shared clipboard")
        c.capabilities = .desktop
        XCTAssertTrue(c.pasteToRemote("copied"), "a desktop session's capabilities turn it back on")
    }
```

- [ ] **Step 2: Run them to see them fail** (the macOS test command from the app gate, `-only-testing:HaloTests/PiKvmTests -only-testing:HaloTests/GraphicalControllerTests`). Expected: compile errors for `capabilities`, `.kvm`, `explainsUnsupported`, `CertificateServer(for:)`.

- [ ] **Step 3: The protocol list.** `Display.swift`:

```swift
    static let all: [ProtocolTag] = [.rdp, .ssh, .vnc, .screenSharing, .proxmox, .piKvm]
```

  and `SessionStore.swift`'s comment on `canConnect`: `/// Every protocol connects: SSH, Remote Desktop, VNC, Screen Sharing, Proxmox Console and GL.iNet / PiKVM.`

- [ ] **Step 4: Capabilities.** Create `app/Halo/Graphics/GraphicalCapabilities.swift`:

```swift
import Foundation

/// What each kind of graphical tab can do before its session says so.
/// `GraphicalSession.capabilities()` replaces it once a session opens.
extension GraphicalCapabilities {
    /// RDP, VNC, Screen Sharing and Proxmox Console.
    static let desktop = GraphicalCapabilities(cursorOverlay: true, remoteResize: true, clipboardSync: true,
                                               typeText: false)
    /// GL.iNet / PiKVM: the pointer is in the video, the size is the computer's
    /// HDMI output, and the clipboard can only be typed.
    static let kvm = GraphicalCapabilities(cursorOverlay: false, remoteResize: false, clipboardSync: false,
                                           typeText: true)

    static func expected(for tag: ProtocolTag) -> GraphicalCapabilities {
        tag == .piKvm ? .kvm : .desktop
    }
}
```

- [ ] **Step 5: The controller.** In `GraphicalController.swift`:
  - after `private(set) var settings: GraphicalSettings`, add:

```swift
    /// What the session's remote end can do (the tab sets it when a session
    /// opens). Without `cursorOverlay` nothing is drawn at the pointer and
    /// the Mac keeps its own; without `remoteResize` the remote is never
    /// asked to match the view; without `clipboardSync` the pasteboard is
    /// never sent.
    var capabilities: GraphicalCapabilities {
        didSet {
            guard capabilities != oldValue else { return }
            clipboard.enabled = sendsClipboard
            cursorChanged()
        }
    }

    private var sendsClipboard: Bool { settings.clipboard && !settings.viewOnly && capabilities.clipboardSync }
```

  - in `init`, replace `clipboard.enabled = settings.clipboard && !settings.viewOnly` with:

```swift
        capabilities = .expected(for: tag)
        clipboard.enabled = settings.clipboard && !settings.viewOnly && capabilities.clipboardSync
```

    (`capabilities` must be assigned before the first use of `self`; put it right after `self.settings = settings`.)
  - in `update(settings:)`, replace `clipboard.enabled = settings.clipboard && !settings.viewOnly` with `clipboard.enabled = sendsClipboard`;
  - `cursorPlacement`'s guard becomes `guard live, capabilities.cursorOverlay, let pointer, !cursorHidden,`;
  - in `cursorChanged()`: `view.hidesSystemCursor = live && capabilities.cursorOverlay && (cursor != nil || cursorHidden)`;
  - `requestFittingSize()`'s first guard starts `guard capabilities.remoteResize, source != nil,`, and its doc comment gains `A KVM never resizes the remote.`

- [ ] **Step 6: Certificates.** In `CertificateDetails.swift`, replace `CertificateServer` with:

```swift
/// Whose certificate a prompt shows: a Windows computer's (RDP), a Proxmox
/// VE server's or a KVM's (GL.iNet / PiKVM). The wording differs a little.
enum CertificateServer: Equatable {
    case windows
    case proxmox
    case kvm

    init(for tag: ProtocolTag) {
        switch tag {
        case .proxmox: self = .proxmox
        case .piKvm: self = .kvm
        default: self = .windows
        }
    }

    var defaultPort: UInt16 {
        switch self {
        case .windows: 3389
        case .proxmox: 8006
        case .kvm: 443
        }
    }

    /// "computer", "server" or "KVM".
    var noun: String {
        switch self {
        case .windows: "computer"
        case .proxmox: "server"
        case .kvm: "KVM"
        }
    }

    /// The title's word: "Computer", "Server" or "KVM".
    var titleNoun: String { self == .kvm ? noun : noun.capitalized }

    var renewer: String {
        switch self {
        case .windows: "Windows renews its own certificate"
        case .proxmox: "Proxmox VE renews its certificates"
        case .kvm: "A KVM can make a new certificate when it's reset or updated"
        }
    }
}
```

  In `wording(now:…)`, the title becomes `"Trust This \(server.titleNoun)?"`. In `nameNote`, add:

```swift
        case .kvm:
            "It's issued to \(commonName), not \(host). A KVM names its own certificate after itself, "
                + "so this is usual."
```

  Update the doc comment on `CertificateDetails` to "An RDP, Proxmox or KVM server's TLS certificate". In `SessionTab.apply`, replace `details.server = endpointProtocol == .proxmox ? .proxmox : .windows` with `details.server = CertificateServer(for: endpointProtocol)`.

- [ ] **Step 7: Errors.** In `TabPhase.swift`, `CloseReason.message` gains a parameter and its doc a sentence:

```swift
    /// … `explainsUnsupported`: an "unsupported" reason is a whole sentence
    /// (GL.iNet / PiKVM: "This KVM doesn't offer H.264 video.").
    func message(host: String, certificates: Bool = false, explained: Bool = false,
                 explainsUnsupported: Bool = false) -> String {
```

  and its `.unsupported` case:

```swift
        case .unsupported(let what):
            explainsUnsupported && !what.isEmpty ? what : "\(host) needs something Halo doesn't support yet: \(what)"
```

- [ ] **Step 8: The tab.** In `SessionTab.swift`:
  - after `var sendsClipboard = true`, add:

```swift
    /// Graphical tabs: what the remote end can do; the protocol's expected
    /// set until a session opens, then the session's (the toolbar reads it).
    var capabilities: GraphicalCapabilities = .desktop {
        didSet { graphics?.capabilities = capabilities }
    }
```

  - in the graphical `init`, after `sendsClipboard = settings.clipboard`, add `capabilities = .expected(for: tag)` (the controller sets its own in its `init`; `didSet` doesn't run in an initializer);
  - `usesCertificates` becomes:

```swift
    /// RDP, Proxmox and KVM servers prove themselves with a certificate, not a host key.
    var usesCertificates: Bool { [.rdp, .proxmox, .piKvm].contains(endpointProtocol) }

    /// GL.iNet / PiKVM: an "unsupported" close is a sentence for the user.
    var explainsUnsupported: Bool { endpointProtocol == .piKvm }
```

  - in `attach(_:)`, in the `if case .graphical(let s) = session { startAudio(s) }` line's block, set the session's capabilities first:

```swift
        if case .graphical(let s) = session {
            capabilities = s.capabilities()
            startAudio(s)
        }
```

- [ ] **Step 9: The closed overlay.** In `SessionContentView.swift`'s `.closed` case:

```swift
                Text(reason.message(host: tab.hostName, certificates: tab.usesCertificates,
                                    explained: tab.endpointProtocol == .proxmox,
                                    explainsUnsupported: tab.explainsUnsupported))
```

- [ ] **Step 10: The toolbar.** In `SessionToolbarItems`, `if tab.sendsClipboard { PasteToRemoteButton(tab: tab) }` becomes `if tab.sendsClipboard && tab.capabilities.clipboardSync { PasteToRemoteButton(tab: tab) }`.

- [ ] **Step 11: Run the app gate.** All tests pass, including the four new ones.

- [ ] **Step 12: Commit** `feat(app): GL.iNet / PiKVM tabs follow their capabilities; KVM certificate and error wording`.

---

### Task 3: "No video from the computer"

**Files:**
- Modify: `app/Halo/Sessions/SessionTab.swift`
- Modify: `app/Halo/Sessions/SessionContentView.swift`
- Modify: `app/HaloTests/PiKvmTests.swift`

**Interfaces:**
- Produces: `SessionTab.videoSignal: Bool`; `NoSignalOverlay` (accessibility identifier `noSignal`).

- [ ] **Step 1: Write the failing test** in `PiKvmTests`:

```swift
    func testTheSignalFollowsTheEventsAndANewSessionStartsWithIt() {
        let tab = kvmTab()
        XCTAssertTrue(tab.videoSignal)
        tab.apply(.videoSignal(online: false))
        XCTAssertFalse(tab.videoSignal)
        tab.apply(.videoSignal(online: true))
        XCTAssertTrue(tab.videoSignal)
        tab.apply(.videoSignal(online: false))
        tab.apply(.closed(reason: .network(kind: .lost)))
        XCTAssertTrue(tab.videoSignal, "a closed tab shows its closed overlay, not the lost signal")
    }
```

- [ ] **Step 2: Run it to see it fail** (`-only-testing:HaloTests/PiKvmTests`). Expected: `value of type 'SessionTab' has no member 'videoSignal'`.

- [ ] **Step 3: The state.** In `SessionTab.swift`, after `capabilities`:

```swift
    /// GL.iNet / PiKVM: the computer behind the KVM is sending video. False
    /// shows "No video from the computer" over the last frame.
    var videoSignal = true
```

  In `attach(_:)`, after `guestStatus = nil`, add `videoSignal = true`. In `apply(_:)`, replace the `.videoSignal` case with:

```swift
        case .videoSignal(let online):
            videoSignal = online
```

  and in the `.closed` case add `videoSignal = true` after `prompt = nil`.

- [ ] **Step 4: The overlay.** In `SessionContentView`'s `ZStack`, right after the `if !graphics.canDraw { … }` block (inside the `else if let graphics` branch):

```swift
                if tab.phase == .connected && !tab.videoSignal {
                    NoSignalOverlay()
                }
```

  and at the end of the file:

```swift
/// GL.iNet / PiKVM: the computer behind the KVM sends no video (it's off,
/// asleep or unplugged). Shown over the last frame; input still goes through.
struct NoSignalOverlay: View {
    var body: some View {
        Label("No video from the computer", systemImage: "video.slash")
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .background(.regularMaterial, in: Capsule())
            .allowsHitTesting(false)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("noSignal")
    }
}
```

- [ ] **Step 5: Run the app gate.**

- [ ] **Step 6: Commit** `feat(app): "No video from the computer" over a KVM tab's last frame`.

---

### Task 4: Type Clipboard

**Files:**
- Create: `app/Halo/Graphics/TypeClipboard.swift`
- Modify: `app/Halo/Graphics/GraphicalController.swift` (`typeText`)
- Modify: `app/Halo/Sessions/SessionTab.swift`
- Modify: `app/Halo/Graphics/SessionToolbar.swift`
- Modify: `app/HaloTests/PiKvmTests.swift`

**Interfaces:**
- Consumes: generated `pikvmUntypableCharacters(text:) -> [String]`, `InputEvent.text(text:)`.
- Produces: `TypeClipboard.check(_:untypable:) -> TypeClipboard.Check` (`.nothing`, `.tooLarge`, `.ready`, `.confirm(Question)`), `TypeClipboard.Question { title, message }`, `TypeClipboard.list(_:)`, `TypeClipboard.confirmAbove` (1024), `TypeClipboard.maxBytes` (1 MiB), `TypeClipboard.tooLargeNotice`; `GraphicalController.typeText(_:)`; `SessionTab.PendingType { text, question }`, `SessionTab.pendingType`, `SessionTab.typeClipboard(_:)`, `SessionTab.type(_:)`; `TypeClipboardButton` (identifier `typeClipboard`; alert buttons `Cancel` and `Type`).

- [ ] **Step 1: Write the failing tests** in `PiKvmTests`:

```swift
    func testTypeClipboardChecksLengthAndUntypableCharacters() {
        let none: (String) -> [String] = { _ in [] }
        XCTAssertEqual(TypeClipboard.check("", untypable: none), .nothing)
        XCTAssertEqual(TypeClipboard.check("hello", untypable: none), .ready)
        XCTAssertEqual(TypeClipboard.check(String(repeating: "a", count: 1024), untypable: none), .ready)
        XCTAssertEqual(TypeClipboard.check(String(repeating: "a", count: TypeClipboard.maxBytes + 1)), .tooLarge)
        guard case .confirm(let long) = TypeClipboard.check(String(repeating: "a", count: 1025), untypable: none) else {
            return XCTFail("long text asks first")
        }
        XCTAssertEqual(long.title, "Type 1025 Characters?")
        XCTAssertEqual(long.message, "Halo types the clipboard as key presses, so this takes a while. "
                       + "Keep the computer's window in front until it's done.")
        guard case .confirm(let skips) = TypeClipboard.check("café") else {
            return XCTFail("Rust says é can't be typed")
        }
        XCTAssertEqual(skips.title, "Skip Some Characters?")
        XCTAssertEqual(skips.message, "The KVM can't type \u{201C}é\u{201D}, so Halo will skip it.")
        XCTAssertEqual(TypeClipboard.check("line one\nline\ttwo"), .ready, "line breaks and tabs are typed")
    }

    func testListsNameUpToFiveCharacters() {
        XCTAssertEqual(TypeClipboard.list(["é"]), "\u{201C}é\u{201D}")
        XCTAssertEqual(TypeClipboard.list(["é", "ü"]), "\u{201C}é\u{201D} and \u{201C}ü\u{201D}")
        XCTAssertEqual(TypeClipboard.list(["a", "b", "c"]), "\u{201C}a\u{201D}, \u{201C}b\u{201D} and \u{201C}c\u{201D}")
        XCTAssertEqual(TypeClipboard.list(["1", "2", "3", "4", "5", "6", "7"]),
                       "\u{201C}1\u{201D}, \u{201C}2\u{201D}, \u{201C}3\u{201D}, \u{201C}4\u{201D}, "
                       + "\u{201C}5\u{201D} and 2 more")
    }

    func testTheTabTypesAtOnceOrAfterTheQuestion() {
        let tab = kvmTab()
        var typed: [InputEvent] = []
        tab.graphics?.onInput = { typed.append($0) }
        tab.typeClipboard("")
        XCTAssertTrue(typed.isEmpty)
        tab.typeClipboard("hello")
        XCTAssertEqual(typed, [.text(text: "hello")])
        tab.typeClipboard("café")
        XCTAssertEqual(typed.count, 1, "asks first")
        let pending = tab.pendingType
        XCTAssertEqual(pending?.question.title, "Skip Some Characters?")
        tab.pendingType = nil // Cancel
        XCTAssertEqual(typed.count, 1)
        tab.typeClipboard("café")
        tab.type(tab.pendingType!)
        XCTAssertNil(tab.pendingType)
        XCTAssertEqual(typed.last, .text(text: "café"))
        tab.typeClipboard(String(repeating: "a", count: TypeClipboard.maxBytes + 1))
        XCTAssertEqual(tab.notice, TypeClipboard.tooLargeNotice)
        XCTAssertEqual(typed.count, 2)
    }
```

  When long text also has characters the KVM can't type, the title is the length's and the message has both paragraphs, separated by a blank line. That case gets no test of its own.

- [ ] **Step 2: Run them to see them fail.** Expected: `cannot find 'TypeClipboard' in scope`.

- [ ] **Step 3: The checks.** Create `app/Halo/Graphics/TypeClipboard.swift`:

```swift
import Foundation

/// Type Clipboard's checks (spec §7). A KVM types the clipboard as key
/// presses, so long text and characters it can't type are asked about first.
enum TypeClipboard {
    /// Text longer than this many characters asks first.
    static let confirmAbove = 1024
    /// Text over this many UTF-8 bytes isn't typed at all, as for Paste to Remote.
    static let maxBytes = 1024 * 1024
    static let tooLargeNotice = "Clipboard text is too large. Copy at most 1 MiB and try again."

    struct Question: Equatable {
        var title: String
        var message: String
    }

    enum Check: Equatable {
        case nothing
        case tooLarge
        case ready
        case confirm(Question)
    }

    /// `untypable` lists the characters the KVM can't type: Rust's
    /// `pikvmUntypableCharacters` (tests pass their own).
    static func check(_ text: String,
                      untypable: (String) -> [String] = { pikvmUntypableCharacters(text: $0) }) -> Check {
        if text.isEmpty { return .nothing }
        if text.utf8.count > maxBytes { return .tooLarge }
        let long = text.count > confirmAbove
        let skipped = untypable(text)
        if !long && skipped.isEmpty { return .ready }
        var paragraphs: [String] = []
        if long {
            paragraphs.append("Halo types the clipboard as key presses, so this takes a while. "
                + "Keep the computer's window in front until it's done.")
        }
        if !skipped.isEmpty {
            paragraphs.append("The KVM can't type \(list(skipped)), so Halo will skip \(skipped.count == 1 ? "it" : "them").")
        }
        let title = long ? "Type \(text.count) Characters?" : "Skip Some Characters?"
        return .confirm(Question(title: title, message: paragraphs.joined(separator: "\n\n")))
    }

    /// "“é”", "“é” and “ü”", "“a”, “b” and “c”"; past five, "and N more".
    static func list(_ characters: [String]) -> String {
        var items = characters.prefix(5).map { "\u{201C}\($0)\u{201D}" }
        if characters.count > 5 { items.append("\(characters.count - 5) more") }
        guard let last = items.popLast() else { return "" }
        return items.isEmpty ? last : items.joined(separator: ", ") + " and " + last
    }
}
```

  If "Keep the computer's window in front" turns out to be wrong for kvmd (it types into whatever the target computer has in focus), the sentence is still right: the target's focused window gets the keys.

- [ ] **Step 4: The controller.** In `GraphicalController.swift`, after `send(_ combo:)`:

```swift
    /// Type Clipboard (KVM): the remote end types the text as key presses.
    /// Not wrapped in sticky modifiers: ⌘ held around a paste would turn it into shortcuts.
    func typeText(_ text: String) {
        onInput?(.text(text: text))
    }
```

- [ ] **Step 5: The tab.** In `SessionTab.swift`, after `videoSignal`:

```swift
    /// Type Clipboard's question and the text it is about (the toolbar's alert).
    struct PendingType: Equatable {
        var text: String
        var question: TypeClipboard.Question
    }

    /// GL.iNet / PiKVM: text Type Clipboard asks about before typing it.
    var pendingType: PendingType?
```

  and after `retryNow()`:

```swift
    /// Type Clipboard: types `text` at once, or asks first when it's long or
    /// has characters the KVM can't type. Empty text does nothing; text over
    /// 1 MiB is refused with a notice.
    func typeClipboard(_ text: String) {
        switch TypeClipboard.check(text) {
        case .nothing: break
        case .tooLarge: notice = TypeClipboard.tooLargeNotice
        case .ready: graphics?.typeText(text)
        case .confirm(let question): pendingType = PendingType(text: text, question: question)
        }
    }

    /// The alert's Type: types the text it asked about.
    func type(_ pending: PendingType) {
        pendingType = nil
        graphics?.typeText(pending.text)
    }
```

- [ ] **Step 6: The button.** In `SessionToolbar.swift`, `SessionToolbarItems` gets the button after Paste to Remote:

```swift
            if tab.capabilities.typeText { TypeClipboardButton(tab: tab) }
```

  update its doc comment's list to "…, Send Keys, Paste to Remote or Type Clipboard, …", and add after `PasteToRemoteButton`:

```swift
/// GL.iNet / PiKVM: types the pasteboard's text into the computer as key
/// presses, asking first when it's long or has characters the KVM can't type.
/// iOS: a system paste button, so the pasteboard is read only on this tap,
/// without the paste prompt.
struct TypeClipboardButton: View {
    let tab: SessionTab

    var body: some View {
        button
            .help("Type Clipboard")
            .accessibilityIdentifier("typeClipboard")
            .alert(tab.pendingType?.question.title ?? "", isPresented: Binding(
                get: { tab.pendingType != nil }, set: { if !$0 { tab.pendingType = nil } }
            ), presenting: tab.pendingType) { pending in
                Button("Cancel", role: .cancel) { tab.pendingType = nil }
                    .keyboardShortcut(.defaultAction)
                Button("Type") { tab.type(pending) }
            } message: { pending in
                Text(pending.question.message)
            }
    }

    @ViewBuilder private var button: some View {
        #if os(iOS)
        PasteButton(payloadType: String.self) { strings in
            let text = strings.joined(separator: "\n")
            Task { @MainActor in tab.typeClipboard(text) }
        }
        #else
        Button("Type Clipboard", systemImage: "keyboard.badge.ellipsis") {
            tab.typeClipboard(tab.graphics?.pasteboard.string ?? "")
        }
        #endif
    }
}
```

- [ ] **Step 7: Run the app gate.**

- [ ] **Step 8: Commit** `feat(app): Type Clipboard for GL.iNet / PiKVM tabs`.

---

### Task 5: Sign-in help

**Files:**
- Create: `app/Halo/Sessions/SetupHelp.swift`
- Modify: `app/Halo/Sessions/ProxmoxHelp.swift`
- Modify: `app/Halo/Sessions/SessionPromptSheet.swift` (after the API token's help section)
- Modify: `app/HaloTests/PiKvmTests.swift`

**Interfaces:**
- Produces: `SetupHelpView(title:steps:footnote:doneIdentifier:)`; `PiKvmHelp.title`, `.steps`, `.footnote`; `PiKvmHelpButton` (identifier `pikvmHelp`, its sheet's Done `pikvmHelpDone`).

- [ ] **Step 1: Write the failing test** in `PiKvmTests`:

```swift
    func testTheHelpCoversTheLoginTwoFactorCodesAndTheCertificate() {
        XCTAssertEqual(PiKvmHelp.title, "Signing In to a KVM")
        let text = PiKvmHelp.steps.joined(separator: " ")
        XCTAssertTrue(text.contains("web page"), text)
        XCTAssertTrue(text.contains("two-factor"), text)
        XCTAssertTrue(text.contains("certificate"), text)
    }
```

- [ ] **Step 2: Run it to see it fail.** Expected: `cannot find 'PiKvmHelp' in scope`.

- [ ] **Step 3: The shared view and the KVM's help.** Create `app/Halo/Sessions/SetupHelp.swift`:

```swift
import SwiftUI

/// Numbered setup steps in a sheet, with a footnote and Done (Proxmox's
/// and the KVM's help).
struct SetupHelpView: View {
    @Environment(\.dismiss) private var dismiss
    let title: String
    let steps: [String]
    let footnote: String
    let doneIdentifier: String

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    ForEach(Array(steps.enumerated()), id: \.offset) { index, step in
                        Label {
                            Text(step)
                        } icon: {
                            Text("\(index + 1).").monospacedDigit()
                        }
                    }
                } footer: {
                    Text(footnote)
                }
            }
            .formStyle(.grouped)
            .navigationTitle(title)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                        .accessibilityIdentifier(doneIdentifier)
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 420, minHeight: 360)
        #endif
    }
}

/// How to sign in to a GL.iNet or PiKVM KVM (spec §7's setup help).
enum PiKvmHelp {
    static let title = "Signing In to a KVM"

    static let steps = [
        "Use the user name and password you sign in to the KVM's web page with (often admin).",
        "If the KVM asks for a two-factor code, type the code right after the password, with nothing in between.",
        "The first time you connect, Halo shows the KVM's certificate. GL.iNet and PiKVM devices make their own, "
            + "so it says self-signed: check that it's your KVM's address and trust it.",
    ]

    static let footnote = "Halo shows the KVM's H.264 video. A PiKVM that only sends JPEG isn't supported."
}

/// "Signing In to a KVM…": opens the KVM's help in a sheet.
struct PiKvmHelpButton: View {
    @State private var showing = false

    var body: some View {
        Button("Signing In to a KVM…", systemImage: "questionmark.circle") { showing = true }
            .accessibilityIdentifier("pikvmHelp")
            .sheet(isPresented: $showing) {
                SetupHelpView(title: PiKvmHelp.title, steps: PiKvmHelp.steps, footnote: PiKvmHelp.footnote,
                              doneIdentifier: "pikvmHelpDone")
            }
    }
}
```

- [ ] **Step 4: Proxmox uses it.** In `ProxmoxHelp.swift`, replace `ProxmoxHelpView`'s whole body (and its `@Environment(\.dismiss)`) with:

```swift
struct ProxmoxHelpView: View {
    var body: some View {
        SetupHelpView(title: ProxmoxHelp.title, steps: ProxmoxHelp.steps, footnote: ProxmoxHelp.footnote,
                      doneIdentifier: "proxmoxHelpDone")
    }
}
```

- [ ] **Step 5: The prompt.** In `CredentialPromptView.body`, the token help section becomes:

```swift
            if isToken {
                Section {
                    ProxmoxHelpButton()
                }
            } else if tab.endpointProtocol == .piKvm {
                Section {
                    PiKvmHelpButton()
                }
            }
```

- [ ] **Step 6: Run the app gate.**

- [ ] **Step 7: Commit** `feat(app): sign-in help for GL.iNet / PiKVM`.

---

### Task 6: The iPhone UI test against `test-kvmd`

**Files:**
- Modify: `app/HaloUITests/UITestSupport.swift`
- Create: `app/HaloUITests/PiKvmFlowTests.swift`

**Interfaces:**
- Consumes: Task 1's ports and log lines; identifiers from Tasks 2–5 (`typeClipboard`, `noSignal`, `pikvmHelp`, `pikvmHelpDone`), and the existing `certificateConnect`, `promptUser`, `promptSecret`, `promptConnect`, `pasteToRemote`.
- Produces: `TestServer.kvmdIsRunning`, `TestServer.kvmdLog()`, `TestServer.waitForKvmdLog(timeout:_:)`, `TestServer.setKvmdSignal(online:)`, `XCTestCase.addKvmComputer(_:in:)`.

- [ ] **Step 1: Test support.** In `UITestSupport.swift`'s `TestServer`, extend the doc comment with `…, and test-kvmd (from crates/pikvm-testserver) on 127.0.0.1:8443 with its log on 8444 and its signal switch on 8445.`, then add:

```swift
    static var kvmdIsRunning: Bool { portOpen(8443) }

    /// What `test-kvmd` has seen so far: `login <user> <ok|refused>`,
    /// `print <text>`, `key <name> <1|0>`, … then `streams <n>`. It covers
    /// the server's whole life, so tests compare counts.
    static func kvmdLog() -> [String] { log(port: 8444) }

    /// Waits until `test-kvmd`'s log passes `check`.
    static func waitForKvmdLog(timeout: TimeInterval = 10, _ check: ([String]) -> Bool) -> Bool {
        wait(timeout, for: kvmdLog, check)
    }

    /// Turns `test-kvmd`'s video signal on or off. Each connection to its
    /// signal port flips it and answers the new state.
    static func setKvmdSignal(online: Bool) {
        let wanted = online ? "online" : "offline"
        for _ in 0..<2 where log(port: 8445).first == wanted { return }
    }
```

  `setKvmdSignal` flips at most twice: the first flip either lands on the wanted state or the second one does. (`where` is checked on each pass, so each pass is one flip.) Inside the `#if os(iOS)` extension, after `addProxmoxComputer`:

```swift
    /// Adds a computer at 127.0.0.1 with one connection, GL.iNet / PiKVM on
    /// port 8443 (`test-kvmd`), and goes back to the list.
    @MainActor
    func addKvmComputer(_ name: String, in app: XCUIApplication) {
        app.element("addMenu").tap()
        app.element("newComputer").tap()
        let n = app.textFields["newComputerName"]
        XCTAssertTrue(n.waitForExistence(timeout: 5))
        n.tap(); n.typeText(name)
        let a = app.textFields["newComputerAddress"]
        a.tap(); a.typeText("127.0.0.1")
        app.switches["protocol-ssh"].switches.firstMatch.tap()
        let kvm = app.switches["protocol-piKvm"]
        kvm.scrollIntoView(in: app)
        kvm.switches.firstMatch.tap()
        app.buttons["createComputer"].tap()
        let row = app.buttons["node-\(name)"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.swipeLeft()
        app.buttons["edit-\(name)"].tap()
        let link = app.buttons["link-GL.iNet / PiKVM (default)"]
        link.scrollIntoView(in: app)
        link.tap()
        let port = app.textFields["input-port"]
        XCTAssertTrue(port.waitForExistence(timeout: 5))
        port.tap()
        port.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 6) + "8443")
        // Number pad has no Return: move to a text field, submit, then leave the editor.
        let other = app.textFields.allElementsBoundByIndex.first { $0.identifier != "input-port" && $0.exists && $0.isHittable }
        other?.tap()
        other?.typeText("\n")
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 5),
                      "Dismiss the keyboard before popping the connection editor")
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()
        XCTAssertTrue(row.waitForExistence(timeout: 5))
    }
```

  The link's title comes from Rust's inspector ("<protocol title> (default)"). If it differs, take it from `app.debugDescription`.

- [ ] **Step 2: The test.** Create `app/HaloUITests/PiKvmFlowTests.swift`:

```swift
import XCTest

/// GL.iNet / PiKVM on iPhone, against `test-kvmd` on 127.0.0.1:8443 (user
/// `admin`, password `halo-test-password`), whose log port shows what it got
/// and whose signal port switches its video off and on. CI starts the
/// server; this skips when it isn't running.
final class PiKvmFlowTests: XCTestCase {
    #if os(iOS)
    @MainActor
    func testAKvmSignsInTypesTheClipboardAndShowsALostSignal() throws {
        try XCTSkipUnless(TestServer.kvmdIsRunning, "test-kvmd isn't listening on 127.0.0.1:8443")
        TestServer.setKvmdSignal(online: true)
        let app = XCUIApplication.freshUnlocked()
        addKvmComputer("kvm", in: app)
        let logins = TestServer.kvmdLog().filter { $0 == "login admin ok" }.count

        // Connect: trust the KVM, read the help, sign in.
        app.buttons["node-kvm"].tap()
        let trust = app.buttons["certificateConnect"]
        XCTAssertTrue(trust.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(app.navigationBars["Trust This KVM?"].exists, app.debugDescription)
        trust.tap()
        let user = app.textFields["promptUser"]
        XCTAssertTrue(user.waitForExistence(timeout: 10))
        user.tap(); user.typeText("admin")
        let secret = app.secureTextFields["promptSecret"]
        secret.tap(); secret.typeText("halo-test-password")
        app.buttons["pikvmHelp"].tap()
        let helpDone = app.buttons["pikvmHelpDone"]
        XCTAssertTrue(helpDone.waitForExistence(timeout: 5), "the help sheet should open")
        XCTAssertTrue(app.staticTexts["Signing In to a KVM"].exists)
        helpDone.tap()
        XCTAssertTrue(app.buttons["promptConnect"].waitForExistence(timeout: 5))
        app.buttons["promptConnect"].tap()
        waitUntilConnected("kvm", in: app)
        XCTAssertTrue(TestServer.waitForKvmdLog { $0.filter { $0 == "login admin ok" }.count > logins })

        // A KVM types the clipboard; it has no shared clipboard.
        XCTAssertFalse(app.buttons["pasteToRemote"].exists)
        let typeButton = app.buttons["typeClipboard"]
        XCTAssertTrue(typeButton.waitForExistence(timeout: 5), app.debugDescription)
        UIPasteboard.general.string = "hello kvm"
        typeButton.tap()
        XCTAssertTrue(TestServer.waitForKvmdLog { $0.contains("print hello kvm") },
                      TestServer.kvmdLog().joined(separator: "\n"))

        // A character it can't type is asked about first.
        UIPasteboard.general.string = "café"
        typeButton.tap()
        let alert = app.alerts["Skip Some Characters?"]
        XCTAssertTrue(alert.waitForExistence(timeout: 5), app.debugDescription)
        // An alert lists each of its buttons twice; tap the first.
        alert.buttons["Type"].firstMatch.tap()
        XCTAssertTrue(TestServer.waitForKvmdLog { $0.contains("print café") },
                      TestServer.kvmdLog().joined(separator: "\n"))

        // No video: the overlay comes, and goes when the video returns.
        TestServer.setKvmdSignal(online: false)
        let noSignal = app.descendants(matching: .any)["noSignal"]
        XCTAssertTrue(noSignal.waitForExistence(timeout: 10), app.debugDescription)
        TestServer.setKvmdSignal(online: true)
        XCTAssertTrue(noSignal.waitForNonExistence(timeout: 10))
    }
    #endif
}
```

- [ ] **Step 3: Run it** with `test-kvmd` running (Global Constraints), after the app gate:

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -only-testing:HaloUITests/PiKvmFlowTests -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

  Expected: 1 test passes, not skipped. If the system paste button needs the user's tap and the synthesized one doesn't count, iOS shows nothing and the log never gets `print hello kvm`: report that rather than switching to a plain button.

- [ ] **Step 4: Commit** `test(app): GL.iNet / PiKVM iPhone flow against test-kvmd`.

---

### Task 7: Manual checklist and spec §14

**Files:**
- Create: `docs/superpowers/2026-11-06-pikvm-manual-checklist.md`
- Modify: `docs/superpowers/specs/2026-11-05-halo-pikvm-design.md` (append §14)

- [ ] **Step 1: The checklist.** Follow `docs/superpowers/2026-11-03-proxmox-manual-checklist.md`'s form (title, spec line, what you need, "Tick each box…", numbered sections of `- [ ]` items with sub-items). Cover spec §9's list, on the Mac and an iPhone, against the Comet at 10.99.1.149:
  1. **Setting up:** add the computer with a **GL.iNet / PiKVM** connection; its port is 443; its settings show View only and Scaling, and no resize or clipboard settings.
  2. **First connect:** **Trust This KVM?**, with the address and no `:443`, self-signed; the sign-in prompt's **Signing In to a KVM…**; a wrong password asks again; the right one connects, and the picture appears within about two seconds without the KVM's web page open anywhere.
  3. **Typing:** letters, digits and punctuation; ⌘ and ⌥ combinations; Send Keys; on iPhone the software keyboard and its extra keys.
  4. **Pointer and scroll:** clicks land where the pointer is; scrolling both ways; on the Mac, the KVM's pointer in the video follows Halo's; on iPhone, trackpad and direct touch.
  5. **Type Clipboard:** short ASCII types at once; text with é or emoji lists them and skips them; more than 1,024 characters asks first; Cancel types nothing; no Paste to Remote button.
  6. **Signal and size:** unplug HDMI → "No video from the computer" over the last frame, gone within seconds of plugging it back; a resolution change on the target resizes the picture.
  7. **Network and background:** a network drop reconnects; on iPhone, backgrounding for a minute and returning shows a live picture again.
  8. **View only:** with View only on, no input reaches the target and the toolbar shows the lock and no Type Clipboard.

- [ ] **Step 2: Spec §14.** Append to the spec:

```markdown
## 14. Changes made while planning H2

- **The Mac keeps its own pointer** over a KVM tab, and iOS draws none: Halo's overlay is off, because the target's pointer is in the video (Task 2).
- **"Unsupported" closes show the KVM's sentence alone,** such as "This KVM doesn't offer H.264 video.", through `CloseReason.message(…, explainsUnsupported:)` (Task 2).
- **The certificate prompt says "KVM":** "Trust This KVM?", with port 443 left out and its own renewal and name hints (Task 2).
- **Type Clipboard refuses text over 1 MiB** with Paste to Remote's notice. On iOS it is a system paste button, so the pasteboard is read only on that tap and iOS shows no paste prompt; on the Mac it reads the pasteboard when clicked (Task 4).
- **The sign-in help lives in the credential prompt** for KVM tabs, as Proxmox's does, and both use one `SetupHelpView` (Task 5).
- **`test-kvmd` has a log port (8444) and a signal port (8445)** for the iPhone UI test; CI waits for the log port (Tasks 1, 6).
```

  Add a bullet for each difference the tasks' ledgers recorded.

- [ ] **Step 3: Commit** `docs(pikvm): the manual checklist and spec §14 for Plan H2`.

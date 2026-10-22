# Halo SSH Sessions — Plan C2: SwiftUI terminal, tabs, prompts and keys

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Turn the app shell into a working SSH client on Mac, iPad and iPhone:
- SwiftTerm terminals in tabs;
- trust, sign-in and keyboard-interactive prompts;
- reconnect and status overlays, and Notice banners;
- an iPhone tab strip with an extra keys row;
- tabs that come back after relaunch;
- SSH key generation and import with the public key shown;
- UI tests against `test-sshd`.

**Architecture:**
- **`SessionStore`** (`@Observable`, `@MainActor`) is owned by `CoreStore`, so sessions keep running while the vault is locked. It holds `SessionTab`s.
- **Each `SessionTab`** owns:
  - a `TerminalController`, which wraps one long-lived SwiftTerm `TerminalView`;
  - the current `SshSession`, if any;
  - a task that pulls `nextEvent()` and applies each event: state, output, prompts, notices and close.
- **Views** only render tabs:
  - `SessionArea` (Mac and regular-width iPad): a tab bar over the selected tab;
  - `CompactSessionsView` (iPhone): a full-screen cover with a tab strip;
  - `SessionContentView`: the terminal, status overlay, Notice banner and prompt sheets.
- **Connecting:**
  - sidebar double-click, the context menu, ⌘↩, and the summary's Connect buttons;
  - on iPhone, a tap on a computer.

**Tech Stack:** Swift 6 with strict concurrency; SwiftUI on iOS and macOS 26; SwiftTerm 1.20.0 (exact version); UniFFI 0.32 bindings from Plan C1; XcodeGen; XCTest and XCUITest.

**Spec:** `docs/superpowers/specs/2026-10-21-halo-ssh-tabs-design.md` (§6, §7, §9 App, §10 C2), with parent spec §7.

**Builds on:** Plan C1, merged into `main` at `5942210`. Its Swift API record is `docs/superpowers/plans/2026-10-21-halo-ffi-ssh-swift-api.txt`.

**Provenance:** Every code block in this plan was compiled and run before the plan was written, in a throwaway checkout of `5942210`:
- the macOS and iOS Simulator builds, with no warnings in Halo's sources;
- 243 Rust tests;
- 57 macOS unit tests, including a live sign-in against `test-sshd`;
- the iPhone 17 Pro simulator unit and UI suite, including three SSH session flows.

Copy code exactly. If something doesn't compile or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first.
- **Xcode versions:** the dev Mac has Xcode 27 (Swift 6.4), and CI's macOS runner has Xcode 26.5 (Swift 6.3.3). Don't use Swift newer than 6.3. In particular, never use `isolated deinit`, and pass a closure, not a method reference, as a `Binding` setter (that one crashed the 6.3 compiler before).
- **Per-task gate (Rust):** if a task touches `crates/`, these must pass:
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
- **Per-task gate (app):** after `xcodegen generate --spec app/project.yml`, both builds must succeed with no `warning:` or `error:` lines from `app/Halo/`:
  ```bash
  xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
  xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
  ```
  Tasks that add tests also run them (each task says which). Re-run `xcodegen generate` whenever a task adds a Swift file, or the new file isn't in the project.
- **SwiftTerm runs a build-tool plugin:** every `xcodebuild` needs `-skipPackagePluginValidation`.
- **`test-sshd`:** the live unit test and the UI session flows sign in to it on `127.0.0.1:2222`, as user `halo` with password `halo-test`.
  - Start it with `cargo build -p halo-ssh-testserver --bin test-sshd && (nohup target/debug/test-sshd --port 2222 >/tmp/test-sshd.log 2>&1 &)`.
  - Those tests `XCTSkip` when it isn't listening. CI starts it (Task 7).
- **Simulator runs:** never run two `xcodebuild test` runs against the same simulator at once. The second one fails with "Busy … failed preflight checks", or restarts the other's runner.
- **Secrets:** never print or log a password, passphrase or private key, and never log `CredentialAnswer`.
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec

- **Saved tabs file:** `session-tabs.json` in Halo's data folder stores each tab's **host id and endpoint id**. The spec said endpoint ids only; there's no FFI lookup from endpoint to host.
- **Cursor:** the terminal uses a **steady block cursor**. It's Terminal.app's default and saves battery, and a blinking caret also keeps XCUITest from ever seeing the app idle (each UI step then waits 60 s). Programs can still change the cursor style.
- **iPhone taps:** tapping a computer in the tree, or in Favorites, connects its default connection when that connection is SSH, and otherwise opens the editor. Swiping offers **Edit**. Search results still open the editor.
- **Mac menus:** ⌘W closes the selected tab, or the window when no tabs are open. It replaces File ▸ Close. A new **Session** menu has:
  - Connect (⌘↩) and Connect in New Tab (⌥⌘↩);
  - next and previous tab (⌃Tab / ⌃⇧Tab), and tabs 1–9 (⌘9 is the last tab);
  - Bigger, Smaller and Actual Size (⌘+ / ⌘− / ⌘0).

  On iPad, the same shortcuts come from hidden buttons, and a toolbar **Connect** button handles ⌘↩.
- **Edit Connection:** on Mac and iPad it selects that connection in the sidebar and opens the inspector. On iPhone it closes the sessions screen and pushes the connection's editor.
- **Notice banners** (C1 fix round): `SessionEvent.notice` shows a dismissible banner over the terminal, which fades after 10 s.
- **New SSH keys in the credential editor** go through `importSshKey`, which checks the key and its passphrase. The editor offers **Save passphrase**, on by default. Editing an existing key credential still uses `updateCredential`.
- **Returning to the foreground** calls `networkChanged(true)`, so sessions already waiting to reconnect retry at once. A connection that iOS killed while suspended is noticed when the socket errors, or by keepalive within about 90 s. Checking a session on return is a follow-up; see the manual checklist.

---

### Task 1: Rust — the SSH theme becomes a picker

**Files:**
- Modify: `crates/ffi/src/inspector.rs`

**Interfaces:**
- **Produces:** the inspector's `ssh.theme` field is `FieldKind::Choice`, with options `default` ("Match system"), `solarized-dark`, `solarized-light` and `dracula`.
  - Its value is `FieldValue::Choice { id }`.
  - Setting `Choice { id }` stores the id as the setting's text. Ids outside the list are refused with `Invalid`.
  - The existing Swift `FieldRow` already renders choices, so no Swift changes.

- [ ] **Step 1: Write the failing test and the change.** Apply this to `crates/ffi/src/inspector.rs`. It adds `theme_options`, `is_theme` and the `TextChoice` adapter, uses them for `ssh.theme`, and adds the test `the_terminal_theme_is_a_choice`.

```diff
diff --git a/crates/ffi/src/inspector.rs b/crates/ffi/src/inspector.rs
index 38ba1d7..4b3c121 100644
--- a/crates/ffi/src/inspector.rs
+++ b/crates/ffi/src/inspector.rs
@@ -437,6 +437,62 @@ fn any<T>(_: &T) -> bool {
 
 type Fields<S, E> = Vec<Box<dyn SettingField<S, E>>>;
 
+/// The terminal themes the app ships (`TerminalTheme` in Swift).
+fn theme_options() -> Vec<ChoiceOption> {
+    [
+        ("default", "Match system"),
+        ("solarized-dark", "Solarized Dark"),
+        ("solarized-light", "Solarized Light"),
+        ("dracula", "Dracula"),
+    ]
+    .into_iter()
+    .map(|(id, label)| ChoiceOption {
+        id: id.into(),
+        label: label.into(),
+    })
+    .collect()
+}
+
+fn is_theme(s: &String) -> bool {
+    theme_options().iter().any(|o| o.id == *s)
+}
+
+/// A free-text setting shown and set as a choice among known values. A stored
+/// value outside the list (say, from a newer version) still shows, as its id.
+struct TextChoice<S, E> {
+    inner: Box<dyn SettingField<S, E>>,
+    options: fn() -> Vec<ChoiceOption>,
+}
+
+impl<S, E> SettingField<S, E> for TextChoice<S, E> {
+    fn key(&self) -> &'static str {
+        self.inner.key()
+    }
+
+    fn model(&self, own: &S, eff: &E, tree: &Tree) -> FieldModel {
+        let mut model = self.inner.model(own, eff, tree);
+        model.kind = FieldKind::Choice {
+            options: (self.options)(),
+        };
+        if let FieldValue::Text { value } = &model.value {
+            model.value = FieldValue::Choice { id: value.clone() };
+        }
+        model
+    }
+
+    fn set(&self, own: &mut S, input: &FieldInput) -> Result<(), HaloError> {
+        let input = match input {
+            FieldInput::Set {
+                value: FieldValue::Choice { id },
+            } => FieldInput::Set {
+                value: FieldValue::Text { value: id.clone() },
+            },
+            other => other.clone(),
+        };
+        self.inner.set(own, &input)
+    }
+}
+
 fn rdp_fields() -> Fields<RdpSettings, EffectiveRdp> {
     vec![
         field!("rdp.resolution", "Resolution", FieldKind::Resolution, any, RdpSettings, EffectiveRdp, display.resolution; resolution),
@@ -455,7 +511,10 @@ fn ssh_fields() -> Fields<SshSettings, EffectiveSsh> {
         field!("ssh.term_type", "Terminal type", text("xterm-256color"), |s: &String| !s.is_empty(), SshSettings, EffectiveSsh, term_type; term_type),
         field!("ssh.font_family", "Font", text("SF Mono"), |s: &String| !s.is_empty(), SshSettings, EffectiveSsh, font_family; font_family),
         field!("ssh.font_size", "Font size", FieldKind::Integer { min: 6, max: 72 }, |v: &u16| (6..=72).contains(v), SshSettings, EffectiveSsh, font_size; font_size),
-        field!("ssh.theme", "Theme", text("default"), |s: &String| !s.is_empty(), SshSettings, EffectiveSsh, theme; theme),
+        Box::new(TextChoice {
+            inner: field!("ssh.theme", "Theme", text("default"), is_theme, SshSettings, EffectiveSsh, theme; theme),
+            options: theme_options,
+        }),
         field!("ssh.keepalive_secs", "Keep-alive (seconds)", FieldKind::Integer { min: 0, max: 3600 }, |v: &u32| *v <= 3600, SshSettings, EffectiveSsh, keepalive_secs; keepalive_secs),
         field!("ssh.initial_command", "Command after login", text("none"), any, SshSettings, EffectiveSsh, initial_command; initial_command),
     ]
@@ -1147,6 +1206,51 @@ mod tests {
         );
     }
 
+    #[test]
+    fn the_terminal_theme_is_a_choice() {
+        let f = fx();
+        let ep = Target::Endpoint {
+            host: f.host.clone(),
+            endpoint: f.ssh.clone(),
+        };
+        let m = f.c.inspector(ep.clone()).unwrap();
+        let theme = field(&m, "ssh.theme");
+        let FieldKind::Choice { options } = &theme.kind else {
+            panic!("theme should be a choice");
+        };
+        let ids: Vec<&str> = options.iter().map(|o| o.id.as_str()).collect();
+        assert_eq!(
+            ids,
+            ["default", "solarized-dark", "solarized-light", "dracula"]
+        );
+        assert_eq!(
+            theme.value,
+            FieldValue::Choice {
+                id: "default".into()
+            }
+        );
+        let set = |id: &str| {
+            f.c.set_field(
+                ep.clone(),
+                "ssh.theme".into(),
+                FieldInput::Set {
+                    value: FieldValue::Choice { id: id.into() },
+                },
+            )
+        };
+        set("dracula").unwrap();
+        let m = f.c.inspector(ep.clone()).unwrap();
+        let theme = field(&m, "ssh.theme");
+        assert_eq!(
+            theme.value,
+            FieldValue::Choice {
+                id: "dracula".into()
+            }
+        );
+        assert!(theme.overridden);
+        assert_eq!(kind(set("neon")), ErrorKind::Invalid);
+    }
+
     #[test]
     fn protocol_settings_show_and_set_with_validation() {
         let f = fx();
```

- [ ] **Step 2: Run the gate.**

Run: `cargo test -p halo-ffi the_terminal_theme_is_a_choice`, then the full Rust gate.
Expected: 243 tests pass.

- [ ] **Step 3: Rebuild the XCFramework.** The app tasks need the new bindings.

Run: `scripts/build-xcframework.sh`
Expected: it ends with `built …/HaloCore.xcframework`.

- [ ] **Step 4: Commit.**
```bash
git add crates/ffi/src/inspector.rs
git commit -m "feat(ffi): the SSH terminal theme is a choice of the built-in themes"
```

---

### Task 2: SwiftTerm, and the session model types

**Files:**
- Modify: `app/project.yml`
- Create: `app/Halo/Sessions/TabPhase.swift`, `TabsFile.swift`, `ExtraKey.swift`, `TerminalAppearance.swift`
- Test: `app/HaloTests/SessionModelTests.swift`

**Interfaces:**
- **Produces:** `TabPhase`:
  - Cases: `.notConnected`, `.connecting`, `.authenticating`, `.connected`, `.reconnecting(attempt:nextRetrySecs:)`, `.closed(CloseReason)` and `.unavailable(String)`.
  - `init(SessionState)`, `.dot` (`.green` / `.amber` / `.red` / `.grey`), `.isLive` and `.accessibilityValue` (`"connected"`, `"not connected"` and so on).
- **Produces:** `TabPrompt`, which is `Identifiable` by prompt id. Its cases are `.trust(...)`, `.credential(...)` and `.kbd(...)`.
- **Produces:** two `CloseReason` helpers: `message(host:) -> String` (the spec §8 sentences) and `offersEdit: Bool`.
- **Produces:** `TabsFile { tabs: [Entry { hostId, endpointId }], selected: Int? }`, with `load(from:)`, `save(to:)` and `fileName = "session-tabs.json"`.
- **Produces:** `ExtraKey`, with `firstPage`, `secondPage`, `title` and `bytes(applicationCursor:)`.
- **Produces:** `StickyState { off, latched, locked }`, with `next` and `afterKey`.
- **Produces:** `TerminalTheme`, whose raw values are the Rust ids. It has `init(id:)` (unknown ids become `.standard`) and `palette(dark:) -> Palette { ansi[16], foreground, background, cursor }`.
- **Produces:** `TerminalAppearance { fontFamily, fontSize, theme }`, with `.standard` and `init(model: InspectorModel?)`. A font size left at Halo's default becomes `builtInSize`: 13 on Mac, 12 on iOS.

- [ ] **Step 1: Add SwiftTerm.** Apply to `app/project.yml`:

```diff
diff --git a/app/project.yml b/app/project.yml
index 139d7de..c65862a 100644
--- a/app/project.yml
+++ b/app/project.yml
@@ -5,6 +5,11 @@ options:
     iOS: "26.0"
     macOS: "26.0"
   createIntermediateGroups: true
+packages:
+  # Exact: 1.99.x (October 2026) is a 2.0 pre-release, and SwiftTerm minor versions change API.
+  SwiftTerm:
+    url: https://github.com/migueldeicaza/SwiftTerm
+    exactVersion: 1.20.0
 settings:
   base:
     SWIFT_VERSION: "6.0"
@@ -27,6 +32,7 @@ targets:
         embed: false
       # Rust's getrandom calls SecRandomCopyBytes; staticlibs don't carry the link directive.
       - sdk: Security.framework
+      - package: SwiftTerm
     settings:
       base:
         PRODUCT_BUNDLE_IDENTIFIER: com.spencermcguire.halord
```

- [ ] **Step 2: Write the failing tests.** Create `app/HaloTests/SessionModelTests.swift`:

```swift
import XCTest
@testable import Halo

final class SessionModelTests: XCTestCase {
    func testPhasesFromSessionStates() {
        XCTAssertEqual(TabPhase(.connecting), .connecting)
        XCTAssertEqual(TabPhase(.authenticating), .authenticating)
        XCTAssertEqual(TabPhase(.connected), .connected)
        XCTAssertEqual(TabPhase(.reconnecting(attempt: 2, nextRetrySecs: 4)),
                       .reconnecting(attempt: 2, nextRetrySecs: 4))
    }

    func testStatusDotsAndLiveness() {
        XCTAssertEqual(TabPhase.connected.dot, .green)
        XCTAssertEqual(TabPhase.connecting.dot, .amber)
        XCTAssertEqual(TabPhase.reconnecting(attempt: 1, nextRetrySecs: 1).dot, .amber)
        XCTAssertEqual(TabPhase.closed(.authFailed).dot, .red)
        XCTAssertEqual(TabPhase.unavailable("x").dot, .red)
        XCTAssertEqual(TabPhase.notConnected.dot, .grey)
        XCTAssertTrue(TabPhase.authenticating.isLive)
        XCTAssertFalse(TabPhase.closed(.userClosed).isLive)
        XCTAssertFalse(TabPhase.notConnected.isLive)
    }

    func testCloseMessagesAndEditOffers() {
        XCTAssertEqual(CloseReason.network(kind: .dns).message(host: "db01"), "Couldn't find db01.")
        XCTAssertEqual(CloseReason.network(kind: .refused).message(host: "db01"), "db01 refused the connection.")
        XCTAssertEqual(CloseReason.network(kind: .timeout).message(host: "db01"), "db01 didn't respond.")
        XCTAssertEqual(CloseReason.network(kind: .lost).message(host: "db01"), "The connection to db01 was lost.")
        XCTAssertEqual(CloseReason.authFailed.message(host: "db01"), "Sign-in to db01 failed.")
        XCTAssertEqual(CloseReason.remoteClosed(exitStatus: 0).message(host: "db01"), "Session ended.")
        XCTAssertEqual(CloseReason.remoteClosed(exitStatus: 3).message(host: "db01"), "Session ended (exit status 3).")
        XCTAssertTrue(CloseReason.network(kind: .refused).offersEdit)
        XCTAssertFalse(CloseReason.network(kind: .lost).offersEdit)
        XCTAssertTrue(CloseReason.authFailed.offersEdit)
        XCTAssertFalse(CloseReason.hostKeyChanged.offersEdit)
    }

    func testExtraKeyBytesFollowTheCursorMode() {
        XCTAssertEqual(ExtraKey.up.bytes(applicationCursor: false), [0x1b, 0x5b, 0x41])
        XCTAssertEqual(ExtraKey.up.bytes(applicationCursor: true), [0x1b, 0x4f, 0x41])
        XCTAssertEqual(ExtraKey.left.bytes(applicationCursor: false), [0x1b, 0x5b, 0x44])
        XCTAssertEqual(ExtraKey.home.bytes(applicationCursor: true), [0x1b, 0x4f, 0x48])
        XCTAssertEqual(ExtraKey.esc.bytes(applicationCursor: false), [0x1b])
        XCTAssertEqual(ExtraKey.tab.bytes(applicationCursor: false), [0x09])
        XCTAssertEqual(ExtraKey.f1.bytes(applicationCursor: false), Array("\u{1b}OP".utf8))
        XCTAssertEqual(ExtraKey.f5.bytes(applicationCursor: false), Array("\u{1b}[15~".utf8))
        XCTAssertEqual(ExtraKey.f12.bytes(applicationCursor: false), Array("\u{1b}[24~".utf8))
        XCTAssertEqual(ExtraKey.pageDown.bytes(applicationCursor: true), Array("\u{1b}[6~".utf8))
        XCTAssertEqual(ExtraKey.pipe.bytes(applicationCursor: false), Array("|".utf8))
        XCTAssertEqual(ExtraKey.secondPage.count, 16)
    }

    func testStickyModifiers() {
        XCTAssertEqual(StickyState.off.next, .latched)
        XCTAssertEqual(StickyState.latched.next, .locked)
        XCTAssertEqual(StickyState.locked.next, .off)
        XCTAssertEqual(StickyState.latched.afterKey, .off)
        XCTAssertEqual(StickyState.locked.afterKey, .locked)
    }

    func testThemes() {
        XCTAssertEqual(TerminalTheme(id: "dracula"), .dracula)
        XCTAssertEqual(TerminalTheme(id: "neon"), .standard)
        for theme in TerminalTheme.allCases {
            XCTAssertEqual(theme.palette(dark: false).ansi.count, 16, "\(theme)")
            XCTAssertEqual(theme.palette(dark: true).ansi.count, 16, "\(theme)")
        }
        XCTAssertNotEqual(TerminalTheme.standard.palette(dark: true).background,
                          TerminalTheme.standard.palette(dark: false).background)
        XCTAssertEqual(TerminalTheme.dracula.palette(dark: false), TerminalTheme.dracula.palette(dark: true))
    }

    func testTabsFileRoundTrips() throws {
        let url = FileManager.default.temporaryDirectory.appending(path: "\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: url) }
        let file = TabsFile(tabs: [.init(hostId: "h1", endpointId: "e1"), .init(hostId: "h2", endpointId: "e2")],
                            selected: 1)
        file.save(to: url)
        XCTAssertEqual(TabsFile.load(from: url), file)
        let text = try String(contentsOf: url, encoding: .utf8)
        XCTAssertFalse(text.contains("name"), "only ids are stored: \(text)")
        try Data("garbage".utf8).write(to: url)
        XCTAssertNil(TabsFile.load(from: url))
    }
}
```

- [ ] **Step 3: Implement the types.** Create `app/Halo/Sessions/TabPhase.swift`:

```swift
import Foundation

/// Where a tab's session stands, as the tab bar and overlays show it.
enum TabPhase: Equatable {
    /// Restored from the last launch, or closed from a prompt: offers Connect.
    case notConnected
    case connecting
    case authenticating
    case connected
    case reconnecting(attempt: UInt32, nextRetrySecs: UInt32)
    case closed(CloseReason)
    /// The connection can't be opened (in the Trash, no address, locked...): offers only Close.
    case unavailable(String)

    init(_ state: SessionState) {
        switch state {
        case .connecting: self = .connecting
        case .authenticating: self = .authenticating
        case .connected: self = .connected
        case .reconnecting(let attempt, let secs): self = .reconnecting(attempt: attempt, nextRetrySecs: secs)
        }
    }

    enum Dot: Equatable {
        case green, amber, red, grey
    }

    var dot: Dot {
        switch self {
        case .connected: .green
        case .connecting, .authenticating, .reconnecting: .amber
        case .closed, .unavailable: .red
        case .notConnected: .grey
        }
    }

    /// A session object exists and may still produce events.
    var isLive: Bool {
        switch self {
        case .connecting, .authenticating, .connected, .reconnecting: true
        case .notConnected, .closed, .unavailable: false
        }
    }

    /// For VoiceOver and UI tests.
    var accessibilityValue: String {
        switch self {
        case .notConnected: "not connected"
        case .connecting: "connecting"
        case .authenticating: "signing in"
        case .connected: "connected"
        case .reconnecting: "reconnecting"
        case .closed: "closed"
        case .unavailable: "unavailable"
        }
    }
}

/// A question a session is waiting on.
enum TabPrompt: Equatable, Identifiable {
    case trust(promptId: UInt64, host: String, port: UInt16, keyType: String, fingerprint: String, kind: TrustKind)
    case credential(promptId: UInt64, kind: CredentialPromptKind, reason: PromptReason, canSave: Bool, savingReplaces: Bool)
    case kbd(promptId: UInt64, name: String, instructions: String, prompts: [KbdQuestion])

    var id: UInt64 {
        switch self {
        case .trust(let id, _, _, _, _, _), .credential(let id, _, _, _, _), .kbd(let id, _, _, _): id
        }
    }
}

extension CloseReason {
    /// A plain-language sentence for the closed overlay (spec §8).
    func message(host: String) -> String {
        switch self {
        case .network(let kind):
            switch kind {
            case .dns: "Couldn't find \(host)."
            case .refused: "\(host) refused the connection."
            case .timeout, .unreachable: "\(host) didn't respond."
            case .lost: "The connection to \(host) was lost."
            }
        case .authFailed: "Sign-in to \(host) failed."
        case .trustRejected, .hostKeyChanged: "Not connected: the host key wasn't trusted."
        case .unsupported(let what): "\(host) needs something Halo doesn't support yet: \(what)"
        case .remoteClosed(let status):
            if let status, status != 0 { "Session ended (exit status \(status))." } else { "Session ended." }
        case .userClosed: "Not connected."
        case .internal: "Something went wrong in Halo."
        }
    }

    /// Whether "Edit Connection" is worth offering next to Reconnect.
    var offersEdit: Bool {
        switch self {
        case .network(let kind): kind != .lost
        case .authFailed, .unsupported: true
        case .trustRejected, .hostKeyChanged, .remoteClosed, .userClosed, .internal: false
        }
    }
}
```

Create `app/Halo/Sessions/TabsFile.swift`:

```swift
import Foundation

/// The open tabs, saved so they come back (disconnected) on the next launch.
/// Ids only: no names, addresses, titles or secrets.
struct TabsFile: Codable, Equatable {
    struct Entry: Codable, Equatable {
        var hostId: String
        var endpointId: String
    }

    var tabs: [Entry]
    var selected: Int?

    static let fileName = "session-tabs.json"

    static func load(from url: URL) -> TabsFile? {
        guard let data = try? Data(contentsOf: url) else { return nil }
        return try? JSONDecoder().decode(TabsFile.self, from: data)
    }

    func save(to url: URL) {
        guard let data = try? JSONEncoder().encode(self) else { return }
        try? data.write(to: url, options: .atomic)
    }
}
```

Create `app/Halo/Sessions/ExtraKey.swift`:

```swift
import Foundation

/// A key on the iPhone/iPad extra keys row and the bytes it sends.
enum ExtraKey: Hashable, CaseIterable {
    case esc, tab, up, down, left, right, pipe, tilde, slash, dash
    case f1, f2, f3, f4, f5, f6, f7, f8, f9, f10, f11, f12
    case home, end, pageUp, pageDown

    static let firstPage: [ExtraKey] = [.esc, .tab, .left, .up, .down, .right, .pipe, .tilde, .slash, .dash]
    static let secondPage: [ExtraKey] = [.f1, .f2, .f3, .f4, .f5, .f6, .f7, .f8, .f9, .f10, .f11, .f12,
                                         .home, .end, .pageUp, .pageDown]

    var title: String {
        switch self {
        case .esc: "esc"
        case .tab: "tab"
        case .up: "↑"
        case .down: "↓"
        case .left: "←"
        case .right: "→"
        case .pipe: "|"
        case .tilde: "~"
        case .slash: "/"
        case .dash: "-"
        case .home: "home"
        case .end: "end"
        case .pageUp: "pg↑"
        case .pageDown: "pg↓"
        default: "F\(fNumber ?? 0)"
        }
    }

    var accessibilityLabel: String {
        switch self {
        case .up: "Up arrow"
        case .down: "Down arrow"
        case .left: "Left arrow"
        case .right: "Right arrow"
        case .pageUp: "Page up"
        case .pageDown: "Page down"
        case .pipe: "Vertical bar"
        default: title
        }
    }

    private var fNumber: Int? {
        let fs: [ExtraKey] = [.f1, .f2, .f3, .f4, .f5, .f6, .f7, .f8, .f9, .f10, .f11, .f12]
        return fs.firstIndex(of: self).map { $0 + 1 }
    }

    /// The bytes to send. Arrows, Home and End follow the terminal's cursor-key mode
    /// (`applicationCursor`: ESC O x instead of ESC [ x), as xterm does.
    func bytes(applicationCursor: Bool) -> [UInt8] {
        let esc: UInt8 = 0x1b
        func csi(_ s: String) -> [UInt8] { [esc, UInt8(ascii: "[")] + Array(s.utf8) }
        func ss3(_ s: String) -> [UInt8] { [esc, UInt8(ascii: "O")] + Array(s.utf8) }
        func cursor(_ c: String) -> [UInt8] { applicationCursor ? ss3(c) : csi(c) }
        switch self {
        case .esc: return [esc]
        case .tab: return [0x09]
        case .up: return cursor("A")
        case .down: return cursor("B")
        case .right: return cursor("C")
        case .left: return cursor("D")
        case .home: return cursor("H")
        case .end: return cursor("F")
        case .pipe: return Array("|".utf8)
        case .tilde: return Array("~".utf8)
        case .slash: return Array("/".utf8)
        case .dash: return Array("-".utf8)
        case .pageUp: return csi("5~")
        case .pageDown: return csi("6~")
        case .f1: return ss3("P")
        case .f2: return ss3("Q")
        case .f3: return ss3("R")
        case .f4: return ss3("S")
        case .f5: return csi("15~")
        case .f6: return csi("17~")
        case .f7: return csi("18~")
        case .f8: return csi("19~")
        case .f9: return csi("20~")
        case .f10: return csi("21~")
        case .f11: return csi("23~")
        case .f12: return csi("24~")
        }
    }
}

/// A sticky modifier on the extra keys row: one tap latches it for the next key,
/// a second tap locks it on, a third turns it off.
enum StickyState: Equatable {
    case off, latched, locked

    var next: StickyState {
        switch self {
        case .off: .latched
        case .latched: .locked
        case .locked: .off
        }
    }

    /// After a key is typed, a latch releases; a lock stays.
    var afterKey: StickyState { self == .latched ? .off : self }
}
```

Create `app/Halo/Sessions/TerminalAppearance.swift`:

```swift
import Foundation

/// A built-in terminal color theme. Ids match the Rust inspector's `ssh.theme` choices.
enum TerminalTheme: String, CaseIterable {
    case standard = "default"
    case solarizedDark = "solarized-dark"
    case solarizedLight = "solarized-light"
    case dracula

    /// Unknown names (from a newer version) fall back to the default theme.
    init(id: String) {
        self = TerminalTheme(rawValue: id) ?? .standard
    }

    struct Palette: Equatable {
        /// The 16 ANSI colors, as 0xRRGGBB.
        var ansi: [UInt32]
        var foreground: UInt32
        var background: UInt32
        var cursor: UInt32
    }

    /// The colors to use; `default` follows light and dark mode.
    func palette(dark: Bool) -> Palette {
        switch self {
        case .standard:
            return dark
                ? Palette(ansi: Self.xterm, foreground: 0xE5E5E5, background: 0x1E1E1E, cursor: 0xE5E5E5)
                : Palette(ansi: Self.xterm, foreground: 0x1D1D1F, background: 0xFFFFFF, cursor: 0x1D1D1F)
        case .solarizedDark:
            return Palette(ansi: Self.solarized, foreground: 0x839496, background: 0x002B36, cursor: 0x93A1A1)
        case .solarizedLight:
            return Palette(ansi: Self.solarized, foreground: 0x657B83, background: 0xFDF6E3, cursor: 0x586E75)
        case .dracula:
            return Palette(ansi: Self.draculaAnsi, foreground: 0xF8F8F2, background: 0x282A36, cursor: 0xF8F8F2)
        }
    }

    private static let xterm: [UInt32] = [
        0x000000, 0xCD0000, 0x00CD00, 0xCDCD00, 0x0000EE, 0xCD00CD, 0x00CDCD, 0xE5E5E5,
        0x7F7F7F, 0xFF0000, 0x00FF00, 0xFFFF00, 0x5C5CFF, 0xFF00FF, 0x00FFFF, 0xFFFFFF,
    ]
    private static let solarized: [UInt32] = [
        0x073642, 0xDC322F, 0x859900, 0xB58900, 0x268BD2, 0xD33682, 0x2AA198, 0xEEE8D5,
        0x002B36, 0xCB4B16, 0x586E75, 0x657B83, 0x839496, 0x6C71C4, 0x93A1A1, 0xFDF6E3,
    ]
    private static let draculaAnsi: [UInt32] = [
        0x21222C, 0xFF5555, 0x50FA7B, 0xF1FA8C, 0xBD93F9, 0xFF79C6, 0x8BE9FD, 0xF8F8F2,
        0x6272A4, 0xFF6E6E, 0x69FF94, 0xFFFFA5, 0xD6ACFF, 0xFF92DF, 0xA4FFFF, 0xFFFFFF,
    ]
}

/// Font and colors for one connection, from its effective SSH settings.
struct TerminalAppearance: Equatable {
    var fontFamily: String
    var fontSize: Double
    var theme: TerminalTheme

    #if os(iOS)
    /// SF Mono 12 on iPhone and iPad, unless the setting says otherwise.
    static let builtInSize: Double = 12
    #else
    static let builtInSize: Double = 13
    #endif

    static let standard = TerminalAppearance(fontFamily: "SF Mono", fontSize: builtInSize, theme: .standard)

    /// Reads `ssh.font_family`, `ssh.font_size` and `ssh.theme` from an endpoint's inspector
    /// model. A size left at Halo's default uses the platform size above.
    init(model: InspectorModel?) {
        self = .standard
        guard let model else { return }
        for field in model.sections.flatMap(\.fields) {
            switch (field.key, field.value) {
            case ("ssh.font_family", .text(let name)) where !name.isEmpty:
                fontFamily = name
            case ("ssh.font_size", .integer(let size)) where field.origin != .builtIn:
                fontSize = Double(size)
            case ("ssh.theme", .choice(let id)), ("ssh.theme", .text(let id)):
                theme = TerminalTheme(id: id)
            default:
                break
            }
        }
    }

    init(fontFamily: String, fontSize: Double, theme: TerminalTheme) {
        self.fontFamily = fontFamily
        self.fontSize = fontSize
        self.theme = theme
    }
}
```

- [ ] **Step 4: Run the gate and the tests.**

Run: `xcodegen generate --spec app/project.yml`, then both builds from the per-task gate. The first build resolves the SwiftTerm package.

Run:
```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests/SessionModelTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
```
Expected: `Executed 7 tests, with 0 failures`.

- [ ] **Step 5: Commit.**
```bash
git add app/project.yml app/Halo/Sessions app/HaloTests/SessionModelTests.swift
git commit -m "feat(app): SwiftTerm package; tab phases, saved tabs, extra keys, terminal themes"
```

---

### Task 3: Terminal controller, tabs and the session store

**Files:**
- Create: `app/Halo/Sessions/TerminalController.swift`, `SessionTab.swift`, `SessionStore.swift`
- Modify: `app/Halo/Core/CoreStore.swift`, `app/HaloTests/TestSupport.swift`
- Test: `app/HaloTests/SessionStoreTests.swift`

**Interfaces:**
- **Consumes:** Task 2's types, and from C1's bindings: `HaloCore.openSsh(endpointId:cols:rows:)`, `SshSession` (`nextEvent() async`, `send(bytes:)`, `resize(cols:rows:)`, the `answer…` methods, `reconnect()` and `close()`) and `HaloCore.networkChanged(available:)`.
- **Produces:** `TerminalController` (`@MainActor`):
  - `view: TerminalView`, with 10,000 lines of scrollback and a steady block cursor;
  - the callbacks `onInput`, `onResize` (debounced by 150 ms), `onTitle` and `onBell`;
  - `feed(Data)`, `feedMarker(String)`, `type([UInt8])` and `update(appearance:)`;
  - `setDarkMode(Bool)`, `adjustFont(by:)`, `resetFont()`, `cols`, `rows` and `applicationCursor`.
- **Produces:** `SessionTab` (`@Observable`, `@MainActor`):
  - `hostId`, `endpointId`, `hostName`, `protocolTitle` and `title` (in the form "db01 · SSH");
  - `phase`, `prompt`, `bell`, `remoteTitle` and `notice`;
  - `terminal`, `attach(SshSession)`, `detach()` and `apply(SessionEvent)`;
  - `answerTrust(Bool)`, `answerCredential(CredentialAnswer?)`, `answerKbd([String]?)` and `retryNow()`.
- **Produces:** `EditRequest { host, endpoint }`.
- **Produces:** `SessionStore` (`@Observable`, `@MainActor`):
  - **State:** `tabs`, `selectedId`, `selected`, `showingSessions`, `editRequest`, `pendingClose` and `connectedCount`.
  - **Opening:** `open(host:endpoint:library:newTab:)`, `connect(_:library:)` and `duplicate(_:library:)`.
  - **Closing:** `requestClose(_:)`, which asks first only for a connected tab when `confirmsClose` is set, and `close(_:)`.
  - **Selection and order:** `select(_:)`, `selectNumber(_:)`, `selectNext()`, `selectPrevious()` and `move(_:to:)`.
  - **Lifecycle:** `restoreIfNeeded(library:)`, `startNetworkMonitor()`, `networkChanged(_:)`, `didEnterBackground()` and `willEnterForeground()`.
  - **Statics:** `defaultEndpoint(of:)`, `canConnect(_:)` (true only for SSH) and `confirmCloseKey`.
- **Produces:** `CoreStore` changes:
  - `CoreStore.sessions: SessionStore?`;
  - `CoreStore.init(core:keyStore:autoLock:dataDir:)`, where `makeDefault` passes the data folder;
  - restore on the first unlock;
  - background and foreground hooks.
- **Produces:** the test helper `TestServer.isRunning`, which checks 127.0.0.1:2222.

- [ ] **Step 1: Write the failing tests.** Append the `TestServer` probe to `app/HaloTests/TestSupport.swift`:

```diff
diff --git a/app/HaloTests/TestSupport.swift b/app/HaloTests/TestSupport.swift
index e9e5886..699ce69 100644
--- a/app/HaloTests/TestSupport.swift
+++ b/app/HaloTests/TestSupport.swift
@@ -17,3 +17,23 @@ enum TestVault {
         return store
     }
 }
+
+/// `test-sshd` (from `crates/ssh-testserver`) on 127.0.0.1:2222, which CI starts before the tests.
+enum TestServer {
+    static var isRunning: Bool { portOpen(2222) }
+
+    static func portOpen(_ port: UInt16) -> Bool {
+        let fd = socket(AF_INET, SOCK_STREAM, 0)
+        guard fd >= 0 else { return false }
+        defer { close(fd) }
+        var addr = sockaddr_in()
+        addr.sin_family = sa_family_t(AF_INET)
+        addr.sin_port = port.bigEndian
+        addr.sin_addr.s_addr = inet_addr("127.0.0.1")
+        return withUnsafePointer(to: &addr) {
+            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
+                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) == 0
+            }
+        }
+    }
+}
```

Create `app/HaloTests/SessionStoreTests.swift`:

```swift
import XCTest
@testable import Halo

@MainActor
final class SessionStoreTests: XCTestCase {
    private var defaults: UserDefaults!

    override func setUp() async throws {
        defaults = UserDefaults(suiteName: "SessionStoreTests-\(UUID().uuidString)")
    }

    private struct Fixture {
        let core: HaloCore
        let store: CoreStore
        let library: LibraryStore
        let sessions: SessionStore
    }

    /// An unlocked vault and a session store remembering tabs in `dataDir`.
    private func fixture(dataDir: URL? = nil) async throws -> Fixture {
        let dir = dataDir ?? FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        let core = try HaloCore.open(dataDir: dir.path(percentEncoded: false))
        let store = CoreStore(core: core, keyStore: EphemeralKeyStore())
        await store.start()
        if store.phase == .welcome {
            await store.createVault(passphrase: "pw")
            store.confirmRecoveryKeySaved()
        } else {
            _ = await store.unlockWithPassphrase("pw")
        }
        let library = try XCTUnwrap(store.library)
        let sessions = SessionStore(core: core, dataDir: dir, defaults: defaults)
        return Fixture(core: core, store: store, library: library, sessions: sessions)
    }

    /// A computer at 127.0.0.1 whose one connection uses `port`.
    private func computer(_ name: String, port: Int64, protocol tag: ProtocolTag = .ssh,
                          in f: Fixture) throws -> (NodeRow, EndpointRow) {
        let id = try XCTUnwrap(f.library.newComputer(name: name, address: "127.0.0.1", protocols: [tag], parent: nil))
        let endpoint = try XCTUnwrap(f.library.row(id)?.endpoints.first)
        f.library.setField(.endpoint(host: id, endpoint: endpoint.id), key: "port",
                           input: .set(value: .integer(value: port)))
        return (try XCTUnwrap(f.library.row(id)), endpoint)
    }

    private func waitUntil(_ timeout: TimeInterval = 10, _ condition: () -> Bool) async {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() && Date() < deadline {
            try? await Task.sleep(for: .milliseconds(50))
        }
    }

    // Port 9 (discard) is closed on test machines: connections are refused at once.

    func testOpenFocusesAnExistingTabUnlessANewOneIsAsked() async throws {
        let f = try await fixture()
        let (host, endpoint) = try computer("a", port: 9, in: f)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        XCTAssertEqual(f.sessions.tabs.count, 1)
        XCTAssertEqual(f.sessions.selected?.title, "a · SSH")
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        XCTAssertEqual(f.sessions.tabs.count, 1, "the existing tab is focused")
        f.sessions.open(host: host, endpoint: endpoint, library: f.library, newTab: true)
        XCTAssertEqual(f.sessions.tabs.count, 2)
        XCTAssertEqual(f.sessions.selectedId, f.sessions.tabs[1].id)
    }

    func testOnlySSHConnects() async throws {
        let f = try await fixture()
        let (host, endpoint) = try computer("rdp", port: 3389, protocol: .rdp, in: f)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        XCTAssertTrue(f.sessions.tabs.isEmpty)
    }

    func testARefusedConnectionShowsWhy() async throws {
        let f = try await fixture()
        let (host, endpoint) = try computer("closed", port: 9, in: f)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)
        await waitUntil { tab.phase == .closed(.network(kind: .refused)) }
        XCTAssertEqual(tab.phase, .closed(.network(kind: .refused)))
    }

    func testSelectingAndReordering() async throws {
        let f = try await fixture()
        for name in ["a", "b", "c"] {
            let (host, endpoint) = try computer(name, port: 9, in: f)
            f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        }
        let names = { f.sessions.tabs.map(\.hostName) }
        XCTAssertEqual(f.sessions.selected?.hostName, "c")
        f.sessions.selectNumber(1)
        XCTAssertEqual(f.sessions.selected?.hostName, "a")
        f.sessions.selectNumber(9)
        XCTAssertEqual(f.sessions.selected?.hostName, "c", "⌘9 is the last tab")
        f.sessions.selectNext()
        XCTAssertEqual(f.sessions.selected?.hostName, "a", "next wraps around")
        f.sessions.selectPrevious()
        XCTAssertEqual(f.sessions.selected?.hostName, "c")
        f.sessions.move(f.sessions.tabs[2], to: f.sessions.tabs[0])
        XCTAssertEqual(names(), ["c", "a", "b"])
        f.sessions.move(f.sessions.tabs[0], to: f.sessions.tabs[2])
        XCTAssertEqual(names(), ["a", "b", "c"])
    }

    func testClosingAsksOnlyForConnectedTabsAndSelectsANeighbour() async throws {
        let f = try await fixture()
        for name in ["a", "b"] {
            let (host, endpoint) = try computer(name, port: 9, in: f)
            f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        }
        let b = try XCTUnwrap(f.sessions.selected)
        b.phase = .connected
        f.sessions.requestClose(b)
        XCTAssertEqual(f.sessions.pendingClose?.id, b.id, "a connected tab asks first")
        f.sessions.close(b)
        XCTAssertNil(f.sessions.pendingClose)
        XCTAssertEqual(f.sessions.selected?.hostName, "a")

        defaults.set(false, forKey: SessionStore.confirmCloseKey)
        let a = try XCTUnwrap(f.sessions.selected)
        a.phase = .connected
        f.sessions.requestClose(a)
        XCTAssertNil(f.sessions.pendingClose, "the setting turns the question off")
        XCTAssertTrue(f.sessions.tabs.isEmpty)
        XCTAssertNil(f.sessions.selectedId)
    }

    func testTabsComeBackDisconnectedAndTrashedOnesCanOnlyClose() async throws {
        let dir = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        var trashedId = ""
        do {
            let f = try await fixture(dataDir: dir)
            for name in ["kept", "trashed", "deleted"] {
                let (host, endpoint) = try computer(name, port: 9, in: f)
                f.sessions.open(host: host, endpoint: endpoint, library: f.library)
                if name == "trashed" { trashedId = host.id }
            }
            f.sessions.selectNumber(1)
            let deleted = try XCTUnwrap(f.library.children(of: nil).first { $0.name == "deleted" })
            f.library.trash([deleted.id])
            f.library.emptyTrash()
            f.library.trash([trashedId])
        }
        let f = try await fixture(dataDir: dir)
        f.sessions.restoreIfNeeded(library: f.library)
        XCTAssertEqual(f.sessions.tabs.map(\.hostName), ["kept", "trashed"], "deleted connections are dropped")
        XCTAssertEqual(f.sessions.tabs[0].phase, .notConnected)
        XCTAssertEqual(f.sessions.tabs[1].phase, .unavailable("This connection is in the Trash."))
        XCTAssertEqual(f.sessions.selected?.hostName, "kept")
        f.sessions.restoreIfNeeded(library: f.library)
        XCTAssertEqual(f.sessions.tabs.count, 2, "restores once per launch")
    }

    func testNoticesAreKeptForTheBannerAndSurviveOutput() async throws {
        let tab = SessionTab(hostId: "h", endpointId: "e", hostName: "db01", protocolTitle: "SSH",
                             appearance: .standard)
        tab.apply(.notice(message: "Halo couldn't save the password."))
        tab.apply(.output(bytes: Data("hi".utf8)))
        XCTAssertEqual(tab.notice, "Halo couldn't save the password.")
        tab.apply(.state(state: .connected))
        XCTAssertEqual(tab.phase, .connected)
        XCTAssertEqual(tab.notice, "Halo couldn't save the password.")
    }

    func testAppearanceComesFromTheConnectionSettings() async throws {
        let f = try await fixture()
        let (host, endpoint) = try computer("styled", port: 9, in: f)
        let target = Target.endpoint(host: host.id, endpoint: endpoint.id)
        XCTAssertEqual(TerminalAppearance(model: f.library.inspector(target)), .standard)
        f.library.setField(target, key: "ssh.theme", input: .set(value: .choice(id: "dracula")))
        f.library.setField(target, key: "ssh.font_size", input: .set(value: .integer(value: 16)))
        let appearance = TerminalAppearance(model: f.library.inspector(target))
        XCTAssertEqual(appearance.theme, .dracula)
        XCTAssertEqual(appearance.fontSize, 16)
        XCTAssertEqual(appearance.fontFamily, "SF Mono")
    }

    /// End to end against `test-sshd` (CI starts it; locally run
    /// `cargo run -p halo-ssh-testserver --bin test-sshd`). Skipped when it isn't running.
    func testSignInSavesTheCredentialAndConnects() async throws {
        try XCTSkipUnless(TestServer.isRunning, "test-sshd isn't listening on 127.0.0.1:2222")
        let f = try await fixture()
        let (host, endpoint) = try computer("local", port: 2222, in: f)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)

        await waitUntil { if case .trust? = tab.prompt { true } else { false } }
        tab.answerTrust(true)
        await waitUntil { if case .credential? = tab.prompt { true } else { false } }
        guard case .credential(_, _, let reason, let canSave, _)? = tab.prompt else {
            return XCTFail("expected a credential prompt, got \(String(describing: tab.prompt))")
        }
        XCTAssertEqual(reason, .missing)
        XCTAssertTrue(canSave)
        tab.answerCredential(CredentialAnswer(username: "halo", secret: "halo-test", save: true))
        await waitUntil { tab.phase == .connected }
        XCTAssertEqual(tab.phase, .connected)
        await waitUntil { f.library.credentials.contains { $0.name == "halo@127.0.0.1" } }
        XCTAssertTrue(f.library.credentials.contains { $0.name == "halo@127.0.0.1" })
        f.sessions.close(tab)
    }
}
```

- [ ] **Step 2: Implement the terminal controller.** Create `app/Halo/Sessions/TerminalController.swift`:

```swift
import Foundation
import SwiftTerm
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// Owns one tab's SwiftTerm view for the tab's whole life, so its screen and
/// 10,000 lines of scrollback survive the view hierarchy being rebuilt (tab
/// switches, locking, rotating). SwiftTerm does the emulation; this class only
/// moves bytes and settings.
@MainActor
final class TerminalController: NSObject {
    let view: TerminalView
    /// Bytes the user typed, for the remote shell.
    var onInput: (([UInt8]) -> Void)?
    /// The terminal's size in cells, after layout settles (debounced).
    var onResize: ((Int, Int) -> Void)?
    var onTitle: ((String) -> Void)?
    var onBell: (() -> Void)?

    private(set) var appearance: TerminalAppearance
    /// ⌘+ / ⌘− steps for this tab only; not saved.
    private(set) var fontDelta: Double = 0
    private var resizeTask: Task<Void, Never>?
    private var darkMode = false

    static let scrollback = 10_000
    static let resizeDebounce: Duration = .milliseconds(150)

    init(appearance: TerminalAppearance) {
        self.appearance = appearance
        var options = TerminalOptions.default
        options.scrollback = Self.scrollback
        // Steady, like Terminal.app's default; programs can still ask for a blinking one.
        // (A blinking caret also keeps UI tests from ever seeing the app idle.)
        options.cursorStyle = .steadyBlock
        view = TerminalView(frame: CGRect(x: 0, y: 0, width: 640, height: 400), font: nil, options: options)
        super.init()
        view.terminalDelegate = self
        view.optionAsMetaKey = true
        applyAppearance()
    }

    var cols: Int { view.getTerminal().cols }
    var rows: Int { view.getTerminal().rows }

    /// Whether arrows should send application-mode sequences.
    var applicationCursor: Bool { view.getTerminal().applicationCursor }

    func feed(_ bytes: Data) {
        view.feed(byteArray: ArraySlice(bytes))
    }

    /// A dim one-line marker, e.g. after a reconnect.
    func feedMarker(_ text: String) {
        view.feed(text: "\r\n\u{1b}[2m── \(text) ──\u{1b}[0m\r\n")
    }

    /// Sends bytes as if typed (the extra keys row).
    func type(_ bytes: [UInt8]) {
        onInput?(bytes)
    }

    func update(appearance: TerminalAppearance) {
        guard appearance != self.appearance else { return }
        self.appearance = appearance
        applyAppearance()
    }

    func setDarkMode(_ dark: Bool) {
        guard dark != darkMode else { return }
        darkMode = dark
        applyAppearance()
    }

    func adjustFont(by step: Double) {
        fontDelta = max(-8, min(24, fontDelta + step))
        applyAppearance()
    }

    func resetFont() {
        fontDelta = 0
        applyAppearance()
    }

    var effectiveFontSize: Double { max(6, appearance.fontSize + fontDelta) }

    private func applyAppearance() {
        let size = CGFloat(effectiveFontSize)
        #if os(macOS)
        let font = (appearance.fontFamily == "SF Mono" ? nil : NSFont(name: appearance.fontFamily, size: size))
            ?? NSFont.monospacedSystemFont(ofSize: size, weight: .regular)
        #else
        let font = (appearance.fontFamily == "SF Mono" ? nil : UIFont(name: appearance.fontFamily, size: size))
            ?? UIFont.monospacedSystemFont(ofSize: size, weight: .regular)
        #endif
        view.font = font
        let palette = appearance.theme.palette(dark: darkMode)
        view.installColors(palette.ansi.map(Self.color))
        view.nativeForegroundColor = Self.native(palette.foreground)
        view.nativeBackgroundColor = Self.native(palette.background)
        view.caretColor = Self.native(palette.cursor)
    }

    private static func color(_ rgb: UInt32) -> SwiftTerm.Color {
        SwiftTerm.Color(red8: UInt16((rgb >> 16) & 0xFF), green8: UInt16((rgb >> 8) & 0xFF), blue8: UInt16(rgb & 0xFF))
    }

    #if os(macOS)
    private static func native(_ rgb: UInt32) -> NSColor {
        NSColor(srgbRed: CGFloat((rgb >> 16) & 0xFF) / 255, green: CGFloat((rgb >> 8) & 0xFF) / 255,
                blue: CGFloat(rgb & 0xFF) / 255, alpha: 1)
    }
    #else
    private static func native(_ rgb: UInt32) -> UIColor {
        UIColor(red: CGFloat((rgb >> 16) & 0xFF) / 255, green: CGFloat((rgb >> 8) & 0xFF) / 255,
                blue: CGFloat(rgb & 0xFF) / 255, alpha: 1)
    }
    #endif

    private func scheduleResize(cols: Int, rows: Int) {
        resizeTask?.cancel()
        resizeTask = Task { [weak self] in
            try? await Task.sleep(for: Self.resizeDebounce)
            guard !Task.isCancelled else { return }
            self?.onResize?(cols, rows)
        }
    }
}

extension TerminalController: @preconcurrency TerminalViewDelegate {
    func sizeChanged(source: TerminalView, newCols: Int, newRows: Int) {
        scheduleResize(cols: newCols, rows: newRows)
    }

    func setTerminalTitle(source: TerminalView, title: String) {
        onTitle?(title)
    }

    func hostCurrentDirectoryUpdate(source: TerminalView, directory: String?) {}

    func send(source: TerminalView, data: ArraySlice<UInt8>) {
        onInput?(Array(data))
    }

    func scrolled(source: TerminalView, position: Double) {}

    func rangeChanged(source: TerminalView, startY: Int, endY: Int) {}

    func bell(source: TerminalView) {
        onBell?()
    }

    func requestOpenLink(source: TerminalView, link: String, params: [String: String]) {
        guard let url = URL(string: link), ["http", "https"].contains(url.scheme?.lowercased()) else { return }
        #if os(macOS)
        NSWorkspace.shared.open(url)
        #else
        UIApplication.shared.open(url)
        #endif
    }
}
```

- [ ] **Step 3: Implement the tab.** Create `app/Halo/Sessions/SessionTab.swift`:

```swift
import Foundation
import Observation

/// One tab: a connection, its terminal, and (while connected) its Rust session.
/// The terminal outlives sessions, so Reconnect keeps the scrollback.
@MainActor
@Observable
final class SessionTab: Identifiable {
    let id = UUID()
    let hostId: String
    let endpointId: String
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

    @ObservationIgnored let terminal: TerminalController
    @ObservationIgnored private(set) var session: SshSession?
    @ObservationIgnored private var pump: Task<Void, Never>?
    /// The store decides whether a bell marks the tab (only when it isn't selected).
    @ObservationIgnored var onBell: (() -> Void)?

    var title: String { "\(hostName) · \(protocolTitle)" }

    init(hostId: String, endpointId: String, hostName: String, protocolTitle: String,
         appearance: TerminalAppearance) {
        self.hostId = hostId
        self.endpointId = endpointId
        self.hostName = hostName
        self.protocolTitle = protocolTitle
        terminal = TerminalController(appearance: appearance)
        terminal.onInput = { [weak self] bytes in self?.session?.send(bytes: Data(bytes)) }
        terminal.onResize = { [weak self] cols, rows in
            self?.session?.resize(cols: UInt16(clamping: cols), rows: UInt16(clamping: rows))
        }
        terminal.onTitle = { [weak self] title in self?.remoteTitle = title }
        terminal.onBell = { [weak self] in self?.onBell?() }
    }

    /// Starts relaying a new session's events. Any previous session is closed.
    func attach(_ session: SshSession) {
        detach()
        self.session = session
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

    /// Closes the session (if any) and stops relaying its events.
    func detach() {
        pump?.cancel()
        pump = nil
        session?.close()
        session = nil
    }

    func apply(_ event: SessionEvent) {
        switch event {
        case .state(let state):
            phase = TabPhase(state)
        case .output(let bytes):
            terminal.feed(bytes)
        case .reconnected(let atMs):
            let time = Date(timeIntervalSince1970: TimeInterval(atMs) / 1000)
            terminal.feedMarker("reconnected \(time.formatted(date: .omitted, time: .shortened))")
        case .trustPrompt(let id, let host, let port, let keyType, let fingerprint, let kind):
            prompt = .trust(promptId: id, host: host, port: port, keyType: keyType, fingerprint: fingerprint, kind: kind)
        case .credentialPrompt(let id, let kind, let reason, let canSave, let savingReplaces):
            prompt = .credential(promptId: id, kind: kind, reason: reason, canSave: canSave,
                                 savingReplaces: savingReplaces)
        case .kbdInteractivePrompt(let id, let name, let instructions, let prompts):
            prompt = .kbd(promptId: id, name: name, instructions: instructions, prompts: prompts)
        case .notice(let message):
            notice = message
        case .closed(let reason):
            prompt = nil
            session = nil
            // Closing from a prompt (Cancel) leaves a tab the user can connect again.
            phase = reason == .userClosed ? .notConnected : .closed(reason)
        }
    }

    func answerTrust(_ trust: Bool) {
        guard case .trust(let id, _, _, _, _, _)? = prompt else { return }
        prompt = nil
        session?.answerTrust(promptId: id, trust: trust)
    }

    /// `nil` cancels, which ends the connection attempt.
    func answerCredential(_ answer: CredentialAnswer?) {
        guard case .credential(let id, _, _, _, _)? = prompt else { return }
        prompt = nil
        session?.answerCredential(promptId: id, answer: answer)
    }

    func answerKbd(_ answers: [String]?) {
        guard case .kbd(let id, _, _, _)? = prompt else { return }
        prompt = nil
        session?.answerKbdInteractive(promptId: id, answers: answers)
    }

    /// Skips the wait before the next automatic reconnect attempt.
    func retryNow() {
        session?.reconnect()
    }
}
```

- [ ] **Step 4: Implement the store.** Create `app/Halo/Sessions/SessionStore.swift`:

```swift
import Foundation
import Network
import Observation
#if os(iOS)
import UIKit
#endif

/// A request to show a connection's settings (from a tab's Edit Connection).
struct EditRequest: Identifiable, Equatable {
    let id = UUID()
    let host: String
    let endpoint: String
}

/// The open tabs. Lives as long as the core, so sessions keep running while the
/// vault is locked; the lock screen covers them.
@MainActor
@Observable
final class SessionStore {
    private(set) var tabs: [SessionTab] = []
    var selectedId: SessionTab.ID? {
        didSet {
            selected?.bell = false
            save()
        }
    }
    /// iPhone: the sessions screen is in front of the tree.
    var showingSessions = false
    /// Set by Edit Connection; the main view shows that connection's settings.
    var editRequest: EditRequest?
    /// A connected tab waiting for the user to confirm closing it.
    var pendingClose: SessionTab?

    @ObservationIgnored private let core: HaloCore
    @ObservationIgnored private let tabsURL: URL?
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private var restored = false
    @ObservationIgnored private var monitor: NWPathMonitor?
    @ObservationIgnored private var networkAvailable: Bool?
    #if os(iOS)
    @ObservationIgnored private var backgroundTask: UIBackgroundTaskIdentifier = .invalid
    #endif

    static let confirmCloseKey = "confirmCloseConnectedTab"

    /// `dataDir` nil keeps tabs in memory only (tests).
    init(core: HaloCore, dataDir: URL?, defaults: UserDefaults = .standard) {
        self.core = core
        tabsURL = dataDir?.appending(path: TabsFile.fileName)
        self.defaults = defaults
    }

    var selected: SessionTab? { tabs.first { $0.id == selectedId } }

    /// Tabs with a working connection, for the quit confirmation.
    var connectedCount: Int { tabs.filter { $0.phase == .connected }.count }

    /// "Confirm before closing a connected tab" (Settings), on unless turned off.
    var confirmsClose: Bool {
        defaults.object(forKey: Self.confirmCloseKey) as? Bool ?? true
    }

    // MARK: Opening

    /// The connection a tap opens: the default one, else the first.
    static func defaultEndpoint(of row: NodeRow) -> EndpointRow? {
        row.endpoints.first(where: \.isDefault) ?? row.endpoints.first
    }

    /// Only SSH can connect in this version.
    static func canConnect(_ endpoint: EndpointRow) -> Bool { endpoint.protocol == .ssh }

    /// Opens a connection: focuses its existing tab unless `newTab`, else adds one and connects.
    func open(host: NodeRow, endpoint: EndpointRow, library: LibraryStore, newTab: Bool = false) {
        guard Self.canConnect(endpoint) else { return }
        if !newTab, let existing = tabs.first(where: { $0.endpointId == endpoint.id }) {
            select(existing)
            if !existing.phase.isLive, existing.prompt == nil { connect(existing, library: library) }
            return
        }
        let tab = makeTab(hostId: host.id, endpoint: endpoint, hostName: host.name, library: library)
        tabs.append(tab)
        select(tab)
        connect(tab, library: library)
    }

    /// Starts a new session for the tab (Connect, Reconnect). Its scrollback stays.
    func connect(_ tab: SessionTab, library: LibraryStore) {
        if let row = library.row(tab.hostId) { tab.hostName = row.name }
        tab.terminal.update(appearance: TerminalAppearance(
            model: library.inspector(.endpoint(host: tab.hostId, endpoint: tab.endpointId))))
        do {
            let session = try core.openSsh(endpointId: tab.endpointId,
                                           cols: UInt16(clamping: tab.terminal.cols),
                                           rows: UInt16(clamping: tab.terminal.rows))
            tab.attach(session)
        } catch {
            tab.detach()
            tab.phase = .unavailable(presentableMessage(error))
        }
    }

    func duplicate(_ tab: SessionTab, library: LibraryStore) {
        guard let host = library.row(tab.hostId),
              let endpoint = host.endpoints.first(where: { $0.id == tab.endpointId }) else { return }
        open(host: host, endpoint: endpoint, library: library, newTab: true)
    }

    private func makeTab(hostId: String, endpoint: EndpointRow, hostName: String, library: LibraryStore?) -> SessionTab {
        let model = library?.inspector(.endpoint(host: hostId, endpoint: endpoint.id))
        let tab = SessionTab(hostId: hostId, endpointId: endpoint.id, hostName: hostName,
                             protocolTitle: endpoint.protocol.title, appearance: TerminalAppearance(model: model))
        tab.onBell = { [weak self, weak tab] in
            guard let self, let tab, tab.id != self.selectedId else { return }
            tab.bell = true
        }
        return tab
    }

    // MARK: Closing

    /// Closes a tab, first asking if it's connected and the setting says to.
    func requestClose(_ tab: SessionTab) {
        if tab.phase == .connected && confirmsClose {
            pendingClose = tab
        } else {
            close(tab)
        }
    }

    func close(_ tab: SessionTab) {
        if pendingClose?.id == tab.id { pendingClose = nil }
        tab.detach()
        guard let index = tabs.firstIndex(where: { $0.id == tab.id }) else { return }
        tabs.remove(at: index)
        if selectedId == tab.id {
            selectedId = tabs.isEmpty ? nil : tabs[min(index, tabs.count - 1)].id
        }
        if tabs.isEmpty { showingSessions = false }
        save()
    }

    // MARK: Selection and order

    func select(_ tab: SessionTab) {
        selectedId = tab.id
    }

    /// ⌘1–⌘9: the n-th tab (1-based); ⌘9 is always the last one, as in browsers.
    func selectNumber(_ n: Int) {
        guard !tabs.isEmpty, n >= 1 else { return }
        let index = n == 9 ? tabs.count - 1 : n - 1
        guard tabs.indices.contains(index) else { return }
        selectedId = tabs[index].id
    }

    func selectNext() { step(1) }
    func selectPrevious() { step(-1) }

    private func step(_ delta: Int) {
        guard !tabs.isEmpty else { return }
        let current = tabs.firstIndex { $0.id == selectedId } ?? 0
        selectedId = tabs[(current + delta + tabs.count) % tabs.count].id
    }

    /// Drag to reorder: puts `tab` where `target` is.
    func move(_ tab: SessionTab, to target: SessionTab) {
        guard tab.id != target.id,
              let from = tabs.firstIndex(where: { $0.id == tab.id }),
              let to = tabs.firstIndex(where: { $0.id == target.id }) else { return }
        tabs.move(fromOffsets: IndexSet(integer: from), toOffset: to > from ? to + 1 : to)
        save()
    }

    // MARK: Persistence

    private func save() {
        guard let tabsURL else { return }
        let file = TabsFile(
            tabs: tabs.map { TabsFile.Entry(hostId: $0.hostId, endpointId: $0.endpointId) },
            selected: tabs.firstIndex { $0.id == selectedId })
        file.save(to: tabsURL)
    }

    /// Brings back last launch's tabs, disconnected, the first time the vault unlocks.
    /// Tabs for deleted connections are dropped; ones in the Trash can only be closed.
    func restoreIfNeeded(library: LibraryStore) {
        guard !restored else { return }
        restored = true
        guard tabs.isEmpty, let tabsURL, let file = TabsFile.load(from: tabsURL) else { return }
        var restoredTabs: [SessionTab] = []
        for entry in file.tabs {
            if let row = library.row(entry.hostId),
               let endpoint = row.endpoints.first(where: { $0.id == entry.endpointId }) {
                restoredTabs.append(makeTab(hostId: row.id, endpoint: endpoint, hostName: row.name, library: library))
            } else if let node = try? core.node(id: entry.hostId),
                      let endpoint = node.endpoints.first(where: { $0.id == entry.endpointId }) {
                let tab = makeTab(hostId: node.id, endpoint: endpoint, hostName: node.name, library: nil)
                tab.phase = .unavailable("This connection is in the Trash.")
                restoredTabs.append(tab)
            }
        }
        tabs = restoredTabs
        if let i = file.selected, tabs.indices.contains(i) {
            selectedId = tabs[i].id
        } else {
            selectedId = tabs.first?.id
        }
    }

    // MARK: Platform events

    /// Watches reachability and tells the core when the network comes back.
    func startNetworkMonitor() {
        guard monitor == nil else { return }
        let monitor = NWPathMonitor()
        monitor.pathUpdateHandler = { [weak self] path in
            let available = path.status == .satisfied
            Task { @MainActor in self?.networkChanged(available) }
        }
        monitor.start(queue: DispatchQueue(label: "halo.network"))
        self.monitor = monitor
    }

    func networkChanged(_ available: Bool) {
        guard available != networkAvailable else { return }
        networkAvailable = available
        core.networkChanged(available: available)
    }

    /// iOS: asks for a little time so a quick app switch doesn't drop sessions.
    func didEnterBackground() {
        #if os(iOS)
        guard backgroundTask == .invalid, tabs.contains(where: { $0.phase.isLive }) else { return }
        backgroundTask = UIApplication.shared.beginBackgroundTask(withName: "Halo sessions") { [weak self] in
            Task { @MainActor in self?.endBackgroundTask() }
        }
        #endif
    }

    /// Back in front: sessions waiting to reconnect retry at once.
    func willEnterForeground() {
        #if os(iOS)
        endBackgroundTask()
        #endif
        if tabs.contains(where: { $0.phase.isLive }) {
            core.networkChanged(available: true)
        }
    }

    #if os(iOS)
    private func endBackgroundTask() {
        guard backgroundTask != .invalid else { return }
        UIApplication.shared.endBackgroundTask(backgroundTask)
        backgroundTask = .invalid
    }
    #endif
}
```

- [ ] **Step 5: Own the store in `CoreStore`.** Apply to `app/Halo/Core/CoreStore.swift`:

```diff
diff --git a/app/Halo/Core/CoreStore.swift b/app/Halo/Core/CoreStore.swift
index be8047f..bbd080e 100644
--- a/app/Halo/Core/CoreStore.swift
+++ b/app/Halo/Core/CoreStore.swift
@@ -26,6 +26,8 @@ final class CoreStore {
     }
     /// Non-nil exactly while unlocked.
     private(set) var library: LibraryStore?
+    /// The open session tabs; they keep running while the vault is locked.
+    private(set) var sessions: SessionStore?
     private(set) var status = CoreStatus(quarantined: 0, unreadable: 0, newerSchema: 0)
     private(set) var busy = false
     /// True while a Face ID / Touch ID prompt may be on screen; its sheet makes the
@@ -44,11 +46,14 @@ final class CoreStore {
     /// True while `createVault` runs, so a listener-driven `.unlocked` can't flash
     /// before the Recovery Key screen.
     @ObservationIgnored private var creating = false
+    @ObservationIgnored private var wasInBackground = false
 
-    init(core: HaloCore, keyStore: VaultKeyStore, autoLock: AutoLock = AutoLock()) {
+    /// `dataDir` is where open tabs are remembered; nil keeps them in memory (tests).
+    init(core: HaloCore, keyStore: VaultKeyStore, autoLock: AutoLock = AutoLock(), dataDir: URL? = nil) {
         self.core = core
         self.keyStore = keyStore
         self.autoLock = autoLock
+        sessions = SessionStore(core: core, dataDir: dataDir)
         let bridge = CoreBridge { [weak self] change in
             Task { @MainActor in self?.apply(change) }
         }
@@ -68,7 +73,9 @@ final class CoreStore {
         let config = LaunchConfig.current()
         do {
             let core = try HaloCore.open(dataDir: config.dataDir.path(percentEncoded: false))
-            return CoreStore(core: core, keyStore: config.keyStore)
+            let store = CoreStore(core: core, keyStore: config.keyStore, dataDir: config.dataDir)
+            store.sessions?.startNetworkMonitor()
+            return store
         } catch {
             return CoreStore(failure: presentableMessage(error))
         }
@@ -161,6 +168,10 @@ final class CoreStore {
             // Prompt only right after an auto-lock: the Face ID sheet itself makes the
             // scene inactive, so prompting on every return would loop after a cancel.
             // Always consume the pending leave, but never auto-lock on the Recovery Key screen.
+            if wasInBackground {
+                wasInBackground = false
+                sessions?.willEnterForeground()
+            }
             let shouldLock = autoLock.shouldLockOnReturn()
             if shouldLock, !isShowingRecoveryKey {
                 lock()
@@ -168,6 +179,8 @@ final class CoreStore {
             }
         case .background:
             autoLock.didLeave()
+            wasInBackground = true
+            sessions?.didEnterBackground()
         case .inactive:
             // iOS: only a real backgrounding counts as leaving; the Face ID sheet and the
             // app switcher make the scene `.inactive`, which would loop with a 0-second
@@ -308,7 +321,11 @@ final class CoreStore {
     /// A library exists exactly while unlocked; locking drops every cached name.
     private func syncLibrary() {
         if phase == .unlocked {
-            if library == nil, let core { library = LibraryStore(core: core) }
+            if library == nil, let core {
+                let library = LibraryStore(core: core)
+                self.library = library
+                sessions?.restoreIfNeeded(library: library)
+            }
         } else {
             library = nil
             recoveryKeyGateShown = false
```

- [ ] **Step 6: Run the gate and the tests.**

Run: `xcodegen generate --spec app/project.yml`, then both builds. Start `test-sshd` (see Global Constraints).

Run:
```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
```
Expected: `Executed 57 tests, with 0 failures`, with no `skipped` line for `testSignInSavesTheCredentialAndConnects`. If that test is skipped, `test-sshd` isn't running.

- [ ] **Step 7: Commit.**
```bash
git add app/Halo app/HaloTests
git commit -m "feat(app): session tabs and store: terminal controller, event pump, saved tabs, network glue"
```

---

### Task 4: One tab's views — terminal, extra keys, overlays, banners, prompts

**Files:**
- Create: `app/Halo/Sessions/TerminalHostView.swift`, `ExtraKeysBar.swift`, `SessionContentView.swift`, `SessionPromptSheet.swift`

**Interfaces:**
- **Consumes:** Task 3's `SessionTab`, `SessionStore` and `EditRequest`; the existing `LibraryStore` and `presentableMessage`.
- **Produces:** `TerminalHostView(terminal:focused:)`, which wraps the controller's view in an `NSViewRepresentable` or `UIViewRepresentable`. It focuses the terminal when `focused`, and on iOS it installs the extra keys bar.
- **Produces:** `ExtraKeysBar` (iOS only):
  - The keys are Esc, sticky Ctrl and Alt, Tab, arrows and `| ~ / -`, with an `fn` page holding F1–F12, Home, End, PgUp and PgDn.
  - It's hidden while a hardware keyboard is attached.
  - Each key's accessibility id is `extraKey-<title>`.
- **Produces:** `SessionContentView(tab:)`, which shows the terminal, a `SessionStatusOverlay` (except when connected), a `NoticeBanner` (`sessionNotice`) and a `SessionPromptSheet` for `tab.prompt`.
- **Produces:** the overlay buttons, by accessibility id: `overlayCancel`, `overlayRetry`, `overlayReconnect`, `overlayEdit`, `overlayConnect` and `overlayClose`. Status text uses `overlayMessage`.
- **Produces:** the prompt controls, by accessibility id:
  - trust: `trustConnect`, `trustCancel`, `replaceKey` and `replaceKeyConfirm`;
  - credential: `promptUser`, `promptSecret`, `promptSave`, `promptConnect` and `promptCancel`;
  - keyboard-interactive: `kbdAnswer-<n>` and `kbdContinue`.

- [ ] **Step 1: Create the views.** Create `app/Halo/Sessions/TerminalHostView.swift`:

```swift
import SwiftTerm
import SwiftUI

/// Shows a tab's long-lived terminal view. The view belongs to the tab's
/// `TerminalController`, not to SwiftUI, so it keeps its contents when this
/// wrapper is rebuilt.
#if os(macOS)
struct TerminalHostView: NSViewRepresentable {
    let terminal: TerminalController
    let focused: Bool

    func makeNSView(context: Context) -> TerminalView {
        terminal.view.setAccessibilityIdentifier("terminal")
        return terminal.view
    }

    func updateNSView(_ view: TerminalView, context: Context) {
        guard focused else { return }
        DispatchQueue.main.async {
            if let window = view.window, window.firstResponder !== view { window.makeFirstResponder(view) }
        }
    }
}
#else
struct TerminalHostView: UIViewRepresentable {
    let terminal: TerminalController
    let focused: Bool

    func makeUIView(context: Context) -> TerminalView {
        terminal.view.accessibilityIdentifier = "terminal"
        ExtraKeysBar.install(on: terminal)
        return terminal.view
    }

    func updateUIView(_ view: TerminalView, context: Context) {
        guard focused else { return }
        DispatchQueue.main.async {
            if view.window != nil, !view.isFirstResponder { _ = view.becomeFirstResponder() }
        }
    }
}
#endif
```

Create `app/Halo/Sessions/ExtraKeysBar.swift`:

```swift
#if os(iOS)
import GameController
import SwiftTerm
import UIKit

/// The row of extra keys above the software keyboard: Esc, Ctrl, Alt, Tab, arrows
/// and `| ~ / -`, with a second page of F1–F12, Home, End, PgUp and PgDn.
/// Hidden while a hardware keyboard is attached.
@MainActor
final class ExtraKeysBar: UIInputView {
    private weak var terminal: TerminalController?
    private var secondPage = false
    private var ctrl: StickyState = .off { didSet { syncModifiers() } }
    private var alt: StickyState = .off { didSet { syncModifiers() } }
    private let stack = UIStackView()
    private var observers: [NSObjectProtocol] = []

    static func install(on terminal: TerminalController) {
        guard !(terminal.view.inputAccessoryView is ExtraKeysBar), terminal.view.extraKeysBar == nil else { return }
        let bar = ExtraKeysBar(terminal: terminal)
        terminal.view.extraKeysBar = bar
        bar.updateForKeyboard()
    }

    private init(terminal: TerminalController) {
        self.terminal = terminal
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
        let center = NotificationCenter.default
        observers = [
            center.addObserver(forName: .GCKeyboardDidConnect, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.updateForKeyboard() }
            },
            center.addObserver(forName: .GCKeyboardDidDisconnect, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.updateForKeyboard() }
            },
            center.addObserver(forName: .terminalViewControlModifierReset, object: terminal.view, queue: .main) {
                [weak self] _ in
                MainActor.assumeIsolated { self?.keyTyped() }
            },
            center.addObserver(forName: .terminalViewMetaModifierReset, object: terminal.view, queue: .main) {
                [weak self] _ in
                MainActor.assumeIsolated { self?.keyTyped() }
            },
        ]
    }

    required init?(coder: NSCoder) { nil }

    /// Shows the bar only without a hardware keyboard.
    private func updateForKeyboard() {
        guard let view = terminal?.view else { return }
        let hardware = GCKeyboard.coalesced != nil
        view.inputAccessoryView = hardware ? nil : self
        if view.isFirstResponder { view.reloadInputViews() }
    }

    private func rebuild() {
        stack.arrangedSubviews.forEach { $0.removeFromSuperview() }
        if secondPage {
            for key in ExtraKey.secondPage { stack.addArrangedSubview(button(key.title, key.accessibilityLabel) { [weak self] in self?.send(key) }) }
        } else {
            stack.addArrangedSubview(button("esc", "Escape") { [weak self] in self?.send(.esc) })
            stack.addArrangedSubview(modifierButton("ctrl", "Control", ctrl) { [weak self] in self?.ctrl = (self?.ctrl ?? .off).next })
            stack.addArrangedSubview(modifierButton("alt", "Alt", alt) { [weak self] in self?.alt = (self?.alt ?? .off).next })
            for key in ExtraKey.firstPage where key != .esc {
                stack.addArrangedSubview(button(key.title, key.accessibilityLabel) { [weak self] in self?.send(key) })
            }
        }
        stack.addArrangedSubview(button(secondPage ? "abc" : "fn", secondPage ? "Main keys" : "More keys") { [weak self] in
            guard let self else { return }
            secondPage.toggle()
            rebuild()
        })
    }

    private func button(_ title: String, _ label: String, action: @escaping () -> Void) -> UIButton {
        var config = UIButton.Configuration.gray()
        config.title = title
        config.contentInsets = NSDirectionalEdgeInsets(top: 2, leading: 2, bottom: 2, trailing: 2)
        config.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { attrs in
            var attrs = attrs
            attrs.font = UIFont.monospacedSystemFont(ofSize: 13, weight: .medium)
            return attrs
        }
        let b = UIButton(configuration: config, primaryAction: UIAction { _ in
            UIDevice.current.playInputClick()
            action()
        })
        b.accessibilityLabel = label
        b.accessibilityIdentifier = "extraKey-\(title)"
        return b
    }

    private func modifierButton(_ title: String, _ label: String, _ state: StickyState,
                                action: @escaping () -> Void) -> UIButton {
        let b = button(title, label, action: action)
        b.configuration?.baseBackgroundColor = switch state {
        case .off: nil
        case .latched: .systemBlue.withAlphaComponent(0.4)
        case .locked: .systemBlue
        }
        b.accessibilityValue = switch state {
        case .off: "off"
        case .latched: "next key"
        case .locked: "locked"
        }
        return b
    }

    private func send(_ key: ExtraKey) {
        guard let terminal else { return }
        var bytes = key.bytes(applicationCursor: terminal.applicationCursor)
        if ctrl != .off, bytes.count == 1, let c = bytes.first, (0x40...0x7f).contains(c | 0x20) {
            bytes = [c & 0x1f]
        }
        if alt != .off { bytes.insert(0x1b, at: 0) }
        terminal.type(bytes)
        keyTyped()
    }

    /// A latched modifier applies to one key; a locked one stays.
    private func keyTyped() {
        let (newCtrl, newAlt) = (ctrl.afterKey, alt.afterKey)
        if newCtrl != ctrl { ctrl = newCtrl } else { syncModifiers() }
        if newAlt != alt { alt = newAlt }
    }

    /// SwiftTerm applies Ctrl/Alt to the next key typed on the software keyboard.
    private func syncModifiers() {
        guard let view = terminal?.view else { return }
        if view.controlModifier != (ctrl != .off) { view.controlModifier = ctrl != .off }
        if view.metaModifier != (alt != .off) { view.metaModifier = alt != .off }
        if !secondPage { rebuild() }
    }
}

private nonisolated(unsafe) var extraKeysBarKey: UInt8 = 0

extension TerminalView {
    /// Keeps the bar alive while a hardware keyboard has it detached.
    fileprivate var extraKeysBar: ExtraKeysBar? {
        get { objc_getAssociatedObject(self, &extraKeysBarKey) as? ExtraKeysBar }
        set { objc_setAssociatedObject(self, &extraKeysBarKey, newValue, .OBJC_ASSOCIATION_RETAIN_NONATOMIC) }
    }
}
#endif
```

Create `app/Halo/Sessions/SessionContentView.swift`:

```swift
import SwiftUI

/// One tab's terminal, its status overlay and its prompt sheets.
struct SessionContentView: View {
    @Environment(SessionStore.self) private var sessions
    @Environment(LibraryStore.self) private var library
    @Environment(\.colorScheme) private var colorScheme
    let tab: SessionTab

    var body: some View {
        @Bindable var tab = tab
        ZStack {
            TerminalHostView(terminal: tab.terminal, focused: tab.phase == .connected && tab.prompt == nil)
            if tab.phase != .connected {
                SessionStatusOverlay(tab: tab)
            }
        }
        .overlay(alignment: .top) {
            if let notice = tab.notice {
                NoticeBanner(message: notice) { tab.notice = nil }
                    // Notices are informational: they fade after a while.
                    .task(id: notice) {
                        try? await Task.sleep(for: .seconds(10))
                        if tab.notice == notice { tab.notice = nil }
                    }
            }
        }
        .background(Color(white: colorScheme == .dark ? 0.12 : 1))
        .onAppear { tab.terminal.setDarkMode(colorScheme == .dark) }
        .onChange(of: colorScheme) { _, scheme in tab.terminal.setDarkMode(scheme == .dark) }
        .sheet(item: $tab.prompt) { prompt in
            SessionPromptSheet(tab: tab, prompt: prompt)
        }
    }
}

/// Connecting, reconnecting, closed and not-connected states, over the scrollback.
struct SessionStatusOverlay: View {
    @Environment(SessionStore.self) private var sessions
    @Environment(LibraryStore.self) private var library
    let tab: SessionTab

    var body: some View {
        VStack(spacing: 12) {
            switch tab.phase {
            case .connecting, .authenticating:
                ProgressView()
                Text(tab.phase == .connecting ? "Connecting to \(tab.hostName)…" : "Signing in…")
                Button("Cancel") { sessions.close(tab) }
                    .accessibilityIdentifier("overlayCancel")
            case .reconnecting(let attempt, let secs):
                ProgressView()
                Text("Reconnecting… (attempt \(attempt), next try in \(secs) s)")
                HStack {
                    Button("Retry Now") { tab.retryNow() }
                        .accessibilityIdentifier("overlayRetry")
                    Button("Cancel") { sessions.close(tab) }
                }
            case .closed(let reason):
                Text(reason.message(host: tab.hostName)).multilineTextAlignment(.center)
                    .accessibilityIdentifier("overlayMessage")
                HStack {
                    Button("Reconnect") { sessions.connect(tab, library: library) }
                        .buttonStyle(.borderedProminent)
                        .accessibilityIdentifier("overlayReconnect")
                    if reason.offersEdit { editButton }
                }
            case .notConnected:
                Text("Not connected")
                HStack {
                    Button("Connect") { sessions.connect(tab, library: library) }
                        .buttonStyle(.borderedProminent)
                        .accessibilityIdentifier("overlayConnect")
                    editButton
                }
            case .unavailable(let message):
                Text(message).multilineTextAlignment(.center)
                    .accessibilityIdentifier("overlayMessage")
                Button("Close Tab") { sessions.close(tab) }
                    .accessibilityIdentifier("overlayClose")
            case .connected:
                EmptyView()
            }
        }
        .padding(20)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
        .padding()
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("sessionOverlay")
    }

    private var editButton: some View {
        Button("Edit Connection") {
            sessions.editRequest = EditRequest(host: tab.hostId, endpoint: tab.endpointId)
        }
        .accessibilityIdentifier("overlayEdit")
    }
}

/// A dismissible line over the terminal, for `SessionEvent.notice`.
struct NoticeBanner: View {
    let message: String
    let dismiss: () -> Void

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
            Text(message).font(.callout)
            Spacer(minLength: 0)
            Button(action: dismiss) {
                Image(systemName: "xmark").font(.caption.bold())
            }
            .buttonStyle(.borderless)
            .accessibilityLabel("Dismiss")
        }
        .padding(10)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 10))
        .padding(8)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("sessionNotice")
    }
}
```

Create `app/Halo/Sessions/SessionPromptSheet.swift`:

```swift
import SwiftUI

/// The sheet for whatever a session is asking. Dismissing it without an answer cancels.
struct SessionPromptSheet: View {
    let tab: SessionTab
    let prompt: TabPrompt

    var body: some View {
        NavigationStack {
            Group {
                switch prompt {
                case .trust(_, let host, let port, let keyType, let fingerprint, let kind):
                    TrustPromptView(tab: tab, host: host, port: port, keyType: keyType,
                                    fingerprint: fingerprint, kind: kind)
                case .credential(_, let kind, let reason, let canSave, let savingReplaces):
                    CredentialPromptView(tab: tab, kind: kind, reason: reason, canSave: canSave,
                                         savingReplaces: savingReplaces)
                case .kbd(_, let name, let instructions, let prompts):
                    KbdPromptView(tab: tab, name: name, instructions: instructions, prompts: prompts)
                }
            }
            .formStyle(.grouped)
        }
        .frame(minWidth: 420, minHeight: 300)
        // A swipe-down dismiss would leave the session waiting forever.
        .interactiveDismissDisabled()
    }
}

struct TrustPromptView: View {
    let tab: SessionTab
    let host: String
    let port: UInt16
    let keyType: String
    let fingerprint: String
    let kind: TrustKind
    @State private var confirmReplace = false

    private var changed: String? {
        if case .changed(let old) = kind { return old }
        return nil
    }

    var body: some View {
        Form {
            if let old = changed {
                Section {
                    Label("The host key for \(host) has changed.", systemImage: "exclamationmark.triangle.fill")
                        .foregroundStyle(.red)
                        .font(.headline)
                    Text("Someone may be intercepting this connection, or the server was reinstalled. "
                         + "Only continue if you know why the key changed.")
                    LabeledContent("Previous key") { Text(old).font(.caption.monospaced()).textSelection(.enabled) }
                }
            } else {
                Section {
                    Text("Halo hasn't connected to \(host) before. Check that this key is the server's "
                         + "before you trust it.")
                }
            }
            Section("Host key") {
                LabeledContent("Server", value: port == 22 ? host : "\(host):\(port)")
                LabeledContent("Type", value: keyType)
                LabeledContent("Fingerprint") {
                    Text(fingerprint).font(.caption.monospaced()).textSelection(.enabled)
                        .accessibilityIdentifier("trustFingerprint")
                }
            }
        }
        .navigationTitle(changed == nil ? "Trust This Computer?" : "Host Key Changed")
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { tab.answerTrust(false) }
                    .accessibilityIdentifier("trustCancel")
            }
            ToolbarItem(placement: .confirmationAction) {
                if changed == nil {
                    Button("Trust and Connect") { tab.answerTrust(true) }
                        .accessibilityIdentifier("trustConnect")
                } else {
                    Button("Replace Key and Connect", role: .destructive) { confirmReplace = true }
                        .accessibilityIdentifier("replaceKey")
                }
            }
        }
        .confirmationDialog("Replace the saved key for \(host)?", isPresented: $confirmReplace,
                            titleVisibility: .visible) {
            Button("Replace Key and Connect", role: .destructive) { tab.answerTrust(true) }
                .accessibilityIdentifier("replaceKeyConfirm")
        }
    }
}

struct CredentialPromptView: View {
    let tab: SessionTab
    let kind: CredentialPromptKind
    let reason: PromptReason
    let canSave: Bool
    let savingReplaces: Bool
    @State private var username = ""
    @State private var secret = ""
    @State private var save = false

    private var isPassphrase: Bool {
        if case .keyPassphrase = kind { return true }
        return false
    }

    var body: some View {
        Form {
            if reason == .rejected {
                Label(isPassphrase ? "That passphrase didn't unlock the key." : "The saved sign-in was rejected.",
                      systemImage: "exclamationmark.circle")
                    .foregroundStyle(.red)
                    .accessibilityIdentifier("promptRejected")
            }
            Section {
                switch kind {
                case .usernamePassword:
                    TextField("User name", text: $username)
                        .autocorrectionDisabled()
                        #if os(iOS)
                        .textInputAutocapitalization(.never)
                        #endif
                        .accessibilityIdentifier("promptUser")
                    SecureField("Password", text: $secret)
                        .accessibilityIdentifier("promptSecret")
                case .keyPassphrase(let keyName):
                    Text("The key \u{201C}\(keyName)\u{201D} is encrypted.")
                    SecureField("Passphrase", text: $secret)
                        .accessibilityIdentifier("promptSecret")
                }
                if canSave {
                    Toggle(saveLabel, isOn: $save).accessibilityIdentifier("promptSave")
                }
            }
        }
        .navigationTitle(isPassphrase ? "Key Passphrase" : "Sign In to \(tab.hostName)")
        .onAppear {
            if case .usernamePassword(let hint) = kind { username = hint ?? "" }
        }
        .onSubmit(connect)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { tab.answerCredential(nil) }
                    .accessibilityIdentifier("promptCancel")
            }
            ToolbarItem(placement: .confirmationAction) {
                Button("Connect", action: connect)
                    .disabled(secret.isEmpty || (!isPassphrase && username.isEmpty))
                    .accessibilityIdentifier("promptConnect")
            }
        }
    }

    private var saveLabel: String {
        if isPassphrase { return "Save passphrase" }
        return savingReplaces ? "Update saved password" : "Save to this computer"
    }

    private func connect() {
        guard !secret.isEmpty else { return }
        let answer = CredentialAnswer(username: username.trimmingCharacters(in: .whitespaces),
                                      secret: secret, save: save)
        secret = ""
        tab.answerCredential(answer)
    }
}

struct KbdPromptView: View {
    let tab: SessionTab
    let name: String
    let instructions: String
    let prompts: [KbdQuestion]
    @State private var answers: [String] = []

    var body: some View {
        Form {
            if !instructions.isEmpty {
                Section { Text(instructions) }
            }
            Section {
                ForEach(prompts.indices, id: \.self) { i in
                    let label = prompts[i].text.trimmingCharacters(in: .whitespaces)
                    if prompts[i].echo {
                        TextField(label, text: binding(i)).autocorrectionDisabled()
                            .accessibilityIdentifier("kbdAnswer-\(i)")
                    } else {
                        SecureField(label, text: binding(i))
                            .accessibilityIdentifier("kbdAnswer-\(i)")
                    }
                }
            }
        }
        .navigationTitle(name.isEmpty ? "Sign In to \(tab.hostName)" : name)
        .onAppear { answers = Array(repeating: "", count: prompts.count) }
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { tab.answerKbd(nil) }
            }
            ToolbarItem(placement: .confirmationAction) {
                Button("Continue") {
                    let sent = answers
                    answers = Array(repeating: "", count: prompts.count)
                    tab.answerKbd(sent)
                }
                .accessibilityIdentifier("kbdContinue")
            }
        }
    }

    private func binding(_ i: Int) -> Binding<String> {
        Binding(
            get: { answers.indices.contains(i) ? answers[i] : "" },
            set: { value in if answers.indices.contains(i) { answers[i] = value } }
        )
    }
}
```

- [ ] **Step 2: Run the gate.** Nothing shows these views yet, so this task only has to build.

Run: `xcodegen generate --spec app/project.yml`, then both builds.
Expected: both succeed with no warnings from `app/Halo/`.

- [ ] **Step 3: Commit.**
```bash
git add app/Halo/Sessions
git commit -m "feat(app): terminal host, extra keys row, status overlay, notice banner, prompt sheets"
```

---

### Task 5: Tabs on every platform, and connecting from the library

**Files:**
- Create: `app/Halo/Sessions/SessionTabBar.swift`, `CompactSessionsView.swift`, `ConnectActions.swift`
- Modify:
  - `app/Halo/Main/MainView.swift` (replace the whole file);
  - `app/Halo/HaloApp.swift` (replace the whole file);
  - `app/Halo/RootView.swift`, `app/Halo/Main/MainToolbar.swift` and `app/Halo/Main/SessionPlaceholderView.swift`;
  - `app/Halo/Sidebar/CompactListView.swift`, `app/Halo/Sidebar/NodeRows.swift` and `app/Halo/Sidebar/SidebarView.swift`;
  - `app/HaloUITests/LibraryFlowTests.swift`.

**Interfaces:**
- **Consumes:** Tasks 3 and 4.
- **Produces:** shared pieces:
  - `StatusDot`, and `TabActions` (Close, Reconnect, Duplicate, Edit Connection);
  - `SessionTabBar`, `SessionArea`, and `SessionShortcuts` (iPad keyboard shortcuts);
  - `.closeTabConfirmation()`, a dialog whose button is `confirmCloseTab`.
- **Produces:** iPhone pieces:
  - `CompactSessionsView` and `TabStrip`, with ☰ (`backToTree`), ＋ (`addSession`) and the chips;
  - `SessionsPill` (`sessionsPill`, labelled "1 session" / "N sessions").
- **Produces:** tabs and chips carry the accessibility id `tab-<hostName>`, with the value `TabPhase.accessibilityValue`.
- **Produces:** connecting:
  - `SessionStore.target(for:library:)`, `connectSelection(library:newTab:)` and `canConnectSelection(library:)`;
  - `CompactHostRow`, whose tap connects, with a swipe that shows `edit-<name>`;
  - `.connectOnDoubleClick(_:)`.
- **Produces:** `CompactNavigation`, which holds the iPhone `NavigationPath`.
- **Produces:** `MainView(library:sessions:)`.
- **Produces:** on macOS, `SessionCommands` and an `AppDelegate`, which confirms quitting while sessions are connected.

- [ ] **Step 1: Create the tab views and connect actions.** Create `app/Halo/Sessions/SessionTabBar.swift`:

```swift
import SwiftUI

/// The status dot every tab shows.
struct StatusDot: View {
    let phase: TabPhase

    var body: some View {
        Circle()
            .fill(color)
            .frame(width: 8, height: 8)
            .accessibilityHidden(true)
    }

    private var color: Color {
        switch phase.dot {
        case .green: .green
        case .amber: .orange
        case .red: .red
        case .grey: .gray
        }
    }
}

/// Close, Reconnect, Duplicate and Edit Connection, shared by the Mac tab bar and the iPhone strip.
struct TabActions: View {
    @Environment(SessionStore.self) private var sessions
    @Environment(LibraryStore.self) private var library
    let tab: SessionTab

    var body: some View {
        Button("Close", systemImage: "xmark") { sessions.requestClose(tab) }
        Button("Reconnect", systemImage: "arrow.clockwise") { sessions.connect(tab, library: library) }
            .disabled({ if case .unavailable = tab.phase { return true } else { return false } }())
        Button("Duplicate", systemImage: "plus.square.on.square") { sessions.duplicate(tab, library: library) }
        Button("Edit Connection", systemImage: "slider.horizontal.3") {
            sessions.editRequest = EditRequest(host: tab.hostId, endpoint: tab.endpointId)
        }
    }
}

/// Mac and regular-width iPad: closable, reorderable document tabs over the session.
struct SessionTabBar: View {
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 4) {
                ForEach(sessions.tabs) { tab in
                    TabBarItem(tab: tab, selected: tab.id == sessions.selectedId)
                }
            }
            .padding(.horizontal, 6)
            .padding(.vertical, 4)
        }
        .background(.bar)
        .accessibilityIdentifier("tabBar")
    }
}

private struct TabBarItem: View {
    @Environment(SessionStore.self) private var sessions
    let tab: SessionTab
    let selected: Bool
    @State private var hovering = false

    var body: some View {
        HStack(spacing: 6) {
            StatusDot(phase: tab.phase)
            Text(tab.title).lineLimit(1)
            if tab.bell {
                Image(systemName: "bell.fill").font(.caption2).foregroundStyle(.orange)
                    .accessibilityLabel("Bell")
            }
            Button {
                sessions.requestClose(tab)
            } label: {
                Image(systemName: "xmark").font(.caption2.bold())
            }
            .buttonStyle(.borderless)
            .opacity(hovering || selected ? 1 : 0)
            .accessibilityLabel("Close \(tab.title)")
            .accessibilityIdentifier("closeTab-\(tab.hostName)")
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 5)
        .background(selected ? Color.accentColor.opacity(0.18) : Color.clear,
                    in: RoundedRectangle(cornerRadius: 6))
        .contentShape(Rectangle())
        .onTapGesture { sessions.select(tab) }
        .onHover { hovering = $0 }
        .help(tab.remoteTitle ?? tab.title)
        .contextMenu { TabActions(tab: tab) }
        .draggable(tab.id.uuidString)
        .dropDestination(for: String.self) { items, _ in
            guard let id = items.first.flatMap(UUID.init(uuidString:)),
                  let dragged = sessions.tabs.first(where: { $0.id == id }) else { return false }
            sessions.move(dragged, to: tab)
            return true
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("tab-\(tab.hostName)")
        .accessibilityValue(tab.phase.accessibilityValue)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// The center column while tabs are open (Mac, regular-width iPad).
struct SessionArea: View {
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        VStack(spacing: 0) {
            SessionTabBar()
            Divider()
            if let tab = sessions.selected {
                SessionContentView(tab: tab).id(tab.id)
            } else {
                Spacer()
            }
        }
        .background { SessionShortcuts() }
    }
}

/// ⌘W, ⌘1–9, ⌃Tab / ⌃⇧Tab and ⌘+ / ⌘− / ⌘0 for hardware keyboards on iPad.
/// On the Mac these live in the Session menu (`SessionCommands`).
struct SessionShortcuts: View {
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        #if os(iOS)
        Group {
            Button("Close Tab") { if let tab = sessions.selected { sessions.requestClose(tab) } }
                .keyboardShortcut("w", modifiers: .command)
            Button("Next Tab") { sessions.selectNext() }
                .keyboardShortcut(.tab, modifiers: .control)
            Button("Previous Tab") { sessions.selectPrevious() }
                .keyboardShortcut(.tab, modifiers: [.control, .shift])
            ForEach(1...9, id: \.self) { n in
                Button("Tab \(n)") { sessions.selectNumber(n) }
                    .keyboardShortcut(KeyEquivalent(Character("\(n)")), modifiers: .command)
            }
            Button("Bigger") { sessions.selected?.terminal.adjustFont(by: 1) }
                .keyboardShortcut("+", modifiers: .command)
            Button("Smaller") { sessions.selected?.terminal.adjustFont(by: -1) }
                .keyboardShortcut("-", modifiers: .command)
            Button("Actual Size") { sessions.selected?.terminal.resetFont() }
                .keyboardShortcut("0", modifiers: .command)
        }
        .opacity(0)
        .accessibilityHidden(true)
        #endif
    }
}

/// Asks before closing a connected tab (Settings can turn this off).
struct CloseTabConfirmation: ViewModifier {
    @Environment(SessionStore.self) private var sessions

    func body(content: Content) -> some View {
        @Bindable var sessions = sessions
        content.confirmationDialog(
            "Close the connection to \(sessions.pendingClose?.hostName ?? "this computer")?",
            isPresented: Binding(get: { sessions.pendingClose != nil },
                                 set: { if !$0 { sessions.pendingClose = nil } }),
            titleVisibility: .visible,
            presenting: sessions.pendingClose
        ) { tab in
            Button("Close Tab", role: .destructive) { sessions.close(tab) }
                .accessibilityIdentifier("confirmCloseTab")
        } message: { _ in
            Text("The session will be disconnected.")
        }
    }
}

extension View {
    func closeTabConfirmation() -> some View { modifier(CloseTabConfirmation()) }
}
```

Create `app/Halo/Sessions/CompactSessionsView.swift`:

```swift
import SwiftUI

/// iPhone (and compact-width iPad): full-screen sessions with a tab strip at the top.
/// ☰ returns to the tree with sessions still running; ＋ goes there to add one.
struct CompactSessionsView: View {
    @Environment(SessionStore.self) private var sessions
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @State private var stripRevealed = false

    /// Landscape on iPhone: the strip hides until asked for.
    private var landscape: Bool { verticalSizeClass == .compact }

    var body: some View {
        VStack(spacing: 0) {
            if !landscape || stripRevealed {
                TabStrip()
                    .transition(.move(edge: .top))
            }
            ZStack(alignment: .topTrailing) {
                if let tab = sessions.selected {
                    SessionContentView(tab: tab).id(tab.id)
                } else {
                    Color.clear
                }
                if landscape && !stripRevealed {
                    Button {
                        withAnimation { stripRevealed = true }
                    } label: {
                        Image(systemName: "rectangle.topthird.inset.filled")
                            .padding(8)
                            .background(.regularMaterial, in: Circle())
                    }
                    .padding(8)
                    .accessibilityLabel("Show tabs")
                    .accessibilityIdentifier("showTabs")
                }
            }
        }
        .background { SessionShortcuts() }
        .closeTabConfirmation()
        .onChange(of: landscape) { _, _ in stripRevealed = false }
        .onChange(of: sessions.selectedId) { _, _ in if landscape { withAnimation { stripRevealed = false } } }
    }
}

/// ☰, the scrollable tab chips, ＋. Swipe across it to switch tabs.
struct TabStrip: View {
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        HStack(spacing: 8) {
            Button {
                sessions.showingSessions = false
            } label: {
                Image(systemName: "line.3.horizontal").font(.title3)
            }
            .accessibilityLabel("Connections")
            .accessibilityIdentifier("backToTree")
            ScrollViewReader { proxy in
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(sessions.tabs) { tab in
                            TabChip(tab: tab, selected: tab.id == sessions.selectedId).id(tab.id)
                        }
                    }
                }
                .onChange(of: sessions.selectedId) { _, id in
                    if let id { withAnimation { proxy.scrollTo(id) } }
                }
            }
            Button {
                sessions.showingSessions = false
            } label: {
                Image(systemName: "plus").font(.title3)
            }
            .accessibilityLabel("New session")
            .accessibilityIdentifier("addSession")
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(.bar)
        .simultaneousGesture(
            DragGesture(minimumDistance: 30).onEnded { value in
                guard abs(value.translation.width) > abs(value.translation.height) * 2 else { return }
                if value.translation.width < -60 { sessions.selectNext() }
                if value.translation.width > 60 { sessions.selectPrevious() }
            }
        )
    }
}

private struct TabChip: View {
    @Environment(SessionStore.self) private var sessions
    let tab: SessionTab
    let selected: Bool

    var body: some View {
        HStack(spacing: 5) {
            StatusDot(phase: tab.phase)
            Text(tab.hostName).lineLimit(1)
            if tab.bell { Image(systemName: "bell.fill").font(.caption2).foregroundStyle(.orange) }
        }
        .font(.subheadline)
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(selected ? Color.accentColor.opacity(0.2) : Color.secondary.opacity(0.12), in: Capsule())
        .onTapGesture { sessions.select(tab) }
        .contextMenu { TabActions(tab: tab) }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isButton)
        .accessibilityIdentifier("tab-\(tab.hostName)")
        .accessibilityValue(tab.phase.accessibilityValue)
    }
}

/// On the tree: returns to the open sessions.
struct SessionsPill: View {
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        if !sessions.tabs.isEmpty {
            Button {
                sessions.showingSessions = true
            } label: {
                Label(sessions.tabs.count == 1 ? "1 session" : "\(sessions.tabs.count) sessions",
                      systemImage: "terminal")
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .background(.regularMaterial, in: Capsule())
            }
            .padding(.bottom, 8)
            .accessibilityIdentifier("sessionsPill")
        }
    }
}
```

Create `app/Halo/Sessions/ConnectActions.swift`:

```swift
import SwiftUI

extension SessionStore {
    /// The computer and connection a sidebar selection points at: a computer means
    /// its default connection.
    func target(for item: SidebarItem?, library: LibraryStore) -> (NodeRow, EndpointRow)? {
        switch item {
        case .node(let id):
            guard let row = library.row(id), !row.isFolder,
                  let endpoint = Self.defaultEndpoint(of: row) else { return nil }
            return (row, endpoint)
        case .endpoint(let host, let endpoint):
            guard let row = library.row(host),
                  let ep = row.endpoints.first(where: { $0.id == endpoint }) else { return nil }
            return (row, ep)
        case .folder, .trash, nil:
            return nil
        }
    }

    /// ⌘↩ and double-click: connects the selection (⌥ for a new tab).
    func connectSelection(library: LibraryStore, newTab: Bool = false) {
        guard let (host, endpoint) = target(for: library.selection, library: library) else { return }
        open(host: host, endpoint: endpoint, library: library, newTab: newTab)
    }

    func canConnectSelection(library: LibraryStore) -> Bool {
        guard let (_, endpoint) = target(for: library.selection, library: library) else { return false }
        return Self.canConnect(endpoint)
    }
}

/// iPhone tree row for a computer: a tap connects its default connection (only SSH
/// so far; other computers open their settings), swiping offers Edit.
struct CompactHostRow: View {
    @Environment(LibraryStore.self) private var library
    @Environment(SessionStore.self) private var sessions
    @Environment(CompactNavigation.self) private var navigation
    let row: NodeRow

    var body: some View {
        if let endpoint = SessionStore.defaultEndpoint(of: row), SessionStore.canConnect(endpoint) {
            Button {
                sessions.open(host: row, endpoint: endpoint, library: library)
                sessions.showingSessions = true
            } label: {
                NodeLabel(row: row, identified: false).contentShape(Rectangle())
            }
            .foregroundStyle(.primary)
            .accessibilityIdentifier("node-\(row.name)")
            .nodeActions(row)
            .swipeActions(edge: .trailing) {
                Button("Edit") { navigation.path.append(SidebarItem.node(row.id)) }
                    .tint(.blue)
                    .accessibilityIdentifier("edit-\(row.name)")
            }
        } else {
            NavigationLink(value: SidebarItem.node(row.id)) {
                NodeLabel(row: row, identified: false)
            }
            .accessibilityIdentifier("node-\(row.name)")
            .nodeActions(row)
        }
    }
}

/// Mac and iPad sidebar: double-clicking a computer or connection connects it.
struct ConnectOnDoubleClick: ViewModifier {
    @Environment(LibraryStore.self) private var library
    @Environment(SessionStore.self) private var sessions
    let item: SidebarItem

    func body(content: Content) -> some View {
        content.simultaneousGesture(TapGesture(count: 2).onEnded {
            guard let (host, endpoint) = sessions.target(for: item, library: library) else { return }
            sessions.open(host: host, endpoint: endpoint, library: library)
        })
    }
}

extension View {
    func connectOnDoubleClick(_ item: SidebarItem) -> some View { modifier(ConnectOnDoubleClick(item: item)) }
}
```

- [ ] **Step 2: Wire the main views.** Replace `app/Halo/Main/MainView.swift` with:

```swift
import SwiftUI

struct MainView: View {
    @Environment(CoreStore.self) private var store
    let library: LibraryStore
    let sessions: SessionStore
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif

    var body: some View {
        Group {
            #if os(iOS)
            if sizeClass == .compact { CompactMainView() } else { RegularMainView() }
            #else
            RegularMainView()
            #endif
        }
        .environment(library)
        .environment(sessions)
        .safeAreaInset(edge: .bottom) {
            if let message = store.message {
                Text(message)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .padding(8)
                    .frame(maxWidth: .infinity)
                    .background(.bar)
                    .accessibilityIdentifier("coreNotice")
            }
        }
        // A container, so overlays like the sessions pill keep their own identifiers.
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("mainView")
    }
}

struct RegularMainView: View {
    @Environment(LibraryStore.self) private var library
    @Environment(SessionStore.self) private var sessions
    @State private var showInspector = true

    var body: some View {
        @Bindable var library = library
        NavigationSplitView {
            SidebarView()
                .navigationSplitViewColumnWidth(min: 220, ideal: 260)
        } detail: {
            if sessions.tabs.isEmpty {
                SessionPlaceholderView(item: library.selection)
            } else {
                SessionArea()
            }
        }
        .inspector(isPresented: $showInspector) {
            InspectorPane(item: library.selection)
                .inspectorColumnWidth(min: 300, ideal: 340, max: 480)
        }
        .toolbar {
            MainToolbar(library: library)
            ToolbarItem {
                Button("Inspector", systemImage: "sidebar.right") { showInspector.toggle() }
                    .keyboardShortcut("i", modifiers: [.command, .option])
            }
        }
        .sheet(item: $library.sheet) { SheetHost(sheet: $0) }
        .closeTabConfirmation()
        .onChange(of: sessions.editRequest) { _, request in
            guard let request else { return }
            library.selection = .endpoint(host: request.host, endpoint: request.endpoint)
            showInspector = true
            sessions.editRequest = nil
        }
        .onAppear { library.selectsNewItems = true }
    }
}

/// iPhone navigation state, so rows and Edit Connection can push the editor.
@MainActor
@Observable
final class CompactNavigation {
    var path = NavigationPath()
}

struct CompactMainView: View {
    @Environment(LibraryStore.self) private var library
    @Environment(SessionStore.self) private var sessions
    @State private var navigation = CompactNavigation()

    var body: some View {
        @Bindable var library = library
        @Bindable var sessions = sessions
        @Bindable var navigation = navigation
        NavigationStack(path: $navigation.path) {
            CompactListView(parent: nil, title: "Halo")
                .navigationDestination(for: SidebarItem.self) { CompactDestination(item: $0) }
                .navigationDestination(for: Target.self) { InspectorView(target: $0) }
        }
        .overlay(alignment: .bottom) {
            if !sessions.showingSessions { SessionsPill() }
        }
        .environment(navigation)
        .sheet(item: $library.sheet) { SheetHost(sheet: $0) }
        #if os(iOS)
        .fullScreenCover(isPresented: $sessions.showingSessions) {
            CompactSessionsView()
                .environment(library)
                .environment(sessions)
        }
        #endif
        .onChange(of: sessions.editRequest) { _, request in
            guard let request else { return }
            sessions.showingSessions = false
            navigation.path.append(Target.endpoint(host: request.host, endpoint: request.endpoint))
            sessions.editRequest = nil
        }
        // The selection here means "the folder on screen", so new items don't take it.
        .onAppear { library.selectsNewItems = false }
    }
}
```

Apply to `app/Halo/RootView.swift`:

```diff
diff --git a/app/Halo/RootView.swift b/app/Halo/RootView.swift
index 91233ec..e9ccb60 100644
--- a/app/Halo/RootView.swift
+++ b/app/Halo/RootView.swift
@@ -16,7 +16,11 @@ struct RootView: View {
             case .locked:
                 LockView()
             case .unlocked:
-                if let library = store.library { MainView(library: library) } else { ProgressView() }
+                if let library = store.library, let sessions = store.sessions {
+                    MainView(library: library, sessions: sessions)
+                } else {
+                    ProgressView()
+                }
             case .failed(let message):
                 ContentUnavailableView(
                     "Halo can't open its data",
```

Replace `app/Halo/HaloApp.swift` with:

```swift
import SwiftUI

@main
struct HaloApp: App {
    @State private var store = CoreStore.makeDefault()
    #if os(macOS)
    @NSApplicationDelegateAdaptor private var appDelegate: AppDelegate
    #endif

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(store)
                #if os(macOS)
                .onAppear { appDelegate.store = store }
                #endif
        }
        #if os(macOS)
        .commands {
            LibraryCommands(store: store)
            SessionCommands(store: store)
        }
        #endif
    }
}

#if os(macOS)
/// File menu: New Computer (⌘N) and New Folder (⇧⌘N) replace New Window, because every
/// window would share the one library selection and sheet. Disabled while locked.
struct LibraryCommands: Commands {
    let store: CoreStore

    var body: some Commands {
        CommandGroup(replacing: .newItem) {
            Button("New Computer") {
                guard let library = store.library else { return }
                library.sheet = .newComputer(parent: library.parentForNew())
            }
            .keyboardShortcut("n", modifiers: .command)
            .disabled(!store.canCreateItems)
            Button("New Folder") {
                guard let library = store.library else { return }
                library.sheet = .newFolder(parent: library.parentForNew())
            }
            .keyboardShortcut("n", modifiers: [.command, .shift])
            .disabled(!store.canCreateItems)
        }
    }
}

/// ⌘W closes the selected tab (the window when there are none); the Session menu
/// connects, switches tabs and sizes the terminal font.
struct SessionCommands: Commands {
    let store: CoreStore

    private var sessions: SessionStore? { store.sessions }
    private var unlocked: Bool { store.library != nil }

    var body: some Commands {
        CommandGroup(replacing: .saveItem) {
            Button(sessions?.selected == nil ? "Close Window" : "Close Tab") {
                if let sessions, let tab = sessions.selected, unlocked {
                    sessions.requestClose(tab)
                } else {
                    NSApp.keyWindow?.performClose(nil)
                }
            }
            .keyboardShortcut("w", modifiers: .command)
        }
        CommandMenu("Session") {
            Button("Connect") {
                if let library = store.library { sessions?.connectSelection(library: library) }
            }
            .keyboardShortcut(.return, modifiers: .command)
            .disabled(!canConnect)
            Button("Connect in New Tab") {
                if let library = store.library { sessions?.connectSelection(library: library, newTab: true) }
            }
            .keyboardShortcut(.return, modifiers: [.command, .option])
            .disabled(!canConnect)
            Divider()
            Button("Show Next Tab") { sessions?.selectNext() }
                .keyboardShortcut(.tab, modifiers: .control)
                .disabled(!hasTabs)
            Button("Show Previous Tab") { sessions?.selectPrevious() }
                .keyboardShortcut(.tab, modifiers: [.control, .shift])
                .disabled(!hasTabs)
            ForEach(1...9, id: \.self) { n in
                Button(n == 9 ? "Last Tab" : "Tab \(n)") { sessions?.selectNumber(n) }
                    .keyboardShortcut(KeyEquivalent(Character("\(n)")), modifiers: .command)
                    .disabled(!hasTabs)
            }
            Divider()
            Button("Bigger") { sessions?.selected?.terminal.adjustFont(by: 1) }
                .keyboardShortcut("+", modifiers: .command)
                .disabled(sessions?.selected == nil)
            Button("Smaller") { sessions?.selected?.terminal.adjustFont(by: -1) }
                .keyboardShortcut("-", modifiers: .command)
                .disabled(sessions?.selected == nil)
            Button("Actual Size") { sessions?.selected?.terminal.resetFont() }
                .keyboardShortcut("0", modifiers: .command)
                .disabled(sessions?.selected == nil)
        }
    }

    private var hasTabs: Bool { unlocked && !(sessions?.tabs.isEmpty ?? true) }

    private var canConnect: Bool {
        guard let library = store.library, let sessions else { return false }
        return library.sheet == nil && sessions.canConnectSelection(library: library)
    }
}

/// Asks before quitting with connected sessions.
final class AppDelegate: NSObject, NSApplicationDelegate {
    @MainActor weak var store: CoreStore?

    @MainActor
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        let count = store?.sessions?.connectedCount ?? 0
        guard count > 0 else { return .terminateNow }
        let alert = NSAlert()
        alert.messageText = count == 1 ? "Quit and close 1 session?" : "Quit and close \(count) sessions?"
        alert.informativeText = "Connected sessions will be disconnected."
        alert.addButton(withTitle: "Quit")
        alert.addButton(withTitle: "Cancel")
        return alert.runModal() == .alertFirstButtonReturn ? .terminateNow : .terminateCancel
    }
}
#endif
```

- [ ] **Step 3: Add connecting to the library views.** Apply these to:
  - the toolbar,
  - the summary,
  - the iPhone list,
  - the shared rows,
  - the sidebar.

```diff
diff --git a/app/Halo/Main/MainToolbar.swift b/app/Halo/Main/MainToolbar.swift
index ec0ea19..72ed103 100644
--- a/app/Halo/Main/MainToolbar.swift
+++ b/app/Halo/Main/MainToolbar.swift
@@ -3,6 +3,10 @@ import SwiftUI
 /// Add, credentials, settings and lock, shared by both layouts.
 struct MainToolbar: ToolbarContent {
     @Environment(CoreStore.self) private var store
+    @Environment(SessionStore.self) private var sessions
+    #if os(iOS)
+    @Environment(\.horizontalSizeClass) private var sizeClass
+    #endif
     let library: LibraryStore
 
     var body: some ToolbarContent {
@@ -29,6 +33,15 @@ struct MainToolbar: ToolbarContent {
                 Label("Add", systemImage: "plus")
             }
             .accessibilityIdentifier("addMenu")
+            #if os(iOS)
+            // On macOS, ⌘↩ belongs to the Session menu (SessionCommands); iPhone rows connect on tap.
+            if sizeClass != .compact {
+                Button("Connect", systemImage: "play.fill") { sessions.connectSelection(library: library) }
+                    .keyboardShortcut(.return, modifiers: .command)
+                    .disabled(!sessions.canConnectSelection(library: library))
+                    .accessibilityIdentifier("connectSelection")
+            }
+            #endif
             Button("Credentials", systemImage: "key") { library.sheet = .credentials }
                 .accessibilityIdentifier("credentialsButton")
             Button("Settings", systemImage: "gearshape") { library.sheet = .settings }
```

```diff
diff --git a/app/Halo/Main/SessionPlaceholderView.swift b/app/Halo/Main/SessionPlaceholderView.swift
index 5e29576..cb87cc4 100644
--- a/app/Halo/Main/SessionPlaceholderView.swift
+++ b/app/Halo/Main/SessionPlaceholderView.swift
@@ -1,8 +1,9 @@
 import SwiftUI
 
-/// Centre column until sessions arrive: the selection's summary with disabled Connect buttons.
+/// Centre column while no tabs are open: the selection's summary with Connect buttons.
 struct SessionPlaceholderView: View {
     @Environment(LibraryStore.self) private var library
+    @Environment(SessionStore.self) private var sessions
     let item: SidebarItem?
 
     var body: some View {
@@ -30,10 +31,17 @@ struct SessionPlaceholderView: View {
                 } else {
                     ForEach(row.endpoints.filter { endpoint == nil || $0.id == endpoint }, id: \.id) { ep in
                         VStack(spacing: 4) {
-                            Button("Connect with \(ep.label ?? ep.protocol.title)", systemImage: ep.protocol.symbol) {}
-                                .buttonStyle(.borderedProminent)
-                                .disabled(true)
-                                .accessibilityIdentifier("connect-\(ep.protocol.title)")
+                            Button("Connect with \(ep.label ?? ep.protocol.title)", systemImage: ep.protocol.symbol) {
+                                sessions.open(host: row, endpoint: ep, library: library)
+                            }
+                            .buttonStyle(.borderedProminent)
+                            .disabled(!SessionStore.canConnect(ep))
+                            .accessibilityIdentifier("connect-\(ep.protocol.title)")
+                            if !SessionStore.canConnect(ep) {
+                                Text("\(ep.protocol.title) arrives in a later update.")
+                                    .font(.caption)
+                                    .foregroundStyle(.secondary)
+                            }
                             if let credential = library.effectiveCredential(host: row.id, endpoint: ep.id) {
                                 Label(credential, systemImage: "key")
                                     .font(.caption)
@@ -42,7 +50,6 @@ struct SessionPlaceholderView: View {
                             }
                         }
                     }
-                    Text("Sessions arrive in the next milestone.").font(.footnote).foregroundStyle(.secondary)
                 }
             }
             .padding()
```

```diff
diff --git a/app/Halo/Sidebar/CompactListView.swift b/app/Halo/Sidebar/CompactListView.swift
index 2ccbdab..6802801 100644
--- a/app/Halo/Sidebar/CompactListView.swift
+++ b/app/Halo/Sidebar/CompactListView.swift
@@ -58,12 +58,16 @@ struct CompactListView: View {
         }
     }
 
-    private func link(_ row: NodeRow) -> some View {
-        NavigationLink(value: row.isFolder ? SidebarItem.folder(row.id) : SidebarItem.node(row.id)) {
-            NodeLabel(row: row, identified: false)
+    @ViewBuilder private func link(_ row: NodeRow) -> some View {
+        if row.isFolder {
+            NavigationLink(value: SidebarItem.folder(row.id)) {
+                NodeLabel(row: row, identified: false)
+            }
+            .accessibilityIdentifier("node-\(row.name)")
+            .nodeActions(row)
+        } else {
+            CompactHostRow(row: row)
         }
-        .accessibilityIdentifier("node-\(row.name)")
-        .nodeActions(row)
     }
 }
 
```

```diff
diff --git a/app/Halo/Sidebar/NodeRows.swift b/app/Halo/Sidebar/NodeRows.swift
index db3790b..83bcfaa 100644
--- a/app/Halo/Sidebar/NodeRows.swift
+++ b/app/Halo/Sidebar/NodeRows.swift
@@ -34,6 +34,7 @@ struct EndpointLabel: View {
 /// Context menu shared by the sidebar and iPhone lists.
 struct NodeActions: ViewModifier {
     @Environment(LibraryStore.self) private var library
+    @Environment(SessionStore.self) private var sessions
     let row: NodeRow
 
     func body(content: Content) -> some View {
@@ -43,6 +44,28 @@ struct NodeActions: ViewModifier {
                 Button("New Folder Here", systemImage: "folder.badge.plus") { library.sheet = .newFolder(parent: row.id) }
                 Divider()
             } else {
+                if let endpoint = SessionStore.defaultEndpoint(of: row), SessionStore.canConnect(endpoint) {
+                    Button("Connect", systemImage: "play.fill") {
+                        sessions.open(host: row, endpoint: endpoint, library: library)
+                        sessions.showingSessions = true
+                    }
+                    Button("Open in New Tab", systemImage: "plus.rectangle.on.rectangle") {
+                        sessions.open(host: row, endpoint: endpoint, library: library, newTab: true)
+                        sessions.showingSessions = true
+                    }
+                }
+                if row.endpoints.count > 1 {
+                    Menu("Connect With", systemImage: "point.3.connected.trianglepath.dotted") {
+                        ForEach(row.endpoints, id: \.id) { endpoint in
+                            Button(endpoint.label ?? endpoint.protocol.title, systemImage: endpoint.protocol.symbol) {
+                                sessions.open(host: row, endpoint: endpoint, library: library)
+                                sessions.showingSessions = true
+                            }
+                            .disabled(!SessionStore.canConnect(endpoint))
+                        }
+                    }
+                }
+                Divider()
                 Menu("Add Connection", systemImage: "plus") {
                     ForEach(ProtocolTag.all, id: \.self) { tag in
                         Button(tag.title, systemImage: tag.symbol) { library.addEndpoint(host: row.id, protocol: tag) }
@@ -106,14 +129,17 @@ struct FavoritesSection: View {
         if !favorites.isEmpty {
             Section("Favorites") {
                 ForEach(favorites, id: \.id) { row in
-                    if navigates {
-                        NavigationLink(value: row.isFolder ? SidebarItem.folder(row.id) : SidebarItem.node(row.id)) {
+                    if navigates && !row.isFolder {
+                        CompactHostRow(row: row)
+                    } else if navigates {
+                        NavigationLink(value: SidebarItem.folder(row.id)) {
                             NodeLabel(row: row, identified: false)
                         }
                         .accessibilityIdentifier("node-\(row.name)")
                         .nodeActions(row)
                     } else {
                         NodeLabel(row: row).tag(SidebarItem.node(row.id)).nodeActions(row)
+                            .connectOnDoubleClick(.node(row.id))
                     }
                 }
             }
```

```diff
diff --git a/app/Halo/Sidebar/SidebarView.swift b/app/Halo/Sidebar/SidebarView.swift
index d7c7d73..31e82a4 100644
--- a/app/Halo/Sidebar/SidebarView.swift
+++ b/app/Halo/Sidebar/SidebarView.swift
@@ -69,6 +69,7 @@ struct NodeTreeRow: View {
                 ForEach(row.endpoints, id: \.id) { endpoint in
                     EndpointLabel(endpoint: endpoint)
                         .tag(SidebarItem.endpoint(host: row.id, endpoint: endpoint.id))
+                        .connectOnDoubleClick(.endpoint(host: row.id, endpoint: endpoint.id))
                 }
             } label: { label }
         } else {
@@ -90,6 +91,7 @@ struct NodeTreeRow: View {
         NodeLabel(row: row)
             .tag(SidebarItem.node(row.id))
             .nodeActions(row)
+            .connectOnDoubleClick(.node(row.id))
             .draggable(row.id)
             .dropDestination(for: String.self) { items, _ in
                 guard row.isFolder else { return false }
```

- [ ] **Step 4: Keep the library UI test working.** A tap on an SSH computer now connects, so the test swipes to Edit:

```diff
diff --git a/app/HaloUITests/LibraryFlowTests.swift b/app/HaloUITests/LibraryFlowTests.swift
index e45f447..47f099e 100644
--- a/app/HaloUITests/LibraryFlowTests.swift
+++ b/app/HaloUITests/LibraryFlowTests.swift
@@ -32,8 +32,9 @@ final class LibraryFlowTests: XCTestCase {
         app.navigationBars.buttons.element(boundBy: 0).tap()
         app.navigationBars.buttons.element(boundBy: 0).tap()
 
-        // Computer -> its SSH connection shows 2222 from Prod.
-        app.buttons["node-db01"].tap()
+        // Computer -> its SSH connection shows 2222 from Prod. A tap would connect, so swipe for Edit.
+        app.buttons["node-db01"].swipeLeft()
+        app.buttons["edit-db01"].tap()
         let sshLink = app.buttons["link-SSH (default)"]
         sshLink.scrollIntoView(in: app)
         XCTAssertTrue(sshLink.exists, app.debugDescription)
```

- [ ] **Step 5: Run the gate and the tests.**

Run: `xcodegen generate --spec app/project.yml`, then both builds. Then run the macOS unit tests as in Task 3.
Expected: 57 pass.

Run:
```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -only-testing:HaloUITests/LibraryFlowTests -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```
Expected: 3 tests, 0 failures.

- [ ] **Step 6: Commit.**
```bash
git add app/Halo app/HaloUITests/LibraryFlowTests.swift
git commit -m "feat(app): session tabs on Mac, iPad and iPhone; connect from the library; Session menu"
```

---

### Task 6: SSH keys in the Credentials manager, and the close-tab setting

**Files:**
- Create: `app/Halo/Credentials/SshKeyViews.swift`
- Modify: `app/Halo/Library/LibraryStore.swift`, `app/Halo/Credentials/CredentialsView.swift`, `app/Halo/Credentials/CredentialEditor.swift`, `app/Halo/Settings/SettingsView.swift`

**Interfaces:**
- **Consumes:** from C1's bindings: `HaloCore.generateSshKey(name:username:)`, `importSshKey(name:username:key:passphrase:savePassphrase:)` and `sshPublicKey(credentialId:) -> SshPublicKeyInfo { line, fingerprint, keyType }`.
- **Produces:** new `LibraryStore` methods:
  - `generateSshKey(name:username:) -> String?`
  - `importSshKey(name:username:key:passphrase:savePassphrase:) -> String?`
  - `sshPublicKey(_:) -> Result<SshPublicKeyInfo, Error>`
- **Produces:** `PublicKeySection(credentialId:)`, with the ids `publicKeyLine` and `copyPublicKey`.
- **Produces:** `GenerateKeySheet`, with the ids `keyName`, `keyUser`, `generateKey` and `generateDone`.
- **Produces:** the Credentials **Add** menu (`addCredential`), with `addPasswordOrKey` and `generateSshKey`.
- **Produces:** the Settings toggle `confirmCloseToggle`, stored as `SessionStore.confirmCloseKey`.

- [ ] **Step 1: Apply the changes.** Create `app/Halo/Credentials/SshKeyViews.swift`:

```swift
import SwiftUI
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// An SSH key credential's public key: the `authorized_keys` line, its fingerprint,
/// Copy and Share.
struct PublicKeySection: View {
    @Environment(LibraryStore.self) private var library
    let credentialId: String
    @State private var copied = false

    var body: some View {
        Section("Public key") {
            switch library.sshPublicKey(credentialId) {
            case .success(let info):
                Text(info.line)
                    .font(.caption.monospaced())
                    .textSelection(.enabled)
                    .lineLimit(4)
                    .accessibilityIdentifier("publicKeyLine")
                LabeledContent("Type", value: info.keyType)
                LabeledContent("Fingerprint") {
                    Text(info.fingerprint).font(.caption.monospaced()).textSelection(.enabled)
                }
                HStack {
                    Button(copied ? "Copied" : "Copy", systemImage: "doc.on.doc") {
                        copy(info.line)
                        copied = true
                    }
                    .accessibilityIdentifier("copyPublicKey")
                    Spacer()
                    ShareLink(item: info.line) { Label("Share", systemImage: "square.and.arrow.up") }
                }
            case .failure(let error):
                Text(presentableMessage(error)).foregroundStyle(.secondary)
            }
        }
    }

    private func copy(_ text: String) {
        #if os(macOS)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        #else
        UIPasteboard.general.string = text
        #endif
    }
}

/// Creates a new Ed25519 key credential, then shows its public key to copy.
struct GenerateKeySheet: View {
    @Environment(LibraryStore.self) private var library
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var username = ""
    @State private var created: String?

    var body: some View {
        NavigationStack {
            Form {
                if let created {
                    Section {
                        Text("Add this public key to `~/.ssh/authorized_keys` on the computers you'll sign in to.")
                    }
                    PublicKeySection(credentialId: created)
                } else {
                    Section {
                        TextField("Name", text: $name).accessibilityIdentifier("keyName")
                        TextField("User name", text: $username)
                            .autocorrectionDisabled()
                            #if os(iOS)
                            .textInputAutocapitalization(.never)
                            #endif
                            .accessibilityIdentifier("keyUser")
                    } footer: {
                        Text("Halo creates an Ed25519 key and keeps it in your encrypted vault.")
                    }
                    SheetErrorRow()
                }
            }
            .formStyle(.grouped)
            .navigationTitle(created == nil ? "New SSH Key" : "SSH Key Created")
            .toolbar {
                if created == nil {
                    ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Generate") { created = library.generateSshKey(name: name, username: username) }
                            .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
                            .accessibilityIdentifier("generateKey")
                    }
                } else {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done") { dismiss() }.accessibilityIdentifier("generateDone")
                    }
                }
            }
        }
        .sheetScopedMessage()
    }
}
```

Apply to `app/Halo/Library/LibraryStore.swift`:

```diff
diff --git a/app/Halo/Library/LibraryStore.swift b/app/Halo/Library/LibraryStore.swift
index 7695346..8c13bf5 100644
--- a/app/Halo/Library/LibraryStore.swift
+++ b/app/Halo/Library/LibraryStore.swift
@@ -254,6 +254,30 @@ final class LibraryStore {
         credentialCommand { try core.deleteCredential(id: id) }
     }
 
+    /// A new Ed25519 key credential; returns its id.
+    func generateSshKey(name: String, username: String) -> String? {
+        let id = perform { try core.generateSshKey(name: name, username: username) }
+        refreshCredentials()
+        return id
+    }
+
+    /// Imports a private key file, checking it (and its passphrase) first; returns the id.
+    func importSshKey(name: String, username: String, key: String, passphrase: String?,
+                      savePassphrase: Bool) -> String? {
+        let id = perform {
+            try core.importSshKey(name: name, username: username, key: Data(key.utf8),
+                                  passphrase: passphrase, savePassphrase: savePassphrase)
+        }
+        refreshCredentials()
+        return id
+    }
+
+    /// The public half of an SSH key credential, for `authorized_keys`.
+    func sshPublicKey(_ id: String) -> Result<SshPublicKeyInfo, Error> {
+        _ = revision
+        return Result { try core.sshPublicKey(credentialId: id) }
+    }
+
     /// Nodes using a credential, including trashed ones (`deleted == true`).
     func credentialUsers(_ id: String) -> [NodeRow] {
         query { try core.credentialUsers(id: id) } ?? []
```

Apply to `app/Halo/Credentials/CredentialsView.swift`:

```diff
diff --git a/app/Halo/Credentials/CredentialsView.swift b/app/Halo/Credentials/CredentialsView.swift
index 589a201..0274e9a 100644
--- a/app/Halo/Credentials/CredentialsView.swift
+++ b/app/Halo/Credentials/CredentialsView.swift
@@ -5,6 +5,7 @@ struct CredentialsView: View {
     @Environment(\.dismiss) private var dismiss
     @State private var editing: CredentialRow?
     @State private var adding = false
+    @State private var generating = false
     @State private var pendingDelete: CredentialRow?
 
     var body: some View {
@@ -46,10 +47,19 @@ struct CredentialsView: View {
                     Button("Done") { dismiss() }.accessibilityIdentifier("credentialsDone")
                 }
                 ToolbarItem(placement: .primaryAction) {
-                    Button("Add", systemImage: "plus") { adding = true }.accessibilityIdentifier("addCredential")
+                    Menu {
+                        Button("Password or Key…", systemImage: "key") { adding = true }
+                            .accessibilityIdentifier("addPasswordOrKey")
+                        Button("Generate SSH Key…", systemImage: "key.horizontal") { generating = true }
+                            .accessibilityIdentifier("generateSshKey")
+                    } label: {
+                        Label("Add", systemImage: "plus")
+                    }
+                    .accessibilityIdentifier("addCredential")
                 }
             }
             .sheet(isPresented: $adding) { CredentialEditor(existing: nil) }
+            .sheet(isPresented: $generating) { GenerateKeySheet() }
             .sheet(item: $editing) { CredentialEditor(existing: $0) }
             .confirmationDialog("Delete this credential?", isPresented: Binding(
                 get: { pendingDelete != nil }, set: { if !$0 { pendingDelete = nil } }
```

Apply to `app/Halo/Credentials/CredentialEditor.swift`:

```diff
diff --git a/app/Halo/Credentials/CredentialEditor.swift b/app/Halo/Credentials/CredentialEditor.swift
index 3e36751..004f7d2 100644
--- a/app/Halo/Credentials/CredentialEditor.swift
+++ b/app/Halo/Credentials/CredentialEditor.swift
@@ -15,6 +15,8 @@ struct CredentialEditor: View {
     @State private var importedKey: String?
     @State private var importedFileName = ""
     @State private var keyPassphrase = ""
+    /// New SSH keys: keep the passphrase in the vault so connecting doesn't ask.
+    @State private var savePassphrase = true
     @State private var importing = false
     @State private var error: String?
 
@@ -70,10 +72,17 @@ struct CredentialEditor: View {
                         }
                         SecureField("Key passphrase (optional)", text: $keyPassphrase)
                             .accessibilityIdentifier("credKeyPassphrase")
+                        if !isEditing && !keyPassphrase.isEmpty {
+                            Toggle("Save passphrase", isOn: $savePassphrase)
+                                .accessibilityIdentifier("credSavePassphrase")
+                        }
                     }
                 } footer: {
                     Text("Secrets are stored in your encrypted vault and can't be shown again.")
                 }
+                if let existing, existing.kind == .sshKey, kind == .sshKey {
+                    PublicKeySection(credentialId: existing.id)
+                }
                 if let existing {
                     Section("Used by") {
                         let users = library.credentialUsage(existing.id)
@@ -144,6 +153,10 @@ struct CredentialEditor: View {
                 name: name, username: username,
                 domain: domain.isEmpty ? nil : domain, clearDomain: domain.isEmpty,
                 secret: secret))
+        } else if case .sshKey(let key, let passphrase)? = secret {
+            // New keys go through the key importer, which checks the key and its passphrase.
+            ok = library.importSshKey(name: name, username: username, key: key, passphrase: passphrase,
+                                      savePassphrase: savePassphrase) != nil
         } else {
             guard let secret else { return }
             ok = library.createCredential(CredentialInput(
```

Apply to `app/Halo/Settings/SettingsView.swift`:

```diff
diff --git a/app/Halo/Settings/SettingsView.swift b/app/Halo/Settings/SettingsView.swift
index 20a92ce..721fbf0 100644
--- a/app/Halo/Settings/SettingsView.swift
+++ b/app/Halo/Settings/SettingsView.swift
@@ -7,6 +7,7 @@ struct SettingsView: View {
     @State private var quarantineURL: URL?
     @State private var diagnosticsURL: URL?
     @State private var error: String?
+    @AppStorage(SessionStore.confirmCloseKey) private var confirmClose = true
 
     var body: some View {
         NavigationStack {
@@ -21,6 +22,10 @@ struct SettingsView: View {
                     NavigationLink("Regenerate Recovery Key") { RegenerateRecoveryView() }
                         .accessibilityIdentifier("regenerateRecovery")
                 }
+                Section("Sessions") {
+                    Toggle("Confirm before closing a connected tab", isOn: $confirmClose)
+                        .accessibilityIdentifier("confirmCloseToggle")
+                }
                 Section("Diagnostics") {
                     LabeledContent("Unreadable items", value: "\(store.status.quarantined)")
                     if let quarantineURL {
```

- [ ] **Step 2: Run the gate and the tests.**

Run: `xcodegen generate --spec app/project.yml`, then both builds, then the macOS unit tests.
Expected: 57 pass.

- [ ] **Step 3: Commit.**
```bash
git add app/Halo
git commit -m "feat(app): generate and import SSH keys, show public keys; confirm-close setting"
```

---

### Task 7: UI tests against test-sshd, CI, and docs

**Files:**
- Modify: `app/HaloUITests/UITestSupport.swift`, `.gitea/workflows/ci.yml`, `docs/superpowers/specs/2026-10-21-halo-ssh-tabs-design.md`
- Create: `app/HaloUITests/SessionFlowTests.swift`, `docs/superpowers/2026-10-22-ssh-manual-checklist.md`

**Interfaces:**
- **Produces:**
  - `XCUIApplication.freshUnlocked(passphrase:dataName:)`
  - `XCUIApplication.relaunchUnlocked(dataName:passphrase:)`
  - `TestServer.isRunning` (UI tests)
- **Produces:** the CI `apple` job starts `test-sshd` before the tests, stops it afterwards, and passes `-skipPackagePluginValidation`.

- [ ] **Step 1: Write the UI tests.** Apply to `app/HaloUITests/UITestSupport.swift`:

```diff
diff --git a/app/HaloUITests/UITestSupport.swift b/app/HaloUITests/UITestSupport.swift
index 7e2ebac..835b42d 100644
--- a/app/HaloUITests/UITestSupport.swift
+++ b/app/HaloUITests/UITestSupport.swift
@@ -2,10 +2,11 @@ import XCTest
 
 extension XCUIApplication {
     /// Launches with a fresh data folder and no Keychain, then creates a vault and lands unlocked.
-    static func freshUnlocked(passphrase: String = "correct horse battery") -> XCUIApplication {
+    static func freshUnlocked(passphrase: String = "correct horse battery",
+                              dataName: String = "uitest-\(UUID().uuidString)") -> XCUIApplication {
         let app = XCUIApplication()
         app.launchArguments += [
-            "-HaloTestDataName", "uitest-\(UUID().uuidString)",
+            "-HaloTestDataName", dataName,
             "-HaloResetData", "YES",
             "-HaloNoKeychain", "YES",
         ]
@@ -28,6 +29,21 @@ extension XCUIApplication {
         return app
     }
 
+    /// Launches again on an existing test data folder (no reset) and unlocks with the passphrase.
+    static func relaunchUnlocked(dataName: String, passphrase: String = "correct horse battery") -> XCUIApplication {
+        let app = XCUIApplication()
+        app.launchArguments += ["-HaloTestDataName", dataName, "-HaloNoKeychain", "YES"]
+        app.launch()
+        XCTAssertTrue(app.buttons["usePassphrase"].waitForExistence(timeout: 10))
+        app.buttons["usePassphrase"].tap()
+        let field = app.secureTextFields["unlockPassphrase"]
+        XCTAssertTrue(field.waitForExistence(timeout: 5))
+        field.tap(); field.typeText(passphrase)
+        app.buttons["unlockSubmit"].tap()
+        XCTAssertTrue(app.buttons["lock"].waitForExistence(timeout: 20))
+        return app
+    }
+
     func addFolder(_ name: String) {
         buttons["addMenu"].tap()
         buttons["newFolder"].tap()
@@ -59,3 +75,21 @@ extension XCUIElement {
         }
     }
 }
+
+/// `test-sshd` (from `crates/ssh-testserver`) on 127.0.0.1:2222. The simulator shares the Mac's network.
+enum TestServer {
+    static var isRunning: Bool {
+        let fd = socket(AF_INET, SOCK_STREAM, 0)
+        guard fd >= 0 else { return false }
+        defer { close(fd) }
+        var addr = sockaddr_in()
+        addr.sin_family = sa_family_t(AF_INET)
+        addr.sin_port = UInt16(2222).bigEndian
+        addr.sin_addr.s_addr = inet_addr("127.0.0.1")
+        return withUnsafePointer(to: &addr) {
+            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
+                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) == 0
+            }
+        }
+    }
+}
```

Create `app/HaloUITests/SessionFlowTests.swift`:

```swift
import XCTest

/// SSH sessions on iPhone, against `test-sshd` on 127.0.0.1:2222 (user `halo`,
/// password `halo-test`). CI starts the server; these skip when it isn't running.
final class SessionFlowTests: XCTestCase {
    #if os(iOS)
    /// Adds a computer at 127.0.0.1 whose SSH connection uses port 2222.
    @MainActor
    private func addLocalComputer(_ name: String, in app: XCUIApplication) {
        app.addComputer(name, address: "127.0.0.1")
        let row = app.buttons["node-\(name)"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.swipeLeft()
        app.buttons["edit-\(name)"].tap()
        let sshLink = app.buttons["link-SSH (default)"]
        sshLink.scrollIntoView(in: app)
        sshLink.tap()
        let port = app.textFields["input-port"]
        XCTAssertTrue(port.waitForExistence(timeout: 5))
        port.tap()
        port.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 6) + "2222")
        // Number pad has no Return: commit by moving focus to another field.
        let other = app.textFields.allElementsBoundByIndex.first { $0.identifier != "input-port" && $0.exists && $0.isHittable }
        other?.tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()
        XCTAssertTrue(row.waitForExistence(timeout: 5))
    }

    /// Taps a computer and answers the trust and sign-in sheets.
    @MainActor
    private func connectFirstTime(_ name: String, save: Bool, in app: XCUIApplication) {
        app.buttons["node-\(name)"].tap()
        let trust = app.buttons["trustConnect"]
        XCTAssertTrue(trust.waitForExistence(timeout: 10), app.debugDescription)
        trust.tap()
        let user = app.textFields["promptUser"]
        XCTAssertTrue(user.waitForExistence(timeout: 10))
        user.tap(); user.typeText("halo")
        let secret = app.secureTextFields["promptSecret"]
        secret.tap(); secret.typeText("halo-test")
        if save {
            // Tap the switch itself: a tap on the row's centre can land on the label.
            let toggle = app.switches["promptSave"]
            toggle.switches.firstMatch.tap()
            XCTAssertEqual(toggle.value as? String, "1", "Save should be on")
        }
        app.buttons["promptConnect"].tap()
        let tab = app.descendants(matching: .any)["tab-\(name)"]
        XCTAssertTrue(tab.waitForExistence(timeout: 10))
        let connected = NSPredicate(format: "value == 'connected'")
        expectation(for: connected, evaluatedWith: tab)
        waitForExpectations(timeout: 15)
    }

    @MainActor
    func testConnectSaveAndSwitchBetweenTabs() throws {
        try XCTSkipUnless(TestServer.isRunning, "test-sshd isn't listening on 127.0.0.1:2222")
        let app = XCUIApplication.freshUnlocked()
        addLocalComputer("one", in: app)
        connectFirstTime("one", save: true, in: app)

        // ☰ back to the tree; the pill returns to the tabs.
        app.buttons["backToTree"].tap()
        let pill = app.buttons["sessionsPill"]
        XCTAssertTrue(pill.waitForExistence(timeout: 5))
        XCTAssertEqual(pill.label, "1 session")

        // Same server and port: the host key is already trusted, so only sign-in is asked
        // (the saved credential belongs to "one").
        addLocalComputer("two", in: app)
        app.buttons["node-two"].tap()
        XCTAssertTrue(app.textFields["promptUser"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["trustConnect"].exists)
        app.buttons["promptCancel"].tap()
        XCTAssertTrue(app.buttons["overlayConnect"].waitForExistence(timeout: 5), "cancelling leaves Not connected")

        app.buttons["backToTree"].tap()
        XCTAssertEqual(app.buttons["sessionsPill"].label, "2 sessions")
        app.buttons["sessionsPill"].tap()
        let first = app.descendants(matching: .any)["tab-one"]
        XCTAssertTrue(first.waitForExistence(timeout: 5))
        first.tap()
        XCTAssertEqual(first.value as? String, "connected")

        // Closing a connected tab asks first.
        first.press(forDuration: 1.0)
        app.buttons["Close"].tap()
        // iOS exposes a confirmation dialog's button twice.
        let confirm = app.buttons["confirmCloseTab"].firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 5))
        confirm.tap()
        XCTAssertFalse(first.waitForExistence(timeout: 2))

        // The credential was saved as user@address. Wait for the tree before tapping its toolbar.
        app.buttons["backToTree"].tap()
        XCTAssertTrue(app.buttons["sessionsPill"].waitForExistence(timeout: 5))
        app.buttons["credentialsButton"].tap()
        XCTAssertTrue(app.descendants(matching: .any)["credentialsList"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["credential-halo@127.0.0.1"].waitForExistence(timeout: 5))
    }

    @MainActor
    func testTabsComeBackDisconnectedAfterRelaunch() throws {
        try XCTSkipUnless(TestServer.isRunning, "test-sshd isn't listening on 127.0.0.1:2222")
        let dataName = "uitest-\(UUID().uuidString)"
        var app = XCUIApplication.freshUnlocked(dataName: dataName)
        addLocalComputer("kept", in: app)
        connectFirstTime("kept", save: false, in: app)
        app.terminate()

        app = XCUIApplication.relaunchUnlocked(dataName: dataName)
        let pill = app.buttons["sessionsPill"]
        XCTAssertTrue(pill.waitForExistence(timeout: 5))
        pill.tap()
        let tab = app.descendants(matching: .any)["tab-kept"]
        XCTAssertTrue(tab.waitForExistence(timeout: 5))
        XCTAssertEqual(tab.value as? String, "not connected")
        XCTAssertTrue(app.buttons["overlayConnect"].exists)
    }

    @MainActor
    func testGeneratedKeyShowsItsPublicKey() throws {
        let app = XCUIApplication.freshUnlocked()
        app.buttons["credentialsButton"].tap()
        app.buttons["addCredential"].tap()
        app.buttons["generateSshKey"].tap()
        let name = app.textFields["keyName"]
        XCTAssertTrue(name.waitForExistence(timeout: 5))
        name.tap(); name.typeText("Laptop")
        app.buttons["generateKey"].tap()
        let line = app.staticTexts["publicKeyLine"]
        XCTAssertTrue(line.waitForExistence(timeout: 5))
        XCTAssertTrue(line.label.hasPrefix("ssh-ed25519 AAAA"), line.label)
        app.buttons["generateDone"].tap()
        XCTAssertTrue(app.buttons["credential-Laptop"].waitForExistence(timeout: 5))
    }
    #endif
}
```

- [ ] **Step 2: Run the whole iOS suite.** Start `test-sshd` first.

Run:
```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```
Expected: `** TEST SUCCEEDED **`, with every `SessionFlowTests` case passing and none skipped. The connect flow takes about 2 minutes.

- [ ] **Step 3: CI.** Apply to `.gitea/workflows/ci.yml`:

```diff
diff --git a/.gitea/workflows/ci.yml b/.gitea/workflows/ci.yml
index c3815bc..d199ec3 100644
--- a/.gitea/workflows/ci.yml
+++ b/.gitea/workflows/ci.yml
@@ -46,12 +46,20 @@ jobs:
         run: |
           export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
           cargo build --locked -p halo-ssh-testserver --bin test-sshd
+      - name: Start test-sshd
+        # UI and session tests sign in to it on 127.0.0.1:2222 (the simulator shares this network).
+        run: |
+          mkdir -p build
+          nohup target/debug/test-sshd --port 2222 > build/test-sshd.log 2>&1 &
+          for i in $(seq 1 40); do nc -z 127.0.0.1 2222 && exit 0; sleep 0.5; done
+          cat build/test-sshd.log; exit 1
       - name: Generate project
         run: xcodegen generate --spec app/project.yml
       - name: Test (macOS unit tests)
         run: >
           xcodebuild test -project app/Halo.xcodeproj -scheme Halo
           -destination 'platform=macOS' -only-testing:HaloTests
+          -skipPackagePluginValidation
           -resultBundlePath build/macos.xcresult
           CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM=
           HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
@@ -59,8 +67,12 @@ jobs:
         run: >
           xcodebuild test -project app/Halo.xcodeproj -scheme Halo
           -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest'
+          -skipPackagePluginValidation
           -resultBundlePath build/ios.xcresult
           CODE_SIGNING_ALLOWED=NO
+      - name: Stop test-sshd
+        if: always()
+        run: pkill -f "test-sshd --port 2222" || true
       - uses: actions/upload-artifact@v3
         if: failure()
         with:
```

- [ ] **Step 4: Docs.**
  - **The SSH spec** (`docs/superpowers/specs/2026-10-21-halo-ssh-tabs-design.md`): add the section `## 12. Changes made while planning C2` at the end, listing this plan's "Deviations from the spec" bullets word for word.
  - **The manual checklist:** create `docs/superpowers/2026-10-22-ssh-manual-checklist.md`:
```markdown
# SSH sessions — manual checklist

Run on real hardware before calling the SSH milestone done. Note the device, OS and result for each.

- [ ] Connect to real OpenSSH on Linux and on macOS (password, key, encrypted key, keyboard-interactive).
- [ ] `vim`, `htop` and `tmux` render correctly; resizing the window or rotating the phone resizes them.
- [ ] Paste a large block (over 1 MB) into `cat > /dev/null`; the session stays responsive and Close works.
- [ ] Switch Wi-Fi to cellular mid-session: the tab shows Reconnecting, then a `── reconnected ──` line.
- [ ] Background the iPhone app for 10 seconds, then 5 minutes; note how long the tab takes to notice
      a dead connection (keepalive is 30 s × 3) — this decides whether a "check sessions on return"
      follow-up is needed.
- [ ] iPad with a hardware keyboard: the extra keys row hides; ⌘W, ⌘1–9, ⌃Tab and ⌘+/−/0 work.
- [ ] iPhone landscape: the tab strip hides; the tabs button brings it back.
- [ ] Lock the vault with sessions open: they keep running; unlocking shows them unchanged.
- [ ] Mac: ⌘W asks before closing a connected tab; turning the setting off skips the question;
      quitting with connected sessions asks first.
- [ ] Changed host key: the red warning shows both fingerprints; Cancel is the default.
- [ ] VoiceOver reads tab names and states on the Mac tab bar and the iPhone strip.
```

- [ ] **Step 5: Commit.**
```bash
git add app/HaloUITests .gitea/workflows/ci.yml docs/superpowers
git commit -m "test(app): SSH session UI flows against test-sshd; CI starts it; C2 docs"
```

---

## Spec coverage (C2)

| Spec | Where |
|---|---|
| §6 Connecting: focus the existing tab, ⌥ for a new one, Connecting at once | Tasks 3, 5 |
| §6 Trust prompts (New, Changed with a second confirmation, Cancel default) | Task 4 |
| §6 Credential prompt with Save / Update and the Rejected wording; keyboard-interactive sheet | Task 4 |
| §6 Reconnect overlay (attempt, next retry, Retry Now); the `── reconnected HH:MM ──` line | Tasks 3, 4 |
| §6 iOS backgrounding, network changes, lock keeps sessions, Mac quit confirmation | Tasks 3, 5 |
| §6 Tab persistence: restored disconnected, Trash tabs can only close, deleted ones dropped | Task 3 |
| §7 Mac and regular iPad: tab bar, dots, hover close, drag reorder, context menu, bell badge, shortcuts | Task 5 |
| §7 Terminal: fonts and themes from settings, 10,000 lines of scrollback, debounced resize, per-tab font size | Tasks 1, 2, 3 |
| §7 Overlays for every state | Task 4 |
| §7 iPhone: tree root, full-screen tabs, ☰ / chips / ＋, swipe, long-press, sessions pill, landscape hiding | Task 5 |
| §7 Extra keys row, sticky Ctrl and Alt, second page, hidden with a hardware keyboard | Tasks 2, 4 |
| §7 Keys UI: generate, import (checked), public key with Copy and Share | Task 6 |
| §7 Theme picker | Task 1 |
| §7 Settings toggle "Confirm before closing a connected tab" | Task 6 |
| §8 Close reasons as sentences, with Reconnect and Edit Connection | Tasks 2, 4 |
| C1 fix round: `SessionEvent.notice` shown as a banner | Tasks 3, 4 |
| §9 App: `test-sshd` in CI; UI flows (connect, save, two iPhone tabs, close confirmation, relaunch, key generation) | Task 7 |
| §9 Manual checklist | Task 7 |


# Halo Proxmox Console — Plan G2: the app

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Proxmox Console in Halo's app, on the Rust core from Plan G1:
- "Proxmox Console" in Add Connection, opening in a graphical tab ("pve · Proxmox Console") that reads the `proxmox.*` settings;
- the certificate prompt worded for a server, and Proxmox's own messages in the closed overlay;
- a power menu in the session toolbar (Reboot, Shut Down, Reset for VMs, Stop, and Start when off), each asked first with Cancel as the default, under a header with the guest's state;
- the off screen ("*name* is off", Start and Close) and the start prompt;
- the API token prompt, token labels in the credential editor, and the setup help;
- the inspector's Guest row, with **Choose…** (the server's guests, searchable) and typed fields under Advanced;
- end-to-end tests against `test-pved`, an iPhone UI test, the manual checklist, and spec §14.

**Architecture:**
- **Tabs (Task 1):** `.proxmox` is a graphical protocol. `GraphicalSettings` reads `proxmox.*` (VNC's settings) and marks `sizesConsole`, so `SessionStore.graphicalOpen` sends the view's size in pixels (`GraphicalOpen(console:)`), after the same layout wait as RDP. `CertificateDetails.server` (`.windows` or `.proxmox`) words the certificate prompt. `CloseReason.message(host:certificates:explained:)` shows Proxmox's internal errors.
- **Power (Tasks 2–3):** `SessionTab.guest` (read from the connection when the tab opens and connects), `guestStatus` (from `SessionEvent.guestStatus`), `power(_:)` (`GraphicalSession.power(action:)`), and `TabPhase.guestOff` with `starting`. `PowerMenu` in `SessionToolbarItems`; pure wording in `GuestPower.swift`. `TabPrompt.startGuest` and `StartGuestPromptView`, answered with `answerTrust`.
- **Sign-in (Task 4):** `CredentialPromptView` handles `CredentialPromptKind.apiToken`; `ProxmoxHelp` and `ProxmoxHelpButton`; `CredentialEditor.holdsToken(usedBy:)`.
- **Inspector (Task 5):** `ProxmoxGuestSection` after the endpoint's first section; `GuestPickerSheet` driven by `GuestPickerModel` (`listProxmoxGuests`, `trustProxmoxCertificate`); `CertificateSections` shared with the certificate prompt; `LibraryStore.proxmoxGuest`, `setProxmoxGuest`, `proxmoxGuests` and `trustProxmoxCertificate`.
- **No Rust or FFI changes.** The app uses G1's `openGraphical`, `GraphicalSession.power(action:)`, `proxmoxGuest`/`setProxmoxGuest`, `listProxmoxGuests` and `trustProxmoxCertificate` (`docs/superpowers/plans/2026-11-03-halo-ffi-proxmox-swift-api.txt`).

**Tech Stack:** Swift 6 (strict concurrency), SwiftUI, XCTest and XCUITest; XcodeGen; the G1 XCFramework (UniFFI 0.32); `test-pved` from `crates/proxmox-testserver`.

**Spec:** `docs/superpowers/specs/2026-11-03-halo-proxmox-console-design.md` (§1 decisions, §7 behaviour the app shows, §8 App, §9 Errors, §10 app tests, §11 G2), with G1's changes in §13. Task 7 adds §14, this plan's changes.

**Builds on:** `main` at `f931dc9` (Plan G1 merged).

**Provenance:** Every diff in this plan was written and run before the plan, in a throwaway checkout of `f931dc9`, one task at a time, with the app gate after each task:
- 191 macOS unit tests at the end (174 before), with the macOS and iOS Simulator builds free of warnings and errors in Halo's sources after every task;
- the two end-to-end tests against `test-pved` passing (not skipped) from Task 6 on, and the server's guests back in their starting state afterwards;
- the unit tests on the iPhone 17 Pro simulator once at the end (191 tests);
- the UI test on the iPhone 17 Pro simulator;
- then replayed task by task from this document onto a fresh checkout of `f931dc9`, with the app gate after every task: every diff applied cleanly, the macOS totals matched each task's (178, 181, 183, 185, 189, 191, 191), the UI test passed, and the final tree was identical to the draft's.

While the draft's tests ran, `test-sshd` and `test-vncd` happened to be running and `test-rdpd` wasn't, so the two `test-rdpd` tests skipped. The totals don't depend on that.

Copy code exactly. If something doesn't compile or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** Swift 6 with `SWIFT_STRICT_CONCURRENCY: complete`; deployment targets iOS 26 and macOS 26. CI's macOS runner has Xcode 26.5, so use no API newer than the iOS 26 / macOS 26 SDKs. For cargo, run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first.
- **No Rust changes.** Build the XCFramework once after a fresh checkout, from the repository root with `CARGO_TARGET_DIR` unset: `scripts/build-xcframework.sh` (it ends with `built …/HaloCore.xcframework`).
- **App gate** (every task):

```bash
xcodegen generate --spec app/project.yml
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
xcodebuild build -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
```

  Both builds must succeed with no `warning:` or `error:` lines from `app/Halo/` (SwiftTerm's "missing creator for mutated node" warning is Xcode's, not ours). Each task gives the macOS test total (`Executed N tests`). Tests that need `test-sshd` (127.0.0.1:2222), `test-vncd` (127.0.0.1:5959), `test-rdpd` (127.0.0.1:3390) or, from Task 6, `test-pved` (127.0.0.1:8007) skip when that server isn't running; a running one turns a skip into a pass, and the totals don't change.
- **`test-pved`:** `cargo build --locked -p halo-proxmox-testserver --bin test-pved`, then `target/debug/test-pved --port 8007` (log on 8008, certificate rotation on 8009). It binds 127.0.0.1 only. Its guests' power state lasts as long as it runs, and the tests leave it as they found it: VM 100 `web-01` running, VM 101 `db-01` stopped, container 200 `dns` running. If a test was interrupted, restart the server.
- **Test tokens:** `halo@pve!test` / `halo-test-secret`. The user's real token stays in `~/.config/halo-spikes/.env`; G2 never reads it.
- **Simulators:** never run two `xcodebuild test` runs on the same simulator at once.
- **Applying diffs:** each task's Step 1 is a unified diff against the previous task's result. Save it to a file and run `git apply <file>`. Delete the file before committing. If a diff doesn't apply cleanly, stop and report.
- **Secrets:** never print or log a token secret. `CredentialAnswer` holds it; don't dump it.
- **Agents** never use MCP or connector tools, and never push, merge or open a PR.

## Deviations from the spec

Task 7 records each of these in spec §14:
- **The closed overlay shows Proxmox's own messages** (an internal error is a sentence for the user there) and offers Edit Connection with them (Task 1).
- **The certificate prompt says "server"** for Proxmox, leaves out port 8006, and has Proxmox's renewal and name hints (Task 1).
- **A Proxmox tab waits for its layout**, as RDP's does, and sends the view's size; Rust uses it only for containers (Task 1).
- **The tab reads its guest when it connects**, and the menu, questions and off screen call it by its saved name, else "VM 104" / "CT 200" (Task 2).
- **Start doesn't ask**; the menu offers only Start while the guest is off, and is disabled with no guest or while connecting (Task 2).
- **The confirmations' wording** for Reboot and Shut Down, and the header's uptime units (Task 2).
- **The start prompt's wording**: "Start *name*?" / "*name* is stopped. Start it and connect to its console?" (Task 3).
- **The picker answers its own errors**, including the certificate, which it shows with a Trust button (Task 5).
- **Advanced's typed guest keeps the saved name** only when it names the same guest; **Clear** removes the guest (Task 5).
- **Token labels** show when a computer with a Proxmox connection uses the credential, not for a credential used only through a folder's Proxmox defaults (Task 4).
- **The setup help is a sheet** opened from the token prompt, the credential editor and the picker (Task 4).
- **The UI test uses only container 200**, because the unit tests stop and start VMs 100 and 101 on the same server (Task 7).

## Files

| File | Task | Responsibility |
|---|---|---|
| `app/Halo/Library/Display.swift` | 1 | Proxmox Console in Add Connection |
| `app/Halo/Graphics/GraphicalSettings.swift`, `RdpDisplay.swift` | 1 | `proxmox.*` settings, `sizesConsole`, `GraphicalOpen(console:)` |
| `app/Halo/Sessions/CertificateDetails.swift` | 1 | `CertificateServer` and its wording |
| `app/Halo/Sessions/TabPhase.swift` | 1, 3 | Explained internal errors, `offersEdit(explained:)`; `guestOff`; `TabPrompt.startGuest` |
| `app/Halo/Graphics/GuestPower.swift` | 2 | Guest names, `GuestStatus` and its header, power actions' titles, questions and menu |
| `app/Halo/Graphics/SessionToolbar.swift` | 2 | `PowerMenu` |
| `app/Halo/Sessions/SessionTab.swift` | 1–3 | `usesCertificates`, `guest`, `guestStatus`, `power(_:)`, `starting` |
| `app/Halo/Sessions/SessionStore.swift`, `SessionContentView.swift` | 1–3 | Proxmox tabs connect after layout and read their guest; the off screen and "Starting…" |
| `app/Halo/Sessions/SessionPromptSheet.swift` | 3–5 | `StartGuestPromptView`; the token prompt; `CertificateSections` |
| `app/Halo/Sessions/ProxmoxHelp.swift` | 4 | The setup help and its button |
| `app/Halo/Credentials/CredentialEditor.swift` | 4 | Token labels |
| `app/Halo/Inspector/ProxmoxGuestSection.swift`, `GuestPicker.swift`, `InspectorView.swift` | 5 | The Guest row, Advanced, the picker |
| `app/Halo/Library/LibraryStore.swift` | 2, 5 | Guest and picker calls |
| `app/HaloTests/*` | 1–6 | Unit tests; `TestServer.pvedIsRunning` and `pvedLog()`; end to end against `test-pved` |
| `app/HaloUITests/ProxmoxFlowTests.swift`, `UITestSupport.swift` | 7 | The iPhone UI test and `addProxmoxComputer` |
| `docs/superpowers/2026-11-03-proxmox-manual-checklist.md`, the spec | 7 | The manual checklist; §14 |


---

### Task 1: Proxmox tabs

**Files:**
- Modify: `app/Halo/Graphics/GraphicalSettings.swift`, `app/Halo/Graphics/RdpDisplay.swift`, `app/Halo/Library/Display.swift`, `app/Halo/Sessions/CertificateDetails.swift`, `app/Halo/Sessions/SessionContentView.swift`, `app/Halo/Sessions/SessionStore.swift`, `app/Halo/Sessions/SessionTab.swift`, `app/Halo/Sessions/TabPhase.swift`, `app/HaloTests/GraphicsModelTests.swift`, `app/HaloTests/SessionModelTests.swift`, `app/HaloTests/SessionStoreTests.swift`

**Interfaces:**
- **Consumes** (G1): `ProtocolTag.proxmox`, `openGraphical(endpointId:view:)`, `CloseReason.internal(message:)`, `SessionEvent.certificatePrompt`.
- **Produces:**
  - `ProtocolTag.all` includes `.proxmox`; `SessionStore.isGraphical(_:)` is `tag != .ssh`; `SessionStore.waitsForLayout(_:)` (RDP and Proxmox).
  - `GraphicalSettings.sizesConsole` (true for `.proxmox`); `GraphicalSettings.scalingKey(for: .proxmox) == "proxmox.scaling"`; `GraphicalOpen(console: DisplaySpace)`.
  - `CertificateServer { windows, proxmox }` with `defaultPort`, `noun`, `renewer`; `CertificateDetails.server` (default `.windows`).
  - `SessionTab.usesCertificates`.
  - `CloseReason.message(host:certificates:explained:)` and `CloseReason.offersEdit(explained:) -> Bool`.

Spec §8 (Session), §9. Proxmox Console joins Add Connection and opens in a graphical tab that reads `proxmox.*` (VNC's settings). Like RDP, a new tab waits for its view's first layout (at most 1 s) and sends the view's size in pixels; Rust uses it only for a container's console. The certificate prompt gets a Proxmox wording (spec §9: "server" for "computer"), and the closed overlay shows Proxmox's own sentences for internal errors ("No guest 104 on pve2."), which Rust sends as `Internal`, with Edit Connection beside Reconnect. `CloseReason.offersEdit` becomes a function, so its tests change too.

- [ ] **Step 1: Apply the change.** Save this diff to `task-1.diff` and run `git apply task-1.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/app/Halo/Graphics/GraphicalSettings.swift b/app/Halo/Graphics/GraphicalSettings.swift
index db29f7a..309e129 100644
--- a/app/Halo/Graphics/GraphicalSettings.swift
+++ b/app/Halo/Graphics/GraphicalSettings.swift
@@ -1,7 +1,7 @@
 import Foundation
 
 /// A graphical connection's display settings, from its effective values in
-/// the inspector model (keys `vnc.*`, `screen_sharing.*` or `rdp.*`).
+/// the inspector model (keys `vnc.*`, `screen_sharing.*`, `rdp.*` or `proxmox.*`).
 struct GraphicalSettings: Equatable {
     var scaling: DisplayMode = .smartSizing
     /// VNC: ask the server to match the view's size (ExtendedDesktopSize).
@@ -19,6 +19,9 @@ struct GraphicalSettings: Equatable {
     /// RDP: sound plays on this device (`rdp.audio` "local", the built-in
     /// default). With "remote" or "off" Windows sends none here.
     var playsSound = false
+    /// Proxmox: the console opens at the view's size (a container's console
+    /// takes it; a VM keeps its own).
+    var sizesConsole = false
 
     static let standard = GraphicalSettings()
 
@@ -32,11 +35,12 @@ struct GraphicalSettings: Equatable {
             rdp = RdpDisplay()
             playsSound = true
         }
+        sizesConsole = tag == .proxmox
         guard let model else { return }
         var phoneResolution: RdpResolution?
         for field in model.sections.flatMap(\.fields) {
             let key = field.key.split(separator: ".", maxSplits: 1).last.map(String.init) ?? ""
-            guard ["rdp.", "vnc.", "screen_sharing."].contains(where: field.key.hasPrefix) else { continue }
+            guard ["rdp.", "vnc.", "screen_sharing.", "proxmox."].contains(where: field.key.hasPrefix) else { continue }
             switch (key, field.value) {
             case ("scaling", .choice(let id)):
                 scaling = DisplayMode(rawValue: id) ?? .smartSizing
@@ -69,9 +73,8 @@ struct GraphicalSettings: Equatable {
         case .vnc: "vnc.scaling"
         case .screenSharing: "screen_sharing.scaling"
         case .rdp: "rdp.scaling"
+        case .proxmox: "proxmox.scaling"
         case .ssh: nil
-        // Plan G2 opens Proxmox consoles and reads "proxmox.scaling".
-        case .proxmox: nil
         }
     }
 }
diff --git a/app/Halo/Graphics/RdpDisplay.swift b/app/Halo/Graphics/RdpDisplay.swift
index a1a09f1..0e5a995 100644
--- a/app/Halo/Graphics/RdpDisplay.swift
+++ b/app/Halo/Graphics/RdpDisplay.swift
@@ -140,6 +140,14 @@ extension GraphicalOpen {
                   keyboardLayout: keyboardLayout, phone: phone)
     }
 
+    /// A Proxmox console at the view's size in pixels. Rust sends it only for
+    /// a container, clamped to what Proxmox accepts.
+    init(console space: DisplaySpace) {
+        func pixels(_ v: CGFloat) -> UInt32 { v.isFinite && v > 0 ? UInt32(clamping: Int(v.rounded())) : 0 }
+        self.init(width: pixels(space.view.width), height: pixels(space.view.height), scalePercent: 100,
+                  keyboardLayout: "", phone: false)
+    }
+
     /// VNC and Screen Sharing ignore the view.
     static let ignored = GraphicalOpen(width: 0, height: 0, scalePercent: 100, keyboardLayout: "", phone: false)
 }
diff --git a/app/Halo/Library/Display.swift b/app/Halo/Library/Display.swift
index e65a2ef..401eba5 100644
--- a/app/Halo/Library/Display.swift
+++ b/app/Halo/Library/Display.swift
@@ -1,7 +1,7 @@
 import Foundation
 
 extension ProtocolTag {
-    static let all: [ProtocolTag] = [.rdp, .ssh, .vnc, .screenSharing]
+    static let all: [ProtocolTag] = [.rdp, .ssh, .vnc, .screenSharing, .proxmox]
 
     var title: String {
         switch self {
@@ -9,7 +9,6 @@ extension ProtocolTag {
         case .ssh: "SSH"
         case .vnc: "VNC"
         case .screenSharing: "Screen Sharing"
-        // Not offered in the picker yet; Plan G2 adds the Proxmox Console UI.
         case .proxmox: "Proxmox Console"
         }
     }
diff --git a/app/Halo/Sessions/CertificateDetails.swift b/app/Halo/Sessions/CertificateDetails.swift
index db22a13..3b286a7 100644
--- a/app/Halo/Sessions/CertificateDetails.swift
+++ b/app/Halo/Sessions/CertificateDetails.swift
@@ -1,6 +1,18 @@
 import Foundation
 
-/// An RDP server's TLS certificate, as its prompt shows it (spec §5).
+/// Whose certificate a prompt shows: a Windows computer's (RDP) or a
+/// Proxmox VE server's. The wording differs a little.
+enum CertificateServer: Equatable {
+    case windows
+    case proxmox
+
+    var defaultPort: UInt16 { self == .windows ? 3389 : 8006 }
+    /// "computer" or "server".
+    var noun: String { self == .windows ? "computer" : "server" }
+    var renewer: String { self == .windows ? "Windows renews its own certificate" : "Proxmox VE renews its certificates" }
+}
+
+/// An RDP or Proxmox server's TLS certificate, as its prompt shows it (RDP spec §5).
 struct CertificateDetails: Equatable {
     var host: String
     var port: UInt16
@@ -15,6 +27,7 @@ struct CertificateDetails: Equatable {
     /// It names the address typed into Halo.
     var nameMatches: Bool
     var kind: CertificateKind
+    var server: CertificateServer = .windows
 
     init(host: String, port: UInt16, sha256: String, subject: String, issuer: String, notBeforeMs: Int64,
          notAfterMs: Int64, trustedBySystem: Bool, nameMatches: Bool, kind: CertificateKind) {
@@ -36,7 +49,7 @@ struct CertificateDetails: Equatable {
     }
 
     /// A changed certificate this close to its predecessor's expiry is most
-    /// likely Windows renewing its own.
+    /// likely the server renewing its own.
     static let renewalWindow: TimeInterval = 30 * 24 * 60 * 60
 
     /// The subject's common name ("PC01" in "CN=PC01"), else the whole subject.
@@ -64,29 +77,37 @@ struct CertificateDetails: Equatable {
             previousExpiry = oldExpiry?.formatted(style)
             if let oldExpiry, oldExpiry.timeIntervalSince(now) <= Self.renewalWindow {
                 let verb = oldExpiry <= now ? "expired" : "expires"
-                warning = "The previous certificate \(verb) on \(oldExpiry.formatted(style)). Windows renews its "
-                    + "own certificate, so this is expected if nothing else changed."
+                warning = "The previous certificate \(verb) on \(oldExpiry.formatted(style)). \(server.renewer), "
+                    + "so this is expected if nothing else changed."
             } else {
                 warning = "This could mean someone is intercepting the connection."
             }
         }
         return CertificateWording(
-            title: isChanged ? "Certificate Changed" : "Trust This Computer?",
+            title: isChanged ? "Certificate Changed" : "Trust This \(server.noun.capitalized)?",
             headline: isChanged
                 ? "The certificate for \(host) has changed."
-                : "Halo hasn't seen this computer's certificate before.",
+                : "Halo hasn't seen this \(server.noun)'s certificate before.",
             warning: warning,
             previous: previous,
             previousExpiry: previousExpiry,
-            server: port == 3389 ? host : "\(host):\(port)",
+            server: port == server.defaultPort ? host : "\(host):\(port)",
             validity: "\(notBefore.formatted(style)) to \(notAfter.formatted(style))",
             authority: trustedBySystem
                 ? "Issued by an authority this device trusts"
                 : "Self-signed, or not trusted by this device",
-            name: nameMatches
-                ? nil
-                : "It's issued to \(commonName), not \(host). Windows names its certificate after the computer, "
-                    + "so this is usual.")
+            name: nameMatches ? nil : nameNote)
+    }
+
+    private var nameNote: String {
+        switch server {
+        case .windows:
+            "It's issued to \(commonName), not \(host). Windows names its certificate after the computer, "
+                + "so this is usual."
+        case .proxmox:
+            "It's issued to \(commonName), not \(host). Proxmox VE names its own certificate after the node, "
+                + "so this is usual for an address it doesn't list."
+        }
     }
 }
 
diff --git a/app/Halo/Sessions/SessionContentView.swift b/app/Halo/Sessions/SessionContentView.swift
index 07437ae..82d72f5 100644
--- a/app/Halo/Sessions/SessionContentView.swift
+++ b/app/Halo/Sessions/SessionContentView.swift
@@ -76,14 +76,15 @@ struct SessionStatusOverlay: View {
                     Button("Cancel") { sessions.close(tab) }
                 }
             case .closed(let reason):
-                Text(reason.message(host: tab.hostName, certificates: tab.endpointProtocol == .rdp))
+                Text(reason.message(host: tab.hostName, certificates: tab.usesCertificates,
+                                    explained: tab.endpointProtocol == .proxmox))
                     .multilineTextAlignment(.center)
                     .accessibilityIdentifier("overlayMessage")
                 HStack {
                     Button("Reconnect") { sessions.connect(tab, library: library) }
                         .buttonStyle(.borderedProminent)
                         .accessibilityIdentifier("overlayReconnect")
-                    if reason.offersEdit { editButton }
+                    if reason.offersEdit(explained: tab.endpointProtocol == .proxmox) { editButton }
                 }
             case .notConnected:
                 Text("Not connected")
diff --git a/app/Halo/Sessions/SessionStore.swift b/app/Halo/Sessions/SessionStore.swift
index fe948dd..9064021 100644
--- a/app/Halo/Sessions/SessionStore.swift
+++ b/app/Halo/Sessions/SessionStore.swift
@@ -75,10 +75,13 @@ final class SessionStore {
         row.endpoints.first(where: \.isDefault) ?? row.endpoints.first
     }
 
-    /// Every protocol connects: SSH, Remote Desktop, VNC and Screen Sharing.
+    /// Every protocol connects: SSH, Remote Desktop, VNC, Screen Sharing and Proxmox Console.
     static func canConnect(_ endpoint: EndpointRow) -> Bool { true }
 
-    static func isGraphical(_ tag: ProtocolTag) -> Bool { tag == .rdp || tag == .vnc || tag == .screenSharing }
+    static func isGraphical(_ tag: ProtocolTag) -> Bool { tag != .ssh }
+
+    /// RDP and Proxmox start at the view's size, so a new tab waits for its layout.
+    static func waitsForLayout(_ tag: ProtocolTag) -> Bool { tag == .rdp || tag == .proxmox }
 
     /// Opens a connection: focuses its existing tab unless `newTab`, else adds one and connects.
     func open(host: NodeRow, endpoint: EndpointRow, library: LibraryStore, newTab: Bool = false) {
@@ -101,12 +104,12 @@ final class SessionStore {
     }
 
     /// Starts a new session for the tab (Connect, Reconnect). Its scrollback or last frame stays.
-    /// An RDP tab whose view hasn't been laid out yet (it has just opened)
-    /// waits for its size, at most `layoutWait`, so the desktop starts at it.
+    /// An RDP or Proxmox tab whose view hasn't been laid out yet (it has just
+    /// opened) waits for its size, at most `layoutWait`, so the desktop starts at it.
     /// One laid out before starts at once, at its last size, even off screen.
     func connect(_ tab: SessionTab, library: LibraryStore) {
         if let row = library.row(tab.hostId) { tab.hostName = row.name }
-        guard tab.endpointProtocol == .rdp, let graphics = tab.graphics, !graphics.hasLayout else {
+        guard Self.waitsForLayout(tab.endpointProtocol), let graphics = tab.graphics, !graphics.hasLayout else {
             return openSession(tab, library: library)
         }
         tab.detach()
@@ -123,7 +126,7 @@ final class SessionStore {
     /// The last `GraphicalOpen` a tab connected with (tests read it).
     @ObservationIgnored private(set) var lastGraphicalOpen: GraphicalOpen?
 
-    /// RDP: how long a connecting tab waits for its view's first layout before
+    /// RDP and Proxmox: how long a connecting tab waits for its view's first layout before
     /// it falls back to its window's or the screen's size.
     var layoutWait: Duration = .seconds(1)
 
@@ -137,9 +140,11 @@ final class SessionStore {
     }()
 
     /// What `openGraphical` is given: RDP's first size, scale and keyboard
-    /// layout from its settings and where the view is. VNC and Screen Sharing ignore it.
+    /// layout from its settings and where the view is; Proxmox's console size
+    /// (the view's). VNC and Screen Sharing ignore it.
     static func graphicalOpen(settings: GraphicalSettings, space: DisplaySpace,
                               hardwareKeyboard: () -> String) -> GraphicalOpen {
+        if settings.sizesConsole { return GraphicalOpen(console: space) }
         guard let rdp = settings.rdp else { return .ignored }
         let keyboard = KeyboardLayout.tag(setting: settings.keyboardLayout, hardware: hardwareKeyboard)
         return GraphicalOpen(rdp: rdp, space: space, keyboardLayout: keyboard, phone: settings.phone)
diff --git a/app/Halo/Sessions/SessionTab.swift b/app/Halo/Sessions/SessionTab.swift
index afffe56..d528042 100644
--- a/app/Halo/Sessions/SessionTab.swift
+++ b/app/Halo/Sessions/SessionTab.swift
@@ -70,6 +70,9 @@ final class SessionTab: Identifiable {
     /// RDP: the session's sound is being read.
     var readsAudio: Bool { audioPump != nil }
 
+    /// RDP and Proxmox servers prove themselves with a certificate, not a host key.
+    var usesCertificates: Bool { endpointProtocol == .rdp || endpointProtocol == .proxmox }
+
     /// Screen Sharing tabs say they aren't encrypted (in the tooltip and the iPhone menu).
     var isScreenSharing: Bool { endpointProtocol == .screenSharing }
 
@@ -215,9 +218,11 @@ final class SessionTab: Identifiable {
             prompt = .insecure(promptId: id, host: host, port: port, kind: kind)
         case .certificatePrompt(let id, let host, let port, let sha256, let subject, let issuer, let notBeforeMs,
                                 let notAfterMs, let trustedBySystem, let nameMatches, let kind):
-            prompt = .certificate(promptId: id, details: CertificateDetails(
+            var details = CertificateDetails(
                 host: host, port: port, sha256: sha256, subject: subject, issuer: issuer, notBeforeMs: notBeforeMs,
-                notAfterMs: notAfterMs, trustedBySystem: trustedBySystem, nameMatches: nameMatches, kind: kind))
+                notAfterMs: notAfterMs, trustedBySystem: trustedBySystem, nameMatches: nameMatches, kind: kind)
+            details.server = endpointProtocol == .proxmox ? .proxmox : .windows
+            prompt = .certificate(promptId: id, details: details)
         case .startGuestPrompt(let id, _):
             // Plan G2 adds its sheet; until then a stopped guest is not started (Cancel).
             session?.answerTrust(promptId: id, trust: false)
diff --git a/app/Halo/Sessions/TabPhase.swift b/app/Halo/Sessions/TabPhase.swift
index 6db9e4f..312506d 100644
--- a/app/Halo/Sessions/TabPhase.swift
+++ b/app/Halo/Sessions/TabPhase.swift
@@ -103,8 +103,10 @@ extension InsecureKind {
 
 extension CloseReason {
     /// A plain-language sentence for the closed overlay (spec §8).
-    /// `certificates`: the server proves itself with a certificate (RDP), not a host key.
-    func message(host: String, certificates: Bool = false) -> String {
+    /// `certificates`: the server proves itself with a certificate (RDP,
+    /// Proxmox), not a host key. `explained`: an internal error carries a
+    /// sentence for the user (Proxmox: "No guest 104 on pve2.").
+    func message(host: String, certificates: Bool = false, explained: Bool = false) -> String {
         switch self {
         case .network(let kind):
             switch kind {
@@ -134,16 +136,18 @@ extension CloseReason {
                 "Session ended."
             }
         case .userClosed: "Not connected."
-        case .internal: "Something went wrong in Halo."
+        case .internal(let message): explained && !message.isEmpty ? message : "Something went wrong in Halo."
         }
     }
 
-    /// Whether "Edit Connection" is worth offering next to Reconnect.
-    var offersEdit: Bool {
+    /// Whether "Edit Connection" is worth offering next to Reconnect. An
+    /// explained internal error (Proxmox) is usually the guest's setting.
+    func offersEdit(explained: Bool = false) -> Bool {
         switch self {
         case .network(let kind): kind != .lost
         case .authFailed, .unsupported: true
-        case .trustRejected, .hostKeyChanged, .remoteClosed, .userClosed, .internal: false
+        case .internal: explained
+        case .trustRejected, .hostKeyChanged, .remoteClosed, .userClosed: false
         }
     }
 }
diff --git a/app/HaloTests/GraphicsModelTests.swift b/app/HaloTests/GraphicsModelTests.swift
index f0dafa7..6f64f29 100644
--- a/app/HaloTests/GraphicsModelTests.swift
+++ b/app/HaloTests/GraphicsModelTests.swift
@@ -195,6 +195,33 @@ final class GraphicsModelTests: XCTestCase {
         XCTAssertTrue(GraphicalSettings(model: same, protocol: .rdp, phone: true).phone)
     }
 
+    /// A Proxmox console reads `proxmox.*` (VNC's settings) and opens at the view's size.
+    func testProxmoxSettingsComeFromTheInspectorModel() {
+        let fields: [(String, FieldValue)] = [
+            ("proxmox.scaling", .choice(id: "actual_size")),
+            ("proxmox.resize_to_window", .bool(value: false)),
+            ("proxmox.view_only", .bool(value: true)),
+            ("proxmox.clipboard", .bool(value: false)),
+        ]
+        let model = InspectorModel(title: "t", sections: [InspectorSection(
+            id: "s", title: "Proxmox Console",
+            fields: fields.map { key, value in
+                FieldModel(key: key, label: key, kind: .toggle, value: value, origin: .own,
+                           inheritable: true, overridden: true)
+            })], links: [])
+        let s = GraphicalSettings(model: model, protocol: .proxmox)
+        XCTAssertEqual(s.scaling, .actualSize)
+        XCTAssertFalse(s.resizeToWindow)
+        XCTAssertTrue(s.viewOnly)
+        XCTAssertFalse(s.clipboard)
+        XCTAssertTrue(s.sizesConsole)
+        XCTAssertNil(s.rdp, "a console has no RDP display")
+        XCTAssertFalse(s.playsSound)
+        XCTAssertTrue(GraphicalSettings(model: nil, protocol: .proxmox).sizesConsole)
+        XCTAssertFalse(GraphicalSettings(model: nil, protocol: .vnc).sizesConsole)
+        XCTAssertEqual(GraphicalSettings.scalingKey(for: .proxmox), "proxmox.scaling")
+    }
+
     func testDisplayScalingIdsAndTitles() {
         XCTAssertEqual(DisplayScaling.menu.map(\.title),
                        ["Auto", "100%", "125%", "150%", "200%", "300%", "Low resolution"])
diff --git a/app/HaloTests/SessionModelTests.swift b/app/HaloTests/SessionModelTests.swift
index 88a2e77..d120c63 100644
--- a/app/HaloTests/SessionModelTests.swift
+++ b/app/HaloTests/SessionModelTests.swift
@@ -35,10 +35,21 @@ final class SessionModelTests: XCTestCase {
                        "Session ended (exit status 3).")
         XCTAssertEqual(CloseReason.remoteClosed(exitStatus: nil, message: "You signed out of Windows.")
             .message(host: "pc01"), "You signed out of Windows.")
-        XCTAssertTrue(CloseReason.network(kind: .refused).offersEdit)
-        XCTAssertFalse(CloseReason.network(kind: .lost).offersEdit)
-        XCTAssertTrue(CloseReason.authFailed(message: nil).offersEdit)
-        XCTAssertFalse(CloseReason.hostKeyChanged.offersEdit)
+        XCTAssertTrue(CloseReason.network(kind: .refused).offersEdit())
+        XCTAssertFalse(CloseReason.network(kind: .lost).offersEdit())
+        XCTAssertTrue(CloseReason.authFailed(message: nil).offersEdit())
+        XCTAssertFalse(CloseReason.hostKeyChanged.offersEdit())
+    }
+
+    /// Proxmox's internal errors are sentences for the user; elsewhere they stay hidden.
+    func testProxmoxExplainsItsInternalErrors() {
+        let noGuest = CloseReason.internal(message: "No guest 104 on pve2.")
+        XCTAssertEqual(noGuest.message(host: "pve", explained: true), "No guest 104 on pve2.")
+        XCTAssertEqual(noGuest.message(host: "pve"), "Something went wrong in Halo.")
+        XCTAssertEqual(CloseReason.internal(message: "").message(host: "pve", explained: true),
+                       "Something went wrong in Halo.")
+        XCTAssertTrue(noGuest.offersEdit(explained: true), "the guest is in the connection's settings")
+        XCTAssertFalse(noGuest.offersEdit())
     }
 
     func testExtraKeyBytesFollowTheCursorMode() {
@@ -148,6 +159,30 @@ final class SessionModelTests: XCTestCase {
         XCTAssertEqual(other.commonName, "O=Example", "no common name: the whole subject")
     }
 
+    /// A Proxmox server's certificate: "server", port 8006 left out, and Proxmox's own hints.
+    func testProxmoxCertificateWording() {
+        let now = Date(timeIntervalSince1970: 1_793_188_800) // 2026-10-28 12:00 UTC
+        func wording(_ details: CertificateDetails) -> CertificateWording {
+            details.wording(now: now, locale: Locale(identifier: "en_US"), timeZone: TimeZone(identifier: "UTC")!)
+        }
+        var pve = CertificateDetails(host: "pve.home.arpa", port: 8006, sha256: "AB:CD", subject: "CN=pve1.home.arpa",
+                                     issuer: "CN=Proxmox Virtual Environment", notBeforeMs: 1_790_812_800_000,
+                                     notAfterMs: 1_806_537_600_000, trustedBySystem: false, nameMatches: false,
+                                     kind: .new)
+        pve.server = .proxmox
+        let new = wording(pve)
+        XCTAssertEqual(new.title, "Trust This Server?")
+        XCTAssertEqual(new.headline, "Halo hasn't seen this server's certificate before.")
+        XCTAssertEqual(new.server, "pve.home.arpa")
+        XCTAssertEqual(new.name, "It's issued to pve1.home.arpa, not pve.home.arpa. Proxmox VE names its own certificate "
+                       + "after the node, so this is usual for an address it doesn't list.")
+        pve.port = 3389
+        XCTAssertEqual(wording(pve).server, "pve.home.arpa:3389")
+        pve.kind = .changed(oldSha256: "EF:01", oldNotAfterMs: 1_793_188_800_000 - 86_400_000)
+        XCTAssertEqual(wording(pve).warning, "The previous certificate expired on October 27, 2026. "
+                       + "Proxmox VE renews its certificates, so this is expected if nothing else changed.")
+    }
+
     func testCertificateClosesSayCertificate() {
         XCTAssertEqual(CloseReason.trustRejected.message(host: "pc01", certificates: true),
                        "Not connected: the certificate wasn't trusted.")
diff --git a/app/HaloTests/SessionStoreTests.swift b/app/HaloTests/SessionStoreTests.swift
index 97a7bf6..d665f9d 100644
--- a/app/HaloTests/SessionStoreTests.swift
+++ b/app/HaloTests/SessionStoreTests.swift
@@ -222,6 +222,35 @@ final class SessionStoreTests: XCTestCase {
                       "Rust reconnects at the iPhone resolution")
         XCTAssertEqual(SessionStore.graphicalOpen(settings: .standard, space: space) { "de-CH" }, .ignored,
                        "VNC and Screen Sharing")
+        var console = GraphicalSettings.standard
+        console.sizesConsole = true
+        XCTAssertEqual(SessionStore.graphicalOpen(settings: console, space: space) { "de-CH" },
+                       GraphicalOpen(width: 2000, height: 1200, scalePercent: 100, keyboardLayout: "", phone: false),
+                       "a Proxmox console opens at the view's size")
+        let unlaid = DisplaySpace(view: .zero, screen: .zero, pointScale: 1)
+        XCTAssertEqual(SessionStore.graphicalOpen(settings: console, space: unlaid) { "de-CH" }.width, 0)
+    }
+
+    /// Proxmox Console opens in a graphical tab, and its own errors reach the overlay.
+    func testAProxmoxTabIsAGraphicalTab() async throws {
+        let f = try await fixture()
+        f.sessions.layoutWait = .milliseconds(10)
+        let (host, endpoint) = try computer("pve", port: 9, protocol: .proxmox, in: f)
+        XCTAssertTrue(ProtocolTag.all.contains(.proxmox), "offered in Add Connection")
+        XCTAssertTrue(SessionStore.isGraphical(.proxmox))
+        XCTAssertTrue(SessionStore.waitsForLayout(.proxmox))
+        XCTAssertFalse(SessionStore.waitsForLayout(.vnc))
+        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
+        let tab = try XCTUnwrap(f.sessions.selected)
+        XCTAssertEqual(tab.title, "pve · Proxmox Console")
+        XCTAssertNotNil(tab.graphics)
+        XCTAssertTrue(tab.usesCertificates)
+        XCTAssertNil(tab.audio)
+        await waitUntil { if case .closed = tab.phase { true } else { false } }
+        // No guest is chosen, so Rust stops before it connects.
+        XCTAssertEqual(tab.phase, .closed(.internal(message: "Choose a guest in the inspector first.")))
+        XCTAssertEqual(f.sessions.lastGraphicalOpen?.scalePercent, 100)
+        XCTAssertEqual(f.sessions.lastGraphicalOpen?.keyboardLayout, "")
     }
 
     func testAVNCTabAsksAboutEncryptionFirst() async throws {
````

- [ ] **Step 2: Gate.** Run the app gate (Global Constraints). Expected: both builds succeed with no warnings from `app/Halo/`, and `Executed 178 tests` with 0 failures.

- [ ] **Step 3: Commit.** Stage every file in **Files**, then commit with this message, ending with your session's attribution line:

```text
feat(app): open Proxmox consoles in graphical tabs
```


---

### Task 2: The power menu

**Files:**
- Create: `app/Halo/Graphics/GuestPower.swift`
- Modify: `app/Halo/Graphics/SessionToolbar.swift`, `app/Halo/Library/LibraryStore.swift`, `app/Halo/Sessions/SessionStore.swift`, `app/Halo/Sessions/SessionTab.swift`, `app/HaloTests/GraphicsModelTests.swift`, `app/HaloTests/SessionStoreTests.swift`

**Interfaces:**
- **Consumes** (G1): `ProxmoxGuestRecord`, `GuestKindRecord`, `GuestPower`, `PowerActionRecord`, `SessionEvent.guestStatus(state:uptimeSecs:)`, `GraphicalSession.power(action:)`, `HaloCore.proxmoxGuest(host:endpoint:)`.
- **Produces:**
  - `ProxmoxGuestRecord.idText` ("VM 104"), `.displayName`, `.summary` ("web-01 · VM 104 on pve2").
  - `GuestStatus { state, uptimeSecs, at }`, `header(now:)`, `duration(_:)`.
  - `PowerConfirmation { title, message }`; `PowerActionRecord.title`, `.symbol`, `.isDestructive`, `.id`, `confirmation(name:) -> PowerConfirmation?`, `static menu(kind:off:)`.
  - `SessionTab.guest`, `.guestStatus`, `.guestName`, `.isGuestOff`, `power(_:)`.
  - `LibraryStore.proxmoxGuest(host:endpoint:) -> ProxmoxGuestRecord?`.
  - `PowerMenu` (accessibility ids `powerMenu`, `power-<action>`, `powerCancel`, `powerConfirm`).

Spec §7.2, §8 (Power menu). The toolbar of a Proxmox tab gets a power button. Its menu's header shows the guest's state ("Running · up 3 d"); its items follow spec §8's table, each asked first in an alert with Cancel as the default (Return on the Mac) and Reset and Stop destructive. The tab reads its guest from the connection when it opens and each time it connects, so the menu names the guest before the console is up. Rust reports outcomes as notices, statuses and (Task 3) the off state.

- [ ] **Step 1: Apply the change.** Save this diff to `task-2.diff` and run `git apply task-2.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/app/Halo/Graphics/GuestPower.swift b/app/Halo/Graphics/GuestPower.swift
new file mode 100644
index 0000000..ba45397
--- /dev/null
+++ b/app/Halo/Graphics/GuestPower.swift
@@ -0,0 +1,95 @@
+import Foundation
+
+extension ProxmoxGuestRecord {
+    /// "VM 104" or "CT 200".
+    var idText: String { "\(kind == .qemu ? "VM" : "CT") \(vmid)" }
+
+    /// The guest's name, else its ID.
+    var displayName: String { name ?? idText }
+
+    /// The inspector's guest row: "web-01 · VM 104 on pve2".
+    var summary: String {
+        if let name { "\(name) · \(idText) on \(node)" } else { "\(idText) on \(node)" }
+    }
+}
+
+/// A Proxmox guest's power state as Rust last reported it, and when.
+struct GuestStatus: Equatable {
+    var state: GuestPower
+    var uptimeSecs: UInt64
+    var at: Date
+
+    /// The power menu's header: "Running · up 3 d", counting from `at`.
+    func header(now: Date) -> String {
+        switch state {
+        case .running:
+            let elapsed = UInt64(max(0, now.timeIntervalSince(at)))
+            return uptimeSecs == 0 ? "Running" : "Running · up \(Self.duration(uptimeSecs + elapsed))"
+        case .stopped: return "Off"
+        case .paused: return "Paused"
+        case .unknown: return "State unknown"
+        }
+    }
+
+    /// The largest whole unit: "3 d", "5 h", "12 min", "40 s".
+    static func duration(_ secs: UInt64) -> String {
+        if secs >= 86_400 { return "\(secs / 86_400) d" }
+        if secs >= 3_600 { return "\(secs / 3_600) h" }
+        if secs >= 60 { return "\(secs / 60) min" }
+        return "\(secs) s"
+    }
+}
+
+/// What the power menu asks before it acts (spec §8).
+struct PowerConfirmation: Equatable {
+    var title: String
+    var message: String
+}
+
+extension PowerActionRecord {
+    var title: String {
+        switch self {
+        case .start: "Start"
+        case .reboot: "Reboot"
+        case .shutdown: "Shut Down"
+        case .reset: "Reset"
+        case .stop: "Stop"
+        }
+    }
+
+    var symbol: String {
+        switch self {
+        case .start: "play"
+        case .reboot: "arrow.clockwise"
+        case .shutdown: "power"
+        case .reset: "arrow.counterclockwise"
+        case .stop: "stop"
+        }
+    }
+
+    /// Reset and Stop lose unsaved work: their buttons are destructive.
+    var isDestructive: Bool { self == .reset || self == .stop }
+
+    /// For UI tests: "start", "reboot", "shutdown", "reset", "stop".
+    var id: String { String(describing: self) }
+
+    /// What to ask first; Start doesn't ask.
+    func confirmation(name: String) -> PowerConfirmation? {
+        switch self {
+        case .start: nil
+        case .reboot: PowerConfirmation(title: "Reboot \(name)?",
+                                        message: "Halo asks \(name)'s operating system to restart.")
+        case .shutdown: PowerConfirmation(title: "Shut down \(name)?",
+                                          message: "Halo asks \(name)'s operating system to shut down.")
+        case .reset: PowerConfirmation(title: "Reset \(name)?",
+                                       message: "This is like pressing the reset button; unsaved work is lost.")
+        case .stop: PowerConfirmation(title: "Stop \(name)?", message: "This is like pulling the power cord.")
+        }
+    }
+
+    /// The menu's items: Start only when the guest is off; Reset only for a VM.
+    static func menu(kind: GuestKindRecord, off: Bool) -> [PowerActionRecord] {
+        if off { return [.start] }
+        return kind == .qemu ? [.reboot, .shutdown, .reset, .stop] : [.reboot, .shutdown, .stop]
+    }
+}
diff --git a/app/Halo/Graphics/SessionToolbar.swift b/app/Halo/Graphics/SessionToolbar.swift
index 8f9ae24..55bc7ac 100644
--- a/app/Halo/Graphics/SessionToolbar.swift
+++ b/app/Halo/Graphics/SessionToolbar.swift
@@ -3,14 +3,15 @@ import SwiftUI
 import AppKit
 #endif
 
-/// The graphical session's controls: display mode (with Save as Connection
-/// Default), RDP's display scaling, Send Keys, Paste to Remote, the keyboard
+/// The graphical session's controls: Proxmox's power menu, display mode
+/// (with Save as Connection Default), RDP's display scaling, Send Keys, Paste to Remote, the keyboard
 /// and trackpad/touch buttons (iOS), full screen and the view-only lock. A
 /// view-only session gets no input controls.
 struct SessionToolbarItems: View {
     let tab: SessionTab
 
     var body: some View {
+        if tab.endpointProtocol == .proxmox { PowerMenu(tab: tab) }
         DisplayModeMenu(tab: tab)
         if tab.endpointProtocol == .rdp { DisplayScalingMenu(tab: tab) }
         if !tab.viewOnly {
@@ -32,6 +33,55 @@ struct SessionToolbarItems: View {
     }
 }
 
+/// Proxmox: Reboot, Shut Down, Reset (VMs only) and Stop, each asked first
+/// with Cancel as the default; Start when the guest is off. The header shows
+/// the guest's state.
+struct PowerMenu: View {
+    let tab: SessionTab
+    @State private var asking: PowerActionRecord?
+
+    private var usable: Bool {
+        guard tab.guest != nil else { return false }
+        return tab.phase == .connected || tab.isGuestOff
+    }
+
+    var body: some View {
+        let confirmation = asking?.confirmation(name: tab.guestName)
+        Menu {
+            Section(tab.guestStatus?.header(now: .now) ?? tab.guestName) {
+                ForEach(PowerActionRecord.menu(kind: tab.guest?.kind ?? .qemu, off: tab.isGuestOff),
+                        id: \.self) { action in
+                    Button(action.title, systemImage: action.symbol) {
+                        if action.confirmation(name: tab.guestName) == nil { tab.power(action) } else {
+                            asking = action
+                        }
+                    }
+                    .accessibilityIdentifier("power-\(action.id)")
+                }
+            }
+        } label: {
+            Label("Power", systemImage: "power")
+        }
+        .disabled(!usable)
+        .help("Power")
+        .accessibilityIdentifier("powerMenu")
+        .alert(confirmation?.title ?? "", isPresented: Binding(
+            get: { asking != nil }, set: { if !$0 { asking = nil } }
+        ), presenting: asking) { action in
+            Button("Cancel", role: .cancel) { asking = nil }
+                .keyboardShortcut(.defaultAction)
+                .accessibilityIdentifier("powerCancel")
+            Button(action.title, role: action.isDestructive ? .destructive : nil) {
+                asking = nil
+                tab.power(action)
+            }
+            .accessibilityIdentifier("powerConfirm")
+        } message: { _ in
+            Text(confirmation?.message ?? "")
+        }
+    }
+}
+
 /// Shortcuts the local system keeps for itself, sent to the remote: Windows
 /// shortcuts on RDP tabs.
 struct SendKeysMenu: View {
diff --git a/app/Halo/Library/LibraryStore.swift b/app/Halo/Library/LibraryStore.swift
index cc258e0..3263bd0 100644
--- a/app/Halo/Library/LibraryStore.swift
+++ b/app/Halo/Library/LibraryStore.swift
@@ -115,6 +115,11 @@ final class LibraryStore {
         }
     }
 
+    /// The guest a Proxmox connection opens, or nil until one is chosen.
+    func proxmoxGuest(host: String, endpoint: String) -> ProxmoxGuestRecord? {
+        query { try core.proxmoxGuest(host: host, endpoint: endpoint) } ?? nil
+    }
+
     /// Every live folder with its depth, for "Move to...".
     func allFolders() -> [(row: NodeRow, depth: Int)] {
         var out: [(NodeRow, Int)] = []
diff --git a/app/Halo/Sessions/SessionStore.swift b/app/Halo/Sessions/SessionStore.swift
index 9064021..cd25bac 100644
--- a/app/Halo/Sessions/SessionStore.swift
+++ b/app/Halo/Sessions/SessionStore.swift
@@ -109,6 +109,9 @@ final class SessionStore {
     /// One laid out before starts at once, at its last size, even off screen.
     func connect(_ tab: SessionTab, library: LibraryStore) {
         if let row = library.row(tab.hostId) { tab.hostName = row.name }
+        if tab.endpointProtocol == .proxmox {
+            tab.guest = library.proxmoxGuest(host: tab.hostId, endpoint: tab.endpointId)
+        }
         guard Self.waitsForLayout(tab.endpointProtocol), let graphics = tab.graphics, !graphics.hasLayout else {
             return openSession(tab, library: library)
         }
@@ -188,6 +191,9 @@ final class SessionStore {
                          settings: GraphicalSettings(model: model, protocol: endpoint.protocol, phone: isPhone))
             : SessionTab(hostId: hostId, endpointId: endpoint.id, hostName: hostName,
                          protocolTitle: endpoint.protocol.title, appearance: TerminalAppearance(model: model))
+        if endpoint.protocol == .proxmox {
+            tab.guest = library?.proxmoxGuest(host: hostId, endpoint: endpoint.id)
+        }
         tab.onBell = { [weak self, weak tab] in
             guard let self, let tab, tab.id != self.selectedId else { return }
             tab.bell = true
diff --git a/app/Halo/Sessions/SessionTab.swift b/app/Halo/Sessions/SessionTab.swift
index d528042..8f063f9 100644
--- a/app/Halo/Sessions/SessionTab.swift
+++ b/app/Halo/Sessions/SessionTab.swift
@@ -41,6 +41,11 @@ final class SessionTab: Identifiable {
     var touchMode: TouchMode = .trackpad {
         didSet { graphics?.touchMode = touchMode }
     }
+    /// Proxmox tabs: the guest the connection opens, read from its settings
+    /// when the tab opens and each time it connects.
+    var guest: ProxmoxGuestRecord?
+    /// Proxmox tabs: the guest's power state, for the power menu.
+    var guestStatus: GuestStatus?
     /// Mac: keys just started going to the remote; the view says how to get them back.
     var keyboardHint = false
     /// Graphical tabs: the screen has the keyboard (iOS: the software keyboard is up).
@@ -67,6 +72,12 @@ final class SessionTab: Identifiable {
 
     var title: String { "\(hostName) · \(protocolTitle)" }
 
+    /// Proxmox: what the power menu and its questions call the guest.
+    var guestName: String { guest?.displayName ?? hostName }
+
+    /// Proxmox: the guest is switched off, so the power menu offers Start.
+    var isGuestOff: Bool { guestStatus?.state == .stopped }
+
     /// RDP: the session's sound is being read.
     var readsAudio: Bool { audioPump != nil }
 
@@ -226,9 +237,8 @@ final class SessionTab: Identifiable {
         case .startGuestPrompt(let id, _):
             // Plan G2 adds its sheet; until then a stopped guest is not started (Cancel).
             session?.answerTrust(promptId: id, trust: false)
-        case .guestStatus:
-            // Plan G2 shows the power state.
-            break
+        case .guestStatus(let state, let uptimeSecs):
+            guestStatus = GuestStatus(state: state, uptimeSecs: uptimeSecs, at: .now)
         case .desktopResized(let width, let height):
             graphics?.desktopResized(width: width, height: height)
         case .cursor(let width, let height, let hotspotX, let hotspotY, let rgba):
@@ -274,6 +284,12 @@ final class SessionTab: Identifiable {
         ssh?.answerKbdInteractive(promptId: id, answers: answers)
     }
 
+    /// Proxmox: starts, reboots, shuts down, resets or stops the guest. Rust
+    /// reports the outcome as a notice, a status or the off state.
+    func power(_ action: PowerActionRecord) {
+        graphical?.power(action: action)
+    }
+
     /// Skips the wait before the next automatic reconnect attempt.
     func retryNow() {
         session?.reconnect()
diff --git a/app/HaloTests/GraphicsModelTests.swift b/app/HaloTests/GraphicsModelTests.swift
index 6f64f29..5213ed3 100644
--- a/app/HaloTests/GraphicsModelTests.swift
+++ b/app/HaloTests/GraphicsModelTests.swift
@@ -222,6 +222,55 @@ final class GraphicsModelTests: XCTestCase {
         XCTAssertEqual(GraphicalSettings.scalingKey(for: .proxmox), "proxmox.scaling")
     }
 
+    func testAGuestIsNamedByItsNameOrId() {
+        let web = ProxmoxGuestRecord(node: "pve2", vmid: 104, kind: .qemu, name: "web-01")
+        XCTAssertEqual(web.summary, "web-01 · VM 104 on pve2")
+        XCTAssertEqual(web.displayName, "web-01")
+        let unnamed = ProxmoxGuestRecord(node: "pve1", vmid: 200, kind: .lxc, name: nil)
+        XCTAssertEqual(unnamed.summary, "CT 200 on pve1")
+        XCTAssertEqual(unnamed.displayName, "CT 200")
+    }
+
+    /// The power menu's header counts the uptime on from when Rust reported it.
+    func testTheGuestStatusHeader() {
+        let at = Date(timeIntervalSince1970: 1_000_000)
+        let running = GuestStatus(state: .running, uptimeSecs: 3 * 86_400, at: at)
+        XCTAssertEqual(running.header(now: at), "Running · up 3 d")
+        XCTAssertEqual(GuestStatus(state: .running, uptimeSecs: 3_000, at: at).header(now: at + 600),
+                       "Running · up 1 h", "50 min, then 10 more")
+        XCTAssertEqual(GuestStatus(state: .running, uptimeSecs: 0, at: at).header(now: at + 5), "Running",
+                       "just started")
+        XCTAssertEqual(GuestStatus(state: .stopped, uptimeSecs: 0, at: at).header(now: at), "Off")
+        XCTAssertEqual(GuestStatus(state: .paused, uptimeSecs: 9, at: at).header(now: at), "Paused")
+        XCTAssertEqual(GuestStatus(state: .unknown, uptimeSecs: 0, at: at).header(now: at), "State unknown")
+        XCTAssertEqual(GuestStatus.duration(59), "59 s")
+        XCTAssertEqual(GuestStatus.duration(60), "1 min")
+        XCTAssertEqual(GuestStatus.duration(86_399), "23 h")
+    }
+
+    /// Spec §8's table: Reset only for a VM, Start only when off, and what each one asks.
+    func testThePowerMenu() {
+        XCTAssertEqual(PowerActionRecord.menu(kind: .qemu, off: false), [.reboot, .shutdown, .reset, .stop])
+        XCTAssertEqual(PowerActionRecord.menu(kind: .lxc, off: false), [.reboot, .shutdown, .stop])
+        XCTAssertEqual(PowerActionRecord.menu(kind: .qemu, off: true), [.start])
+        XCTAssertEqual(PowerActionRecord.menu(kind: .lxc, off: true), [.start])
+        XCTAssertEqual([PowerActionRecord.start, .reboot, .shutdown, .reset, .stop].map(\.title),
+                       ["Start", "Reboot", "Shut Down", "Reset", "Stop"])
+        XCTAssertEqual(PowerActionRecord.shutdown.id, "shutdown")
+        XCTAssertNil(PowerActionRecord.start.confirmation(name: "web-01"))
+        XCTAssertEqual(PowerActionRecord.reboot.confirmation(name: "web-01"),
+                       PowerConfirmation(title: "Reboot web-01?",
+                                         message: "Halo asks web-01's operating system to restart."))
+        XCTAssertEqual(PowerActionRecord.shutdown.confirmation(name: "web-01")?.title, "Shut down web-01?")
+        XCTAssertEqual(PowerActionRecord.reset.confirmation(name: "web-01"),
+                       PowerConfirmation(title: "Reset web-01?",
+                                         message: "This is like pressing the reset button; unsaved work is lost."))
+        XCTAssertEqual(PowerActionRecord.stop.confirmation(name: "web-01"),
+                       PowerConfirmation(title: "Stop web-01?", message: "This is like pulling the power cord."))
+        XCTAssertEqual([PowerActionRecord.reboot, .shutdown, .reset, .stop].map(\.isDestructive),
+                       [false, false, true, true])
+    }
+
     func testDisplayScalingIdsAndTitles() {
         XCTAssertEqual(DisplayScaling.menu.map(\.title),
                        ["Auto", "100%", "125%", "150%", "200%", "300%", "Low resolution"])
diff --git a/app/HaloTests/SessionStoreTests.swift b/app/HaloTests/SessionStoreTests.swift
index d665f9d..6edb5d1 100644
--- a/app/HaloTests/SessionStoreTests.swift
+++ b/app/HaloTests/SessionStoreTests.swift
@@ -251,6 +251,20 @@ final class SessionStoreTests: XCTestCase {
         XCTAssertEqual(tab.phase, .closed(.internal(message: "Choose a guest in the inspector first.")))
         XCTAssertEqual(f.sessions.lastGraphicalOpen?.scalePercent, 100)
         XCTAssertEqual(f.sessions.lastGraphicalOpen?.keyboardLayout, "")
+        XCTAssertNil(tab.guest)
+        XCTAssertEqual(tab.guestName, "pve", "no guest: the computer's name")
+
+        // A guest chosen since is read when the tab connects again.
+        let web = ProxmoxGuestRecord(node: "pve2", vmid: 104, kind: .qemu, name: "web-01")
+        try f.core.setProxmoxGuest(host: host.id, endpoint: endpoint.id, guest: web)
+        f.sessions.connect(tab, library: f.library)
+        XCTAssertEqual(tab.guest, web)
+        XCTAssertEqual(tab.guestName, "web-01")
+        tab.apply(.guestStatus(state: .running, uptimeSecs: 90))
+        XCTAssertEqual(tab.guestStatus?.uptimeSecs, 90)
+        XCTAssertFalse(tab.isGuestOff)
+        tab.apply(.guestStatus(state: .stopped, uptimeSecs: 0))
+        XCTAssertTrue(tab.isGuestOff)
     }
 
     func testAVNCTabAsksAboutEncryptionFirst() async throws {
````

- [ ] **Step 2: Gate.** Run the app gate (Global Constraints). Expected: both builds succeed with no warnings from `app/Halo/`, and `Executed 181 tests` with 0 failures.

- [ ] **Step 3: Commit.** Stage every file in **Files**, then commit with this message, ending with your session's attribution line:

```text
feat(app): a power menu for Proxmox guests
```


---

### Task 3: The off screen and the start prompt

**Files:**
- Modify: `app/Halo/Sessions/SessionContentView.swift`, `app/Halo/Sessions/SessionPromptSheet.swift`, `app/Halo/Sessions/SessionTab.swift`, `app/Halo/Sessions/TabPhase.swift`, `app/HaloTests/SessionModelTests.swift`

**Interfaces:**
- **Consumes** (G1): `SessionState.guestOff`, `SessionEvent.startGuestPrompt(promptId:name:)`; Task 2's `SessionTab.power(_:)` and `guestName`.
- **Produces:** `TabPhase.guestOff` (`accessibilityValue` "off"); `TabPrompt.startGuest(promptId:name:)`; `SessionTab.starting`; `isGuestOff` also true in `.guestOff`; `StartGuestPromptView` (ids `startGuestStart`, `startGuestCancel`); overlay ids `overlayStart`, `overlayClose`, `overlayProgress`.

Spec §7.1 step 3, §7.3, §8 (Off screen, Start prompt). `SessionState.guestOff` becomes its own phase: live (the session waits for Start or Close), a grey dot, and an overlay with "*name* is off", **Start** and **Close**. Start shows "Starting *name*…" until the console connects or the start fails (Rust then sends a notice and the off state again). A stopped guest on a first connect asks with a sheet, answered with `answerTrust`.

- [ ] **Step 1: Apply the change.** Save this diff to `task-3.diff` and run `git apply task-3.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/app/Halo/Sessions/SessionContentView.swift b/app/Halo/Sessions/SessionContentView.swift
index 82d72f5..3bc219b 100644
--- a/app/Halo/Sessions/SessionContentView.swift
+++ b/app/Halo/Sessions/SessionContentView.swift
@@ -64,7 +64,9 @@ struct SessionStatusOverlay: View {
             switch tab.phase {
             case .connecting, .authenticating:
                 ProgressView()
-                Text(tab.phase == .connecting ? "Connecting to \(tab.hostName)…" : "Signing in…")
+                Text(tab.starting ? "Starting \(tab.guestName)…"
+                     : tab.phase == .connecting ? "Connecting to \(tab.hostName)…" : "Signing in…")
+                    .accessibilityIdentifier("overlayProgress")
                 Button("Cancel") { sessions.close(tab) }
                     .accessibilityIdentifier("overlayCancel")
             case .reconnecting(let attempt, let secs):
@@ -94,6 +96,16 @@ struct SessionStatusOverlay: View {
                         .accessibilityIdentifier("overlayConnect")
                     editButton
                 }
+            case .guestOff:
+                Text("\(tab.guestName) is off")
+                    .accessibilityIdentifier("overlayMessage")
+                HStack {
+                    Button("Start") { tab.power(.start) }
+                        .buttonStyle(.borderedProminent)
+                        .accessibilityIdentifier("overlayStart")
+                    Button("Close") { sessions.close(tab) }
+                        .accessibilityIdentifier("overlayClose")
+                }
             case .unavailable(let message):
                 Text(message).multilineTextAlignment(.center)
                     .accessibilityIdentifier("overlayMessage")
diff --git a/app/Halo/Sessions/SessionPromptSheet.swift b/app/Halo/Sessions/SessionPromptSheet.swift
index 5df09ea..6cbae41 100644
--- a/app/Halo/Sessions/SessionPromptSheet.swift
+++ b/app/Halo/Sessions/SessionPromptSheet.swift
@@ -21,6 +21,8 @@ struct SessionPromptSheet: View {
                     InsecurePromptView(tab: tab, host: host, port: port, kind: kind)
                 case .certificate(_, let details):
                     CertificatePromptView(tab: tab, details: details)
+                case .startGuest(_, let name):
+                    StartGuestPromptView(tab: tab, name: name)
                 }
             }
             .formStyle(.grouped)
@@ -169,6 +171,34 @@ struct CertificatePromptView: View {
     }
 }
 
+/// Proxmox: the guest is stopped. Start starts it and connects once it runs;
+/// Cancel ends the attempt. A reconnect never asks.
+struct StartGuestPromptView: View {
+    let tab: SessionTab
+    let name: String
+
+    var body: some View {
+        Form {
+            Section {
+                Label("\(name) is stopped.", systemImage: "power")
+                    .accessibilityIdentifier("startGuestMessage")
+                Text("Start it and connect to its console?")
+            }
+        }
+        .navigationTitle("Start \(name)?")
+        .toolbar {
+            ToolbarItem(placement: .cancellationAction) {
+                Button("Cancel") { tab.answerTrust(false) }
+                    .accessibilityIdentifier("startGuestCancel")
+            }
+            ToolbarItem(placement: .confirmationAction) {
+                Button("Start") { tab.answerTrust(true) }
+                    .accessibilityIdentifier("startGuestStart")
+            }
+        }
+    }
+}
+
 /// "This connection isn't encrypted" (asked once per server) and "doesn't ask
 /// for a password" (asked once per VNC server). Continue is remembered.
 struct InsecurePromptView: View {
diff --git a/app/Halo/Sessions/SessionTab.swift b/app/Halo/Sessions/SessionTab.swift
index 8f063f9..0c3cc46 100644
--- a/app/Halo/Sessions/SessionTab.swift
+++ b/app/Halo/Sessions/SessionTab.swift
@@ -14,8 +14,14 @@ final class SessionTab: Identifiable {
     var hostName: String
     var protocolTitle: String
     var phase: TabPhase = .notConnected {
-        didSet { graphics?.live = phase == .connected }
+        didSet {
+            graphics?.live = phase == .connected
+            // Starting lasts until the guest's console connects, or the start fails.
+            if phase.isLive == false || phase == .connected || phase == .guestOff { starting = false }
+        }
     }
+    /// Proxmox: Start was pressed on the off screen; the overlay says "Starting…".
+    var starting = false
     /// The question the session is waiting on, shown as a sheet over the tab.
     var prompt: TabPrompt?
     /// A bell rang while the tab was in the background.
@@ -76,7 +82,7 @@ final class SessionTab: Identifiable {
     var guestName: String { guest?.displayName ?? hostName }
 
     /// Proxmox: the guest is switched off, so the power menu offers Start.
-    var isGuestOff: Bool { guestStatus?.state == .stopped }
+    var isGuestOff: Bool { phase == .guestOff || guestStatus?.state == .stopped }
 
     /// RDP: the session's sound is being read.
     var readsAudio: Bool { audioPump != nil }
@@ -234,9 +240,8 @@ final class SessionTab: Identifiable {
                 notAfterMs: notAfterMs, trustedBySystem: trustedBySystem, nameMatches: nameMatches, kind: kind)
             details.server = endpointProtocol == .proxmox ? .proxmox : .windows
             prompt = .certificate(promptId: id, details: details)
-        case .startGuestPrompt(let id, _):
-            // Plan G2 adds its sheet; until then a stopped guest is not started (Cancel).
-            session?.answerTrust(promptId: id, trust: false)
+        case .startGuestPrompt(let id, let name):
+            prompt = .startGuest(promptId: id, name: name)
         case .guestStatus(let state, let uptimeSecs):
             guestStatus = GuestStatus(state: state, uptimeSecs: uptimeSecs, at: .now)
         case .desktopResized(let width, let height):
@@ -259,12 +264,12 @@ final class SessionTab: Identifiable {
         }
     }
 
-    /// Answers a host-key, insecure-connection or certificate prompt.
+    /// Answers a host-key, insecure-connection, certificate or start-guest prompt.
     func answerTrust(_ trust: Bool) {
         let id: UInt64
         switch prompt {
         case .trust(let promptId, _, _, _, _, _)?, .insecure(let promptId, _, _, _)?,
-             .certificate(let promptId, _)?: id = promptId
+             .certificate(let promptId, _)?, .startGuest(let promptId, _)?: id = promptId
         default: return
         }
         prompt = nil
@@ -287,6 +292,7 @@ final class SessionTab: Identifiable {
     /// Proxmox: starts, reboots, shuts down, resets or stops the guest. Rust
     /// reports the outcome as a notice, a status or the off state.
     func power(_ action: PowerActionRecord) {
+        if action == .start && phase == .guestOff { starting = true }
         graphical?.power(action: action)
     }
 
diff --git a/app/Halo/Sessions/TabPhase.swift b/app/Halo/Sessions/TabPhase.swift
index 312506d..7ff2412 100644
--- a/app/Halo/Sessions/TabPhase.swift
+++ b/app/Halo/Sessions/TabPhase.swift
@@ -11,6 +11,8 @@ enum TabPhase: Equatable {
     case closed(CloseReason)
     /// The connection can't be opened (in the Trash, no address, locked...): offers only Close.
     case unavailable(String)
+    /// Proxmox: the guest is off. The session waits for Start or Close and doesn't retry.
+    case guestOff
 
     init(_ state: SessionState) {
         switch state {
@@ -18,8 +20,7 @@ enum TabPhase: Equatable {
         case .authenticating: self = .authenticating
         case .connected: self = .connected
         case .reconnecting(let attempt, let secs): self = .reconnecting(attempt: attempt, nextRetrySecs: secs)
-        // Plan G2 adds the off screen with its Start button; until then the tab only offers Close.
-        case .guestOff: self = .unavailable("This guest is off. Halo can't start it yet.")
+        case .guestOff: self = .guestOff
         }
     }
 
@@ -32,14 +33,14 @@ enum TabPhase: Equatable {
         case .connected: .green
         case .connecting, .authenticating, .reconnecting: .amber
         case .closed, .unavailable: .red
-        case .notConnected: .grey
+        case .notConnected, .guestOff: .grey
         }
     }
 
     /// A session object exists and may still produce events.
     var isLive: Bool {
         switch self {
-        case .connecting, .authenticating, .connected, .reconnecting: true
+        case .connecting, .authenticating, .connected, .reconnecting, .guestOff: true
         case .notConnected, .closed, .unavailable: false
         }
     }
@@ -54,6 +55,7 @@ enum TabPhase: Equatable {
         case .reconnecting: "reconnecting"
         case .closed: "closed"
         case .unavailable: "unavailable"
+        case .guestOff: "off"
         }
     }
 }
@@ -66,13 +68,15 @@ enum TabPrompt: Equatable, Identifiable {
     case kbd(promptId: UInt64, name: String, instructions: String, prompts: [KbdQuestion])
     /// VNC and Screen Sharing: go ahead unencrypted, or without a password?
     case insecure(promptId: UInt64, host: String, port: UInt16, kind: InsecureKind)
-    /// RDP: trust this certificate (new, or changed since it was pinned)?
+    /// RDP and Proxmox: trust this certificate (new, or changed since it was pinned)?
     case certificate(promptId: UInt64, details: CertificateDetails)
+    /// Proxmox: the guest is stopped; start it and connect?
+    case startGuest(promptId: UInt64, name: String)
 
     var id: UInt64 {
         switch self {
         case .trust(let id, _, _, _, _, _), .credential(let id, _, _, _, _, _), .kbd(let id, _, _, _),
-             .insecure(let id, _, _, _), .certificate(let id, _): id
+             .insecure(let id, _, _, _), .certificate(let id, _), .startGuest(let id, _): id
         }
     }
 }
diff --git a/app/HaloTests/SessionModelTests.swift b/app/HaloTests/SessionModelTests.swift
index d120c63..8e2c666 100644
--- a/app/HaloTests/SessionModelTests.swift
+++ b/app/HaloTests/SessionModelTests.swift
@@ -214,4 +214,51 @@ final class SessionModelTests: XCTestCase {
         tab.answerTrust(false)
         XCTAssertNil(tab.prompt)
     }
+
+    /// The off state waits for Start or Close; it's live but not connected.
+    func testTheGuestOffPhase() {
+        XCTAssertEqual(TabPhase(.guestOff), .guestOff)
+        XCTAssertTrue(TabPhase.guestOff.isLive, "the session waits for Start")
+        XCTAssertEqual(TabPhase.guestOff.dot, .grey)
+        XCTAssertEqual(TabPhase.guestOff.accessibilityValue, "off")
+    }
+
+    /// The start prompt is answered as trust; Start from the off screen says "Starting…"
+    /// until the console connects or the start fails.
+    @MainActor
+    func testStartingAGuest() {
+        let tab = SessionTab(hostId: "h", endpointId: "e", hostName: "pve", graphical: .proxmox, settings: .standard)
+        tab.guest = ProxmoxGuestRecord(node: "pve1", vmid: 101, kind: .qemu, name: "db-01")
+        tab.apply(.startGuestPrompt(promptId: 9, name: "db-01"))
+        XCTAssertEqual(tab.prompt, .startGuest(promptId: 9, name: "db-01"))
+        XCTAssertEqual(tab.prompt?.id, 9)
+        tab.answerTrust(true)
+        XCTAssertNil(tab.prompt)
+
+        tab.apply(.state(state: .guestOff))
+        XCTAssertEqual(tab.phase, .guestOff)
+        XCTAssertTrue(tab.isGuestOff, "the power menu offers Start")
+        XCTAssertFalse(tab.starting)
+        tab.power(.start)
+        XCTAssertTrue(tab.starting)
+        tab.apply(.state(state: .connecting))
+        XCTAssertTrue(tab.starting, "still starting while the console connects")
+        tab.apply(.state(state: .connected))
+        XCTAssertFalse(tab.starting)
+        XCTAssertFalse(tab.isGuestOff)
+
+        // A failed start: a notice, then the off screen again.
+        tab.apply(.state(state: .guestOff))
+        tab.power(.start)
+        tab.apply(.state(state: .connecting))
+        tab.apply(.notice(message: "db-01 didn't start in time."))
+        tab.apply(.state(state: .guestOff))
+        XCTAssertFalse(tab.starting)
+        XCTAssertEqual(tab.notice, "db-01 didn't start in time.")
+
+        // Start in the power menu of a running tab isn't "starting" from the off screen.
+        tab.apply(.state(state: .connected))
+        tab.power(.start)
+        XCTAssertFalse(tab.starting)
+    }
 }
````

- [ ] **Step 2: Gate.** Run the app gate (Global Constraints). Expected: both builds succeed with no warnings from `app/Halo/`, and `Executed 183 tests` with 0 failures.

- [ ] **Step 3: Commit.** Stage every file in **Files**, then commit with this message, ending with your session's attribution line:

```text
feat(app): the guest-off screen and the start prompt
```


---

### Task 4: The token prompt and the setup help

**Files:**
- Create: `app/Halo/Sessions/ProxmoxHelp.swift`
- Modify: `app/Halo/Credentials/CredentialEditor.swift`, `app/Halo/Sessions/SessionPromptSheet.swift`, `app/HaloTests/CredentialFormTests.swift`

**Interfaces:**
- **Consumes** (G1): `CredentialPromptKind.apiToken(idHint:)`.
- **Produces:** `ProxmoxHelp.title`, `.steps`, `.footnote`; `ProxmoxHelpView`; `ProxmoxHelpButton` (id `proxmoxHelp`); `CredentialEditor.holdsToken(usedBy: [NodeRow]) -> Bool`.

Spec §7.1 step 2, §8 (credential labels, setup help). The credential prompt answers `CredentialPromptKind.apiToken` with Token ID and Secret, prefilled with the saved token ID, and says "The API token was rejected." after a refusal. A credential used by a computer with a Proxmox connection shows Token ID and Secret labels in its editor. The setup help is a sheet opened from both, and (Task 5) from the picker.

- [ ] **Step 1: Apply the change.** Save this diff to `task-4.diff` and run `git apply task-4.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/app/Halo/Credentials/CredentialEditor.swift b/app/Halo/Credentials/CredentialEditor.swift
index 004f7d2..e74b156 100644
--- a/app/Halo/Credentials/CredentialEditor.swift
+++ b/app/Halo/Credentials/CredentialEditor.swift
@@ -22,6 +22,17 @@ struct CredentialEditor: View {
 
     private var isEditing: Bool { existing != nil }
 
+    /// A computer with a Proxmox connection uses it: it holds an API token.
+    private var isToken: Bool {
+        guard let existing else { return false }
+        return Self.holdsToken(usedBy: library.credentialUsers(existing.id))
+    }
+
+    /// Whether any of these nodes opens a Proxmox console with the credential.
+    static func holdsToken(usedBy rows: [NodeRow]) -> Bool {
+        rows.contains { row in row.endpoints.contains { $0.protocol == .proxmox } }
+    }
+
     private var form: CredentialSecretForm {
         CredentialSecretForm(kind: kind, password: password, privateKey: importedKey ?? privateKey,
                              keyPassphrase: keyPassphrase, existingKind: existing?.kind)
@@ -32,7 +43,7 @@ struct CredentialEditor: View {
             Form {
                 Section {
                     TextField("Name", text: $name).accessibilityIdentifier("credName")
-                    TextField("User name", text: $username)
+                    TextField(isToken ? "Token ID (user@realm!name)" : "User name", text: $username)
                         .autocorrectionDisabled()
                         .accessibilityIdentifier("credUser")
                     TextField("Domain (optional)", text: $domain)
@@ -47,8 +58,10 @@ struct CredentialEditor: View {
                     .accessibilityIdentifier("credKind")
                     let keep = form.keepsStoredSecret
                     if kind == .password {
-                        SecureField(keep ? "New password (leave blank to keep)" : "Password", text: $password)
+                        let noun = isToken ? "secret" : "password"
+                        SecureField(keep ? "New \(noun) (leave blank to keep)" : noun.capitalized, text: $password)
                             .accessibilityIdentifier("credPassword")
+                        if isToken { ProxmoxHelpButton() }
                     } else {
                         if importedKey != nil {
                             HStack {
diff --git a/app/Halo/Sessions/ProxmoxHelp.swift b/app/Halo/Sessions/ProxmoxHelp.swift
new file mode 100644
index 0000000..174377a
--- /dev/null
+++ b/app/Halo/Sessions/ProxmoxHelp.swift
@@ -0,0 +1,61 @@
+import SwiftUI
+
+/// How to make an API token Halo can use (spec §8's setup help).
+enum ProxmoxHelp {
+    static let title = "Proxmox API Tokens"
+
+    static let steps = [
+        "In Proxmox VE's web interface, open Datacenter → Permissions → API Tokens and click Add.",
+        "Choose a user and a token ID (for example \u{201C}halo\u{201D}). Copy the secret Proxmox shows: "
+            + "it's shown only once.",
+        "Give the token VM.Console, VM.Audit and VM.PowerMgmt on /vms (or on each guest): in "
+            + "Datacenter → Permissions, Add → API Token Permission. With Privilege Separation off, the token "
+            + "has its user's permissions instead.",
+        "In Halo, make a credential whose user name is the full token ID (user@realm!name, such as "
+            + "root@pam!halo) and whose password is the secret, and choose it for the connection or its folder.",
+    ]
+
+    static let footnote = "Without VM.PowerMgmt the console works, but the power menu's actions are refused."
+}
+
+struct ProxmoxHelpView: View {
+    @Environment(\.dismiss) private var dismiss
+
+    var body: some View {
+        NavigationStack {
+            Form {
+                Section {
+                    ForEach(Array(ProxmoxHelp.steps.enumerated()), id: \.offset) { index, step in
+                        Label {
+                            Text(step)
+                        } icon: {
+                            Text("\(index + 1).").monospacedDigit()
+                        }
+                    }
+                } footer: {
+                    Text(ProxmoxHelp.footnote)
+                }
+            }
+            .formStyle(.grouped)
+            .navigationTitle(ProxmoxHelp.title)
+            .toolbar {
+                ToolbarItem(placement: .confirmationAction) {
+                    Button("Done") { dismiss() }
+                        .accessibilityIdentifier("proxmoxHelpDone")
+                }
+            }
+        }
+        .frame(minWidth: 420, minHeight: 360)
+    }
+}
+
+/// "How to Make a Token…": opens the setup help in a sheet.
+struct ProxmoxHelpButton: View {
+    @State private var showing = false
+
+    var body: some View {
+        Button("How to Make a Token…", systemImage: "questionmark.circle") { showing = true }
+            .accessibilityIdentifier("proxmoxHelp")
+            .sheet(isPresented: $showing) { ProxmoxHelpView() }
+    }
+}
diff --git a/app/Halo/Sessions/SessionPromptSheet.swift b/app/Halo/Sessions/SessionPromptSheet.swift
index 6cbae41..bfbdd99 100644
--- a/app/Halo/Sessions/SessionPromptSheet.swift
+++ b/app/Halo/Sessions/SessionPromptSheet.swift
@@ -248,7 +248,14 @@ struct CredentialPromptView: View {
     }
 
     private var needsUsername: Bool {
-        if case .usernamePassword = kind { return true }
+        switch kind {
+        case .usernamePassword, .apiToken: true
+        case .keyPassphrase, .passwordOnly: false
+        }
+    }
+
+    private var isToken: Bool {
+        if case .apiToken = kind { return true }
         return false
     }
 
@@ -260,7 +267,8 @@ struct CredentialPromptView: View {
     var body: some View {
         Form {
             if reason == .rejected {
-                Label(isPassphrase ? "That passphrase didn't unlock the key." : "The saved sign-in was rejected.",
+                Label(isPassphrase ? "That passphrase didn't unlock the key."
+                      : isToken ? "The API token was rejected." : "The saved sign-in was rejected.",
                       systemImage: "exclamationmark.circle")
                     .foregroundStyle(.red)
                     .accessibilityIdentifier("promptRejected")
@@ -295,17 +303,31 @@ struct CredentialPromptView: View {
                             .foregroundStyle(.secondary)
                     }
                 case .apiToken:
-                    // Plan G2 adds the token sheet; until then Cancel is the only way out.
-                    Text("Signing in to Proxmox isn't available yet.")
+                    TextField("Token ID", text: $username, prompt: Text(verbatim: "user@realm!name"))
+                        .autocorrectionDisabled()
+                        #if os(iOS)
+                        .textInputAutocapitalization(.never)
+                        #endif
+                        .accessibilityIdentifier("promptUser")
+                    SecureField("Secret", text: $secret)
+                        .accessibilityIdentifier("promptSecret")
                 }
                 if canSave {
                     Toggle(saveLabel, isOn: $save).accessibilityIdentifier("promptSave")
                 }
             }
+            if isToken {
+                Section {
+                    ProxmoxHelpButton()
+                }
+            }
         }
         .navigationTitle(isPassphrase ? "Key Passphrase" : "Sign In to \(tab.hostName)")
         .onAppear {
-            if case .usernamePassword(let hint) = kind { username = hint ?? "" }
+            switch kind {
+            case .usernamePassword(let hint), .apiToken(let hint): username = hint ?? ""
+            case .keyPassphrase, .passwordOnly: break
+            }
         }
         .onSubmit(connect)
         .toolbar {
diff --git a/app/HaloTests/CredentialFormTests.swift b/app/HaloTests/CredentialFormTests.swift
index 3690c43..cbd0612 100644
--- a/app/HaloTests/CredentialFormTests.swift
+++ b/app/HaloTests/CredentialFormTests.swift
@@ -2,6 +2,28 @@ import XCTest
 @testable import Halo
 
 final class CredentialFormTests: XCTestCase {
+    /// A credential a Proxmox connection uses holds an API token, and its editor says so.
+    func testACredentialUsedByProxmoxHoldsAToken() {
+        func row(_ tags: [ProtocolTag]) -> NodeRow {
+            NodeRow(id: "n", parentId: nil, kind: .host, name: "pve", icon: nil, color: nil, address: "pve",
+                    protocols: tags,
+                    endpoints: tags.map { EndpointRow(id: "\($0)", protocol: $0, label: nil, isDefault: false) },
+                    hasChildren: false, favorite: false, deleted: false)
+        }
+        XCTAssertTrue(CredentialEditor.holdsToken(usedBy: [row([.ssh]), row([.ssh, .proxmox])]))
+        XCTAssertFalse(CredentialEditor.holdsToken(usedBy: [row([.ssh, .rdp])]))
+        XCTAssertFalse(CredentialEditor.holdsToken(usedBy: []))
+    }
+
+    /// The setup help names the three privileges a token needs (spec §8).
+    func testTheTokenHelpNamesThePrivileges() {
+        let help = ProxmoxHelp.steps.joined(separator: " ")
+        for privilege in ["VM.Console", "VM.Audit", "VM.PowerMgmt", "Datacenter → Permissions → API Tokens",
+                          "user@realm!name"] {
+            XCTAssertTrue(help.contains(privilege), privilege)
+        }
+    }
+
     func testCreatingNeedsASecret() {
         XCTAssertEqual(CredentialSecretForm(kind: .password).validate(), .invalid("Enter a password."))
         XCTAssertEqual(CredentialSecretForm(kind: .sshKey).validate(), .invalid("Paste or import a private key."))
````

- [ ] **Step 2: Gate.** Run the app gate (Global Constraints). Expected: both builds succeed with no warnings from `app/Halo/`, and `Executed 185 tests` with 0 failures.

- [ ] **Step 3: Commit.** Stage every file in **Files**, then commit with this message, ending with your session's attribution line:

```text
feat(app): the API token prompt and setup help
```


---

### Task 5: The guest picker

**Files:**
- Create: `app/Halo/Inspector/GuestPicker.swift`, `app/Halo/Inspector/ProxmoxGuestSection.swift`
- Modify: `app/Halo/Inspector/InspectorView.swift`, `app/Halo/Library/LibraryStore.swift`, `app/Halo/Sessions/SessionPromptSheet.swift`, `app/HaloTests/GraphicsModelTests.swift`, `app/HaloTests/LibraryStoreTests.swift`

**Interfaces:**
- **Consumes** (G1): `HaloCore.listProxmoxGuests(endpointId:) async throws -> [GuestSummaryRecord]`, `ProxmoxListError`, `ServerCertificate`, `trustProxmoxCertificate(endpointId:sha256:)`, `setProxmoxGuest(host:endpoint:guest:)`; Task 1's `CertificateDetails.server`; Task 4's `ProxmoxHelpButton`.
- **Produces:**
  - `LibraryStore.setProxmoxGuest(host:endpoint:guest:) -> Bool`, `proxmoxGuests(endpoint:) async throws`, `trustProxmoxCertificate(endpoint:sha256:) -> Bool`.
  - `GuestSummaryRecord.record`, `.idText`, `matches(_:)`, `static listed(_:matching:)`.
  - `ProxmoxListError.explanation(host:)`, `.offersHelp`, `.certificate -> CertificateDetails?`.
  - `GuestPickerModel` (`phase: .loading | .loaded([GuestSummaryRecord]) | .failed(ProxmoxListError)`, `search`, `shown`, `load(_:)`, `trust(_:library:)`); `GuestPickerSheet`; `GuestRow`.
  - `ProxmoxGuestSection`; `ProxmoxGuestRecord.typed(node:vmid:kind:keeping:)`; `CertificateSections`.
  - Accessibility ids `guestSummary`, `chooseGuest`, `guestNode`, `guestVmid`, `guestKind`, `saveGuest`, `clearGuest`, `guest-<vmid>`, `guestPickerTrust`, `guestPickerError`, `guestPickerRetry`, `guestPickerCancel`.

Spec §8 (Inspector), §7.4. A Proxmox connection's settings get a Guest section after the address, port and credential: the chosen guest ("web-01 · VM 104 on pve2" or "None chosen"), **Choose…**, and Advanced's typed node, VM ID and type with Save Guest and Clear. The picker lists the server's guests with a running dot, searchable by name, ID and node. `list_proxmox_guests` never prompts (spec §13), so the picker answers its errors itself: it shows an unknown or changed certificate with a Trust button (`trust_proxmox_certificate`), explains token and network trouble, and offers the setup help where it helps. The certificate prompt's sections move into `CertificateSections` so the picker shows the same details.

- [ ] **Step 1: Apply the change.** Save this diff to `task-5.diff` and run `git apply task-5.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/app/Halo/Inspector/GuestPicker.swift b/app/Halo/Inspector/GuestPicker.swift
new file mode 100644
index 0000000..5c7f5ae
--- /dev/null
+++ b/app/Halo/Inspector/GuestPicker.swift
@@ -0,0 +1,218 @@
+import SwiftUI
+import Observation
+
+extension GuestSummaryRecord {
+    /// The guest a Proxmox connection saves when this one is picked.
+    var record: ProxmoxGuestRecord { ProxmoxGuestRecord(node: node, vmid: vmid, kind: kind, name: name) }
+
+    /// "VM 104" or "CT 200".
+    var idText: String { record.idText }
+
+    /// The search field matches the name, the ID or the node.
+    func matches(_ text: String) -> Bool {
+        let text = text.trimmingCharacters(in: .whitespaces)
+        guard !text.isEmpty else { return true }
+        return [name ?? "", String(vmid), node, idText].contains { $0.localizedCaseInsensitiveContains(text) }
+    }
+
+    /// The picker lists guests by ID, as Proxmox's tree does.
+    static func listed(_ guests: [GuestSummaryRecord], matching text: String) -> [GuestSummaryRecord] {
+        guests.filter { $0.matches(text) }.sorted { ($0.vmid, $0.node) < ($1.vmid, $1.node) }
+    }
+}
+
+extension ProxmoxListError {
+    /// What the picker says when it can't list the guests. The certificate
+    /// cases are shown as a certificate instead.
+    func explanation(host: String) -> String {
+        switch self {
+        case .NoGuestToken:
+            "Choose a credential with an API token for this connection, its computer or its folder first."
+        case .Untrusted, .CertificateChanged:
+            "Halo doesn't trust this server's certificate yet."
+        case .TokenRejected:
+            "The API token was rejected. Check the token ID and secret in its credential."
+        case .Forbidden(let message):
+            "The token can't list guests (it needs VM.Audit). Proxmox said \u{201C}\(message)\u{201D}"
+        case .Network(let kind):
+            CloseReason.network(kind: kind).message(host: host)
+        case .Other(let message):
+            message
+        }
+    }
+
+    /// The setup help is worth offering for token trouble.
+    var offersHelp: Bool {
+        switch self {
+        case .NoGuestToken, .TokenRejected, .Forbidden: true
+        case .Untrusted, .CertificateChanged, .Network, .Other: false
+        }
+    }
+
+    /// The certificate to ask about, for Untrusted and CertificateChanged.
+    var certificate: CertificateDetails? {
+        let cert: ServerCertificate
+        let kind: CertificateKind
+        switch self {
+        case .Untrusted(let c):
+            (cert, kind) = (c, .new)
+        case .CertificateChanged(let c, let oldSha256, let oldNotAfterMs):
+            (cert, kind) = (c, .changed(oldSha256: oldSha256, oldNotAfterMs: oldNotAfterMs))
+        default:
+            return nil
+        }
+        var details = CertificateDetails(host: cert.host, port: cert.port, sha256: cert.sha256, subject: cert.subject,
+                                         issuer: cert.issuer, notBeforeMs: cert.notBeforeMs,
+                                         notAfterMs: cert.notAfterMs, trustedBySystem: cert.trustedBySystem,
+                                         nameMatches: cert.nameMatches, kind: kind)
+        details.server = .proxmox
+        return details
+    }
+}
+
+/// The guest picker's state: listing, the guests, or why there are none.
+@MainActor
+@Observable
+final class GuestPickerModel {
+    enum Phase: Equatable {
+        case loading
+        case loaded([GuestSummaryRecord])
+        case failed(ProxmoxListError)
+    }
+
+    let endpointId: String
+    private(set) var phase: Phase = .loading
+    var search = ""
+
+    init(endpointId: String) {
+        self.endpointId = endpointId
+    }
+
+    /// The guests the search shows, by ID.
+    var shown: [GuestSummaryRecord] {
+        if case .loaded(let guests) = phase { GuestSummaryRecord.listed(guests, matching: search) } else { [] }
+    }
+
+    /// Asks the server for its guests. Never prompts: a missing token or an
+    /// unknown certificate comes back as `failed`.
+    func load(_ library: LibraryStore) async {
+        phase = .loading
+        do {
+            phase = .loaded(try await library.proxmoxGuests(endpoint: endpointId))
+        } catch let error as ProxmoxListError {
+            phase = .failed(error)
+        } catch {
+            phase = .failed(.Other(message: presentableMessage(error)))
+        }
+    }
+
+    /// Pins the certificate the server just showed, then lists again.
+    func trust(_ details: CertificateDetails, library: LibraryStore) async {
+        guard library.trustProxmoxCertificate(endpoint: endpointId, sha256: details.sha256) else { return }
+        await load(library)
+    }
+}
+
+/// The searchable list of a server's guests; picking one saves it.
+struct GuestPickerSheet: View {
+    @Environment(LibraryStore.self) private var library
+    @Environment(\.dismiss) private var dismiss
+    let host: String
+    let endpoint: String
+    let hostName: String
+    @State private var model: GuestPickerModel
+
+    init(host: String, endpoint: String, hostName: String) {
+        self.host = host
+        self.endpoint = endpoint
+        self.hostName = hostName
+        _model = State(initialValue: GuestPickerModel(endpointId: endpoint))
+    }
+
+    var body: some View {
+        NavigationStack {
+            content
+                .navigationTitle("Choose a Guest")
+                .toolbar {
+                    ToolbarItem(placement: .cancellationAction) {
+                        Button("Cancel") { dismiss() }
+                            .accessibilityIdentifier("guestPickerCancel")
+                    }
+                }
+        }
+        .frame(minWidth: 460, minHeight: 420)
+        .task { await model.load(library) }
+    }
+
+    @ViewBuilder private var content: some View {
+        switch model.phase {
+        case .loading:
+            ProgressView("Asking \(hostName) for its guests…")
+                .frame(maxWidth: .infinity, maxHeight: .infinity)
+        case .loaded:
+            List(model.shown, id: \.vmid) { guest in
+                Button { choose(guest) } label: { GuestRow(guest: guest) }
+                    .buttonStyle(.plain)
+                    .accessibilityIdentifier("guest-\(guest.vmid)")
+            }
+            .searchable(text: $model.search, prompt: "Name, ID or node")
+            .overlay {
+                if model.shown.isEmpty {
+                    ContentUnavailableView(model.search.isEmpty ? "No guests" : "No matches",
+                                           systemImage: "server.rack")
+                }
+            }
+        case .failed(let error):
+            if let details = error.certificate {
+                Form {
+                    CertificateSections(details: details, wording: details.wording(now: .now))
+                    Section {
+                        Button(details.isChanged ? "Trust the New Certificate" : "Trust and Continue",
+                               role: details.isChanged ? .destructive : nil) {
+                            Task { await model.trust(details, library: library) }
+                        }
+                        .accessibilityIdentifier("guestPickerTrust")
+                    }
+                }
+                .formStyle(.grouped)
+            } else {
+                Form {
+                    Section {
+                        Label(error.explanation(host: hostName), systemImage: "exclamationmark.triangle")
+                            .accessibilityIdentifier("guestPickerError")
+                        Button("Try Again") { Task { await model.load(library) } }
+                            .accessibilityIdentifier("guestPickerRetry")
+                        if error.offersHelp { ProxmoxHelpButton() }
+                    }
+                }
+                .formStyle(.grouped)
+            }
+        }
+    }
+
+    private func choose(_ guest: GuestSummaryRecord) {
+        if library.setProxmoxGuest(host: host, endpoint: endpoint, guest: guest.record) { dismiss() }
+    }
+}
+
+/// One guest: a running dot, its name, and "VM 104 · pve1".
+struct GuestRow: View {
+    let guest: GuestSummaryRecord
+
+    var body: some View {
+        HStack(spacing: 10) {
+            Circle()
+                .fill(guest.state == .running ? Color.green : Color.secondary.opacity(0.4))
+                .frame(width: 8, height: 8)
+                .accessibilityLabel(guest.state == .running ? "Running" : "Not running")
+            VStack(alignment: .leading, spacing: 2) {
+                Text(guest.name ?? guest.idText)
+                Text("\(guest.idText) · \(guest.node)")
+                    .font(.caption)
+                    .foregroundStyle(.secondary)
+            }
+            Spacer(minLength: 0)
+        }
+        .contentShape(Rectangle())
+    }
+}
diff --git a/app/Halo/Inspector/InspectorView.swift b/app/Halo/Inspector/InspectorView.swift
index afdd6de..2ebe3b7 100644
--- a/app/Halo/Inspector/InspectorView.swift
+++ b/app/Halo/Inspector/InspectorView.swift
@@ -23,14 +23,20 @@ struct InspectorPane: View {
 struct InspectorView: View {
     @Environment(LibraryStore.self) private var library
     let target: Target
+    /// Proxmox: the guest picker is open.
+    @State private var choosingGuest = false
 
     var body: some View {
         if let model = library.inspector(target) {
             Form {
-                ForEach(model.sections, id: \.id) { section in
+                ForEach(Array(model.sections.enumerated()), id: \.element.id) { index, section in
                     Section(section.title) {
                         ForEach(section.fields, id: \.key) { FieldRow(target: target, field: $0) }
                     }
+                    // After the address, port and credential: the guest (spec §8).
+                    if index == 0, let ids = proxmoxEndpoint {
+                        ProxmoxGuestSection(host: ids.host, endpoint: ids.endpoint, choosing: $choosingGuest)
+                    }
                 }
                 if case .node(let id) = target, let row = library.row(id), !row.isFolder {
                     EndpointsSection(row: row)
@@ -46,11 +52,24 @@ struct InspectorView: View {
             }
             .formStyle(.grouped)
             .navigationTitle(model.title)
+            .sheet(isPresented: $choosingGuest) {
+                if let ids = proxmoxEndpoint {
+                    GuestPickerSheet(host: ids.host, endpoint: ids.endpoint,
+                                     hostName: library.row(ids.host)?.name ?? "the server")
+                }
+            }
         } else {
             ContentUnavailableView("This item no longer exists", systemImage: "questionmark.folder")
         }
     }
 
+    /// The host and endpoint ids when this is a Proxmox connection.
+    private var proxmoxEndpoint: (host: String, endpoint: String)? {
+        guard case .endpoint(let host, let endpoint) = target,
+              library.row(host)?.endpoints.first(where: { $0.id == endpoint })?.protocol == .proxmox else { return nil }
+        return (host, endpoint)
+    }
+
     private var linksTitle: String {
         if case .node = target { return "Settings" }
         return "More"
diff --git a/app/Halo/Inspector/ProxmoxGuestSection.swift b/app/Halo/Inspector/ProxmoxGuestSection.swift
new file mode 100644
index 0000000..9b62487
--- /dev/null
+++ b/app/Halo/Inspector/ProxmoxGuestSection.swift
@@ -0,0 +1,90 @@
+import SwiftUI
+
+/// A Proxmox connection's guest: which one it opens, Choose… for the
+/// server's list, and typed fields under Advanced (spec §8). The inspector
+/// presents the picker: a sheet from inside a Form's section doesn't open on iPhone.
+struct ProxmoxGuestSection: View {
+    @Environment(LibraryStore.self) private var library
+    let host: String
+    let endpoint: String
+    @Binding var choosing: Bool
+    @State private var node = ""
+    @State private var vmid = ""
+    @State private var kind = GuestKindRecord.qemu
+
+    private var guest: ProxmoxGuestRecord? { library.proxmoxGuest(host: host, endpoint: endpoint) }
+
+    /// The typed guest, when the fields name one.
+    private var typed: ProxmoxGuestRecord? {
+        ProxmoxGuestRecord.typed(node: node, vmid: vmid, kind: kind, keeping: guest)
+    }
+
+    var body: some View {
+        Section {
+            LabeledContent("Guest") {
+                Text(guest?.summary ?? "None chosen")
+                    .accessibilityIdentifier("guestSummary")
+            }
+            Button("Choose…") { choosing = true }
+                .accessibilityIdentifier("chooseGuest")
+            DisclosureGroup("Advanced") {
+                TextField("Node", text: $node, prompt: Text(verbatim: "pve1"))
+                    .autocorrectionDisabled()
+                    #if os(iOS)
+                    .textInputAutocapitalization(.never)
+                    #endif
+                    .accessibilityIdentifier("guestNode")
+                TextField("VM ID", text: $vmid, prompt: Text(verbatim: "100"))
+                    #if os(iOS)
+                    .keyboardType(.numberPad)
+                    #endif
+                    .accessibilityIdentifier("guestVmid")
+                Picker("Type", selection: $kind) {
+                    Text("Virtual machine").tag(GuestKindRecord.qemu)
+                    Text("Container").tag(GuestKindRecord.lxc)
+                }
+                .accessibilityIdentifier("guestKind")
+                HStack {
+                    Button("Save Guest") {
+                        if let typed { library.setProxmoxGuest(host: host, endpoint: endpoint, guest: typed) }
+                    }
+                    .disabled(typed == nil || typed == guest)
+                    .accessibilityIdentifier("saveGuest")
+                    Spacer()
+                    if guest != nil {
+                        Button("Clear", role: .destructive) {
+                            library.setProxmoxGuest(host: host, endpoint: endpoint, guest: nil)
+                        }
+                        .accessibilityIdentifier("clearGuest")
+                    }
+                }
+            }
+        } header: {
+            Text("Guest")
+        } footer: {
+            Text("The VM or container this connection opens. Its name comes from the server's list.")
+        }
+        .onAppear(perform: fill)
+        .onChange(of: guest) { _, _ in fill() }
+    }
+
+    /// The typed fields show the saved guest.
+    private func fill() {
+        node = guest?.node ?? ""
+        vmid = guest.map { String($0.vmid) } ?? ""
+        kind = guest?.kind ?? .qemu
+    }
+}
+
+extension ProxmoxGuestRecord {
+    /// A guest from Advanced's fields, or nil while they don't name one. The
+    /// saved guest's name is kept when its node, ID and type are unchanged.
+    static func typed(node: String, vmid: String, kind: GuestKindRecord,
+                      keeping saved: ProxmoxGuestRecord?) -> ProxmoxGuestRecord? {
+        let node = node.trimmingCharacters(in: .whitespaces)
+        guard !node.isEmpty, let id = UInt32(vmid.trimmingCharacters(in: .whitespaces)), id > 0 else { return nil }
+        var guest = ProxmoxGuestRecord(node: node, vmid: id, kind: kind, name: nil)
+        if let saved, saved.node == node, saved.vmid == id, saved.kind == kind { guest.name = saved.name }
+        return guest
+    }
+}
diff --git a/app/Halo/Library/LibraryStore.swift b/app/Halo/Library/LibraryStore.swift
index 3263bd0..fd8d278 100644
--- a/app/Halo/Library/LibraryStore.swift
+++ b/app/Halo/Library/LibraryStore.swift
@@ -224,6 +224,23 @@ final class LibraryStore {
         perform { try core.setDefaultEndpoint(host: host, endpoint: endpoint) }
     }
 
+    /// Chooses (or with nil clears) the guest a Proxmox connection opens.
+    @discardableResult
+    func setProxmoxGuest(host: String, endpoint: String, guest: ProxmoxGuestRecord?) -> Bool {
+        perform { try core.setProxmoxGuest(host: host, endpoint: endpoint, guest: guest) } != nil
+    }
+
+    /// The guests of a Proxmox connection's server, for the picker. Throws
+    /// `ProxmoxListError` for what the picker answers itself.
+    func proxmoxGuests(endpoint: String) async throws -> [GuestSummaryRecord] {
+        try await core.listProxmoxGuests(endpointId: endpoint)
+    }
+
+    /// Pins the certificate the picker was just shown, if it's still the one the server presented.
+    func trustProxmoxCertificate(endpoint: String, sha256: String) -> Bool {
+        perform { try core.trustProxmoxCertificate(endpointId: endpoint, sha256: sha256) } != nil
+    }
+
     func setField(_ target: Target, key: String, input: FieldInput) {
         perform { try core.setField(target: target, key: key, value: input) }
     }
diff --git a/app/Halo/Sessions/SessionPromptSheet.swift b/app/Halo/Sessions/SessionPromptSheet.swift
index bfbdd99..d03ef52 100644
--- a/app/Halo/Sessions/SessionPromptSheet.swift
+++ b/app/Halo/Sessions/SessionPromptSheet.swift
@@ -107,44 +107,7 @@ struct CertificatePromptView: View {
     var body: some View {
         let wording = details.wording(now: .now)
         Form {
-            Section {
-                if details.isChanged {
-                    Label(wording.headline, systemImage: "exclamationmark.triangle.fill")
-                        .foregroundStyle(.red)
-                        .font(.headline)
-                } else {
-                    Text(wording.headline)
-                }
-                if let warning = wording.warning {
-                    Text(warning).accessibilityIdentifier("certificateWarning")
-                }
-            }
-            Section("Certificate") {
-                LabeledContent("Server", value: wording.server)
-                LabeledContent("Issued to", value: details.subject)
-                LabeledContent("Issued by", value: details.issuer)
-                LabeledContent("Valid", value: wording.validity)
-                LabeledContent("Fingerprint") {
-                    Text(details.sha256).font(.caption.monospaced()).textSelection(.enabled)
-                        .accessibilityIdentifier("certificateFingerprint")
-                }
-                Label(wording.authority, systemImage: details.trustedBySystem ? "checkmark.seal" : "seal")
-                    .accessibilityIdentifier("certificateAuthority")
-                if let name = wording.name {
-                    Text(name).font(.footnote).foregroundStyle(.secondary)
-                }
-            }
-            if let previous = wording.previous {
-                Section("Previous certificate") {
-                    LabeledContent("Fingerprint") {
-                        Text(previous).font(.caption.monospaced()).textSelection(.enabled)
-                            .accessibilityIdentifier("certificatePrevious")
-                    }
-                    if let expiry = wording.previousExpiry {
-                        LabeledContent("Valid until", value: expiry)
-                    }
-                }
-            }
+            CertificateSections(details: details, wording: wording)
         }
         .navigationTitle(wording.title)
         .background {
@@ -171,6 +134,54 @@ struct CertificatePromptView: View {
     }
 }
 
+/// A certificate's headline, warning, details and previous fingerprint: the
+/// certificate prompt's sections, and the guest picker's when it asks.
+struct CertificateSections: View {
+    let details: CertificateDetails
+    let wording: CertificateWording
+
+    var body: some View {
+        Section {
+            if details.isChanged {
+                Label(wording.headline, systemImage: "exclamationmark.triangle.fill")
+                    .foregroundStyle(.red)
+                    .font(.headline)
+            } else {
+                Text(wording.headline)
+            }
+            if let warning = wording.warning {
+                Text(warning).accessibilityIdentifier("certificateWarning")
+            }
+        }
+        Section("Certificate") {
+            LabeledContent("Server", value: wording.server)
+            LabeledContent("Issued to", value: details.subject)
+            LabeledContent("Issued by", value: details.issuer)
+            LabeledContent("Valid", value: wording.validity)
+            LabeledContent("Fingerprint") {
+                Text(details.sha256).font(.caption.monospaced()).textSelection(.enabled)
+                    .accessibilityIdentifier("certificateFingerprint")
+            }
+            Label(wording.authority, systemImage: details.trustedBySystem ? "checkmark.seal" : "seal")
+                .accessibilityIdentifier("certificateAuthority")
+            if let name = wording.name {
+                Text(name).font(.footnote).foregroundStyle(.secondary)
+            }
+        }
+        if let previous = wording.previous {
+            Section("Previous certificate") {
+                LabeledContent("Fingerprint") {
+                    Text(previous).font(.caption.monospaced()).textSelection(.enabled)
+                        .accessibilityIdentifier("certificatePrevious")
+                }
+                if let expiry = wording.previousExpiry {
+                    LabeledContent("Valid until", value: expiry)
+                }
+            }
+        }
+    }
+}
+
 /// Proxmox: the guest is stopped. Start starts it and connects once it runs;
 /// Cancel ends the attempt. A reconnect never asks.
 struct StartGuestPromptView: View {
diff --git a/app/HaloTests/GraphicsModelTests.swift b/app/HaloTests/GraphicsModelTests.swift
index 5213ed3..f243d64 100644
--- a/app/HaloTests/GraphicsModelTests.swift
+++ b/app/HaloTests/GraphicsModelTests.swift
@@ -271,6 +271,57 @@ final class GraphicsModelTests: XCTestCase {
                        [false, false, true, true])
     }
 
+    /// The picker searches names, IDs and nodes, and lists by ID.
+    func testThePickerSearchesAndSorts() {
+        let guests = [
+            GuestSummaryRecord(node: "pve1", vmid: 200, kind: .lxc, name: "dns", state: .running),
+            GuestSummaryRecord(node: "pve1", vmid: 101, kind: .qemu, name: "db-01", state: .stopped),
+            GuestSummaryRecord(node: "pve2", vmid: 100, kind: .qemu, name: "web-01", state: .running),
+        ]
+        XCTAssertEqual(GuestSummaryRecord.listed(guests, matching: "").map(\.vmid), [100, 101, 200])
+        XCTAssertEqual(GuestSummaryRecord.listed(guests, matching: " DB ").map(\.vmid), [101])
+        XCTAssertEqual(GuestSummaryRecord.listed(guests, matching: "pve2").map(\.vmid), [100])
+        XCTAssertEqual(GuestSummaryRecord.listed(guests, matching: "CT 200").map(\.vmid), [200])
+        XCTAssertEqual(GuestSummaryRecord.listed(guests, matching: "10").map(\.vmid), [100, 101])
+        XCTAssertEqual(guests[0].record, ProxmoxGuestRecord(node: "pve1", vmid: 200, kind: .lxc, name: "dns"))
+    }
+
+    /// What the picker says for each error, and the certificate it asks about.
+    func testThePickerExplainsWhyItHasNoGuests() {
+        XCTAssertEqual(ProxmoxListError.TokenRejected.explanation(host: "pve"),
+                       "The API token was rejected. Check the token ID and secret in its credential.")
+        XCTAssertEqual(ProxmoxListError.Forbidden(message: "Permission check failed").explanation(host: "pve"),
+                       "The token can't list guests (it needs VM.Audit). Proxmox said \u{201C}Permission check failed\u{201D}")
+        XCTAssertEqual(ProxmoxListError.Network(kind: .refused).explanation(host: "pve"), "pve refused the connection.")
+        XCTAssertEqual(ProxmoxListError.Other(message: "Proxmox couldn't find that.").explanation(host: "pve"),
+                       "Proxmox couldn't find that.")
+        XCTAssertTrue(ProxmoxListError.NoGuestToken.offersHelp)
+        XCTAssertFalse(ProxmoxListError.Network(kind: .dns).offersHelp)
+        XCTAssertNil(ProxmoxListError.TokenRejected.certificate)
+
+        let cert = ServerCertificate(host: "pve.home.arpa", port: 8006, sha256: "AB:CD", subject: "CN=pve1",
+                                     issuer: "CN=Proxmox", notBeforeMs: 0, notAfterMs: 1_000,
+                                     trustedBySystem: false, nameMatches: false)
+        let new = try! XCTUnwrap(ProxmoxListError.Untrusted(certificate: cert).certificate)
+        XCTAssertEqual(new.kind, .new)
+        XCTAssertEqual(new.server, .proxmox)
+        XCTAssertEqual(new.sha256, "AB:CD")
+        let changed = try! XCTUnwrap(ProxmoxListError.CertificateChanged(certificate: cert, oldSha256: "EF",
+                                                                         oldNotAfterMs: 5).certificate)
+        XCTAssertEqual(changed.kind, .changed(oldSha256: "EF", oldNotAfterMs: 5))
+    }
+
+    /// Advanced's typed fields name a guest only when complete, and keep a matching name.
+    func testATypedGuest() {
+        let saved = ProxmoxGuestRecord(node: "pve1", vmid: 100, kind: .qemu, name: "web-01")
+        XCTAssertEqual(ProxmoxGuestRecord.typed(node: " pve1 ", vmid: "100", kind: .qemu, keeping: saved), saved)
+        XCTAssertEqual(ProxmoxGuestRecord.typed(node: "pve1", vmid: "101", kind: .qemu, keeping: saved),
+                       ProxmoxGuestRecord(node: "pve1", vmid: 101, kind: .qemu, name: nil))
+        XCTAssertNil(ProxmoxGuestRecord.typed(node: "", vmid: "100", kind: .qemu, keeping: nil))
+        XCTAssertNil(ProxmoxGuestRecord.typed(node: "pve1", vmid: "0", kind: .qemu, keeping: nil))
+        XCTAssertNil(ProxmoxGuestRecord.typed(node: "pve1", vmid: "web", kind: .lxc, keeping: nil))
+    }
+
     func testDisplayScalingIdsAndTitles() {
         XCTAssertEqual(DisplayScaling.menu.map(\.title),
                        ["Auto", "100%", "125%", "150%", "200%", "300%", "Low resolution"])
diff --git a/app/HaloTests/LibraryStoreTests.swift b/app/HaloTests/LibraryStoreTests.swift
index d5e5f78..7cbcaeb 100644
--- a/app/HaloTests/LibraryStoreTests.swift
+++ b/app/HaloTests/LibraryStoreTests.swift
@@ -9,6 +9,30 @@ final class LibraryStoreTests: XCTestCase {
         return (store, library)
     }
 
+    /// A Proxmox connection's guest is chosen and cleared through the library;
+    /// without a token the picker is told so before anything is sent.
+    func testAProxmoxGuestIsChosenAndListingNeedsAToken() async throws {
+        let (_, library) = try await unlockedLibrary()
+        let id = try XCTUnwrap(library.newComputer(name: "pve", address: "127.0.0.1", protocols: [.proxmox],
+                                                  parent: nil))
+        let endpoint = try XCTUnwrap(library.row(id)?.endpoints.first?.id)
+        XCTAssertNil(library.proxmoxGuest(host: id, endpoint: endpoint))
+        let web = ProxmoxGuestRecord(node: "pve2", vmid: 104, kind: .qemu, name: "web-01")
+        XCTAssertTrue(library.setProxmoxGuest(host: id, endpoint: endpoint, guest: web))
+        XCTAssertEqual(library.proxmoxGuest(host: id, endpoint: endpoint), web)
+        XCTAssertFalse(library.setProxmoxGuest(host: id, endpoint: endpoint,
+                                               guest: ProxmoxGuestRecord(node: " ", vmid: 1, kind: .qemu, name: nil)))
+        XCTAssertEqual(library.message, "Choose a guest.")
+        XCTAssertTrue(library.setProxmoxGuest(host: id, endpoint: endpoint, guest: nil))
+        XCTAssertNil(library.proxmoxGuest(host: id, endpoint: endpoint))
+
+        let picker = GuestPickerModel(endpointId: endpoint)
+        await picker.load(library)
+        XCTAssertEqual(picker.phase, .failed(.NoGuestToken))
+        XCTAssertFalse(library.trustProxmoxCertificate(endpoint: endpoint, sha256: "AB"),
+                       "nothing was seen to trust")
+    }
+
     func testLibraryExistsOnlyWhileUnlocked() async throws {
         let (store, _) = try await unlockedLibrary()
         store.lock()
````

- [ ] **Step 2: Gate.** Run the app gate (Global Constraints). Expected: both builds succeed with no warnings from `app/Halo/`, and `Executed 189 tests` with 0 failures.

- [ ] **Step 3: Commit.** Stage every file in **Files**, then commit with this message, ending with your session's attribution line:

```text
feat(app): choose a Proxmox guest in the inspector
```


---

### Task 6: End to end against `test-pved`

**Files:**
- Modify: `app/HaloTests/SessionStoreTests.swift`, `app/HaloTests/TestSupport.swift`

**Interfaces:**
- **Consumes:** everything from Tasks 1–5.
- **Produces:** `TestServer.pvedIsRunning`, `TestServer.pvedLog()` in `HaloTests`.

Spec §10. Two tests against `test-pved`, skipped when it isn't running. The first goes through the picker (certificate, trust, the three guests), connects to VM 100 without prompts, checks the console draws the test pattern, then stops and starts the guest from the tab and finds both requests in the server's log. The second has no saved token: the session asks for the certificate (worded for a server), the token and Start for the stopped VM 101; Cancel leaves the tab not connected; the second try starts and connects, and the test stops the guest again so the server ends as it began.

- [ ] **Step 1: Apply the change.** Save this diff to `task-6.diff` and run `git apply task-6.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/app/HaloTests/SessionStoreTests.swift b/app/HaloTests/SessionStoreTests.swift
index 6edb5d1..3482185 100644
--- a/app/HaloTests/SessionStoreTests.swift
+++ b/app/HaloTests/SessionStoreTests.swift
@@ -673,6 +673,123 @@ final class SessionStoreTests: XCTestCase {
         XCTAssertFalse(tab.readsAudio)
     }
 
+    /// A Proxmox connection with test-pved's token, saved on the connection.
+    private func proxmoxComputer(in f: Fixture, token: Bool = true) throws -> (NodeRow, EndpointRow) {
+        let (host, endpoint) = try computer("pved", port: 8007, protocol: .proxmox, in: f)
+        if token {
+            XCTAssertTrue(f.library.createCredential(CredentialInput(
+                name: "pved", username: "halo@pve!test", domain: nil,
+                secret: .password(password: "halo-test-secret"))))
+            let id = try XCTUnwrap(f.library.credentials.first { $0.name == "pved" }?.id)
+            f.library.setCredential(.endpoint(host: host.id, endpoint: endpoint.id), choice: .saved(id: id))
+        }
+        return (host, endpoint)
+    }
+
+    /// End to end against `test-pved` (locally run
+    /// `cargo run -p halo-proxmox-testserver --bin test-pved`; CI starts it from Plan G1):
+    /// the picker asks about the certificate, lists the guests and saves one;
+    /// its console draws the test pattern; Stop leaves the off screen and
+    /// Start brings the console back. Skipped when it isn't running.
+    func testProxmoxPickerConsoleAndPower() async throws {
+        try XCTSkipUnless(TestServer.pvedIsRunning, "test-pved isn't listening on 127.0.0.1:8007")
+        let f = try await fixture()
+        let (host, endpoint) = try proxmoxComputer(in: f)
+
+        let picker = GuestPickerModel(endpointId: endpoint.id)
+        await picker.load(f.library)
+        guard case .failed(let error) = picker.phase, let certificate = error.certificate else {
+            return XCTFail("expected a certificate to trust, got \(picker.phase)")
+        }
+        XCTAssertEqual(certificate.kind, .new)
+        XCTAssertEqual(certificate.server, .proxmox)
+        await picker.trust(certificate, library: f.library)
+        XCTAssertEqual(picker.shown.map(\.vmid), [100, 101, 200])
+        XCTAssertEqual(picker.shown.map(\.name), ["web-01", "db-01", "dns"])
+        XCTAssertEqual(picker.shown.map(\.kind), [.qemu, .qemu, .lxc])
+        let web = try XCTUnwrap(picker.shown.first)
+        XCTAssertTrue(f.library.setProxmoxGuest(host: host.id, endpoint: endpoint.id, guest: web.record))
+
+        let before = TestServer.pvedLog()
+        f.sessions.layoutWait = .milliseconds(10)
+        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
+        let tab = try XCTUnwrap(f.sessions.selected)
+        let graphics = try XCTUnwrap(tab.graphics)
+        try XCTSkipUnless(graphics.canDraw, "no Metal device")
+        // The picker pinned the certificate and the token is saved: no prompts.
+        await waitUntil { tab.phase == .connected }
+        XCTAssertEqual(tab.phase, .connected)
+        XCTAssertNil(tab.prompt)
+        XCTAssertEqual(tab.guestName, "web-01")
+        await waitUntil { tab.guestStatus?.state == .running }
+        XCTAssertEqual(tab.guestStatus?.state, .running)
+        let drawn = await drawsThePattern(graphics)
+        XCTAssertTrue(drawn, "the console draws the test pattern")
+
+        tab.power(.stop)
+        await waitUntil(30) { tab.phase == .guestOff }
+        XCTAssertEqual(tab.phase, .guestOff)
+        XCTAssertTrue(tab.isGuestOff)
+        tab.power(.start)
+        XCTAssertTrue(tab.starting)
+        await waitUntil(30) { tab.phase == .connected }
+        XCTAssertEqual(tab.phase, .connected)
+        XCTAssertFalse(tab.starting)
+
+        let log = TestServer.pvedLog()
+        func added(_ prefix: String) -> Int {
+            TestServer.lines(in: log, startingWith: prefix) - TestServer.lines(in: before, startingWith: prefix)
+        }
+        XCTAssertEqual(added("POST /nodes/pve1/qemu/100/status/stop 200 halo@pve!test"), 1)
+        XCTAssertEqual(added("POST /nodes/pve1/qemu/100/status/start 200 halo@pve!test"), 1)
+        f.sessions.close(tab)
+    }
+
+    /// A stopped guest asks before it's started; the token is asked for when
+    /// none is saved, and the session's certificate prompt says "server".
+    func testProxmoxAsksForTheCertificateTokenAndStart() async throws {
+        try XCTSkipUnless(TestServer.pvedIsRunning, "test-pved isn't listening on 127.0.0.1:8007")
+        let f = try await fixture()
+        let (host, endpoint) = try proxmoxComputer(in: f, token: false)
+        let db = ProxmoxGuestRecord(node: "pve1", vmid: 101, kind: .qemu, name: "db-01")
+        XCTAssertTrue(f.library.setProxmoxGuest(host: host.id, endpoint: endpoint.id, guest: db))
+        f.sessions.layoutWait = .milliseconds(10)
+        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
+        let tab = try XCTUnwrap(f.sessions.selected)
+
+        await waitUntil { if case .certificate? = tab.prompt { true } else { false } }
+        guard case .certificate(_, let details)? = tab.prompt else {
+            return XCTFail("expected a certificate prompt, got \(String(describing: tab.prompt))")
+        }
+        XCTAssertEqual(details.server, .proxmox)
+        XCTAssertEqual(details.wording(now: .now).title, "Trust This Server?")
+        tab.answerTrust(true)
+        await waitUntil { if case .credential? = tab.prompt { true } else { false } }
+        guard case .credential(_, let kind, _, _, _, _)? = tab.prompt else { return XCTFail("no token prompt") }
+        XCTAssertEqual(kind, .apiToken(idHint: nil))
+        tab.answerCredential(CredentialAnswer(username: "halo@pve!test", secret: "halo-test-secret", save: false))
+        await waitUntil { if case .startGuest? = tab.prompt { true } else { false } }
+        XCTAssertEqual(tab.prompt, .startGuest(promptId: tab.prompt?.id ?? 0, name: "db-01"))
+        tab.answerTrust(false)
+        await waitUntil { tab.phase == .notConnected }
+        XCTAssertEqual(tab.phase, .notConnected, "Cancel leaves a tab that can connect again")
+
+        // Again: the certificate is pinned now, the token isn't saved, and Start starts db-01.
+        f.sessions.connect(tab, library: f.library)
+        await waitUntil { if case .credential? = tab.prompt { true } else { false } }
+        tab.answerCredential(CredentialAnswer(username: "halo@pve!test", secret: "halo-test-secret", save: false))
+        await waitUntil { if case .startGuest? = tab.prompt { true } else { false } }
+        tab.answerTrust(true)
+        await waitUntil(30) { tab.phase == .connected }
+        XCTAssertEqual(tab.phase, .connected)
+
+        // Leave db-01 stopped for the next run.
+        tab.power(.stop)
+        await waitUntil(30) { tab.phase == .guestOff }
+        XCTAssertEqual(tab.phase, .guestOff)
+        f.sessions.close(tab)
+    }
+
     /// Ticks the tab's controller until the renderer draws the test pattern at
     /// the current desktop size, 1:1.
     private func drawsThePattern(_ graphics: GraphicalController) async -> Bool {
diff --git a/app/HaloTests/TestSupport.swift b/app/HaloTests/TestSupport.swift
index 537571b..1658309 100644
--- a/app/HaloTests/TestSupport.swift
+++ b/app/HaloTests/TestSupport.swift
@@ -20,11 +20,13 @@ enum TestVault {
 
 /// `test-sshd` (from `crates/ssh-testserver`) on 127.0.0.1:2222, which CI starts before the tests,
 /// `test-vncd` (from `crates/vnc-testserver`) on 127.0.0.1:5959, and `test-rdpd` (from
-/// `crates/rdp-testserver`) on 127.0.0.1:3390 with its log on 3391.
+/// `crates/rdp-testserver`) on 127.0.0.1:3390 with its log on 3391, and `test-pved` (from
+/// `crates/proxmox-testserver`) on 127.0.0.1:8007 with its log on 8008.
 enum TestServer {
     static var isRunning: Bool { portOpen(2222) }
     static var vncIsRunning: Bool { portOpen(5959) }
     static var rdpIsRunning: Bool { portOpen(3390) }
+    static var pvedIsRunning: Bool { portOpen(8007) }
 
     static func portOpen(_ port: UInt16) -> Bool {
         let fd = connected(port)
@@ -35,8 +37,16 @@ enum TestServer {
     /// What `test-rdpd` has received so far: one line per key, pointer event,
     /// clipboard text or size request (`size <w> <h> <scale>`). The log covers
     /// the server's whole life, so tests compare counts from before and after.
-    static func rdpLog() -> String {
-        let fd = connected(3391)
+    static func rdpLog() -> String { log(port: 3391) }
+
+    /// The API requests `test-pved` has answered so far, one line each:
+    /// `<method> <path under /api2/json> <status> <token id>`, then
+    /// `websockets <n>`. It covers the server's whole life too.
+    static func pvedLog() -> String { log(port: 8008) }
+
+    /// Everything a log port sends before it closes.
+    private static func log(port: UInt16) -> String {
+        let fd = connected(port)
         guard fd >= 0 else { return "" }
         defer { close(fd) }
         // A server that keeps the connection open can't hang the test.
````

- [ ] **Step 2: Start `test-pved`** if it isn't running (Global Constraints).

```bash
cargo build --locked -p halo-proxmox-testserver --bin test-pved
nc -z 127.0.0.1 8007 || (target/debug/test-pved --port 8007 > /tmp/test-pved.log 2>&1 &)
```

- [ ] **Step 3: Gate.** Run the app gate (Global Constraints). Expected: both builds succeed with no warnings from `app/Halo/`, and `Executed 191 tests` with 0 failures (the two `test-pved` tests pass rather than skip).

- [ ] **Step 4: Commit.** Stage every file in **Files**, then commit with this message, ending with your session's attribution line:

```text
test(app): Proxmox end to end against test-pved
```


---

### Task 7: The UI test, the manual checklist, the spec, and a last full check

**Files:**
- Create: `app/HaloUITests/ProxmoxFlowTests.swift`, `docs/superpowers/2026-11-03-proxmox-manual-checklist.md`
- Modify: `app/HaloUITests/UITestSupport.swift`, `docs/superpowers/specs/2026-11-03-halo-proxmox-console-design.md`

**Interfaces:**
- **Consumes:** everything above.
- **Produces:** `TestServer.pvedIsRunning`, `pvedLog()` and `addProxmoxComputer(_:in:)` in `HaloUITests`; `ProxmoxFlowTests`; `docs/superpowers/2026-11-03-proxmox-manual-checklist.md`; spec §14.

Spec §10, §11 G2. One iPhone UI test against `test-pved`, in its own class (CI fills parallel simulator clones a class at a time) and using only container 200: Advanced's typed guest, the session's certificate and token prompts with the token saved, the power menu without Reset, Stop's question cancelled and then confirmed, the off screen, Start, and the picker naming the guest. Then the manual checklist for a real Proxmox VE, and spec §14 with this plan's changes. CI already builds and starts `test-pved` (G1), so the workflow doesn't change.

- [ ] **Step 1: Apply the change.** Save this diff to `task-7.diff` and run `git apply task-7.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/app/HaloUITests/ProxmoxFlowTests.swift b/app/HaloUITests/ProxmoxFlowTests.swift
new file mode 100644
index 0000000..9b00153
--- /dev/null
+++ b/app/HaloUITests/ProxmoxFlowTests.swift
@@ -0,0 +1,116 @@
+import XCTest
+
+/// Proxmox Console on iPhone, against `test-pved` on 127.0.0.1:8007 (token
+/// `halo@pve!test`, secret `halo-test-secret`), whose log port shows the API
+/// requests it answered. These use only container 200 (`dns`): the unit
+/// tests use VMs 100 and 101, and the guests' power state is the server's.
+/// CI starts the server; these skip when it isn't running.
+final class ProxmoxFlowTests: XCTestCase {
+    #if os(iOS)
+    /// How many of `test-pved`'s log lines start with `prefix`.
+    private func count(_ prefix: String) -> Int {
+        TestServer.pvedLog().filter { $0.hasPrefix(prefix) }.count
+    }
+
+    @MainActor
+    func testATypedGuestConnectsPowersOffStartsAndThePickerChoosesIt() throws {
+        try XCTSkipUnless(TestServer.pvedIsRunning, "test-pved isn't listening on 127.0.0.1:8007")
+        let app = XCUIApplication.freshUnlocked()
+        addProxmoxComputer("pve", in: app)
+
+        // Advanced: container 200 on pve1, typed.
+        // The row reads "Guest, <summary>" to VoiceOver.
+        let summary = app.staticTexts["guestSummary"]
+        XCTAssertTrue(summary.waitForExistence(timeout: 5))
+        XCTAssertTrue(summary.label.hasSuffix("None chosen"), summary.label)
+        let advanced = app.buttons["Advanced"]
+        advanced.scrollIntoView(in: app)
+        advanced.tap()
+        let node = app.textFields["guestNode"]
+        XCTAssertTrue(node.waitForExistence(timeout: 5), app.debugDescription)
+        node.scrollIntoView(in: app)
+        node.tap(); node.typeText("pve1")
+        let vmid = app.textFields["guestVmid"]
+        vmid.tap(); vmid.typeText("200")
+        let kind = app.buttons["guestKind"]
+        kind.scrollIntoView(in: app)
+        kind.tap()
+        app.buttons["Container"].tap()
+        let save = app.buttons["saveGuest"]
+        save.scrollIntoView(in: app)
+        save.tap()
+        expectation(for: NSPredicate(format: "label ENDSWITH 'CT 200 on pve1'"), evaluatedWith: summary)
+        waitForExpectations(timeout: 5)
+        app.navigationBars.buttons.element(boundBy: 0).tap()
+        app.navigationBars.buttons.element(boundBy: 0).tap()
+
+        // Connect: trust the server, then the token, saved to the computer.
+        let row = app.buttons["node-pve"]
+        XCTAssertTrue(row.waitForExistence(timeout: 5))
+        row.tap()
+        let trust = app.buttons["certificateConnect"]
+        XCTAssertTrue(trust.waitForExistence(timeout: 10), app.debugDescription)
+        XCTAssertTrue(app.navigationBars["Trust This Server?"].exists)
+        trust.tap()
+        let user = app.textFields["promptUser"]
+        XCTAssertTrue(user.waitForExistence(timeout: 10))
+        user.tap(); user.typeText("halo@pve!test")
+        let secret = app.secureTextFields["promptSecret"]
+        secret.tap(); secret.typeText("halo-test-secret")
+        XCTAssertTrue(app.buttons["proxmoxHelp"].exists)
+        let saveToken = app.switches["promptSave"]
+        saveToken.switches.firstMatch.tap()
+        XCTAssertEqual(saveToken.value as? String, "1", "Save should be on")
+        app.buttons["promptConnect"].tap()
+        waitUntilConnected("pve", in: app)
+        XCTAssertTrue(app.descendants(matching: .any)["graphicalSession"].exists)
+
+        // The power menu: no Reset for a container; Cancel leaves it running.
+        let stops = count("POST /nodes/pve1/lxc/200/status/stop")
+        let starts = count("POST /nodes/pve1/lxc/200/status/start")
+        app.buttons["powerMenu"].tap()
+        XCTAssertTrue(app.buttons["power-stop"].waitForExistence(timeout: 5))
+        XCTAssertTrue(app.buttons["power-reboot"].exists)
+        XCTAssertTrue(app.buttons["power-shutdown"].exists)
+        XCTAssertFalse(app.buttons["power-reset"].exists)
+        app.buttons["power-stop"].tap()
+        let alert = app.alerts["Stop CT 200?"]
+        XCTAssertTrue(alert.waitForExistence(timeout: 5), app.debugDescription)
+        // An alert lists each of its buttons twice; tap the first.
+        alert.buttons["Cancel"].firstMatch.tap()
+        XCTAssertEqual(count("POST /nodes/pve1/lxc/200/status/stop"), stops)
+
+        // Stop: the off screen, then Start brings the console back.
+        app.buttons["powerMenu"].tap()
+        app.buttons["power-stop"].tap()
+        XCTAssertTrue(alert.waitForExistence(timeout: 5))
+        alert.buttons["Stop"].firstMatch.tap()
+        let message = app.staticTexts["overlayMessage"]
+        XCTAssertTrue(message.waitForExistence(timeout: 30))
+        XCTAssertEqual(message.label, "CT 200 is off")
+        XCTAssertEqual(app.descendants(matching: .any)["tab-pve"].value as? String, "off")
+        XCTAssertEqual(count("POST /nodes/pve1/lxc/200/status/stop"), stops + 1)
+        app.buttons["overlayStart"].tap()
+        waitUntilConnected("pve", in: app)
+        XCTAssertEqual(count("POST /nodes/pve1/lxc/200/status/start"), starts + 1)
+
+        // The picker: the certificate and token are saved, so it lists the guests; picking names it.
+        app.buttons["backToTree"].tap()
+        XCTAssertTrue(row.waitForExistence(timeout: 5))
+        row.swipeLeft()
+        app.buttons["edit-pve"].tap()
+        let link = app.buttons["link-Proxmox Console (default)"]
+        link.scrollIntoView(in: app)
+        link.tap()
+        let choose = app.buttons["chooseGuest"]
+        XCTAssertTrue(choose.waitForExistence(timeout: 5))
+        choose.tap()
+        let dns = app.buttons["guest-200"]
+        XCTAssertTrue(dns.waitForExistence(timeout: 10), app.debugDescription)
+        XCTAssertTrue(app.buttons["guest-100"].exists)
+        dns.tap()
+        expectation(for: NSPredicate(format: "label ENDSWITH 'dns · CT 200 on pve1'"), evaluatedWith: summary)
+        waitForExpectations(timeout: 5)
+    }
+    #endif
+}
diff --git a/app/HaloUITests/UITestSupport.swift b/app/HaloUITests/UITestSupport.swift
index df1ac76..29c9e1c 100644
--- a/app/HaloUITests/UITestSupport.swift
+++ b/app/HaloUITests/UITestSupport.swift
@@ -110,11 +110,13 @@ extension XCUIElement {
 /// `test-sshd` (from `crates/ssh-testserver`) on 127.0.0.1:2222, `test-vncd`
 /// (from `crates/vnc-testserver`) on 127.0.0.1:5959 with its log on 5960, and
 /// `test-rdpd` (from `crates/rdp-testserver`) on 127.0.0.1:3390 with its log on
-/// 3391 and certificate rotation on 3392. The simulator shares the Mac's network.
+/// 3391 and certificate rotation on 3392, and `test-pved` (from `crates/proxmox-testserver`)
+/// on 127.0.0.1:8007 with its log on 8008. The simulator shares the Mac's network.
 enum TestServer {
     static var isRunning: Bool { portOpen(2222) }
     static var vncIsRunning: Bool { portOpen(5959) }
     static var rdpIsRunning: Bool { portOpen(3390) }
+    static var pvedIsRunning: Bool { portOpen(8007) }
 
     private static func connected(to port: UInt16) -> Int32? {
         let fd = socket(AF_INET, SOCK_STREAM, 0)
@@ -148,6 +150,11 @@ enum TestServer {
     /// lines. The log covers the server's whole life, so tests compare counts.
     static func rdpLog() -> [String] { log(port: 3391) }
 
+    /// The API requests `test-pved` has answered so far:
+    /// `<method> <path under /api2/json> <status> <token id>` lines, then
+    /// `websockets <n>`. It covers the server's whole life, so tests compare counts.
+    static func pvedLog() -> [String] { log(port: 8008) }
+
     /// Gives `test-rdpd` a new certificate for later connections.
     static func rotateRdpCertificate() {
         _ = log(port: 3392)
@@ -287,6 +294,38 @@ extension XCTestCase {
         XCTAssertTrue(row.waitForExistence(timeout: 5))
     }
 
+    /// Adds a computer at 127.0.0.1 with one connection, Proxmox Console on
+    /// port 8007 (`test-pved`), and leaves its connection's settings open.
+    @MainActor
+    func addProxmoxComputer(_ name: String, in app: XCUIApplication) {
+        app.element("addMenu").tap()
+        app.element("newComputer").tap()
+        let n = app.textFields["newComputerName"]
+        XCTAssertTrue(n.waitForExistence(timeout: 5))
+        n.tap(); n.typeText(name)
+        let a = app.textFields["newComputerAddress"]
+        a.tap(); a.typeText("127.0.0.1")
+        app.switches["protocol-ssh"].switches.firstMatch.tap()
+        let proxmox = app.switches["protocol-proxmox"]
+        proxmox.scrollIntoView(in: app)
+        proxmox.switches.firstMatch.tap()
+        app.buttons["createComputer"].tap()
+        let row = app.buttons["node-\(name)"]
+        XCTAssertTrue(row.waitForExistence(timeout: 5))
+        row.swipeLeft()
+        app.buttons["edit-\(name)"].tap()
+        let link = app.buttons["link-Proxmox Console (default)"]
+        link.scrollIntoView(in: app)
+        link.tap()
+        let port = app.textFields["input-port"]
+        XCTAssertTrue(port.waitForExistence(timeout: 5))
+        port.tap()
+        port.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 6) + "8007")
+        // Number pad has no Return: commit by moving focus to another field.
+        let other = app.textFields.allElementsBoundByIndex.first { $0.identifier != "input-port" && $0.exists && $0.isHittable }
+        other?.tap()
+    }
+
     /// Taps a Remote Desktop computer, trusts its certificate and signs in.
     @MainActor
     func connectRemoteDesktopFirstTime(_ name: String, save: Bool, in app: XCUIApplication) {
diff --git a/docs/superpowers/2026-11-03-proxmox-manual-checklist.md b/docs/superpowers/2026-11-03-proxmox-manual-checklist.md
new file mode 100644
index 0000000..ebb73f0
--- /dev/null
+++ b/docs/superpowers/2026-11-03-proxmox-manual-checklist.md
@@ -0,0 +1,81 @@
+# Proxmox Console — manual checklist
+
+Spec: `docs/superpowers/specs/2026-11-03-halo-proxmox-console-design.md` (§10). Run it against a real Proxmox VE, on the Mac, an iPad and an iPhone. You need:
+- a VM and a container you can restart freely;
+- an API token with `VM.Console`, `VM.Audit` and `VM.PowerMgmt` on `/vms`, and a second token with only `VM.Console` and `VM.Audit`;
+- if you can, a cluster of two or more nodes.
+
+Tick each box, and write down anything odd next to it: what you did, what you saw, and the time.
+
+## 1. Setting up
+
+- [ ] **Add the computer.** Add a computer with the server's address and one **Proxmox Console** connection.
+  - [ ] The connection's port is 8006.
+  - [ ] Its settings show **Guest: None chosen**, with **Choose…** and **Advanced**.
+- [ ] **No token yet.** **Choose…** says to choose a credential with an API token first, and offers **How to Make a Token…**.
+  - [ ] The help names `VM.Console`, `VM.Audit` and `VM.PowerMgmt`, and the token ID's form `user@realm!name`.
+- [ ] **The token.** Make a credential with the full token ID as its user name and the secret as its password, and choose it for the computer.
+  - [ ] Editing that credential shows **Token ID (user@realm!name)** and **Secret**.
+- [ ] **A self-signed certificate.** On a server with Proxmox's own certificate, **Choose…** shows **Trust This Server?**.
+  - [ ] The server line leaves out `:8006`.
+  - [ ] It says the certificate is self-signed, and why the name differs if you used an address the certificate doesn't list.
+  - [ ] **Trust and Continue** lists the guests.
+- [ ] **A trusted certificate.** On a server with a Let's Encrypt (ACME) certificate and its DNS name, **Choose…** lists the guests at once, with no question.
+- [ ] **The list.** Guests show name, ID, node, VM or CT, and a green dot when running. Searching by name, ID and node works.
+- [ ] **Picking.** Pick the VM. The Guest row reads "*name* · VM *id* on *node*".
+- [ ] **Typing.** Under Advanced, change to the container's node and ID, set Type to Container, and **Save Guest**.
+  - [ ] The row reads "CT *id* on *node*" (no name).
+  - [ ] Picking it from the list again adds the name.
+
+## 2. Consoles
+
+- [ ] **The VM's console.** Connect to the VM.
+  - [ ] The certificate isn't asked again (the picker pinned it).
+  - [ ] The console draws, and the keyboard and pointer work.
+  - [ ] Clipboard: Paste to Remote works where the guest supports it.
+- [ ] **The container's console.** Connect to the container.
+  - [ ] It opens at the window's size; a text console fills the view.
+- [ ] **The token prompt.** Set the connection's credential to **Ask when connecting** and connect.
+  - [ ] The sheet shows **Token ID** and **Secret**, and **How to Make a Token…**.
+  - [ ] A wrong secret says "The API token was rejected." and asks again.
+  - [ ] **Save to this computer** saves it, and the next connect doesn't ask.
+- [ ] **A changed certificate.** Renew the node's certificate (`pvecm updatecerts --force`, then restart `pveproxy`), and connect.
+  - [ ] **Certificate Changed** shows the previous fingerprint, with Cancel as the default (Return cancels on the Mac).
+  - [ ] Connect replaces the pin.
+
+## 3. Power
+
+- [ ] **The menu.** In the VM's tab, open the power menu (the toolbar's power button).
+  - [ ] The header reads "Running · up …".
+  - [ ] It offers Reboot, Shut Down, Reset and Stop.
+  - [ ] In the container's tab there's no Reset.
+- [ ] **Each question.** Each item asks first, with Cancel as the default.
+  - [ ] Reset and Stop's buttons are red.
+  - [ ] Cancel does nothing (the guest's task log in Proxmox shows no new task).
+- [ ] **Reboot.** The VM reboots, and the console redraws without "Reconnecting" lasting long.
+  - [ ] The container's console drops, and reconnects by itself once the container is back.
+- [ ] **Reset** (VM). It resets, and the console redraws.
+- [ ] **Shut Down.** The guest shuts down, and the tab shows "*name* is off" with **Start** and **Close**.
+  - [ ] The tab bar's dot is grey and nothing retries.
+- [ ] **Start.** **Start** shows "Starting *name*…", and the console comes back.
+- [ ] **Stop.** The guest stops at once, and the off screen shows.
+- [ ] **A guest ignoring Shut Down.** In a VM without the guest agent or ACPI handling (or with shutdown blocked), Shut Down.
+  - [ ] After 2 minutes a notice says it's still running and that Stop turns it off.
+- [ ] **A reboot from inside.** Reboot the guest from its own console.
+  - [ ] The console keeps going (a VM) or reconnects (a container); it doesn't show the off screen.
+- [ ] **A stopped guest on connect.** Stop the guest in Proxmox's web UI, close the tab, and connect.
+  - [ ] **Start *name*?** asks first. Cancel leaves the tab not connected; Start starts it and connects.
+- [ ] **No power permission.** With the second token (no `VM.PowerMgmt`), Reboot shows "This token can't power-manage *name* (needs VM.PowerMgmt)".
+  - [ ] The console stays connected.
+
+## 4. Devices and clusters
+
+- [ ] **iPad.** Connect, use touch in both modes, and use the power menu from the toolbar.
+- [ ] **iPhone.** Connect; the floating toolbar has the power button; the off screen fits the screen.
+- [ ] **A cluster.** Point the computer at one node, and pick a guest that runs on another node.
+  - [ ] The console opens (Proxmox forwards it).
+  - [ ] Power actions work.
+- [ ] **Errors read well.** Choose a guest that doesn't exist (Advanced, an unused ID).
+  - [ ] Connecting says "No guest *id* on *node*." with Edit Connection.
+- [ ] **Sync.** On a second device with iCloud sync, the Proxmox computer, its guest and its pinned certificate arrive.
+  - [ ] Connecting there doesn't ask about the certificate.
diff --git a/docs/superpowers/specs/2026-11-03-halo-proxmox-console-design.md b/docs/superpowers/specs/2026-11-03-halo-proxmox-console-design.md
index debceda..8ccd7b4 100644
--- a/docs/superpowers/specs/2026-11-03-halo-proxmox-console-design.md
+++ b/docs/superpowers/specs/2026-11-03-halo-proxmox-console-design.md
@@ -305,3 +305,19 @@ Changes made while drafting G1:
 - **A refused console upgrade on a first connect names the token.** A 401 on the `vncwebsocket` upgrade is `Network(Lost)` on a reconnect (a stale ticket, retried with a new one), but on a first connect it is `AuthFailed("Proxmox refused the console for this token.")`, so the user isn't left with "connection lost".
 - **The ignored-shutdown session test uses real time with a short limit** rather than paused time (spec §10), because the test server answers over real sockets and paused time would fire the 15 s call timeouts.
 - **Confirmed against a real Proxmox VE** (2026-11-03, a QEMU guest): an API token is accepted on `vncwebsocket`; the console offers only security type 2 and signs in with the generated password; `vncproxy`'s `port` is a string; the status, guest-list and `vncproxy` replies parse unchanged. The fixtures (`crates/proto-proxmox/tests/fixtures/qemu-*.json`) have node and guest names replaced. A container console wasn't captured.
+
+## 14. Changes made while planning G2
+
+- **The closed overlay shows Proxmox's own messages.** Elsewhere an internal error reads "Something went wrong in Halo."; a Proxmox tab shows its sentence ("No guest 104 on pve2.", "Choose a guest in the inspector first.") and offers Edit Connection next to Reconnect, since the guest is usually the fix.
+- **The certificate prompt says "server" for Proxmox.** "Trust This Server?", port 8006 left out of the server line, Proxmox's renewal in the changed-certificate hint, and for a name that doesn't match: "Proxmox VE names its own certificate after the node, so this is usual for an address it doesn't list." RDP's wording is unchanged.
+- **A Proxmox tab waits for its layout**, as RDP's does (at most 1 s), and sends the view's size in pixels. Rust uses it only for a container's console.
+- **The tab reads its guest when it connects**, so the power menu names it before the console is up. The menu, its questions and the off screen call the guest by its saved name, else "VM 104" / "CT 200".
+- **Start doesn't ask** in the power menu or on the off screen; only Reboot, Shut Down, Reset and Stop do. The menu offers only Start while the guest is off, and is disabled until a guest is chosen and the tab is connected or off.
+- **The confirmations explain Reboot and Shut Down** as "Halo asks *name*'s operating system to restart / shut down."
+- **The power menu's header** shows the largest whole unit of uptime ("up 3 d", "up 5 h", "up 12 min"), counted on from the last status, and just "Running" right after a start.
+- **The start prompt** is titled "Start *name*?" and reads "*name* is stopped. Start it and connect to its console?"
+- **The guest picker answers its own errors.** An unknown or changed certificate shows the certificate in the picker, with **Trust and Continue** (or **Trust the New Certificate**, destructive); no token, a rejected token and a 403 explain themselves and offer the setup help. The list is sorted by ID, searchable by name, ID and node.
+- **Advanced's typed guest keeps the saved name** when the node, ID and type are unchanged; otherwise it has none until it's picked from the list. **Clear** removes the guest.
+- **Token labels in the credential editor** show when a computer with a Proxmox connection uses the credential. A folder's credential used only through a folder's Proxmox defaults keeps the usual labels.
+- **The setup help** is a sheet ("How to Make a Token…") opened from the token prompt, the credential editor and the picker's token errors.
+- **UI tests use only container 200**, since the unit tests' end-to-end runs stop and start VMs 100 and 101 on the same `test-pved` and leave them as they found them.
````

- [ ] **Step 2: Start `test-pved`** if it isn't running (Global Constraints).

```bash
cargo build --locked -p halo-proxmox-testserver --bin test-pved
nc -z 127.0.0.1 8007 || (target/debug/test-pved --port 8007 > /tmp/test-pved.log 2>&1 &)
```

- [ ] **Step 3: Gate.** Run the app gate (Global Constraints). Expected: both builds succeed with no warnings from `app/Halo/`, and `Executed 191 tests` with 0 failures (the two `test-pved` tests pass rather than skip).

- [ ] **Step 4: The UI test** on the iPhone simulator, with `test-pved` running:

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -only-testing:HaloUITests/ProxmoxFlowTests -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

Expected: `Executed 1 test, with 0 failures`.

- [ ] **Step 5: The unit tests on the iPhone simulator**, as CI runs them:

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

Expected: `Executed 191 tests` with 0 failures.

- [ ] **Step 6: Commit.** Stage every file in **Files**, then commit with this message, ending with your session's attribution line:

```text
test(app): Proxmox UI test, manual checklist and spec notes
```


---

## Spec coverage (G2)

| Spec | Where |
|---|---|
| §1 Proxmox Console offered; graphical tab; API tokens only | Task 1 (Add Connection, tabs), Task 4 (token prompt) |
| §1 "Choosing a guest": picker from `/cluster/resources`, or typed | Task 5 |
| §1 Trust: certificate prompt, RDP's flow | Task 1 (wording), Task 5 (the picker's) |
| §1 Stopped guest on connect: "*name* is stopped. Start it?" | Task 3 |
| §1 Power controls in the toolbar, each asked first | Task 2 |
| §1 After Shut Down or Stop: "*name* is off", Start and Close, no retry | Task 3 |
| §7.1 step 2: `ApiToken` prompt with Token ID and Secret, the saved ID as hint | Task 4 |
| §7.2 `GuestStatus` for the menu's header; notices from power actions | Task 2 (header); notices use the existing banner |
| §7.3 `GuestOff`; Start from it | Task 3 |
| §7.4 `list_proxmox_guests` and `trust_proxmox_certificate` (§13) | Task 5 |
| §8 Inspector: Guest row, Choose…, searchable list with running dot, Advanced | Task 5 |
| §8 Credential labels and setup help | Task 4 |
| §8 Power menu table (Reset VMs only, destructive styles, Cancel default) | Task 2 |
| §8 Off screen, "Starting *name*…", start prompt sheet | Task 3 |
| §9 Errors: certificate wording with "server"; Proxmox's messages shown | Task 1 |
| §10 Swift UI tests against `test-pved` | Task 6 (unit, end to end), Task 7 (iPhone UI) |
| §10 Manual checklist | Task 7 |
| §11 G2 | Tasks 1–7 |

## Follow-ups

- **A container console wasn't captured from a real server** (G1's Task 11). The manual checklist's container steps cover what the app sees; capturing `lxc-*.json` fixtures needs one run of the `capture` example with `PROXMOX_KIND=lxc`.
- **Container consoles can't resize after they open** (`vncterm`; spec §12). The tab opens at the view's size and keeps it, with the display mode scaling it.
- **Unsupported reads awkwardly for Proxmox's "too old" error**: "*host* needs something Halo doesn't support yet: This Proxmox VE is too old for Halo's console." It's rare (releases before the WebSocket password), so G2 leaves it.

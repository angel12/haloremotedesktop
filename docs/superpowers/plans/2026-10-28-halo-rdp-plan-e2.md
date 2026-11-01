# Halo RDP — Plan E2: Swift display and trust

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Remote Desktop in Halo's tabs, on the Rust core from Plan E1:
- RDP connections open in graphical tabs ("pc01 · Remote Desktop"), reading the `rdp.*` settings: resolution, scaling, display scale, clipboard and keyboard layout;
- the first desktop size, Windows scale and keyboard layout computed when a tab connects (`GraphicalOpen`), following spec §8's table, once the tab's view has been laid out (at most 1 s);
- live resize with a scale, only for FitWindow with Smart sizing, after D2's 500 ms debounce;
- a Display Scaling menu in the toolbar (Auto, 100–300%, Low resolution), with Save as Connection Default;
- the certificate prompt sheet, with §5's wording and expiry hint, and certificate wording in the closed overlay;
- an end-to-end test against `test-rdpd` through the real renderer.

Plan E3 adds sound playback, RDP's Send Keys and the "Win" label, UI tests, CI starting `test-rdpd`, and the manual checklist.

**Architecture:**
- **Pure value types (Tasks 1, 3):** `RdpDisplay` turns the resolution setting, the tab's `DisplayScaling` and a `DisplaySpace` (view and screen in pixels, pixels per point) into a `SizeRequest`; `KeyboardLayout` picks the tag Rust maps to a Windows layout; `CertificateDetails.wording(now:locale:timeZone:)` gives the prompt's text. All are unit-tested without a session.
- **`GraphicalController` (Task 2):** size requests carry a scale. RDP asks only with FitWindow and Smart sizing, and asks again when the scale changes; VNC keeps D2's rules at 100%. `MetalSessionView.space` reports where the view is, with a fallback (its own window, then the screen) before its first layout.
- **Sessions (Tasks 3–5):** `TabPrompt.certificate` and `CertificatePromptView` answer with `answerTrust`. `SessionStore` opens RDP tabs with a `GraphicalOpen` (built by the testable `SessionStore.graphicalOpen(settings:space:hardwareKeyboard:)`), after waiting up to `layoutWait` (1 s) for the view's first layout; `SessionTab.displayScaling` is the tab's choice, as `displayMode` is, and the toolbar's `DisplayScalingMenu` changes and saves it.
- **No Rust or FFI changes.** The app uses E1's `openGraphical(endpointId:view:)`, `requestSize(width:height:scalePercent:)` and `SessionEvent.certificatePrompt`.

**Tech Stack:** Swift 6 (strict concurrency), SwiftUI, MetalKit, Carbon's Text Input Sources (macOS), UIKit's `UITextInputMode` (iOS); XcodeGen; the E1 XCFramework (UniFFI 0.32).

**Spec:** `docs/superpowers/specs/2026-10-27-halo-rdp-design.md` (§5 prompt wording, §6 resize rules, §8 App, §10 app tests, §11 E2), with E1's changes in its §13.

**Builds on:** `29999fd` (Plan E1 done, plus its system-trust fix).

**Provenance:** Every code block in this plan was compiled and run before the plan was written, in a throwaway checkout of `29999fd`, with the app gate after every task:
- 137 macOS unit tests at the end (121 before), with the macOS and iOS Simulator builds clean of warnings and errors in Halo's sources after every task;
- the end-to-end test against `test-rdpd` (certificate prompt, NLA sign-in, a session starting at the laid-out view's 800 × 600, the first frame matching the test pattern pixel for pixel, a resize to 640 × 480 at 150% reaching the server's log, and the resized frame matching too) passing with `test-rdpd` running;
- the unit tests on the iPhone 17 Pro simulator once at the end (137 tests, the `test-rdpd` one skipped);
- then replayed task by task from this document onto a fresh checkout of `29999fd`, with the app gate after every task: every step applied cleanly, the macOS test totals matched each task's expected count (126, 129, 132, 135, 136, 137), the end-to-end test against `test-rdpd` and the iPhone 17 Pro simulator run passed, and the final tree was identical to the draft's.

While the draft's tests ran, `test-sshd` and `test-vncd` happened to be running, so their end-to-end tests passed instead of skipping. The totals below don't depend on that: each running server only turns a skip into a pass.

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

  Both builds must succeed with no `warning:` or `error:` lines from `app/Halo/` (SwiftTerm's "missing creator for mutated node" warning is Xcode's, not ours). Each task gives the macOS test total (`Executed N tests`). Tests that need `test-sshd` (127.0.0.1:2222), `test-vncd` (127.0.0.1:5959) or, from Task 6, `test-rdpd` (127.0.0.1:3390) skip when that server isn't running.
- **Simulators:** never run two `xcodebuild test` runs on the same simulator at once.
- **Applying diffs:** a step that says "Apply" gives a unified diff against the previous task's result. Save it to a file and run `git apply <file>`. "Create" gives a whole new file. If a diff doesn't apply cleanly, stop and report.
- **Secrets:** never print or log a password. `CredentialAnswer` holds the secret; don't dump it.
- **Test credentials:** `test-rdpd`'s user `halo` with password `halo-test`. It binds 127.0.0.1 only.
- **Agents** never use MCP or connector tools, and never push, merge or open a PR.

## Deviations from the spec

- **The first size waits for the view.** An RDP tab connects as it opens, before its view has been laid out, so it waits (showing "Connecting…") until layout gives the Metal view a non-zero size, at most 1 s (`SessionStore.layoutWait`); then `GraphicalOpen` uses the drawable's size. After 1 s it falls back to the tab's own window's content area, or failing that the screen (on iOS, the foreground scene's key window, then the screen). The Mac never uses another window. Reconnecting a laid-out tab doesn't wait, and VNC and SSH connect as before.
- **Live resize needs Smart sizing, for RDP as for VNC.** FitWindow follows the view only in Smart sizing; in Actual size the remote is never resized, so Low resolution with Actual size keeps the last size instead of shrinking the desktop to a quarter. Switching back to Smart sizing asks at once, at the tab's scaling.
- **The tab keeps its display scaling**, as it keeps its display mode: it starts from `rdp.dpi_scale`, the toolbar changes it, and Connect and Reconnect use the tab's choice. Save as Connection Default writes it to `rdp.dpi_scale`. A percentage the menu doesn't list (175% from the inspector) shows as an extra choice while the tab uses it.
- **The menu says when a change waits.** With Fixed or MatchDisplay, the Display Scaling menu adds "Applies the next time you connect".
- **The keyboard layout.** The app sends the setting unless it's "auto" (Rust makes the same choice). For "auto", the Mac reads the current keyboard layout from Text Input Sources. A small table covers layouts whose language alone picks the wrong Windows layout, each checked against E1's Rust table: British → en-GB (0x0809), Irish → en-IE (0x1809), Swiss French → fr-CH (0x100c), Swiss German → de-CH (0x0807), Belgian → fr-BE (0x080c), Brazilian ABNT2 → pt-BR (0x0416) and Latin American → es-MX (0x080a). Other layouts send their first language, so Canadian English (US-like) is "en", 0x0409. iOS doesn't expose the hardware keyboard's layout, so it sends the first keyboard language (`UITextInputMode.activeInputModes`), skipping emoji and dictation.
- **The expiry hint's tense.** It reads "expired on" for a date that has passed and "expires on" for one in the next 30 days.
- **A changed certificate has no second confirmation.** Connect (destructive) replaces the pin at once. Cancel is the default button, so Return cancels, and Escape cancels too. The sheet also shows the previous certificate's fingerprint, and its expiry when the pin has one (an unknown expiry gets no hint). SSH's host-key prompt keeps its confirmation dialog.
- **The prompt's other wording.** The titles are "Trust This Computer?" and "Certificate Changed", and Changed's headline is "The certificate for <host> has changed." A name that doesn't match reads "It's issued to PC01, not pc01.local. Windows names its certificate after the computer, so this is usual." The server line leaves out port 3389.
- **The closed overlay for RDP.** `HostKeyChanged` reads "The certificate changed. Reconnect to check the new one." (Reconnect opens a new session, which asks as Changed.) `TrustRejected` reads "Not connected: the certificate wasn't trusted."
- **The user-name hint** "DOMAIN\user or user@domain" (§4) shows in the credential prompt of RDP tabs, since E2 is the first plan in which an RDP prompt can appear.
- **`canConnect` is true for every protocol.** Its call sites stay, so a later protocol can opt out again.
- **The end-to-end test** lays the view out at 800 × 600 pixels at 100%, so the session starts at that size, then resizes to 640 × 480 at 150% and checks `test-rdpd`'s log: the resize's size and scale are there, and no request for 800 × 600, since the session started at it. It doesn't save the credential.
- **No FFI changes**, so the Swift API record from E1 stands.

## Files

| File | Task | Responsibility |
|---|---|---|
| `app/Halo/Graphics/RdpDisplay.swift` | 1 | `RdpResolution`, `DisplayScaling`, `DisplaySpace`, `SizeRequest`, `RdpDisplay`; `GraphicalOpen(rdp:space:keyboardLayout:)` and `.ignored` |
| `app/Halo/Graphics/KeyboardLayout.swift` | 1 | The setting or the hardware keyboard's layout, as a BCP-47 tag |
| `app/Halo/Graphics/GraphicalSettings.swift` | 1, 5 | Reads `rdp.*`; `rdp.scaling` as RDP's scaling key |
| `app/Halo/Graphics/GraphicalController.swift`, `MetalSessionView.swift` | 2, 4, 5 | Size requests with a scale; `space`; `displayScaling`; `hasLayout` and `waitForLayout`; `followsView` |
| `app/Halo/Sessions/CertificateDetails.swift` | 3 | The certificate prompt's details and wording |
| `app/Halo/Sessions/TabPhase.swift`, `SessionTab.swift`, `SessionPromptSheet.swift`, `SessionContentView.swift` | 3, 4 | `TabPrompt.certificate`, `CertificatePromptView`, certificate close messages, `displayScaling`, the RDP user-name hint |
| `app/Halo/Sessions/SessionStore.swift`, `ConnectActions.swift` | 4, 5 | RDP waits for its view, then connects with `graphicalOpen(settings:space:hardwareKeyboard:)`; `saveDisplayScalingAsDefault` |
| `app/Halo/Graphics/SessionToolbar.swift` | 5 | `DisplayScalingMenu` |
| `app/HaloTests/*` | 1–6 | Unit tests; `TestServer.rdpIsRunning`, `rdpLog()`; the end-to-end test |
| `docs/superpowers/specs/2026-10-27-halo-rdp-design.md` | 6 | §14, this plan's changes |

---

### Task 1: The RDP display model and keyboard layout

**Files:**
- Create: `app/Halo/Graphics/RdpDisplay.swift`, `app/Halo/Graphics/KeyboardLayout.swift`
- Modify: `app/Halo/Graphics/GraphicalSettings.swift`
- Test: `app/HaloTests/GraphicsModelTests.swift`

**Interfaces:**
- **Consumes:** `GraphicalOpen(width:height:scalePercent:keyboardLayout:)` (E1); the inspector's `rdp.resolution` (`FieldValue.resolution(mode:width:height:)`), `rdp.scaling`, `rdp.dpi_scale` (`auto`, `100`…`300`, `low_resolution`), `rdp.clipboard` and `rdp.keyboard_layout` (text, default `auto`).
- **Produces:**
  - `enum RdpResolution: Equatable { case fitWindow, matchDisplay, fixed(width: UInt32, height: UInt32) }` with `init(mode:width:height:)`.
  - `enum DisplayScaling: Hashable, Identifiable { case auto, percent(UInt32), lowResolution }` with `init?(id:)`, `id`, `title`, `static let menu`.
  - `struct DisplaySpace: Equatable { var view: CGSize; var screen: CGSize; var pointScale: CGFloat }` (sizes in pixels).
  - `struct SizeRequest: Equatable { var width, height, scalePercent: UInt32 }`.
  - `struct RdpDisplay: Equatable` with `resolution`, `scaling`, `followsView`, `scalePercent(pointScale:)`, `first(in:) -> SizeRequest`, `request(view:pointScale:) -> SizeRequest?`.
  - `GraphicalOpen.init(rdp:space:keyboardLayout:)` and `GraphicalOpen.ignored` (VNC's).
  - `enum KeyboardLayout` with `tag(setting:hardware:)`, `tag(macSource:languages:)`, `macRegions`, `@MainActor static var hardware: String`.
  - `GraphicalSettings.rdp: RdpDisplay?` (nil for VNC and Screen Sharing) and `keyboardLayout: String`.

- [ ] **Step 1: The display model.** Create `app/Halo/Graphics/RdpDisplay.swift`:

```swift
import CoreGraphics

/// RDP's `rdp.resolution` setting: the size the remote desktop starts at.
enum RdpResolution: Equatable {
    /// The view's size, followed as the view changes.
    case fitWindow
    /// The screen's size, kept for the session.
    case matchDisplay
    case fixed(width: UInt32, height: UInt32)

    /// From the inspector's Resolution value (`fit_window`, `match_display` or `fixed`).
    init(mode: String, width: UInt32, height: UInt32) {
        switch mode {
        case "match_display": self = .matchDisplay
        case "fixed" where width > 0 && height > 0: self = .fixed(width: width, height: height)
        default: self = .fitWindow
        }
    }
}

/// RDP's display scaling (`rdp.dpi_scale`), which the toolbar's Display
/// Scaling menu also switches. Ids are the Rust inspector's choice ids.
enum DisplayScaling: Hashable, Identifiable {
    /// Pixels, with Windows at the screen's scale.
    case auto
    /// Pixels, with Windows scaling at this percentage.
    case percent(UInt32)
    /// Points at 100%, scaled up locally: the least data.
    case lowResolution

    /// The toolbar menu's choices (spec §8).
    static let menu: [DisplayScaling] = [
        .auto, .percent(100), .percent(125), .percent(150), .percent(200), .percent(300), .lowResolution,
    ]

    init?(id: String) {
        switch id {
        case "auto": self = .auto
        case "low_resolution": self = .lowResolution
        default:
            guard let n = UInt32(id), n > 0 else { return nil }
            self = .percent(n)
        }
    }

    var id: String {
        switch self {
        case .auto: "auto"
        case .percent(let n): String(n)
        case .lowResolution: "low_resolution"
        }
    }

    var title: String {
        switch self {
        case .auto: "Auto"
        case .percent(let n): "\(n)%"
        case .lowResolution: "Low resolution"
        }
    }
}

/// Where a graphical view is: its size and its screen's, in pixels, and
/// pixels per point.
struct DisplaySpace: Equatable {
    var view: CGSize
    var screen: CGSize
    var pointScale: CGFloat
}

/// A size for the remote desktop, in pixels, with the scale Windows should
/// use (VNC ignores the scale; Halo sends 100).
struct SizeRequest: Equatable {
    var width: UInt32
    var height: UInt32
    var scalePercent: UInt32
}

/// How an RDP desktop is sized and scaled (spec §8): its resolution setting
/// and the tab's display scaling.
struct RdpDisplay: Equatable {
    var resolution: RdpResolution = .fitWindow
    var scaling: DisplayScaling = .auto

    /// Only FitWindow follows the view; Fixed and MatchDisplay keep their size.
    var followsView: Bool { resolution == .fitWindow }

    /// The scale Windows uses. Auto is the screen's, clamped to 100–500%,
    /// except for a Fixed size, which is 100%. Low resolution is 100%.
    func scalePercent(pointScale: CGFloat) -> UInt32 {
        switch scaling {
        case .percent(let n): return n
        case .lowResolution: return 100
        case .auto:
            if case .fixed = resolution { return 100 }
            return UInt32(min(max((pointScale * 100).rounded(), 100), 500))
        }
    }

    /// The desktop for an area of `pixels`: the pixels themselves, or the
    /// points they cover at Low resolution.
    private func desktop(_ pixels: CGSize, pointScale: CGFloat) -> (UInt32, UInt32) {
        let k = scaling == .lowResolution && pointScale > 0 ? pointScale : 1
        return (UInt32(clamping: Int((pixels.width / k).rounded())),
                UInt32(clamping: Int((pixels.height / k).rounded())))
    }

    /// What a connecting tab asks for: the view, the screen or the fixed size.
    func first(in space: DisplaySpace) -> SizeRequest {
        let (width, height): (UInt32, UInt32)
        switch resolution {
        case .fitWindow: (width, height) = desktop(space.view, pointScale: space.pointScale)
        case .matchDisplay: (width, height) = desktop(space.screen, pointScale: space.pointScale)
        case .fixed(let w, let h): (width, height) = (w, h)
        }
        return SizeRequest(width: width, height: height, scalePercent: scalePercent(pointScale: space.pointScale))
    }

    /// A live resize for a view of `pixels`; `nil` unless the desktop follows the view.
    func request(view pixels: CGSize, pointScale: CGFloat) -> SizeRequest? {
        guard followsView else { return nil }
        let (width, height) = desktop(pixels, pointScale: pointScale)
        return SizeRequest(width: width, height: height, scalePercent: scalePercent(pointScale: pointScale))
    }
}

extension GraphicalOpen {
    /// RDP's first desktop size, scale and keyboard layout.
    init(rdp: RdpDisplay, space: DisplaySpace, keyboardLayout: String) {
        let size = rdp.first(in: space)
        self.init(width: size.width, height: size.height, scalePercent: size.scalePercent,
                  keyboardLayout: keyboardLayout)
    }

    /// VNC and Screen Sharing ignore the view.
    static let ignored = GraphicalOpen(width: 0, height: 0, scalePercent: 100, keyboardLayout: "")
}
```

- [ ] **Step 2: The keyboard layout.** Create `app/Halo/Graphics/KeyboardLayout.swift`:

```swift
import Foundation
#if os(macOS)
import Carbon
#else
import UIKit
#endif

/// The keyboard layout an RDP session tells Windows about: the connection's
/// `rdp.keyboard_layout`, or for "auto" the hardware keyboard's, as a BCP-47
/// tag. Rust maps tags to Windows layout ids (unknown ones are US English).
enum KeyboardLayout {
    /// The setting, unless it's "auto" (or empty).
    static func tag(setting: String, hardware: () -> String) -> String {
        let setting = setting.trimmingCharacters(in: .whitespaces)
        return setting.isEmpty || setting == "auto" ? hardware() : setting
    }

    /// Mac layouts whose language alone would pick the wrong Windows layout
    /// (British is "en", as US is), as tags in Rust's table, with the layout
    /// each becomes. Other layouts go by their language: Canadian English is
    /// US-like, so "en" (0x0409) is right for it.
    static let macRegions: [String: String] = [
        "British": "en-GB", "British-PC": "en-GB", // 0x0809 United Kingdom
        "Irish": "en-IE", "IrishExtended": "en-IE", // 0x1809 Irish
        "SwissFrench": "fr-CH", // 0x100c Swiss French
        "SwissGerman": "de-CH", // 0x0807 Swiss German
        "Belgian": "fr-BE", // 0x080c Belgian French
        "Brazilian-ABNT2": "pt-BR", // 0x0416 Portuguese (Brazil ABNT)
        "LatinAmerican": "es-MX", // 0x080a Latin American
    ]

    /// A Mac input source ("com.apple.keylayout.British") and its languages,
    /// most likely first, as a tag.
    static func tag(macSource id: String, languages: [String]) -> String {
        let name = id.split(separator: ".").last.map(String.init) ?? id
        return macRegions[name] ?? languages.first ?? "en-US"
    }

    /// The hardware keyboard's layout. The Mac reads the current keyboard
    /// layout; iOS doesn't expose one, so it takes the first keyboard
    /// language, whose hardware layout the user picks in Settings.
    @MainActor static var hardware: String {
        #if os(macOS)
        let source = TISCopyCurrentKeyboardLayoutInputSource().takeRetainedValue()
        let id = TISGetInputSourceProperty(source, kTISPropertyInputSourceID)
            .map { Unmanaged<CFString>.fromOpaque($0).takeUnretainedValue() as String } ?? ""
        let languages = TISGetInputSourceProperty(source, kTISPropertyInputSourceLanguages)
            .flatMap { Unmanaged<CFArray>.fromOpaque($0).takeUnretainedValue() as? [String] } ?? []
        return tag(macSource: id, languages: languages)
        #else
        let languages = UITextInputMode.activeInputModes.compactMap(\.primaryLanguage)
        return languages.first { $0 != "emoji" && $0 != "dictation" } ?? Locale.preferredLanguages.first ?? "en-US"
        #endif
    }
}
```

- [ ] **Step 3: Settings and tests.** `GraphicalSettings` reads the `rdp.*` keys. The tests are `testRdpSettingsComeFromTheInspectorModel`, `testDisplayScalingIdsAndTitles`, `testTheFirstSizeFollowsTheResolutionAndScaling` (spec §8's table for every resolution, scaling choice and screen scale), `testOnlyFitWindowFollowsTheView` and `testKeyboardLayoutTags`.

Apply:

```diff
diff --git a/app/Halo/Graphics/GraphicalSettings.swift b/app/Halo/Graphics/GraphicalSettings.swift
index 2fb4582..eefb274 100644
--- a/app/Halo/Graphics/GraphicalSettings.swift
+++ b/app/Halo/Graphics/GraphicalSettings.swift
@@ -1,14 +1,18 @@
 import Foundation
 
-/// A VNC or Screen Sharing connection's display settings, from its effective
-/// values in the inspector model (keys `vnc.*` or `screen_sharing.*`).
+/// A graphical connection's display settings, from its effective values in
+/// the inspector model (keys `vnc.*`, `screen_sharing.*` or `rdp.*`).
 struct GraphicalSettings: Equatable {
     var scaling: DisplayMode = .smartSizing
-    /// Ask the server to match the view's size (ExtendedDesktopSize).
+    /// VNC: ask the server to match the view's size (ExtendedDesktopSize).
     var resizeToWindow = true
     /// VNC only: Rust drops input and clipboard, and the toolbar shows a lock.
     var viewOnly = false
     var clipboard = true
+    /// RDP: the desktop's resolution and display scaling; `nil` for VNC and Screen Sharing.
+    var rdp: RdpDisplay?
+    /// RDP: the keyboard layout setting ("auto": the hardware keyboard's).
+    var keyboardLayout = "auto"
 
     static let standard = GraphicalSettings()
 
@@ -18,7 +22,11 @@ struct GraphicalSettings: Equatable {
         guard let model else { return }
         for field in model.sections.flatMap(\.fields) {
             let key = field.key.split(separator: ".", maxSplits: 1).last.map(String.init) ?? ""
-            guard field.key.hasPrefix("vnc.") || field.key.hasPrefix("screen_sharing.") else { continue }
+            if field.key.hasPrefix("rdp.") {
+                if rdp == nil { rdp = RdpDisplay() }
+            } else if !field.key.hasPrefix("vnc.") && !field.key.hasPrefix("screen_sharing.") {
+                continue
+            }
             switch (key, field.value) {
             case ("scaling", .choice(let id)):
                 scaling = DisplayMode(rawValue: id) ?? .smartSizing
@@ -28,6 +36,12 @@ struct GraphicalSettings: Equatable {
                 viewOnly = on
             case ("clipboard", .bool(let on)):
                 clipboard = on
+            case ("resolution", .resolution(let mode, let width, let height)):
+                rdp?.resolution = RdpResolution(mode: mode, width: width, height: height)
+            case ("dpi_scale", .choice(let id)):
+                rdp?.scaling = DisplayScaling(id: id) ?? .auto
+            case ("keyboard_layout", .text(let value)):
+                keyboardLayout = value
             default:
                 break
             }
diff --git a/app/HaloTests/GraphicsModelTests.swift b/app/HaloTests/GraphicsModelTests.swift
index 3f2af36..a1478d1 100644
--- a/app/HaloTests/GraphicsModelTests.swift
+++ b/app/HaloTests/GraphicsModelTests.swift
@@ -129,4 +129,100 @@ final class GraphicsModelTests: XCTestCase {
         XCTAssertEqual(GraphicalSettings.scalingKey(for: .vnc), "vnc.scaling")
         XCTAssertNil(GraphicalSettings.scalingKey(for: .ssh))
     }
+
+    func testRdpSettingsComeFromTheInspectorModel() {
+        let fields: [(String, FieldValue)] = [
+            ("rdp.resolution", .resolution(mode: "fixed", width: 1280, height: 720)),
+            ("rdp.scaling", .choice(id: "actual_size")),
+            ("rdp.dpi_scale", .choice(id: "low_resolution")),
+            ("rdp.clipboard", .bool(value: false)),
+            ("rdp.keyboard_layout", .text(value: "de-CH")),
+        ]
+        let model = InspectorModel(title: "t", sections: [InspectorSection(
+            id: "s", title: "Remote Desktop",
+            fields: fields.map { key, value in
+                FieldModel(key: key, label: key, kind: .toggle, value: value, origin: .own,
+                           inheritable: true, overridden: true)
+            })], links: [])
+        let s = GraphicalSettings(model: model)
+        XCTAssertEqual(s.rdp, RdpDisplay(resolution: .fixed(width: 1280, height: 720), scaling: .lowResolution))
+        XCTAssertEqual(s.scaling, .actualSize)
+        XCTAssertFalse(s.clipboard)
+        XCTAssertFalse(s.viewOnly, "RDP has no view-only")
+        XCTAssertEqual(s.keyboardLayout, "de-CH")
+        XCTAssertNil(GraphicalSettings.standard.rdp, "VNC and Screen Sharing have no RDP display")
+        XCTAssertEqual(RdpResolution(mode: "match_display", width: 0, height: 0), .matchDisplay)
+        XCTAssertEqual(RdpResolution(mode: "fixed", width: 0, height: 0), .fitWindow, "no size: fit the window")
+    }
+
+    func testDisplayScalingIdsAndTitles() {
+        XCTAssertEqual(DisplayScaling.menu.map(\.title),
+                       ["Auto", "100%", "125%", "150%", "200%", "300%", "Low resolution"])
+        for scaling in DisplayScaling.menu + [.percent(175)] {
+            XCTAssertEqual(DisplayScaling(id: scaling.id), scaling)
+        }
+        XCTAssertNil(DisplayScaling(id: "big"))
+        XCTAssertNil(DisplayScaling(id: "0"))
+    }
+
+    /// Spec §8's table: FitWindow is the view and MatchDisplay the screen, in
+    /// pixels (points for Low resolution); Fixed is its own size.
+    func testTheFirstSizeFollowsTheResolutionAndScaling() {
+        let mac = DisplaySpace(view: CGSize(width: 2000, height: 1200), screen: CGSize(width: 3024, height: 1964),
+                               pointScale: 2)
+        let phone = DisplaySpace(view: CGSize(width: 1206, height: 2622), screen: CGSize(width: 1206, height: 2622),
+                                 pointScale: 3)
+        let plain = DisplaySpace(view: CGSize(width: 1000, height: 700), screen: CGSize(width: 1920, height: 1080),
+                                 pointScale: 1)
+        func first(_ resolution: RdpResolution, _ scaling: DisplayScaling, _ space: DisplaySpace) -> SizeRequest {
+            RdpDisplay(resolution: resolution, scaling: scaling).first(in: space)
+        }
+        XCTAssertEqual(first(.fitWindow, .auto, mac), SizeRequest(width: 2000, height: 1200, scalePercent: 200))
+        XCTAssertEqual(first(.fitWindow, .auto, phone), SizeRequest(width: 1206, height: 2622, scalePercent: 300))
+        XCTAssertEqual(first(.fitWindow, .auto, plain), SizeRequest(width: 1000, height: 700, scalePercent: 100))
+        XCTAssertEqual(first(.fitWindow, .percent(150), mac), SizeRequest(width: 2000, height: 1200, scalePercent: 150))
+        XCTAssertEqual(first(.fitWindow, .lowResolution, mac), SizeRequest(width: 1000, height: 600, scalePercent: 100))
+        XCTAssertEqual(first(.fitWindow, .lowResolution, phone), SizeRequest(width: 402, height: 874, scalePercent: 100))
+        XCTAssertEqual(first(.matchDisplay, .auto, mac), SizeRequest(width: 3024, height: 1964, scalePercent: 200))
+        XCTAssertEqual(first(.matchDisplay, .lowResolution, mac),
+                       SizeRequest(width: 1512, height: 982, scalePercent: 100))
+        XCTAssertEqual(first(.matchDisplay, .percent(125), plain),
+                       SizeRequest(width: 1920, height: 1080, scalePercent: 125))
+        let fixed = RdpResolution.fixed(width: 1280, height: 720)
+        XCTAssertEqual(first(fixed, .auto, mac), SizeRequest(width: 1280, height: 720, scalePercent: 100))
+        XCTAssertEqual(first(fixed, .percent(200), phone), SizeRequest(width: 1280, height: 720, scalePercent: 200))
+        XCTAssertEqual(first(fixed, .lowResolution, mac), SizeRequest(width: 1280, height: 720, scalePercent: 100))
+        // Auto is clamped to 100–500%.
+        let huge = DisplaySpace(view: CGSize(width: 800, height: 600), screen: .zero, pointScale: 6)
+        XCTAssertEqual(first(.fitWindow, .auto, huge).scalePercent, 500)
+        let tiny = DisplaySpace(view: CGSize(width: 800, height: 600), screen: .zero, pointScale: 0.5)
+        XCTAssertEqual(first(.fitWindow, .auto, tiny).scalePercent, 100)
+
+        let open = GraphicalOpen(rdp: RdpDisplay(), space: mac, keyboardLayout: "en-GB")
+        XCTAssertEqual(open, GraphicalOpen(width: 2000, height: 1200, scalePercent: 200, keyboardLayout: "en-GB"))
+    }
+
+    func testOnlyFitWindowFollowsTheView() {
+        let view = CGSize(width: 1600, height: 1000)
+        XCTAssertEqual(RdpDisplay().request(view: view, pointScale: 2),
+                       SizeRequest(width: 1600, height: 1000, scalePercent: 200))
+        XCTAssertEqual(RdpDisplay(scaling: .lowResolution).request(view: view, pointScale: 2),
+                       SizeRequest(width: 800, height: 500, scalePercent: 100))
+        XCTAssertNil(RdpDisplay(resolution: .matchDisplay).request(view: view, pointScale: 2))
+        XCTAssertNil(RdpDisplay(resolution: .fixed(width: 800, height: 600)).request(view: view, pointScale: 2))
+    }
+
+    @MainActor
+    func testKeyboardLayoutTags() {
+        XCTAssertEqual(KeyboardLayout.tag(setting: "auto") { "de-DE" }, "de-DE")
+        XCTAssertEqual(KeyboardLayout.tag(setting: " ") { "de-DE" }, "de-DE")
+        XCTAssertEqual(KeyboardLayout.tag(setting: "fr-CA") { "de-DE" }, "fr-CA")
+        XCTAssertEqual(KeyboardLayout.tag(macSource: "com.apple.keylayout.British", languages: ["en", "af"]), "en-GB")
+        XCTAssertEqual(KeyboardLayout.tag(macSource: "com.apple.keylayout.SwissGerman", languages: ["de"]), "de-CH")
+        XCTAssertEqual(KeyboardLayout.tag(macSource: "com.apple.keylayout.German", languages: ["de", "af"]), "de")
+        XCTAssertEqual(KeyboardLayout.tag(macSource: "com.apple.keylayout.Canadian", languages: ["en", "af"]), "en",
+                       "Canadian English is US-like")
+        XCTAssertEqual(KeyboardLayout.tag(macSource: "com.apple.keylayout.US", languages: []), "en-US")
+        XCTAssertFalse(KeyboardLayout.hardware.isEmpty)
+    }
 }
```

- [ ] **Step 4: Run the app gate.** Expected: both builds clean; macOS unit tests **126**.

- [ ] **Step 5: Commit.**

```bash
git add app
git commit -m "feat(app): RDP display settings, first size and scale, keyboard layout tag"
```

---

### Task 2: Size requests with a scale

**Files:**
- Modify: `app/Halo/Graphics/GraphicalController.swift`, `app/Halo/Graphics/MetalSessionView.swift`, `app/Halo/Sessions/SessionTab.swift`
- Test: `app/HaloTests/GraphicalControllerTests.swift`

**Interfaces:**
- **Consumes:** Task 1; `GraphicalSession.requestSize(width:height:scalePercent:)` (E1).
- **Produces:**
  - `GraphicalController.onRequestSize: ((SizeRequest) -> Void)?` (was `(UInt32, UInt32)`), `lastRequestedSize: SizeRequest?`, `space: @MainActor () -> DisplaySpace` (tests replace it), `displayScaling: DisplayScaling` (a change asks at once with FitWindow; VNC reads `.auto` and ignores changes).
  - `MetalSessionView.space: DisplaySpace`: the drawable size once the view is in a window, before that its own window's content area or the screen (never another window).
  - RDP asks for a size only with FitWindow and Smart sizing (Actual size never resizes the remote), never the same size and scale twice in a row. VNC is unchanged (`resize_to_window`, Smart sizing, not view-only) and asks at 100%.

- [ ] **Step 1: The controller, the view's space and the tests.** The new tests are `testRdpFitWindowAsksWithTheScaleWhenEitherChanges`, `testRdpActualSizeNeverResizesTheRemote` (Low resolution with Actual size, then Smart sizing and back) and `testRdpFixedAndMatchDisplayNeverAsk`; the existing size tests now record `SizeRequest`s.

Apply:

```diff
diff --git a/app/Halo/Graphics/GraphicalController.swift b/app/Halo/Graphics/GraphicalController.swift
index 53ccaa0..9a4b4de 100644
--- a/app/Halo/Graphics/GraphicalController.swift
+++ b/app/Halo/Graphics/GraphicalController.swift
@@ -37,7 +37,7 @@ final class GraphicalController {
     private var throttle = PointerThrottle()
     private var needsDraw = true
     private var resizeTask: Task<Void, Never>?
-    private(set) var lastRequestedSize: PixelPoint?
+    private(set) var lastRequestedSize: SizeRequest?
     private var askedFirstSize = false
 
     /// The view has the keyboard: it's first responder (and, on the Mac, its window is key).
@@ -62,8 +62,10 @@ final class GraphicalController {
 
     /// Keyboard and pointer input for the session.
     var onInput: ((InputEvent) -> Void)?
-    /// Asks the remote desktop for a size in pixels.
-    var onRequestSize: ((UInt32, UInt32) -> Void)?
+    /// Asks the remote desktop for a size in pixels, and Windows for a scale (RDP).
+    var onRequestSize: ((SizeRequest) -> Void)?
+    /// Where the view is: its size, its screen's and pixels per point. Tests swap in their own.
+    var space: @MainActor () -> DisplaySpace = { DisplaySpace(view: .zero, screen: .zero, pointScale: 1) }
     /// Text for the remote clipboard.
     var onClipboard: ((String) -> Void)?
     /// Keys started going to the remote (the Mac shows how to get them back).
@@ -95,6 +97,7 @@ final class GraphicalController {
         view = MetalSessionView(device: renderer?.device)
         geometry.mode = settings.scaling
         geometry.view = view.drawableSize
+        space = { [weak view] in view?.space ?? DisplaySpace(view: .zero, screen: .zero, pointScale: 1) }
         view.onTick = { [weak self] now in self?.tick(now: now) }
         view.onDraw = { [weak self] view in self?.draw(in: view) }
         view.onResize = { [weak self] size in self?.viewResized(pixels: size) }
@@ -152,6 +155,17 @@ final class GraphicalController {
         }
     }
 
+    /// RDP: the tab's display scaling. With FitWindow a change asks for the
+    /// new scale at once; otherwise it waits for the next connection.
+    var displayScaling: DisplayScaling {
+        get { settings.rdp?.scaling ?? .auto }
+        set {
+            guard settings.rdp != nil, newValue != settings.rdp?.scaling else { return }
+            settings.rdp?.scaling = newValue
+            requestFittingSize()
+        }
+    }
+
     /// New settings, read again on every connect. The display mode stays as
     /// the user left it.
     func update(settings: GraphicalSettings) {
@@ -279,15 +293,25 @@ final class GraphicalController {
         }
     }
 
-    /// Asks the remote to match the view, when the settings and mode say to
-    /// (`resize_to_window`, Smart sizing, not view-only) and the size is new.
+    /// Asks the remote to match the view, with Smart sizing, when the settings
+    /// say to and the size or scale is new. RDP: FitWindow, at the tab's
+    /// display scaling. VNC: `resize_to_window` and not view-only, at 100%.
+    /// Actual size never resizes the remote.
     private func requestFittingSize() {
-        guard source != nil, settings.resizeToWindow, !settings.viewOnly, geometry.mode == .smartSizing,
-              geometry.view.width >= 1, geometry.view.height >= 1 else { return }
-        let size = PixelPoint(x: UInt32(geometry.view.width.rounded()), y: UInt32(geometry.view.height.rounded()))
-        guard size != lastRequestedSize else { return }
-        lastRequestedSize = size
-        onRequestSize?(size.x, size.y)
+        guard source != nil, geometry.mode == .smartSizing, geometry.view.width >= 1, geometry.view.height >= 1
+        else { return }
+        let request: SizeRequest
+        if let rdp = settings.rdp {
+            guard let asked = rdp.request(view: geometry.view, pointScale: space().pointScale) else { return }
+            request = asked
+        } else {
+            guard settings.resizeToWindow, !settings.viewOnly else { return }
+            request = SizeRequest(width: UInt32(geometry.view.width.rounded()),
+                                  height: UInt32(geometry.view.height.rounded()), scalePercent: 100)
+        }
+        guard request != lastRequestedSize else { return }
+        lastRequestedSize = request
+        onRequestSize?(request)
     }
 
     // MARK: Pointer (positions in view pixels)
diff --git a/app/Halo/Graphics/MetalSessionView.swift b/app/Halo/Graphics/MetalSessionView.swift
index 8cbdc98..208fa64 100644
--- a/app/Halo/Graphics/MetalSessionView.swift
+++ b/app/Halo/Graphics/MetalSessionView.swift
@@ -562,3 +562,29 @@ extension MetalSessionView: MTKViewDelegate {
         onDraw?(self)
     }
 }
+
+extension MetalSessionView {
+    /// The drawable's size once the view is in a window and laid out. Before
+    /// that it's the view's window's content area, or failing that the
+    /// screen's; FitWindow corrects it once the view has a size.
+    var space: DisplaySpace {
+        #if os(macOS)
+        let screen = window?.screen ?? NSScreen.main
+        let scale = window?.backingScaleFactor ?? screen?.backingScaleFactor ?? 1
+        let points = window?.contentLayoutRect.size ?? screen?.visibleFrame.size ?? bounds.size
+        let screenPoints = screen?.frame.size ?? points
+        #else
+        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
+        let scene = window?.windowScene ?? scenes.first { $0.activationState == .foregroundActive } ?? scenes.first
+        let screen = scene?.screen
+        let scale = screen?.scale ?? max(traitCollection.displayScale, 1)
+        let points = scene?.keyWindow?.bounds.size ?? screen?.bounds.size ?? bounds.size
+        let screenPoints = screen?.bounds.size ?? points
+        #endif
+        let laidOut = window != nil && drawableSize.width >= 1 && drawableSize.height >= 1
+        return DisplaySpace(
+            view: laidOut ? drawableSize : CGSize(width: points.width * scale, height: points.height * scale),
+            screen: CGSize(width: screenPoints.width * scale, height: screenPoints.height * scale),
+            pointScale: scale)
+    }
+}
diff --git a/app/Halo/Sessions/SessionTab.swift b/app/Halo/Sessions/SessionTab.swift
index cc1bb0e..a0a5bd2 100644
--- a/app/Halo/Sessions/SessionTab.swift
+++ b/app/Halo/Sessions/SessionTab.swift
@@ -97,8 +97,8 @@ final class SessionTab: Identifiable {
         let graphics = GraphicalController(settings: settings)
         self.graphics = graphics
         graphics.onInput = { [weak self] event in self?.graphical?.input(event: event) }
-        graphics.onRequestSize = { [weak self] w, h in
-            self?.graphical?.requestSize(width: w, height: h, scalePercent: 100)
+        graphics.onRequestSize = { [weak self] size in
+            self?.graphical?.requestSize(width: size.width, height: size.height, scalePercent: size.scalePercent)
         }
         graphics.onClipboard = { [weak self] text in self?.graphical?.sendClipboard(text: text) }
         graphics.onCaptureStarted = { [weak self] in self?.keyboardHint = true }
diff --git a/app/HaloTests/GraphicalControllerTests.swift b/app/HaloTests/GraphicalControllerTests.swift
index a5128ba..2fffdd9 100644
--- a/app/HaloTests/GraphicalControllerTests.swift
+++ b/app/HaloTests/GraphicalControllerTests.swift
@@ -4,12 +4,13 @@ import XCTest
 @MainActor
 final class GraphicalControllerTests: XCTestCase {
     private var inputs: [InputEvent] = []
-    private var sizes: [PixelPoint] = []
+    private var requests: [SizeRequest] = []
+    private var sizes: [PixelPoint] { requests.map { PixelPoint(x: $0.width, y: $0.height) } }
 
     private func controller(_ settings: GraphicalSettings = .standard) -> GraphicalController {
         let c = GraphicalController(settings: settings)
         c.onInput = { [weak self] in self?.inputs.append($0) }
-        c.onRequestSize = { [weak self] w, h in self?.sizes.append(PixelPoint(x: w, y: h)) }
+        c.onRequestSize = { [weak self] in self?.requests.append($0) }
         return c
     }
 
@@ -64,6 +65,71 @@ final class GraphicalControllerTests: XCTestCase {
         XCTAssertEqual(sizes, [PixelPoint(x: 900, y: 700)])
     }
 
+    func testRdpFitWindowAsksWithTheScaleWhenEitherChanges() async {
+        var settings = GraphicalSettings.standard
+        settings.rdp = RdpDisplay()
+        let c = controller(settings)
+        c.space = { DisplaySpace(view: .zero, screen: .zero, pointScale: 2) }
+        c.viewResized(pixels: CGSize(width: 1600, height: 1000))
+        c.attach(TestFramebuffer(width: 4, height: 4))
+        c.desktopResized(width: 1024, height: 768)
+        XCTAssertEqual(requests, [SizeRequest(width: 1600, height: 1000, scalePercent: 200)], "Auto: the screen's scale")
+        c.displayScaling = .percent(150)
+        XCTAssertEqual(requests.last, SizeRequest(width: 1600, height: 1000, scalePercent: 150), "a new scale goes at once")
+        c.displayScaling = .percent(150)
+        XCTAssertEqual(requests.count, 2, "the same size and scale aren't asked twice")
+        c.displayScaling = .lowResolution
+        XCTAssertEqual(requests.last, SizeRequest(width: 800, height: 500, scalePercent: 100), "points at 100%")
+        c.viewResized(pixels: CGSize(width: 1200, height: 1000))
+        await settle()
+        XCTAssertEqual(requests.last, SizeRequest(width: 600, height: 500, scalePercent: 100), "the view's points")
+        XCTAssertEqual(requests.count, 4)
+    }
+
+    /// As for VNC, only Smart sizing resizes the remote: Actual size keeps the
+    /// last size, so Low resolution never shrinks the desktop to a quarter.
+    func testRdpActualSizeNeverResizesTheRemote() async {
+        var settings = GraphicalSettings.standard
+        settings.scaling = .actualSize
+        settings.rdp = RdpDisplay(scaling: .lowResolution)
+        let c = controller(settings)
+        c.space = { DisplaySpace(view: .zero, screen: .zero, pointScale: 2) }
+        c.attach(TestFramebuffer(width: 4, height: 4))
+        c.viewResized(pixels: CGSize(width: 1600, height: 1000))
+        c.desktopResized(width: 1600, height: 1000)
+        c.displayScaling = .percent(200)
+        c.displayScaling = .lowResolution
+        await settle()
+        XCTAssertTrue(requests.isEmpty, "Actual size: no size or scale is asked for")
+        XCTAssertEqual(c.geometry.desktop, CGSize(width: 1600, height: 1000))
+        // Smart sizing asks at once, at the tab's scaling; Actual size again stops it.
+        c.mode = .smartSizing
+        XCTAssertEqual(requests, [SizeRequest(width: 800, height: 500, scalePercent: 100)])
+        c.mode = .actualSize
+        c.viewResized(pixels: CGSize(width: 1200, height: 900))
+        c.displayScaling = .auto
+        await settle()
+        XCTAssertEqual(requests.count, 1)
+    }
+
+    func testRdpFixedAndMatchDisplayNeverAsk() async {
+        for resolution in [RdpResolution.matchDisplay, .fixed(width: 1280, height: 720)] {
+            var settings = GraphicalSettings.standard
+            settings.rdp = RdpDisplay(resolution: resolution)
+            let c = controller(settings)
+            c.attach(TestFramebuffer(width: 4, height: 4))
+            c.viewResized(pixels: CGSize(width: 900, height: 700))
+            c.desktopResized(width: 1024, height: 768)
+            c.displayScaling = .percent(200)
+            XCTAssertEqual(c.displayScaling, .percent(200), "kept for the next connection")
+            await settle()
+            XCTAssertTrue(requests.isEmpty, "\(resolution)")
+        }
+        let vnc = controller()
+        vnc.displayScaling = .percent(200)
+        XCTAssertEqual(vnc.displayScaling, .auto, "VNC has no display scaling")
+    }
+
     func testPointerInputIsMappedLimitedAndOrdered() {
         let c = controller()
         c.attach(TestFramebuffer(width: 4, height: 4))
```

- [ ] **Step 2: Run the app gate.** Expected: both builds clean; macOS unit tests **129**.

- [ ] **Step 3: Commit.**

```bash
git add app
git commit -m "feat(app): size requests carry a scale; RDP follows the view only for FitWindow with Smart sizing"
```

---

### Task 3: The certificate prompt

**Files:**
- Create: `app/Halo/Sessions/CertificateDetails.swift`
- Modify: `app/Halo/Sessions/TabPhase.swift`, `app/Halo/Sessions/SessionTab.swift`, `app/Halo/Sessions/SessionPromptSheet.swift`, `app/Halo/Sessions/SessionContentView.swift`
- Test: `app/HaloTests/SessionModelTests.swift`

**Interfaces:**
- **Consumes:** `SessionEvent.certificatePrompt(promptId:host:port:sha256:subject:issuer:notBeforeMs:notAfterMs:trustedBySystem:nameMatches:kind:)` and `CertificateKind { new, changed(oldSha256:oldNotAfterMs:) }` (E1).
- **Produces:**
  - `struct CertificateDetails: Equatable` with the event's fields (`notBefore`, `notAfter` as `Date`), `isChanged`, `commonName`, `static let renewalWindow` (30 days) and `wording(now:locale:timeZone:) -> CertificateWording`.
  - `struct CertificateWording: Equatable` with `title`, `headline`, `warning`, `previous`, `previousExpiry`, `server`, `validity`, `authority`, `name`.
  - `TabPrompt.certificate(promptId:details:)`, answered by `SessionTab.answerTrust(_:)`; `CertificatePromptView` (accessibility ids `certificateConnect`, `certificateCancel`, `certificateFingerprint`, `certificateWarning`, `certificateAuthority`, `certificatePrevious`). Changed: Return and Escape cancel, and a "Previous certificate" section shows the old fingerprint and expiry.
  - `CloseReason.message(host:certificates:)`: with `certificates` (RDP tabs), "Not connected: the certificate wasn't trusted." and "The certificate changed. Reconnect to check the new one."

- [ ] **Step 1: The certificate's details and wording.** Create `app/Halo/Sessions/CertificateDetails.swift`:

```swift
import Foundation

/// An RDP server's TLS certificate, as its prompt shows it (spec §5).
struct CertificateDetails: Equatable {
    var host: String
    var port: UInt16
    /// SHA-256 of the certificate, as uppercase hex pairs separated by colons.
    var sha256: String
    var subject: String
    var issuer: String
    var notBefore: Date
    var notAfter: Date
    /// The system's certificate authorities trust it (information only).
    var trustedBySystem: Bool
    /// It names the address typed into Halo.
    var nameMatches: Bool
    var kind: CertificateKind

    init(host: String, port: UInt16, sha256: String, subject: String, issuer: String, notBeforeMs: Int64,
         notAfterMs: Int64, trustedBySystem: Bool, nameMatches: Bool, kind: CertificateKind) {
        self.host = host
        self.port = port
        self.sha256 = sha256
        self.subject = subject
        self.issuer = issuer
        notBefore = Date(timeIntervalSince1970: TimeInterval(notBeforeMs) / 1000)
        notAfter = Date(timeIntervalSince1970: TimeInterval(notAfterMs) / 1000)
        self.trustedBySystem = trustedBySystem
        self.nameMatches = nameMatches
        self.kind = kind
    }

    var isChanged: Bool {
        if case .changed = kind { return true }
        return false
    }

    /// A changed certificate this close to its predecessor's expiry is most
    /// likely Windows renewing its own.
    static let renewalWindow: TimeInterval = 30 * 24 * 60 * 60

    /// The subject's common name ("PC01" in "CN=PC01"), else the whole subject.
    var commonName: String {
        subject.split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .first { $0.hasPrefix("CN=") }
            .map { String($0.dropFirst(3)) } ?? subject
    }

    /// What the prompt says. `now` decides the expiry hint; dates are shown
    /// in `locale` and `timeZone`.
    func wording(now: Date, locale: Locale = .current, timeZone: TimeZone = .current) -> CertificateWording {
        let style = Date.FormatStyle(date: .long, time: .omitted, locale: locale, timeZone: timeZone)
        var warning: String?
        var previous: String?
        var previousExpiry: String?
        switch kind {
        case .new:
            break
        case .changed(let oldSha256, let oldNotAfterMs):
            previous = oldSha256
            // A pin without an expiry (0) gets no hint.
            let oldExpiry = oldNotAfterMs > 0 ? Date(timeIntervalSince1970: TimeInterval(oldNotAfterMs) / 1000) : nil
            previousExpiry = oldExpiry?.formatted(style)
            if let oldExpiry, oldExpiry.timeIntervalSince(now) <= Self.renewalWindow {
                let verb = oldExpiry <= now ? "expired" : "expires"
                warning = "The previous certificate \(verb) on \(oldExpiry.formatted(style)). Windows renews its "
                    + "own certificate, so this is expected if nothing else changed."
            } else {
                warning = "This could mean someone is intercepting the connection."
            }
        }
        return CertificateWording(
            title: isChanged ? "Certificate Changed" : "Trust This Computer?",
            headline: isChanged
                ? "The certificate for \(host) has changed."
                : "Halo hasn't seen this computer's certificate before.",
            warning: warning,
            previous: previous,
            previousExpiry: previousExpiry,
            server: port == 3389 ? host : "\(host):\(port)",
            validity: "\(notBefore.formatted(style)) to \(notAfter.formatted(style))",
            authority: trustedBySystem
                ? "Issued by an authority this device trusts"
                : "Self-signed, or not trusted by this device",
            name: nameMatches
                ? nil
                : "It's issued to \(commonName), not \(host). Windows names its certificate after the computer, "
                    + "so this is usual.")
    }
}

/// The certificate prompt's text.
struct CertificateWording: Equatable {
    var title: String
    var headline: String
    /// Changed only: the expiry hint, or the warning about interception.
    var warning: String?
    /// Changed only: the pinned certificate's fingerprint, and its expiry when known.
    var previous: String?
    var previousExpiry: String?
    var server: String
    var validity: String
    var authority: String
    /// Set when the certificate names something other than the host typed into Halo.
    var name: String?
}
```

- [ ] **Step 2: The prompt, the sheet, the close messages and the tests.** The tests are `testCertificatePromptWording` (New, both authority lines, a name that doesn't match, Changed with an expired, an expiring, a current and an unknown-expiry predecessor, and the previous fingerprint), `testCertificateClosesSayCertificate` and `testACertificatePromptIsAnsweredAsTrust`.

Apply:

```diff
diff --git a/app/Halo/Sessions/SessionContentView.swift b/app/Halo/Sessions/SessionContentView.swift
index 47fefa8..07437ae 100644
--- a/app/Halo/Sessions/SessionContentView.swift
+++ b/app/Halo/Sessions/SessionContentView.swift
@@ -76,7 +76,8 @@ struct SessionStatusOverlay: View {
                     Button("Cancel") { sessions.close(tab) }
                 }
             case .closed(let reason):
-                Text(reason.message(host: tab.hostName)).multilineTextAlignment(.center)
+                Text(reason.message(host: tab.hostName, certificates: tab.endpointProtocol == .rdp))
+                    .multilineTextAlignment(.center)
                     .accessibilityIdentifier("overlayMessage")
                 HStack {
                     Button("Reconnect") { sessions.connect(tab, library: library) }
diff --git a/app/Halo/Sessions/SessionPromptSheet.swift b/app/Halo/Sessions/SessionPromptSheet.swift
index 4d2a293..51c9283 100644
--- a/app/Halo/Sessions/SessionPromptSheet.swift
+++ b/app/Halo/Sessions/SessionPromptSheet.swift
@@ -19,6 +19,8 @@ struct SessionPromptSheet: View {
                     KbdPromptView(tab: tab, name: name, instructions: instructions, prompts: prompts)
                 case .insecure(_, let host, let port, let kind):
                     InsecurePromptView(tab: tab, host: host, port: port, kind: kind)
+                case .certificate(_, let details):
+                    CertificatePromptView(tab: tab, details: details)
                 }
             }
             .formStyle(.grouped)
@@ -93,6 +95,80 @@ struct TrustPromptView: View {
     }
 }
 
+/// RDP's certificate (spec §5). New asks once, and Connect pins the
+/// certificate. Changed is a hard warning with Cancel as the default, and
+/// Connect replaces the pin.
+struct CertificatePromptView: View {
+    let tab: SessionTab
+    let details: CertificateDetails
+
+    var body: some View {
+        let wording = details.wording(now: .now)
+        Form {
+            Section {
+                if details.isChanged {
+                    Label(wording.headline, systemImage: "exclamationmark.triangle.fill")
+                        .foregroundStyle(.red)
+                        .font(.headline)
+                } else {
+                    Text(wording.headline)
+                }
+                if let warning = wording.warning {
+                    Text(warning).accessibilityIdentifier("certificateWarning")
+                }
+            }
+            Section("Certificate") {
+                LabeledContent("Server", value: wording.server)
+                LabeledContent("Issued to", value: details.subject)
+                LabeledContent("Issued by", value: details.issuer)
+                LabeledContent("Valid", value: wording.validity)
+                LabeledContent("Fingerprint") {
+                    Text(details.sha256).font(.caption.monospaced()).textSelection(.enabled)
+                        .accessibilityIdentifier("certificateFingerprint")
+                }
+                Label(wording.authority, systemImage: details.trustedBySystem ? "checkmark.seal" : "seal")
+                    .accessibilityIdentifier("certificateAuthority")
+                if let name = wording.name {
+                    Text(name).font(.footnote).foregroundStyle(.secondary)
+                }
+            }
+            if let previous = wording.previous {
+                Section("Previous certificate") {
+                    LabeledContent("Fingerprint") {
+                        Text(previous).font(.caption.monospaced()).textSelection(.enabled)
+                            .accessibilityIdentifier("certificatePrevious")
+                    }
+                    if let expiry = wording.previousExpiry {
+                        LabeledContent("Valid until", value: expiry)
+                    }
+                }
+            }
+        }
+        .navigationTitle(wording.title)
+        .background {
+            // Changed: Return cancels (below), and Escape still does.
+            if details.isChanged {
+                Button("Cancel") { tab.answerTrust(false) }
+                    .keyboardShortcut(.cancelAction)
+                    .opacity(0)
+                    .accessibilityHidden(true)
+            }
+        }
+        .toolbar {
+            ToolbarItem(placement: .cancellationAction) {
+                Button("Cancel") { tab.answerTrust(false) }
+                    // Changed: Return cancels.
+                    .keyboardShortcut(details.isChanged ? .defaultAction : .cancelAction)
+                    .accessibilityIdentifier("certificateCancel")
+            }
+            ToolbarItem(placement: details.isChanged ? .destructiveAction : .confirmationAction) {
+                Button("Connect", role: details.isChanged ? .destructive : nil) { tab.answerTrust(true) }
+                    .accessibilityIdentifier("certificateConnect")
+            }
+        }
+    }
+}
+
 /// "This connection isn't encrypted" (asked once per server) and "doesn't ask
 /// for a password" (asked once per VNC server). Continue is remembered.
 struct InsecurePromptView: View {
diff --git a/app/Halo/Sessions/SessionTab.swift b/app/Halo/Sessions/SessionTab.swift
index a0a5bd2..c50852a 100644
--- a/app/Halo/Sessions/SessionTab.swift
+++ b/app/Halo/Sessions/SessionTab.swift
@@ -169,8 +169,11 @@ final class SessionTab: Identifiable {
             notice = message
         case .insecurePrompt(let id, let host, let port, let kind):
             prompt = .insecure(promptId: id, host: host, port: port, kind: kind)
-        case .certificatePrompt:
-            break // RDP only; Plan E2 adds its sheet, and RDP can't be opened before then.
+        case .certificatePrompt(let id, let host, let port, let sha256, let subject, let issuer, let notBeforeMs,
+                                let notAfterMs, let trustedBySystem, let nameMatches, let kind):
+            prompt = .certificate(promptId: id, details: CertificateDetails(
+                host: host, port: port, sha256: sha256, subject: subject, issuer: issuer, notBeforeMs: notBeforeMs,
+                notAfterMs: notAfterMs, trustedBySystem: trustedBySystem, nameMatches: nameMatches, kind: kind))
         case .desktopResized(let width, let height):
             graphics?.desktopResized(width: width, height: height)
         case .cursor(let width, let height, let hotspotX, let hotspotY, let rgba):
@@ -190,11 +193,12 @@ final class SessionTab: Identifiable {
         }
     }
 
-    /// Answers a host-key or insecure-connection prompt.
+    /// Answers a host-key, insecure-connection or certificate prompt.
     func answerTrust(_ trust: Bool) {
         let id: UInt64
         switch prompt {
-        case .trust(let promptId, _, _, _, _, _)?, .insecure(let promptId, _, _, _)?: id = promptId
+        case .trust(let promptId, _, _, _, _, _)?, .insecure(let promptId, _, _, _)?,
+             .certificate(let promptId, _)?: id = promptId
         default: return
         }
         prompt = nil
diff --git a/app/Halo/Sessions/TabPhase.swift b/app/Halo/Sessions/TabPhase.swift
index ca6a2a7..914fd5d 100644
--- a/app/Halo/Sessions/TabPhase.swift
+++ b/app/Halo/Sessions/TabPhase.swift
@@ -64,11 +64,13 @@ enum TabPrompt: Equatable, Identifiable {
     case kbd(promptId: UInt64, name: String, instructions: String, prompts: [KbdQuestion])
     /// VNC and Screen Sharing: go ahead unencrypted, or without a password?
     case insecure(promptId: UInt64, host: String, port: UInt16, kind: InsecureKind)
+    /// RDP: trust this certificate (new, or changed since it was pinned)?
+    case certificate(promptId: UInt64, details: CertificateDetails)
 
     var id: UInt64 {
         switch self {
         case .trust(let id, _, _, _, _, _), .credential(let id, _, _, _, _, _), .kbd(let id, _, _, _),
-             .insecure(let id, _, _, _): id
+             .insecure(let id, _, _, _), .certificate(let id, _): id
         }
     }
 }
@@ -99,7 +101,8 @@ extension InsecureKind {
 
 extension CloseReason {
     /// A plain-language sentence for the closed overlay (spec §8).
-    func message(host: String) -> String {
+    /// `certificates`: the server proves itself with a certificate (RDP), not a host key.
+    func message(host: String, certificates: Bool = false) -> String {
         switch self {
         case .network(let kind):
             switch kind {
@@ -110,7 +113,15 @@ extension CloseReason {
             }
         case .authFailed(let message):
             if let message { "Sign-in to \(host) failed: \(message)" } else { "Sign-in to \(host) failed." }
-        case .trustRejected, .hostKeyChanged: "Not connected: the host key wasn't trusted."
+        case .trustRejected:
+            if certificates { "Not connected: the certificate wasn't trusted." } else {
+                "Not connected: the host key wasn't trusted."
+            }
+        case .hostKeyChanged:
+            // Only an automatic reconnect ends this way; Reconnect asks about the new certificate.
+            if certificates { "The certificate changed. Reconnect to check the new one." } else {
+                "Not connected: the host key wasn't trusted."
+            }
         case .unsupported(let what): "\(host) needs something Halo doesn't support yet: \(what)"
         case .remoteClosed(let status, let message):
             if let message {
diff --git a/app/HaloTests/SessionModelTests.swift b/app/HaloTests/SessionModelTests.swift
index f86444c..0bd767e 100644
--- a/app/HaloTests/SessionModelTests.swift
+++ b/app/HaloTests/SessionModelTests.swift
@@ -88,4 +88,81 @@ final class SessionModelTests: XCTestCase {
         try Data("garbage".utf8).write(to: url)
         XCTAssertNil(TabsFile.load(from: url))
     }
+
+    private static func certificate(trusted: Bool = false, nameMatches: Bool = true,
+                                    kind: CertificateKind = .new) -> CertificateDetails {
+        CertificateDetails(host: "pc01.local", port: 3389, sha256: "AB:CD", subject: "CN=PC01", issuer: "CN=PC01",
+                           notBeforeMs: 1_790_812_800_000, notAfterMs: 1_806_537_600_000, trustedBySystem: trusted,
+                           nameMatches: nameMatches, kind: kind)
+    }
+
+    /// Spec §5's wording, with dates in a fixed locale and time zone.
+    func testCertificatePromptWording() {
+        let now = Date(timeIntervalSince1970: 1_793_188_800) // 2026-10-28 12:00 UTC
+        func wording(_ details: CertificateDetails) -> CertificateWording {
+            details.wording(now: now, locale: Locale(identifier: "en_US"), timeZone: TimeZone(identifier: "UTC")!)
+        }
+        let new = wording(Self.certificate())
+        XCTAssertEqual(new.title, "Trust This Computer?")
+        XCTAssertEqual(new.headline, "Halo hasn't seen this computer's certificate before.")
+        XCTAssertNil(new.warning)
+        XCTAssertEqual(new.server, "pc01.local")
+        XCTAssertEqual(new.validity, "October 1, 2026 to April 1, 2027")
+        XCTAssertEqual(new.authority, "Self-signed, or not trusted by this device")
+        XCTAssertNil(new.name)
+        XCTAssertEqual(wording(Self.certificate(trusted: true)).authority, "Issued by an authority this device trusts")
+        XCTAssertEqual(wording(Self.certificate(nameMatches: false)).name,
+                       "It's issued to PC01, not pc01.local. Windows names its certificate after the computer, "
+                           + "so this is usual.")
+
+        let expired = wording(Self.certificate(kind: .changed(oldSha256: "EF", oldNotAfterMs: 1_792_454_400_000)))
+        XCTAssertEqual(expired.title, "Certificate Changed")
+        XCTAssertEqual(expired.headline, "The certificate for pc01.local has changed.")
+        XCTAssertEqual(expired.warning, "The previous certificate expired on October 20, 2026. Windows renews its "
+                           + "own certificate, so this is expected if nothing else changed.")
+        XCTAssertEqual(expired.previous, "EF")
+        XCTAssertEqual(expired.previousExpiry, "October 20, 2026")
+        XCTAssertNil(new.previous)
+        XCTAssertNil(new.previousExpiry)
+        let expiring = wording(Self.certificate(kind: .changed(oldSha256: "EF", oldNotAfterMs: 1_794_700_800_000)))
+        XCTAssertEqual(expiring.warning, "The previous certificate expires on November 15, 2026. Windows renews its "
+                           + "own certificate, so this is expected if nothing else changed.", "within 30 days")
+        let early = wording(Self.certificate(kind: .changed(oldSha256: "EF", oldNotAfterMs: 1_803_859_200_000)))
+        XCTAssertEqual(early.warning, "This could mean someone is intercepting the connection.")
+        let unknown = wording(Self.certificate(kind: .changed(oldSha256: "EF", oldNotAfterMs: 0)))
+        XCTAssertEqual(unknown.warning, "This could mean someone is intercepting the connection.",
+                       "no expiry known: no hint")
+        XCTAssertEqual(unknown.previous, "EF")
+        XCTAssertNil(unknown.previousExpiry)
+
+        var other = Self.certificate()
+        other.port = 3390
+        XCTAssertEqual(wording(other).server, "pc01.local:3390")
+        other.subject = "O=Example, CN=pc01.example.com"
+        XCTAssertEqual(other.commonName, "pc01.example.com")
+        other.subject = "O=Example"
+        XCTAssertEqual(other.commonName, "O=Example", "no common name: the whole subject")
+    }
+
+    func testCertificateClosesSayCertificate() {
+        XCTAssertEqual(CloseReason.trustRejected.message(host: "pc01", certificates: true),
+                       "Not connected: the certificate wasn't trusted.")
+        XCTAssertEqual(CloseReason.hostKeyChanged.message(host: "pc01", certificates: true),
+                       "The certificate changed. Reconnect to check the new one.")
+        XCTAssertEqual(CloseReason.hostKeyChanged.message(host: "db01"), "Not connected: the host key wasn't trusted.")
+    }
+
+    @MainActor
+    func testACertificatePromptIsAnsweredAsTrust() {
+        let tab = SessionTab(hostId: "h", endpointId: "e", hostName: "pc01", graphical: .rdp, settings: .standard)
+        XCTAssertEqual(tab.title, "pc01 · Remote Desktop")
+        tab.apply(.certificatePrompt(promptId: 7, host: "pc01.local", port: 3389, sha256: "AB:CD", subject: "CN=PC01",
+                                     issuer: "CN=PC01", notBeforeMs: 1_790_812_800_000,
+                                     notAfterMs: 1_806_537_600_000, trustedBySystem: false, nameMatches: true,
+                                     kind: .new))
+        XCTAssertEqual(tab.prompt, .certificate(promptId: 7, details: Self.certificate()))
+        XCTAssertEqual(tab.prompt?.id, 7)
+        tab.answerTrust(true)
+        XCTAssertNil(tab.prompt)
+    }
 }
```

- [ ] **Step 3: Run the app gate.** Expected: both builds clean; macOS unit tests **132**.

- [ ] **Step 4: Commit.**

```bash
git add app
git commit -m "feat(app): the certificate prompt sheet, and certificate wording when a session closes"
```

---

### Task 4: Remote Desktop tabs

**Files:**
- Modify: `app/Halo/Sessions/SessionStore.swift`, `app/Halo/Sessions/SessionTab.swift`, `app/Halo/Sessions/SessionPromptSheet.swift`, `app/Halo/Sessions/ConnectActions.swift`, `app/Halo/Graphics/GraphicalController.swift`
- Test: `app/HaloTests/SessionStoreTests.swift`, `app/HaloTests/GraphicalControllerTests.swift`

**Interfaces:**
- **Consumes:** Tasks 1–3; `HaloCore.openGraphical(endpointId:view:)` (E1).
- **Produces:**
  - `SessionStore.canConnect(_:)` true for every protocol; `isGraphical(_:)` includes `.rdp`.
  - `SessionStore.connect`: an RDP tab whose view has no layout yet shows "Connecting…" and waits up to `SessionStore.layoutWait` (`Duration`, 1 s) in `SessionTab.pendingConnect` (cancelled by `detach`), then opens. VNC, Screen Sharing, SSH and laid-out RDP tabs open at once.
  - `static SessionStore.graphicalOpen(settings:space:hardwareKeyboard:) -> GraphicalOpen`: RDP's first size, scale and keyboard tag from the settings (with the tab's display scaling) and `graphics.space()`; `.ignored` for VNC and Screen Sharing.
  - `GraphicalController.hasLayout` (set by the first non-empty `viewResized`) and `waitForLayout(limit:) async -> Bool`.
  - `SessionTab.displayScaling: DisplayScaling` (from `rdp.dpi_scale` when the tab is made; pushes to the controller).
  - The credential prompt's user-name field hints "DOMAIN\user or user@domain" on RDP tabs.

- [ ] **Step 1: Connecting, and the tests.** `testARemoteDesktopTabConnectsWithItsSettings` replaces `testRemoteDesktopDoesntConnectYet` (it also covers the fallback after the wait); the new tests are `testARemoteDesktopTabWaitsForItsViewBeforeConnecting`, `testTheGraphicalOpenFollowsTheSettings` (FitWindow, MatchDisplay and Fixed with Auto, n% and Low resolution, and the keyboard tag) and `testWaitingForLayoutEndsWithTheFirstSizeOrTheLimit`.

Apply:

```diff
diff --git a/app/Halo/Graphics/GraphicalController.swift b/app/Halo/Graphics/GraphicalController.swift
index 9a4b4de..1b001e5 100644
--- a/app/Halo/Graphics/GraphicalController.swift
+++ b/app/Halo/Graphics/GraphicalController.swift
@@ -38,6 +38,8 @@ final class GraphicalController {
     private var needsDraw = true
     private var resizeTask: Task<Void, Never>?
     private(set) var lastRequestedSize: SizeRequest?
+    /// Layout has given the view a size (RDP's first size waits for it).
+    private(set) var hasLayout = false
     private var askedFirstSize = false
 
     /// The view has the keyboard: it's first responder (and, on the Mac, its window is key).
@@ -282,6 +284,7 @@ final class GraphicalController {
     // MARK: Size
 
     func viewResized(pixels: CGSize) {
+        if pixels.width >= 1 && pixels.height >= 1 { hasLayout = true }
         geometry.view = pixels
         geometry.settle()
         needsDraw = true
@@ -293,6 +296,15 @@ final class GraphicalController {
         }
     }
 
+    /// Waits until layout gives the view a size, at most `limit`. True if it did.
+    func waitForLayout(limit: Duration) async -> Bool {
+        let deadline = ContinuousClock.now + limit
+        while !hasLayout, ContinuousClock.now < deadline, !Task.isCancelled {
+            try? await Task.sleep(for: .milliseconds(20))
+        }
+        return hasLayout
+    }
+
     /// Asks the remote to match the view, with Smart sizing, when the settings
     /// say to and the size or scale is new. RDP: FitWindow, at the tab's
     /// display scaling. VNC: `resize_to_window` and not view-only, at 100%.
diff --git a/app/Halo/Sessions/ConnectActions.swift b/app/Halo/Sessions/ConnectActions.swift
index 151e346..64c776e 100644
--- a/app/Halo/Sessions/ConnectActions.swift
+++ b/app/Halo/Sessions/ConnectActions.swift
@@ -30,8 +30,8 @@ extension SessionStore {
     }
 }
 
-/// iPhone tree row for a computer: a tap connects its default connection (Remote
-/// Desktop ones open their settings for now), swiping offers Edit.
+/// iPhone tree row for a computer: a tap connects its default connection,
+/// swiping offers Edit. One without connections opens its settings.
 struct CompactHostRow: View {
     @Environment(LibraryStore.self) private var library
     @Environment(SessionStore.self) private var sessions
diff --git a/app/Halo/Sessions/SessionPromptSheet.swift b/app/Halo/Sessions/SessionPromptSheet.swift
index 51c9283..07fd992 100644
--- a/app/Halo/Sessions/SessionPromptSheet.swift
+++ b/app/Halo/Sessions/SessionPromptSheet.swift
@@ -244,7 +244,7 @@ struct CredentialPromptView: View {
             Section {
                 switch kind {
                 case .usernamePassword:
-                    TextField("User name", text: $username)
+                    TextField("User name", text: $username, prompt: userHint)
                         .autocorrectionDisabled()
                         #if os(iOS)
                         .textInputAutocapitalization(.never)
@@ -288,6 +288,11 @@ struct CredentialPromptView: View {
         }
     }
 
+    /// RDP takes Windows' forms of a user name (spec §4).
+    private var userHint: Text? {
+        tab.endpointProtocol == .rdp ? Text(verbatim: "DOMAIN\\user or user@domain") : nil
+    }
+
     private var saveLabel: String {
         if isPassphrase { return "Save passphrase" }
         if savingReplaces { return "Update saved password" }
diff --git a/app/Halo/Sessions/SessionStore.swift b/app/Halo/Sessions/SessionStore.swift
index df71270..09894ec 100644
--- a/app/Halo/Sessions/SessionStore.swift
+++ b/app/Halo/Sessions/SessionStore.swift
@@ -75,10 +75,10 @@ final class SessionStore {
         row.endpoints.first(where: \.isDefault) ?? row.endpoints.first
     }
 
-    /// SSH, VNC and Screen Sharing connect; Remote Desktop comes later.
-    static func canConnect(_ endpoint: EndpointRow) -> Bool { endpoint.protocol != .rdp }
+    /// Every protocol connects: SSH, Remote Desktop, VNC and Screen Sharing.
+    static func canConnect(_ endpoint: EndpointRow) -> Bool { true }
 
-    static func isGraphical(_ tag: ProtocolTag) -> Bool { tag == .vnc || tag == .screenSharing }
+    static func isGraphical(_ tag: ProtocolTag) -> Bool { tag == .rdp || tag == .vnc || tag == .screenSharing }
 
     /// Opens a connection: focuses its existing tab unless `newTab`, else adds one and connects.
     func open(host: NodeRow, endpoint: EndpointRow, library: LibraryStore, newTab: Bool = false) {
@@ -101,17 +101,48 @@ final class SessionStore {
     }
 
     /// Starts a new session for the tab (Connect, Reconnect). Its scrollback or last frame stays.
+    /// An RDP tab whose view hasn't been laid out yet (it has just opened)
+    /// waits for its size, at most `layoutWait`, so the desktop starts at it.
     func connect(_ tab: SessionTab, library: LibraryStore) {
         if let row = library.row(tab.hostId) { tab.hostName = row.name }
+        guard tab.endpointProtocol == .rdp, let graphics = tab.graphics, !graphics.hasLayout else {
+            return openSession(tab, library: library)
+        }
+        tab.detach()
+        tab.prompt = nil
+        tab.phase = .connecting
+        let wait = layoutWait
+        tab.pendingConnect = Task { [weak self, weak tab, weak library] in
+            _ = await graphics.waitForLayout(limit: wait)
+            guard let self, let tab, let library, !Task.isCancelled else { return }
+            self.openSession(tab, library: library)
+        }
+    }
+
+    /// RDP: how long a connecting tab waits for its view's first layout before
+    /// it falls back to its window's or the screen's size.
+    var layoutWait: Duration = .seconds(1)
+
+    /// What `openGraphical` is given: RDP's first size, scale and keyboard
+    /// layout from its settings and where the view is. VNC and Screen Sharing ignore it.
+    static func graphicalOpen(settings: GraphicalSettings, space: DisplaySpace,
+                              hardwareKeyboard: () -> String) -> GraphicalOpen {
+        guard let rdp = settings.rdp else { return .ignored }
+        let keyboard = KeyboardLayout.tag(setting: settings.keyboardLayout, hardware: hardwareKeyboard)
+        return GraphicalOpen(rdp: rdp, space: space, keyboardLayout: keyboard)
+    }
+
+    private func openSession(_ tab: SessionTab, library: LibraryStore) {
         let model = library.inspector(.endpoint(host: tab.hostId, endpoint: tab.endpointId))
         do {
             if let graphics = tab.graphics {
-                let settings = GraphicalSettings(model: model)
+                var settings = GraphicalSettings(model: model)
+                // The display scaling stays as the user left it, as the display mode does.
+                settings.rdp?.scaling = tab.displayScaling
                 graphics.update(settings: settings)
                 tab.viewOnly = settings.viewOnly
                 tab.sendsClipboard = settings.clipboard
-                // VNC and Screen Sharing ignore the view; Plan E2 fills it in for RDP.
-                let view = GraphicalOpen(width: 0, height: 0, scalePercent: 100, keyboardLayout: "")
+                let view = Self.graphicalOpen(settings: settings, space: graphics.space()) { KeyboardLayout.hardware }
                 tab.attach(.graphical(try core.openGraphical(endpointId: tab.endpointId, view: view)))
             } else if let terminal = tab.terminal {
                 terminal.update(appearance: TerminalAppearance(model: model))
diff --git a/app/Halo/Sessions/SessionTab.swift b/app/Halo/Sessions/SessionTab.swift
index c50852a..cea5026 100644
--- a/app/Halo/Sessions/SessionTab.swift
+++ b/app/Halo/Sessions/SessionTab.swift
@@ -32,6 +32,11 @@ final class SessionTab: Identifiable {
     var viewOnly = false
     /// Graphical tabs: the connection's clipboard setting (Paste to Remote shows when on).
     var sendsClipboard = true
+    /// RDP tabs: Windows' display scaling (the toolbar changes it; with
+    /// FitWindow it applies at once, otherwise on the next connection).
+    var displayScaling: DisplayScaling = .auto {
+        didSet { graphics?.displayScaling = displayScaling }
+    }
     /// Graphical tabs on iPhone and iPad: trackpad or direct touch (the toolbar switches it).
     var touchMode: TouchMode = .trackpad {
         didSet { graphics?.touchMode = touchMode }
@@ -43,10 +48,12 @@ final class SessionTab: Identifiable {
 
     /// SSH tabs.
     @ObservationIgnored let terminal: TerminalController?
-    /// VNC and Screen Sharing tabs.
+    /// Remote Desktop, VNC and Screen Sharing tabs.
     @ObservationIgnored let graphics: GraphicalController?
     @ObservationIgnored private(set) var session: TabSession?
     @ObservationIgnored private var pump: Task<Void, Never>?
+    /// RDP: a connect waiting for the view's first layout (the store starts it).
+    @ObservationIgnored var pendingConnect: Task<Void, Never>?
     /// The store decides whether a bell marks the tab (only when it isn't selected).
     @ObservationIgnored var onBell: (() -> Void)?
     /// Whether the tab is the one on screen (iOS takes the remote's clipboard only then).
@@ -82,7 +89,7 @@ final class SessionTab: Identifiable {
         terminal.onBell = { [weak self] in self?.onBell?() }
     }
 
-    /// A remote desktop tab (VNC or Screen Sharing).
+    /// A remote screen tab (Remote Desktop, VNC or Screen Sharing).
     init(hostId: String, endpointId: String, hostName: String, graphical tag: ProtocolTag,
          settings: GraphicalSettings) {
         self.hostId = hostId
@@ -91,6 +98,7 @@ final class SessionTab: Identifiable {
         self.hostName = hostName
         protocolTitle = tag.title
         displayMode = settings.scaling
+        displayScaling = settings.rdp?.scaling ?? .auto
         viewOnly = settings.viewOnly
         sendsClipboard = settings.clipboard
         terminal = nil
@@ -136,6 +144,8 @@ final class SessionTab: Identifiable {
     /// Closes the session (if any) and stops relaying its events. A graphical
     /// tab first finishes its uploads and releases the framebuffer.
     func detach() {
+        pendingConnect?.cancel()
+        pendingConnect = nil
         pump?.cancel()
         pump = nil
         graphics?.detach()
diff --git a/app/HaloTests/GraphicalControllerTests.swift b/app/HaloTests/GraphicalControllerTests.swift
index 2fffdd9..ed197e7 100644
--- a/app/HaloTests/GraphicalControllerTests.swift
+++ b/app/HaloTests/GraphicalControllerTests.swift
@@ -130,6 +130,23 @@ final class GraphicalControllerTests: XCTestCase {
         XCTAssertEqual(vnc.displayScaling, .auto, "VNC has no display scaling")
     }
 
+    func testWaitingForLayoutEndsWithTheFirstSizeOrTheLimit() async {
+        let c = controller()
+        XCTAssertFalse(c.hasLayout)
+        let start = ContinuousClock.now
+        let waiting = Task { await c.waitForLayout(limit: .seconds(10)) }
+        try? await Task.sleep(for: .milliseconds(50))
+        c.viewResized(pixels: .zero)
+        XCTAssertFalse(c.hasLayout, "an empty size isn't a layout")
+        c.viewResized(pixels: CGSize(width: 800, height: 600))
+        let laidOut = await waiting.value
+        XCTAssertTrue(laidOut)
+        XCTAssertLessThan(ContinuousClock.now - start, .seconds(2), "it ends with the layout, not the limit")
+        let alone = controller()
+        let timedOut = await alone.waitForLayout(limit: .milliseconds(100))
+        XCTAssertFalse(timedOut, "no layout: it gives up at the limit")
+    }
+
     func testPointerInputIsMappedLimitedAndOrdered() {
         let c = controller()
         c.attach(TestFramebuffer(width: 4, height: 4))
diff --git a/app/HaloTests/SessionStoreTests.swift b/app/HaloTests/SessionStoreTests.swift
index fb924af..eb01a45 100644
--- a/app/HaloTests/SessionStoreTests.swift
+++ b/app/HaloTests/SessionStoreTests.swift
@@ -69,11 +69,90 @@ final class SessionStoreTests: XCTestCase {
         XCTAssertEqual(f.sessions.selectedId, f.sessions.tabs[1].id)
     }
 
-    func testRemoteDesktopDoesntConnectYet() async throws {
+    func testARemoteDesktopTabConnectsWithItsSettings() async throws {
         let f = try await fixture()
-        let (host, endpoint) = try computer("rdp", port: 3389, protocol: .rdp, in: f)
+        let (host, endpoint) = try computer("pc01", port: 9, protocol: .rdp, in: f)
+        let target = Target.endpoint(host: host.id, endpoint: endpoint.id)
+        f.library.setField(target, key: "rdp.dpi_scale", input: .set(value: .choice(id: "150")))
+        f.library.setField(target, key: "rdp.clipboard", input: .set(value: .bool(value: false)))
+        XCTAssertTrue(SessionStore.canConnect(endpoint))
+        XCTAssertTrue(SessionStore.isGraphical(.rdp))
         f.sessions.open(host: host, endpoint: endpoint, library: f.library)
-        XCTAssertTrue(f.sessions.tabs.isEmpty)
+        let tab = try XCTUnwrap(f.sessions.selected)
+        XCTAssertEqual(tab.title, "pc01 · Remote Desktop")
+        XCTAssertNotNil(tab.graphics)
+        XCTAssertNil(tab.terminal)
+        XCTAssertEqual(tab.displayScaling, .percent(150))
+        XCTAssertEqual(tab.graphics?.displayScaling, .percent(150))
+        XCTAssertFalse(tab.sendsClipboard)
+        XCTAssertFalse(tab.viewOnly)
+        await waitUntil { tab.phase == .closed(.network(kind: .refused)) }
+        XCTAssertEqual(tab.phase, .closed(.network(kind: .refused)))
+
+        // The tab's own choice outlives the setting when it connects again.
+        tab.displayScaling = .lowResolution
+        f.sessions.connect(tab, library: f.library)
+        XCTAssertEqual(tab.graphics?.displayScaling, .lowResolution)
+        await waitUntil { tab.phase == .closed(.network(kind: .refused)) }
+    }
+
+    func testARemoteDesktopTabWaitsForItsViewBeforeConnecting() async throws {
+        let f = try await fixture()
+        f.sessions.layoutWait = .seconds(30)
+        let (host, endpoint) = try computer("pc01", port: 9, protocol: .rdp, in: f)
+        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
+        let tab = try XCTUnwrap(f.sessions.selected)
+        XCTAssertEqual(tab.phase, .connecting)
+        XCTAssertNil(tab.session, "no session before the view has a size")
+        try await Task.sleep(for: .milliseconds(200))
+        XCTAssertNil(tab.session)
+        tab.graphics?.viewResized(pixels: CGSize(width: 1000, height: 700))
+        await waitUntil(5) { tab.phase == .closed(.network(kind: .refused)) }
+        XCTAssertEqual(tab.phase, .closed(.network(kind: .refused)), "it connected once the view had a size")
+        // Now laid out, Reconnect connects at once.
+        f.sessions.connect(tab, library: f.library)
+        XCTAssertNotNil(tab.session)
+        // Closing a tab that's still waiting drops its connect.
+        let (other, rdp) = try computer("pc02", port: 9, protocol: .rdp, in: f)
+        f.sessions.open(host: other, endpoint: rdp, library: f.library)
+        let waiting = try XCTUnwrap(f.sessions.selected)
+        f.sessions.close(waiting)
+        waiting.graphics?.viewResized(pixels: CGSize(width: 1000, height: 700))
+        try await Task.sleep(for: .milliseconds(200))
+        XCTAssertNil(waiting.session)
+        // VNC doesn't wait.
+        let (mac, vnc) = try computer("mac", port: 9, protocol: .vnc, in: f)
+        f.sessions.open(host: mac, endpoint: vnc, library: f.library)
+        XCTAssertNotNil(f.sessions.selected?.session)
+    }
+
+    /// The `GraphicalOpen` a connecting tab sends, for each resolution and scaling.
+    func testTheGraphicalOpenFollowsTheSettings() {
+        let space = DisplaySpace(view: CGSize(width: 2000, height: 1200), screen: CGSize(width: 3024, height: 1964),
+                                 pointScale: 2)
+        func open(_ resolution: RdpResolution, _ scaling: DisplayScaling, layout: String = "auto") -> GraphicalOpen {
+            var settings = GraphicalSettings.standard
+            settings.rdp = RdpDisplay(resolution: resolution, scaling: scaling)
+            settings.keyboardLayout = layout
+            return SessionStore.graphicalOpen(settings: settings, space: space) { "de-CH" }
+        }
+        let fixed = RdpResolution.fixed(width: 1280, height: 720)
+        let cases: [(RdpResolution, DisplayScaling, UInt32, UInt32, UInt32)] = [
+            (.fitWindow, .auto, 2000, 1200, 200), (.fitWindow, .percent(150), 2000, 1200, 150),
+            (.fitWindow, .lowResolution, 1000, 600, 100),
+            (.matchDisplay, .auto, 3024, 1964, 200), (.matchDisplay, .percent(125), 3024, 1964, 125),
+            (.matchDisplay, .lowResolution, 1512, 982, 100),
+            (fixed, .auto, 1280, 720, 100), (fixed, .percent(200), 1280, 720, 200),
+            (fixed, .lowResolution, 1280, 720, 100),
+        ]
+        for (resolution, scaling, width, height, scale) in cases {
+            XCTAssertEqual(open(resolution, scaling),
+                           GraphicalOpen(width: width, height: height, scalePercent: scale, keyboardLayout: "de-CH"),
+                           "\(resolution) \(scaling)")
+        }
+        XCTAssertEqual(open(.fitWindow, .auto, layout: "fr-FR").keyboardLayout, "fr-FR", "the setting, unless auto")
+        XCTAssertEqual(SessionStore.graphicalOpen(settings: .standard, space: space) { "de-CH" }, .ignored,
+                       "VNC and Screen Sharing")
     }
 
     func testAVNCTabAsksAboutEncryptionFirst() async throws {
```

- [ ] **Step 2: Run the app gate.** Expected: both builds clean; macOS unit tests **135** (one test replaced, three added).

- [ ] **Step 3: Commit.**

```bash
git add app
git commit -m "feat(app): Remote Desktop tabs connect once their view has a size, at the size and scale their settings ask for"
```

---

### Task 5: The Display Scaling menu

**Files:**
- Modify: `app/Halo/Graphics/SessionToolbar.swift`, `app/Halo/Graphics/GraphicalSettings.swift`, `app/Halo/Graphics/GraphicalController.swift`, `app/Halo/Sessions/SessionStore.swift`
- Test: `app/HaloTests/GraphicsModelTests.swift`, `app/HaloTests/SessionStoreTests.swift`

**Interfaces:**
- **Consumes:** Tasks 1–4.
- **Produces:**
  - `DisplayScalingMenu` in `SessionToolbarItems` for RDP tabs (accessibility ids `displayScaling`, `saveScalingDefault`), after the display mode menu.
  - `SessionStore.saveDisplayScalingAsDefault(_:library:)`, which writes `rdp.dpi_scale`.
  - `GraphicalSettings.scalingKey(for: .rdp)` is `"rdp.scaling"`, so the display mode menu's Save as Connection Default works for RDP.
  - `GraphicalController.followsView`.

- [ ] **Step 1: The menu, saving, and the tests.** The new test is `testRemoteDesktopScalingAndDisplayModeCanBecomeTheConnectionsDefaults`.

Apply:

```diff
diff --git a/app/Halo/Graphics/GraphicalController.swift b/app/Halo/Graphics/GraphicalController.swift
index 1b001e5..6c3bfd6 100644
--- a/app/Halo/Graphics/GraphicalController.swift
+++ b/app/Halo/Graphics/GraphicalController.swift
@@ -168,6 +168,9 @@ final class GraphicalController {
         }
     }
 
+    /// RDP with FitWindow: the desktop follows the view, so scaling applies at once.
+    var followsView: Bool { settings.rdp?.followsView ?? false }
+
     /// New settings, read again on every connect. The display mode stays as
     /// the user left it.
     func update(settings: GraphicalSettings) {
diff --git a/app/Halo/Graphics/GraphicalSettings.swift b/app/Halo/Graphics/GraphicalSettings.swift
index eefb274..4d1863f 100644
--- a/app/Halo/Graphics/GraphicalSettings.swift
+++ b/app/Halo/Graphics/GraphicalSettings.swift
@@ -53,7 +53,8 @@ struct GraphicalSettings: Equatable {
         switch tag {
         case .vnc: "vnc.scaling"
         case .screenSharing: "screen_sharing.scaling"
-        case .ssh, .rdp: nil
+        case .rdp: "rdp.scaling"
+        case .ssh: nil
         }
     }
 }
diff --git a/app/Halo/Graphics/SessionToolbar.swift b/app/Halo/Graphics/SessionToolbar.swift
index 548ef70..b1e68f8 100644
--- a/app/Halo/Graphics/SessionToolbar.swift
+++ b/app/Halo/Graphics/SessionToolbar.swift
@@ -4,14 +4,15 @@ import AppKit
 #endif
 
 /// The graphical session's controls: display mode (with Save as Connection
-/// Default), Send Keys, Paste to Remote, the keyboard and trackpad/touch
-/// buttons (iOS), full screen and the view-only lock. A view-only session
-/// gets no input controls.
+/// Default), RDP's display scaling, Send Keys, Paste to Remote, the keyboard
+/// and trackpad/touch buttons (iOS), full screen and the view-only lock. A
+/// view-only session gets no input controls.
 struct SessionToolbarItems: View {
     let tab: SessionTab
 
     var body: some View {
         DisplayModeMenu(tab: tab)
+        if tab.endpointProtocol == .rdp { DisplayScalingMenu(tab: tab) }
         if !tab.viewOnly {
             SendKeysMenu(tab: tab)
             if tab.sendsClipboard { PasteToRemoteButton(tab: tab) }
@@ -126,6 +127,43 @@ struct DisplayModeMenu: View {
     }
 }
 
+/// RDP: the scale Windows draws at, or Low resolution. With FitWindow it
+/// applies at once; with Fixed or MatchDisplay on the next connection.
+struct DisplayScalingMenu: View {
+    @Environment(SessionStore.self) private var sessions
+    @Environment(LibraryStore.self) private var library
+    @Bindable var tab: SessionTab
+
+    /// The menu's choices, plus another percentage the connection's setting chose.
+    private var choices: [DisplayScaling] {
+        let menu = DisplayScaling.menu
+        return menu.contains(tab.displayScaling) ? menu : menu + [tab.displayScaling]
+    }
+
+    var body: some View {
+        Menu {
+            Picker("Display Scaling", selection: $tab.displayScaling) {
+                ForEach(choices) { scaling in
+                    Text(scaling.title).tag(scaling)
+                }
+            }
+            .pickerStyle(.inline)
+            // `followsView` isn't observable: it reflects the settings read at the last connect.
+            if tab.graphics?.followsView == false {
+                Text("Applies the next time you connect")
+            }
+            Divider()
+            Button("Save as Connection Default") { sessions.saveDisplayScalingAsDefault(tab, library: library) }
+                .accessibilityIdentifier("saveScalingDefault")
+        } label: {
+            Label("Display Scaling", systemImage: "textformat.size")
+        }
+        .help("Display Scaling")
+        .accessibilityValue(tab.displayScaling.title)
+        .accessibilityIdentifier("displayScaling")
+    }
+}
+
 struct FullScreenButton: View {
     @Environment(SessionStore.self) private var sessions
 
diff --git a/app/Halo/Sessions/SessionStore.swift b/app/Halo/Sessions/SessionStore.swift
index 09894ec..1d37b67 100644
--- a/app/Halo/Sessions/SessionStore.swift
+++ b/app/Halo/Sessions/SessionStore.swift
@@ -192,6 +192,14 @@ final class SessionStore {
                          input: .set(value: .choice(id: tab.displayMode.rawValue)))
     }
 
+    /// The Display Scaling menu's Save as Connection Default (RDP): the tab's
+    /// scaling becomes the connection's own `rdp.dpi_scale`.
+    func saveDisplayScalingAsDefault(_ tab: SessionTab, library: LibraryStore) {
+        guard tab.endpointProtocol == .rdp else { return }
+        library.setField(.endpoint(host: tab.hostId, endpoint: tab.endpointId), key: "rdp.dpi_scale",
+                         input: .set(value: .choice(id: tab.displayScaling.id)))
+    }
+
     // MARK: Closing
 
     /// Closes a tab, first asking if it's connected and the setting says to.
diff --git a/app/HaloTests/GraphicsModelTests.swift b/app/HaloTests/GraphicsModelTests.swift
index a1478d1..33dec28 100644
--- a/app/HaloTests/GraphicsModelTests.swift
+++ b/app/HaloTests/GraphicsModelTests.swift
@@ -127,6 +127,7 @@ final class GraphicsModelTests: XCTestCase {
         XCTAssertEqual(GraphicalSettings(model: model([("vnc.scaling", .choice(id: "stretch"))])).scaling,
                        .smartSizing, "unknown ids fall back")
         XCTAssertEqual(GraphicalSettings.scalingKey(for: .vnc), "vnc.scaling")
+        XCTAssertEqual(GraphicalSettings.scalingKey(for: .rdp), "rdp.scaling")
         XCTAssertNil(GraphicalSettings.scalingKey(for: .ssh))
     }
 
diff --git a/app/HaloTests/SessionStoreTests.swift b/app/HaloTests/SessionStoreTests.swift
index eb01a45..9f48576 100644
--- a/app/HaloTests/SessionStoreTests.swift
+++ b/app/HaloTests/SessionStoreTests.swift
@@ -265,6 +265,28 @@ final class SessionStoreTests: XCTestCase {
         XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target)).scaling, .actualSize)
     }
 
+    func testRemoteDesktopScalingAndDisplayModeCanBecomeTheConnectionsDefaults() async throws {
+        let f = try await fixture()
+        let (host, endpoint) = try computer("pc01", port: 9, protocol: .rdp, in: f)
+        let target = Target.endpoint(host: host.id, endpoint: endpoint.id)
+        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
+        let tab = try XCTUnwrap(f.sessions.selected)
+        XCTAssertEqual(tab.displayScaling, .auto)
+        XCTAssertEqual(tab.graphics?.followsView, true, "Fit window is the built-in default")
+        tab.displayScaling = .percent(200)
+        XCTAssertEqual(tab.graphics?.displayScaling, .percent(200))
+        XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target)).rdp?.scaling, .auto,
+                       "changing the scaling alone doesn't save it")
+        f.sessions.saveDisplayScalingAsDefault(tab, library: f.library)
+        XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target)).rdp?.scaling, .percent(200))
+        tab.displayScaling = .lowResolution
+        f.sessions.saveDisplayScalingAsDefault(tab, library: f.library)
+        XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target)).rdp?.scaling, .lowResolution)
+        tab.displayMode = .actualSize
+        f.sessions.saveDisplayModeAsDefault(tab, library: f.library)
+        XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target)).scaling, .actualSize)
+    }
+
     func testFullScreenEndsWhenATerminalTabIsShown() async throws {
         let f = try await fixture()
         let (mac, sharing) = try computer("mac", port: 9, protocol: .screenSharing, in: f)
```

- [ ] **Step 2: Run the app gate.** Expected: both builds clean; macOS unit tests **136**.

- [ ] **Step 3: Commit.**

```bash
git add app
git commit -m "feat(app): the Display Scaling menu for RDP tabs, with Save as Connection Default"
```

---

### Task 6: End to end against `test-rdpd`, the spec, and a last full check

**Files:**
- Modify: `app/HaloTests/TestSupport.swift`, `app/HaloTests/SessionStoreTests.swift`, `docs/superpowers/specs/2026-10-27-halo-rdp-design.md`

**Interfaces:**
- **Consumes:** Tasks 1–5; `test-rdpd` (E1) on 127.0.0.1:3390, with its log on 3391.
- **Produces:** `TestServer.rdpIsRunning`, `TestServer.rdpLog()`; `testRemoteDesktopTrustsSignsInAndDrawsTheTestPatternThroughAResize`; the spec's §14, listing this plan's Deviations word for word.

- [ ] **Step 1: The end-to-end test and the spec.**

Apply:

```diff
diff --git a/app/HaloTests/SessionStoreTests.swift b/app/HaloTests/SessionStoreTests.swift
index 9f48576..edeccc3 100644
--- a/app/HaloTests/SessionStoreTests.swift
+++ b/app/HaloTests/SessionStoreTests.swift
@@ -442,6 +442,54 @@ final class SessionStoreTests: XCTestCase {
         f.sessions.close(tab)
     }
 
+    /// End to end against `test-rdpd` (locally run
+    /// `cargo run -p halo-rdp-testserver --bin test-rdpd`; CI starts it from Plan E3):
+    /// the certificate prompt, NLA sign-in, the first frame through the real
+    /// renderer, then a resize with a new scale. Skipped when it isn't running.
+    func testRemoteDesktopTrustsSignsInAndDrawsTheTestPatternThroughAResize() async throws {
+        try XCTSkipUnless(TestServer.rdpIsRunning, "test-rdpd isn't listening on 127.0.0.1:3390")
+        let f = try await fixture()
+        let (host, endpoint) = try computer("rdpd", port: 3390, protocol: .rdp, in: f)
+        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
+        let tab = try XCTUnwrap(f.sessions.selected)
+        let graphics = try XCTUnwrap(tab.graphics)
+        try XCTSkipUnless(graphics.canDraw, "no Metal device")
+        // The tab waits for its view; laid out at 800 × 600 pixels at 100%,
+        // the session starts at that size.
+        graphics.space = { DisplaySpace(view: CGSize(width: 800, height: 600), screen: .zero, pointScale: 1) }
+        graphics.viewResized(pixels: CGSize(width: 800, height: 600))
+
+        await waitUntil { if case .certificate? = tab.prompt { true } else { false } }
+        guard case .certificate(_, let details)? = tab.prompt else {
+            return XCTFail("expected a certificate prompt, got \(String(describing: tab.prompt))")
+        }
+        XCTAssertEqual(details.kind, .new)
+        XCTAssertFalse(details.trustedBySystem, "test-rdpd's certificate is its own")
+        XCTAssertEqual(details.sha256.count, 32 * 3 - 1, "SHA-256 as hex pairs with colons")
+        tab.answerTrust(true)
+        await waitUntil { if case .credential? = tab.prompt { true } else { false } }
+        tab.answerCredential(CredentialAnswer(username: "halo", secret: "halo-test", save: false))
+        await waitUntil { tab.phase == .connected }
+        XCTAssertEqual(tab.phase, .connected)
+        await waitUntil { graphics.geometry.desktop == CGSize(width: 800, height: 600) }
+        XCTAssertEqual(graphics.geometry.desktop, CGSize(width: 800, height: 600))
+        let first = await drawsThePattern(graphics)
+        XCTAssertTrue(first, "the first frame matches the test pattern")
+
+        // A smaller view at 150%: the remote follows at once, with a new epoch.
+        graphics.viewResized(pixels: CGSize(width: 640, height: 480))
+        tab.displayScaling = .percent(150)
+        await waitUntil { graphics.geometry.desktop == CGSize(width: 640, height: 480) }
+        XCTAssertEqual(graphics.geometry.desktop, CGSize(width: 640, height: 480))
+        let resized = await drawsThePattern(graphics)
+        XCTAssertTrue(resized, "the resized frame matches too")
+        // The log has Display Control requests: the resize, not the first size.
+        let log = TestServer.rdpLog()
+        XCTAssertTrue(log.contains("size 640 480 150"), log)
+        XCTAssertFalse(log.contains("size 800 600"), "the session started at the view's size: \(log)")
+        f.sessions.close(tab)
+    }
+
     /// Ticks the tab's controller until the renderer draws the test pattern at
     /// the current desktop size, 1:1.
     private func drawsThePattern(_ graphics: GraphicalController) async -> Bool {
diff --git a/app/HaloTests/TestSupport.swift b/app/HaloTests/TestSupport.swift
index c02d176..1092080 100644
--- a/app/HaloTests/TestSupport.swift
+++ b/app/HaloTests/TestSupport.swift
@@ -19,23 +19,49 @@ enum TestVault {
 }
 
 /// `test-sshd` (from `crates/ssh-testserver`) on 127.0.0.1:2222, which CI starts before the tests,
-/// and `test-vncd` (from `crates/vnc-testserver`) on 127.0.0.1:5959.
+/// `test-vncd` (from `crates/vnc-testserver`) on 127.0.0.1:5959, and `test-rdpd` (from
+/// `crates/rdp-testserver`) on 127.0.0.1:3390 with its log on 3391.
 enum TestServer {
     static var isRunning: Bool { portOpen(2222) }
     static var vncIsRunning: Bool { portOpen(5959) }
+    static var rdpIsRunning: Bool { portOpen(3390) }
 
     static func portOpen(_ port: UInt16) -> Bool {
-        let fd = socket(AF_INET, SOCK_STREAM, 0)
-        guard fd >= 0 else { return false }
+        let fd = connected(port)
+        if fd >= 0 { close(fd) }
+        return fd >= 0
+    }
+
+    /// What `test-rdpd` has received so far: one line per key, pointer event,
+    /// clipboard text or size request (`size <w> <h> <scale>`).
+    static func rdpLog() -> String {
+        let fd = connected(3391)
+        guard fd >= 0 else { return "" }
         defer { close(fd) }
+        var out = Data()
+        var buffer = [UInt8](repeating: 0, count: 4096)
+        while true {
+            let n = read(fd, &buffer, buffer.count)
+            if n <= 0 { break }
+            out.append(contentsOf: buffer[..<n])
+        }
+        return String(decoding: out, as: UTF8.self)
+    }
+
+    /// A socket connected to 127.0.0.1:`port`, or -1.
+    private static func connected(_ port: UInt16) -> Int32 {
+        let fd = socket(AF_INET, SOCK_STREAM, 0)
+        guard fd >= 0 else { return -1 }
         var addr = sockaddr_in()
         addr.sin_family = sa_family_t(AF_INET)
         addr.sin_port = port.bigEndian
         addr.sin_addr.s_addr = inet_addr("127.0.0.1")
-        return withUnsafePointer(to: &addr) {
+        let ok = withUnsafePointer(to: &addr) {
             $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                 connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) == 0
             }
         }
+        if !ok { close(fd) }
+        return ok ? fd : -1
     }
 }
diff --git a/docs/superpowers/specs/2026-10-27-halo-rdp-design.md b/docs/superpowers/specs/2026-10-27-halo-rdp-design.md
index 9ea2469..1085422 100644
--- a/docs/superpowers/specs/2026-10-27-halo-rdp-design.md
+++ b/docs/superpowers/specs/2026-10-27-halo-rdp-design.md
@@ -429,3 +429,19 @@ Each plan is written from code that has already been drafted and verified, then
 - **The pointer.** The default pointer is a built-in arrow from Rust, cursors over 384 pixels per side are ignored, and hotspots are clamped inside the shape.
 - **The test server hangs up instead of refusing a client without NLA**, so "turn on NLA" is unit-tested only; Windows sends the refusal.
 - **Golden frames record fast-path updates with bulk compression off**, so each recorded frame decodes on its own; `tests/golden.rs` replays every recording in `crates/proto-rdp/tests/fixtures`, and a capture round trip against the test server runs in CI.
+
+## 14. Changes made while planning E2
+
+- **The first size waits for the view.** An RDP tab connects as it opens, before its view has been laid out, so it waits (showing "Connecting…") until layout gives the Metal view a non-zero size, at most 1 s (`SessionStore.layoutWait`); then `GraphicalOpen` uses the drawable's size. After 1 s it falls back to the tab's own window's content area, or failing that the screen (on iOS, the foreground scene's key window, then the screen). The Mac never uses another window. Reconnecting a laid-out tab doesn't wait, and VNC and SSH connect as before.
+- **Live resize needs Smart sizing, for RDP as for VNC.** FitWindow follows the view only in Smart sizing; in Actual size the remote is never resized, so Low resolution with Actual size keeps the last size instead of shrinking the desktop to a quarter. Switching back to Smart sizing asks at once, at the tab's scaling.
+- **The tab keeps its display scaling**, as it keeps its display mode: it starts from `rdp.dpi_scale`, the toolbar changes it, and Connect and Reconnect use the tab's choice. Save as Connection Default writes it to `rdp.dpi_scale`. A percentage the menu doesn't list (175% from the inspector) shows as an extra choice while the tab uses it.
+- **The menu says when a change waits.** With Fixed or MatchDisplay, the Display Scaling menu adds "Applies the next time you connect".
+- **The keyboard layout.** The app sends the setting unless it's "auto" (Rust makes the same choice). For "auto", the Mac reads the current keyboard layout from Text Input Sources. A small table covers layouts whose language alone picks the wrong Windows layout, each checked against E1's Rust table: British → en-GB (0x0809), Irish → en-IE (0x1809), Swiss French → fr-CH (0x100c), Swiss German → de-CH (0x0807), Belgian → fr-BE (0x080c), Brazilian ABNT2 → pt-BR (0x0416) and Latin American → es-MX (0x080a). Other layouts send their first language, so Canadian English (US-like) is "en", 0x0409. iOS doesn't expose the hardware keyboard's layout, so it sends the first keyboard language (`UITextInputMode.activeInputModes`), skipping emoji and dictation.
+- **The expiry hint's tense.** It reads "expired on" for a date that has passed and "expires on" for one in the next 30 days.
+- **A changed certificate has no second confirmation.** Connect (destructive) replaces the pin at once. Cancel is the default button, so Return cancels, and Escape cancels too. The sheet also shows the previous certificate's fingerprint, and its expiry when the pin has one (an unknown expiry gets no hint). SSH's host-key prompt keeps its confirmation dialog.
+- **The prompt's other wording.** The titles are "Trust This Computer?" and "Certificate Changed", and Changed's headline is "The certificate for <host> has changed." A name that doesn't match reads "It's issued to PC01, not pc01.local. Windows names its certificate after the computer, so this is usual." The server line leaves out port 3389.
+- **The closed overlay for RDP.** `HostKeyChanged` reads "The certificate changed. Reconnect to check the new one." (Reconnect opens a new session, which asks as Changed.) `TrustRejected` reads "Not connected: the certificate wasn't trusted."
+- **The user-name hint** "DOMAIN\user or user@domain" (§4) shows in the credential prompt of RDP tabs, since E2 is the first plan in which an RDP prompt can appear.
+- **`canConnect` is true for every protocol.** Its call sites stay, so a later protocol can opt out again.
+- **The end-to-end test** lays the view out at 800 × 600 pixels at 100%, so the session starts at that size, then resizes to 640 × 480 at 150% and checks `test-rdpd`'s log: the resize's size and scale are there, and no request for 800 × 600, since the session started at it. It doesn't save the credential.
+- **No FFI changes**, so the Swift API record from E1 stands.
```

- [ ] **Step 2: Run the app gate** with `test-rdpd` not running. Expected: both builds clean; macOS unit tests **137**, with the new test skipped.

- [ ] **Step 3: Run the end-to-end test against `test-rdpd`.** In another terminal, from the repository root:

```bash
export PATH=/opt/homebrew/opt/rustup/bin:$PATH
cargo run -p halo-rdp-testserver --bin test-rdpd
```

Wait for `test-rdpd listening on 127.0.0.1:3390, log on 3391`, then run:

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests/SessionStoreTests/testRemoteDesktopTrustsSignsInAndDrawsTheTestPatternThroughAResize -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
```

Expected: `Executed 1 test, with 0 failures`, in a few seconds. Stop `test-rdpd` afterwards (Ctrl-C).

- [ ] **Step 4: The unit tests on the iPhone simulator.**

```bash
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro,OS=latest' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

Expected: **137** tests, 0 failures; the end-to-end tests skip unless their servers run.

- [ ] **Step 5: Commit.**

```bash
git add app docs
git commit -m "test(app): Remote Desktop end to end against test-rdpd; spec §14 for E2's changes"
```

---

## Spec coverage (E2)

| Spec | Where |
|---|---|
| §8 Connecting: `canConnect` true for RDP, `isGraphical` includes `.rdp`, "pc01 · Remote Desktop" tabs | Task 4 |
| §8 `GraphicalSettings` reads `rdp.*`: resolution, scaling, DPI scale, clipboard (and the keyboard layout) | Task 1 |
| §8 `GraphicalOpen` when a tab connects: FitWindow, MatchDisplay and Fixed; Auto, n% and Low resolution; the 100–500% clamp | Tasks 1, 4 (waiting for the view's layout: see Deviations) |
| §4 Keyboard layout: the setting, or "auto" as the hardware keyboard's BCP-47 tag | Tasks 1, 4 (see Deviations) |
| §8 Live resize: only FitWindow, after D2's 500 ms debounce and on rotation, never the same size and scale twice in a row | Task 2 (Smart sizing only: see Deviations) |
| §6 Fixed and MatchDisplay send no requests | Task 2 |
| §8 Toolbar: D2's display mode (saved to `rdp.scaling`); the Display Scaling menu, live with FitWindow, on the next connection otherwise; Save as Connection Default | Task 5 |
| §5, §8 `CertificatePromptView`: New and Changed wording, authority line, name mismatch, Connect and Cancel, Cancel default when changed, the expiry hint | Task 3 |
| §5 A reconnect's `HostKeyChanged` reads "The certificate changed"; §8 `RemoteClosed` messages in the closed overlay | Task 3 (E1 shows `RemoteClosed`'s message) |
| §4 The user-name hint "DOMAIN\user or user@domain" | Task 4 |
| §10 App unit tests: `GraphicalOpen` for every resolution mode, DPI choice and screen scale; the certificate wording | Tasks 1, 3, 4 |
| §10 The Metal test against `test-rdpd` | Task 6 |
| §8 `AudioPlayer`, RDP's Send Keys and the "Win" label; §10 UI tests and CI starting `test-rdpd`; the manual checklist | Plan E3 |

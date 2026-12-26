import XCTest
#if os(macOS)
import AppKit
#endif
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

    func testRemoteDesktopSendsWindowsShortcuts() {
        XCTAssertEqual(KeyCombo.sendKeys(for: .rdp).map(\.title),
                       ["Ctrl+Alt+Del", "Win", "Win+R", "Win+L", "Alt+Tab", "Alt+F4"])
        XCTAssertEqual(KeyCombo.sendKeys(for: .rdp)[0].events, [
            .key(usage: HIDUsage.leftControl, down: true), .key(usage: HIDUsage.leftAlt, down: true),
            .key(usage: HIDUsage.deleteForward, down: true), .key(usage: HIDUsage.deleteForward, down: false),
            .key(usage: HIDUsage.leftAlt, down: false), .key(usage: HIDUsage.leftControl, down: false),
        ], "Ctrl+Alt+Del itself, as Windows' own client sends it")
        let usages = Dictionary(uniqueKeysWithValues: KeyCombo.windowsKeys.map { ($0.title, $0.usages) })
        XCTAssertEqual(usages["Win"], [0xe3])
        XCTAssertEqual(usages["Win+R"], [0xe3, 0x15])
        XCTAssertEqual(usages["Win+L"], [0xe3, 0x0f])
        XCTAssertEqual(usages["Alt+Tab"], [0xe2, 0x2b])
        XCTAssertEqual(usages["Alt+F4"], [0xe2, 0x3d])
        XCTAssertEqual(KeyCombo.sendKeys(for: .vnc), KeyCombo.sendKeys)
        XCTAssertEqual(KeyCombo.sendKeys(for: .screenSharing), KeyCombo.sendKeys)
    }

    /// The tab's protocol decides, not its settings: an RDP tab without them is still RDP.
    @MainActor
    func testRemoteDesktopTabsCallCommandWin() {
        let rdp = SessionTab(hostId: "h", endpointId: "e", hostName: "pc01", graphical: .rdp, settings: .standard)
        XCTAssertEqual(rdp.graphics?.commandKey, CommandKeyLabel(for: .rdp))
        XCTAssertEqual(rdp.graphics?.commandKey.title, "Win")
        XCTAssertEqual(rdp.graphics?.commandKey.accessibilityLabel, "Windows key")
        for tag in [ProtocolTag.vnc, .screenSharing] {
            let tab = SessionTab(hostId: "h", endpointId: "e", hostName: "mac", graphical: tag, settings: .standard)
            XCTAssertEqual(tab.graphics?.commandKey.title, "⌘")
        }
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
        let base = TrackpadMotion.baseGain
        let slow = TrackpadMotion.travel(dx: 1, dy: 0, dt: 0.1) // 10 pt/s
        XCTAssertEqual(slow.dx, base, accuracy: 0.001)
        let fast = TrackpadMotion.travel(dx: 10, dy: 0, dt: 0.01) // 1000 pt/s
        XCTAssertEqual(fast.dx, 10 * base * (1 + 700 / 1500), accuracy: 0.001)
        let faster = TrackpadMotion.travel(dx: 100, dy: 0, dt: 0.01) // 10000 pt/s
        XCTAssertEqual(faster.dx, 100 * base * TrackpadMotion.maxGain, accuracy: 0.001)
        let instant = TrackpadMotion.travel(dx: 0, dy: -2, dt: 0)
        XCTAssertTrue(instant.dy.isFinite && instant.dy < -2 * base, "a zero interval counts as a very short one")
    }

    #if os(macOS)
    @MainActor
    func testPrimaryButtonReleaseUsesTheModifiersAtPress() throws {
        let view = RemoteAppView(frame: .zero)
        var events: [InputEvent] = []
        view.onButton = { events.append(.button(button: $0, down: $1)) }
        func mouse(_ type: NSEvent.EventType, _ flags: NSEvent.ModifierFlags) throws -> NSEvent {
            try XCTUnwrap(NSEvent.mouseEvent(with: type, location: .zero, modifierFlags: flags,
                                             timestamp: 0, windowNumber: 0, context: nil,
                                             eventNumber: 0, clickCount: 1, pressure: 1))
        }
        view.mouseDown(with: try mouse(.leftMouseDown, .control))
        view.mouseUp(with: try mouse(.leftMouseUp, []))
        view.mouseDown(with: try mouse(.leftMouseDown, []))
        view.mouseUp(with: try mouse(.leftMouseUp, .control))
        view.mouseUp(with: try mouse(.leftMouseUp, []))
        XCTAssertEqual(events, [.button(button: .right, down: true), .button(button: .right, down: false),
                                .button(button: .left, down: true), .button(button: .left, down: false)])
    }
    #endif

    func testOnlyFingerFlicksStartRemoteMomentum() {
        let velocity = CGPoint(x: 300, y: -1000)
        var glide = ScrollGlide.released(velocity: velocity, wheel: false)
        XCTAssertEqual(glide?.step(dt: 0.1), CGVector(dx: -30, dy: 100))
        XCTAssertNil(ScrollGlide.released(velocity: velocity, wheel: true))
        XCTAssertNil(ScrollGlide.released(velocity: CGPoint(x: 20, y: 30), wheel: false))
    }

    func testAScrollGlidesOnAndSlowsToAStop() {
        var glide = ScrollGlide(velocity: CGVector(dx: 0, dy: 1000))
        let first = glide.step(dt: 0.1)
        XCTAssertEqual(first?.dy ?? 0, 100, accuracy: 0.001, "the release speed over the first step")
        let second = glide.step(dt: 0.1)
        XCTAssertLessThan(second?.dy ?? 0, first?.dy ?? 0)
        var steps = 0
        while glide.step(dt: 1.0 / 60) != nil { steps += 1 }
        XCTAssertLessThan(steps, 600, "stops within ten seconds")
    }

    func testASlowReleaseDoesNotGlide() {
        var glide = ScrollGlide(velocity: CGVector(dx: 30, dy: 0))
        XCTAssertNil(glide.step(dt: 1.0 / 60))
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

    func testRejectedClipboardChangeRetriesOnlyOnPaste() {
        var sync = ClipboardSync(automatic: true)
        XCTAssertTrue(sync.shouldSend(changeCount: 4))
        sync.sendRejected(changeCount: 4)
        XCTAssertFalse(sync.shouldSend(changeCount: 4))
        XCTAssertTrue(sync.shouldSend(changeCount: 4, forPaste: true))
        XCTAssertFalse(sync.shouldSend(changeCount: 4, forPaste: true))
    }

    func testDeferredFileSurvivesRepeatedMarkersOnlyAfterEcho() {
        var sync = ClipboardSync(automatic: true)
        sync.sent([.text(text: "A")], changeCount: 1)
        XCTAssertTrue(sync.shouldSend(changeCount: 2))
        sync.sendRejected(changeCount: 2)
        sync.remoteOffer(changeCount: 2)
        sync.remoteOffer(changeCount: 2)
        XCTAssertFalse(sync.shouldSend(changeCount: 2, forPaste: true))
        sync.receivedEcho(changeCount: 2)
        XCTAssertTrue(sync.shouldSend(changeCount: 2, forPaste: true))
    }

    func testIOSSendsOnlyOnRequestAndTakesTextOnlyInFront() {
        var sync = ClipboardSync(automatic: false)
        XCTAssertFalse(sync.shouldSend(changeCount: 1))
        XCTAssertFalse(sync.shouldWrite(isFront: false))
        XCTAssertTrue(sync.shouldWrite(isFront: true))
    }
}

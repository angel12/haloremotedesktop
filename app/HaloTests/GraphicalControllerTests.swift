import XCTest
@testable import Halo

@MainActor
final class GraphicalControllerTests: XCTestCase {
    private var inputs: [InputEvent] = []
    private var requests: [SizeRequest] = []
    private var sizes: [PixelPoint] { requests.map { PixelPoint(x: $0.width, y: $0.height) } }

    private func controller(_ settings: GraphicalSettings = .standard) -> GraphicalController {
        let c = GraphicalController(settings: settings)
        c.onInput = { [weak self] in self?.inputs.append($0) }
        c.onRequestSize = { [weak self] in self?.requests.append($0) }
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

    func testRdpFitWindowAsksWithTheScaleWhenEitherChanges() async {
        var settings = GraphicalSettings.standard
        settings.rdp = RdpDisplay()
        let c = controller(settings)
        c.space = { DisplaySpace(view: .zero, screen: .zero, pointScale: 2) }
        c.viewResized(pixels: CGSize(width: 1600, height: 1000))
        c.attach(TestFramebuffer(width: 4, height: 4))
        c.desktopResized(width: 1024, height: 768)
        XCTAssertEqual(requests, [SizeRequest(width: 1600, height: 1000, scalePercent: 200)], "Auto: the screen's scale")
        c.displayScaling = .percent(150)
        XCTAssertEqual(requests.last, SizeRequest(width: 1600, height: 1000, scalePercent: 150), "a new scale goes at once")
        c.displayScaling = .percent(150)
        XCTAssertEqual(requests.count, 2, "the same size and scale aren't asked twice")
        c.displayScaling = .lowResolution
        XCTAssertEqual(requests.last, SizeRequest(width: 800, height: 500, scalePercent: 100), "points at 100%")
        c.viewResized(pixels: CGSize(width: 1200, height: 1000))
        await settle()
        XCTAssertEqual(requests.last, SizeRequest(width: 600, height: 500, scalePercent: 100), "the view's points")
        XCTAssertEqual(requests.count, 4)
    }

    /// As for VNC, only Smart sizing resizes the remote: Actual size keeps the
    /// last size, so Low resolution never shrinks the desktop to a quarter.
    func testRdpActualSizeNeverResizesTheRemote() async {
        var settings = GraphicalSettings.standard
        settings.scaling = .actualSize
        settings.rdp = RdpDisplay(scaling: .lowResolution)
        let c = controller(settings)
        c.space = { DisplaySpace(view: .zero, screen: .zero, pointScale: 2) }
        c.attach(TestFramebuffer(width: 4, height: 4))
        c.viewResized(pixels: CGSize(width: 1600, height: 1000))
        c.desktopResized(width: 1600, height: 1000)
        c.displayScaling = .percent(200)
        c.displayScaling = .lowResolution
        await settle()
        XCTAssertTrue(requests.isEmpty, "Actual size: no size or scale is asked for")
        XCTAssertEqual(c.geometry.desktop, CGSize(width: 1600, height: 1000))
        // Smart sizing asks at once, at the tab's scaling; Actual size again stops it.
        c.mode = .smartSizing
        XCTAssertEqual(requests, [SizeRequest(width: 800, height: 500, scalePercent: 100)])
        c.mode = .actualSize
        c.viewResized(pixels: CGSize(width: 1200, height: 900))
        c.displayScaling = .auto
        await settle()
        XCTAssertEqual(requests.count, 1)
    }

    func testRdpFixedAndMatchDisplayNeverAsk() async {
        for resolution in [RdpResolution.matchDisplay, .fixed(width: 1280, height: 720)] {
            var settings = GraphicalSettings.standard
            settings.rdp = RdpDisplay(resolution: resolution)
            let c = controller(settings)
            c.attach(TestFramebuffer(width: 4, height: 4))
            c.viewResized(pixels: CGSize(width: 900, height: 700))
            c.desktopResized(width: 1024, height: 768)
            c.displayScaling = .percent(200)
            XCTAssertEqual(c.displayScaling, .percent(200), "kept for the next connection")
            await settle()
            XCTAssertTrue(requests.isEmpty, "\(resolution)")
        }
        let vnc = controller()
        vnc.displayScaling = .percent(200)
        XCTAssertEqual(vnc.displayScaling, .auto, "VNC has no display scaling")
    }

    func testWaitingForLayoutEndsWithTheFirstSizeOrTheLimit() async {
        let c = controller()
        XCTAssertFalse(c.hasLayout)
        let start = ContinuousClock.now
        let waiting = Task { await c.waitForLayout(limit: .seconds(10)) }
        try? await Task.sleep(for: .milliseconds(50))
        c.viewResized(pixels: .zero)
        XCTAssertFalse(c.hasLayout, "an empty size isn't a layout")
        c.viewResized(pixels: CGSize(width: 800, height: 600))
        let laidOut = await waiting.value
        XCTAssertTrue(laidOut)
        XCTAssertLessThan(ContinuousClock.now - start, .seconds(2), "it ends with the layout, not the limit")
        let alone = controller()
        let timedOut = await alone.waitForLayout(limit: .milliseconds(100))
        XCTAssertFalse(timedOut, "no layout: it gives up at the limit")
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
        c.live = true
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

    func testNoCursorIsHiddenOrDrawnWhileNotConnected() throws {
        let c = controller()
        c.viewResized(pixels: CGSize(width: 100, height: 100))
        c.desktopResized(width: 100, height: 100)
        let shape = try XCTUnwrap(RemoteCursor(width: 1, height: 1, hotspotX: 0, hotspotY: 0, rgba: Data(count: 4)))
        c.setCursor(shape)
        c.pointerMoved(to: CGPoint(x: 10, y: 20), at: 1)
        XCTAssertNil(c.cursorPlacement)
        #if os(macOS)
        XCTAssertFalse(c.view.hidesSystemCursor)
        #endif
        c.live = true
        XCTAssertEqual(c.cursorPlacement, CursorPlacement(shape: shape, x: 10, y: 20))
        #if os(macOS)
        XCTAssertTrue(c.view.hidesSystemCursor)
        #endif
        c.live = false
        XCTAssertNil(c.cursorPlacement)
        #if os(macOS)
        XCTAssertFalse(c.view.hidesSystemCursor)
        #endif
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

    func testTheSystemCursorComesBackAfterAReconnect() throws {
        let c = controller()
        let shape = try XCTUnwrap(RemoteCursor(width: 1, height: 1, hotspotX: 0, hotspotY: 0, rgba: Data(count: 4)))
        c.live = true
        c.setCursor(shape)
        #if os(macOS)
        XCTAssertTrue(c.view.hidesSystemCursor)
        #endif
        c.attach(TestFramebuffer(width: 4, height: 4))
        #if os(macOS)
        XCTAssertFalse(c.view.hidesSystemCursor)
        #endif
        XCTAssertNil(c.cursor)
    }

    func testAPendingPointerMoveDoesNotOutliveTheSession() {
        let c = controller()
        c.attach(TestFramebuffer(width: 4, height: 4))
        c.viewResized(pixels: CGSize(width: 500, height: 500))
        c.desktopResized(width: 500, height: 500)
        inputs = []
        c.pointerMoved(to: CGPoint(x: 100, y: 150), at: 10)
        c.pointerMoved(to: CGPoint(x: 101, y: 150), at: 10.001) // pending
        c.detach()
        inputs = []
        c.tick(now: 20)
        XCTAssertTrue(inputs.isEmpty)
        XCTAssertNil(c.pointer)
    }

    func testOptionScrollPansOnlyWhenThereIsSomethingToPan() {
        let c = controller()
        c.attach(TestFramebuffer(width: 4, height: 4))
        c.viewResized(pixels: CGSize(width: 500, height: 500))
        c.desktopResized(width: 500, height: 500)
        c.tick(now: 0) // iOS: the cursor's first move, to the middle
        inputs = []
        c.optionScroll(panX: 5, panY: 6, scrollX: -5, scrollY: -6, at: 1)
        XCTAssertEqual(inputs, [.scroll(dx: -5, dy: -6)])

        c.mode = .actualSize
        c.desktopResized(width: 1000, height: 1000)
        inputs = []
        let before = c.geometry.frame
        c.optionScroll(panX: 50, panY: 0, scrollX: -50, scrollY: 0, at: 2)
        XCTAssertTrue(inputs.isEmpty)
        XCTAssertNotEqual(c.geometry.frame, before)
    }

    func testTheKeyboardBringsThePointerAboveItWithoutResizingTheRemote() async {
        let c = controller()
        c.attach(TestFramebuffer(width: 4, height: 4))
        c.viewResized(pixels: CGSize(width: 1200, height: 800))
        c.desktopResized(width: 1200, height: 800)
        requests = []
        c.pointerMoved(to: CGPoint(x: 600, y: 700), at: 1)
        c.keyboardCovers(pixels: 400, pointScale: 2)
        let y = c.geometry.viewPoint(x: 600, y: 700).y
        XCTAssertLessThanOrEqual(y, 400 - GraphicalController.edgeMargin * 2, "the pointer shows above the keyboard")
        XCTAssertEqual(c.geometry.scale, 1)
        await settle()
        XCTAssertTrue(requests.isEmpty, "the remote desktop keeps its size")
        c.keyboardCovers(pixels: 0, pointScale: 2)
        XCTAssertEqual(c.geometry.frame, CGRect(x: 0, y: 0, width: 1200, height: 800))
    }

    // MARK: Keyboard

    private func connected(_ settings: GraphicalSettings = .standard) -> (GraphicalController, FakePasteboard) {
        let c = controller(settings)
        let board = FakePasteboard()
        c.pasteboard = board
        c.attach(TestFramebuffer(width: 4, height: 4))
        c.viewResized(pixels: CGSize(width: 500, height: 500))
        c.desktopResized(width: 500, height: 500)
        c.live = true
        c.tick(now: 0) // iOS: the cursor's first move, to the middle
        inputs = []
        return (c, board)
    }

    func testFocusCapturesKeysAndLosingItLetsThemGo() {
        let (c, _) = connected()
        var started = 0
        c.onCaptureStarted = { started += 1 }
        XCTAssertFalse(c.capturing)
        c.focusChanged(true)
        XCTAssertTrue(c.capturing)
        XCTAssertEqual(started, 1)
        c.macKey(code: 0x37, kind: .flagsChanged, flags: 1 << 20) // ⌘ down
        c.macKey(code: 0x00, kind: .down, flags: 1 << 20) // A
        c.focusChanged(false)
        XCTAssertFalse(c.capturing)
        XCTAssertEqual(inputs, [
            .key(usage: HIDUsage.leftGUI, down: true), .key(usage: HIDUsage.a, down: true),
            .key(usage: HIDUsage.a, down: false), .key(usage: HIDUsage.leftGUI, down: false),
        ])
    }

    func testMacModifierFlagsBecomePressesAndReleases() {
        let (c, _) = connected()
        let shift: UInt = 1 << 17
        c.macKey(code: 0x38, kind: .flagsChanged, flags: shift) // left ⇧ down
        c.macKey(code: 0x3C, kind: .flagsChanged, flags: shift) // right ⇧ down
        c.macKey(code: 0x38, kind: .flagsChanged, flags: shift) // left up, right still held
        c.macKey(code: 0x3C, kind: .flagsChanged, flags: 0) // right up
        c.macKey(code: 0x39, kind: .flagsChanged, flags: 1 << 16) // Caps Lock
        XCTAssertEqual(inputs, [
            .key(usage: HIDUsage.leftShift, down: true), .key(usage: HIDUsage.rightShift, down: true),
            .key(usage: HIDUsage.leftShift, down: false), .key(usage: HIDUsage.rightShift, down: false),
            .key(usage: HIDUsage.capsLock, down: true), .key(usage: HIDUsage.capsLock, down: false),
        ])
    }

    func testViewOnlyCapturesNothing() {
        var settings = GraphicalSettings.standard
        settings.viewOnly = true
        let (c, board) = connected(settings)
        board.text = "secret"
        var sent: [String] = []
        c.onClipboard = { sent.append($0); return true }
        c.focusChanged(true)
        XCTAssertFalse(c.capturing)
        c.pasteToRemote("x")
        c.remoteClipboard("from the remote", isFront: true)
        inputs = []
        c.pasteFromKeyboard()
        XCTAssertTrue(inputs.isEmpty)
        XCTAssertTrue(sent.isEmpty)
        XCTAssertEqual(board.text, "secret")
    }

    func testSoftwareKeyboardTextAndKeysTakeTheStickyModifiers() {
        let (c, _) = connected()
        c.type("a")
        c.sticky.control = .latched
        c.type("c")
        c.tapKey(HIDUsage.deleteBackward)
        c.extraKey(.left)
        XCTAssertEqual(inputs, [
            .text(text: "a"),
            .key(usage: HIDUsage.leftControl, down: true), .text(text: "c"),
            .key(usage: HIDUsage.leftControl, down: false),
            .key(usage: HIDUsage.deleteBackward, down: true), .key(usage: HIDUsage.deleteBackward, down: false),
            .key(usage: HIDUsage.left, down: true), .key(usage: HIDUsage.left, down: false),
        ])
    }

    // MARK: Clipboard

    func testTheMacSendsThePasteboardOnFocusAndWhenItChanges() {
        let (c, board) = connected()
        var sent: [String] = []
        c.onClipboard = { sent.append($0); return true }
        board.text = "one"
        c.tick(now: 1)
        XCTAssertTrue(sent.isEmpty, "not without focus")
        c.focusChanged(true)
        if ClipboardSync.platform.automatic {
            XCTAssertEqual(sent, ["one"])
            c.tick(now: 2)
            XCTAssertEqual(sent, ["one"], "unchanged")
            board.text = "two"
            c.tick(now: 3)
            XCTAssertEqual(sent, ["one", "two"])
            c.remoteClipboard("three", isFront: false)
            XCTAssertEqual(board.text, "three")
            c.tick(now: 4)
            XCTAssertEqual(sent, ["one", "two"], "the remote's text isn't echoed")
        } else {
            XCTAssertTrue(sent.isEmpty, "iOS sends only on request")
        }
        c.pasteToRemote("asked")
        XCTAssertEqual(sent.last, "asked")
    }

    func testTabsSharingAPasteboardDontPingPong() {
        let board = FakePasteboard()
        let a = controller(), b = controller()
        for c in [a, b] {
            c.pasteboard = board
            c.attach(TestFramebuffer(width: 4, height: 4))
            c.viewResized(pixels: CGSize(width: 500, height: 500))
            c.desktopResized(width: 500, height: 500)
            c.live = true
            c.tick(now: 0)
        }
        var sent: [String] = []
        a.onClipboard = { sent.append($0); return true }
        b.onClipboard = { sent.append("B:" + $0); return true }
        board.text = "x"
        a.focusChanged(true)
        a.tick(now: 1)
        if ClipboardSync.platform.automatic {
            XCTAssertEqual(sent, ["x"])
            b.remoteClipboard("y", isFront: false)
            XCTAssertEqual(board.text, "y")
            a.tick(now: 2)
            a.tick(now: 3)
            XCTAssertEqual(sent, ["x"], "another tab's remote text isn't sent back")
            a.key(HIDUsage.leftControl, down: true)
            a.macKey(code: 9, kind: .down, flags: 1 << 18)
            XCTAssertEqual(sent, ["x", "y"], "explicit cross-tab paste sends the other tab's copy")
        } else {
            XCTAssertTrue(sent.isEmpty, "iOS sends only on request")
        }
    }

    func testARemoteEchoOfWhatWeSentLeavesThePasteboardAlone() {
        let (c, board) = connected()
        c.focusChanged(true)
        c.onClipboard = { _ in true }
        c.pasteToRemote("one")
        board.text = "rich"
        let count = board.changeCount
        c.remoteClipboard("one", isFront: true)
        XCTAssertEqual(board.changeCount, count)
        XCTAssertEqual(board.text, "rich")
    }

    func testTheRemoteCopyingWhatWeSentAfterSomethingElseReachesThePasteboard() {
        let (c, board) = connected()
        c.focusChanged(true)
        c.onClipboard = { _ in true }
        c.pasteToRemote("one")
        c.remoteClipboard("two", isFront: true)
        XCTAssertEqual(board.text, "two")
        c.remoteClipboard("one", isFront: true)
        XCTAssertEqual(board.text, "one", "not an echo: the remote copied it again")
    }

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

    func testCommandVPastesThenSendsTheShortcut() {
        let (c, board) = connected()
        c.focusChanged(true)
        board.text = "copied"
        var sent: [String] = []
        c.onClipboard = { sent.append($0); return true }
        c.key(HIDUsage.leftGUI, down: true)
        inputs = []
        c.pasteFromKeyboard()
        XCTAssertEqual(sent, ["copied"])
        XCTAssertEqual(inputs, [.key(usage: HIDUsage.v, down: true), .key(usage: HIDUsage.v, down: false)],
                       "⌘ is already held")
        c.key(HIDUsage.leftGUI, down: false)
        inputs = []
        c.pasteFromKeyboard()
        XCTAssertEqual(inputs.first, .key(usage: HIDUsage.leftGUI, down: true), "otherwise ⌘ is pressed too")
        XCTAssertEqual(inputs.count, 4)
    }

    func testRejectedClipboardDoesNotPasteStaleTextAndInputStillWorks() {
        let (c, board) = connected()
        c.focusChanged(true)
        board.text = "rejected"
        c.onClipboard = { _ in false }
        inputs = []
        c.pasteFromKeyboard()
        XCTAssertTrue(inputs.isEmpty)
        c.onClipboard = { _ in true }
        board.text = "accepted"
        c.pasteFromKeyboard()
        XCTAssertEqual(inputs.count, 4)
    }

    #if os(macOS)
    func testReconnectReoffersOnlyLocalCopiesAndOnlyOnPaste() {
        let (c, board) = connected()
        var sent: [[ClipboardPart]] = []
        c.onRichClipboard = { sent.append($0); return true }
        board.parts = [.png(data: Data([1]))]
        c.focusChanged(true)
        c.key(HIDUsage.leftControl, down: true)
        c.clipboardReconnected()
        c.tick(now: 2)
        XCTAssertEqual(sent.count, 1)
        c.macKey(code: 9, kind: .down, flags: 1 << 18)
        c.macKey(code: 9, kind: .up, flags: 1 << 18)
        XCTAssertEqual(sent.count, 2)
        c.remoteClipboard([.png(data: Data([2]))], isFront: true)
        c.clipboardReconnected()
        c.macKey(code: 9, kind: .down, flags: 1 << 18)
        XCTAssertEqual(sent.count, 2)
    }

    func testRichClipboardDefersFilesAndDoesNotEchoRemoteContent() {
        let (c, board) = connected()
        var sent: [[ClipboardPart]] = []
        c.onRichClipboard = { sent.append($0); return true }
        board.parts = [.file(name: "first.txt", data: Data([1, 2]))]
        var errors: [String] = []
        c.onClipboardError = { errors.append($0) }
        c.focusChanged(true)
        XCTAssertTrue(sent.isEmpty)
        c.key(HIDUsage.leftControl, down: true)
        c.macKey(code: 9, kind: .down, flags: 1 << 18)
        c.macKey(code: 9, kind: .up, flags: 1 << 18)
        XCTAssertTrue(sent.isEmpty)
        XCTAssertEqual(errors, [ClipboardError.fileStreamingUnavailable.localizedDescription])
        XCTAssertFalse(inputs.contains(.key(usage: HIDUsage.v, down: true)))
        c.fileClipboardEnabled = true
        c.macKey(code: 9, kind: .down, flags: 1 << 18)
        c.macKey(code: 9, kind: .up, flags: 1 << 18)
        XCTAssertEqual(sent, [board.parts])
        board.parts = [.file(name: "second.txt", data: Data([3]))]
        c.tick(now: 2)
        c.remoteClipboard([], isFront: true)
        c.macKey(code: 9, kind: .down, flags: 1 << 18)
        c.macKey(code: 9, kind: .up, flags: 1 << 18)
        XCTAssertEqual(sent.count, 1, "an unsupported remote offer supersedes the deferred file")
        let screenshot: [ClipboardPart] = [.png(data: Data([3]))]
        c.remoteClipboard(screenshot, isFront: true)
        XCTAssertEqual(board.parts, screenshot)
        c.macKey(code: 9, kind: .down, flags: 1 << 18)
        XCTAssertEqual(sent.count, 1)
    }

    func testControlVPreservesRemoteScreenshotUntilNextLocalCopy() {
        let (c, board) = connected()
        var sent: [String] = []
        c.onClipboard = { sent.append($0); return true }
        c.onRichClipboard = { _ in XCTFail("Text should use the plain path"); return false }
        board.parts = [.text(text: "old text")]
        c.focusChanged(true)
        c.key(HIDUsage.leftControl, down: true)
        inputs = []

        // Snipping Tool copies an image on Windows without a text callback.
        c.macKey(code: 9, kind: .down, flags: 1 << 18)
        c.macKey(code: 9, kind: .up, flags: 1 << 18)
        XCTAssertEqual(sent, ["old text"])
        XCTAssertEqual(inputs, [.key(usage: HIDUsage.v, down: true),
                                .key(usage: HIDUsage.v, down: false)])

        board.parts = [.text(text: "new text")]
        c.remoteClipboard([], isFront: true)
        c.remoteClipboardEcho(isFront: true) // Delayed echo of the first copy.
        c.macKey(code: 9, kind: .down, flags: 1 << 18)
        c.macKey(code: 9, kind: .up, flags: 1 << 18)
        XCTAssertEqual(sent, ["old text", "new text"])
        board.parts = [.text(text: "new text")] // A real new copy, even with identical text.
        c.remoteClipboardEcho(isFront: true) // Coalesced echo without an offer.
        c.macKey(code: 9, kind: .down, flags: 1 << 18)
        XCTAssertEqual(sent, ["old text", "new text", "new text"])
        c.macKey(code: 9, kind: .up, flags: 1 << 18)
        board.parts = [.text(text: "before response")]
        let count = board.changeCount
        c.remoteClipboard([], isFront: true)
        c.remoteClipboard([], isFront: true) // Repeated notification before the response.
        c.tick(now: 2)
        XCTAssertEqual(sent.count, 3, "polling must wait for the pending response")
        c.macKey(code: 9, kind: .down, flags: 1 << 18)
        XCTAssertEqual(sent.last, "before response")
        c.remoteClipboardEcho(isFront: true) // Already queued before Ctrl+V.
        XCTAssertEqual(board.changeCount, count)
        c.tick(now: 3)
        XCTAssertEqual(sent.count, 4, "the queued echo must not re-arm a successful paste")
        c.remoteClipboardEcho(isFront: true) // No marker reached Swift.
        XCTAssertEqual(board.changeCount, count)
        c.remoteClipboard([], isFront: true)
        c.remoteClipboard("new text", isFront: true) // An independent Windows copy.
        XCTAssertEqual(board.text, "new text")
    }
    #endif

    func testMacRejectedClipboardSuppressesVButReleasesHeldModifiers() {
        let (c, board) = connected()
        c.focusChanged(true)
        board.text = "rejected"
        c.onClipboard = { _ in false }
        c.key(HIDUsage.leftGUI, down: true)
        inputs = []
        c.macKey(code: 9, kind: .down, flags: 1 << 20)
        c.macKey(code: 9, kind: .up, flags: 1 << 20)
        XCTAssertTrue(inputs.isEmpty)
        c.macKey(code: 9, kind: .down, flags: 1 << 20)
        c.macKey(code: 9, kind: .up, flags: 1 << 20)
        XCTAssertTrue(inputs.isEmpty, "a repeated paste must still respect rejection")
        c.key(HIDUsage.leftGUI, down: false)
        XCTAssertEqual(inputs, [.key(usage: HIDUsage.leftGUI, down: false)])
    }

    // MARK: Touch

    func testAQueuedMoveWaitsForTheTickOrANewerMove() {
        var throttle = PointerThrottle()
        throttle.queue(PixelPoint(x: 1, y: 2))
        XCTAssertEqual(throttle.due(at: 0), PixelPoint(x: 1, y: 2))
        throttle.queue(PixelPoint(x: 3, y: 4))
        XCTAssertEqual(throttle.move(to: PixelPoint(x: 5, y: 6), at: 1), PixelPoint(x: 5, y: 6),
                       "a real move replaces it at once")
        XCTAssertNil(throttle.flush(at: 1))
    }

    func testTrackpadMovesTheCursorRelativelyAndTapsClickThere() {
        let (c, _) = connected()
        c.viewResized(pixels: CGSize(width: 250, height: 250)) // scale 0.5
        c.trackpadMoved(dx: 6.25, dy: 12.5, dt: 0.1, pointScale: 2, at: 10) // slow: 0.8, 10 by 20 view px
        XCTAssertEqual(c.pointer, PixelPoint(x: 270, y: 290), "from the middle (iOS shows the cursor there)")
        c.trackpadMoved(dx: -1000, dy: 0, dt: 0.1, pointScale: 2, at: 11)
        XCTAssertEqual(c.pointer?.x, 0, "clamped to the desktop")
        inputs = []
        c.touchTap(at: CGPoint(x: 200, y: 200), button: .right, pointScale: 2, at: 12)
        XCTAssertEqual(inputs, [.button(button: .right, down: true), .button(button: .right, down: false)],
                       "where the cursor is, not the finger")
    }

    func testDirectTouchClicksAndDragsWhereTheFingerIs() {
        let (c, _) = connected()
        c.touchMode = .direct
        c.touchTap(at: CGPoint(x: 100, y: 50), button: .left, pointScale: 2, at: 10)
        c.touchPress(down: true, at: CGPoint(x: 10, y: 10), now: 11)
        c.touchDragged(to: CGPoint(x: 30, y: 10), dx: 99, dy: 99, dt: 0.1, pointScale: 2, at: 12)
        c.touchPress(down: false, at: CGPoint(x: 30, y: 10), now: 13)
        XCTAssertEqual(inputs, [
            .pointerMove(x: 100, y: 50), .button(button: .left, down: true), .button(button: .left, down: false),
            .pointerMove(x: 10, y: 10), .button(button: .left, down: true),
            .pointerMove(x: 30, y: 10), .button(button: .left, down: false),
        ])
    }

    func testOneFingerPansInDirectTouchAndTwoFingersScroll() {
        let (c, _) = connected()
        c.mode = .actualSize
        c.desktopResized(width: 1000, height: 1000)
        c.touchMode = .direct
        inputs = []
        let before = c.geometry.frame
        c.oneFingerDrag(dx: 10, dy: 0, dt: 0.1, pointScale: 2, at: 1)
        XCTAssertEqual(c.geometry.frame.minX, before.minX + 20)
        XCTAssertTrue(inputs.isEmpty)
        c.scroll(dx: 0, dy: 15, at: 2)
        XCTAssertEqual(inputs, [.scroll(dx: 0, dy: 15)])
    }

    private let click: [InputEvent] = [.button(button: .left, down: true), .button(button: .left, down: false)]

    /// Connected, with the remote pointer already placed. On the Mac the
    /// session starts with no pointer (iOS puts it in the middle), and the
    /// first tap's move to place it would come before its click.
    private func trackpadReady() -> GraphicalController {
        let (c, _) = connected()
        c.pointerMoved(to: CGPoint(x: 250, y: 250), at: 1)
        inputs = []
        return c
    }

    func testATrackpadTapClicksOnceNoSecondTouchCame() {
        let c = trackpadReady()
        c.touchTap(at: .zero, button: .left, pointScale: 2, at: 10)
        c.tick(now: 10.2)
        XCTAssertTrue(inputs.isEmpty, "waiting for a second touch")
        c.tick(now: 10 + GraphicalController.tapDragWindow + 0.01)
        XCTAssertEqual(inputs, click)
    }

    func testATrackpadTapDragDragsWithoutAClickFirst() {
        let c = trackpadReady()
        c.touchTap(at: .zero, button: .left, pointScale: 2, at: 10)
        c.secondTouch(down: true, at: 10.1)
        c.touchPress(down: true, at: .zero, now: 10.2)
        c.touchDragged(to: .zero, dx: 20, dy: 0, dt: 1, pointScale: 1, at: 10.3)
        c.touchPress(down: false, at: .zero, now: 10.4)
        c.tick(now: 11)
        XCTAssertEqual(inputs.filter { if case .button = $0 { true } else { false } }, click,
                       "one press for the drag, no double click: \(inputs)")
        XCTAssertEqual(inputs.first, .button(button: .left, down: true))
    }

    func testATrackpadDoubleTapIsADoubleClickAndALostSecondTouchStillClicks() {
        let c = trackpadReady()
        c.touchTap(at: .zero, button: .left, pointScale: 2, at: 10)
        c.secondTouch(down: true, at: 10.1)
        c.touchTap(at: .zero, button: .left, pointScale: 2, at: 10.2)
        XCTAssertEqual(inputs, click + click)
        inputs = []
        c.touchTap(at: .zero, button: .left, pointScale: 2, at: 20)
        c.secondTouch(down: true, at: 20.1)
        c.secondTouch(down: false, at: 20.2)
        XCTAssertEqual(inputs, click)
    }

    func testAWaitingTapClicksBeforeTheCursorMovesOrAKeyGoes() {
        let c = trackpadReady()
        c.touchTap(at: .zero, button: .left, pointScale: 2, at: 10)
        let before = c.pointer
        c.trackpadMoved(dx: 50, dy: 0, dt: 1, pointScale: 1, at: 10.1)
        XCTAssertEqual(Array(inputs.prefix(2)), click, "clicked where the cursor was")
        XCTAssertNotEqual(c.pointer, before)
        inputs = []
        c.touchTap(at: .zero, button: .left, pointScale: 2, at: 20)
        c.focusChanged(true)
        c.key(HIDUsage.a, down: true)
        XCTAssertEqual(inputs, click + [.key(usage: HIDUsage.a, down: true)])
    }

    func testADirectTouchDragHoldsTheButtonWhenTheWholeDesktopShows() {
        let (c, _) = connected()
        c.touchMode = .direct
        inputs = []
        c.oneFingerPan(.began, at: CGPoint(x: 10, y: 10), now: 1)
        c.oneFingerDrag(dx: 5, dy: 0, dt: 0.1, pointScale: 2, at: 2)
        c.oneFingerPan(.moved, at: CGPoint(x: 20, y: 10), now: 2)
        c.oneFingerPan(.ended, at: CGPoint(x: 30, y: 10), now: 3)
        XCTAssertEqual(inputs, [
            .pointerMove(x: 10, y: 10), .button(button: .left, down: true),
            .pointerMove(x: 20, y: 10), .pointerMove(x: 30, y: 10), .button(button: .left, down: false),
        ])
    }

    func testADirectTouchDragPansAZoomedDesktopAndTrackpadModeNeverHoldsTheButton() {
        let (c, _) = connected()
        c.mode = .actualSize
        c.desktopResized(width: 1000, height: 1000)
        c.touchMode = .direct
        inputs = []
        c.oneFingerPan(.began, at: CGPoint(x: 10, y: 10), now: 1)
        c.oneFingerPan(.ended, at: CGPoint(x: 30, y: 10), now: 2)
        c.touchMode = .trackpad
        c.oneFingerPan(.began, at: CGPoint(x: 10, y: 10), now: 3)
        c.oneFingerPan(.ended, at: CGPoint(x: 30, y: 10), now: 4)
        XCTAssertTrue(inputs.isEmpty)
    }

    func testATrackpadClickAndDragHoldsTheButtonWhereThePointerIs() {
        let (c, _) = connected()
        inputs = []
        c.pointerButton(.left, down: true, at: CGPoint(x: 10, y: 10), now: 1)
        c.pointerMoved(to: CGPoint(x: 40, y: 20), at: 2)
        c.pointerButton(.left, down: false, at: CGPoint(x: 40, y: 20), now: 3)
        XCTAssertEqual(inputs, [
            .pointerMove(x: 10, y: 10), .button(button: .left, down: true),
            .pointerMove(x: 40, y: 20), .button(button: .left, down: false),
        ])
    }

    func testTwoFingersScrollTheRemoteAsFarAsTheyMoveOverTheDesktop() {
        let (c, _) = connected()
        c.viewResized(pixels: CGSize(width: 250, height: 250)) // scale 0.5
        inputs = []
        c.touchScroll(dx: 1, dy: -2, pointScale: 3, at: 1)
        XCTAssertEqual(inputs, [.scroll(dx: 24, dy: -48)], "3 px a point, at half size, times 4: 24 desktop px a point")
    }

    func testTheTrackpadCursorPansAZoomedDesktopAtTheEdge() {
        let (c, _) = connected()
        c.mode = .actualSize
        c.desktopResized(width: 1000, height: 1000) // the view shows 250...750
        c.pointerMoved(to: CGPoint(x: 250, y: 250), at: 1) // desktop (500, 500)
        let before = c.geometry.frame
        c.trackpadMoved(dx: 287.5, dy: 0, dt: 10, pointScale: 1, at: 2) // slowly (0.8) to view x 480, inside the margin
        XCTAssertEqual(c.pointer, PixelPoint(x: 730, y: 500))
        XCTAssertEqual(c.geometry.frame.minX, before.minX - 20, "panned so the cursor is 40 px in")
    }
}

/// A pasteboard the tests own.
@MainActor
final class FakePasteboard: PasteboardAccess {
    private(set) var changeCount = 0
    var text: String? {
        didSet { changeCount += 1 }
    }

    var parts: [ClipboardPart] = [] { didSet { changeCount += 1 } }
    func readRDP(includeFiles: Bool) throws -> [ClipboardPart]? {
        if !includeFiles, case .file = parts.first { return nil }
        return parts
    }
    func writeRDP(_ parts: [ClipboardPart]) -> Bool {
        self.parts = parts
        return true
    }

    var string: String? { text }

    var remoteChangeCount: Int?

    func setString(_ text: String) {
        self.text = text
    }
}

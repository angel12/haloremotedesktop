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
}

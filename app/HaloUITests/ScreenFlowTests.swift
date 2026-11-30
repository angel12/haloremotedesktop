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
        /// A point in the part of the screen that shows. The view reaches under the
        /// software keyboard (the Simulator may show it on connecting), and the
        /// floating toolbar sits just above the keyboard, so `y` is a fraction of
        /// the height above both.
        func point(_ x: CGFloat, _ y: CGFloat) -> XCUICoordinate {
            let frame = screen.frame
            var bottom = frame.maxY
            let keyboard = app.keyboards.firstMatch
            if keyboard.exists { bottom = min(bottom, keyboard.frame.minY) }
            let bar = app.descendants(matching: .any)["sessionToolbar"].firstMatch
            if bar.exists, bar.frame.minY > frame.minY, bar.frame.minY < bottom { bottom = bar.frame.minY }
            return screen.coordinate(withNormalizedOffset: .zero)
                .withOffset(CGVector(dx: frame.width * x, dy: (bottom - frame.minY) * y))
        }
        /// Taps the screen and returns where the remote saw the click.
        func click(at x: CGFloat, _ y: CGFloat) -> String? {
            let clicks = { TestServer.vncLog().filter { $0.hasPrefix("ptr 1 ") } }
            let before = clicks().count
            point(x, y).tap()
            XCTAssertTrue(TestServer.waitForVncLog { $0.filter { $0.hasPrefix("ptr 1 ") }.count > before })
            return clicks().last
        }

        // Trackpad (the default): taps click where the cursor is, wherever the finger is.
        let first = click(at: 0.2, 0.3)
        XCTAssertNotNil(first)
        XCTAssertEqual(click(at: 0.7, 0.6), first)

        // A double tap is still a double click: the second tap doesn't become a drag.
        let presses = { TestServer.vncLog().filter { $0.hasPrefix("ptr 1 ") }.count }
        let beforeDouble = presses()
        point(0.5, 0.5).doubleTap()
        XCTAssertTrue(TestServer.waitForVncLog { $0.filter { $0.hasPrefix("ptr 1 ") }.count >= beforeDouble + 2 },
                      "\(TestServer.vncLog().suffix(8))")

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

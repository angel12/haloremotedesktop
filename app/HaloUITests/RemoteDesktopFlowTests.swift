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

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

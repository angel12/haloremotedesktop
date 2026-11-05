import XCTest

/// SSH sessions on iPhone, against `test-sshd` on 127.0.0.1:2222 (user `halo`,
/// password `halo-test`), and one beside a Screen Sharing tab on `test-vncd`.
/// CI starts the servers; these skip when they aren't running.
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

    /// Leaving a focused connection field must not strand an animation transaction.
    @MainActor
    func testConnectionEditorReturnsToLibraryWithoutAnimationStall() {
        let app = XCUIApplication.freshUnlocked()
        for index in 0..<3 {
            addLocalComputer("navigation-\(index)", in: app)
            XCTAssertTrue(app.buttons["node-navigation-\(index)"].isHittable)
        }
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
        let search = app.searchFields.firstMatch
        XCTAssertTrue(search.exists)
        XCTAssertFalse(pill.frame.intersects(search.frame), "the pill sits above the search field, not on it")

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
    func testATerminalAndARemoteScreenSideBySideComeBackAfterRelaunch() throws {
        try XCTSkipUnless(TestServer.isRunning && TestServer.vncIsRunning, "needs test-sshd and test-vncd")
        let dataName = "uitest-\(UUID().uuidString)"
        var app = XCUIApplication.freshUnlocked(dataName: dataName)
        addLocalComputer("term", in: app)
        connectFirstTime("term", save: false, in: app)
        app.buttons["backToTree"].tap()
        XCTAssertTrue(app.buttons["sessionsPill"].waitForExistence(timeout: 5))
        addScreenSharingComputer("screen", in: app)
        connectScreenFirstTime("screen", save: false, in: app)

        // Switching between them leaves both connected; the toolbar is the screen's.
        let term = app.descendants(matching: .any)["tab-term"]
        let screen = app.descendants(matching: .any)["tab-screen"]
        term.tap()
        XCTAssertEqual(term.value as? String, "connected")
        XCTAssertFalse(app.descendants(matching: .any)["sessionToolbar"].exists)
        screen.tap()
        XCTAssertEqual(screen.value as? String, "connected")
        XCTAssertTrue(app.descendants(matching: .any)["sessionToolbar"].waitForExistence(timeout: 5))
        app.terminate()

        app = XCUIApplication.relaunchUnlocked(dataName: dataName)
        let pill = app.buttons["sessionsPill"]
        XCTAssertTrue(pill.waitForExistence(timeout: 5))
        XCTAssertEqual(pill.label, "2 sessions")
        pill.tap()
        for name in ["term", "screen"] {
            let tab = app.descendants(matching: .any)["tab-\(name)"]
            XCTAssertTrue(tab.waitForExistence(timeout: 5))
            XCTAssertEqual(tab.value as? String, "not connected")
        }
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

    /// The Proxmox API token type names its fields for a token and has no domain.
    @MainActor
    func testAnApiTokenIsCreatedWithTokenFields() throws {
        let app = XCUIApplication.freshUnlocked()
        app.buttons["credentialsButton"].tap()
        app.buttons["addCredential"].tap()
        app.buttons["addPasswordOrKey"].tap()
        let kind = app.buttons["credKind"]
        XCTAssertTrue(kind.waitForExistence(timeout: 5))
        XCTAssertTrue(app.textFields["credDomain"].exists)
        kind.tap()
        app.buttons["Proxmox API token"].tap()
        XCTAssertTrue(app.textFields["credDomain"].waitForNonExistence(timeout: 5))
        let user = app.textFields["credUser"]
        XCTAssertEqual(user.placeholderValue, "Token ID (user@realm!name)")
        let secret = app.secureTextFields["credPassword"]
        XCTAssertEqual(secret.placeholderValue, "Secret")
        let name = app.textFields["credName"]
        name.tap(); name.typeText("pve")
        user.tap(); user.typeText("halo@pve!console")
        secret.tap(); secret.typeText("token-secret")
        app.buttons["credSave"].tap()
        XCTAssertTrue(app.buttons["credential-pve"].waitForExistence(timeout: 5))
    }
    #endif
}

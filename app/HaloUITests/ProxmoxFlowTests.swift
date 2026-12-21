import XCTest

/// Proxmox Console on iPhone, against `test-pved` on 127.0.0.1:8007 (token
/// `halo@pve!test`, secret `halo-test-secret`), whose log port shows the API
/// requests it answered. These use only container 200 (`dns`): the unit
/// tests use VMs 100 and 101, and the guests' power state is the server's.
/// CI starts the server; these skip when it isn't running.
final class ProxmoxFlowTests: XCTestCase {
    #if os(iOS)
    /// How many of `test-pved`'s log lines start with `prefix`.
    private func count(_ prefix: String) -> Int {
        TestServer.pvedLog().filter { $0.hasPrefix(prefix) }.count
    }

    @MainActor
    func testATypedGuestConnectsPowersOffStartsAndThePickerChoosesIt() throws {
        // This end-to-end flow took 323s on a hosted simulator. Keep the
        // shorter default timeout for the rest of the suite.
        executionTimeAllowance = 480
        try XCTSkipUnless(TestServer.pvedIsRunning, "test-pved isn't listening on 127.0.0.1:8007")
        let app = XCUIApplication.freshUnlocked()
        addProxmoxComputer("pve", in: app)

        // Advanced: container 200 on pve1, typed.
        // The row reads "Guest, <summary>" to VoiceOver.
        let summary = app.staticTexts["guestSummary"]
        XCTAssertTrue(summary.waitForExistence(timeout: 5))
        XCTAssertTrue(summary.label.hasSuffix("None chosen"), summary.label)
        let advanced = app.buttons["Advanced"]
        advanced.scrollIntoView(in: app)
        advanced.tap()
        let node = app.textFields["guestNode"]
        XCTAssertTrue(node.waitForExistence(timeout: 5), app.debugDescription)
        node.scrollIntoView(in: app)
        node.tap(); node.typeText("pve1")
        let vmid = app.textFields["guestVmid"]
        vmid.tap(); vmid.typeText("200")
        let kind = app.buttons["guestKind"]
        kind.scrollIntoView(in: app)
        kind.tap()
        app.buttons["Container"].tap()
        let save = app.buttons["saveGuest"]
        save.scrollIntoView(in: app)
        save.tap()
        expectation(for: NSPredicate(format: "label ENDSWITH 'CT 200 on pve1'"), evaluatedWith: summary)
        waitForExpectations(timeout: 5)
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()

        // Connect: trust the server, then the token, saved to the computer.
        let row = app.buttons["node-pve"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.tap()
        let trust = app.buttons["certificateConnect"]
        XCTAssertTrue(trust.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(app.navigationBars["Trust This Server?"].exists)
        trust.tap()
        let user = app.textFields["promptUser"]
        XCTAssertTrue(user.waitForExistence(timeout: 10))
        user.tap(); user.typeText("halo@pve!test")
        let secret = app.secureTextFields["promptSecret"]
        secret.tap(); secret.typeText("halo-test-secret")
        XCTAssertTrue(app.buttons["proxmoxHelp"].exists)
        app.buttons["proxmoxHelp"].tap()
        let helpDone = app.buttons["proxmoxHelpDone"]
        XCTAssertTrue(helpDone.waitForExistence(timeout: 5), "the help sheet should open")
        XCTAssertTrue(app.staticTexts["Proxmox API Tokens"].exists)
        helpDone.tap()
        XCTAssertTrue(app.textFields["promptUser"].waitForExistence(timeout: 5))
        let saveToken = app.switches["promptSave"]
        saveToken.switches.firstMatch.tap()
        XCTAssertEqual(saveToken.value as? String, "1", "Save should be on")
        app.buttons["promptConnect"].tap()
        waitUntilConnected("pve", in: app)
        XCTAssertTrue(app.descendants(matching: .any)["graphicalSession"].exists)

        // The power menu: no Reset for a container; Cancel leaves it running.
        let stops = count("POST /nodes/pve1/lxc/200/status/stop")
        let starts = count("POST /nodes/pve1/lxc/200/status/start")
        // Menu items by label: Xcode 26's SDK (CI) drops identifiers on items inside a Menu.
        func menuItem(_ label: String) -> XCUIElement? {
            app.buttons.matching(identifier: label).allElementsBoundByIndex.first { $0.isHittable }
        }
        app.buttons["powerMenu"].tap()
        XCTAssertTrue(app.buttons["Stop"].firstMatch.waitForExistence(timeout: 5), app.debugDescription)
        XCTAssertNotNil(menuItem("Reboot"))
        XCTAssertNotNil(menuItem("Shut Down"))
        XCTAssertNil(menuItem("Reset"))
        try XCTUnwrap(menuItem("Stop"), "the menu's Stop").tap()
        let alert = app.alerts["Stop CT 200?"]
        XCTAssertTrue(alert.waitForExistence(timeout: 5), app.debugDescription)
        // An alert lists each of its buttons twice; tap the first.
        alert.buttons["Cancel"].firstMatch.tap()
        XCTAssertEqual(count("POST /nodes/pve1/lxc/200/status/stop"), stops)

        // Stop: the off screen, then Start brings the console back.
        app.buttons["powerMenu"].tap()
        XCTAssertTrue(app.buttons["Stop"].firstMatch.waitForExistence(timeout: 5))
        try XCTUnwrap(menuItem("Stop"), "the menu's Stop").tap()
        XCTAssertTrue(alert.waitForExistence(timeout: 5))
        alert.buttons["Stop"].firstMatch.tap()
        let message = app.staticTexts["overlayMessage"]
        XCTAssertTrue(message.waitForExistence(timeout: 30))
        XCTAssertEqual(message.label, "CT 200 is off")
        XCTAssertEqual(app.descendants(matching: .any)["tab-pve"].value as? String, "off")
        XCTAssertEqual(count("POST /nodes/pve1/lxc/200/status/stop"), stops + 1)
        app.buttons["overlayStart"].tap()
        waitUntilConnected("pve", in: app)
        XCTAssertEqual(count("POST /nodes/pve1/lxc/200/status/start"), starts + 1)

        // The picker: the certificate and token are saved, so it lists the guests; picking names it.
        app.buttons["backToTree"].tap()
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.swipeLeft()
        app.buttons["edit-pve"].tap()
        let link = app.buttons["link-Proxmox Console (default)"]
        link.scrollIntoView(in: app)
        link.tap()
        let choose = app.buttons["chooseGuest"]
        XCTAssertTrue(choose.waitForExistence(timeout: 5))
        choose.tap()
        let dns = app.buttons["guest-200"]
        XCTAssertTrue(dns.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(app.buttons["guest-100"].exists)
        dns.tap()
        expectation(for: NSPredicate(format: "label ENDSWITH 'dns · CT 200 on pve1'"), evaluatedWith: summary)
        waitForExpectations(timeout: 5)
    }
    #endif
}

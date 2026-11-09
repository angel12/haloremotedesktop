import XCTest

/// Spec §7: a second vault beside the first, sessions from both, a folder copied across,
/// then a relaunch where each vault unlocks and its tabs come back. Test builds have no
/// iCloud container, so both vaults are Local.
final class MultipleVaultsFlowTests: XCTestCase {
    #if os(iOS)
    @MainActor
    func testTwoVaultsCopyAFolderAndTabsComeBackAfterARelaunch() throws {
        let dataName = "uitest-\(UUID().uuidString)"
        let app = XCUIApplication.freshUnlocked(dataName: dataName)

        // Halo: Kit ▸ beta, and alpha at the top. 192.0.2.x never answers, so no prompt appears.
        app.addFolder("Kit")
        app.buttons["node-Kit"].tap()
        app.addComputer("beta", address: "192.0.2.2")
        XCTAssertTrue(app.buttons["node-beta"].waitForExistence(timeout: 5))
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.addComputer("alpha", address: "192.0.2.1")
        XCTAssertTrue(app.buttons["node-alpha"].waitForExistence(timeout: 5))

        // Work, a second Local vault, with gamma.
        app.addVault("Work", passphrase: "work passphrase")
        XCTAssertTrue(app.element("vaultHeader-Work").waitForExistence(timeout: 10))
        app.addComputer("gamma", address: "192.0.2.3", in: "Work")
        XCTAssertTrue(app.buttons["node-gamma"].waitForExistence(timeout: 5))

        // Copy Kit into Work: a Kit in each vault.
        app.buttons["node-Kit"].firstMatch.press(forDuration: 1.0)
        app.buttons["Copy to Vault"].tap()
        let work = app.buttons["copyToVault-Work"]
        if work.waitForExistence(timeout: 2) { work.tap() } else { app.buttons["Work"].firstMatch.tap() }
        let kits = app.buttons.matching(identifier: "node-Kit")
        let copied = NSPredicate(format: "count == 2")
        XCTAssertEqual(XCTWaiter.wait(for: [XCTNSPredicateExpectation(predicate: copied, object: kits)], timeout: 10),
                       .completed, app.debugDescription)

        // A session from each vault.
        app.buttons["node-alpha"].tap()
        XCTAssertTrue(app.descendants(matching: .any)["tab-alpha"].waitForExistence(timeout: 10))
        app.buttons["backToTree"].tap()
        let gamma = app.buttons["node-gamma"]
        gamma.scrollIntoView(in: app)
        gamma.tap()
        XCTAssertTrue(app.descendants(matching: .any)["tab-gamma"].waitForExistence(timeout: 10))
        app.terminate()

        // Relaunch: the lock screen unlocks Halo (the first vault); Work unlocks from its section.
        let again = XCUIApplication.relaunchUnlocked(dataName: dataName)
        again.unlockVault("Work", passphrase: "work passphrase")
        XCTAssertEqual(again.buttons.matching(identifier: "node-Kit").count, 2)
        let pill = again.buttons["sessionsPill"]
        XCTAssertTrue(pill.waitForExistence(timeout: 10))
        pill.tap()
        let alphaTab = again.descendants(matching: .any)["tab-alpha"]
        let gammaTab = again.descendants(matching: .any)["tab-gamma"]
        XCTAssertTrue(alphaTab.waitForExistence(timeout: 10), again.debugDescription)
        XCTAssertTrue(gammaTab.exists)
        XCTAssertLessThan(alphaTab.frame.minX, gammaTab.frame.minX, "the tab order survives")
    }
    #endif
}

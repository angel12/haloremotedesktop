import XCTest

/// Admin recovery end to end (server recovery spec §5.2–§5.3), against `test-halo-server`
/// (skipped without it). Needs a freshly started `test-halo-server`: bea gets new keys, and a
/// second run against the same server finds bea's earlier vaults and history. The test ends by
/// changing bea's passphrase back to the seeded one, so later tests still unlock her key pair.
///
/// bea makes a server vault (recoverable by admins: the server has a recovery key) with a
/// computer. On a second device she has lost her passphrase and Recovery Key: she asks for
/// recovery under a new passphrase and waits. cy, the seeded Recovery admin, approves. bea's
/// second device, launched again, unlocks with the new passphrase and has the vault and its
/// computer back, with the recovery in the vault's History and her Account Activity. One
/// launch after another, as one XCUITest run drives one simulator.
final class RecoveryFlowTests: XCTestCase {
    #if os(iOS)
    private static let seededPassphrase = "halo-test-passphrase"
    private static let newPassphrase = "bea new passphrase"

    @MainActor
    func testALostPassphraseIsRecoveredByARecoveryAdmin() throws {
        try XCTSkipUnless(TestServer.haloServerIsRunning, "test-halo-server isn't running")
        let suffix = String(UUID().uuidString.prefix(8))
        let vaultName = "Bea Vault \(suffix)"
        let computer = "bea-box"
        let secondDevice = "uitest-\(UUID().uuidString)"

        // 1. bea: a server vault with a computer; recovery is on.
        let bea = XCUIApplication.launchedForServer(dataName: "uitest-\(UUID().uuidString)", reset: true)
        bea.buttons["signInToServer"].tap()
        bea.signInToHaloServer(user: "bea")
        bea.setUpOrUnlockKeyPair(passphrase: Self.seededPassphrase)
        let header = bea.createServerVault(vaultName)
        bea.addComputer(computer, address: "192.0.2.20")
        XCTAssertTrue(bea.buttons["node-\(computer)"].waitForExistence(timeout: 30))
        XCTAssertTrue(header.waitForLabel(containing: "Synced", timeout: 30), header.label)
        openMembers(in: bea)
        let state = bea.labelled(containing: "Recoverable by admins")
        state.scrollIntoView(in: bea)
        XCTAssertTrue(state.waitForExistence(timeout: 30), bea.debugDescription)
        closeMembers(in: bea)
        bea.terminate()

        // 2. bea on another device, both secrets lost: asks for recovery under a new passphrase.
        let lost = XCUIApplication.launchedForServer(dataName: secondDevice, reset: true)
        lost.buttons["signInToServer"].tap()
        lost.signInToHaloServer(user: "bea")
        let lostKeys = lost.buttons["lostKeys"]
        XCTAssertTrue(lostKeys.waitForExistence(timeout: 30), lost.debugDescription)
        lostKeys.tap()
        let username = lost.textFields["lostKeysUsername"]
        XCTAssertTrue(username.waitForExistence(timeout: 10), lost.debugDescription)
        username.tap(); username.typeText("bea")
        lost.buttons["lostKeysContinue"].tap()
        let pass = lost.secureTextFields["passphrase"]
        XCTAssertTrue(pass.waitForExistence(timeout: 10), lost.debugDescription)
        pass.tap(); pass.typeText(Self.newPassphrase)
        let confirm = lost.secureTextFields["confirmPassphrase"]
        confirm.tap(); confirm.typeText(Self.newPassphrase)
        lost.buttons["create"].tap()
        let code = lost.staticTexts["recoveryCode"]
        XCTAssertTrue(code.waitForExistence(timeout: 60), lost.debugDescription)
        let lastGroup = lost.textFields["lastGroup"]
        lastGroup.tap(); lastGroup.typeText(String(code.text.split(separator: "-").last ?? ""))
        lost.buttons["continue"].tap()
        let waiting = lost.element("recoveryRequestState")
        XCTAssertTrue(waiting.waitForExistence(timeout: 20), lost.debugDescription)
        XCTAssertTrue(waiting.waitForLabel(containing: "Waiting for a Recovery admin", timeout: 20), waiting.label)
        XCTAssertTrue(lost.element("recoveryFingerprint").waitForExistence(timeout: 20), lost.debugDescription)
        XCTAssertTrue(lost.buttons["cancelRecoveryRequest"].exists)
        lost.terminate()

        // 3. cy, the Recovery admin: approves bea's request. With no vault the app stays on
        // Welcome (no Settings), so cy makes one first.
        let cy = XCUIApplication.launchedForServer(dataName: "uitest-\(UUID().uuidString)", reset: true)
        cy.buttons["signInToServer"].tap()
        cy.signInToHaloServer(user: "cy")
        cy.setUpOrUnlockKeyPair(passphrase: Self.seededPassphrase)
        cy.createServerVault("Cy Vault \(suffix)")
        cy.buttons["settingsButton"].tap()
        let account = cy.buttons["serverAccount-127.0.0.1"]
        account.scrollIntoView(in: cy)
        XCTAssertTrue(account.waitForExistence(timeout: 30), cy.debugDescription)
        account.tap()
        XCTAssertTrue(cy.buttons["renameDevice"].waitForExistence(timeout: 10), cy.debugDescription)
        let recovery = cy.buttons["serverRecovery"]
        recovery.scrollIntoView(in: cy)
        XCTAssertTrue(recovery.waitForExistence(timeout: 10), cy.debugDescription)
        recovery.tap()
        // One open request per person: an earlier run's would have been bea's latest anyway.
        let request = cy.buttons["recoveryRequest-bea"].firstMatch
        XCTAssertTrue(request.waitForExistence(timeout: 30), cy.debugDescription)
        request.tap()
        let approve = cy.buttons["approveRecovery"]
        XCTAssertTrue(approve.waitForExistence(timeout: 10), cy.debugDescription)
        XCTAssertTrue(cy.element("recoveryRequestFingerprint").exists)
        XCTAssertTrue(approve.waitForEnabled(timeout: 10), cy.debugDescription)
        approve.tap()
        XCTAssertTrue(approve.waitForNonExistence(timeout: 120), cy.debugDescription)
        XCTAssertTrue(cy.buttons["recoveryRequest-bea"].waitForNonExistence(timeout: 30), cy.debugDescription)
        XCTAssertFalse(cy.element("recoveryError").exists, cy.debugDescription)
        cy.terminate()

        // 4. bea's second device again: no Keychain, so it signs in again; the new passphrase
        // unlocks the new keys, and the vault comes back with its computer.
        let back = XCUIApplication.launchedForServer(dataName: secondDevice, reset: false)
        back.buttons["signInToServer"].tap()
        back.signInToHaloServer(user: "bea")
        back.setUpOrUnlockKeyPair(passphrase: Self.newPassphrase)
        let add = back.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'addServerVault-'")).firstMatch
        XCTAssertTrue(add.waitForExistence(timeout: 30), back.debugDescription)
        // The picker shows short ids (a vault's name is inside it), and an earlier run against
        // the same server left more of bea's vaults: add them all.
        var added = 0
        while add.exists && added < 10 {
            add.tap()
            added += 1
            _ = add.waitForNonExistence(timeout: 2)
        }
        back.buttons["serverVaultsDone"].tap()
        XCTAssertTrue(back.element("vaultHeader-\(vaultName)").waitForExistence(timeout: 30), back.debugDescription)
        XCTAssertTrue(back.buttons["node-\(computer)"].waitForExistence(timeout: 30), back.debugDescription)

        openMembers(in: back)
        let history = back.buttons["vaultHistory"]
        history.scrollIntoView(in: back)
        XCTAssertTrue(history.waitForExistence(timeout: 10), back.debugDescription)
        history.tap()
        XCTAssertTrue(back.labelled(containing: "Admin recovery gave bea new keys").waitForExistence(timeout: 30),
                      back.debugDescription)
        back.navigationBars["History"].buttons.element(boundBy: 0).tap()
        closeMembers(in: back)

        back.buttons["settingsButton"].tap()
        let backAccount = back.buttons["serverAccount-127.0.0.1"]
        backAccount.scrollIntoView(in: back)
        XCTAssertTrue(backAccount.waitForExistence(timeout: 30), back.debugDescription)
        backAccount.tap()
        XCTAssertTrue(back.buttons["renameDevice"].waitForExistence(timeout: 10), back.debugDescription)
        let activity = back.buttons["accountActivity"]
        activity.scrollIntoView(in: back)
        XCTAssertTrue(activity.waitForExistence(timeout: 10), back.debugDescription)
        activity.tap()
        XCTAssertTrue(back.labelled(containing: "Recovery approved").waitForExistence(timeout: 30), back.debugDescription)
        XCTAssertTrue(back.labelled(containing: "Signed in").waitForExistence(timeout: 10), back.debugDescription)

        // Back to the seeded passphrase, so later tests (SharedVaultFlowTests) still unlock bea.
        back.navigationBars["Account Activity"].buttons.element(boundBy: 0).tap()
        let change = back.buttons["changeHaloPassphrase"]
        change.scrollIntoView(in: back)
        XCTAssertTrue(change.waitForExistence(timeout: 10), back.debugDescription)
        change.tap()
        let old = back.secureTextFields["oldHaloPassphrase"]
        XCTAssertTrue(old.waitForExistence(timeout: 10), back.debugDescription)
        old.tap(); old.typeText(Self.newPassphrase)
        let new = back.secureTextFields["newHaloPassphrase"]
        new.tap(); new.typeText(Self.seededPassphrase)
        let again = back.secureTextFields["confirmHaloPassphrase"]
        again.tap(); again.typeText(Self.seededPassphrase)
        back.buttons["submitHaloPassphrase"].tap()
        XCTAssertTrue(old.waitForNonExistence(timeout: 60), back.debugDescription)
    }
    #endif
}

#if os(iOS)
extension XCTestCase {
    /// Settings ▸ Members… (a section header's context menu isn't reachable on iPhone).
    @MainActor
    func openMembers(in app: XCUIApplication) {
        app.buttons["settingsButton"].tap()
        let members = app.buttons["settingsMembers"]
        members.scrollIntoView(in: app)
        XCTAssertTrue(members.waitForExistence(timeout: 10), app.debugDescription)
        members.tap()
        XCTAssertTrue(app.element("membersList").waitForExistence(timeout: 30), app.debugDescription)
    }

    /// Closes the Members sheet and Settings.
    @MainActor
    func closeMembers(in app: XCUIApplication) {
        app.buttons["membersDone"].tap()
        let done = app.buttons["settingsDone"]
        XCTAssertTrue(done.waitForExistence(timeout: 30))
        done.tap()
    }
}

extension XCUIApplication {
    /// The server vault picker's New vault, after the key pair step.
    @discardableResult
    func createServerVault(_ name: String, fieldTimeout: TimeInterval = 20,
                           headerTimeout: TimeInterval = 30) -> XCUIElement {
        let field = textFields["newServerVaultName"]
        XCTAssertTrue(field.waitForExistence(timeout: fieldTimeout), debugDescription)
        field.tap(); field.typeText(name)
        buttons["createServerVault"].tap()
        let header = element("vaultHeader-\(name)")
        XCTAssertTrue(header.waitForExistence(timeout: headerTimeout), debugDescription)
        return header
    }
}

private extension XCUIApplication {
    /// Any element whose label contains `text` (combined rows, toggle captions).
    func labelled(containing text: String) -> XCUIElement {
        descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }
}

private extension XCUIElement {
    func waitForEnabled(timeout: TimeInterval) -> Bool {
        XCTWaiter.wait(for: [XCTNSPredicateExpectation(predicate: NSPredicate(format: "isEnabled == true"),
                                                       object: self)], timeout: timeout) == .completed
    }
}
#endif

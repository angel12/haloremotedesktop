import XCTest

/// Shared server vaults (slice 3 spec §7), against `test-halo-server` (skipped without it):
/// ada, who has no key pair yet, sets one up through the app, makes a vault with a computer and
/// shares it with bea as a Viewer with no credentials. bea (a fresh data folder, her seeded key
/// pair) adds it from "Vault from host…", sees it View only, and connecting asks for a sign-in
/// with Save for me (when `test-sshd` is running too). ada removes bea; bea's next launch shows
/// "Access removed". One launch after another, as one XCUITest run drives one simulator.
final class SharedVaultFlowTests: XCTestCase {
    #if os(iOS)
    private static let beaPassphrase = "halo-test-passphrase"

    /// Settings ▸ Members… (a section header's context menu isn't reachable on iPhone).
    @MainActor
    private func openMembers(in app: XCUIApplication) {
        app.buttons["settingsButton"].tap()
        let members = app.buttons["settingsMembers"]
        members.scrollIntoView(in: app)
        XCTAssertTrue(members.waitForExistence(timeout: 10), app.debugDescription)
        members.tap()
        XCTAssertTrue(app.element("membersList").waitForExistence(timeout: 30), app.debugDescription)
    }

    /// Closes the Members sheet and Settings.
    @MainActor
    private func closeMembers(in app: XCUIApplication) {
        app.buttons["membersDone"].tap()
        let done = app.buttons["settingsDone"]
        XCTAssertTrue(done.waitForExistence(timeout: 5))
        done.tap()
    }

    /// A computer at 127.0.0.1 whose SSH connection uses port 2222 (`test-sshd`).
    @MainActor
    private func addSshComputer(_ name: String, in app: XCUIApplication) {
        app.addComputer(name, address: "127.0.0.1")
        let row = app.buttons["node-\(name)"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        guard TestServer.isRunning else { return }
        row.swipeLeft()
        app.buttons["edit-\(name)"].tap()
        let sshLink = app.buttons["link-SSH (default)"]
        sshLink.scrollIntoView(in: app)
        sshLink.tap()
        let port = app.textFields["input-port"]
        XCTAssertTrue(port.waitForExistence(timeout: 5))
        port.tap()
        port.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 6) + "2222")
        let other = app.textFields.allElementsBoundByIndex.first { $0.identifier != "input-port" && $0.exists && $0.isHittable }
        other?.tap()
        other?.typeText("\n")
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 5))
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()
        XCTAssertTrue(row.waitForExistence(timeout: 5))
    }

    @MainActor
    func testAViewerJoinsASharedVaultIsRemovedAndSeesAccessRemoved() throws {
        try XCTSkipUnless(TestServer.haloServerIsRunning, "test-halo-server isn't running")
        let tag = Int.random(in: 1000...9999)
        let vaultName = "Shared \(tag)"
        let computer = "web\(tag)"
        let adaData = "uitest-\(UUID().uuidString)"
        let beaData = "uitest-\(UUID().uuidString)"

        // ada: key pair, a server vault with a computer, then bea added as Viewer with scope None.
        let ada = XCUIApplication.launchedForServer(dataName: adaData, reset: true)
        ada.buttons["signInToServer"].tap()
        ada.signInToHaloServer()
        ada.setUpOrUnlockKeyPair()
        let name = ada.textFields["newServerVaultName"]
        XCTAssertTrue(name.waitForExistence(timeout: 20), ada.debugDescription)
        name.tap(); name.typeText(vaultName)
        ada.buttons["createServerVault"].tap()
        let adaHeader = ada.element("vaultHeader-\(vaultName)")
        XCTAssertTrue(adaHeader.waitForExistence(timeout: 20), ada.debugDescription)
        addSshComputer(computer, in: ada)
        XCTAssertTrue(adaHeader.waitForLabel(containing: "Synced", timeout: 30), adaHeader.label)

        openMembers(in: ada)
        // The list loads from the server after the sheet opens; Managers then get Add Member….
        XCTAssertTrue(ada.element("member-ada").waitForExistence(timeout: 30), ada.debugDescription)
        let addMember = ada.buttons["addMember"]
        XCTAssertTrue(addMember.waitForExistence(timeout: 10), ada.debugDescription)
        addMember.tap()
        let search = ada.textFields["memberSearch"]
        XCTAssertTrue(search.waitForExistence(timeout: 10), ada.debugDescription)
        search.tap(); search.typeText("bea")
        let result = ada.element("memberResult-bea")
        XCTAssertTrue(result.waitForExistence(timeout: 20), ada.debugDescription)
        result.tap()
        // Role Viewer and scope No credentials are the defaults.
        XCTAssertTrue(ada.element("memberRole").waitForExistence(timeout: 5))
        XCTAssertTrue(ada.element("memberScope").exists)
        ada.buttons["memberAddConfirm"].tap()
        XCTAssertTrue(ada.element("member-bea").waitForExistence(timeout: 60), ada.debugDescription)
        closeMembers(in: ada)
        ada.terminate()

        // bea: signs in with her seeded key pair, adds the vault shared by ada.
        let bea = XCUIApplication.launchedForServer(dataName: beaData, reset: true)
        bea.buttons["signInToServer"].tap()
        bea.signInToHaloServer(user: "bea")
        bea.setUpOrUnlockKeyPair(passphrase: Self.beaPassphrase)
        let add = bea.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'addServerVault-'")).firstMatch
        XCTAssertTrue(add.waitForExistence(timeout: 30), bea.debugDescription)
        let sharedBy = bea.element(String(add.identifier.replacingOccurrences(of: "addServerVault-", with: "sharedBy-")))
        XCTAssertTrue(sharedBy.waitForExistence(timeout: 10), bea.debugDescription)
        XCTAssertTrue(sharedBy.label.contains("Shared by ada"), sharedBy.label)
        add.tap()
        bea.buttons["serverVaultsDone"].tap()
        let beaHeader = bea.element("vaultHeader-\(vaultName)")
        XCTAssertTrue(beaHeader.waitForExistence(timeout: 30), bea.debugDescription)
        XCTAssertTrue(bea.buttons["node-\(computer)"].waitForExistence(timeout: 30), bea.debugDescription)

        // View only: the badge shows and nothing can be added.
        XCTAssertTrue(beaHeader.waitForLabel(containing: "View only", timeout: 30), beaHeader.label)
        bea.element("addMenu").tap()
        let newComputer = bea.element("newComputer")
        XCTAssertTrue(newComputer.waitForExistence(timeout: 5))
        XCTAssertFalse(newComputer.isEnabled, "a Viewer can't add computers")
        XCTAssertFalse(bea.element("newFolder").isEnabled)
        bea.coordinate(withNormalizedOffset: CGVector(dx: 0.1, dy: 0.9)).tap()

        // Connecting: no credential bea can read, so the prompt offers Save for me (not Save to
        // this computer, which a Viewer can't).
        if TestServer.isRunning {
            bea.buttons["node-\(computer)"].tap()
            let trust = bea.buttons["trustConnect"]
            XCTAssertTrue(trust.waitForExistence(timeout: 10), bea.debugDescription)
            trust.tap()
            let user = bea.textFields["promptUser"]
            XCTAssertTrue(user.waitForExistence(timeout: 10))
            XCTAssertTrue(bea.switches["promptSaveForMe"].exists, "Save for me is offered")
            XCTAssertFalse(bea.switches["promptSave"].exists, "a Viewer can't save to the computer")
            user.tap(); user.typeText("halo")
            let secret = bea.secureTextFields["promptSecret"]
            secret.tap(); secret.typeText("halo-test")
            let toggle = bea.switches["promptSaveForMe"]
            toggle.switches.firstMatch.tap()
            XCTAssertEqual(toggle.value as? String, "1", "Save for me should be on")
            bea.buttons["promptConnect"].tap()
            waitUntilConnected(computer, in: bea)
            bea.buttons["backToTree"].tap()
            // It is kept once the connection worked: listed under My saved sign-ins.
            XCTAssertTrue(bea.buttons["sessionsPill"].waitForExistence(timeout: 5))
            openMembers(in: bea)
            let saved = bea.buttons["deleteSavedSignIn-\(computer)"]
            saved.scrollIntoView(in: bea)
            XCTAssertTrue(saved.waitForExistence(timeout: 10), bea.debugDescription)
            closeMembers(in: bea)
        }
        bea.terminate()

        // ada again: signs in again and removes bea.
        let ada2 = XCUIApplication.launchedForServer(dataName: adaData, reset: false)
        let again = ada2.buttons["lockSignInAgain-127.0.0.1"]
        XCTAssertTrue(again.waitForExistence(timeout: 20), ada2.debugDescription)
        again.tap()
        ada2.signInToHaloServer()
        ada2.setUpOrUnlockKeyPair()
        XCTAssertTrue(ada2.buttons["node-\(computer)"].waitForExistence(timeout: 30), ada2.debugDescription)
        openMembers(in: ada2)
        XCTAssertTrue(ada2.element("member-bea").waitForExistence(timeout: 30), ada2.debugDescription)
        ada2.element("memberActions-bea").tap()
        let remove = ada2.element("memberRemove-bea")
        XCTAssertTrue(remove.waitForExistence(timeout: 5), ada2.debugDescription)
        remove.tap()
        let confirm = ada2.buttons["memberRemoveConfirm"].firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 5), ada2.debugDescription)
        confirm.tap()
        XCTAssertTrue(ada2.element("member-bea").waitForNonExistence(timeout: 60), ada2.debugDescription)
        closeMembers(in: ada2)
        ada2.terminate()

        // bea again: signs in again; the vault says her access was removed.
        let bea2 = XCUIApplication.launchedForServer(dataName: beaData, reset: false)
        let beaAgain = bea2.buttons["lockSignInAgain-127.0.0.1"]
        XCTAssertTrue(beaAgain.waitForExistence(timeout: 20), bea2.debugDescription)
        beaAgain.tap()
        bea2.signInToHaloServer(user: "bea")
        bea2.setUpOrUnlockKeyPair(passphrase: Self.beaPassphrase)
        XCTAssertTrue(bea2.element("vaultGone-\(vaultName)").waitForExistence(timeout: 60), bea2.debugDescription)
        XCTAssertTrue(bea2.buttons["removeGoneVault-\(vaultName)"].exists)
    }
    #endif
}

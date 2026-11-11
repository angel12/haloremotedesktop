import XCTest

/// Directory accounts and group rules (slice 4 spec), against `test-halo-server` (skipped
/// without it). ada (local) makes the vault "Ops" with a credential and adds a halo-ops
/// Viewer/None rule. dana (a directory user, a fresh data folder) signs in: two-factor
/// setup, key pair, no Change Password. ada signs in again and her app fulfils dana's grant
/// ("via halo-ops"). dana signs in again and adds Ops from "Vault from host…": View only, the
/// computer visible and the credential not. One launch after another, as one XCUITest run
/// drives one simulator. It needs a freshly started `test-halo-server` (dana must not have
/// enrolled yet): restart the server before running it again.
final class DirectoryFlowTests: XCTestCase {
    #if os(iOS)
    private static let danaPassword = "directory-pass"

    @MainActor
    private func openMembers(in app: XCUIApplication) {
        app.buttons["settingsButton"].tap()
        let members = app.buttons["settingsMembers"]
        members.scrollIntoView(in: app)
        XCTAssertTrue(members.waitForExistence(timeout: 10), app.debugDescription)
        members.tap()
        XCTAssertTrue(app.element("membersList").waitForExistence(timeout: 30), app.debugDescription)
    }

    @MainActor
    private func closeMembers(in app: XCUIApplication) {
        app.buttons["membersDone"].tap()
        let done = app.buttons["settingsDone"]
        XCTAssertTrue(done.waitForExistence(timeout: 5))
        done.tap()
    }

    /// Sign In Again from the lock screen as `user`, then unlock the key pair.
    @MainActor
    private func signInAgain(_ app: XCUIApplication, as user: String, password: String? = nil, directory: Bool = false) {
        let again = app.buttons["lockSignInAgain-127.0.0.1"]
        XCTAssertTrue(again.waitForExistence(timeout: 30), app.debugDescription)
        again.tap()
        if directory {
            app.signInToHaloServer(user: user, password: password ?? TestServer.haloServerPassword, codeFor: user)
        } else {
            app.signInToHaloServer(user: user)
        }
        app.setUpOrUnlockKeyPair()
    }

    @MainActor
    func testADirectoryUserJoinsAVaultThroughAGroupRule() throws {
        try XCTSkipUnless(TestServer.haloServerIsRunning, "test-halo-server isn't running")
        let tag = Int.random(in: 1000...9999)
        let vaultName = "Ops \(tag)"
        let computer = "ops\(tag)"
        let key = "Laptop\(tag)"
        let adaData = "uitest-\(UUID().uuidString)"
        let danaData = "uitest-\(UUID().uuidString)"

        // 1. ada: a vault with a computer and a credential, and the halo-ops rule.
        let ada = XCUIApplication.launchedForServer(dataName: adaData, reset: true)
        ada.buttons["signInToServer"].tap()
        ada.signInToHaloServer()
        ada.setUpOrUnlockKeyPair()
        let name = ada.textFields["newServerVaultName"]
        XCTAssertTrue(name.waitForExistence(timeout: 30), ada.debugDescription)
        name.tap(); name.typeText(vaultName)
        ada.buttons["createServerVault"].tap()
        let adaHeader = ada.element("vaultHeader-\(vaultName)")
        XCTAssertTrue(adaHeader.waitForExistence(timeout: 30), ada.debugDescription)
        ada.addComputer(computer, address: "192.0.2.20")
        XCTAssertTrue(ada.buttons["node-\(computer)"].waitForExistence(timeout: 10), ada.debugDescription)
        XCTAssertTrue(adaHeader.waitForLabel(containing: "Synced", timeout: 60), adaHeader.label)
        ada.buttons["credentialsButton"].tap()
        ada.buttons["addCredential"].tap()
        ada.buttons["generateSshKey"].tap()
        let keyName = ada.textFields["keyName"]
        XCTAssertTrue(keyName.waitForExistence(timeout: 10), ada.debugDescription)
        keyName.tap(); keyName.typeText(key)
        ada.buttons["generateKey"].tap()
        XCTAssertTrue(ada.staticTexts["publicKeyLine"].waitForExistence(timeout: 20), ada.debugDescription)
        ada.buttons["generateDone"].tap()
        XCTAssertTrue(ada.buttons["credential-\(key)"].waitForExistence(timeout: 10), ada.debugDescription)
        let credentialsDone = ada.buttons["credentialsDone"]
        if credentialsDone.waitForExistence(timeout: 3) { credentialsDone.tap() }
        XCTAssertTrue(adaHeader.waitForLabel(containing: "Synced", timeout: 60), adaHeader.label)

        openMembers(in: ada)
        XCTAssertTrue(ada.element("member-ada").waitForExistence(timeout: 30), ada.debugDescription)
        let groups = ada.element("members.groups")
        groups.scrollIntoView(in: ada)
        XCTAssertTrue(groups.waitForExistence(timeout: 10), ada.debugDescription)
        let addRule = ada.buttons["members.groups.add"]
        addRule.scrollIntoView(in: ada)
        XCTAssertTrue(addRule.waitForExistence(timeout: 10), ada.debugDescription)
        addRule.tap()
        let search = ada.textFields["groups.search"]
        XCTAssertTrue(search.waitForExistence(timeout: 10), ada.debugDescription)
        search.tap(); search.typeText("halo-o")
        let result = ada.element("groups.result.halo-ops")
        XCTAssertTrue(result.waitForExistence(timeout: 30), ada.debugDescription)
        result.tap()
        let viewer = ada.buttons["groups.role.viewer"]
        XCTAssertTrue(viewer.waitForExistence(timeout: 10), ada.debugDescription)
        viewer.tap()
        ada.buttons["groups.scope.none"].tap()
        ada.buttons["groups.save"].tap()
        let rule = ada.element("groupRule-halo-ops")
        XCTAssertTrue(rule.waitForExistence(timeout: 60), ada.debugDescription)
        closeMembers(in: ada)
        ada.terminate()

        // 2. dana (directory): two-factor setup and key pair.
        let dana = XCUIApplication.launchedForServer(dataName: danaData, reset: true)
        dana.buttons["signInToServer"].tap()
        dana.signInToHaloServer(user: "dana", password: Self.danaPassword, codeFor: "dana", enrolling: true)
        // A fresh server has never seen dana, so it asks her to set up two-factor.
        let enrolCode = dana.textFields["server.enrol.code"]
        let signInCode = dana.textFields["server.signin.code"]
        let either = NSPredicate { _, _ in enrolCode.exists || signInCode.exists }
        _ = XCTWaiter.wait(for: [XCTNSPredicateExpectation(predicate: either, object: nil)], timeout: 60)
        XCTAssertFalse(signInCode.exists, "restart test-halo-server: this story needs a fresh server (dana is already enrolled)")
        XCTAssertTrue(enrolCode.exists, dana.debugDescription)
        XCTAssertTrue(dana.element("server.enrol.secret").exists, dana.debugDescription)
        let first = TestServer.haloServerCode(for: "dana")
        XCTAssertEqual(first.count, 6, first)
        enrolCode.tap(); enrolCode.typeText(first)
        dana.buttons["server.enrol.continue"].tap()
        dana.setUpOrUnlockKeyPair()
        // Signed in with no vaults yet: the sign-in sheet's vault list, then Done.
        let done = dana.buttons["serverVaultsDone"]
        XCTAssertTrue(done.waitForExistence(timeout: 30), dana.debugDescription)
        done.tap()
        // With no vault yet, Welcome has no Settings: the account is checked in step 4.
        XCTAssertTrue(dana.buttons["createVault"].waitForExistence(timeout: 10), dana.debugDescription)
        dana.terminate()

        // 3. ada again: signs in again; her app fulfils dana's pending grant.
        let ada2 = XCUIApplication.launchedForServer(dataName: adaData, reset: false)
        signInAgain(ada2, as: "ada")
        XCTAssertTrue(ada2.buttons["node-\(computer)"].waitForExistence(timeout: 30), ada2.debugDescription)
        openMembers(in: ada2)
        XCTAssertTrue(ada2.element("member-dana").waitForExistence(timeout: 120), ada2.debugDescription)
        XCTAssertTrue(ada2.element("members.viaGroups.dana").waitForExistence(timeout: 120), ada2.debugDescription)
        XCTAssertTrue(ada2.element("members.viaGroups.dana").label.contains("halo-ops"), ada2.element("members.viaGroups.dana").label)
        closeMembers(in: ada2)
        ada2.terminate()

        // 4. dana again: adds Ops from the host, View only, the computer but no credential.
        let dana2 = XCUIApplication.launchedForServer(dataName: danaData, reset: false)
        // No vault, so no lock screen: Welcome's Sign in to a server, as dana again.
        dana2.buttons["signInToServer"].tap()
        dana2.signInToHaloServer(user: "dana", password: Self.danaPassword, codeFor: "dana")
        dana2.setUpOrUnlockKeyPair()
        let rows = dana2.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'addServerVault-'"))
        XCTAssertTrue(rows.firstMatch.waitForExistence(timeout: 60), dana2.debugDescription)
        XCTAssertEqual(rows.count, 1, "dana should see exactly one vault to add (a fresh server)")
        rows.firstMatch.tap()
        dana2.buttons["serverVaultsDone"].tap()
        let header = dana2.element("vaultHeader-\(vaultName)")
        XCTAssertTrue(header.waitForExistence(timeout: 60), dana2.debugDescription)
        XCTAssertTrue(dana2.buttons["node-\(computer)"].waitForExistence(timeout: 60), dana2.debugDescription)
        XCTAssertTrue(header.waitForLabel(containing: "View only", timeout: 60), header.label)
        // Her account: a directory account has no Change Password.
        dana2.buttons["settingsButton"].tap()
        let account = dana2.buttons["serverAccount-127.0.0.1"]
        account.scrollIntoView(in: dana2)
        XCTAssertTrue(account.waitForExistence(timeout: 10), dana2.debugDescription)
        account.tap()
        XCTAssertTrue(dana2.element("server.account.directoryNote").waitForExistence(timeout: 10), dana2.debugDescription)
        XCTAssertFalse(dana2.element("changeServerPassword").exists, "a directory account has no Change Password")
        dana2.buttons["BackButton"].firstMatch.tap()
        let settingsDone = dana2.buttons["settingsDone"]
        XCTAssertTrue(settingsDone.waitForExistence(timeout: 5), dana2.debugDescription)
        settingsDone.tap()
        XCTAssertTrue(dana2.buttons["node-\(computer)"].exists, "the vault's list has settled")
        dana2.buttons["credentialsButton"].tap()
        XCTAssertTrue(dana2.element("credentialsList").waitForExistence(timeout: 10), dana2.debugDescription)
        XCTAssertFalse(dana2.buttons["credential-\(key)"].waitForExistence(timeout: 3), "dana's scope is None")
    }
    #endif
}

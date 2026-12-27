import XCTest

/// Server spec §7, against `test-halo-server` (skipped without it): sign in, set up (or
/// unlock) the key pair, create a server vault, add an item, sign out and sign in again.
/// A second device is a second launch with a fresh data folder (one XCUITest run drives one
/// simulator): it signs in to the same account, adds the vault and sees the item, adds its
/// own, and the first device's folder, launched again, signs in and sees that one.
final class ServerFlowTests: XCTestCase {
    #if os(iOS)
    @MainActor
    func testSignInCreateAVaultSignOutSignInAgainAndSyncToASecondDevice() throws {
        try XCTSkipUnless(TestServer.haloServerIsRunning, "test-halo-server isn't running")
        let tag = Int.random(in: 1000...9999)
        let vaultName = "Team \(tag)"
        let first = "uitest-\(UUID().uuidString)"

        // Device A: sign in from Welcome, key pair, a new server vault with one computer.
        let a = XCUIApplication.launchedForServer(dataName: first, reset: true)
        a.buttons["signInToServer"].tap()
        a.signInToHaloServer()
        a.setUpOrUnlockKeyPair()
        let header = a.createServerVault(vaultName, headerTimeout: 20)
        a.addComputer("srv-a\(tag)", address: "192.0.2.10")
        XCTAssertTrue(a.buttons["node-srv-a\(tag)"].waitForExistence(timeout: 30))
        XCTAssertTrue(header.waitForLabel(containing: "Synced", timeout: 30), header.label)

        // Sign out of this device: the vault locks (Halo's only vault, so the lock screen),
        // which offers Sign In Again; the Halo passphrase then reopens it.
        // Settings ▸ Servers (the header's Server Account… is a context menu, which a section
        // header on iPhone doesn't open for XCUITest).
        a.buttons["settingsButton"].tap()
        let account = a.buttons["serverAccount-127.0.0.1"]
        account.scrollIntoView(in: a)
        XCTAssertTrue(account.waitForExistence(timeout: 30), a.debugDescription)
        account.tap()
        let signOut = a.buttons["serverSignOut"]
        XCTAssertTrue(a.buttons["renameDevice"].waitForExistence(timeout: 30), a.debugDescription)
        signOut.scrollIntoView(in: a)
        signOut.tap()
        let confirm = a.buttons["confirmServerSignOut"].firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 30), a.debugDescription)
        confirm.tap()
        let again = a.buttons["lockSignInAgain-127.0.0.1"]
        XCTAssertTrue(again.waitForExistence(timeout: 20), a.debugDescription)
        again.tap()
        a.signInToHaloServer()
        a.setUpOrUnlockKeyPair()
        XCTAssertTrue(a.buttons["node-srv-a\(tag)"].waitForExistence(timeout: 20), a.debugDescription)
        a.terminate()

        // Device B: a fresh folder signs in to the same account, adds the vault from the
        // server (the newest one) and gets its name and computer; then adds its own.
        let b = XCUIApplication.launchedForServer(dataName: "uitest-\(UUID().uuidString)", reset: true)
        b.buttons["signInToServer"].tap()
        b.signInToHaloServer()
        b.setUpOrUnlockKeyPair()
        let add = b.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'addServerVault-'")).firstMatch
        XCTAssertTrue(add.waitForExistence(timeout: 20), b.debugDescription)
        add.tap()
        b.buttons["serverVaultsDone"].tap()
        XCTAssertTrue(b.element("vaultHeader-\(vaultName)").waitForExistence(timeout: 30), b.debugDescription)
        XCTAssertTrue(b.buttons["node-srv-a\(tag)"].waitForExistence(timeout: 30), b.debugDescription)
        b.addComputer("srv-b\(tag)", address: "192.0.2.11")
        let bHeader = b.element("vaultHeader-\(vaultName)")
        XCTAssertTrue(bHeader.waitForLabel(containing: "Synced", timeout: 30), bHeader.label)
        b.terminate()

        // Device A again: without a Keychain its sign-in didn't survive, so it asks to sign
        // in again, and then has device B's computer.
        let a2 = XCUIApplication.launchedForServer(dataName: first, reset: false)
        let lockAgain = a2.buttons["lockSignInAgain-127.0.0.1"]
        XCTAssertTrue(lockAgain.waitForExistence(timeout: 20), a2.debugDescription)
        lockAgain.tap()
        a2.signInToHaloServer()
        a2.setUpOrUnlockKeyPair()
        XCTAssertTrue(a2.buttons["node-srv-b\(tag)"].waitForExistence(timeout: 30), a2.debugDescription)
        XCTAssertTrue(a2.buttons["node-srv-a\(tag)"].exists)
    }
    #endif
}

extension XCUIApplication {
    /// Launches on a test data folder without a Keychain (`-HaloNoKeychain`: sign-ins don't
    /// survive a relaunch).
    static func launchedForServer(dataName: String, reset: Bool) -> XCUIApplication {
        let app = XCUIApplication.forTesting()
        app.launchArguments += ["-HaloTestDataName", dataName, "-HaloNoKeychain", "YES"]
        if reset { app.launchArguments += ["-HaloResetData", "YES"] }
        app.launch()
        return app
    }

    /// The Server… sheet's sign-in form, filled for `test-halo-server` (links and Sign In
    /// Again prefill the address and username).
    /// A directory user passes `password:` and `codeFor:` (the code port is then asked for that
    /// user's code); `enrolling` stops after the password round, at Set Up Two-Factor.
    func signInToHaloServer(user name: String = TestServer.haloServerUser,
                            password plain: String = TestServer.haloServerPassword,
                            codeFor codeUser: String? = nil,
                            enrolling: Bool = false) {
        let url = textFields["serverURL"]
        XCTAssertTrue(url.waitForExistence(timeout: 30), debugDescription)
        if (url.value as? String) != TestServer.haloServerURL {
            url.focus(); url.typeText(TestServer.haloServerURL)
        }
        XCTAssertTrue(element("serverPlainHttpWarning").waitForExistence(timeout: 30), "http:// on 127.0.0.1 warns")
        let user = textFields["serverUsername"]
        if (user.value as? String) != name {
            user.focus(); user.typeText(name)
        }
        let password = secureTextFields["serverPassword"]
        password.focus(); password.typeText(plain)
        // The first round has no code field; the server asks for one.
        buttons["serverSignIn"].tap()
        if enrolling { return }
        let code = textFields["server.signin.code"]
        XCTAssertTrue(code.waitForExistence(timeout: 30), debugDescription)
        code.focus()
        code.typeText(codeUser.map { TestServer.haloServerCode(for: $0) } ?? TestServer.haloServerCode())
        buttons["serverSignIn"].tap()
    }

    /// The first device sets the key pair up (passphrase, then its Recovery Key); a later
    /// one, or a run after an earlier test set it up, unlocks it.
    func setUpOrUnlockKeyPair(passphrase: String = TestServer.haloServerPassphrase) {
        let setup = secureTextFields["passphrase"]
        let unlock = secureTextFields["serverPassphrase"]
        let deadline = Date().addingTimeInterval(30)
        while !setup.exists && !unlock.exists && Date() < deadline { _ = setup.waitForExistence(timeout: 1) }
        if setup.exists {
            setup.focus(); setup.typeText(passphrase)
            let confirm = secureTextFields["confirmPassphrase"]
            confirm.focus(); confirm.typeText(passphrase)
            buttons["create"].tap()
            let code = staticTexts["recoveryCode"]
            if code.waitForExistence(timeout: 30) {
                let typed = textFields["lastGroup"]
                typed.focus(); typed.typeText(String(code.text.split(separator: "-").last ?? ""))
                buttons["continue"].tap()
                return
            }
            // Another device finished first: the passphrase screen follows.
        }
        XCTAssertTrue(unlock.waitForExistence(timeout: 30), debugDescription)
        unlock.focus(); unlock.typeText(passphrase)
        // A stalled runner can time the request out. The sheet then says so and stays open.
        let error = element("serverError")
        for _ in 0..<3 {
            buttons["serverUnlock"].tap()
            _ = poll(timeout: 30) { !unlock.exists || error.exists }
            if !unlock.exists { return }
        }
        XCTFail("the key pair didn't unlock: \(debugDescription)")
    }
}

/// Checks `condition` until it holds or `timeout` passes. Unlike an XCTest predicate
/// expectation it uses an answer that arrives late: on a stalled runner one lookup can
/// outlast the whole timeout.
@MainActor
private func poll(timeout: TimeInterval, _ condition: () -> Bool) -> Bool {
    let deadline = Date().addingTimeInterval(timeout)
    while !condition() {
        if Date() >= deadline { return false }
        RunLoop.current.run(until: Date().addingTimeInterval(0.2))
    }
    return true
}

extension XCUIElement {
    /// Taps a field until it has the keyboard. A slow simulator can drop a tap while a
    /// sheet is still settling, and typing without focus fails the test.
    func focus(file: StaticString = #filePath, line: UInt = #line) {
        for _ in 0..<3 {
            tap()
            if poll(timeout: 10, { value(forKey: "hasKeyboardFocus") as? Bool == true }) { return }
        }
        XCTFail("\(self) never got the keyboard", file: file, line: line)
    }

    /// Waits until the element's label contains `text` (a status in a combined header).
    /// The app sends an edit a second after it's made and says "Synced" until then, so the
    /// first check comes after that.
    func waitForLabel(containing text: String, timeout: TimeInterval) -> Bool {
        RunLoop.current.run(until: Date().addingTimeInterval(2))
        return poll(timeout: timeout) { exists && label.contains(text) }
    }
}

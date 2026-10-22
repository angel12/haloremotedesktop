import XCTest

extension XCUIApplication {
    /// Launches with a fresh data folder and no Keychain, then creates a vault and lands unlocked.
    static func freshUnlocked(passphrase: String = "correct horse battery",
                              dataName: String = "uitest-\(UUID().uuidString)") -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments += [
            "-HaloTestDataName", dataName,
            "-HaloResetData", "YES",
            "-HaloNoKeychain", "YES",
        ]
        app.launch()
        app.buttons["createVault"].tap()
        let pass = app.secureTextFields["passphrase"]
        XCTAssertTrue(pass.waitForExistence(timeout: 5))
        pass.tap(); pass.typeText(passphrase)
        let confirm = app.secureTextFields["confirmPassphrase"]
        confirm.tap(); confirm.typeText(passphrase)
        app.buttons["create"].tap()
        let code = app.staticTexts["recoveryCode"]
        XCTAssertTrue(code.waitForExistence(timeout: 20))
        let lastGroup = String(code.label.split(separator: "-").last ?? "")
        XCTAssertEqual(lastGroup.count, 4)
        let field = app.textFields["lastGroup"]
        field.tap(); field.typeText(lastGroup.lowercased())
        app.buttons["continue"].tap()
        XCTAssertTrue(app.buttons["lock"].waitForExistence(timeout: 5))
        return app
    }

    /// Launches again on an existing test data folder (no reset) and unlocks with the passphrase.
    static func relaunchUnlocked(dataName: String, passphrase: String = "correct horse battery") -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments += ["-HaloTestDataName", dataName, "-HaloNoKeychain", "YES"]
        app.launch()
        XCTAssertTrue(app.buttons["usePassphrase"].waitForExistence(timeout: 10))
        app.buttons["usePassphrase"].tap()
        let field = app.secureTextFields["unlockPassphrase"]
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.tap(); field.typeText(passphrase)
        app.buttons["unlockSubmit"].tap()
        XCTAssertTrue(app.buttons["lock"].waitForExistence(timeout: 20))
        return app
    }

    func addFolder(_ name: String) {
        buttons["addMenu"].tap()
        buttons["newFolder"].tap()
        let field = textFields["newFolderName"]
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.tap(); field.typeText(name)
        buttons["createFolder"].tap()
    }

    func addComputer(_ name: String, address: String) {
        buttons["addMenu"].tap()
        buttons["newComputer"].tap()
        let n = textFields["newComputerName"]
        XCTAssertTrue(n.waitForExistence(timeout: 5))
        n.tap(); n.typeText(name)
        let a = textFields["newComputerAddress"]
        a.tap(); a.typeText(address)
        buttons["createComputer"].tap()
    }
}

extension XCUIElement {
    /// Swipes up (lazy forms only materialise visible rows) until the element exists and is hittable.
    func scrollIntoView(in app: XCUIApplication, maxSwipes: Int = 6) {
        var n = 0
        while !(exists && isHittable) && n < maxSwipes {
            app.swipeUp()
            n += 1
        }
    }
}

/// `test-sshd` (from `crates/ssh-testserver`) on 127.0.0.1:2222. The simulator shares the Mac's network.
enum TestServer {
    static var isRunning: Bool {
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { return false }
        defer { close(fd) }
        var addr = sockaddr_in()
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = UInt16(2222).bigEndian
        addr.sin_addr.s_addr = inet_addr("127.0.0.1")
        return withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) == 0
            }
        }
    }
}

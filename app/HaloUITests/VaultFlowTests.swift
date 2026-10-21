import XCTest

final class VaultFlowTests: XCTestCase {
    @MainActor
    func testCreateConfirmLockAndUnlockWithPassphrase() throws {
        let app = XCUIApplication()
        app.launchArguments += [
            "-HaloTestDataName", "uitest-\(UUID().uuidString)",
            "-HaloResetData", "YES",
            "-HaloNoKeychain", "YES",
        ]
        app.launch()

        app.buttons["createVault"].tap()
        let pass = app.secureTextFields["passphrase"]
        XCTAssertTrue(pass.waitForExistence(timeout: 5))
        pass.tap(); pass.typeText("correct horse battery")
        let confirm = app.secureTextFields["confirmPassphrase"]
        confirm.tap(); confirm.typeText("correct horse battery")
        app.buttons["create"].tap()

        let code = app.staticTexts["recoveryCode"]
        XCTAssertTrue(code.waitForExistence(timeout: 20))
        let lastGroup = String(code.label.split(separator: "-").last ?? "")
        XCTAssertEqual(lastGroup.count, 4)
        let field = app.textFields["lastGroup"]
        field.tap(); field.typeText(lastGroup.lowercased())
        app.buttons["continue"].tap()

        XCTAssertTrue(app.staticTexts["unlockedTitle"].waitForExistence(timeout: 5))
        app.buttons["lock"].tap()
        XCTAssertTrue(app.staticTexts["lockTitle"].waitForExistence(timeout: 5))

        app.buttons["usePassphrase"].tap()
        let unlock = app.secureTextFields["unlockPassphrase"]
        XCTAssertTrue(unlock.waitForExistence(timeout: 5))
        unlock.tap(); unlock.typeText("correct horse battery")
        app.buttons["unlockSubmit"].tap()
        XCTAssertTrue(app.staticTexts["unlockedTitle"].waitForExistence(timeout: 20))
    }
}

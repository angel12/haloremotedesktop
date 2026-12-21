import XCTest

final class VaultFlowTests: XCTestCase {
    @MainActor
    func testCreateConfirmLockAndUnlockWithPassphrase() throws {
        let app = XCUIApplication.freshUnlocked(throughUI: true)
        app.buttons["lock"].tap()
        XCTAssertTrue(app.staticTexts["lockTitle"].waitForExistence(timeout: 5))

        app.buttons["usePassphrase"].tap()
        let unlock = app.secureTextFields["unlockPassphrase"]
        XCTAssertTrue(unlock.waitForExistence(timeout: 5))
        unlock.tap(); unlock.typeText("correct horse battery")
        app.buttons["unlockSubmit"].tap()
        XCTAssertTrue(app.buttons["lock"].waitForExistence(timeout: 20))
    }
}

import XCTest

/// Test builds carry no iCloud container (CI's are unsigned or ad hoc), so sync
/// shows as unavailable and never touches CloudKit.
final class SyncFlowTests: XCTestCase {
    @MainActor
    func testWelcomeOffersJoinOnlyWhenSyncIsAvailable() throws {
        let app = XCUIApplication.forTesting()
        app.launchArguments += [
            "-HaloTestDataName", "uitest-\(UUID().uuidString)",
            "-HaloResetData", "YES",
            "-HaloNoKeychain", "YES",
        ]
        app.launch()
        let join = app.buttons["joinVault"]
        XCTAssertTrue(join.waitForExistence(timeout: 10))
        XCTAssertFalse(join.isEnabled)
        XCTAssertTrue(app.staticTexts["iCloud sync isn't available in this build"].exists)
    }

    @MainActor
    func testSettingsShowsSyncAsUnavailable() throws {
        let app = XCUIApplication.freshUnlocked()
        app.buttons["settingsButton"].tap()
        // The status row's text may land in the element's label or its value.
        let unavailable = NSPredicate(
            format: "label CONTAINS %@ OR value CONTAINS %@", "isn't available", "isn't available")
        let status = app.descendants(matching: .any).matching(unavailable).firstMatch
        XCTAssertTrue(status.waitForExistence(timeout: 5))
        XCTAssertFalse(app.switches["syncToggle"].exists)
    }
}

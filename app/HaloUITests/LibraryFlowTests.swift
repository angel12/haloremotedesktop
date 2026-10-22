import XCTest

final class LibraryFlowTests: XCTestCase {
    // These flows drive the iPhone (compact) drill-down list. The regular-width layout
    // (Mac, iPad sidebar + inspector) has no UI test coverage yet.
    #if os(iOS)
    /// Flow 2: a folder's SSH port default is inherited by a computer's SSH connection.
    @MainActor
    func testFolderDefaultIsInherited() throws {
        let app = XCUIApplication.freshUnlocked()
        app.addFolder("Prod")
        app.buttons["node-Prod"].tap()
        app.addComputer("db01", address: "10.99.4.21")
        XCTAssertTrue(app.buttons["node-db01"].waitForExistence(timeout: 5))

        // Folder info -> SSH defaults -> port 2222.
        // Folder Info is a secondary toolbar action: on iPhone it lives in the More menu, where
        // UIKit drops the accessibility id, so it is found by its label.
        let info = app.buttons["Folder Info"]
        if !info.waitForExistence(timeout: 2) { app.buttons["OverflowBarButtonItem"].tap() }
        XCTAssertTrue(info.waitForExistence(timeout: 5))
        info.tap()
        app.buttons["link-SSH defaults"].tap()
        let port = app.textFields["input-port"]
        XCTAssertTrue(port.waitForExistence(timeout: 5))
        port.tap()
        port.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 6) + "2222")
        // Number pad has no Return: commit by moving focus to another field (focus loss commits).
        let other = app.textFields.allElementsBoundByIndex.first { $0.identifier != "input-port" && $0.exists && $0.isHittable }
        XCTAssertNotNil(other, "need another text field to take focus")
        other?.tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()

        // Computer -> its SSH connection shows 2222 from Prod. A tap would connect, so swipe for Edit.
        app.buttons["node-db01"].swipeLeft()
        app.buttons["edit-db01"].tap()
        let sshLink = app.buttons["link-SSH (default)"]
        sshLink.scrollIntoView(in: app)
        XCTAssertTrue(sshLink.exists, app.debugDescription)
        sshLink.tap()
        XCTAssertTrue(app.textFields["input-port"].waitForExistence(timeout: 5))
        XCTAssertEqual(app.textFields["input-port"].value as? String, "2222")
        XCTAssertEqual(app.staticTexts["origin-port"].label, "↳ From Prod")
    }

    /// Flow 4: trash and restore.
    @MainActor
    func testTrashAndRestore() throws {
        let app = XCUIApplication.freshUnlocked()
        app.addFolder("Old")
        let row = app.buttons["node-Old"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        row.press(forDuration: 1.0)
        app.buttons["Move to Trash"].tap()
        XCTAssertFalse(app.buttons["node-Old"].waitForExistence(timeout: 2))
        app.buttons["trashRow"].tap()
        app.buttons["restore-Old"].tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()
        XCTAssertTrue(app.buttons["node-Old"].waitForExistence(timeout: 5))
    }

    /// Flow 5: search finds a computer by address and shows its path.
    @MainActor
    func testSearch() throws {
        let app = XCUIApplication.freshUnlocked()
        app.addFolder("Prod")
        app.buttons["node-Prod"].tap()
        app.addComputer("db01", address: "10.99.4.21")
        app.navigationBars.buttons.element(boundBy: 0).tap()
        let search = app.searchFields.firstMatch
        XCTAssertTrue(search.waitForExistence(timeout: 5))
        search.tap()
        search.typeText("10.99.4")
        let hit = app.buttons["hit-db01"]
        XCTAssertTrue(hit.waitForExistence(timeout: 5))
        XCTAssertTrue(hit.label.contains("Prod"), "the hit shows its path: \(hit.label)")
    }
    #endif
}

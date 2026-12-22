import XCTest

final class LibraryFlowTests: XCTestCase {
    // These flows drive the iPhone (compact) drill-down list. The regular-width layout
    // (Mac, iPad sidebar + inspector) only has the Mac sidebar click test below.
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
        if !info.waitForExistence(timeout: 2) {
            // UIKit changes the overflow button's internal identifier between iOS releases.
            let more = app.buttons.matching(NSPredicate(format: "label == %@", "More")).firstMatch
            XCTAssertTrue(more.waitForExistence(timeout: 5))
            more.tap()
        }
        XCTAssertTrue(info.waitForExistence(timeout: 5))
        info.tap()
        app.buttons["link-SSH defaults"].tap()
        let port = app.textFields["input-port"]
        XCTAssertTrue(port.waitForExistence(timeout: 5))
        port.tap()
        port.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 6) + "2222")
        // Number pad has no Return: move to a text field, submit, then leave the editor.
        let other = app.textFields.allElementsBoundByIndex.first { $0.identifier != "input-port" && $0.exists && $0.isHittable }
        XCTAssertNotNil(other, "need another text field to take focus")
        other?.tap()
        other?.typeText("\n")
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 5),
                      "Dismiss the keyboard before popping the connection editor")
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

    /// iPad sidebar: Add shares the search row, and both work.
    @MainActor
    func testSidebarAddBesideSearch() throws {
        try XCTSkipUnless(UIDevice.current.userInterfaceIdiom == .pad, "the sidebar layout is iPad's")
        // Portrait collapses the sidebar.
        XCUIDevice.shared.orientation = .landscapeLeft
        addTeardownBlock { XCUIDevice.shared.orientation = .portrait }
        let app = XCUIApplication.freshUnlocked()
        let search = app.textFields["searchConnections"]
        XCTAssertTrue(search.waitForExistence(timeout: 5))
        let addMenu = app.buttons["addMenu"]
        XCTAssertEqual(addMenu.frame.midY, search.frame.midY, accuracy: 12, "Add sits beside the search field")
        XCTAssertLessThan(addMenu.frame.maxX, app.frame.midX, "Add is in the sidebar, not the window toolbar")
        app.addComputer("db01", address: "10.99.4.21")
        XCTAssertTrue(app.descendants(matching: .any)["node-db01"].waitForExistence(timeout: 5))
        search.tap()
        search.typeText("10.99.4")
        XCTAssertTrue(app.descendants(matching: .any)["hit-db01"].waitForExistence(timeout: 5))
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.lifetime = .keepAlways
        add(shot)
    }
    #endif

    /// Mac and iPad: the inspector has its own collapse button. On the Mac it stays in
    /// the toolbar while the inspector is closed, so it can be opened again.
    @MainActor
    func testInspectorCollapseButton() throws {
        #if os(iOS)
        try XCTSkipUnless(UIDevice.current.userInterfaceIdiom == .pad, "iPhone has no inspector column")
        #endif
        #if os(iOS)
        // Landscape shows the sidebar beside the screen and the inspector.
        XCUIDevice.shared.orientation = .landscapeLeft
        #endif
        let app = XCUIApplication.freshUnlocked()
        let showSidebar = app.buttons["Show Sidebar"].firstMatch
        if showSidebar.waitForExistence(timeout: 2) {
            #if os(macOS)
            showSidebar.click()
            #else
            showSidebar.tap()
            #endif
        }
        app.addComputer("alpha", address: "10.0.0.1")
        let general = app.staticTexts["General"]
        XCTAssertTrue(general.waitForExistence(timeout: 5), "the inspector shows the new computer")
        #if os(macOS)
        app.windows.firstMatch.dragRightEdgeOnScreen()
        #endif
        let collapse = app.buttons["inspectorCollapse"]
        XCTAssertTrue(collapse.waitForExistence(timeout: 5), app.debugDescription)
        #if os(macOS)
        collapse.click()
        #else
        collapse.tap()
        #endif
        XCTAssertTrue(general.waitForNonExistence(timeout: 5), "the inspector closed")
        #if os(macOS)
        let show = app.toolbars.buttons["Show Inspector"]
        XCTAssertTrue(show.waitForExistence(timeout: 5), "the button stays to open it again")
        show.click()
        XCTAssertTrue(general.waitForExistence(timeout: 5), "the inspector opened again")
        #endif
    }

    #if os(macOS)
    /// Issue 15: a click on a sidebar row's name or address selects it, a right-click still
    /// shows the row's menu, and a double-click connects.
    @MainActor
    func testSidebarRowClicks() throws {
        let app = XCUIApplication.freshUnlocked()
        // A fresh window can open with the sidebar collapsed. Show it before adding,
        // since Add can live in the sidebar.
        let showSidebar = app.toolbars.buttons["Show Sidebar"]
        if showSidebar.exists { showSidebar.click() }
        let sidebar = app.outlines.firstMatch
        XCTAssertTrue(sidebar.waitForExistence(timeout: 5), app.debugDescription)

        app.addComputer("alpha", address: "10.0.0.1")
        app.addComputer("beta", address: "10.0.0.2")
        let summary = app.staticTexts["summaryName"]
        XCTAssertTrue(summary.waitForExistence(timeout: 5))
        XCTAssertEqual(summary.text, "beta", "a new computer is selected")

        sidebar.staticTexts["alpha"].click()
        XCTAssertEqual(summary.text, "alpha", "clicking the name selects the row")
        sidebar.staticTexts["10.0.0.2"].click()
        XCTAssertEqual(summary.text, "beta", "clicking the address selects the row")

        sidebar.staticTexts["alpha"].rightClick()
        let connect = app.menuItems["Connect"]
        XCTAssertTrue(connect.waitForExistence(timeout: 5), "the row keeps its context menu")
        app.typeKey(.escape, modifierFlags: [])

        sidebar.staticTexts["alpha"].doubleClick()
        XCTAssertTrue(app.descendants(matching: .any)["tab-alpha"].waitForExistence(timeout: 5),
                      "double-click opens a tab")
    }

    /// A computer added to a new folder inside another folder doesn't stay drawn as
    /// selected once the folder is clicked. The outline's accessibility selection was
    /// right all along, so this reads the row's pixels.
    @MainActor
    func testSidebarSelectionAfterAddingIntoFolder() throws {
        let app = XCUIApplication.freshUnlocked()
        let showSidebar = app.toolbars.buttons["Show Sidebar"]
        if showSidebar.exists { showSidebar.click() }
        let sidebar = app.outlines.firstMatch
        XCTAssertTrue(sidebar.waitForExistence(timeout: 5), app.debugDescription)

        app.addFolder("Office")
        app.addFolder("Servers")
        app.addComputer("adfs", address: "10.0.0.3")
        let summary = app.staticTexts["summaryName"]
        XCTAssertTrue(summary.waitForExistence(timeout: 5))
        XCTAssertEqual(summary.text, "adfs", "the new computer is selected")

        sidebar.staticTexts["Servers"].click()
        XCTAssertEqual(summary.text, "Servers", "clicking the folder selects it")
        let shot = XCTAttachment(screenshot: sidebar.screenshot())
        shot.lifetime = .keepAlways
        add(shot)
        XCTAssertFalse(sidebar.drawsHighlight(at: sidebar.staticTexts["adfs"]),
                       "the computer's row is no longer highlighted")
        XCTAssertTrue(sidebar.drawsHighlight(at: sidebar.staticTexts["Servers"]), "the folder's row is")
    }
    #endif
}

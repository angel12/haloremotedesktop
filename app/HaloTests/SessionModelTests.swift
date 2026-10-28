import XCTest
@testable import Halo

final class SessionModelTests: XCTestCase {
    func testPhasesFromSessionStates() {
        XCTAssertEqual(TabPhase(.connecting), .connecting)
        XCTAssertEqual(TabPhase(.authenticating), .authenticating)
        XCTAssertEqual(TabPhase(.connected), .connected)
        XCTAssertEqual(TabPhase(.reconnecting(attempt: 2, nextRetrySecs: 4)),
                       .reconnecting(attempt: 2, nextRetrySecs: 4))
    }

    func testStatusDotsAndLiveness() {
        XCTAssertEqual(TabPhase.connected.dot, .green)
        XCTAssertEqual(TabPhase.connecting.dot, .amber)
        XCTAssertEqual(TabPhase.reconnecting(attempt: 1, nextRetrySecs: 1).dot, .amber)
        XCTAssertEqual(TabPhase.closed(.authFailed(message: nil)).dot, .red)
        XCTAssertEqual(TabPhase.unavailable("x").dot, .red)
        XCTAssertEqual(TabPhase.notConnected.dot, .grey)
        XCTAssertTrue(TabPhase.authenticating.isLive)
        XCTAssertFalse(TabPhase.closed(.userClosed).isLive)
        XCTAssertFalse(TabPhase.notConnected.isLive)
    }

    func testCloseMessagesAndEditOffers() {
        XCTAssertEqual(CloseReason.network(kind: .dns).message(host: "db01"), "Couldn't find db01.")
        XCTAssertEqual(CloseReason.network(kind: .refused).message(host: "db01"), "db01 refused the connection.")
        XCTAssertEqual(CloseReason.network(kind: .timeout).message(host: "db01"), "db01 didn't respond.")
        XCTAssertEqual(CloseReason.network(kind: .lost).message(host: "db01"), "The connection to db01 was lost.")
        XCTAssertEqual(CloseReason.authFailed(message: nil).message(host: "db01"), "Sign-in to db01 failed.")
        XCTAssertEqual(CloseReason.authFailed(message: "too many viewers").message(host: "db01"),
                       "Sign-in to db01 failed: too many viewers")
        XCTAssertEqual(CloseReason.remoteClosed(exitStatus: 0, message: nil).message(host: "db01"), "Session ended.")
        XCTAssertEqual(CloseReason.remoteClosed(exitStatus: 3, message: nil).message(host: "db01"),
                       "Session ended (exit status 3).")
        XCTAssertEqual(CloseReason.remoteClosed(exitStatus: nil, message: "You signed out of Windows.")
            .message(host: "pc01"), "You signed out of Windows.")
        XCTAssertTrue(CloseReason.network(kind: .refused).offersEdit)
        XCTAssertFalse(CloseReason.network(kind: .lost).offersEdit)
        XCTAssertTrue(CloseReason.authFailed(message: nil).offersEdit)
        XCTAssertFalse(CloseReason.hostKeyChanged.offersEdit)
    }

    func testExtraKeyBytesFollowTheCursorMode() {
        XCTAssertEqual(ExtraKey.up.bytes(applicationCursor: false), [0x1b, 0x5b, 0x41])
        XCTAssertEqual(ExtraKey.up.bytes(applicationCursor: true), [0x1b, 0x4f, 0x41])
        XCTAssertEqual(ExtraKey.left.bytes(applicationCursor: false), [0x1b, 0x5b, 0x44])
        XCTAssertEqual(ExtraKey.home.bytes(applicationCursor: true), [0x1b, 0x4f, 0x48])
        XCTAssertEqual(ExtraKey.esc.bytes(applicationCursor: false), [0x1b])
        XCTAssertEqual(ExtraKey.tab.bytes(applicationCursor: false), [0x09])
        XCTAssertEqual(ExtraKey.f1.bytes(applicationCursor: false), Array("\u{1b}OP".utf8))
        XCTAssertEqual(ExtraKey.f5.bytes(applicationCursor: false), Array("\u{1b}[15~".utf8))
        XCTAssertEqual(ExtraKey.f12.bytes(applicationCursor: false), Array("\u{1b}[24~".utf8))
        XCTAssertEqual(ExtraKey.pageDown.bytes(applicationCursor: true), Array("\u{1b}[6~".utf8))
        XCTAssertEqual(ExtraKey.pipe.bytes(applicationCursor: false), Array("|".utf8))
        XCTAssertEqual(ExtraKey.secondPage.count, 16)
    }

    func testStickyModifiers() {
        XCTAssertEqual(StickyState.off.next, .latched)
        XCTAssertEqual(StickyState.latched.next, .locked)
        XCTAssertEqual(StickyState.locked.next, .off)
        XCTAssertEqual(StickyState.latched.afterKey, .off)
        XCTAssertEqual(StickyState.locked.afterKey, .locked)
    }

    func testThemes() {
        XCTAssertEqual(TerminalTheme(id: "dracula"), .dracula)
        XCTAssertEqual(TerminalTheme(id: "neon"), .standard)
        for theme in TerminalTheme.allCases {
            XCTAssertEqual(theme.palette(dark: false).ansi.count, 16, "\(theme)")
            XCTAssertEqual(theme.palette(dark: true).ansi.count, 16, "\(theme)")
        }
        XCTAssertNotEqual(TerminalTheme.standard.palette(dark: true).background,
                          TerminalTheme.standard.palette(dark: false).background)
        XCTAssertEqual(TerminalTheme.dracula.palette(dark: false), TerminalTheme.dracula.palette(dark: true))
    }

    func testTabsFileRoundTrips() throws {
        let url = FileManager.default.temporaryDirectory.appending(path: "\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: url) }
        let file = TabsFile(tabs: [.init(hostId: "h1", endpointId: "e1"), .init(hostId: "h2", endpointId: "e2")],
                            selected: 1)
        file.save(to: url)
        XCTAssertEqual(TabsFile.load(from: url), file)
        let text = try String(contentsOf: url, encoding: .utf8)
        XCTAssertFalse(text.contains("name"), "only ids are stored: \(text)")
        try Data("garbage".utf8).write(to: url)
        XCTAssertNil(TabsFile.load(from: url))
    }
}

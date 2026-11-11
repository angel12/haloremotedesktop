import XCTest
@testable import Halo

final class ServerStatusTests: XCTestCase {
    /// Server spec §5.2's five statuses, plus a local problem.
    func testEachStatusReadsAsTheSpecSays() {
        XCTAssertNil(ServerStatusSummary(nil), "nothing before the account resumed")
        XCTAssertEqual(ServerStatusSummary(.synced)?.title, "Synced")
        XCTAssertEqual(ServerStatusSummary(.syncing)?.title, "Syncing")
        XCTAssertEqual(ServerStatusSummary(.syncing)?.tone, .working)
        XCTAssertEqual(ServerStatusSummary(.offline(host: "halo.example.com"))?.title, "Can't reach halo.example.com")
        XCTAssertEqual(ServerStatusSummary(.signedOut)?.title, "Signed out")
        XCTAssertEqual(ServerStatusSummary(.signedOut)?.needsSignIn, true)
        XCTAssertEqual(ServerStatusSummary(.synced)?.needsSignIn, false)
        XCTAssertEqual(ServerStatusSummary(.directoryUnavailable(host: "halo.example.com"))?.title,
                       "Can't reach the directory")
        XCTAssertEqual(ServerStatusSummary(.directoryUnavailable(host: "halo.example.com"))?.needsSignIn, false,
                       "never a sign-in prompt")
        XCTAssertEqual(ServerStatusSummary(.updateRequired)?.title, "Update Halo to keep syncing")
        XCTAssertEqual(ServerStatusSummary(.error(message: "The Keychain refused the sign-in."))?.title,
                       "The Keychain refused the sign-in.")
        XCTAssertEqual(ServerStatusSummary(.error(message: "x"))?.tone, .problem)
    }

    func testADirectoryThatCantBeReachedAtSignInNamesTheServer() {
        let down = HaloError.Failed(kind: .directoryUnavailable, message: "x", retryable: true)
        XCTAssertEqual(signInMessage(down, host: "halo.example.com"),
                       "halo.example.com can't reach its directory. Try again later.")
        let wrong = HaloError.Failed(kind: .signInFailed, message: "Wrong password.", retryable: false)
        XCTAssertEqual(signInMessage(wrong, host: "halo.example.com"), "Wrong password.")
    }

    func testTheKindShowsInTheHeader() {
        XCTAssertEqual(VaultKindLabel.symbol(.server(url: "https://halo.example.com", accountId: "u")), "server.rack")
        XCTAssertEqual(VaultKindLabel.name(.server(url: "https://halo.example.com:8443", accountId: "u")),
                       "Server vault on halo.example.com")
        XCTAssertEqual(VaultKindLabel.name(.icloud), "iCloud vault")
        XCTAssertEqual(VaultKindLabel.symbol(.local), "internaldrive")
    }

    /// A server vault leaves this device without questions, unless the server deleted it:
    /// then this device has the only copy.
    func testRemovingAServerVaultAsksOnlyWhenItIsGone() {
        XCTAssertFalse(RemovalCheck.server(host: "h", gone: false, unsent: 0).needsConfirmation)
        XCTAssertNil(RemovalCheck.server(host: "h", gone: false, unsent: 0).warning)
        XCTAssertTrue(RemovalCheck.server(host: "h", gone: true, unsent: 0).needsConfirmation)
        XCTAssertNil(RemovalCheck.server(host: "h", gone: true, unsent: 3).warning)
    }

    /// Changes made here that haven't been pushed are lost with the local copy: ask first.
    func testUnsentChangesToTheServerAskFirst() {
        let check = RemovalCheck.server(host: "halo.example.com", gone: false, unsent: 2)
        XCTAssertTrue(check.needsConfirmation)
        XCTAssertEqual(check.warning,
                       "2 changes made on this device haven't reached halo.example.com yet. Removing deletes them.")
        XCTAssertEqual(RemovalCheck.server(host: "h", gone: false, unsent: 1).warning,
                       "1 change made on this device hasn't reached h yet. Removing deletes it.")
        XCTAssertTrue(RemovalCheck.server(host: "h", gone: false, unsent: nil).needsConfirmation)
        XCTAssertEqual(RemovalCheck.iCloud(unsent: 1).warning,
                       "1 change made on this device hasn't reached iCloud yet. Removing deletes it.", "unchanged")
    }
}

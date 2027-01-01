import XCTest
@testable import Halo

/// The Server Account sheet's actions against `test-halo-server` (skipped without it).
@MainActor
final class ServerAccountTests: XCTestCase {
    func testLocalUnlockDoesNotWaitForServerAndRelockCancelsQueuedResume() async throws {
        try XCTSkipUnless(TestHaloServer.isRunning, "test-halo-server isn't running")
        let auto = AutoLock(defaults: try ServerStoreTests.freshDefaults())
        auto.timeoutSeconds = 0
        let root = URL(filePath: TestVault.freshDir())
        let store = AppStore(root: root, keyStore: EphemeralKeyStore(), autoLock: auto)
        await store.start()
        await store.createVault(passphrase: "pw")
        store.confirmRecoveryKeySaved()
        let local = try XCTUnwrap(store.vaults.first)
        let server = try await TestHaloServer.signIn(store)
        let remote = try await store.createServerVault(server, name: "Queued unlock")
        // Sheet grants must wait behind account replacement. A lock while
        // queued cancels both the sign-in-again and passphrase paths.
        remote.lock()
        await store.beginAccountChange()
        store.reopenVaultsAfterSignIn(server)
        let sheet = Task {
            try await store.unlockKeyPair(server, secret: TestHaloServer.passphrase, isRecoveryKey: false)
        }
        let sheetDeadline = Date().addingTimeInterval(10)
        while store.queuedAccountChanges < 2 && Date() < sheetDeadline { await Task.yield() }
        XCTAssertEqual(store.queuedAccountChanges, 2)
        XCTAssertEqual(remote.phase, .locked)
        store.lock()
        store.endAccountChange()
        do {
            try await sheet.value
            XCTFail("A stale sheet reported success")
        } catch is CancellationError {}
        XCTAssertEqual(remote.phase, .locked)

        // Relocking during verification hides the stale message, but a confirmed
        // wrong passphrase must still count toward the persisted retry limit.
        for _ in 1..<UnlockThrottle.freeAttempts {
            _ = await store.unlockWithPassphrase("incorrect", vault: local.id)
        }
        let attempt = Task { await store.unlockWithPassphrase("incorrect", vault: remote.id) }
        let started = Date().addingTimeInterval(10)
        while !store.busy && Date() < started { await Task.yield() }
        XCTAssertTrue(store.busy)
        store.lock()
        let localRetry = await store.unlockWithPassphrase("pw", vault: local.id)
        XCTAssertFalse(localRetry)
        XCTAssertEqual(local.phase, .locked)
        // The correct secret queues behind the fifth failure before it is recorded.
        let retry = await store.unlockWithPassphrase(TestHaloServer.passphrase, vault: remote.id)
        let opened = await attempt.value
        XCTAssertFalse(opened)
        XCTAssertFalse(retry)
        XCTAssertTrue(store.message?.hasPrefix("Too many wrong tries.") == true)
        XCTAssertEqual(UnlockThrottle.load(from: root.appending(path: UnlockThrottle.fileName)).failures,
                       UnlockThrottle.freeAttempts)

        // Hold the same queue as a slow sign-out without relying on network timing.
        await store.beginAccountChange()
        let unlock = Task { await store.unlockWithBiometrics() }
        let deadline = Date().addingTimeInterval(10)
        while store.queuedAccountChanges < 1 && Date() < deadline { await Task.yield() }
        XCTAssertEqual(store.queuedAccountChanges, 1)
        XCTAssertEqual(local.phase, .unlocked)
        XCTAssertEqual(remote.phase, .locked)
        XCTAssertFalse(store.authenticating)
        #if os(macOS)
        store.scenePhaseChanged(.inactive)
        #else
        store.scenePhaseChanged(.background)
        #endif
        store.scenePhaseChanged(.active)
        XCTAssertEqual(store.phase, .locked)
        XCTAssertFalse(store.busy, "the queued resume no longer owns the unlock screen")

        // The fresh prompt can open the local vault before either resume runs.
        let retryDeadline = Date().addingTimeInterval(10)
        while store.queuedAccountChanges < 2 && Date() < retryDeadline { await Task.yield() }
        XCTAssertEqual(store.queuedAccountChanges, 2)
        XCTAssertEqual(local.phase, .unlocked)
        store.lock()
        store.endAccountChange()
        await unlock.value
        await store.beginAccountChange() // Both stale resumes have now finished.
        store.endAccountChange()
        XCTAssertFalse(server.keyPairUnlocked)
        XCTAssertEqual(remote.phase, .locked)
        XCTAssertEqual(store.phase, .locked)
    }

    /// Sign out locks the server's vaults and forgets its Keychain items but keeps the local
    /// copy; the account can't go while a vault uses it; Remove Local Copies, then it can.
    func testSignOutKeepsLocalCopiesUntilRemovedThenTheAccountGoes() async throws {
        try XCTSkipUnless(TestHaloServer.isRunning, "test-halo-server isn't running")
        let keys = EphemeralKeyStore()
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: keys)
        await store.start()
        let server = try await TestHaloServer.signIn(store)
        try await store.renameDevice(server, to: "  Test Mac  ")
        // A real change: the new passphrase opens the key pair, the old one doesn't. The
        // server's user is shared with other tests, so it's changed back at once.
        let changed = TestHaloServer.passphrase + " changed"
        try await store.changeHaloPassphrase(server, old: TestHaloServer.passphrase, new: changed)
        do {
            server.lockKeyPair()
            XCTAssertFalse(server.keyPairUnlocked)
            do {
                try await store.unlockKeyPair(server, secret: TestHaloServer.passphrase, isRecoveryKey: false)
                XCTFail("the old passphrase still opened it")
            } catch let error as HaloError {
                XCTAssertEqual(error.kind, .wrongPassphrase)
            }
            try await store.unlockKeyPair(server, secret: changed, isRecoveryKey: false)
            XCTAssertTrue(server.keyPairUnlocked)
        } catch {
            XCTFail("\(error)")
        }
        try await store.changeHaloPassphrase(server, old: changed, new: TestHaloServer.passphrase)
        let vault = try await store.createServerVault(server, name: "Account test")
        XCTAssertEqual(store.phase, .unlocked)

        let revoked = await store.signOutOfServer(server)
        XCTAssertTrue(revoked, "the server was reachable")
        XCTAssertEqual(store.message, AppStore.signOutNotice(host: server.host, revoked: true))
        XCTAssertTrue(server.isSignedOut)
        XCTAssertFalse(server.keyPairUnlocked)
        XCTAssertEqual(vault.phase, .locked)
        XCTAssertEqual(store.phase, .locked)
        XCTAssertNil(keys.items[VaultKeyAccount.refreshToken(server.id)])
        XCTAssertNil(keys.items[VaultKeyAccount.serverKey(server.id)])
        XCTAssertNotNil(store.vault(vault.id), "the local copy stays")
        XCTAssertEqual(server.status(ofVault: vault.id), .signedOut)

        do {
            try await store.removeServerAccount(server)
            XCTFail("a vault still uses the account")
        } catch let error as HaloError {
            XCTAssertEqual(error.kind, .inUse)
        }
        await store.removeLocalCopies(of: server)
        XCTAssertNil(store.vault(vault.id))
        try await store.removeServerAccount(server)
        XCTAssertTrue(store.servers.isEmpty)
        XCTAssertEqual(store.phase, .welcome)
    }
}

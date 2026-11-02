import XCTest
@testable import Halo

@MainActor
final class CoreStoreTests: XCTestCase {
    private func freshDir() -> String {
        FileManager.default.temporaryDirectory.appending(path: UUID().uuidString).path(percentEncoded: false)
    }

    func testCreateShowsRecoveryKeyThenUnlocks() async throws {
        let keys = EphemeralKeyStore()
        let store = CoreStore(core: try HaloCore.open(dataDir: freshDir()), keyStore: keys)
        await store.start()
        XCTAssertEqual(store.phase, .welcome)
        await store.createVault(passphrase: "correct horse")
        guard case .recoveryKey(let code) = store.phase else { return XCTFail("expected recovery key, got \(store.phase)") }
        XCTAssertEqual(code.count, 34)
        XCTAssertNotNil(keys.stored)
        store.confirmRecoveryKeySaved()
        XCTAssertEqual(store.phase, .unlocked)
    }

    func testTheRecoveryKeySetsANewPassphrase() async throws {
        let store = CoreStore(core: try HaloCore.open(dataDir: freshDir()), keyStore: EphemeralKeyStore())
        await store.start()
        await store.createVault(passphrase: "forgotten")
        guard case .recoveryKey(let code) = store.phase else { return XCTFail("expected recovery key") }
        store.confirmRecoveryKeySaved()
        try await store.resetPassphrase(recoveryCode: code, new: "remembered")
        store.lock()
        let old = await store.unlockWithPassphrase("forgotten")
        XCTAssertFalse(old)
        let new = await store.unlockWithPassphrase("remembered")
        XCTAssertTrue(new)
    }

    func testLockThenBiometricAndPassphraseUnlock() async throws {
        let dir = freshDir()
        let keys = EphemeralKeyStore()
        let store = CoreStore(core: try HaloCore.open(dataDir: dir), keyStore: keys)
        await store.start()
        await store.createVault(passphrase: "pw")
        store.confirmRecoveryKeySaved()
        store.lock()
        XCTAssertEqual(store.phase, .locked)
        await store.unlockWithBiometrics()
        XCTAssertEqual(store.phase, .unlocked)
        store.lock()
        let wrong = await store.unlockWithPassphrase("nope")
        XCTAssertFalse(wrong)
        XCTAssertNotNil(store.message)
        let ok = await store.unlockWithPassphrase("pw")
        XCTAssertTrue(ok)
        XCTAssertEqual(store.phase, .unlocked)
    }

    func testStaleKeychainKeyIsDeletedAndStaysLocked() async throws {
        let dir = freshDir()
        let keys = EphemeralKeyStore()
        let first = CoreStore(core: try HaloCore.open(dataDir: dir), keyStore: keys)
        await first.start()
        await first.createVault(passphrase: "pw")
        keys.stored = Data(repeating: 7, count: 32)
        let second = CoreStore(core: try HaloCore.open(dataDir: dir), keyStore: keys)
        await second.start()
        XCTAssertEqual(second.phase, .locked)
        XCTAssertNil(keys.stored, "a key that doesn't verify is removed")
    }

    func testLockOnRecoveryScreenThenConfirmLeavesLocked() async throws {
        let store = CoreStore(core: try HaloCore.open(dataDir: freshDir()), keyStore: EphemeralKeyStore())
        await store.start()
        await store.createVault(passphrase: "pw")
        store.lock()
        guard case .recoveryKey = store.phase else { return XCTFail("phase changed: \(store.phase)") }
        store.confirmRecoveryKeySaved()
        XCTAssertEqual(store.phase, .locked)
    }

    private func unlockedStoreWithImmediateTimeout() async throws -> CoreStore {
        let defaults = UserDefaults(suiteName: UUID().uuidString)!
        let auto = AutoLock(defaults: defaults)
        auto.timeoutSeconds = 0
        let store = CoreStore(core: try HaloCore.open(dataDir: freshDir()), keyStore: NullKeyStore(), autoLock: auto)
        await store.start()
        await store.createVault(passphrase: "pw")
        store.confirmRecoveryKeySaved()
        XCTAssertEqual(store.phase, .unlocked)
        return store
    }

    func testBackgroundCountsAsLeavingWithImmediateTimeout() async throws {
        let store = try await unlockedStoreWithImmediateTimeout()
        store.scenePhaseChanged(.background)
        store.scenePhaseChanged(.active)
        XCTAssertEqual(store.phase, .locked)
    }

    /// Settings' Regenerate Recovery Key gate suppresses auto-lock like the setup screen.
    func testRecoveryKeyGateSuppressesAutoLock() async throws {
        let store = try await unlockedStoreWithImmediateTimeout()
        store.recoveryKeyGateShown = true
        store.scenePhaseChanged(.background)
        store.scenePhaseChanged(.active)
        XCTAssertEqual(store.phase, .unlocked, "no auto-lock while a new Recovery Key is on screen")
        store.recoveryKeyGateShown = false
        store.scenePhaseChanged(.background)
        store.scenePhaseChanged(.active)
        XCTAssertEqual(store.phase, .locked)
        XCTAssertFalse(store.recoveryKeyGateShown, "locking drops the gate flag")
    }

    /// A regenerate that finishes after a lock must not re-raise the flag (it would
    /// silently disable auto-lock after the next unlock).
    func testRaiseGateRefusedWhenNotUnlocked() async throws {
        let store = try await unlockedStoreWithImmediateTimeout()
        XCTAssertTrue(store.raiseRecoveryKeyGate())
        XCTAssertTrue(store.recoveryKeyGateShown)
        store.lock()
        XCTAssertFalse(store.recoveryKeyGateShown)
        XCTAssertFalse(store.raiseRecoveryKeyGate())
        XCTAssertFalse(store.recoveryKeyGateShown, "no flag while locked")
    }

    func testGatedRegenerateKeepsGateUpAndReturnsCode() async throws {
        let store = try await TestVault.unlockedStore(passphrase: "pw")
        let code = try await store.regenerateRecoveryKeyBehindGate(passphrase: "pw")
        XCTAssertEqual(code?.count, 34)
        XCTAssertTrue(store.recoveryKeyGateShown)
    }

    func testGatedRegenerateWrongPassphraseLowersGate() async throws {
        let store = try await TestVault.unlockedStore(passphrase: "pw")
        do {
            _ = try await store.regenerateRecoveryKeyBehindGate(passphrase: "wrong")
            XCTFail("expected an error")
        } catch let error as HaloError {
            XCTAssertEqual(error.kind, .wrongPassphrase)
        }
        XCTAssertFalse(store.recoveryKeyGateShown)
    }

    func testGatedRegenerateRefusedWhenLocked() async throws {
        let store = try await TestVault.unlockedStore(passphrase: "pw")
        store.lock()
        do {
            _ = try await store.regenerateRecoveryKeyBehindGate(passphrase: "pw")
            XCTFail("expected a refusal")
        } catch let error as HaloError {
            XCTAssertEqual(error.kind, .locked)
        }
        XCTAssertFalse(store.recoveryKeyGateShown)
    }

    /// The gate goes up synchronously before the first await, so a main-actor Task that
    /// has started is already holding it while the KDF runs.
    func testGateIsUpWhileRegenerateIsInFlight() async throws {
        let store = try await unlockedStoreWithImmediateTimeout()
        let task = Task { try await store.regenerateRecoveryKeyBehindGate(passphrase: "pw") }
        for _ in 0..<100 where !store.recoveryKeyGateShown { await Task.yield() }
        XCTAssertTrue(store.recoveryKeyGateShown)
        store.scenePhaseChanged(.background)
        store.scenePhaseChanged(.active)
        XCTAssertEqual(store.phase, .unlocked, "no auto-lock mid-regenerate")
        let code = try await task.value
        XCTAssertNotNil(code)
        XCTAssertTrue(store.recoveryKeyGateShown)
    }

    func testLockMidRegenerateDropsCodeAndGate() async throws {
        let store = try await unlockedStoreWithImmediateTimeout()
        let task = Task { try await store.regenerateRecoveryKeyBehindGate(passphrase: "pw") }
        for _ in 0..<100 where !store.recoveryKeyGateShown { await Task.yield() }
        XCTAssertTrue(store.recoveryKeyGateShown)
        store.lock()
        do {
            let code = try await task.value
            XCTAssertNil(code)
        } catch {
            // The core may refuse a regenerate that lands after the lock.
        }
        XCTAssertFalse(store.recoveryKeyGateShown)
        XCTAssertEqual(store.phase, .locked)
    }

    /// New Computer / New Folder must not replace a sheet or the on-screen Recovery Key.
    func testCanCreateItemsGuards() async throws {
        let store = try await unlockedStoreWithImmediateTimeout()
        XCTAssertTrue(store.canCreateItems)
        store.library?.sheet = .settings
        XCTAssertFalse(store.canCreateItems, "a sheet is up")
        store.library?.sheet = nil
        XCTAssertTrue(store.canCreateItems)
        store.recoveryKeyGateShown = true
        XCTAssertFalse(store.canCreateItems, "the Recovery Key gate is up")
        store.recoveryKeyGateShown = false
        store.lock()
        XCTAssertFalse(store.canCreateItems, "locked")
    }

    #if os(iOS)
    func testInactiveDoesNotCountAsLeavingOnIOS() async throws {
        let store = try await unlockedStoreWithImmediateTimeout()
        store.scenePhaseChanged(.inactive)
        store.scenePhaseChanged(.active)
        XCTAssertEqual(store.phase, .unlocked)
    }
    #endif

    #if os(macOS)
    func testInactiveCountsAsLeavingOnMacOS() async throws {
        let store = try await unlockedStoreWithImmediateTimeout()
        store.scenePhaseChanged(.inactive)
        store.scenePhaseChanged(.active)
        XCTAssertEqual(store.phase, .locked)
    }
    #endif

    func testKeychainSaveFailureNoticeSurvivesPhaseChange() async throws {
        let store = CoreStore(core: try HaloCore.open(dataDir: freshDir()), keyStore: FailingKeyStore())
        await store.start()
        await store.createVault(passphrase: "pw")
        guard case .recoveryKey = store.phase else { return XCTFail("expected recovery key, got \(store.phase)") }
        XCTAssertNotNil(store.message, "the Keychain notice is shown on the Recovery Key screen")
        store.confirmRecoveryKeySaved()
        XCTAssertNil(store.message, "changing screens clears the notice")
        store.lock()
        let ok = await store.unlockWithPassphrase("pw")
        XCTAssertTrue(ok)
        XCTAssertEqual(store.phase, .unlocked)
        XCTAssertNotNil(store.message, "the Keychain notice is shown after unlocking")
    }

    func testKeychainErrorIsPresentable() {
        let message = presentableMessage(KeychainError(status: -34018))
        XCTAssertTrue(message.contains("Keychain error -34018"), message)
    }

    func testChangePassphraseAndRegenerateRecovery() async throws {
        let store = try await TestVault.unlockedStore(passphrase: "old")
        try await store.changePassphrase(old: "old", new: "new")
        let maybeCode = try await store.regenerateRecoveryKeyBehindGate(passphrase: "new")
        let code = try XCTUnwrap(maybeCode)
        XCTAssertEqual(code.count, 34)
        do {
            _ = try await store.regenerateRecoveryKeyBehindGate(passphrase: "wrong")
            XCTFail("expected an error")
        } catch let error as HaloError {
            XCTAssertEqual(error.kind, .wrongPassphrase)
        }
        XCTAssertFalse(store.recoveryKeyGateShown)
        store.lock()
        let unlocked = await store.unlockWithRecovery(code)
        XCTAssertTrue(unlocked)
    }

    func testExportsWriteFiles() async throws {
        let store = try await TestVault.unlockedStore()
        let q = try store.exportQuarantine()
        XCTAssertTrue(FileManager.default.fileExists(atPath: q.path(percentEncoded: false)))
        let d = try store.diagnosticsReport()
        let lines = try String(contentsOf: d, encoding: .utf8).components(separatedBy: "\n")
        XCTAssertTrue(lines.contains("Unreadable items: 0"))
        XCTAssertTrue(lines.contains("Items needing a newer version: 0"))
        XCTAssertTrue(lines.contains("Vault: unlocked"))
    }
}

/// Every save fails, as on a Mac build without a keychain access group.
private struct FailingKeyStore: VaultKeyStore {
    func save(key: Data) throws { throw KeychainError(status: -34018) }
    func load(reason: String) async throws -> Data? { nil }
    func delete() {}
}

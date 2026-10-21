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
}

/// Every save fails, as on a Mac build without a keychain access group.
private struct FailingKeyStore: VaultKeyStore {
    func save(key: Data) throws { throw KeychainError(status: -34018) }
    func load(reason: String) async throws -> Data? { nil }
    func delete() {}
}

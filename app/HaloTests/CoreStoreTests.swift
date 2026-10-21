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

    func testOnlyBackgroundCountsAsLeavingWithImmediateTimeout() async throws {
        let defaults = UserDefaults(suiteName: UUID().uuidString)!
        let auto = AutoLock(defaults: defaults)
        auto.timeoutSeconds = 0
        let store = CoreStore(core: try HaloCore.open(dataDir: freshDir()), keyStore: NullKeyStore(), autoLock: auto)
        await store.start()
        await store.createVault(passphrase: "pw")
        store.confirmRecoveryKeySaved()
        XCTAssertEqual(store.phase, .unlocked)
        store.scenePhaseChanged(.inactive)
        store.scenePhaseChanged(.active)
        XCTAssertEqual(store.phase, .unlocked)
        store.scenePhaseChanged(.background)
        store.scenePhaseChanged(.active)
        XCTAssertEqual(store.phase, .locked)
    }
}

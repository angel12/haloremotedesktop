import XCTest
@testable import Halo

@MainActor
final class MultiVaultUnlockTests: XCTestCase {
    /// Two vaults, both locked, with their keys in `keys`.
    private func twoLockedVaults(_ keys: EphemeralKeyStore) async throws -> (AppStore, VaultStore, VaultStore) {
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: keys)
        await store.start()
        await store.createVault(passphrase: "first")
        store.confirmRecoveryKeySaved()
        let (work, _, saved) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
        XCTAssertTrue(saved)
        let halo = try XCTUnwrap(store.vaults.first)
        store.lock()
        XCTAssertEqual(store.phase, .locked)
        return (store, halo, work)
    }

    func testEachVaultHasItsOwnItem() async throws {
        let keys = EphemeralKeyStore()
        let (_, halo, work) = try await twoLockedVaults(keys)
        XCTAssertEqual(Set(keys.items.keys), [VaultKeyAccount.of(halo.id), VaultKeyAccount.of(work.id)])
        XCTAssertEqual(VaultKeyAccount.of("abc"), "vault-key.abc")
    }

    /// Spec §4.2: one biometric prompt unlocks every vault whose key is in the Keychain.
    func testOnePromptUnlocksEveryVault() async throws {
        let keys = EphemeralKeyStore()
        let (store, halo, work) = try await twoLockedVaults(keys)
        let before = keys.loads
        await store.unlockWithBiometrics()
        XCTAssertEqual(keys.loads - before, 1, "one prompt")
        XCTAssertEqual(halo.phase, .unlocked)
        XCTAssertEqual(work.phase, .unlocked)
        XCTAssertEqual(store.phase, .unlocked)
    }

    func testAMissingItemLeavesOnlyThatVaultLocked() async throws {
        let keys = EphemeralKeyStore()
        let (store, halo, work) = try await twoLockedVaults(keys)
        keys.delete(account: VaultKeyAccount.of(work.id))
        await store.unlockWithBiometrics()
        XCTAssertEqual(halo.phase, .unlocked)
        XCTAssertEqual(work.phase, .locked)
        XCTAssertEqual(store.phase, .unlocked)
        let ok = await store.unlockWithPassphrase("second", vault: work.id)
        XCTAssertTrue(ok)
        XCTAssertNotNil(keys.items[VaultKeyAccount.of(work.id)], "the key is saved after a passphrase unlock")
    }

    /// Spec §6 step 4: `vault-key` becomes `vault-key.<id>` on the first unlock.
    func testTheOldItemMovesToTheVaultsOwnAccount() async throws {
        let keys = EphemeralKeyStore()
        let root = URL(filePath: TestVault.freshDir())
        let first = AppStore(root: root, keyStore: keys)
        await first.start()
        await first.createVault(passphrase: "pw")
        first.confirmRecoveryKeySaved()
        let id = try XCTUnwrap(first.vaults.first?.id)
        first.lock()
        let key = try XCTUnwrap(keys.items[VaultKeyAccount.of(id)])
        keys.items = [VaultKeyAccount.legacy: key]

        let second = AppStore(root: root, keyStore: keys)
        await second.start()
        XCTAssertEqual(second.phase, .unlocked)
        XCTAssertEqual(Set(keys.items.keys), [VaultKeyAccount.of(id)])
    }

    func testAStaleOldItemIsDeleted() async throws {
        let keys = EphemeralKeyStore()
        let root = URL(filePath: TestVault.freshDir())
        let first = AppStore(root: root, keyStore: keys)
        await first.start()
        await first.createVault(passphrase: "pw")
        first.confirmRecoveryKeySaved()
        first.lock()
        keys.items = [VaultKeyAccount.legacy: Data(repeating: 7, count: 32)]

        let second = AppStore(root: root, keyStore: keys)
        await second.start()
        XCTAssertEqual(second.phase, .locked)
        XCTAssertTrue(keys.items.isEmpty)
        XCTAssertNotNil(second.message)
    }
}

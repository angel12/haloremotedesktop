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

    /// A legacy item with two item-less locked vaults, the first not its owner.
    private func legacyWithTwoVaults(_ keys: EphemeralKeyStore) async throws -> (AppStore, VaultStore, VaultStore, Data) {
        let (store, halo, work) = try await twoLockedVaults(keys)
        let workKey = try XCTUnwrap(keys.items[VaultKeyAccount.of(work.id)])
        keys.items = [VaultKeyAccount.legacy: workKey]
        return (store, halo, work, workKey)
    }

    func testALegacyKeyFindsItsOwnerAmongVaults() async throws {
        let keys = EphemeralKeyStore()
        let (store, halo, work, workKey) = try await legacyWithTwoVaults(keys)
        await store.unlockWithBiometrics()
        XCTAssertEqual(halo.phase, .locked)
        XCTAssertEqual(work.phase, .unlocked)
        XCTAssertEqual(keys.items, [VaultKeyAccount.of(work.id): workKey])
        XCTAssertNil(halo.message)
    }

    func testAPassphraseUnlockOfANonOwnerKeepsTheLegacyItem() async throws {
        let keys = EphemeralKeyStore()
        let (store, halo, _, _) = try await legacyWithTwoVaults(keys)
        let ok = await store.unlockWithPassphrase("first", vault: halo.id)
        XCTAssertTrue(ok)
        XCTAssertNotNil(keys.items[VaultKeyAccount.legacy])
    }

    func testAFailedSaveKeepsTheLegacyItem() async throws {
        let keys = SaveFailingKeyStore()
        let root = URL(filePath: TestVault.freshDir())
        let first = AppStore(root: root, keyStore: keys)
        await first.start()
        await first.createVault(passphrase: "pw")
        first.confirmRecoveryKeySaved()
        let id = try XCTUnwrap(first.vaults.first?.id)
        keys.inner.items = [:]
        first.lock()
        // Recover the real key through a working store, then present it as the legacy item.
        let good = EphemeralKeyStore()
        let helper = AppStore(root: root, keyStore: good)
        await helper.start()
        _ = await helper.unlockWithPassphrase("pw")
        keys.inner.items = [VaultKeyAccount.legacy: try XCTUnwrap(good.items[VaultKeyAccount.of(id)])]
        helper.lock()

        let second = AppStore(root: root, keyStore: keys)
        await second.start()
        XCTAssertEqual(second.phase, .unlocked)
        XCTAssertNotNil(keys.inner.items[VaultKeyAccount.legacy])
        XCTAssertEqual(second.vaults.first?.message, AppStore.biometricsUnavailable)
    }
}

/// Loads like `EphemeralKeyStore` but every save fails.
private final class SaveFailingKeyStore: VaultKeyStore, @unchecked Sendable {
    let inner = EphemeralKeyStore()
    func save(key: Data, account: String) throws { throw KeychainError(status: -34018) }
    func load(accounts: [String], reason: String) async throws -> [String: Data] {
        try await inner.load(accounts: accounts, reason: reason)
    }
    func delete(account: String) { inner.delete(account: account) }
}

import XCTest
@testable import Halo

@MainActor
final class VaultStoreTests: XCTestCase {
    /// Spec §6: an install from before multiple vaults opens as its one vault.
    func testAnOldInstallOpensAsItsOneVault() async throws {
        let root = URL(filePath: TestVault.freshDir())
        do {
            let old = try HaloCore.open(dataDir: root.path(percentEncoded: false))
            _ = try old.createVault(passphrase: "pw")
            _ = try old.createFolder(parent: nil, name: "Servers", position: .end)
            old.lock()
        }
        let store = AppStore(root: root, keyStore: EphemeralKeyStore())
        await store.start()
        XCTAssertEqual(store.vaults.map { $0.entry.kind }, [.local])
        XCTAssertEqual(store.phase, .locked)
        let ok = await store.unlockWithPassphrase("pw")
        XCTAssertTrue(ok)
        XCTAssertEqual(store.library?.children(of: nil).map(\.name), ["Servers"])
        XCTAssertTrue(FileManager.default.fileExists(atPath: root.appending(path: "vaults.json").path(percentEncoded: false)))
    }

    func testAFreshRootIsWelcomeAndCreatesALocalVault() async throws {
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: EphemeralKeyStore())
        await store.start()
        XCTAssertEqual(store.phase, .welcome)
        await store.createVault(passphrase: "pw")
        guard case .recoveryKey = store.phase else { return XCTFail("expected the Recovery Key, got \(store.phase)") }
        XCTAssertEqual(store.vaults.map { $0.entry.kind }, [.local])
        XCTAssertEqual(store.vaults.first?.name, "Halo")
        XCTAssertNil(store.sync, "a Local vault has no sync")
        store.confirmRecoveryKeySaved()
        XCTAssertEqual(store.phase, .unlocked)
    }

    func testCancellingAJoinRemovesTheICloudEntry() async throws {
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: EphemeralKeyStore())
        await store.start()
        let joining = try XCTUnwrap(store.beginICloudJoin())
        XCTAssertNotNil(joining.sync)
        XCTAssertEqual(store.vaults.count, 1)
        XCTAssertEqual(store.phase, .welcome, "a vault still being joined isn't one yet")
        XCTAssertTrue(store.beginICloudJoin() === joining, "a second Join reuses the entry")
        await store.abandonICloudJoin()
        XCTAssertTrue(store.vaults.isEmpty)
    }

    func testCreatingAfterAnEmptyJoinMakesTheICloudVault() async throws {
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: EphemeralKeyStore())
        await store.start()
        let joining = try XCTUnwrap(store.beginICloudJoin())
        await store.createVault(passphrase: "pw", kind: .icloud)
        XCTAssertEqual(store.vaults.count, 1, "the join's entry is the new vault")
        XCTAssertTrue(store.vaults.first === joining)
        XCTAssertEqual(store.vaults.first?.entry.kind, .icloud)
        store.confirmRecoveryKeySaved()
        XCTAssertNotNil(store.sync)
    }
}

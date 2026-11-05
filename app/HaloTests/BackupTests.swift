import XCTest
@testable import Halo

@MainActor
final class BackupTests: XCTestCase {
    private func unlocked(passphrase: String) async throws -> (HaloCore, CoreStore) {
        let core = try HaloCore.open(dataDir: TestVault.freshDir())
        let store = CoreStore(core: core, keyStore: EphemeralKeyStore())
        await store.start()
        await store.createVault(passphrase: passphrase)
        store.confirmRecoveryKeySaved()
        XCTAssertEqual(store.phase, .unlocked)
        return (core, store)
    }

    private func rootNames(_ core: HaloCore) throws -> [String] {
        try core.children(parent: nil).map(\.name)
    }

    func testExportThenRestoreBringsBackTheVaultLocked() async throws {
        let (core, store) = try await unlocked(passphrase: "pw")
        _ = try core.createFolder(parent: nil, name: "Kept", position: .end)
        let backup = try await store.exportBackup()
        _ = try core.createFolder(parent: nil, name: "After the backup", position: .end)

        try await store.restoreBackup(from: backup)
        XCTAssertEqual(store.phase, .locked)
        XCTAssertNotNil(store.message)
        let ok = await store.unlockWithPassphrase("pw")
        XCTAssertTrue(ok)
        XCTAssertEqual(try rootNames(core), ["Kept"])
        XCTAssertTrue(store.snapshots().contains { $0.preRestore }, "the replaced vault is kept as a snapshot")
    }

    func testRestoreOnTheWelcomeScreenOpensTheBackupsVault() async throws {
        let (core, store) = try await unlocked(passphrase: "first")
        _ = try core.createFolder(parent: nil, name: "Servers", position: .end)
        let backup = try await store.exportBackup()

        let freshCore = try HaloCore.open(dataDir: TestVault.freshDir())
        let fresh = CoreStore(core: freshCore, keyStore: EphemeralKeyStore())
        await fresh.start()
        XCTAssertEqual(fresh.phase, .welcome)
        try await fresh.restoreBackup(from: backup)
        XCTAssertEqual(fresh.phase, .locked)
        let ok = await fresh.unlockWithPassphrase("first")
        XCTAssertTrue(ok)
        XCTAssertEqual(try rootNames(freshCore), ["Servers"])
    }

    func testAFileThatIsNotABackupChangesNothing() async throws {
        let (core, store) = try await unlocked(passphrase: "pw")
        _ = try core.createFolder(parent: nil, name: "Kept", position: .end)
        let junk = FileManager.default.temporaryDirectory.appending(path: "\(UUID().uuidString).txt")
        try Data("not a vault".utf8).write(to: junk)

        do {
            try await store.restoreBackup(from: junk)
            XCTFail("expected an error")
        } catch {}
        XCTAssertEqual(store.phase, .unlocked)
        XCTAssertEqual(try rootNames(core), ["Kept"])
    }

    func testRestoreWithoutAnInitializedCoreReopensTheStore() async throws {
        let (_, original) = try await unlocked(passphrase: "pw")
        let backup = try await original.exportBackup()
        let dir = URL(filePath: TestVault.freshDir())
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let failed = CoreStore(
            failure: "Damaged vault header",
            recoveryConfig: LaunchConfig(dataDir: dir, keyStore: EphemeralKeyStore()))
        try await failed.restoreBackup(from: backup)
        XCTAssertEqual(failed.phase, .locked)
        let unlocked = await failed.unlockWithPassphrase("pw")
        XCTAssertTrue(unlocked)
        XCTAssertNotNil(failed.library)
        XCTAssertNotNil(failed.sync)
    }

    func testUnlockTakesTodaysSnapshot() async throws {
        let (_, store) = try await unlocked(passphrase: "pw")
        store.lock()
        let ok = await store.unlockWithPassphrase("pw")
        XCTAssertTrue(ok)
        // The snapshot runs in a background task.
        for _ in 0..<50 where store.snapshots().isEmpty { try await Task.sleep(for: .milliseconds(100)) }
        XCTAssertEqual(store.snapshots().count, 1)
    }
}

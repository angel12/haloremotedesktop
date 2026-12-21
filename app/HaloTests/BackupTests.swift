import SQLite3
import XCTest
@testable import Halo

@MainActor
final class BackupTests: XCTestCase {
    private func unlocked(passphrase: String) async throws -> (HaloCore, AppStore) {
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: EphemeralKeyStore())
        await store.start()
        await store.createVault(passphrase: passphrase)
        store.confirmRecoveryKeySaved()
        XCTAssertEqual(store.phase, .unlocked)
        return (try XCTUnwrap(store.vaults.first?.core), store)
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

    func testRestoreOnTheWelcomeScreenAddsTheBackupsVault() async throws {
        let (core, store) = try await unlocked(passphrase: "first")
        _ = try core.createFolder(parent: nil, name: "Servers", position: .end)
        let backup = try await store.exportBackup()

        let fresh = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: EphemeralKeyStore())
        await fresh.start()
        XCTAssertEqual(fresh.phase, .welcome)
        try await fresh.restoreBackup(from: backup)
        XCTAssertEqual(fresh.phase, .locked)
        XCTAssertEqual(fresh.vaults.map { $0.entry.kind }, [.local])
        let ok = await fresh.unlockWithPassphrase("first")
        XCTAssertTrue(ok)
        XCTAssertEqual(try rootNames(try XCTUnwrap(fresh.vaults.first?.core)), ["Servers"])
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

    /// Spec §5: a vault whose database can't open fails alone and can be recovered.
    func testAVaultWithADamagedHeaderIsRecoveredFromABackup() async throws {
        let root = URL(filePath: TestVault.freshDir())
        let backup = FileManager.default.temporaryDirectory.appending(path: "\(UUID().uuidString).sqlite")
        do {
            // An install from before multiple vaults, then its header damaged.
            let old = try HaloCore.open(dataDir: root.path(percentEncoded: false))
            _ = try old.createVault(passphrase: "pw")
            _ = try old.createFolder(parent: nil, name: "Recovered", position: .end)
            try old.exportBackup(path: backup.path(percentEncoded: false))
            old.lock()
        }
        var db: OpaquePointer?
        XCTAssertEqual(sqlite3_open(root.appending(path: "halo.sqlite").path(percentEncoded: false), &db), SQLITE_OK)
        XCTAssertEqual(sqlite3_exec(db, "UPDATE meta SET value = X'636F7272757074' WHERE key = 'vault_header'",
                                    nil, nil, nil), SQLITE_OK)
        sqlite3_close(db)

        let store = AppStore(root: root, keyStore: EphemeralKeyStore())
        await store.start()
        guard case .failed = store.phase else { return XCTFail("expected failed, got \(store.phase)") }
        XCTAssertTrue(store.canRecoverFromBackup)
        try await store.restoreBackup(from: backup)
        XCTAssertEqual(store.phase, .locked)
        let ok = await store.unlockWithPassphrase("pw")
        XCTAssertTrue(ok)
        XCTAssertEqual(store.library?.children(of: nil).map(\.name), ["Recovered"])
    }

    func testConfirmationCancelPreservesSameAndDifferentVaults() async throws {
        let (core, store) = try await unlocked(passphrase: "current")
        _ = try core.createFolder(parent: nil, name: "Current", position: .end)
        let (_, other) = try await unlocked(passphrase: "different")
        for source in [try await store.exportBackup(), try await other.exportBackup()] {
            var confirmation = BackupRestoreConfirmation(source: source)
            confirmation.cancel()
            if let confirmed = confirmation.confirm() {
                try await store.restoreBackup(from: confirmed)
                XCTFail("cancel must not restore")
            }
            XCTAssertEqual(store.phase, .unlocked)
            XCTAssertEqual(try rootNames(core), ["Current"])
            confirmation.source = source
            XCTAssertEqual(confirmation.confirm(), source)
            XCTAssertNil(confirmation.confirm(), "confirmation can be consumed only once")
        }
        XCTAssertTrue(BackupRestoreConfirmation.warning.contains("BACKUP"))
        XCTAssertTrue(BackupRestoreConfirmation.warning.contains("has not checked"))
    }

    func testConfirmedDifferentVaultRequiresBackupCredentials() async throws {
        let (_, current) = try await unlocked(passphrase: "current")
        let (_, other) = try await unlocked(passphrase: "backup")
        var confirmation = BackupRestoreConfirmation(source: try await other.exportBackup())
        let source = try XCTUnwrap(confirmation.confirm())
        try await current.restoreBackup(from: source)
        XCTAssertEqual(current.phase, .locked)
        let wrong = await current.unlockWithPassphrase("current")
        XCTAssertFalse(wrong)
        let correct = await current.unlockWithPassphrase("backup")
        XCTAssertTrue(correct)
    }

    func testRecoveryEligibilityUsesTypedHeaderFailureOnly() {
        for kind: ErrorKind in [.storage, .corrupt, .unexpected, .inUse, .invalid, .corruptHeader] {
            let error = HaloError.Failed(kind: kind, message: "same message", retryable: false)
            XCTAssertEqual(AppStore.recoveryIsAvailable(for: error), kind == .corruptHeader)
        }
    }

    func testUnlockTakesTodaysSnapshot() async throws {
        let (_, store) = try await unlocked(passphrase: "pw")
        store.lock()
        let ok = await store.unlockWithPassphrase("pw")
        XCTAssertTrue(ok)
        // The snapshot runs in a low-priority background task; wait for it to finish (a
        // busy CI runner can take longer than any fixed deadline).
        let vault = try XCTUnwrap(store.focusedVault)
        await vault.snapshotTask?.value
        XCTAssertEqual(store.snapshots().count, 1)
    }

    // MARK: A server vault's backup (final review C1)

    func testALocalVaultExportsWithItsOwnPassphrase() async throws {
        let (_, store) = try await unlocked(passphrase: "pw")
        XCTAssertFalse(store.backupNeedsPassphrase())
        do {
            _ = try await store.exportBackup(passphrase: "another")
            XCTFail("a vault with its own passphrase gets no second one")
        } catch {
            XCTAssertEqual((error as? HaloError)?.kind, .invalid)
        }
        XCTAssertFalse(store.busy)
    }

    /// A server vault's backup opens as a Local vault with the passphrase chosen for it, and
    /// with its new Recovery Key, without the server.
    func testAServerVaultsBackupOpensWithoutTheServer() async throws {
        try XCTSkipUnless(TestHaloServer.isRunning, "test-halo-server isn't running")
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: EphemeralKeyStore(),
                             defaults: try ServerStoreTests.freshDefaults())
        await store.start()
        let server = try await TestHaloServer.signIn(store)
        let vault = try await store.createServerVault(server, name: "Team")
        let core = try XCTUnwrap(vault.core)
        _ = try core.createFolder(parent: nil, name: "Racks", position: .end)
        XCTAssertTrue(store.backupNeedsPassphrase(vault: vault.id))
        do {
            _ = try await store.exportBackup(vault: vault.id)
            XCTFail("a plain copy would open nowhere")
        } catch {
            XCTAssertEqual((error as? HaloError)?.kind, .invalid)
        }
        let backup = try await store.exportBackup(vault: vault.id, passphrase: "backup passphrase")
        XCTAssertTrue(store.backupNeedsPassphrase(vault: vault.id), "the vault itself is unchanged")

        let fresh = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: EphemeralKeyStore())
        await fresh.start()
        try await fresh.restoreBackup(from: backup.url)
        XCTAssertEqual(fresh.vaults.map { $0.entry.kind }, [.local])
        let byPassphrase = await fresh.unlockWithPassphrase("backup passphrase")
        XCTAssertTrue(byPassphrase)
        let restored = try XCTUnwrap(fresh.vaults.first?.core)
        XCTAssertEqual(try rootNames(restored), ["Racks"])
        fresh.lock()
        let byRecovery = await fresh.unlockWithRecovery(backup.recoveryCode)
        XCTAssertTrue(byRecovery)
        XCTAssertEqual(try rootNames(restored), ["Racks"])
    }
}

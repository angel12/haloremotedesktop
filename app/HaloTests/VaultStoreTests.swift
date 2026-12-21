import XCTest
@testable import Halo

@MainActor
final class VaultStoreTests: XCTestCase {
    #if DEBUG
    func testUITestSeedCreatesAnIsolatedVaultThatCanBeUnlockedAgain() async throws {
        let defaults = UserDefaults.standard
        let original = defaults.volatileDomain(forName: UserDefaults.argumentDomain)
        defer { defaults.setVolatileDomain(original, forName: UserDefaults.argumentDomain) }
        let name = "uitest-\(UUID().uuidString)"
        let root = FileManager.default.temporaryDirectory.appending(path: name, directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        defaults.setVolatileDomain(original.merging([
            "HaloTestDataName": name, "HaloResetData": true,
            "HaloNoKeychain": true, "HaloSeedTestVault": true,
        ]) { _, value in value }, forName: UserDefaults.argumentDomain)
        let store = AppStore(root: root, keyStore: NullKeyStore())
        await store.start()
        XCTAssertEqual(store.phase, .unlocked)
        XCTAssertEqual(store.vaults.map { $0.name }, ["Halo"])
        store.lock()
        let unlocked = await store.unlockWithPassphrase("correct horse battery")
        XCTAssertTrue(unlocked)
    }
    #endif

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

    func testLaunchAddsTheVaultIdToAnOldTabsFile() async throws {
        let root = URL(filePath: TestVault.freshDir())
        do {
            let old = try HaloCore.open(dataDir: root.path(percentEncoded: false))
            _ = try old.createVault(passphrase: "pw")
            old.lock()
        }
        let url = root.appending(path: TabsFile.fileName)
        try Data(#"{"tabs":[{"hostId":"h","endpointId":"e"}]}"#.utf8).write(to: url)
        let store = AppStore(root: root, keyStore: EphemeralKeyStore(), remembersTabs: true)
        await store.start()
        XCTAssertEqual(TabsFile.load(from: url)?.tabs.first?.vaultId, store.vaults.first?.id)
    }

    /// Spec §7: tabs restore into the right vaults, each as its vault unlocks, in their order.
    func testTabsComeBackIntoTheirOwnVaults() async throws {
        let root = URL(filePath: TestVault.freshDir())
        var ids: (halo: String, work: String) = ("", "")
        do {
            let store = AppStore(root: root, keyStore: EphemeralKeyStore(), remembersTabs: true)
            await store.start()
            await store.createVault(passphrase: "first")
            store.confirmRecoveryKeySaved()
            let halo = try XCTUnwrap(store.vaults.first)
            let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
            ids = (halo.id, work.id)
            let sessions = try XCTUnwrap(store.sessions)
            for (vault, name) in [(halo, "a"), (work, "b"), (halo, "c")] {
                let library = try XCTUnwrap(vault.library)
                let id = try XCTUnwrap(library.newComputer(name: name, address: "192.0.2.1", protocols: [.ssh], parent: nil))
                let row = try XCTUnwrap(library.row(id))
                sessions.open(host: row, endpoint: try XCTUnwrap(row.endpoints.first), library: library)
            }
            XCTAssertEqual(sessions.tabs.map(\.vaultName), ["Halo", "Work", "Halo"])
            for tab in sessions.tabs { tab.shutDown() }
        }
        let store = AppStore(root: root, keyStore: EphemeralKeyStore(), remembersTabs: true)
        await store.start()
        let sessions = try XCTUnwrap(store.sessions)
        _ = await store.unlockWithPassphrase("first", vault: ids.halo)
        XCTAssertEqual(sessions.tabs.map(\.title), ["a · SSH", "c · SSH"])
        _ = await store.unlockWithPassphrase("second", vault: ids.work)
        XCTAssertEqual(sessions.tabs.map(\.title), ["a · SSH", "b · SSH", "c · SSH"])
        XCTAssertEqual(sessions.tabs.map(\.vaultId), [ids.halo, ids.work, ids.halo])
        XCTAssertEqual(sessions.tabs.map(\.phase), [.notConnected, .notConnected, .notConnected])
    }

    func testReconnectingATabOfALockedVaultAsksToUnlockIt() async throws {
        let store = try await TestVault.unlockedStore()
        let halo = try XCTUnwrap(store.vaults.first)
        let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
        let sessions = try XCTUnwrap(store.sessions)
        let workLibrary = try XCTUnwrap(work.library)
        let id = try XCTUnwrap(workLibrary.newComputer(name: "w", address: "192.0.2.1", protocols: [.ssh], parent: nil))
        let row = try XCTUnwrap(workLibrary.row(id))
        sessions.open(host: row, endpoint: try XCTUnwrap(row.endpoints.first), library: workLibrary)
        let tab = try XCTUnwrap(sessions.tabs.first)
        tab.shutDown()
        tab.phase = .notConnected
        sessions.connect(tab, library: try XCTUnwrap(halo.library))
        XCTAssertEqual(tab.phase, .notConnected)
        XCTAssertEqual(tab.notice, "Unlock Work first.")
    }

    /// Keep Both copies share node ids across vaults: a locked vault's tab must never act on another vault's row.
    func testDuplicateAndSaveDefaultOnATabOfALockedVaultDoNothing() async throws {
        let store = try await TestVault.unlockedStore()
        let halo = try XCTUnwrap(store.vaults.first)
        let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
        let library = try XCTUnwrap(halo.library)
        let sessions = try XCTUnwrap(store.sessions)
        let id = try XCTUnwrap(library.newComputer(name: "h", address: "192.0.2.1", protocols: [.vnc], parent: nil))
        let row = try XCTUnwrap(library.row(id))
        let endpoint = try XCTUnwrap(row.endpoints.first)
        // A tab of Work that happens to carry Halo's ids (what a Keep Both copy looks like).
        let tab = SessionTab(hostId: id, endpointId: endpoint.id, hostName: "h", graphical: .vnc,
                             settings: GraphicalSettings(model: nil, protocol: .vnc), vaultId: work.id)
        tab.displayMode = .actualSize
        sessions.duplicate(tab, library: library)
        XCTAssertTrue(sessions.tabs.isEmpty)
        XCTAssertEqual(tab.notice, "Unlock Work first.")
        let target = Target.endpoint(host: id, endpoint: endpoint.id)
        let before = GraphicalSettings(model: library.inspector(target), protocol: .vnc).scaling
        sessions.saveDisplayModeAsDefault(tab, library: library)
        XCTAssertEqual(GraphicalSettings(model: library.inspector(target), protocol: .vnc).scaling, before)
        XCTAssertNotEqual(before, .actualSize)
    }

    func testVaultOrderIsSavedForTheNextLaunch() async throws {
        let root = URL(filePath: TestVault.freshDir())
        do {
            let store = AppStore(root: root, keyStore: EphemeralKeyStore())
            await store.start()
            await store.createVault(passphrase: "first")
            store.confirmRecoveryKeySaved()
            let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
            store.moveVault(work.id, before: try XCTUnwrap(store.vaults.first).id)
            XCTAssertEqual(store.vaults.map(\.name), ["Work", "Halo"])
        }
        let again = AppStore(root: root, keyStore: EphemeralKeyStore())
        XCTAssertEqual(again.vaults.map(\.name), ["Work", "Halo"])
    }

    func testTheLockScreenUnlocksTheChosenVault() async throws {
        let store = try await TestVault.unlockedStore(passphrase: "first")
        let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
        store.lock()
        store.unlockTargetId = work.id
        let ok = await store.unlockWithPassphrase("second")
        XCTAssertTrue(ok)
        XCTAssertEqual(work.phase, .unlocked)
        XCTAssertEqual(store.vaults.first?.phase, .locked)
        XCTAssertEqual(store.phase, .unlocked)
    }

    private func twoVaults() async throws -> (AppStore, VaultStore, VaultStore) {
        let store = try await TestVault.unlockedStore(passphrase: "first")
        let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
        return (store, try XCTUnwrap(store.vaults.first), work)
    }

    func testANewLocalVaultGetsItsNameAndRecoveryKey() async throws {
        let store = try await TestVault.unlockedStore()
        let code = await store.createAnotherVault(kind: .local, name: "Lab", passphrase: "lab")
        XCTAssertEqual(code?.count, 34)
        XCTAssertEqual(store.vaults.map(\.name), ["Halo", "Lab"])
        XCTAssertEqual(store.vaults.last?.phase, .unlocked)
        XCTAssertEqual(store.phase, .unlocked)
    }

    func testARenameIsKeptAndReachesTheVault() async throws {
        let root = URL(filePath: TestVault.freshDir())
        do {
            let store = AppStore(root: root, keyStore: EphemeralKeyStore())
            await store.start()
            await store.createVault(passphrase: "pw")
            store.confirmRecoveryKeySaved()
            let halo = try XCTUnwrap(store.vaults.first)
            store.renameVault(halo.id, to: "Home")
            XCTAssertEqual(halo.name, "Home")
            XCTAssertEqual(try halo.core?.vaultName(), "Home")
        }
        XCTAssertEqual(AppStore(root: root, keyStore: EphemeralKeyStore()).vaults.map(\.name), ["Home"])
    }

    func testUnlockPicksUpANameChangedElsewhere() async throws {
        let (store, _, work) = try await twoVaults()
        try work.core?.setVaultName(name: "Renamed elsewhere")
        store.lock()
        let ok = await store.unlockWithPassphrase("second", vault: work.id)
        XCTAssertTrue(ok)
        XCTAssertEqual(work.name, "Renamed elsewhere")
    }

    func testRemovingALocalVaultDeletesItsDataKeyAndTabs() async throws {
        let keys = EphemeralKeyStore()
        let store = try await TestVault.unlockedStore(passphrase: "first", keyStore: keys)
        let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
        let library = try XCTUnwrap(work.library)
        let id = try XCTUnwrap(library.newComputer(name: "w", address: "192.0.2.1", protocols: [.ssh], parent: nil))
        let row = try XCTUnwrap(library.row(id))
        let sessions = try XCTUnwrap(store.sessions)
        sessions.open(host: row, endpoint: try XCTUnwrap(row.endpoints.first), library: library)
        let folder = try XCTUnwrap(work.dataDir)
        XCTAssertTrue(FileManager.default.fileExists(atPath: folder.path(percentEncoded: false)))

        await store.removeVault(work.id)
        XCTAssertEqual(store.vaults.map(\.name), ["Halo"])
        XCTAssertFalse(FileManager.default.fileExists(atPath: folder.path(percentEncoded: false)))
        XCTAssertNil(keys.items[VaultKeyAccount.of(work.id)])
        XCTAssertTrue(sessions.tabs.isEmpty)
        XCTAssertEqual(store.phase, .unlocked)
    }

    func testRemovingTheICloudVaultLeavesTheOthers() async throws {
        let store = try await TestVault.unlockedStore()
        let (cloud, _, _) = try await store.addVault(kind: .icloud, name: "iCloud", passphrase: "cloud")
        XCTAssertNotNil(store.sync)
        await store.removeVault(cloud.id)
        XCTAssertNil(store.sync)
        XCTAssertEqual(store.vaults.map { $0.entry.kind }, [.local])
        XCTAssertNotNil(store.beginICloudJoin(), "it can be joined again")
    }

    /// Spec §5: a backup of a registered vault asks Replace or Keep Both.
    func testABackupOfARegisteredVaultClashesAndCanBeKeptBeside() async throws {
        let store = try await TestVault.unlockedStore(passphrase: "first")
        let halo = try XCTUnwrap(store.vaults.first)
        let backup = try await store.exportBackup(vault: halo.id)
        guard case .clash(let existing) = try await store.addBackup(from: backup) else {
            return XCTFail("expected a clash")
        }
        XCTAssertTrue(existing === halo)
        guard case .added(let copy) = try await store.addBackup(from: backup, keepBoth: true) else {
            return XCTFail("expected an added vault")
        }
        XCTAssertNotEqual(copy.id, halo.id)
        XCTAssertEqual(copy.entry.kind, .local)
        XCTAssertEqual(copy.phase, .locked)
        let ok = await store.unlockWithPassphrase("first", vault: copy.id)
        XCTAssertTrue(ok)
    }

    /// A locked vault's encrypted name would win back on unlock, so its rename is refused.
    func testRenamingALockedVaultIsRefused() async throws {
        let root = URL(filePath: TestVault.freshDir())
        let store = AppStore(root: root, keyStore: EphemeralKeyStore())
        await store.start()
        await store.createVault(passphrase: "first")
        store.confirmRecoveryKeySaved()
        let (work, _, _) = try await store.addVault(kind: .local, name: "Work", passphrase: "second")
        store.lock()
        store.renameVault(work.id, to: "Lost")
        XCTAssertEqual(work.name, "Work")
        XCTAssertEqual(AppStore(root: root, keyStore: EphemeralKeyStore()).vaults.map(\.name), ["Halo", "Work"])
        let ok = await store.unlockWithPassphrase("second", vault: work.id)
        XCTAssertTrue(ok)
        XCTAssertEqual(work.name, "Work")
    }

    func testARenameWhileUnlockedSurvivesLockAndUnlock() async throws {
        let (store, _, work) = try await twoVaults()
        store.renameVault(work.id, to: "Office")
        store.lock()
        let ok = await store.unlockWithPassphrase("second", vault: work.id)
        XCTAssertTrue(ok)
        XCTAssertEqual(work.name, "Office")
        XCTAssertEqual(try work.core?.vaultName(), "Office")
    }

    func testCopyingAFolderLeavesTheSourceAndAddsItToTheTarget() async throws {
        let (store, halo, work) = try await twoVaults()
        let source = try XCTUnwrap(halo.library)
        let kit = try XCTUnwrap(source.newFolder(name: "Kit", parent: nil))
        _ = try XCTUnwrap(source.newComputer(name: "beta", address: "192.0.2.2", protocols: [.ssh], parent: kit))
        await store.transfer([kit], from: halo.id, to: work.id, parent: nil, copy: true)
        XCTAssertEqual(source.children(of: nil).map(\.name), ["Kit"])
        let target = try XCTUnwrap(work.library)
        let copied = try XCTUnwrap(target.children(of: nil).first { $0.name == "Kit" })
        XCTAssertNotEqual(copied.id, kit, "fresh ids")
        XCTAssertEqual(target.children(of: copied.id).map(\.name), ["beta"])
    }

    func testMovingTrashesTheSource() async throws {
        let (store, halo, work) = try await twoVaults()
        let source = try XCTUnwrap(halo.library)
        let kit = try XCTUnwrap(source.newFolder(name: "Kit", parent: nil))
        await store.transfer([kit], from: halo.id, to: work.id, parent: nil, copy: false)
        XCTAssertTrue(source.children(of: nil).isEmpty)
        XCTAssertEqual(source.trash().map(\.name), ["Kit"], "restorable from the source's Trash")
        XCTAssertEqual(work.library?.children(of: nil).map(\.name), ["Kit"])
        XCTAssertNil(source.message)
    }

    func testALockedTargetIsRefused() async throws {
        let (store, halo, work) = try await twoVaults()
        let source = try XCTUnwrap(halo.library)
        let kit = try XCTUnwrap(source.newFolder(name: "Kit", parent: nil))
        work.lock()
        await store.transfer([kit], from: halo.id, to: work.id, parent: nil, copy: false)
        XCTAssertEqual(source.message, "Unlock Work first.")
        XCTAssertEqual(source.children(of: nil).map(\.name), ["Kit"])
    }

    func testDroppingNodesFromAnotherVaultMovesThem() async throws {
        let (store, halo, work) = try await twoVaults()
        let kit = try XCTUnwrap(halo.library?.newFolder(name: "Kit", parent: nil))
        XCTAssertTrue(store.drop([NodeDrag(vault: halo.id, node: kit)], into: work.id, parent: nil, copy: false))
        for _ in 0..<50 where work.library?.children(of: nil).isEmpty ?? true {
            try await Task.sleep(for: .milliseconds(100))
        }
        XCTAssertEqual(work.library?.children(of: nil).map(\.name), ["Kit"])
    }

    func testSettingsActOnTheChosenVault() async throws {
        let (store, halo, work) = try await twoVaults()
        try await store.changePassphrase(old: "second", new: "changed", vault: work.id)
        store.lock()
        let old = await store.unlockWithPassphrase("second", vault: work.id)
        XCTAssertFalse(old)
        let new = await store.unlockWithPassphrase("changed", vault: work.id)
        XCTAssertTrue(new)
        let untouched = await store.unlockWithPassphrase("first", vault: halo.id)
        XCTAssertTrue(untouched)
    }

    func testMovingTheSelectedNodeClearsTheSelectionButCopyingKeepsIt() async throws {
        let (store, halo, work) = try await twoVaults()
        let source = try XCTUnwrap(halo.library)
        let kit = try XCTUnwrap(source.newFolder(name: "Kit", parent: nil))
        source.selection = .node(kit)
        await store.transfer([kit], from: halo.id, to: work.id, parent: nil, copy: true)
        XCTAssertEqual(source.selection, .node(kit))
        await store.transfer([kit], from: halo.id, to: work.id, parent: nil, copy: false)
        XCTAssertNil(source.selection)
        XCTAssertNil(store.workspace.selection)
    }

    // MARK: Final review fixes

    /// The name is in the encrypted record from the start, so a backup comes back named.
    func testAKeepBothCopyOfANewLocalVaultComesBackWithItsName() async throws {
        let (store, _, work) = try await twoVaults()
        XCTAssertEqual(try work.core?.vaultName(), "Work")
        let backup = try await store.exportBackup(vault: work.id)
        guard case .clash = try await store.addBackup(from: backup) else { return XCTFail("expected a clash") }
        guard case .added(let copy) = try await store.addBackup(from: backup, keepBoth: true) else {
            return XCTFail("expected an added vault")
        }
        let ok = await store.unlockWithPassphrase("second", vault: copy.id)
        XCTAssertTrue(ok)
        XCTAssertEqual(copy.name, "Work")
    }

    func testWelcomesVaultAndANewICloudVaultHaveTheirNamesEncrypted() async throws {
        let store = try await TestVault.unlockedStore()
        XCTAssertEqual(try store.vaults.first?.core?.vaultName(), "Halo")
        let (cloud, _, _) = try await store.addVault(kind: .icloud, name: "iCloud", passphrase: "cloud")
        XCTAssertEqual(try cloud.core?.vaultName(), cloud.name)
    }

    /// A vault name may hold "/" (and ":" or NUL); the backup's file name may not.
    func testABackupOfAVaultNamedWithASlashExports() async throws {
        let store = try await TestVault.unlockedStore()
        let (lab, _, _) = try await store.addVault(kind: .local, name: "Home/Lab", passphrase: "lab")
        let url = try await store.exportBackup(vault: lab.id)
        XCTAssertTrue(FileManager.default.fileExists(atPath: url.path(percentEncoded: false)))
        XCTAssertTrue(url.lastPathComponent.hasPrefix("Home-Lab Backup "), url.lastPathComponent)
        XCTAssertEqual(url.deletingLastPathComponent().standardizedFileURL,
                       FileManager.default.temporaryDirectory.standardizedFileURL)
        XCTAssertEqual(VaultStore.backupFileName(vaultName: "a/b:c\u{0}d", day: "2026-11-07"),
                       "a-b-c-d Backup 2026-11-07.halobackup")
        XCTAssertEqual(VaultStore.backupFileName(vaultName: "..", day: "2026-11-07"),
                       "Vault Backup 2026-11-07.halobackup")
    }

    /// Removing a Local vault always asks for its name; the iCloud vault only while
    /// changes made here haven't reached iCloud.
    func testRemovingTheICloudVaultAsksForConfirmationOnlyWithUnsentChanges() async throws {
        let store = try await TestVault.unlockedStore()
        let local = try XCTUnwrap(store.vaults.first)
        XCTAssertEqual(local.removalCheck, .local)
        XCTAssertTrue(local.removalCheck.needsConfirmation)
        let (cloud, _, _) = try await store.addVault(kind: .icloud, name: "iCloud", passphrase: "cloud")
        cloud.sync?.refresh()
        // Sync off (test builds can't turn it on): what this device has may not be in iCloud.
        XCTAssertEqual(cloud.removalCheck, .iCloud(unsent: nil))
        XCTAssertTrue(cloud.removalCheck.needsConfirmation)

        // Sync on and everything sent: removing loses nothing, as before.
        let engine = try XCTUnwrap(cloud.core).sync()
        try engine.enable(account: "_account")
        _ = try engine.initialFetchDone()
        for _ in 0..<5 {
            for change in try engine.pendingChanges(limit: 1000) {
                if let out = try engine.outgoing(id: change.id) {
                    _ = try engine.pushSucceeded(id: change.id, version: Data("v".utf8), generation: out.generation)
                }
            }
        }
        cloud.sync?.refresh()
        XCTAssertEqual(cloud.removalCheck, .iCloud(unsent: 0))
        XCTAssertFalse(cloud.removalCheck.needsConfirmation)
        XCTAssertNil(cloud.removalCheck.warning)

        // A change that hasn't been sent.
        _ = try XCTUnwrap(cloud.library?.newFolder(name: "Unsent", parent: nil))
        cloud.sync?.refresh()
        let check = cloud.removalCheck
        guard case .iCloud(let unsent?) = check, unsent > 0 else { return XCTFail("expected unsent changes, got \(check)") }
        XCTAssertTrue(check.needsConfirmation)
        XCTAssertTrue(check.warning?.contains("reached iCloud yet") ?? false, check.warning ?? "")
        XCTAssertEqual(RemovalCheck.iCloud(unsent: 1).warning,
                       "1 change made on this device hasn't reached iCloud yet. Removing deletes it.")
        XCTAssertEqual(RemovalCheck.iCloud(unsent: 3).warning,
                       "3 changes made on this device haven't reached iCloud yet. Removing deletes them.")
        XCTAssertTrue(RemovalCheck.iCloud(unsent: nil).needsConfirmation, "unknown counts as unsent")
    }
}

import XCTest
@testable import Halo

/// Move to Server's state (server spec §5.4). Test builds have no iCloud container, so the
/// settings change never reaches iCloud: the upload finishes and the move waits.
@MainActor
final class MoveToServerTests: XCTestCase {
    func testCanSelectAnotherDestinationWhileFirstAccountIsLocked() {
        func account(_ id: String, unlocked: Bool) -> ServerStore {
            var info = LostKeysModelTests.accountInfo(unlocked: unlocked)
            info.accountId = id
            return ServerStore(account: FakeServerAccount(info: info), keyStore: EphemeralKeyStore(),
                               passphrases: PassphraseSchedule(defaults: UserDefaults(suiteName: UUID().uuidString)!))
        }
        let locked = account("locked", unlocked: false)
        let ready = account("ready", unlocked: true)
        let candidates = [locked, ready]
        XCTAssertIdentical(MoveToServerSheet.destination(in: candidates, selected: nil), locked)
        XCTAssertIdentical(MoveToServerSheet.destination(in: candidates, selected: ready.id), ready)
        XCTAssertIdentical(MoveToServerSheet.destination(in: [ready], selected: locked.id), ready)
    }

    func testMoveStatesShowUntilMoved() {
        XCTAssertTrue(MoveState.uploading.showsInSection)
        XCTAssertTrue(MoveState.waitingForICloud(uploaded: 3).showsInSection)
        XCTAssertTrue(MoveState.failed("x").showsInSection)
        XCTAssertFalse(MoveState.moved(host: "h").showsInSection)
    }

    func testDeletingTheICloudCopyNeedsICloud() async throws {
        let store = try await TestVault.unlockedStore()
        let vault = try XCTUnwrap(store.vaults.first)
        do {
            try await store.deleteICloudCopy(of: vault)
            XCTFail("no iCloud in test builds")
        } catch {
            XCTAssertEqual(presentableMessage(error), "Something went wrong: iCloud sync isn't available in this build.")
        }
    }

    /// A switch Rust repaired by itself (at resume or sign-in) replaces the iCloud store.
    func testAnEntryRustSwitchedBecomesAServerVaultInPlace() async throws {
        let keys = EphemeralKeyStore()
        let store = try await TestVault.unlockedStore(keyStore: keys, kind: .icloud)
        let vault = try XCTUnwrap(store.vaults.first)
        XCTAssertNotNil(keys.items[VaultKeyAccount.of(vault.id)])
        var entry = vault.entry
        entry.kind = .server(url: "https://halo.example.com", accountId: "u1")
        await store.reconcile(with: [entry])
        let replaced = try XCTUnwrap(store.vault(vault.id))
        XCTAssertFalse(replaced === vault)
        XCTAssertTrue(replaced.isServer)
        XCTAssertNil(replaced.sync)
        XCTAssertEqual(replaced.phase, .unlocked)
        XCTAssertNotNil(replaced.library, "same folder, still open")
        XCTAssertNil(keys.items[VaultKeyAccount.of(vault.id)])
        await store.reconcile(with: [entry])
        XCTAssertTrue(store.vault(vault.id) === replaced, "only once")
    }

    func testFutureRecordDuringSendRequiresUpdate() async throws {
        try XCTSkipUnless(TestHaloServer.isRunning, "test-halo-server isn't running")
        let store = try await TestVault.unlockedStore(kind: .icloud)
        let vault = try XCTUnwrap(store.vaults.first)
        let server = try await TestHaloServer.signIn(store)
        let engine = try XCTUnwrap(vault.core).sync()
        try engine.enable(account: "_account")
        _ = try engine.initialFetchDone()
        let header = try XCTUnwrap(engine.pendingChanges(limit: 1).first)
        let out = try XCTUnwrap(engine.outgoing(id: header.id))
        _ = try engine.pushSucceeded(id: header.id, version: Data([1]), generation: out.generation)

        store.iCloudHasSent = { target in
            target.lock()
            do {
                let change = try XCTUnwrap(engine.pendingChanges(limit: 1).first)
                let record = try XCTUnwrap(engine.outgoing(id: change.id))
                let newer = RemoteRecord(id: change.id, recordType: record.recordType, schema: .max,
                                         version: Data([2]), envelope: record.envelope)
                _ = try engine.applyRemote(records: [newer])
                XCTAssertNil(try engine.outgoing(id: change.id))
            } catch { XCTFail(String(describing: error)) }
            return false
        }
        await store.moveToServer(vault, server: server)
        guard case .failed(let message)? = store.moves[vault.id] else {
            return XCTFail(String(describing: store.moves[vault.id]))
        }
        XCTAssertTrue(message.contains("Update Halo"), message)
        XCTAssertTrue(store.vault(vault.id)?.isICloud == true)
        XCTAssertEqual(server.account.pendingMoves(), [vault.id])
    }

    func testTheUploadFinishesAndTheSwitchWaitsForICloud() async throws {
        try XCTSkipUnless(TestHaloServer.isRunning, "test-halo-server isn't running")
        let store = try await TestVault.unlockedStore(kind: .icloud)
        let vault = try XCTUnwrap(store.vaults.first)
        XCTAssertTrue(vault.isICloud)
        let server = try await TestHaloServer.signIn(store)
        XCTAssertIdentical(store.serverAccount(forMovedTo: "HTTP://127.0.0.1:8787/"), server)

        await store.moveToServer(vault, server: server)
        guard case .waitingForICloud(let uploaded)? = store.moves[vault.id] else {
            return XCTFail("\(String(describing: store.moves[vault.id]))")
        }
        XCTAssertGreaterThan(uploaded, 0)
        XCTAssertEqual(server.account.pendingMoves(), [vault.id])
        XCTAssertTrue(store.vault(vault.id)?.isICloud == true, "still iCloud until iCloud has the change")
        XCTAssertEqual(store.vault(vault.id)?.phase, .unlocked)

        // The next launch picks the move up again.
        store.resumePendingMoves()
        await store.finishMove(vault.id)
        XCTAssertTrue(store.vault(vault.id)?.isICloud == true)
        if case .waitingForICloud? = store.moves[vault.id] {} else {
            XCTFail("\(String(describing: store.moves[vault.id]))")
        }

        // As if the driver had sent: Rust itself refuses, as iCloud has no version of the
        // settings record yet ("Waiting for iCloud", retryable), and the move keeps waiting.
        store.iCloudHasSent = { _ in true }
        await store.finishMove(vault.id)
        XCTAssertTrue(store.vault(vault.id)?.isICloud == true)
        if case .waitingForICloud? = store.moves[vault.id] {} else {
            XCTFail("\(String(describing: store.moves[vault.id]))")
        }

        // Two finishes at once (a send and a launch retry): one real switch.
        let calls = Counter()
        store.finishMoveCall = { account, id in
            calls.add()
            return try account.finishMoveToServer(entryId: id)
        }
        // A successful background send can overtake an incomplete send result.
        let engine = try XCTUnwrap(vault.core).sync()
        try engine.enable(account: "_account")
        _ = try engine.initialFetchDone()
        store.iCloudHasSent = { target in
            do {
                for _ in 0..<2 {
                    for change in try engine.pendingChanges(limit: 100) {
                        let out = try XCTUnwrap(engine.outgoing(id: change.id))
                        _ = try engine.pushSucceeded(id: change.id, version: Data([1]), generation: out.generation)
                    }
                }
                target.sync?.refresh()
                XCTAssertTrue(target.sync?.allSent == true)
            } catch { XCTFail(String(describing: error)) }
            return false
        }
        await store.beginAccountChange()
        async let first: Void = store.finishMove(vault.id)
        async let second: Void = store.finishMove(vault.id)
        let deadline = Date().addingTimeInterval(10)
        while store.queuedAccountChanges == 0 && Date() < deadline { await Task.yield() }
        XCTAssertEqual(store.queuedAccountChanges, 1)
        XCTAssertEqual(calls.value, 0)
        store.endAccountChange()
        _ = await (first, second)
        XCTAssertEqual(calls.value, 1)
        XCTAssertEqual(store.moves[vault.id], .moved(host: server.host))
        XCTAssertTrue(store.vault(vault.id)?.isServer == true)
        await store.finishMove(vault.id)
        XCTAssertEqual(calls.value, 1, "nothing left to finish")
    }
}

private final class Counter: @unchecked Sendable {
    private let lock = NSLock()
    private var count = 0
    var value: Int { lock.withLock { count } }
    func add() { lock.withLock { count += 1 } }
}

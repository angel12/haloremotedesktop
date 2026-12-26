import CloudKit
import XCTest
@testable import Halo

@MainActor
final class SyncTests: XCTestCase {
    func testFetchFailureRetainsBatchAndEveryLaterCheckpointUntilRecovery() throws {
        enum Failure: Error { case storage }
        let remote = CloudRecords.remote(from: CloudRecords.record(for: outgoing()))
        for failDelete in [false, true] {
            var queue = FetchPersistenceQueue(batches: [([remote], ["deleted"])], state: Data([1]))
            var applied = 0
            var deleted = 0
            var checkpoints: [Data] = []
            for checkpoint in [Data([2]), Data([3])] {
                queue.state = checkpoint
                XCTAssertThrowsError(try queue.retry(
                    apply: { _ in if !failDelete { throw Failure.storage }; applied += 1 },
                    delete: { _ in throw Failure.storage },
                    checkpoint: { checkpoints.append($0) }
                ))
                XCTAssertEqual(queue.batches.count, 1)
                XCTAssertTrue(checkpoints.isEmpty)
            }
            try queue.retry(
                apply: { _ in applied += 1 }, delete: { _ in deleted += 1 },
                checkpoint: { checkpoints.append($0) }
            )
            XCTAssertTrue(queue.batches.isEmpty)
            XCTAssertNil(queue.state)
            XCTAssertEqual(deleted, 1)
            XCTAssertEqual(checkpoints, [Data([3])])
            XCTAssertEqual(applied, failDelete ? 3 : 1)
        }
    }

    func testDeleteFailurePolicyPreservesTransientRetryAndUnknownItemSuccess() {
        XCTAssertEqual(CloudSyncDriver.deletePlan(for: .permissionFailure), .permanent)
        XCTAssertEqual(CloudSyncDriver.deletePlan(for: .serverRejectedRequest), .permanent)
        XCTAssertEqual(CloudSyncDriver.deletePlan(for: .networkFailure), .retry)
        XCTAssertEqual(CloudSyncDriver.deletePlan(for: .operationCancelled), .retry)
        XCTAssertEqual(CloudSyncDriver.deletePlan(for: .unknownItem), .acknowledge)
    }

    func testInvalidatedRestoreCallbacksCannotReadReplacementVault() {
        let gate = RestoreCallbackGate()
        var reads = 0
        XCTAssertEqual(gate.withValid { reads += 1; return reads }, 1)
        gate.invalidate()
        XCTAssertNil(gate.withValid { reads += 1; return reads })
        XCTAssertEqual(reads, 1)
    }

    private func outgoing(version: Data? = nil) -> OutgoingRecord {
        OutgoingRecord(
            id: "0b7f0c3e-34b1-4a39-9a3e-1b1f6f0b2c11", recordType: "node", schema: 2,
            version: version, envelope: Data([1, 2, 3]), deleted: false, generation: 7)
    }

    func testANewRecordCarriesTheEnvelopeTypeAndSchema() {
        let record = CloudRecords.record(for: outgoing())
        XCTAssertEqual(record.recordType, "Envelope")
        XCTAssertEqual(record.recordID.zoneID, CloudRecords.zoneID)
        XCTAssertEqual(record.recordID.recordName, "0b7f0c3e-34b1-4a39-9a3e-1b1f6f0b2c11")
        XCTAssertEqual(record["payload"] as? Data, Data([1, 2, 3]))
        XCTAssertEqual(record["rtype"] as? String, "node")
        XCTAssertEqual(record["schema"] as? Int64, 2)
    }

    func testRecordsRoundTripThroughTheirArchivedSystemFields() {
        let first = CloudRecords.record(for: outgoing())
        let remote = CloudRecords.remote(from: first)
        XCTAssertEqual(remote.id, "0b7f0c3e-34b1-4a39-9a3e-1b1f6f0b2c11")
        XCTAssertEqual(remote.recordType, "node")
        XCTAssertEqual(remote.schema, 2)
        XCTAssertEqual(remote.envelope, Data([1, 2, 3]))
        XCTAssertFalse(remote.version.isEmpty)
        // Saving again starts from the archived system fields: same record, same zone.
        let again = CloudRecords.record(for: outgoing(version: remote.version))
        XCTAssertEqual(again.recordID, first.recordID)
        XCTAssertEqual(again.recordType, "Envelope")
        XCTAssertEqual(again["payload"] as? Data, Data([1, 2, 3]))
    }

    func testAGarbledVersionStartsANewRecord() {
        let record = CloudRecords.record(for: outgoing(version: Data([9, 9])))
        XCTAssertEqual(record.recordID.recordName, "0b7f0c3e-34b1-4a39-9a3e-1b1f6f0b2c11")
    }

    private func status(_ phase: SyncPhase, pending: UInt32 = 0, flagged: [String] = []) -> SyncStatus {
        SyncStatus(phase: phase, account: "a", pending: pending, flagged: flagged, notice: nil)
    }

    func testSummaries() {
        XCTAssertEqual(
            SyncSummary(status: nil, available: false, working: false, lastError: nil).title,
            "iCloud sync isn't available in this build")
        XCTAssertEqual(SyncSummary(status: status(.off), available: true, working: false, lastError: nil).title, "Off")
        let upToDate = SyncSummary(status: status(.active), available: true, working: false, lastError: nil)
        XCTAssertEqual(upToDate.title, "Up to date")
        XCTAssertEqual(upToDate.tone, .normal)
        XCTAssertEqual(
            SyncSummary(status: status(.active, pending: 3), available: true, working: false, lastError: nil).tone,
            .working)
        XCTAssertEqual(
            SyncSummary(status: status(.active, flagged: ["x", "y"]), available: true, working: false, lastError: nil).title,
            "2 items couldn't sync")
        XCTAssertEqual(
            SyncSummary(status: status(.active), available: true, working: false, lastError: "Network down").tone,
            .problem)
        let different = SyncSummary(
            status: status(.paused(reason: .differentVault)), available: true, working: false, lastError: nil)
        XCTAssertEqual(different.title, "Paused: iCloud holds a different vault")
        XCTAssertEqual(different.tone, .attention)
        func title(_ phase: SyncPhase) -> String {
            SyncSummary(status: status(phase), available: true, working: false, lastError: nil).title
        }
        XCTAssertEqual(title(.awaitingFirstFetch), "Waiting for iCloud")
        XCTAssertEqual(title(.uploadingHeader), "Uploading your vault")
        XCTAssertEqual(title(.paused(reason: .noAccount)), "Paused: sign in to iCloud to sync")
        XCTAssertEqual(title(.paused(reason: .accountChanged)), "Paused: a different iCloud account is signed in")
        XCTAssertEqual(title(.paused(reason: .zoneDeleted)), "Paused: Halo's iCloud data was deleted")
        XCTAssertEqual(title(.paused(reason: .headerUnverified)), "Paused: the vault in iCloud couldn't be verified")
    }

    func testAnArchivedRecordOfAnotherIDIsNotReused() {
        let other = OutgoingRecord(
            id: "11111111-1111-4111-8111-111111111111", recordType: "node", schema: 2,
            version: nil, envelope: Data([4]), deleted: false, generation: 1)
        let foreign = CloudRecords.remote(from: CloudRecords.record(for: other)).version
        let record = CloudRecords.record(for: outgoing(version: foreign))
        XCTAssertEqual(record.recordID.recordName, "0b7f0c3e-34b1-4a39-9a3e-1b1f6f0b2c11")
        XCTAssertEqual(record["payload"] as? Data, Data([1, 2, 3]))
    }

    func testWithoutAContainerSyncIsUnavailableAndNeverTurnsOn() async throws {
        let store = try await TestVault.unlockedStore(kind: .icloud)
        let sync = try XCTUnwrap(store.sync)
        XCTAssertFalse(sync.available)
        XCTAssertEqual(sync.status?.phase, .off)
        await sync.turnOn()
        XCTAssertEqual(sync.status?.phase, .off)
        XCTAssertFalse(sync.isOn)
        let joined = await sync.join()
        XCTAssertEqual(joined, .failed("iCloud sync isn't available in this build."))
    }

    // MARK: Failed saves

    func testAFailedSaveIsPlannedByCodeAndPhase() {
        func plan(_ code: CKError.Code, server: Bool = false, _ phase: SyncPhase?) -> SaveFailurePlan {
            CloudSyncDriver.plan(for: code, hasServerRecord: server, phase: phase)
        }
        // A zone deleted while syncing is never recreated silently.
        XCTAssertEqual(plan(.zoneNotFound, .active), .zoneGone)
        // Paused or unknown: keep the existing pause reason.
        XCTAssertEqual(plan(.zoneNotFound, .paused(reason: .differentVault)), .permanent)
        XCTAssertEqual(plan(.zoneNotFound, .paused(reason: .accountChanged)), .permanent)
        XCTAssertEqual(plan(.zoneNotFound, nil), .permanent)
        // The first upload creates it.
        XCTAssertEqual(plan(.zoneNotFound, .awaitingFirstFetch), .recreateZoneAndRequeue)
        XCTAssertEqual(plan(.zoneNotFound, .uploadingHeader), .recreateZoneAndRequeue)
        // A conflict without the server's record would loop.
        XCTAssertEqual(plan(.serverRecordChanged, server: false, .active), .permanent)
        XCTAssertEqual(plan(.serverRecordChanged, server: true, .active), .resolveConflictAndRequeue)
        XCTAssertEqual(plan(.unknownItem, .active), .recordGoneAndRequeue)
        XCTAssertEqual(plan(.networkFailure, .active), .requeue)
        // Account flaps and cancellations aren't permanent.
        XCTAssertEqual(plan(.notAuthenticated, .active), .requeue)
        XCTAssertEqual(plan(.accountTemporarilyUnavailable, .active), .requeue)
        XCTAssertEqual(plan(.operationCancelled, .active), .requeue)
        XCTAssertEqual(plan(.quotaExceeded, .active), .permanent)
    }

    func testTransientCodesIncludeAccountFlaps() {
        for code: CKError.Code in [
            .networkFailure, .networkUnavailable, .serviceUnavailable, .requestRateLimited, .zoneBusy,
            .notAuthenticated, .operationCancelled, .accountTemporarilyUnavailable,
        ] {
            XCTAssertTrue(CloudSyncDriver.isTransient(code), "\(code.rawValue)")
        }
        XCTAssertFalse(CloudSyncDriver.isTransient(.permissionFailure))
        XCTAssertFalse(CloudSyncDriver.isTransient(.zoneNotFound))
    }

    // MARK: Header echoes

    /// Archived system fields for `id` carrying a server change tag, as a fetched record would.
    private func archivedFields(id: String, tag: String) throws -> Data {
        let fresh = CKRecord(recordType: CloudRecords.recordType, recordID: CloudRecords.recordID(id))
        let coder = try TagInjectingUnarchiver(forReadingFrom: CloudRecords.archive(fresh))
        coder.requiresSecureCoding = true
        coder.tag = tag
        let tagged = try XCTUnwrap(CKRecord(coder: coder))
        coder.finishDecoding()
        XCTAssertEqual(tagged.recordChangeTag, tag)
        return CloudRecords.archive(tagged)
    }

    func testOnlyTheSameServerVersionIsAnEcho() throws {
        let saved = try archivedFields(id: CloudRecords.headerID, tag: "t1")
        let echo = try XCTUnwrap(CloudRecords.unarchive(saved))
        XCTAssertTrue(CloudRecords.isEcho(fetched: echo, pendingVersion: saved))

        let newer = try XCTUnwrap(CloudRecords.unarchive(archivedFields(id: CloudRecords.headerID, tag: "t2")))
        XCTAssertFalse(CloudRecords.isEcho(fetched: newer, pendingVersion: saved))

        let otherRecord = try XCTUnwrap(
            CloudRecords.unarchive(archivedFields(id: "0b7f0c3e-34b1-4a39-9a3e-1b1f6f0b2c11", tag: "t1")))
        XCTAssertFalse(CloudRecords.isEcho(fetched: otherRecord, pendingVersion: saved))

        // Never saved (no change tag), or garbled: not an echo, so it's applied.
        let untagged = CloudRecords.archive(
            CKRecord(recordType: CloudRecords.recordType, recordID: CloudRecords.recordID(CloudRecords.headerID)))
        XCTAssertFalse(CloudRecords.isEcho(fetched: echo, pendingVersion: untagged))
        XCTAssertFalse(CloudRecords.isEcho(fetched: echo, pendingVersion: Data([9, 9])))
    }

    // MARK: Controller

    func testHandledFetchAndSendErrorsAreNotShown() {
        XCTAssertTrue(SyncController.handledByEngine(CKError(.partialFailure)))
        XCTAssertTrue(SyncController.handledByEngine(CKError(.operationCancelled)))
        XCTAssertFalse(SyncController.handledByEngine(CKError(.networkFailure)))
        XCTAssertFalse(SyncController.handledByEngine(NoICloudAccount()))
    }

    func testAnUnreachableICloudIsNotANoAccountError() {
        XCTAssertEqual(
            WaitingForICloud().localizedDescription, "iCloud isn't reachable right now. Try again in a moment.")
        XCTAssertNotEqual(WaitingForICloud().localizedDescription, NoICloudAccount().localizedDescription)
    }

    func testAbandoningAJoinLeavesAnArrivedVaultsSyncAlone() async throws {
        let store = try await TestVault.unlockedStore(kind: .icloud)
        let sync = try XCTUnwrap(store.sync)
        XCTAssertTrue(sync.hasVault)
        let engine = try XCTUnwrap(store.vaults.first(where: \.isICloud)?.core).sync()
        try engine.enable(account: "_account")
        sync.refresh()
        XCTAssertEqual(sync.status?.phase, .awaitingFirstFetch)
        await sync.abandonJoin()
        XCTAssertEqual(try engine.status().phase, .awaitingFirstFetch)
    }

    func testAbandoningAJoinWithNoVaultTurnsSyncOff() async throws {
        let core = try HaloCore.open(dataDir: TestVault.freshDir())
        let sync = SyncController(core: core, containerID: nil,
                                  key: VaultKeyItem(store: EphemeralKeyStore(), vaultId: "test"))
        XCTAssertFalse(sync.hasVault)
        // As `join()` leaves it while waiting for iCloud's header.
        try core.sync().enable(account: "_account")
        sync.refresh()
        XCTAssertEqual(sync.status?.phase, .awaitingFirstFetch)
        await sync.abandonJoin()
        XCTAssertEqual(sync.status?.phase, .off)
        XCTAssertFalse(sync.isOn)
    }
}

/// Supplies a server change tag (`ETag`) while decoding a record's system fields.
private final class TagInjectingUnarchiver: NSKeyedUnarchiver {
    var tag = ""

    override func __decodeObject(ofClasses classes: Set<AnyHashable>?, forKey key: String) -> Any? {
        key == "ETag" ? tag as NSString : super.__decodeObject(ofClasses: classes, forKey: key)
    }

    override func decodeObject(forKey key: String) -> Any? {
        key == "ETag" ? tag as NSString : super.decodeObject(forKey: key)
    }
}

import CloudKit
import XCTest
@testable import Halo

@MainActor
final class SyncTests: XCTestCase {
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
        let store = try await TestVault.unlockedStore()
        let sync = try XCTUnwrap(store.sync)
        XCTAssertFalse(sync.available)
        XCTAssertEqual(sync.status?.phase, .off)
        await sync.turnOn()
        XCTAssertEqual(sync.status?.phase, .off)
        XCTAssertFalse(sync.isOn)
        let joined = await sync.join()
        XCTAssertEqual(joined, .failed("iCloud sync isn't available in this build."))
    }
}

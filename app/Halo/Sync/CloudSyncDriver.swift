import CloudKit
import Foundation
import os

let syncLog = Logger(subsystem: "com.spencermcguire.halord", category: "sync")

/// What the driver reports to `SyncController`.
enum DriverEvent: Sendable {
    case accountChanged
    case zoneDeleted
    case fetched
    case sent(hadFailures: Bool)
    case failed(String)
}

/// The generation of each record handed to CloudKit, until its save is
/// acknowledged. Written from the batch's record provider, which may run off
/// the driver actor.
final class SentGenerations: @unchecked Sendable {
    private let lock = NSLock()
    private var byID: [String: UInt64] = [:]

    func set(_ id: String, _ generation: UInt64) {
        lock.withLock { byID[id] = generation }
    }

    func take(_ id: String) -> UInt64? {
        lock.withLock { byID.removeValue(forKey: id) }
    }
}

/// Drives Rust's passive sync engine with `CKSyncEngine` (spec §6). It only
/// maps records and calls Rust synchronously; all decisions live in Rust.
/// It never awaits the engine inside a delegate callback.
actor CloudSyncDriver: CKSyncEngineDelegate {
    private let container: CKContainer
    private let sync: SyncEngine
    private let events: @Sendable (DriverEvent) -> Void
    private let generations = SentGenerations()
    private var engine: CKSyncEngine?
    /// Saves that failed for good: not re-registered after a send, only after a new local edit.
    private var failedPermanently: Set<String> = []
    private var sendHadFailures = false

    init(container: CKContainer, sync: SyncEngine, events: @escaping @Sendable (DriverEvent) -> Void) {
        self.container = container
        self.sync = sync
        self.events = events
    }

    /// Creates the engine from the state Rust saved, and registers Rust's outbox.
    func start() {
        guard engine == nil else { return }
        var saved: CKSyncEngine.State.Serialization?
        if let bytes = (try? sync.loadEngineState()) ?? nil {
            saved = try? JSONDecoder().decode(CKSyncEngine.State.Serialization.self, from: bytes)
        }
        let config = CKSyncEngine.Configuration(
            database: container.privateCloudDatabase,
            stateSerialization: saved,
            delegate: self
        )
        let engine = CKSyncEngine(config)
        self.engine = engine
        if saved == nil {
            engine.state.add(pendingDatabaseChanges: [.saveZone(CKRecordZone(zoneID: CloudRecords.zoneID))])
        }
        registerPending()
    }

    func stop() async {
        await engine?.cancelOperations()
        engine = nil
    }

    var isRunning: Bool { engine != nil }

    /// Tells the engine about every change Rust has queued. Adding a change
    /// the engine already has is harmless.
    /// `includingFailed` is true for new local edits and at start (another chance
    /// for records that failed for good), false after a send (no retry loop).
    func registerPending(includingFailed: Bool = true) {
        if includingFailed { failedPermanently.removeAll() }
        guard let engine, let changes = try? sync.pendingChanges(limit: 5000) else { return }
        let wanted = changes.filter { includingFailed || !failedPermanently.contains($0.id) }
        guard !wanted.isEmpty else { return }
        engine.state.add(pendingRecordZoneChanges: wanted.map { change in
            let id = CloudRecords.recordID(change.id)
            return change.delete ? .deleteRecord(id) : .saveRecord(id)
        })
    }

    func fetch() async throws {
        try await engine?.fetchChanges()
    }

    func send() async throws {
        try await engine?.sendChanges()
    }

    // MARK: CKSyncEngineDelegate

    func handleEvent(_ event: CKSyncEngine.Event, syncEngine: CKSyncEngine) async {
        switch event {
        case .stateUpdate(let update):
            do {
                try sync.saveEngineState(bytes: JSONEncoder().encode(update.stateSerialization))
            } catch {
                syncLog.error("saving engine state failed: \(String(describing: error), privacy: .public)")
            }
        case .accountChange(let change):
            // Rust pauses or resumes right away; the controller re-checks afterwards.
            switch change.changeType {
            case .signIn(let currentUser):
                _ = try? sync.accountChanged(account: currentUser.recordName)
            case .switchAccounts(_, let currentUser):
                _ = try? sync.accountChanged(account: currentUser.recordName)
            case .signOut:
                _ = try? sync.accountChanged(account: nil)
            @unknown default:
                break
            }
            events(.accountChanged)
        case .fetchedDatabaseChanges(let changes):
            if changes.deletions.contains(where: { $0.zoneID == CloudRecords.zoneID }) {
                try? sync.zoneDeleted()
                events(.zoneDeleted)
            }
        case .fetchedRecordZoneChanges(let changes):
            applyFetched(changes)
        case .sentRecordZoneChanges(let sent):
            handleSent(sent, engine: syncEngine)
        case .sentDatabaseChanges(let sent):
            for failed in sent.failedZoneSaves where !Self.isTransient(failed.error.code) {
                sendHadFailures = true
                events(.failed(failed.error.localizedDescription))
            }
        case .didFetchChanges:
            events(.fetched)
        case .didSendChanges:
            registerPending(includingFailed: false)
            events(.sent(hadFailures: sendHadFailures))
            sendHadFailures = false
        default:
            break
        }
    }

    func nextRecordZoneChangeBatch(
        _ context: CKSyncEngine.SendChangesContext, syncEngine: CKSyncEngine
    ) async -> CKSyncEngine.RecordZoneChangeBatch? {
        let changes = syncEngine.state.pendingRecordZoneChanges.filter { context.options.scope.contains($0) }
        let sync = self.sync
        let generations = self.generations
        return await CKSyncEngine.RecordZoneChangeBatch(pendingChanges: changes) { recordID in
            // May run off the actor: Rust is synchronous and internally locked.
            guard let out = (try? sync.outgoing(id: recordID.recordName)) ?? nil else {
                syncEngine.state.remove(pendingRecordZoneChanges: [.saveRecord(recordID)])
                return nil
            }
            if out.deleted {
                syncEngine.state.remove(pendingRecordZoneChanges: [.saveRecord(recordID)])
                syncEngine.state.add(pendingRecordZoneChanges: [.deleteRecord(recordID)])
                return nil
            }
            generations.set(out.id, out.generation)
            return CloudRecords.record(for: out)
        }
    }

    // MARK: Private

    private static func isTransient(_ code: CKError.Code) -> Bool {
        switch code {
        case .networkFailure, .networkUnavailable, .serviceUnavailable, .requestRateLimited, .zoneBusy: true
        default: false
        }
    }

    private func applyFetched(_ changes: CKSyncEngine.Event.FetchedRecordZoneChanges) {
        let records = changes.modifications
            .map(\.record)
            .filter { $0.recordType == CloudRecords.recordType }
            .map(CloudRecords.remote(from:))
        // Only Halo's own records: UUID names, or the header's (a UUID too).
        let deleted = changes.deletions
            .filter { $0.recordType == CloudRecords.recordType }
            .map(\.recordID.recordName)
            .filter { UUID(uuidString: $0) != nil }
        if !records.isEmpty {
            do { _ = try sync.applyRemote(records: records) } catch {
                events(.failed(presentableMessage(error)))
            }
        }
        if !deleted.isEmpty {
            do { _ = try sync.remoteDeleted(ids: deleted) } catch {
                events(.failed(presentableMessage(error)))
            }
        }
    }

    private func handleSent(_ sent: CKSyncEngine.Event.SentRecordZoneChanges, engine: CKSyncEngine) {
        var again: [CKSyncEngine.PendingRecordZoneChange] = []
        for saved in sent.savedRecords {
            let id = saved.recordID.recordName
            // A missing generation can't match Rust's (max is never handed out), so the record stays dirty: safe.
            let generation = generations.take(id) ?? UInt64.max
            let dirty = (try? sync.pushSucceeded(id: id, version: CloudRecords.archive(saved), generation: generation)) ?? true
            if dirty { again.append(.saveRecord(saved.recordID)) }
        }
        for recordID in sent.deletedRecordIDs where (try? sync.deleteSucceeded(id: recordID.recordName)) == true {
            again.append(.saveRecord(recordID))
        }
        for failed in sent.failedRecordSaves {
            let recordID = failed.record.recordID
            let id = recordID.recordName
            _ = generations.take(id)
            switch failed.error.code {
            case .serverRecordChanged:
                if let server = failed.error.serverRecord {
                    try? sync.resolveConflict(id: id, server: CloudRecords.remote(from: server))
                }
                again.append(.saveRecord(recordID))
            case .zoneNotFound:
                engine.state.add(pendingDatabaseChanges: [.saveZone(CKRecordZone(zoneID: CloudRecords.zoneID))])
                again.append(.saveRecord(recordID))
            case .unknownItem:
                try? sync.recordGone(id: id)
                again.append(.saveRecord(recordID))
            case .networkFailure, .networkUnavailable, .serviceUnavailable, .requestRateLimited, .zoneBusy:
                again.append(.saveRecord(recordID))
            default:
                syncLog.error("saving a record failed: \(failed.error.code.rawValue, privacy: .public)")
                failedPermanently.insert(id)
                sendHadFailures = true
                events(.failed(failed.error.localizedDescription))
            }
        }
        for (recordID, error) in sent.failedRecordDeletes {
            if error.code == .unknownItem {
                _ = try? sync.deleteSucceeded(id: recordID.recordName)
            } else if !Self.isTransient(error.code) {
                sendHadFailures = true
                events(.failed(error.localizedDescription))
            }
        }
        if !again.isEmpty { engine.state.add(pendingRecordZoneChanges: again) }
        registerPending(includingFailed: false)
    }
}

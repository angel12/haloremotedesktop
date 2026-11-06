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

/// What to do with one failed record save (see `CloudSyncDriver.plan`).
enum SaveFailurePlan: Equatable {
    /// The server has a newer version: let Rust merge it, then send again.
    case resolveConflictAndRequeue
    /// The zone isn't there yet while this vault is first uploading: create it, then send again.
    case recreateZoneAndRequeue
    /// The zone was deleted while Active: pause; never recreate it silently.
    case zoneGone
    /// The server no longer has the record: Rust forgets its version, then send again.
    case recordGoneAndRequeue
    /// Try again later.
    case requeue
    /// Not retried until a new local edit.
    case permanent
}

enum DeleteFailurePlan: Equatable {
    case acknowledge, retry, permanent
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

/// Holds fetched deliveries until both record persistence and checkpoint persistence succeed.
/// The callbacks make storage failure/recovery testable without a CloudKit account.
struct FetchPersistenceQueue {
    var batches: [([RemoteRecord], [String])] = []
    var state: Data?

    mutating func retry(
        apply: ([RemoteRecord]) throws -> Void,
        delete: ([String]) throws -> Void,
        checkpoint: (Data) throws -> Void
    ) throws {
        while let batch = batches.first {
            if !batch.0.isEmpty { try apply(batch.0) }
            if !batch.1.isEmpty { try delete(batch.1) }
            batches.removeFirst()
        }
        if let state {
            try checkpoint(state)
            self.state = nil
        }
    }
}

/// Serializes off-actor record providers with invalidation. Invalidation waits for
/// an already-running provider, so it cannot read the replacement vault.
final class RestoreCallbackGate: @unchecked Sendable {
    private let lock = NSLock()
    private var valid = true

    func invalidate() { lock.withLock { valid = false } }

    func withValid<T>(_ body: () -> T?) -> T? {
        lock.withLock { valid ? body() : nil }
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
    private let callbackGate = RestoreCallbackGate()
    private var stopped = false
    private var engine: CKSyncEngine?
    /// Saves that failed for good: not re-registered after a send, only after a new local edit.
    private var failedPermanently: Set<String> = []
    private var sendHadFailures = false
    // Preserve delivery order across storage failures. Until replay succeeds,
    // the last durable checkpoint remains the restart point and sends are blocked.
    private var fetchPersistence = FetchPersistenceQueue()

    private func persistFetched() throws {
        try fetchPersistence.retry(
            apply: { _ = try sync.applyRemote(records: $0) },
            delete: { _ = try sync.remoteDeleted(ids: $0) },
            checkpoint: { try sync.saveEngineState(bytes: $0) }
        )
    }

    @discardableResult
    private func retryFetched() -> Bool {
        do {
            try persistFetched()
            return true
        } catch {
            events(.failed(presentableMessage(error)))
            return false
        }
    }

    init(container: CKContainer, sync: SyncEngine, events: @escaping @Sendable (DriverEvent) -> Void) {
        self.container = container
        self.sync = sync
        self.events = events
    }

    /// Creates the engine from the state Rust saved, and registers Rust's outbox.
    func start() {
        guard !stopped, engine == nil else { return }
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
        self.stopped = true
        callbackGate.invalidate()
        let stopped = engine
        engine = nil
        await stopped?.cancelOperations()
    }

    var isRunning: Bool { engine != nil }

    /// Tells the engine about every change Rust has queued. Adding a change
    /// the engine already has is harmless.
    /// `includingFailed` is true for new local edits and at start (another chance
    /// for records that failed for good), false after a send (no retry loop).
    func registerPending(includingFailed: Bool = true) {
        if includingFailed { failedPermanently.removeAll() }
        guard let engine, let changes = try? sync.pendingChangesExcluding(limit: 5000, excluded: Array(failedPermanently)) else { return }
        let wanted = changes.filter { includingFailed || !failedPermanently.contains($0.id) }
        guard !wanted.isEmpty else { return }
        engine.state.add(pendingRecordZoneChanges: wanted.map { change in
            let id = CloudRecords.recordID(change.id)
            return change.delete ? .deleteRecord(id) : .saveRecord(id)
        })
    }

    func fetch() async throws {
        try persistFetched()
        try await engine?.fetchChanges()
    }

    func send() async throws {
        try persistFetched()
        try await engine?.sendChanges()
    }

    // MARK: CKSyncEngineDelegate

    func handleEvent(_ event: CKSyncEngine.Event, syncEngine: CKSyncEngine) async {
        // A stopped engine's late events must not touch Rust.
        guard syncEngine === engine else { return }
        switch event {
        case .stateUpdate(let update):
            do {
                fetchPersistence.state = try JSONEncoder().encode(update.stateSerialization)
                retryFetched()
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
        guard syncEngine === engine, retryFetched() else { return nil }
        var changes = syncEngine.state.pendingRecordZoneChanges.filter { context.options.scope.contains($0) }
        // Deletes only leave while Active; `registerPending` adds them again once it is.
        if (try? sync.status().phase) != .active {
            let deletes = changes.filter { if case .deleteRecord = $0 { true } else { false } }
            if !deletes.isEmpty {
                syncEngine.state.remove(pendingRecordZoneChanges: deletes)
                changes.removeAll { if case .deleteRecord = $0 { true } else { false } }
            }
        }
        let sync = self.sync
        let generations = self.generations
        let callbackGate = self.callbackGate
        return await CKSyncEngine.RecordZoneChangeBatch(pendingChanges: changes) { recordID in
            callbackGate.withValid {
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
    }

    // MARK: Decisions

    /// Failures worth retrying for saves, deletes and zone saves. Account flaps
    /// and cancellations are transient: the account check pauses sync if needed.
    static func isTransient(_ code: CKError.Code) -> Bool {
        switch code {
        case .networkFailure, .networkUnavailable, .serviceUnavailable, .requestRateLimited, .zoneBusy,
             .notAuthenticated, .operationCancelled, .accountTemporarilyUnavailable:
            true
        default:
            false
        }
    }

    /// What to do with one failed record save. `phase` is Rust's current phase.
    static func plan(for code: CKError.Code, hasServerRecord: Bool, phase: SyncPhase?) -> SaveFailurePlan {
        switch code {
        case .serverRecordChanged:
            // Without the server's record there's nothing to merge: retrying would loop.
            hasServerRecord ? .resolveConflictAndRequeue : .permanent
        case .zoneNotFound:
            switch phase {
            case .awaitingFirstFetch, .uploadingHeader: .recreateZoneAndRequeue
            case .active: .zoneGone
            // Paused (keep its reason), off or unknown: nothing to recreate or re-pause.
            default: .permanent
            }
        case .unknownItem:
            .recordGoneAndRequeue
        default:
            isTransient(code) ? .requeue : .permanent
        }
    }

    static func deletePlan(for code: CKError.Code) -> DeleteFailurePlan {
        if code == .unknownItem { return .acknowledge }
        return isTransient(code) ? .retry : .permanent
    }

    // MARK: Private

    private func applyFetched(_ changes: CKSyncEngine.Event.FetchedRecordZoneChanges) {
        // A header with a pending local change: our own last save coming back must not undo it.
        let pendingHeader = ((try? sync.outgoing(id: CloudRecords.headerID)) ?? nil)?.version
        let records = changes.modifications
            .map(\.record)
            .filter { $0.recordType == CloudRecords.recordType }
            .filter { record in
                guard record.recordID.recordName == CloudRecords.headerID, let pendingHeader else { return true }
                return !CloudRecords.isEcho(fetched: record, pendingVersion: pendingHeader)
            }
            .map(CloudRecords.remote(from:))
        // Only Halo's own records: UUID names, or the header's (a UUID too).
        let deleted = changes.deletions
            .filter { $0.recordType == CloudRecords.recordType }
            .map(\.recordID.recordName)
            .filter { UUID(uuidString: $0) != nil }
        fetchPersistence.batches.append((records, deleted))
        retryFetched()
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
        var zoneGone = false
        // Read once: pausing for one failure mustn't turn the rest of the batch into permanent failures.
        let phase = try? sync.status().phase
        for failed in sent.failedRecordSaves {
            let recordID = failed.record.recordID
            let id = recordID.recordName
            _ = generations.take(id)
            let server = failed.error.serverRecord
            switch Self.plan(for: failed.error.code, hasServerRecord: server != nil, phase: phase) {
            case .resolveConflictAndRequeue:
                if let server {
                    try? sync.resolveConflict(id: id, server: CloudRecords.remote(from: server))
                }
                again.append(.saveRecord(recordID))
            case .recreateZoneAndRequeue:
                engine.state.add(pendingDatabaseChanges: [.saveZone(CKRecordZone(zoneID: CloudRecords.zoneID))])
                again.append(.saveRecord(recordID))
            case .zoneGone:
                // Deleted while syncing (spec §1): pause and let the user choose; never recreate it.
                if !zoneGone {
                    zoneGone = true
                    try? sync.zoneDeleted()
                    events(.zoneDeleted)
                }
            case .recordGoneAndRequeue:
                try? sync.recordGone(id: id)
                again.append(.saveRecord(recordID))
            case .requeue:
                again.append(.saveRecord(recordID))
            case .permanent:
                syncLog.error("saving a record failed: \(failed.error.code.rawValue, privacy: .public)")
                failedPermanently.insert(id)
                sendHadFailures = true
                events(.failed(failed.error.localizedDescription))
            }
        }
        for (recordID, error) in sent.failedRecordDeletes {
            switch Self.deletePlan(for: error.code) {
            case .acknowledge:
                if (try? sync.deleteSucceeded(id: recordID.recordName)) == true {
                    again.append(.saveRecord(recordID))
                }
            case .retry:
                again.append(.deleteRecord(recordID))
            case .permanent:
                failedPermanently.insert(recordID.recordName)
                sendHadFailures = true
                events(.failed(error.localizedDescription))
            }
        }
        if !again.isEmpty { engine.state.add(pendingRecordZoneChanges: again) }
        registerPending(includingFailed: false)
    }
}

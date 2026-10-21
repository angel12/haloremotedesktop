import CloudKit
import Foundation
import os

let log = Logger(subsystem: "spike.syncharness", category: "sync")

func tid() -> String { "t\(pthread_mach_thread_np(pthread_self()))" }

/// CKSyncEngine driver. An actor so delegate events and our own requeues are
/// serialized; Rust calls are plain synchronous calls from inside it.
actor SyncDriver: CKSyncEngineDelegate {
    static let zoneID = CKRecordZone.ID(zoneName: "Vault", ownerName: CKCurrentUserDefaultName)
    static let recordType = "Envelope"
    // CKContainer.default() is iCloud.<bundle id>, NOT the entitlement's container.
    static let container = CKContainer(identifier: Bundle.main.object(forInfoDictionaryKey: "HaloCloudKitContainer") as! String)

    let store: SyncStore
    let ui: UILog
    private var engine: CKSyncEngine?

    init(store: SyncStore, ui: UILog) {
        self.store = store
        self.ui = ui
    }

    func note(_ s: String) {
        log.info("\(s, privacy: .public)")
        print("[sync] \(s)")
        let ui = self.ui
        Task { @MainActor in ui.add(s) }
    }

    func start() async {
        do {
            let status = try await Self.container.accountStatus()
            note("container \(Self.container.containerIdentifier ?? "?") accountStatus=\(status.rawValue) (1=available)")
        } catch {
            note("accountStatus error: \(error)")
        }
        let saved = store.loadEngineState()
        var serialization: CKSyncEngine.State.Serialization?
        if let saved {
            serialization = try? JSONDecoder().decode(CKSyncEngine.State.Serialization.self, from: saved)
            note("cold start: restored engine state from Rust (\(saved.count) bytes, decoded=\(serialization != nil))")
        } else {
            note("first start: no engine state in Rust")
        }
        let config = CKSyncEngine.Configuration(
            database: Self.container.privateCloudDatabase,
            stateSerialization: serialization,
            delegate: self)
        let engine = CKSyncEngine(config)
        self.engine = engine
        if serialization == nil {
            engine.state.add(pendingDatabaseChanges: [.saveZone(CKRecordZone(zoneID: Self.zoneID))])
        }
        // Rust's outbox is the source of truth; make sure the engine knows about it.
        enqueue(store.pendingChanges(limit: 1000))
        if ProcessInfo.processInfo.environment["HALO_SEND_FIRST"] != nil {
            // Test hook: push stale local edits before fetching, to force serverRecordChanged.
            note("SEND_FIRST: sending before any fetch")
            do { try await engine.sendChanges() } catch { note("send-first failed: \(error)") }
        }
    }

    func enqueue(_ ids: [String]) {
        guard let engine, !ids.isEmpty else { return }
        engine.state.add(pendingRecordZoneChanges: ids.map {
            .saveRecord(CKRecord.ID(recordName: $0, zoneID: Self.zoneID))
        })
        note("enqueued \(ids) on \(tid()); pending=\(engine.state.pendingRecordZoneChanges.count)")
    }

    func syncNow() async {
        guard let engine else { return }
        do {
            try await engine.fetchChanges()
            try await engine.sendChanges()
            note("sync now: done")
        } catch {
            note("sync now failed: \(error)")
        }
    }

    // MARK: CKSyncEngineDelegate

    func handleEvent(_ event: CKSyncEngine.Event, syncEngine: CKSyncEngine) async {
        switch event {
        case .stateUpdate(let e):
            do {
                let data = try JSONEncoder().encode(e.stateSerialization)
                try store.saveEngineState(bytes: data)
                note("stateUpdate: saved \(data.count) bytes to Rust on \(tid())")
            } catch {
                note("stateUpdate save failed: \(error)")
            }

        case .accountChange(let e):
            switch e.changeType {
            case .signIn: note("account: signIn")
            case .signOut:
                note("account: signOut — resetting sync state")
                try? store.resetSyncState()
            case .switchAccounts:
                note("account: switchAccounts — resetting sync state")
                try? store.resetSyncState()
            @unknown default: note("account: unknown")
            }

        case .fetchedDatabaseChanges(let e):
            for d in e.deletions where d.zoneID == Self.zoneID {
                note("zone Vault deleted on server; resetting and recreating")
                try? store.resetSyncState()
                syncEngine.state.add(pendingDatabaseChanges: [.saveZone(CKRecordZone(zoneID: Self.zoneID))])
                enqueue(store.pendingChanges(limit: 1000))
            }

        case .fetchedRecordZoneChanges(let e):
            var remote: [RemoteRecord] = []
            for m in e.modifications where m.record.recordType == Self.recordType {
                remote.append(Self.remote(from: m.record))
            }
            for d in e.deletions {
                remote.append(RemoteRecord(id: d.recordID.recordName, version: Data(), payload: Data(), deleted: true))
            }
            guard !remote.isEmpty else { return }
            do {
                let report = try store.applyRemote(records: remote)
                note("fetched \(remote.count) records on \(tid()); requeued \(report.requeued)")
            } catch {
                note("applyRemote failed: \(error)")
            }

        case .sentDatabaseChanges(let e):
            note("sent db changes: saved zones \(e.savedZones.map(\.zoneID.zoneName)), failed \(e.failedZoneSaves.map { "\($0.error.code)" })")

        case .sentRecordZoneChanges(let e):
            for saved in e.savedRecords {
                let id = saved.recordID.recordName
                let payload = saved["payload"] as? Data ?? Data()
                do {
                    let dirty = try store.pushSucceeded(id: id, version: Self.archive(saved), sentPayload: payload)
                    note("saved \(id) (still dirty: \(dirty))")
                    if dirty { enqueue([id]) }
                } catch {
                    note("pushSucceeded failed: \(error)")
                }
            }
            for failed in e.failedRecordSaves {
                let id = failed.record.recordID.recordName
                switch failed.error.code {
                case .serverRecordChanged:
                    guard let server = failed.error.serverRecord else {
                        note("conflict on \(id) without serverRecord"); continue
                    }
                    do {
                        _ = try store.resolveConflict(id: id, server: Self.remote(from: server))
                        note("CONFLICT on \(id): merged in Rust on \(tid()), re-queued")
                        enqueue([id])
                    } catch {
                        note("resolveConflict failed: \(error)")
                    }
                case .zoneNotFound:
                    note("zoneNotFound saving \(id); creating zone and re-queuing")
                    syncEngine.state.add(pendingDatabaseChanges: [.saveZone(CKRecordZone(zoneID: Self.zoneID))])
                    enqueue([id])
                case .unknownItem:
                    note("unknownItem for \(id): server copy gone; resetting version")
                    try? store.resetSyncState()
                    enqueue([id])
                default:
                    note("save \(id) failed: \(failed.error.code.rawValue) \(failed.error.localizedDescription)")
                }
            }

        case .willFetchChanges, .didFetchChanges, .willSendChanges, .didSendChanges,
             .willFetchRecordZoneChanges, .didFetchRecordZoneChanges:
            note("event: \(Self.name(event)) on \(tid())")

        @unknown default:
            note("event: unknown")
        }
    }

    func nextRecordZoneChangeBatch(
        _ context: CKSyncEngine.SendChangesContext, syncEngine: CKSyncEngine
    ) async -> CKSyncEngine.RecordZoneChangeBatch? {
        let scope = context.options.scope
        let changes = syncEngine.state.pendingRecordZoneChanges.filter { scope.contains($0) }
        let store = self.store
        note("batch requested for \(changes.count) changes on \(tid())")
        return await CKSyncEngine.RecordZoneChangeBatch(pendingChanges: changes) { recordID in
            // Called by the engine, potentially off this actor: Rust is synchronous and thread-safe.
            guard let out = store.outgoing(id: recordID.recordName) else {
                syncEngine.state.remove(pendingRecordZoneChanges: [.saveRecord(recordID)])
                return nil
            }
            return Self.record(for: out)
        }
    }

    // MARK: Mapping

    static func record(for out: OutgoingRecord) -> CKRecord {
        var record: CKRecord?
        if let v = out.version, let coder = try? NSKeyedUnarchiver(forReadingFrom: v) {
            coder.requiresSecureCoding = true
            record = CKRecord(coder: coder)
            coder.finishDecoding()
        }
        let r = record ?? CKRecord(recordType: recordType, recordID: CKRecord.ID(recordName: out.id, zoneID: zoneID))
        r["payload"] = out.payload as NSData
        return r
    }

    static func archive(_ record: CKRecord) -> Data {
        let coder = NSKeyedArchiver(requiringSecureCoding: true)
        record.encodeSystemFields(with: coder)
        coder.finishEncoding()
        return coder.encodedData
    }

    static func remote(from record: CKRecord) -> RemoteRecord {
        RemoteRecord(
            id: record.recordID.recordName,
            version: archive(record),
            payload: record["payload"] as? Data ?? Data(),
            deleted: false)
    }

    static func name(_ e: CKSyncEngine.Event) -> String {
        String(describing: e).split(separator: "(").first.map(String.init) ?? "?"
    }
}

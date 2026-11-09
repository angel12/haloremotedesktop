import CloudKit
import SwiftUI

/// Where a Move to Server stands (server spec §5.4).
enum MoveState: Equatable {
    case uploading
    /// Uploaded; the settings change carrying the move is on its way to iCloud.
    case waitingForICloud(uploaded: UInt32)
    /// Stopping iCloud sync and switching the entry to the server.
    case finishing
    case moved(host: String)
    case failed(String)

    /// The section shows a move until it's done (the sheet says so itself).
    var showsInSection: Bool {
        if case .moved = self { return false }
        return true
    }
}

extension HaloError {
    /// Rust says trying again may work (e.g. "Waiting for iCloud").
    var isRetryable: Bool {
        switch self {
        case .Failed(_, _, let retryable): retryable
        }
    }
}

/// A move in progress, in the vault's section.
struct MoveProgressRow: View {
    let vault: VaultStore
    let state: MoveState

    var body: some View {
        switch state {
        case .uploading: Label("Moving to the server…", systemImage: "arrow.up.circle")
        case .waitingForICloud:
            Label("Moved. Waiting for iCloud to hear about the move…", systemImage: "icloud.and.arrow.up")
                .foregroundStyle(.secondary)
        case .finishing: Label("Switching to the server…", systemImage: "arrow.right.circle")
        case .moved(let host): Label("Now syncs with \(host).", systemImage: "checkmark.circle")
        case .failed(let text):
            Label("Move to Server stopped: \(text)", systemImage: "exclamationmark.triangle").foregroundStyle(.red)
        }
    }
}

/// The CloudKit zone iCloud sync used: deleted by Delete iCloud Copy….
enum CloudZone {
    static func delete(containerID: String) async throws {
        let database = CKContainer(identifier: containerID).privateCloudDatabase
        do {
            _ = try await database.deleteRecordZone(withID: CloudRecords.zoneID)
        } catch let error as CKError where error.code == .zoneNotFound {
            // Already gone.
        }
    }
}

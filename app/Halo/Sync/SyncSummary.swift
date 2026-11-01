import Foundation

/// How sync's state reads to a person: one line, a symbol and a tone.
struct SyncSummary: Equatable {
    enum Tone: Equatable { case normal, working, attention, problem }

    let title: String
    let symbol: String
    let tone: Tone

    init(status: SyncStatus?, available: Bool, working: Bool, lastError: String?) {
        guard available else {
            self.init("iCloud sync isn't available in this build", "icloud.slash", .normal)
            return
        }
        guard let status, status.phase != .off else {
            self.init("Off", "icloud.slash", .normal)
            return
        }
        switch status.phase {
        case .off:
            self.init("Off", "icloud.slash", .normal)
        case .awaitingFirstFetch:
            self.init("Waiting for iCloud", "icloud", .working)
        case .uploadingHeader:
            self.init("Uploading your vault", "icloud.and.arrow.up", .working)
        case .paused(let reason):
            switch reason {
            case .noAccount:
                self.init("Paused: sign in to iCloud to sync", "icloud.slash", .attention)
            case .accountChanged:
                self.init("Paused: a different iCloud account is signed in", "person.crop.circle.badge.questionmark", .attention)
            case .differentVault:
                self.init("Paused: iCloud holds a different vault", "exclamationmark.icloud", .attention)
            case .headerUnverified:
                self.init("Paused: the vault in iCloud couldn't be verified", "exclamationmark.icloud", .problem)
            case .zoneDeleted:
                self.init("Paused: Halo's iCloud data was deleted", "exclamationmark.icloud", .attention)
            }
        case .active:
            if let lastError {
                self.init(lastError, "exclamationmark.icloud", .problem)
            } else if !status.flagged.isEmpty {
                let n = status.flagged.count
                self.init(n == 1 ? "1 item couldn't sync" : "\(n) items couldn't sync", "exclamationmark.icloud", .attention)
            } else if working || status.pending > 0 {
                self.init("Syncing", "arrow.triangle.2.circlepath.icloud", .working)
            } else {
                self.init("Up to date", "checkmark.icloud", .normal)
            }
        }
    }

    private init(_ title: String, _ symbol: String, _ tone: Tone) {
        self.title = title
        self.symbol = symbol
        self.tone = tone
    }
}

import Foundation

/// How a server vault's sync reads to a person (server spec §5.2, §5.3): one line, a
/// symbol and a tone, like iCloud's `SyncSummary`.
struct ServerStatusSummary: Equatable {
    let title: String
    let symbol: String
    let tone: SyncSummary.Tone
    /// Signed out: the section offers Sign In Again.
    let needsSignIn: Bool

    /// Nil before the account was resumed (its vaults are locked and nothing syncs yet).
    init?(_ status: ServerStatus?) {
        guard let status else { return nil }
        switch status {
        case .synced:
            self.init("Synced", "checkmark.circle", .normal)
        case .syncing:
            self.init("Syncing", "arrow.triangle.2.circlepath", .working)
        case .offline(let host):
            self.init("Can't reach \(host)", "wifi.slash", .attention)
        case .directoryUnavailable:
            self.init("Can't reach the directory", "person.2.slash", .attention)
        case .signedOut:
            self.init("Signed out", "person.crop.circle.badge.xmark", .problem, needsSignIn: true)
        case .updateRequired:
            self.init("Update Halo to keep syncing", "arrow.up.circle", .attention)
        case .error(let message):
            self.init(message, "exclamationmark.triangle", .problem)
        }
    }

    private init(_ title: String, _ symbol: String, _ tone: SyncSummary.Tone, needsSignIn: Bool = false) {
        self.title = title
        self.symbol = symbol
        self.tone = tone
        self.needsSignIn = needsSignIn
    }
}

/// A vault's kind as the sidebar shows it: a symbol and a spoken / hover name.
enum VaultKindLabel {
    static func symbol(_ kind: VaultKind) -> String {
        switch kind {
        case .icloud: "icloud"
        case .local: "internaldrive"
        case .server: "server.rack"
        }
    }

    static func name(_ kind: VaultKind) -> String {
        switch kind {
        case .icloud: "iCloud vault"
        case .local: "Local vault"
        case .server(let url, _): "Server vault on \(URL(string: url)?.host() ?? url)"
        }
    }
}

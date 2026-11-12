import Foundation
import Observation

/// Members ▸ History (server recovery spec): the vault's signed member log in plain English,
/// newest first, for every member. `history()` verifies the member log first, so it runs
/// detached.
@MainActor
@Observable
final class HistoryModel {
    private(set) var items: [HistoryItem] = []
    private(set) var loaded = false
    private(set) var loading = false
    var error: String?
    @ObservationIgnored let members: any VaultMembersProtocol

    init(members: any VaultMembersProtocol) { self.members = members }

    /// Loaded, nothing to show and nothing went wrong.
    var isEmpty: Bool { loaded && items.isEmpty && error == nil }

    func reload() async {
        guard !loading else { return }
        let members = members
        loading = true
        defer { loading = false }
        do {
            let fresh = try await Task.detached { try members.history() }.value
            // Newest first by log position (the time is the signer's claim, not an order).
            items = fresh.sorted { $0.seq > $1.seq }
            error = nil
        } catch {
            self.error = presentableMessage(error)
        }
        loaded = true
    }

    /// When the entry says it was signed.
    static func date(of item: HistoryItem) -> Date { Date(timeIntervalSince1970: TimeInterval(item.time)) }
}

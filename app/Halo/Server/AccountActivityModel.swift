import Foundation
import Observation

/// The one `ServerAccount` call of Account Activity. It blocks on the network, so the model
/// runs it in a detached task. A protocol so tests can fake it.
protocol ActivitySource: AnyObject, Sendable {
    func accountActivity(before: UInt64?) throws -> ActivityPage
}

extension ServerAccount: ActivitySource {}

/// Account Activity (server recovery spec §5.4): the account's recent events, newest first,
/// a page at a time. `next` is the `before` of the page after; nil ends the list.
@MainActor @Observable
final class AccountActivityModel {
    private(set) var items: [ActivityItem] = []
    private(set) var next: UInt64?
    private(set) var loaded = false
    private(set) var loading = false
    var error: String?

    @ObservationIgnored private let source: any ActivitySource

    init(source: any ActivitySource) { self.source = source }

    var canLoadMore: Bool { next != nil }
    var isEmpty: Bool { loaded && items.isEmpty && error == nil }

    /// The first page, replacing what was shown.
    func reload() async {
        guard !loading else { return }
        loading = true
        defer { loading = false }
        await fetch(before: nil, replacing: true)
    }

    /// The page after the last one; does nothing once `next` is nil.
    func loadMore() async {
        guard !loading, let before = next else { return }
        loading = true
        defer { loading = false }
        await fetch(before: before, replacing: false)
    }

    private func fetch(before: UInt64?, replacing: Bool) async {
        let source = source
        do {
            let page = try await Task.detached { try source.accountActivity(before: before) }.value
            items = replacing ? page.items : items + page.items
            next = page.next
            error = nil
        } catch {
            self.error = presentableMessage(error)
        }
        loaded = true
    }
}

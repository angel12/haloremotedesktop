import SwiftUI

/// Account Activity from Server Account: what happened on the account, with the device and
/// (for this user's own actions) the IP address.
struct AccountActivityView: View {
    @State private var model: AccountActivityModel

    init(server: ServerStore) {
        _model = State(initialValue: AccountActivityModel(source: server.account))
    }

    var body: some View {
        List {
            ForEach(Array(model.items.enumerated()), id: \.offset) { _, item in
                VStack(alignment: .leading, spacing: 2) {
                    Text(item.text)
                    Text(Self.detail(item)).font(.caption).foregroundStyle(.secondary)
                }
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("activityItem")
            }
            if model.canLoadMore {
                Button(model.loading ? "Loading…" : "Load More") { Task { await model.loadMore() } }
                    .disabled(model.loading)
                    .accessibilityIdentifier("activityLoadMore")
            }
            if model.isEmpty {
                Text("No recent activity").foregroundStyle(.secondary).accessibilityIdentifier("activityEmpty")
            }
            if let error = model.error {
                Text(error).foregroundStyle(.red).accessibilityIdentifier("activityError")
            }
        }
        .navigationTitle("Account Activity")
        .overlay { if !model.loaded && model.error == nil { ProgressView() } }
        .task { await model.reload() }
    }

    /// Device, IP and how long ago, joined with middle dots.
    static func detail(_ item: ActivityItem, now: Date = .now) -> String {
        let when = Date(timeIntervalSince1970: TimeInterval(item.time))
        let relative = when.formatted(.relative(presentation: .named, unitsStyle: .wide))
        return [item.deviceName, item.ip, relative].compactMap { $0 }.joined(separator: " \u{00B7} ")
    }
}

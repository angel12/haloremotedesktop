import SwiftUI

/// Members ▸ History: who changed the vault's membership and when, newest first, as the
/// signed member log says (the dates are the signers' own).
struct HistoryView: View {
    @State private var model: HistoryModel

    init(members: any VaultMembersProtocol) {
        _model = State(initialValue: HistoryModel(members: members))
    }

    var body: some View {
        List {
            ForEach(model.items, id: \.seq) { item in
                VStack(alignment: .leading, spacing: 2) {
                    Text(item.text)
                    Text(HistoryModel.date(of: item).formatted(date: .abbreviated, time: .shortened))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("historyItem")
            }
            if model.isEmpty {
                Text("No history yet").foregroundStyle(.secondary).accessibilityIdentifier("historyEmpty")
            }
            if let error = model.error {
                Text(error).foregroundStyle(.red).accessibilityIdentifier("historyError")
            }
        }
        .navigationTitle("History")
        .overlay { if !model.loaded && model.error == nil { ProgressView() } }
        .task { await model.reload() }
    }
}

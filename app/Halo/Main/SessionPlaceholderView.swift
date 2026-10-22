import SwiftUI

/// Centre column while no tabs are open: the selection's summary with Connect buttons.
struct SessionPlaceholderView: View {
    @Environment(LibraryStore.self) private var library
    @Environment(SessionStore.self) private var sessions
    let item: SidebarItem?

    var body: some View {
        switch item {
        case .trash:
            TrashView()
        case .node(let id), .folder(let id):
            summary(id: id, endpoint: nil)
        case .endpoint(let host, let endpoint):
            summary(id: host, endpoint: endpoint)
        case nil:
            ContentUnavailableView("Select a computer", systemImage: "desktopcomputer",
                                   description: Text("Choose a computer in the sidebar to see its connections."))
        }
    }

    @ViewBuilder private func summary(id: String, endpoint: String?) -> some View {
        if let row = library.row(id) {
            VStack(spacing: 16) {
                Image(systemName: row.symbol).font(.system(size: 48)).foregroundStyle(.tint)
                Text(row.name).font(.title.bold())
                if let address = row.address { Text(address).foregroundStyle(.secondary) }
                if row.isFolder {
                    Text("\(library.children(of: row.id).count) items").foregroundStyle(.secondary)
                } else {
                    ForEach(row.endpoints.filter { endpoint == nil || $0.id == endpoint }, id: \.id) { ep in
                        VStack(spacing: 4) {
                            Button("Connect with \(ep.label ?? ep.protocol.title)", systemImage: ep.protocol.symbol) {
                                sessions.open(host: row, endpoint: ep, library: library)
                            }
                            .buttonStyle(.borderedProminent)
                            .disabled(!SessionStore.canConnect(ep))
                            .accessibilityIdentifier("connect-\(ep.protocol.title)")
                            if !SessionStore.canConnect(ep) {
                                Text("\(ep.protocol.title) arrives in a later update.")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                            if let credential = library.effectiveCredential(host: row.id, endpoint: ep.id) {
                                Label(credential, systemImage: "key")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .accessibilityIdentifier("effectiveCredential-\(ep.protocol.title)")
                            }
                        }
                    }
                }
            }
            .padding()
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            ContentUnavailableView("Select a computer", systemImage: "desktopcomputer")
        }
    }
}

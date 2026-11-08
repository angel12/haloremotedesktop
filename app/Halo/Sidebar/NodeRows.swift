import SwiftUI

struct NodeLabel: View {
    /// Optional: rows drawn outside the main view (sheets) have no sessions.
    @Environment(SessionStore.self) private var sessions: SessionStore?
    @Environment(LibraryStore.self) private var library: LibraryStore?
    let row: NodeRow
    /// False when the enclosing link carries the `node-` id itself (avoids a doubled id).
    var identified = true

    var body: some View {
        Label {
            HStack {
                Text(row.name)
                if !row.isFolder, sessions?.isConnected(host: row.id, vault: library?.vaultId) == true { ConnectedDot() }
                if row.favorite { Image(systemName: "star.fill").font(.caption2).foregroundStyle(.yellow) }
                Spacer()
                if let address = row.address {
                    Text(address).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                }
            }
        } icon: {
            Image(systemName: row.symbol)
        }
        .modify(if: identified) { $0.accessibilityIdentifier("node-\(row.name)") }
    }
}

struct EndpointLabel: View {
    @Environment(SessionStore.self) private var sessions: SessionStore?
    @Environment(LibraryStore.self) private var library: LibraryStore?
    let endpoint: EndpointRow
    /// The computer, so the label can show whether this connection has a connected tab.
    var host: String?

    var body: some View {
        Label {
            HStack {
                Text(endpoint.label ?? endpoint.protocol.title)
                if let host, sessions?.isConnected(host: host, endpoint: endpoint.id, vault: library?.vaultId) == true {
                    ConnectedDot()
                }
            }
        } icon: {
            Image(systemName: endpoint.protocol.symbol)
        }
        .badge(endpoint.isDefault ? Text("default") : nil)
    }
}

/// The sidebar's mark for a computer or connection with a connected tab,
/// the same green as the tab bar's dot.
struct ConnectedDot: View {
    var body: some View {
        Circle()
            .fill(.green)
            .frame(width: 7, height: 7)
            .accessibilityLabel("Connected")
            .accessibilityIdentifier("connectedDot")
    }
}

/// Context menu shared by the sidebar and iPhone lists.
struct NodeActions: ViewModifier {
    @Environment(LibraryStore.self) private var library
    @Environment(SessionStore.self) private var sessions
    let row: NodeRow

    func body(content: Content) -> some View {
        content.contextMenu {
            if row.isFolder {
                Button("New Computer Here", systemImage: "desktopcomputer") { library.sheet = .newComputer(parent: row.id) }
                Button("New Folder Here", systemImage: "folder.badge.plus") { library.sheet = .newFolder(parent: row.id) }
                Divider()
            } else {
                if let endpoint = SessionStore.defaultEndpoint(of: row), SessionStore.canConnect(endpoint) {
                    Button("Connect", systemImage: "play.fill") {
                        sessions.open(host: row, library: library)
                        sessions.showingSessions = true
                    }
                    Button("Open in New Tab", systemImage: "plus.rectangle.on.rectangle") {
                        sessions.open(host: row, endpoint: endpoint, library: library, newTab: true)
                        sessions.showingSessions = true
                    }
                }
                if row.endpoints.count > 1 {
                    Menu("Connect With", systemImage: "point.3.connected.trianglepath.dotted") {
                        ForEach(row.endpoints, id: \.id) { endpoint in
                            Button(endpoint.label ?? endpoint.protocol.title, systemImage: endpoint.protocol.symbol) {
                                sessions.open(host: row, endpoint: endpoint, library: library)
                                sessions.showingSessions = true
                            }
                            .disabled(!SessionStore.canConnect(endpoint))
                        }
                    }
                }
                Divider()
                Menu("Add Connection", systemImage: "plus") {
                    ForEach(ProtocolTag.all, id: \.self) { tag in
                        Button(tag.title, systemImage: tag.symbol) { library.addEndpoint(host: row.id, protocol: tag) }
                    }
                }
                Divider()
            }
            Button("Rename…", systemImage: "pencil") { library.sheet = .rename(id: row.id, name: row.name) }
            Button("Move to…", systemImage: "folder") { library.sheet = .move(ids: [row.id]) }
            Button(row.favorite ? "Remove from Favorites" : "Add to Favorites",
                   systemImage: row.favorite ? "star.slash" : "star") {
                library.setFavorite([row.id], !row.favorite)
            }
            Divider()
            Button("Move to Trash", systemImage: "trash", role: .destructive) { library.trash([row.id]) }
        }
    }
}

extension View {
    func nodeActions(_ row: NodeRow) -> some View { modifier(NodeActions(row: row)) }
}

/// Search results, shared by the sidebar (selection tags) and the iPhone list (links).
struct SearchResultsSection: View {
    @Environment(LibraryStore.self) private var library
    let navigates: Bool

    var body: some View {
        Section("Results") {
            ForEach(library.searchHits(), id: \.row.id) { hit in
                Group {
                    if navigates {
                        NavigationLink(value: SidebarItem.node(hit.row.id)) { content(hit) }
                    } else {
                        content(hit).tag(SidebarItem.node(hit.row.id))
                    }
                }
                .accessibilityIdentifier("hit-\(hit.row.name)")
            }
        }
    }

    private func content(_ hit: SearchHit) -> some View {
        VStack(alignment: .leading) {
            NodeLabel(row: hit.row)
            if !hit.path.isEmpty {
                Text(hit.path.joined(separator: " › ")).font(.caption2).foregroundStyle(.secondary)
            }
        }
    }
}

/// Favorites, shared by the sidebar (selection tags) and the iPhone list (links).
struct FavoritesSection: View {
    @Environment(LibraryStore.self) private var library
    let navigates: Bool

    var body: some View {
        let favorites = library.favorites()
        if !favorites.isEmpty {
            Section("Favorites") {
                ForEach(favorites, id: \.id) { row in
                    if navigates && !row.isFolder {
                        CompactHostRow(row: row)
                    } else if navigates {
                        NavigationLink(value: SidebarItem.folder(row.id)) {
                            NodeLabel(row: row, identified: false)
                        }
                        .accessibilityIdentifier("node-\(row.name)")
                        .nodeActions(row)
                    } else {
                        NodeLabel(row: row).tag(SidebarItem.node(row.id)).nodeActions(row)
                            .connectOnDoubleClick(.node(row.id))
                    }
                }
            }
        }
    }
}

/// Keeps only dropped strings that are node ids (UUIDs).
func droppedIds(_ items: [String]) -> [String] {
    items.filter { UUID(uuidString: $0) != nil }
}

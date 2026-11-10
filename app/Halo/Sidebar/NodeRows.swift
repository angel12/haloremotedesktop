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
    @Environment(AppStore.self) private var store
    @Environment(LibraryStore.self) private var library
    @Environment(SessionStore.self) private var sessions
    let row: NodeRow

    func body(content: Content) -> some View {
        content.contextMenu {
            if row.isFolder {
                Button("New Computer Here", systemImage: "desktopcomputer") { library.sheet = .newComputer(parent: row.id) }
                    .disabled(!library.canEdit)
                Button("New Folder Here", systemImage: "folder.badge.plus") { library.sheet = .newFolder(parent: row.id) }
                    .disabled(!library.canEdit)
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
                .disabled(!library.canEdit)
                Divider()
            }
            Button("Rename…", systemImage: "pencil") { library.sheet = .rename(id: row.id, name: row.name) }
                .disabled(!library.canEdit)
            Button("Move to…", systemImage: "folder") { library.sheet = .move(ids: [row.id]) }
                .disabled(!library.canEdit)
            let others = store.vaults.filter { $0.id != library.vaultId && $0.core != nil }
            if !others.isEmpty {
                Menu("Move to Vault", systemImage: "arrow.right.square") {
                    ForEach(others) { vault in
                        Button(vault.name) { transfer(to: vault, copy: false) }
                            .disabled(vault.phase != .unlocked || !vault.canEdit)
                            .accessibilityIdentifier("moveToVault-\(vault.name)")
                    }
                }
                .disabled(!library.canEdit)
                Menu("Copy to Vault", systemImage: "doc.on.doc") {
                    ForEach(others) { vault in
                        Button(vault.name) { transfer(to: vault, copy: true) }
                            .disabled(vault.phase != .unlocked || !vault.canEdit)
                            .accessibilityIdentifier("copyToVault-\(vault.name)")
                    }
                }
            }
            Button(row.favorite ? "Remove from Favorites" : "Add to Favorites",
                   systemImage: row.favorite ? "star.slash" : "star") {
                library.setFavorite([row.id], !row.favorite)
            }
            .disabled(!library.canEdit)
            Divider()
            Button("Move to Trash", systemImage: "trash", role: .destructive) { library.trash([row.id]) }
                .disabled(!library.canEdit)
        }
    }
}

extension NodeActions {
    fileprivate func transfer(to vault: VaultStore, copy: Bool) {
        let ids = [row.id]
        let source = library.vaultId
        Task { await store.transfer(ids, from: source, to: vault.id, parent: nil, copy: copy) }
    }
}

/// Whether a drop copies instead of moving: ⌥ held as it lands, on the Mac. iPad and
/// iPhone use Copy to Vault ▸.
enum DropModifiers {
    @MainActor static var optionHeld: Bool {
        #if os(macOS)
        NSEvent.modifierFlags.contains(.option)
        #else
        false
        #endif
    }
}

extension View {
    func nodeActions(_ row: NodeRow) -> some View { modifier(NodeActions(row: row)) }
}

/// One vault's search results, shared by the sidebar (selection tags) and the iPhone list (links).
struct SearchResultsSection: View {
    @Environment(LibraryStore.self) private var library
    var title = "Results"
    let navigates: Bool

    var body: some View {
        Section(title) {
            ForEach(library.searchHits(), id: \.row.id) { hit in
                Group {
                    if navigates {
                        NavigationLink(value: library.item(.node(hit.row.id))) { content(hit) }
                    } else {
                        content(hit).tag(library.item(.node(hit.row.id)))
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

/// A vault's favorites, shared by the sidebar (selection tags) and the iPhone list (links).
struct FavoriteRows: View {
    @Environment(LibraryStore.self) private var library
    let rows: [NodeRow]
    let navigates: Bool

    var body: some View {
        ForEach(rows, id: \.id) { row in
            if navigates && !row.isFolder {
                CompactHostRow(row: row)
            } else if navigates {
                NavigationLink(value: library.item(.folder(row.id))) {
                    NodeLabel(row: row, identified: false)
                }
                .accessibilityIdentifier("node-\(row.name)")
                .nodeActions(row)
            } else {
                NodeLabel(row: row).tag(library.item(.node(row.id))).nodeActions(row)
                    .connectOnDoubleClick(.node(row.id))
            }
        }
    }
}

/// A vault's Trash row: a selection in the sidebar (drop nodes on it to trash them), a
/// link on iPhone.
struct TrashRow: View {
    @Environment(LibraryStore.self) private var library
    let navigates: Bool

    var body: some View {
        if navigates {
            NavigationLink(value: library.item(.trash)) {
                Label("Trash", systemImage: "trash").badge(library.trash().count)
            }
            .accessibilityIdentifier("trashRow")
        } else {
            Label("Trash", systemImage: "trash")
                .badge(library.trash().count)
                .tag(library.item(.trash))
                .accessibilityIdentifier("trashRow")
                .dropDestination(for: String.self) { items, _ in
                    let ids = NodeDrag.parse(items).filter { $0.vault == library.vaultId }.map(\.node)
                    guard !ids.isEmpty, library.canEdit else { return false }
                    library.trash(ids)
                    return true
                }
        }
    }
}

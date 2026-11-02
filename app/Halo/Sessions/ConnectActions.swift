import SwiftUI

extension SessionStore {
    /// The computer and connection a sidebar selection points at: a computer means
    /// its default connection.
    func target(for item: SidebarItem?, library: LibraryStore) -> (NodeRow, EndpointRow)? {
        switch item {
        case .node(let id):
            guard let row = library.row(id), !row.isFolder,
                  let endpoint = Self.defaultEndpoint(of: row) else { return nil }
            return (row, endpoint)
        case .endpoint(let host, let endpoint):
            guard let row = library.row(host),
                  let ep = row.endpoints.first(where: { $0.id == endpoint }) else { return nil }
            return (row, ep)
        case .folder, .trash, nil:
            return nil
        }
    }

    /// ⌘↩ and double-click: connects the selection (⌥ for a new tab).
    func connectSelection(library: LibraryStore, newTab: Bool = false) {
        guard let (host, endpoint) = target(for: library.selection, library: library) else { return }
        open(host: host, endpoint: endpoint, library: library, newTab: newTab)
    }

    func canConnectSelection(library: LibraryStore) -> Bool {
        guard let (_, endpoint) = target(for: library.selection, library: library) else { return false }
        return Self.canConnect(endpoint)
    }
}

/// iPhone tree row for a computer: a tap connects its default connection,
/// swiping offers Edit. One without connections opens its settings.
struct CompactHostRow: View {
    @Environment(LibraryStore.self) private var library
    @Environment(SessionStore.self) private var sessions
    @Environment(CompactNavigation.self) private var navigation
    let row: NodeRow

    var body: some View {
        if let endpoint = SessionStore.defaultEndpoint(of: row), SessionStore.canConnect(endpoint) {
            Button {
                sessions.open(host: row, endpoint: endpoint, library: library)
                sessions.showingSessions = true
            } label: {
                NodeLabel(row: row, identified: false).contentShape(Rectangle())
            }
            .foregroundStyle(.primary)
            .accessibilityIdentifier("node-\(row.name)")
            .nodeActions(row)
            .swipeActions(edge: .trailing) {
                Button("Edit") { navigation.path.append(SidebarItem.node(row.id)) }
                    .tint(.blue)
                    .accessibilityIdentifier("edit-\(row.name)")
            }
        } else {
            NavigationLink(value: SidebarItem.node(row.id)) {
                NodeLabel(row: row, identified: false)
            }
            .accessibilityIdentifier("node-\(row.name)")
            .nodeActions(row)
        }
    }
}

/// iPad sidebar: double-tapping a computer or connection connects it. The Mac uses the
/// List's primary action instead (`SidebarView`): a row gesture there swallows the
/// clicks that select the row.
struct ConnectOnDoubleClick: ViewModifier {
    @Environment(LibraryStore.self) private var library
    @Environment(SessionStore.self) private var sessions
    let item: SidebarItem

    func body(content: Content) -> some View {
        #if os(macOS)
        content
        #else
        content.simultaneousGesture(TapGesture(count: 2).onEnded {
            guard let (host, endpoint) = sessions.target(for: item, library: library) else { return }
            sessions.open(host: host, endpoint: endpoint, library: library)
        })
        #endif
    }
}

extension View {
    func connectOnDoubleClick(_ item: SidebarItem) -> some View { modifier(ConnectOnDoubleClick(item: item)) }
}

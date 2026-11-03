import SwiftUI

struct SidebarView: View {
    @Environment(LibraryStore.self) private var library
    @Environment(CoreStore.self) private var store
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        @Bindable var library = library
        List(selection: $library.selection) {
            BannerSection()
            if library.isSearching {
                SearchResultsSection(navigates: false)
            } else {
                FavoritesSection(navigates: false)
                Section("Connections") {
                    NodeOutline(parent: nil)
                }
                let orphans = library.orphans()
                if !orphans.isEmpty {
                    Section("Unfiled") {
                        ForEach(orphans, id: \.id) { row in
                            NodeLabel(row: row).tag(SidebarItem.node(row.id)).nodeActions(row)
                        }
                    }
                }
                Section {
                    Label("Trash", systemImage: "trash")
                        .badge(library.trash().count)
                        .tag(SidebarItem.trash)
                        .accessibilityIdentifier("trashRow")
                        .dropDestination(for: String.self) { items, _ in
                            let ids = droppedIds(items)
                            guard !ids.isEmpty else { return false }
                            library.trash(ids)
                            return true
                        }
                }
            }
        }
        .safeAreaBar(edge: .top) { SidebarSearchRow() }
        #if os(macOS)
        .onDeleteCommand { library.trashSelection() }
        // Double-click connects. Rows keep their own context menus, so this one is empty.
        .contextMenu(forSelectionType: SidebarItem.self) { _ in } primaryAction: { items in
            guard items.count == 1, let (host, endpoint) = sessions.target(for: items.first, library: library)
            else { return }
            sessions.open(host: host, endpoint: endpoint, library: library)
        }
        #endif
        .navigationTitle("Halo")
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if let sync = store.sync {
                SyncFooter(sync: sync) { library.sheet = .settings }
            }
        }
    }
}

/// Search and Add share one row above the list, so Add sits in the list's frame.
/// `.searchable` owns its own row, so the field here is drawn by hand.
struct SidebarSearchRow: View {
    @Environment(LibraryStore.self) private var library
    @FocusState private var focused: Bool

    var body: some View {
        @Bindable var library = library
        HStack(spacing: 8) {
            HStack(spacing: 4) {
                Image(systemName: "magnifyingglass")
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
                TextField("Search connections", text: $library.searchText)
                    .textFieldStyle(.plain)
                    .focused($focused)
                    .onKeyPress(.escape) {
                        guard !library.searchText.isEmpty else { return .ignored }
                        library.searchText = ""
                        return .handled
                    }
                    .accessibilityIdentifier("searchConnections")
                if !library.searchText.isEmpty {
                    Button("Clear Search", systemImage: "xmark.circle.fill") { library.searchText = "" }
                        .labelStyle(.iconOnly)
                        .buttonStyle(.plain)
                        .foregroundStyle(.secondary)
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, fieldPadding)
            .background(.fill.tertiary, in: .capsule)
            AddMenu(library: library)
                .labelStyle(.iconOnly)
                .menuIndicator(.hidden)
                .buttonStyle(.borderless)
                .fixedSize()
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        // ⌘F finds, as it did with `.searchable`.
        .background {
            Button("Find") { focused = true }
                .keyboardShortcut("f", modifiers: .command)
                .opacity(0)
                .accessibilityHidden(true)
        }
    }

    private var fieldPadding: CGFloat {
        #if os(macOS)
        4
        #else
        8
        #endif
    }
}

/// One folder level; recursive through `NodeTreeRow`.
struct NodeOutline: View {
    @Environment(LibraryStore.self) private var library
    let parent: String?

    var body: some View {
        let rows = library.children(of: parent)
        ForEach(rows, id: \.id) { NodeTreeRow(row: $0) }
            .onMove { from, to in library.reorder(rows: rows, from: from, to: to, parent: parent) }
    }
}

struct NodeTreeRow: View {
    @Environment(LibraryStore.self) private var library
    let row: NodeRow
    @State private var expanded = false

    var body: some View {
        if row.isFolder && row.hasChildren {
            DisclosureGroup(isExpanded: folderExpanded) { NodeOutline(parent: row.id) } label: { label }
        } else if !row.isFolder && row.endpoints.count > 1 {
            DisclosureGroup(isExpanded: $expanded) {
                ForEach(row.endpoints, id: \.id) { endpoint in
                    EndpointLabel(endpoint: endpoint)
                        .tag(SidebarItem.endpoint(host: row.id, endpoint: endpoint.id))
                        .connectOnDoubleClick(.endpoint(host: row.id, endpoint: endpoint.id))
                }
            } label: { label }
        } else {
            label
        }
    }

    /// Folders keep their open state in the store, so a new item can reveal its folder.
    private var folderExpanded: Binding<Bool> {
        Binding(
            get: { library.expandedFolders.contains(row.id) },
            set: { open in
                if open { library.expandedFolders.insert(row.id) } else { library.expandedFolders.remove(row.id) }
            }
        )
    }

    private var label: some View {
        NodeLabel(row: row)
            .tag(SidebarItem.node(row.id))
            .nodeActions(row)
            .connectOnDoubleClick(.node(row.id))
            .draggable(row.id)
            .dropDestination(for: String.self) { items, _ in
                guard row.isFolder else { return false }
                let ids = droppedIds(items).filter { $0 != row.id }
                guard !ids.isEmpty else { return false }
                library.move(ids, into: row.id)
                return true
            }
    }
}

import SwiftUI

struct SidebarView: View {
    @Environment(LibraryStore.self) private var library
    @Environment(AppStore.self) private var store
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        @Bindable var workspace = store.workspace
        List(selection: $workspace.selection) {
            if library.isSearching {
                // Search spans the unlocked vaults, grouped by vault.
                ForEach(store.vaults) { vault in
                    if let vaultLibrary = vault.library {
                        SearchResultsSection(title: store.vaults.count > 1 ? vault.name : "Results", navigates: false)
                            .environment(vaultLibrary)
                    }
                }
                #if os(macOS)
                ForEach(WorkspaceStore.shared.workspaces) { WorkspaceSection(workspace: $0, filter: library.searchText) }
                #endif
            } else {
                ForEach(store.vaults) { vault in
                    VaultSection(vault: vault, navigates: false)
                }
                #if os(macOS)
                // RemoteApp workspaces sit under the vaults, kept on this Mac only.
                ForEach(WorkspaceStore.shared.workspaces) { WorkspaceSection(workspace: $0) }
                #endif
            }
        }
        .safeAreaBar(edge: .top) { SidebarSearchRow() }
        #if os(macOS)
        .onDeleteCommand { library.trashSelection() }
        // Double-click connects, or switches to the computer's running tab.
        // Rows keep their own context menus, so this one is empty.
        .contextMenu(forSelectionType: VaultItem.self) { _ in } primaryAction: { items in
            guard items.count == 1, let picked = items.first,
                  let vaultLibrary = store.vault(picked.vault)?.library else { return }
            sessions.connect(picked.item, library: vaultLibrary)
        }
        #endif
        .navigationTitle("Halo")
        .safeAreaInset(edge: .bottom, spacing: 0) { SidebarFooter() }
    }
}

/// The foot of the sidebar: sync's one-line status.
struct SidebarFooter: View {
    @Environment(AppStore.self) private var store
    @Environment(LibraryStore.self) private var library

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                AddVaultMenu()
                    .labelStyle(.iconOnly)
                    .menuIndicator(.hidden)
                    .buttonStyle(.borderless)
                    .fixedSize()
                Spacer()
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 6)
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
    @Environment(AppStore.self) private var store
    let row: NodeRow
    @State private var expanded = false

    var body: some View {
        if row.isFolder && row.hasChildren {
            DisclosureGroup(isExpanded: folderExpanded) { NodeOutline(parent: row.id) } label: { label }
        } else if !row.isFolder && row.endpoints.count > 1 {
            DisclosureGroup(isExpanded: $expanded) {
                ForEach(row.endpoints, id: \.id) { endpoint in
                    EndpointLabel(endpoint: endpoint, host: row.id)
                        .tag(library.item(.endpoint(host: row.id, endpoint: endpoint.id)))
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
            .tag(library.item(.node(row.id)))
            .nodeActions(row)
            .connectOnDoubleClick(.node(row.id))
            .draggable(NodeDrag(vault: library.vaultId, node: row.id).payload)
            .dropDestination(for: String.self) { items, _ in
                guard row.isFolder else { return false }
                let drags = NodeDrag.parse(items).filter { $0.node != row.id }
                return store.drop(drags, into: library.vaultId, parent: row.id, copy: DropModifiers.optionHeld)
            }
    }
}

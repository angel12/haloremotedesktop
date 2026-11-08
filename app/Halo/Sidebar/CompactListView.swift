import SwiftUI

/// iPhone: the vaults (at the root) or one folder level, as a drill-down list.
struct CompactListView: View {
    @Environment(LibraryStore.self) private var library
    @Environment(AppStore.self) private var store
    let parent: String?
    let title: String

    var body: some View {
        @Bindable var library = library
        List {
            if let parent {
                Section { CompactNodeRows(parent: parent) }
            } else if library.isSearching {
                ForEach(store.vaults) { vault in
                    if let vaultLibrary = vault.library {
                        SearchResultsSection(title: store.vaults.count > 1 ? vault.name : "Results", navigates: true)
                            .environment(vaultLibrary)
                    }
                }
            } else {
                ForEach(store.vaults) { vault in
                    VaultSection(vault: vault, navigates: true)
                }
                Section { AddVaultMenu() }
            }
        }
        .navigationTitle(title)
        // Results show only at the root, so only the root offers search.
        .modify(if: parent == nil) { $0.searchable(text: $library.searchText, prompt: "Search connections") }
        .toolbar {
            MainToolbar(library: library)
            if let parent {
                ToolbarItem(placement: .secondaryAction) {
                    NavigationLink(value: library.item(.node(parent))) { Label("Folder Info", systemImage: "info.circle") }
                        .accessibilityIdentifier("folderInfo")
                }
            }
            #if os(iOS)
            ToolbarItem(placement: .secondaryAction) { EditButton() }
            #endif
        }
        .onAppear {
            // New items made from this screen go into this folder (at the root: the first vault's top level).
            if let parent {
                library.selection = .folder(parent)
            } else {
                store.workspace.selection = nil
            }
        }
    }
}

/// iPhone: one folder level's rows. Reordering waits for Edit: outside it, a row's long
/// press is its context menu. (With both, the lifted drag never settles, which also
/// stalls UI tests 60 s per long press.)
struct CompactNodeRows: View {
    @Environment(LibraryStore.self) private var library
    #if os(iOS)
    @Environment(\.editMode) private var editMode
    #endif
    let parent: String?

    private var reorderable: Bool {
        #if os(iOS)
        editMode?.wrappedValue.isEditing == true
        #else
        true
        #endif
    }

    var body: some View {
        let rows = library.children(of: parent)
        ForEach(rows, id: \.id) { row in CompactNodeLink(row: row) }
            .onMove(perform: reorderable
                    ? { from, to in library.reorder(rows: rows, from: from, to: to, parent: parent) }
                    : nil)
    }
}

/// iPhone: a folder pushes its level; a computer connects (`CompactHostRow`).
struct CompactNodeLink: View {
    @Environment(LibraryStore.self) private var library
    let row: NodeRow

    var body: some View {
        if row.isFolder {
            NavigationLink(value: library.item(.folder(row.id))) {
                NodeLabel(row: row, identified: false)
            }
            .accessibilityIdentifier("node-\(row.name)")
            .nodeActions(row)
        } else {
            CompactHostRow(row: row)
        }
    }
}

/// iPhone push destinations, in their own vault's library. Showing one focuses its vault,
/// so the toolbar and inspector links act there.
struct CompactDestination: View {
    @Environment(AppStore.self) private var store
    let item: VaultItem

    var body: some View {
        if let library = store.vault(item.vault)?.library {
            content(library)
                .environment(library)
                .onAppear {
                    if case .folder = item.item { return }
                    store.workspace.selection = item
                }
        } else {
            ContentUnavailableView("\(store.vault(item.vault)?.name ?? "This vault") is locked", systemImage: "lock")
        }
    }

    @ViewBuilder private func content(_ library: LibraryStore) -> some View {
        switch item.item {
        case .folder(let id):
            CompactListView(parent: id, title: library.row(id)?.name ?? "Folder")
        case .node(let id):
            InspectorView(target: .node(id: id))
        case .endpoint(let host, let endpoint):
            InspectorView(target: .endpoint(host: host, endpoint: endpoint))
        case .trash:
            TrashView()
        }
    }
}

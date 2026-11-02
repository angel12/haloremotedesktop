import SwiftUI

/// iPhone: one folder level as a drill-down list.
struct CompactListView: View {
    @Environment(LibraryStore.self) private var library
    #if os(iOS)
    @Environment(\.editMode) private var editMode
    #endif
    let parent: String?
    let title: String

    /// Reordering waits for Edit: outside it, a row's long press is its context menu. (With
    /// both, the lifted drag never settles, which also stalls UI tests 60 s per long press.)
    private var reorderable: Bool {
        #if os(iOS)
        editMode?.wrappedValue.isEditing == true
        #else
        true
        #endif
    }

    var body: some View {
        @Bindable var library = library
        let rows = library.children(of: parent)
        List {
            if parent == nil {
                BannerSection()
                if library.isSearching {
                    SearchResultsSection(navigates: true)
                } else {
                    FavoritesSection(navigates: true)
                }
            }
            if !library.isSearching || parent != nil {
                Section {
                    ForEach(rows, id: \.id) { row in link(row) }
                        .onMove(perform: reorderable
                                ? { from, to in library.reorder(rows: rows, from: from, to: to, parent: parent) }
                                : nil)
                }
                if parent == nil {
                    let orphans = library.orphans()
                    if !orphans.isEmpty {
                        Section("Unfiled") { ForEach(orphans, id: \.id) { row in link(row) } }
                    }
                    Section {
                        NavigationLink(value: SidebarItem.trash) {
                            Label("Trash", systemImage: "trash").badge(library.trash().count)
                        }
                        .accessibilityIdentifier("trashRow")
                    }
                }
            }
        }
        .navigationTitle(title)
        // Results show only at the root, so only the root offers search.
        .modify(if: parent == nil) { $0.searchable(text: $library.searchText, prompt: "Search connections") }
        .toolbar {
            MainToolbar(library: library)
            if let parent {
                ToolbarItem(placement: .secondaryAction) {
                    NavigationLink(value: SidebarItem.node(parent)) { Label("Folder Info", systemImage: "info.circle") }
                        .accessibilityIdentifier("folderInfo")
                }
            }
            #if os(iOS)
            ToolbarItem(placement: .secondaryAction) { EditButton() }
            #endif
        }
        .onAppear {
            // New items made from this screen go into this folder.
            library.selection = parent.map { .folder($0) }
        }
    }

    @ViewBuilder private func link(_ row: NodeRow) -> some View {
        if row.isFolder {
            NavigationLink(value: SidebarItem.folder(row.id)) {
                NodeLabel(row: row, identified: false)
            }
            .accessibilityIdentifier("node-\(row.name)")
            .nodeActions(row)
        } else {
            CompactHostRow(row: row)
        }
    }
}

/// iPhone push destinations.
struct CompactDestination: View {
    @Environment(LibraryStore.self) private var library
    let item: SidebarItem

    var body: some View {
        switch item {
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

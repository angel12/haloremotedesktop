import SwiftUI

/// The inspector column (Mac/iPad): a navigation stack so links can push deeper targets.
struct InspectorPane: View {
    let item: SidebarItem?

    var body: some View {
        NavigationStack {
            Group {
                switch item {
                case .node(let id), .folder(let id): InspectorView(target: .node(id: id))
                case .endpoint(let host, let endpoint): InspectorView(target: .endpoint(host: host, endpoint: endpoint))
                case .trash, nil: ContentUnavailableView("Nothing selected", systemImage: "sidebar.right")
                }
            }
            .navigationDestination(for: Target.self) { InspectorView(target: $0) }
        }
        .id(item)
    }
}

/// Renders whatever `InspectorModel` Rust returns; no protocol knowledge here.
struct InspectorView: View {
    @Environment(LibraryStore.self) private var library
    let target: Target

    var body: some View {
        if let model = library.inspector(target) {
            Form {
                ForEach(model.sections, id: \.id) { section in
                    Section(section.title) {
                        ForEach(section.fields, id: \.key) { FieldRow(target: target, field: $0) }
                    }
                }
                if case .node(let id) = target, let row = library.row(id), !row.isFolder {
                    EndpointsSection(row: row)
                }
                if !model.links.isEmpty {
                    Section(linksTitle) {
                        ForEach(model.links, id: \.title) { link in
                            NavigationLink(link.title, value: link.target)
                                .accessibilityIdentifier("link-\(link.title)")
                        }
                    }
                }
            }
            .formStyle(.grouped)
            .navigationTitle(model.title)
        } else {
            ContentUnavailableView("This item no longer exists", systemImage: "questionmark.folder")
        }
    }

    private var linksTitle: String {
        if case .node = target { return "Settings" }
        return "More"
    }
}

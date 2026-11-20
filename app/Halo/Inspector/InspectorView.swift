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
            .inspectorBarToggle()
            .navigationDestination(for: Target.self) { InspectorView(target: $0).inspectorBarToggle() }
        }
        .id(item)
    }
}

/// Collapses the inspector (or, on the Mac while it's closed, opens it again).
/// ⋯ and ⌥⌘I do the same.
struct InspectorToggle: View {
    @Environment(AppStore.self) private var store
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        let hidden = store.workspace.inspectorHidden || sessions.fullScreen
        Button(hidden ? "Show Inspector" : "Hide Inspector", systemImage: "sidebar.right") {
            if !sessions.fullScreen { store.workspace.inspectorHidden.toggle() }
        }
        .help(hidden ? "Show Inspector" : "Hide Inspector")
        .accessibilityIdentifier("inspectorCollapse")
    }
}

extension View {
    /// iPad: the toggle in the inspector's own bar, on every page of its stack.
    /// The Mac puts it in the window toolbar's inspector section instead (`RegularMainView`).
    @ViewBuilder func inspectorBarToggle() -> some View {
        #if os(iOS)
        toolbar { ToolbarItem(placement: .topBarTrailing) { InspectorToggle() } }
        #else
        self
        #endif
    }
}

/// Renders whatever `InspectorModel` Rust returns; no protocol knowledge here.
struct InspectorView: View {
    @Environment(LibraryStore.self) private var library
    let target: Target
    /// Proxmox: the guest picker is open.
    @State private var choosingGuest = false

    var body: some View {
        if let model = library.inspector(target) {
            Form {
                ForEach(Array(model.sections.enumerated()), id: \.element.id) { index, section in
                    Section(section.title) {
                        ForEach(section.fields, id: \.key) { FieldRow(target: target, field: $0) }
                    }
                    .disabled(!library.canEdit)
                    // After the address, port and credential: the guest (spec §8).
                    if index == 0, let ids = proxmoxEndpoint {
                        ProxmoxGuestSection(host: ids.host, endpoint: ids.endpoint, choosing: $choosingGuest)
                            .disabled(!library.canEdit)
                    }
                }
                if case .node(let id) = target, let row = library.row(id), !row.isFolder {
                    EndpointsSection(row: row)
                        .disabled(!library.canEdit)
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
            .sheet(isPresented: $choosingGuest) {
                if let ids = proxmoxEndpoint {
                    GuestPickerSheet(host: ids.host, endpoint: ids.endpoint,
                                     hostName: library.row(ids.host)?.name ?? "the server")
                }
            }
        } else {
            ContentUnavailableView("This item no longer exists", systemImage: "questionmark.folder")
        }
    }

    /// The host and endpoint ids when this is a Proxmox connection.
    private var proxmoxEndpoint: (host: String, endpoint: String)? {
        guard case .endpoint(let host, let endpoint) = target,
              library.row(host)?.endpoints.first(where: { $0.id == endpoint })?.protocol == .proxmox else { return nil }
        return (host, endpoint)
    }

    private var linksTitle: String {
        if case .node = target { return "Settings" }
        return "More"
    }
}

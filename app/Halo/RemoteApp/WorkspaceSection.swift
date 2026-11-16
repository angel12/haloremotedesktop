#if os(macOS)
import SwiftUI

/// One RD Web workspace in the sidebar, under the vaults: its header, then its
/// programs. Double-click a program to open it in its own windows.
struct WorkspaceSection: View {
    @Environment(AppStore.self) private var store
    let workspace: SavedWorkspace
    /// While searching, only the programs whose title matches.
    var filter: String = ""

    private var workspaces: WorkspaceStore { WorkspaceStore.shared }
    private var core: HaloCore? { store.library?.core }

    var body: some View {
        let apps = filter.isEmpty
            ? workspace.apps
            : workspace.apps.filter { $0.title.localizedCaseInsensitiveContains(filter) }
        if filter.isEmpty || !apps.isEmpty {
            Section(isExpanded: expanded) {
                if let error = workspaces.errors[workspace.id] {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .font(.caption)
                        .foregroundStyle(.orange)
                }
                ForEach(apps) { app in
                    WorkspaceAppRow(app: app, icon: workspaces.icon(app, in: workspace))
                        .contentShape(Rectangle())
                        .simultaneousGesture(TapGesture(count: 2).onEnded { open(app) })
                        .contextMenu {
                            Button("Open", systemImage: "macwindow") { open(app) }
                                .disabled(core == nil)
                        }
                        .help(app.title)
                }
            } header: {
                WorkspaceHeader(workspace: workspace)
            }
        }
    }

    private func open(_ app: SavedApp) {
        guard let core else { return }
        workspaces.open(app, in: workspace, core: core)
    }

    private var key: String { "workspace:\(workspace.id.uuidString)" }

    private var expanded: Binding<Bool> {
        Binding(
            get: { !store.workspace.collapsed.contains(key) },
            set: { open in
                if open { store.workspace.collapsed.remove(key) } else { store.workspace.collapsed.insert(key) }
            }
        )
    }
}

/// The section header: name and, while refreshing, a spinner. Its menu
/// refreshes or removes the workspace.
private struct WorkspaceHeader: View {
    @Environment(AppStore.self) private var store
    let workspace: SavedWorkspace
    @State private var removing = false

    private var workspaces: WorkspaceStore { WorkspaceStore.shared }

    var body: some View {
        HStack(spacing: 6) {
            Image(systemName: "square.grid.2x2")
                .accessibilityLabel("RemoteApp workspace")
            Text(workspace.name)
            if workspaces.loading.contains(workspace.id) {
                ProgressView().controlSize(.mini)
            }
        }
        .help("RemoteApp workspace · \(workspace.username) · \(workspace.address)")
        .accessibilityElement(children: .combine)
        .contextMenu {
            Button("Refresh", systemImage: "arrow.clockwise") {
                guard let core = store.library?.core else { return }
                Task { await workspaces.refresh(workspace.id, core: core) }
            }
            .disabled(store.library == nil || workspaces.loading.contains(workspace.id))
            Divider()
            Button("Remove from This Device…", systemImage: "trash", role: .destructive) { removing = true }
        }
        .confirmationDialog("Remove \(workspace.name)?", isPresented: $removing, titleVisibility: .visible) {
            Button("Remove", role: .destructive) { workspaces.remove(workspace.id) }
        } message: {
            Text("Its programs and saved password are removed from this Mac. You can add it again later.")
        }
    }
}

struct WorkspaceAppRow: View {
    let app: SavedApp
    let icon: NSImage?

    var body: some View {
        Label {
            Text(app.title).lineLimit(1)
        } icon: {
            if let icon {
                Image(nsImage: icon).resizable().interpolation(.high).frame(width: 16, height: 16)
            } else {
                Image(systemName: app.desktop ? "desktopcomputer" : "app")
            }
        }
    }
}

/// Adds a workspace: its RD Web address and who signs in. The feed loads
/// once before it's kept, so a mistake shows at once.
struct AddWorkspaceSheet: View {
    let core: HaloCore
    @Environment(\.dismiss) private var dismiss
    @State private var address = ""
    @State private var username = ""
    @State private var password = ""
    @State private var error: String?
    @State private var working = false

    var body: some View {
        Form {
            Section {
                TextField("Address", text: $address, prompt: Text("rdweb.example.com"))
                TextField("User name", text: $username, prompt: Text("DOMAIN\\name"))
                SecureField("Password", text: $password)
            } footer: {
                Text("The RD Web Access server, or its feed's https address. The password stays in this Mac's Keychain.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            if let error {
                Label(error, systemImage: "exclamationmark.triangle").foregroundStyle(.red)
            }
        }
        .formStyle(.grouped)
        .frame(width: 420)
        .disabled(working)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { dismiss() }
            }
            ToolbarItem(placement: .confirmationAction) {
                if working {
                    ProgressView().controlSize(.small)
                } else {
                    Button("Add") { add() }
                        .disabled(address.isEmpty || username.isEmpty || password.isEmpty)
                }
            }
        }
    }

    private func add() {
        working = true
        error = nil
        Task {
            let message = await WorkspaceStore.shared.add(address: address, username: username, password: password,
                                                          core: core)
            working = false
            if let message { error = message } else { dismiss() }
        }
    }
}
#endif

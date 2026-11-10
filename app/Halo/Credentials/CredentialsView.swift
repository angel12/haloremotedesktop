import SwiftUI

struct CredentialsView: View {
    @Environment(LibraryStore.self) private var library
    @Environment(\.dismiss) private var dismiss
    @State private var editing: CredentialRow?
    @State private var adding = false
    @State private var generating = false
    @State private var pendingDelete: CredentialRow?

    var body: some View {
        NavigationStack {
            List {
                SheetErrorRow()
                if library.credentials.isEmpty {
                    ContentUnavailableView("No saved credentials", systemImage: "key",
                                           description: Text("Add a password, SSH key or Proxmox API token to reuse it across computers."))
                }
                ForEach(library.credentials, id: \.id) { c in
                    Button { editing = c } label: {
                        HStack {
                            Image(systemName: Self.icon(c.kind))
                            VStack(alignment: .leading) {
                                Text(c.name)
                                Text([c.username, c.domain].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " @ "))
                                    .font(.caption).foregroundStyle(.secondary)
                            }
                            Spacer()
                            Text(c.usedBy == 1 ? "Used by 1" : "Used by \(c.usedBy)")
                                .font(.caption).foregroundStyle(.secondary)
                        }
                    }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier("credential-\(c.name)")
                    .contextMenu {
                        // Deleting a shared credential needs every credential (scope All).
                        if library.canCreateCredentials {
                            Button("Delete", systemImage: "trash", role: .destructive) { pendingDelete = c }
                        }
                    }
                    .swipeActions {
                        if library.canCreateCredentials {
                            Button("Delete", role: .destructive) { pendingDelete = c }
                        }
                    }
                }
            }
            .accessibilityIdentifier("credentialsList")
            .navigationTitle("Credentials")
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }.accessibilityIdentifier("credentialsDone")
                }
                if library.canCreateCredentials {
                    ToolbarItem(placement: Self.addPlacement) {
                        Menu {
                            Button("Password, Key or Token…", systemImage: "key") { adding = true }
                                .accessibilityIdentifier("addPasswordOrKey")
                            Button("Generate SSH Key…", systemImage: "key.horizontal") { generating = true }
                                .accessibilityIdentifier("generateSshKey")
                        } label: {
                            Label("Add", systemImage: "plus")
                        }
                        .accessibilityIdentifier("addCredential")
                    }
                }
            }
            .sheet(isPresented: $adding) { CredentialEditor(existing: nil) }
            .sheet(isPresented: $generating) { GenerateKeySheet() }
            .sheet(item: $editing) { CredentialEditor(existing: $0) }
            .confirmationDialog("Delete this credential?", isPresented: Binding(
                get: { pendingDelete != nil }, set: { if !$0 { pendingDelete = nil } }
            ), presenting: pendingDelete) { c in
                Button("Delete \(c.name)", role: .destructive) { _ = library.deleteCredential(id: c.id) }
            }
        }
        // A List asks for no height, so a Mac sheet would collapse to its title and Done.
        #if os(macOS)
        .frame(minWidth: 480, minHeight: 420)
        #endif
    }
}

extension CredentialsView {
    static func icon(_ kind: CredKindTag) -> String {
        switch kind {
        case .password: "person.badge.key"
        case .sshKey: "key.horizontal"
        case .apiToken: "server.rack"
        }
    }

    /// A Mac sheet draws only its automatic item (bottom left) beside Done;
    /// a primary action there is dropped, taking the Add menu with it.
    static var addPlacement: ToolbarItemPlacement {
        #if os(macOS)
        .automatic
        #else
        .primaryAction
        #endif
    }
}

extension CredentialRow: Identifiable {}

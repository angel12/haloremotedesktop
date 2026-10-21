import SwiftUI

struct CredentialsView: View {
    @Environment(LibraryStore.self) private var library
    @Environment(\.dismiss) private var dismiss
    @State private var editing: CredentialRow?
    @State private var adding = false
    @State private var pendingDelete: CredentialRow?

    var body: some View {
        NavigationStack {
            List {
                if let message = library.message {
                    Label(message, systemImage: "exclamationmark.circle").foregroundStyle(.red)
                }
                if library.credentials.isEmpty {
                    ContentUnavailableView("No saved credentials", systemImage: "key",
                                           description: Text("Add a password or SSH key to reuse it across computers."))
                }
                ForEach(library.credentials, id: \.id) { c in
                    Button { editing = c } label: {
                        HStack {
                            Image(systemName: c.kind == .sshKey ? "key.horizontal" : "person.badge.key")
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
                        Button("Delete", systemImage: "trash", role: .destructive) { pendingDelete = c }
                    }
                    .swipeActions {
                        Button("Delete", role: .destructive) { pendingDelete = c }
                    }
                }
            }
            .accessibilityIdentifier("credentialsList")
            .navigationTitle("Credentials")
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }.accessibilityIdentifier("credentialsDone")
                }
                ToolbarItem(placement: .primaryAction) {
                    Button("Add", systemImage: "plus") { adding = true }.accessibilityIdentifier("addCredential")
                }
            }
            .sheet(isPresented: $adding) { CredentialEditor(existing: nil) }
            .sheet(item: $editing) { CredentialEditor(existing: $0) }
            .confirmationDialog("Delete this credential?", isPresented: Binding(
                get: { pendingDelete != nil }, set: { if !$0 { pendingDelete = nil } }
            ), presenting: pendingDelete) { c in
                Button("Delete \(c.name)", role: .destructive) { _ = library.deleteCredential(id: c.id) }
            }
            .onAppear { library.message = nil }
        }
    }
}

extension CredentialRow: Identifiable {}

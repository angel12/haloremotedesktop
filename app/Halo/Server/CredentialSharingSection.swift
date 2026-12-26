import SwiftUI

/// "Shared with" in a credential's editor, for Managers of a shared vault (server spec §7):
/// who can read it, and an editor for the Selected members.
struct CredentialSharedWithSection: View {
    @Environment(AppStore.self) private var store
    @Environment(LibraryStore.self) private var library
    let credentialId: String
    @State private var model: CredentialSharingModel?
    @State private var initialError: String?
    @State private var editing = false

    var body: some View {
        if library.access?.role == .manager, let vault = store.vault(library.vaultId),
           let server = store.server(of: vault) {
            Section {
                if let error = initialError ?? model?.error {
                    Text(error).foregroundStyle(.red).accessibilityIdentifier("sharedWithError")
                } else if let model {
                    LabeledContent("Shared with", value: model.summary)
                        .accessibilityIdentifier("credSharedWith")
                    Button("Change…") { editing = true }
                        .disabled(!model.loaded)
                        .accessibilityIdentifier("credSharedWithEdit")
                } else {
                    ProgressView()
                }
            } header: {
                Text("Sharing")
            }
            .task {
                guard model == nil, initialError == nil else { return }
                do {
                    let members = try await server.vaultMembers(entryId: vault.id)
                    let created = CredentialSharingModel(members: members, credentialId: credentialId)
                    model = created
                    await created.load()
                } catch {
                    initialError = presentableMessage(error)
                }
            }
            .sheet(isPresented: $editing, onDismiss: { model?.discardChanges() }) {
                if let model { CredentialSharingSheet(model: model) }
            }
        }
    }
}

private struct CredentialSharingSheet: View {
    @Environment(\.dismiss) private var dismiss
    let model: CredentialSharingModel

    var body: some View {
        NavigationStack {
            Form {
                if let error = model.error {
                    Text(error).foregroundStyle(.red).accessibilityIdentifier("sharingError")
                }
                if !model.allAccess.isEmpty {
                    Section("All-access members") {
                        ForEach(model.allAccess, id: \.userId) { Text($0.username) }
                    }
                }
                Section("Selected members") {
                    if model.selectable.isEmpty {
                        Text("No member has Selected credentials. Choose Selected for someone in Members first.")
                            .font(.caption).foregroundStyle(.secondary)
                    }
                    ForEach(model.selectable, id: \.userId) { member in
                        Toggle(member.username, isOn: Binding(
                            get: { model.shared.contains(member.userId) },
                            set: { model.setShared($0, for: member.userId) }))
                        .disabled(model.saving)
                        .accessibilityIdentifier("shareWith-\(member.username)")
                    }
                }
                if model.narrows {
                    Text("Taking this credential away from someone rotates the vault's keys.")
                        .font(.caption).foregroundStyle(.secondary)
                }
            }
            .formStyle(.grouped)
            .navigationTitle("Share Credential")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.disabled(model.saving)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        Task { if await model.save() { dismiss() } }
                    }
                    .disabled(!model.changed || model.saving)
                    .accessibilityIdentifier("shareSave")
                }
            }
        }
        .interactiveDismissDisabled(model.saving)
        #if os(macOS)
        .frame(minWidth: 420, minHeight: 380)
        #endif
    }
}

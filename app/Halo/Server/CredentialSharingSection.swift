import SwiftUI

/// "Shared with" in a credential's editor, for Managers of a shared vault (server spec §7):
/// who can read it, and an editor for the Selected members.
struct CredentialSharedWithSection: View {
    @Environment(AppStore.self) private var store
    @Environment(LibraryStore.self) private var library
    let credentialId: String
    @State private var model: CredentialSharingModel?
    @State private var editing = false

    var body: some View {
        if library.access?.role == .manager, let vault = store.vault(library.vaultId),
           let server = store.server(of: vault) {
            Section {
                if let model {
                    if let error = model.error {
                        Text(error).foregroundStyle(.red).accessibilityIdentifier("sharedWithError")
                    } else {
                        LabeledContent("Shared with", value: model.summary)
                            .accessibilityIdentifier("credSharedWith")
                        Button("Change…") { editing = true }
                            .disabled(!model.loaded)
                            .accessibilityIdentifier("credSharedWithEdit")
                    }
                } else {
                    ProgressView()
                }
            } header: {
                Text("Sharing")
            }
            .task {
                guard model == nil else { return }
                do {
                    let members = try await server.vaultMembers(entryId: vault.id)
                    let created = CredentialSharingModel(members: members, credentialId: credentialId)
                    model = created
                    await created.load()
                } catch {
                    let failed = CredentialSharingModel(members: NoMembers(), credentialId: credentialId)
                    failed.error = presentableMessage(error)
                    model = failed
                }
            }
            .sheet(isPresented: $editing) {
                if let model { CredentialSharingSheet(model: model) }
            }
        }
    }
}

/// Stands in when the members object couldn't be made, so the section can show the error.
private final class NoMembers: VaultMembersProtocol, @unchecked Sendable {
    private static let refused = HaloError.Failed(kind: .locked, message: "Members are unavailable.", retryable: true)
    func add(userId: String, role: MemberRole, scope: CredentialScope) throws { throw Self.refused }
    func change(userId: String, role: MemberRole, scope: CredentialScope) throws { throw Self.refused }
    func credentialSharing(credentialId: String) throws -> [String] { throw Self.refused }
    func credentials() throws -> [CredentialChoice] { throw Self.refused }
    func leave() throws { throw Self.refused }
    func list() throws -> MembersInfo { throw Self.refused }
    func markVerified(userId: String) throws { throw Self.refused }
    func myFingerprint() -> FingerprintInfo { FingerprintInfo(digits: "", qrPayload: "") }
    func remove(userId: String) throws { throw Self.refused }
    func searchUsers(query: String) throws -> [UserCandidate] { throw Self.refused }
    func setCredentialSharing(credentialId: String, userIds: [String]) throws { throw Self.refused }
    func verifyQr(payload: String) throws -> Bool { throw Self.refused }
    func rules() throws -> [GroupRuleInfo] { throw Self.refused }
    func searchGroups(query: String) throws -> [DirectoryGroupInfo] { throw Self.refused }
    func addRule(groupDn: String, groupName: String, role: MemberRole, scope: CredentialScope) throws -> String {
        throw Self.refused
    }
    func removeRule(ruleId: String) throws { throw Self.refused }
    func history() throws -> [HistoryItem] { throw Self.refused }
    func pendingRecovers() throws -> [PendingRecoverInfo] { throw Self.refused }
    func readd(userId: String) throws { throw Self.refused }
    func recovery() throws -> VaultRecovery { throw Self.refused }
    func removeInstead(userId: String) throws { throw Self.refused }
    func setRecovery(on: Bool) throws { throw Self.refused }
    func trustNewRecoveryKey(fingerprint: String) throws { throw Self.refused }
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
                            set: { if $0 { model.shared.insert(member.userId) } else { model.shared.remove(member.userId) } }))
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
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        Task { if await model.save() { dismiss() } }
                    }
                    .disabled(!model.changed || model.saving)
                    .accessibilityIdentifier("shareSave")
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 420, minHeight: 380)
        #endif
    }
}

import SwiftUI
import UniformTypeIdentifiers

struct CredentialEditor: View {
    @Environment(LibraryStore.self) private var library
    @Environment(\.dismiss) private var dismiss
    let existing: CredentialRow?
    @State private var name = ""
    @State private var username = ""
    @State private var domain = ""
    @State private var kind = CredKindTag.password
    @State private var password = ""
    @State private var privateKey = ""
    /// An imported key file's contents: kept apart from the text field and never rendered.
    @State private var importedKey: String?
    @State private var importedFileName = ""
    @State private var keyPassphrase = ""
    /// New SSH keys: keep the passphrase in the vault so connecting doesn't ask.
    @State private var savePassphrase = true
    @State private var importing = false
    @State private var error: String?

    private var isEditing: Bool { existing != nil }

    private var form: CredentialSecretForm {
        CredentialSecretForm(kind: kind, password: password, privateKey: importedKey ?? privateKey,
                             keyPassphrase: keyPassphrase, existingKind: existing?.kind)
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Name", text: $name).accessibilityIdentifier("credName")
                    TextField("User name", text: $username)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("credUser")
                    TextField("Domain (optional)", text: $domain)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("credDomain")
                }
                Section {
                    Picker("Type", selection: $kind) {
                        Text("Password").tag(CredKindTag.password)
                        Text("SSH key").tag(CredKindTag.sshKey)
                    }
                    .accessibilityIdentifier("credKind")
                    let keep = form.keepsStoredSecret
                    if kind == .password {
                        SecureField(keep ? "New password (leave blank to keep)" : "Password", text: $password)
                            .accessibilityIdentifier("credPassword")
                    } else {
                        if importedKey != nil {
                            HStack {
                                Label("Imported \(importedFileName)", systemImage: "doc.badge.checkmark")
                                Spacer()
                                Button("Clear") {
                                    importedKey = nil
                                    importedFileName = ""
                                }
                                .accessibilityIdentifier("credKeyClear")
                            }
                            .accessibilityIdentifier("credKeyImported")
                        } else {
                            TextField(keep ? "New private key (leave blank to keep)" : "Private key",
                                      text: $privateKey, axis: .vertical)
                                .font(.system(.footnote, design: .monospaced))
                                .lineLimit(4...10)
                                .autocorrectionDisabled()
                                .accessibilityIdentifier("credKey")
                            Button("Import Key File…", systemImage: "doc") { importing = true }
                        }
                        SecureField("Key passphrase (optional)", text: $keyPassphrase)
                            .accessibilityIdentifier("credKeyPassphrase")
                        if !isEditing && !keyPassphrase.isEmpty {
                            Toggle("Save passphrase", isOn: $savePassphrase)
                                .accessibilityIdentifier("credSavePassphrase")
                        }
                    }
                } footer: {
                    Text("Secrets are stored in your encrypted vault and can't be shown again.")
                }
                if let existing, existing.kind == .sshKey, kind == .sshKey {
                    PublicKeySection(credentialId: existing.id)
                }
                if let existing {
                    Section("Used by") {
                        let users = library.credentialUsage(existing.id)
                        if users.isEmpty {
                            Text("Not used").foregroundStyle(.secondary)
                        }
                        ForEach(users, id: \.row.id) { user in
                            Text(user.inTrash ? "\(user.row.name) (in Trash)" : user.row.name)
                        }
                    }
                    .accessibilityIdentifier("credUsedBy")
                }
                if let error { Text(error).foregroundStyle(.red) }
            }
            .formStyle(.grouped)
            .navigationTitle(isEditing ? "Edit Credential" : "New Credential")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save", action: save)
                        .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
                        .accessibilityIdentifier("credSave")
                }
            }
            .fileImporter(isPresented: $importing, allowedContentTypes: [.item]) { result in
                switch result {
                case .success(let url): importKey(from: url)
                case .failure(let failure): error = presentableMessage(failure)
                }
            }
            .onAppear(perform: load)
        }
        .sheetScopedMessage()
    }

    private func load() {
        guard let existing else { return }
        name = existing.name
        username = existing.username
        domain = existing.domain ?? ""
        kind = existing.kind
    }

    private func importKey(from url: URL) {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        if let text = try? String(contentsOf: url, encoding: .utf8),
           !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            importedKey = text
            importedFileName = url.lastPathComponent
            error = nil
        } else {
            error = "That file couldn't be read as a key."
        }
    }

    private func save() {
        let secret: SecretInput?
        switch form.validate() {
        case .ok(let checked): secret = checked
        case .invalid(let message):
            error = message
            return
        }
        let ok: Bool
        if let existing {
            ok = library.updateCredential(id: existing.id, update: CredentialUpdate(
                name: name, username: username,
                domain: domain.isEmpty ? nil : domain, clearDomain: domain.isEmpty,
                secret: secret))
        } else if case .sshKey(let key, let passphrase)? = secret {
            // New keys go through the key importer, which checks the key and its passphrase.
            ok = library.importSshKey(name: name, username: username, key: key, passphrase: passphrase,
                                      savePassphrase: savePassphrase) != nil
        } else {
            guard let secret else { return }
            ok = library.createCredential(CredentialInput(
                name: name, username: username, domain: domain.isEmpty ? nil : domain, secret: secret))
        }
        if ok {
            password = ""
            privateKey = ""
            importedKey = nil
            keyPassphrase = ""
            dismiss()
        } else {
            error = library.message
        }
    }
}

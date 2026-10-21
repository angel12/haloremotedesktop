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
    @State private var keyPassphrase = ""
    @State private var importing = false
    @State private var error: String?

    private var isEditing: Bool { existing != nil }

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
                    if kind == .password {
                        SecureField(isEditing ? "New password (leave blank to keep)" : "Password", text: $password)
                            .accessibilityIdentifier("credPassword")
                    } else {
                        TextField(isEditing ? "New private key (leave blank to keep)" : "Private key",
                                  text: $privateKey, axis: .vertical)
                            .font(.system(.footnote, design: .monospaced))
                            .lineLimit(4...10)
                            .autocorrectionDisabled()
                            .accessibilityIdentifier("credKey")
                        Button("Import Key File…", systemImage: "doc") { importing = true }
                        SecureField("Key passphrase (optional)", text: $keyPassphrase)
                            .accessibilityIdentifier("credKeyPassphrase")
                    }
                } footer: {
                    Text("Secrets are stored in your encrypted vault and can't be shown again.")
                }
                if let existing {
                    Section("Used by") {
                        let users = library.credentialUsers(existing.id)
                        if users.isEmpty {
                            Text("Not used").foregroundStyle(.secondary)
                        }
                        ForEach(users, id: \.id) { node in
                            Text(node.deleted ? "\(node.name) (in Trash)" : node.name)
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
            .fileImporter(isPresented: $importing, allowedContentTypes: [.data, .text, .item]) { result in
                guard case .success(let url) = result else { return }
                let scoped = url.startAccessingSecurityScopedResource()
                defer { if scoped { url.stopAccessingSecurityScopedResource() } }
                if let text = try? String(contentsOf: url, encoding: .utf8) {
                    privateKey = text
                } else {
                    error = "That file couldn't be read as a key."
                }
            }
            .onAppear(perform: load)
        }
    }

    private func load() {
        guard let existing else { return }
        name = existing.name
        username = existing.username
        domain = existing.domain ?? ""
        kind = existing.kind
    }

    private var secret: SecretInput? {
        switch kind {
        case .password:
            return password.isEmpty ? nil : .password(password: password)
        case .sshKey:
            return privateKey.isEmpty ? nil : .sshKey(privateKey: privateKey,
                                                     passphrase: keyPassphrase.isEmpty ? nil : keyPassphrase)
        }
    }

    private func save() {
        let ok: Bool
        if let existing {
            ok = library.updateCredential(id: existing.id, update: CredentialUpdate(
                name: name, username: username,
                domain: domain.isEmpty ? nil : domain, clearDomain: domain.isEmpty,
                secret: secret))
        } else {
            guard let secret else {
                error = kind == .password ? "Enter a password." : "Paste or import a private key."
                return
            }
            ok = library.createCredential(CredentialInput(
                name: name, username: username, domain: domain.isEmpty ? nil : domain, secret: secret))
        }
        if ok {
            password = ""
            privateKey = ""
            keyPassphrase = ""
            dismiss()
        } else {
            error = library.message
        }
    }
}

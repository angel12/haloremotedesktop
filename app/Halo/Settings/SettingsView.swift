import SwiftUI

struct SettingsView: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    @State private var autoLock = 300
    /// The vault the passphrase, diagnostics and backup sections act on.
    @State private var vaultId: String?
    @State private var quarantineURL: URL?
    @State private var diagnosticsURL: URL?
    @State private var error: String?
    @State private var membersOf: VaultStore?
    @AppStorage(SessionStore.confirmCloseKey) private var confirmClose = true

    private var vault: VaultStore? { store.vault(vaultId) }
    private var vaultUnlocked: Bool { vault?.phase == .unlocked }

    var body: some View {
        NavigationStack {
            Form {
                Section("Security") {
                    Picker("Auto-lock", selection: $autoLock) {
                        ForEach(AutoLock.choices.filter(isAvailable), id: \.self) { Text(label(for: $0)).tag($0) }
                    }
                    .accessibilityIdentifier("autoLockPicker")
                }
                Section(store.vaults.count > 1 ? "Vault" : "Passphrase") {
                    if store.vaults.count > 1 {
                        Picker("Vault", selection: $vaultId) {
                            ForEach(store.vaults.filter { $0.core != nil }) { Text($0.name).tag(Optional($0.id)) }
                        }
                        .accessibilityIdentifier("settingsVaultPicker")
                    }
                    if let server = store.server(of: vault) {
                        // No passphrase of its own: the account's key pair opens it.
                        Text("\(vault?.name ?? "This vault") opens with your Halo passphrase for \(server.host).")
                            .foregroundStyle(.secondary)
                        // Also in the vault header's menu; a header's menu is hard to reach on iPhone.
                        if let vault, vaultUnlocked {
                            Button("Members…", systemImage: "person.2") { membersOf = vault }
                                .accessibilityIdentifier("settingsMembers")
                        }
                    } else {
                        NavigationLink("Change Passphrase") { ChangePassphraseView(vaultId: vaultId) }
                            .disabled(!vaultUnlocked)
                            .accessibilityIdentifier("changePassphrase")
                        NavigationLink("Regenerate Recovery Key") { RegenerateRecoveryView(vaultId: vaultId) }
                            .disabled(!vaultUnlocked)
                            .accessibilityIdentifier("regenerateRecovery")
                    }
                }
                if let sync = store.sync {
                    SyncSettingsSection(sync: sync)
                } else {
                    NoICloudVaultSection()
                }
                if !store.servers.isEmpty {
                    Section("Servers") {
                        ForEach(store.servers) { server in
                            NavigationLink {
                                ServerAccountView(server: server)
                            } label: {
                                LabeledContent(server.host, value: server.username)
                            }
                            .accessibilityIdentifier("serverAccount-\(server.host)")
                        }
                    }
                }
                Section("Sessions") {
                    Toggle("Confirm before closing a connected tab", isOn: $confirmClose)
                        .accessibilityIdentifier("confirmCloseToggle")
                }
                Section("Diagnostics") {
                    LabeledContent("Unreadable items", value: "\(vault?.status.quarantined ?? 0)")
                    if let quarantineURL {
                        ShareLink("Share unreadable items", item: quarantineURL)
                    } else {
                        Button("Export Unreadable Items…") {
                            run { quarantineURL = try store.exportQuarantine(vault: vaultId) }
                        }
                            .disabled((vault?.status.quarantined ?? 0) == 0)
                            .accessibilityIdentifier("exportQuarantine")
                    }
                    if let diagnosticsURL {
                        ShareLink("Share diagnostics", item: diagnosticsURL)
                    } else {
                        Button("Export Diagnostics…") { run { diagnosticsURL = try store.diagnosticsReport() } }
                            .accessibilityIdentifier("exportDiagnostics")
                    }
                }
                BackupSection(vaultId: vaultId)
                if let error { Text(error).foregroundStyle(.red) }
            }
            .formStyle(.grouped)
            .navigationTitle("Settings")
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                        // A new Recovery Key must be confirmed before Settings closes.
                        .disabled(store.recoveryKeyGateShown)
                        .accessibilityIdentifier("settingsDone")
                }
            }
            .onAppear {
                autoLock = store.autoLock.timeoutSeconds
                vaultId = store.settingsVaultId ?? store.focusedVault?.id ?? store.vaults.first?.id
                store.settingsVaultId = nil
            }
            .sheet(item: $membersOf) { vault in
                if let server = store.server(of: vault) { MembersSheet(vault: vault, server: server) }
            }
            .onChange(of: vaultId) { quarantineURL = nil }
            .onChange(of: autoLock) { _, new in store.autoLock.timeoutSeconds = new }
        }
    }

    private func isAvailable(_ seconds: Int) -> Bool {
        #if os(iOS)
        return seconds != AutoLock.never
        #else
        return true
        #endif
    }

    private func label(for seconds: Int) -> String {
        switch seconds {
        case AutoLock.never: "Never"
        case 0: "Immediately"
        case 60: "After 1 minute"
        case 3600: "After 1 hour"
        default: "After \(seconds / 60) minutes"
        }
    }

    private func run(_ body: () throws -> Void) {
        do { try body(); error = nil } catch { self.error = presentableMessage(error) }
    }
}

/// A button that runs a slow async action, shows a spinner while it runs and reports a
/// failure through `error`, leaving the surrounding form editable so the user can retry.
struct AsyncActionButton: View {
    let title: String
    let identifier: String
    var disabled = false
    @Binding var error: String?
    let action: () async throws -> Void
    @State private var working = false

    var body: some View {
        Button {
            Task {
                working = true
                error = nil
                defer { working = false }
                do { try await action() } catch { self.error = presentableMessage(error) }
            }
        } label: {
            if working { ProgressView() } else { Text(title) }
        }
        .disabled(disabled || working)
        .accessibilityIdentifier(identifier)
    }
}

struct ChangePassphraseView: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    var vaultId: String?
    @State private var old = ""
    @State private var new = ""
    @State private var confirm = ""
    @State private var useRecoveryKey = false
    @State private var error: String?

    var body: some View {
        Form {
            Toggle("I forgot it: use my Recovery Key", isOn: $useRecoveryKey)
                .onChange(of: useRecoveryKey) { old = "" }
                .accessibilityIdentifier("useRecoveryForPassphrase")
            if useRecoveryKey {
                TextField("Recovery Key", text: $old)
                    .font(.system(.body, design: .monospaced))
                    .autocorrectionDisabled()
                    #if os(iOS)
                    .textInputAutocapitalization(.never)
                    #endif
                    .accessibilityIdentifier("recoveryForPassphrase")
            } else {
                SecureField("Current passphrase", text: $old).accessibilityIdentifier("oldPassphrase")
            }
            SecureField("New passphrase", text: $new).accessibilityIdentifier("newPassphrase")
            SecureField("Confirm new passphrase", text: $confirm).accessibilityIdentifier("confirmNewPassphrase")
            if !confirm.isEmpty && new != confirm { Text("The new passphrases don't match.").foregroundStyle(.red) }
            if let error { Text(error).foregroundStyle(.red) }
            AsyncActionButton(
                title: "Change Passphrase",
                identifier: "savePassphrase",
                disabled: old.isEmpty || new.isEmpty || new != confirm,
                error: $error
            ) {
                if useRecoveryKey {
                    try await store.resetPassphrase(recoveryCode: old, new: new, vault: vaultId)
                } else {
                    try await store.changePassphrase(old: old, new: new, vault: vaultId)
                }
                dismiss()
            }
        }
        .formStyle(.grouped)
        .navigationTitle("Change Passphrase")
    }
}

struct RegenerateRecoveryView: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    var vaultId: String?
    @State private var passphrase = ""
    @State private var code: String?
    @State private var error: String?

    var body: some View {
        if let code {
            // The same gate as setup: no way back until the last group is re-typed.
            ScrollView {
                RecoveryKeyConfirmation(
                    code: code,
                    intro: "Your old Recovery Key no longer works. Save this one now: Halo can't show it again.",
                    codeIdentifier: "newRecoveryCode"
                ) {
                    store.recoveryKeyGateShown = false
                    self.code = nil
                    dismiss()
                }
                .frame(maxWidth: .infinity)
            }
            .navigationTitle("Recovery Key")
            .navigationBarBackButtonHidden(true)
            .interactiveDismissDisabled(true)
            .onAppear { store.raiseRecoveryKeyGate() }
            .onDisappear { store.recoveryKeyGateShown = false }
        } else {
            form
        }
    }

    private var form: some View {
        Form {
            Section {
                SecureField("Passphrase", text: $passphrase).accessibilityIdentifier("regeneratePassphrase")
                AsyncActionButton(
                    title: "Create New Recovery Key",
                    identifier: "regenerateSubmit",
                    disabled: passphrase.isEmpty,
                    error: $error
                ) {
                    // The store holds the gate up for the whole call; nil means the vault
                    // locked meanwhile, so there is nothing to show.
                    guard let newCode = try await store.regenerateRecoveryKeyBehindGate(passphrase: passphrase,
                                                                                         vault: vaultId)
                    else { return }
                    passphrase = ""
                    code = newCode
                }
            } footer: {
                Text("This replaces your current Recovery Key.")
            }
            if let error { Text(error).foregroundStyle(.red) }
        }
        .formStyle(.grouped)
        .navigationTitle("Recovery Key")
        // Gate up with no code yet means a regenerate is running: leaving now would lose
        // the new key.
        .navigationBarBackButtonHidden(store.recoveryKeyGateShown)
        .interactiveDismissDisabled(store.recoveryKeyGateShown)
    }
}

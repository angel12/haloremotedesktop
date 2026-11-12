import SwiftUI

/// Server Account… from a server vault's header.
struct ServerAccountSheet: View {
    @Environment(\.dismiss) private var dismiss
    let server: ServerStore

    var body: some View {
        NavigationStack {
            ServerAccountView(server: server)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done") { dismiss() }.accessibilityIdentifier("serverAccountDone")
                    }
                }
        }
        #if os(macOS)
        .frame(minWidth: 460, minHeight: 520)
        #endif
    }
}

/// Server Account (server spec §5.2), in its sheet or Settings: the account, this device's
/// name, the password and Halo passphrase, signing this device out (its vaults lock; local
/// copies stay, and can be removed) and removing the account once none of its vaults are here.
struct ServerAccountView: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let server: ServerStore
    @State private var deviceName = DeviceIdentity.name
    @State private var error: String?
    @State private var notice: String?
    @State private var confirmingSignOut = false
    @State private var confirmingRemoveCopies = false
    @State private var settingNewPassphrase = false
    @State private var newRecoveryCode: String?

    private var localVaults: [VaultStore] { store.vaults.filter { $0.serverAccountId == server.id } }

    /// Changes made here that the local copies would take with them (nil: can't tell).
    private var unsentToServer: Int? {
        let counts = localVaults.map(\.unsentToServer)
        return counts.contains(nil) ? nil : counts.compactMap { $0 }.reduce(0, +)
    }

    /// Open recovery requests plus Recovery admins waiting for the key.
    private var recoveryBadge: UInt32 { server.recoveryRequestCount + server.recovery.waitingHolderCount }

    /// Biometrics first, then the passphrase sheet.
    private func askForNewPassphrase() {
        Task {
            guard await store.confirmItsYou(server, reason: "Set a new Halo passphrase") else { return }
            settingNewPassphrase = true
        }
    }

    var body: some View {
        Form {
            Section("Account") {
                LabeledContent("Server", value: server.url)
                LabeledContent("Username", value: server.username)
                if let summary = ServerStatusSummary(server.isSignedOut ? .signedOut : server.status) {
                    LabeledContent("Status") {
                        Label(summary.title, systemImage: summary.symbol).foregroundStyle(summary.tone.color)
                    }
                    .accessibilityIdentifier("serverAccountStatus")
                }
                if server.info.plainHttp {
                    Text(ServerAddress.plainHttpWarning).font(.footnote).foregroundStyle(.orange)
                }
            }
            if server.isSignedOut {
                Section {
                    Button("Sign In Again…") {
                        dismiss()
                        store.serverSignIn = ServerSignInRequest(purpose: .signInAgain(accountId: server.id))
                    }
                    .accessibilityIdentifier("accountSignInAgain")
                }
            } else {
                Section {
                    TextField("Device name", text: $deviceName)
                        .accessibilityIdentifier("deviceName")
                    AsyncActionButton(title: "Rename Device", identifier: "renameDevice",
                                      disabled: deviceName.trimmingCharacters(in: .whitespaces).isEmpty,
                                      error: $error) {
                        try await store.renameDevice(server, to: deviceName)
                        notice = "This device is now \u{201C}\(deviceName.trimmingCharacters(in: .whitespaces))\u{201D} on \(server.host)."
                    }
                } header: {
                    Text("This Device")
                } footer: {
                    Text("How this device appears in the server's web admin.")
                }
                Section {
                    if server.info.source == .directory {
                        Text("Signed in with your organisation\u{2019}s directory account.")
                            .accessibilityIdentifier("server.account.directoryNote")
                    } else {
                        NavigationLink("Change Password") { ChangeServerPasswordView(server: server) }
                            .accessibilityIdentifier("changeServerPassword")
                    }
                    NavigationLink("Change Halo Passphrase") { ChangeHaloPassphraseView(server: server) }
                        .disabled(!server.keyPairUnlocked)
                        .accessibilityIdentifier("changeHaloPassphrase")
                    if server.keyPairUnlocked {
                        Button("Set New Passphrase\u{2026}") { askForNewPassphrase() }
                            .accessibilityIdentifier("setNewPassphrase")
                        AsyncActionButton(title: "New Recovery Key\u{2026}", identifier: "newRecoveryKey",
                                          error: $error) {
                            newRecoveryCode = try await store.newRecoveryKey(server)
                        }
                    }
                } header: {
                    Text("Security")
                } footer: {
                    if server.keyPairUnlocked {
                        Text("A new passphrase doesn't need the old one. A new Recovery Key replaces the old one, which stops working.")
                    }
                }
                Section {
                    NavigationLink("Account Activity") { AccountActivityView(server: server) }
                        .accessibilityIdentifier("accountActivity")
                    NavigationLink {
                        RecoveryView(server: server)
                    } label: {
                        HStack {
                            Text("Recovery")
                            Spacer()
                            if recoveryBadge > 0 {
                                Text("\(recoveryBadge)")
                                    .font(.caption.bold()).foregroundStyle(.white)
                                    .padding(.horizontal, 7).padding(.vertical, 2)
                                    .background(.red, in: Capsule())
                                    .accessibilityLabel("\(recoveryBadge) waiting")
                                    .accessibilityIdentifier("serverRecoveryBadge")
                            }
                        }
                    }
                    .accessibilityIdentifier("serverRecovery")
                }
                Section {
                    Button("Sign Out of This Device…", role: .destructive) { confirmingSignOut = true }
                        .accessibilityIdentifier("serverSignOut")
                } footer: {
                    Text("\(server.host)'s vaults lock on this device. Their local copies stay until you remove them.")
                }
            }
            if server.isSignedOut, !localVaults.isEmpty {
                Section {
                    Button("Remove Local Copies…", role: .destructive) { confirmingRemoveCopies = true }
                        .accessibilityIdentifier("removeLocalCopies")
                } footer: {
                    Text("Deletes this device's copies of \(localVaults.map(\.name).formatted()). Changes not yet sent to \(server.host) are lost.")
                }
            }
            if localVaults.isEmpty {
                Section {
                    AsyncActionButton(title: "Remove Account", identifier: "removeServerAccount", error: $error) {
                        try await store.removeServerAccount(server)
                        dismiss()
                    }
                } footer: {
                    Text("Forgets \(server.host) on this device.")
                }
            }
            if !server.recovery.regrantRefusals.isEmpty {
                // Refused re-grants of vaults that aren't on this device (recoveryRegrantRefused).
                Section("Recovery") {
                    ForEach(server.recovery.regrantRefusals, id: \.self) { refusal in
                        HStack(alignment: .top) {
                            VStack(alignment: .leading, spacing: 4) {
                                Label("Couldn't recover a member's access to vault \(ServerVaultRow.shortId(refusal.vaultId))",
                                      systemImage: "exclamationmark.circle")
                                    .foregroundStyle(.orange)
                                Text(refusal.message).font(.caption).foregroundStyle(.secondary)
                            }
                            Spacer()
                            Button("Dismiss", systemImage: "xmark") { server.dismiss(refusal) }
                                .labelStyle(.iconOnly)
                                .buttonStyle(.borderless)
                        }
                        .accessibilityElement(children: .contain)
                        .accessibilityIdentifier("regrantRefused-\(ServerVaultRow.shortId(refusal.vaultId))")
                    }
                }
            }
            if let notice {
                Text(notice).accessibilityIdentifier("serverAccountNotice")
            }
            if let error {
                Text(error).foregroundStyle(.red).accessibilityIdentifier("serverAccountError")
            }
        }
        .formStyle(.grouped)
        .navigationTitle(server.host)
        .sheet(isPresented: $settingNewPassphrase) {
            NavigationStack { SetNewPassphraseView(server: server) { notice = $0 } }
                #if os(macOS)
                .frame(minWidth: 420, minHeight: 320)
                #endif
        }
        .sheet(isPresented: Binding(get: { newRecoveryCode != nil }, set: { if !$0 { newRecoveryCode = nil } })) {
            if let code = newRecoveryCode {
                ScrollView {
                    RecoveryKeyConfirmation(
                        code: code,
                        intro: "Your old Recovery Key no longer works. Save this one now: Halo can't show it again.",
                        codeIdentifier: "newRecoveryCode"
                    ) { newRecoveryCode = nil }
                    .frame(maxWidth: .infinity)
                }
                .interactiveDismissDisabled(true)
                #if os(macOS)
                .frame(minWidth: 460, minHeight: 420)
                #endif
            }
        }
        .confirmationDialog("Sign out of \(server.host)?", isPresented: $confirmingSignOut,
                            titleVisibility: .visible) {
            Button("Sign Out", role: .destructive) {
                Task {
                    let revoked = await store.signOutOfServer(server)
                    notice = AppStore.signOutNotice(host: server.host, revoked: revoked)
                }
            }
            .accessibilityIdentifier("confirmServerSignOut")
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Its vaults lock here and stop syncing. Their local copies stay, with any changes not yet sent.")
        }
        .confirmationDialog("Remove local copies?", isPresented: $confirmingRemoveCopies,
                            titleVisibility: .visible) {
            Button("Remove", role: .destructive) {
                Task { await store.removeLocalCopies(of: server) }
            }
            .accessibilityIdentifier("confirmRemoveLocalCopies")
            Button("Cancel", role: .cancel) {}
        } message: {
            Text(["The vaults stay on \(server.host); sign in again to add them back.",
                  RemovalCheck.unsentWarning(unsentToServer, reaching: server.host)]
                .compactMap { $0 }.joined(separator: " "))
        }
    }
}

/// Change Password: the current one, the new one twice, and a fresh code.
struct ChangeServerPasswordView: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let server: ServerStore
    @State private var current = ""
    @State private var new = ""
    @State private var confirmation = ""
    @State private var code = ""
    @State private var error: String?

    private var ready: Bool {
        !current.isEmpty && !new.isEmpty && new == confirmation && code.count >= 6
    }

    var body: some View {
        Form {
            Section {
                SecureField("Current password", text: $current).accessibilityIdentifier("currentServerPassword")
                SecureField("New password", text: $new).accessibilityIdentifier("newServerPassword")
                SecureField("Confirm new password", text: $confirmation).accessibilityIdentifier("confirmServerPassword")
                TextField("Code from your authenticator app", text: $code)
                    .textContentType(.oneTimeCode)
                    #if os(iOS)
                    .keyboardType(.numberPad)
                    #endif
                    .accessibilityIdentifier("serverPasswordCode")
            } footer: {
                if !confirmation.isEmpty && new != confirmation {
                    Text("The passwords don't match.")
                } else {
                    Text("Your password signs you in to \(server.host); it doesn't unlock your vaults.")
                }
            }
            AsyncActionButton(title: "Change Password", identifier: "submitServerPassword",
                              disabled: !ready, error: $error) {
                try await store.changeServerPassword(server, current: current, new: new, totp: code)
                dismiss()
            }
            if let error { Text(error).foregroundStyle(.red) }
        }
        .formStyle(.grouped)
        .navigationTitle("Change Password")
    }
}

/// Change Halo Passphrase: re-wraps the key pair on the server; vaults are unchanged.
struct ChangeHaloPassphraseView: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let server: ServerStore
    @State private var old = ""
    @State private var new = ""
    @State private var confirmation = ""
    @State private var error: String?

    var body: some View {
        Form {
            Section {
                SecureField("Current Halo passphrase", text: $old).accessibilityIdentifier("oldHaloPassphrase")
                SecureField("New Halo passphrase", text: $new).accessibilityIdentifier("newHaloPassphrase")
                SecureField("Confirm new Halo passphrase", text: $confirmation)
                    .accessibilityIdentifier("confirmHaloPassphrase")
            } footer: {
                if !new.isEmpty && new.count < 12 {
                    Text("Longer is stronger: use at least 12 characters or a few unrelated words.")
                } else if !confirmation.isEmpty && new != confirmation {
                    Text("The passphrases don't match.")
                } else {
                    Text("Every device signed in to \(server.host) uses the new passphrase. Your Recovery Key still works.")
                }
            }
            AsyncActionButton(title: "Change Passphrase", identifier: "submitHaloPassphrase",
                              disabled: old.isEmpty || new.isEmpty || new != confirmation, error: $error) {
                try await store.changeHaloPassphrase(server, old: old, new: new)
                dismiss()
            }
            if let error { Text(error).foregroundStyle(.red) }
        }
        .formStyle(.grouped)
        .navigationTitle("Change Halo Passphrase")
    }
}

/// Set New Passphrase: the new one twice (the old one isn't needed; the key pair is unlocked).
struct SetNewPassphraseView: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let server: ServerStore
    let done: (String) -> Void
    @State private var new = ""
    @State private var confirmation = ""
    @State private var error: String?

    var body: some View {
        Form {
            Section {
                SecureField("New Halo passphrase", text: $new).accessibilityIdentifier("setNewPassphraseField")
                SecureField("Confirm new Halo passphrase", text: $confirmation)
                    .accessibilityIdentifier("setNewPassphraseConfirm")
            } footer: {
                if !new.isEmpty && new.count < 12 {
                    Text("Longer is stronger: use at least 12 characters or a few unrelated words.")
                } else if !confirmation.isEmpty && new != confirmation {
                    Text("The passphrases don't match.")
                } else {
                    Text("Every device signed in to \(server.host) uses the new passphrase. Your Recovery Key still works.")
                }
            }
            AsyncActionButton(title: "Set Passphrase", identifier: "submitSetNewPassphrase",
                              disabled: new.isEmpty || new != confirmation, error: $error) {
                try await store.setNewPassphrase(server, passphrase: new)
                done("Your Halo passphrase is changed.")
                dismiss()
            }
            if let error { Text(error).foregroundStyle(.red) }
        }
        .formStyle(.grouped)
        .navigationTitle("New Passphrase")
        .toolbar {
            ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
        }
    }
}

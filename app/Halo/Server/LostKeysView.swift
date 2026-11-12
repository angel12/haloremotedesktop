import SwiftUI

/// "I lost my passphrase and Recovery Key…" (recovery spec §5.2 step 2): what comes back and
/// what is lost, then the account's username typed to confirm.
struct LostKeysExplanationStep: View {
    let model: LostKeysModel
    let host: String
    let onCancel: () -> Void
    let onContinue: () -> Void
    @State private var typed = ""

    private var matches: Bool { model.usernameMatches(typed) }

    var body: some View {
        Form {
            Section {
                Text("Halo makes you a new key pair and asks a Recovery admin on \(host) to approve it.")
                Label("Vaults recoverable by admins come back after approval.", systemImage: "checkmark.circle")
                Label("Other shared vaults come back when a Manager re-adds you.", systemImage: "person.badge.plus")
                Label("Saved sign-ins, and vaults with recovery off where nobody else is a Manager, are lost.",
                      systemImage: "xmark.circle")
            } header: {
                Text("Lost your passphrase and Recovery Key")
            }
            .accessibilityIdentifier("lostKeysExplanation")
            Section {
                TextField("Username", text: $typed)
                    .autocorrectionDisabled()
                    #if os(iOS)
                    .textInputAutocapitalization(.never)
                    #endif
                    .onSubmit { if matches { onContinue() } }
                    .accessibilityIdentifier("lostKeysUsername")
            } header: {
                Text("Type your username to confirm")
            } footer: {
                if !typed.trimmingCharacters(in: .whitespaces).isEmpty && !matches {
                    Text("That isn't the username of this account.").foregroundStyle(.red)
                }
            }
            Section {
                Button("Continue", action: onContinue)
                    .disabled(!matches)
                    .accessibilityIdentifier("lostKeysContinue")
                Button("Cancel", role: .cancel, action: onCancel)
            }
        }
        .formStyle(.grouped)
    }
}

/// The new Halo passphrase for the requested key pair (the new-vault screen's fields).
struct LostKeysPassphraseStep: View {
    @Environment(AppStore.self) private var store
    let model: LostKeysModel
    let host: String
    let onCancel: () -> Void
    let onDone: (LostKeysModel.RequestOutcome) -> Void

    var body: some View {
        CreateVaultFlow(
            onCancel: onCancel,
            onCreate: { _, passphrase in
                guard let outcome = await store.whileBusy({ await model.request(passphrase: passphrase) }),
                      outcome != .failed else { return }
                onDone(outcome)
            },
            heading: "Choose a new Halo passphrase",
            explanation: "It unlocks your vaults on \(host) once a Recovery admin approves your request.",
            createTitle: "Ask for Recovery",
            busyTitle: "Asking for recovery…",
            error: model.error
        )
    }
}

/// Waiting for a Recovery admin (spec §5.2 step 5): the request's state, each vault as it comes
/// back, Cancel Request while open, and Ask Again once denied or expired.
struct RecoveryWaitingView: View {
    @Environment(AppStore.self) private var store
    let model: LostKeysModel
    let server: ServerStore
    /// Approved and unlocked: on to the vaults.
    let onContinue: () -> Void
    /// Approved but the key pair is locked here: the new passphrase unlocks it.
    let onUnlock: () -> Void
    let onAskAgain: () -> Void
    let onCancelled: () -> Void
    let onClose: () -> Void
    /// The new private key couldn't be saved: the new passphrase must unlock the key pair.
    let onKeyNotSaved: () -> Void
    @State private var confirmingCancel = false

    var body: some View {
        Form {
            Section {
                HStack(spacing: 12) {
                    if model.phase == .open || model.phase == .loading { ProgressView() }
                    Text(model.headline)
                        .font(.headline)
                        .accessibilityIdentifier("recoveryRequestState")
                }
                if let detail = model.detail {
                    Text(detail).foregroundStyle(.secondary)
                }
            }
            if let line = model.fingerprintLine {
                Section {
                    Text(line)
                        .font(.system(.body, design: .monospaced))
                        .accessibilityIdentifier("recoveryFingerprint")
                } footer: {
                    Text("The Recovery admin compares it with you before approving.")
                }
            }
            let rows = model.rows { store.vault($0)?.name }
            if !rows.isEmpty {
                Section("Vaults") {
                    ForEach(rows) { row in
                        HStack {
                            Image(systemName: row.recovered ? "checkmark.circle.fill" : "clock")
                                .foregroundStyle(row.recovered ? Color.green : Color.secondary)
                            VStack(alignment: .leading) {
                                Text(row.name)
                                Text(row.status).font(.caption).foregroundStyle(.secondary)
                            }
                        }
                        .accessibilityElement(children: .combine)
                        .accessibilityIdentifier("recoveryVault-\(row.shortId)")
                    }
                }
            }
            if let error = model.error {
                Text(error)
                    .foregroundStyle(.red)
                    .accessibilityIdentifier("serverError")
            }
            Section {
                if model.phase == .approved {
                    Button("Continue", action: server.keyPairUnlocked ? onContinue : onUnlock)
                        .accessibilityIdentifier("recoveryContinue")
                }
                if model.canAskAgain {
                    Button("Ask Again", action: onAskAgain)
                        .accessibilityIdentifier("askAgain")
                }
                if model.canCancel {
                    Button("Cancel Request", role: .destructive) { confirmingCancel = true }
                        .disabled(model.working)
                        .accessibilityIdentifier("cancelRecoveryRequest")
                }
                Button("Check Again") { Task { await model.refresh() } }
                    .disabled(model.working)
                    .accessibilityIdentifier("refreshRecoveryRequest")
                Button("Close", action: onClose)
                    .accessibilityIdentifier("recoveryWaitingClose")
            }
        }
        .formStyle(.grouped)
        .confirmationDialog("Cancel your recovery request?", isPresented: $confirmingCancel, titleVisibility: .visible) {
            Button("Cancel Request", role: .destructive) {
                Task { if await model.cancel() { onCancelled() } }
            }
            .accessibilityIdentifier("confirmCancelRecoveryRequest")
            Button("Keep Waiting", role: .cancel) {}
        } message: {
            Text("Do this if your passphrase turned up. You can ask again later.")
        }
        .task { await model.refresh() }
        // While it waits: the listener's state changes, an unlock here, and a slow poll for
        // vaults that come back one by one.
        .onChange(of: server.recoveryRequestState) { _, _ in Task { await model.refresh() } }
        .onChange(of: server.keyPairUnlocked) { _, _ in Task { await model.refresh() } }
        .onChange(of: model.keyNotSaved) { _, notSaved in if notSaved { onKeyNotSaved() } }
        .task(id: model.phase) {
            guard model.phase == .open || model.phase == .approved else { return }
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(30))
                guard !Task.isCancelled else { return }
                await model.refresh()
            }
        }
    }
}

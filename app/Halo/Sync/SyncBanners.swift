import SwiftUI

/// Sidebar banners for a paused sync, each with the action that resolves it.
/// The action sits under the text, so it stays visible on an iPhone.
struct SyncBanners: View {
    let sync: SyncController
    let choose: () -> Void

    var body: some View {
        if case .paused(let reason) = sync.status?.phase {
            VStack(alignment: .leading, spacing: 6) {
                let summary = SyncSummary(status: sync.status, available: true, working: false, lastError: nil)
                Label(summary.title, systemImage: summary.symbol)
                    .foregroundStyle(summary.tone.color)
                SyncPausedAction(sync: sync, reason: reason, choose: choose)
            }
            .disabled(sync.working)
            .accessibilityIdentifier("syncBanner")
        }
    }
}

/// The button that resolves a pause, shared by the banner and Settings.
struct SyncPausedAction: View {
    let sync: SyncController
    let reason: PauseReason
    let choose: () -> Void

    var body: some View {
        switch reason {
        case .accountChanged:
            Button("Sync with This Account") { Task { await sync.useThisAccount() } }
        case .differentVault:
            Button("Choose What to Do…", action: choose)
                .accessibilityIdentifier("chooseVault")
        case .zoneDeleted:
            Button("Upload Again") { Task { await sync.uploadAgain() } }
        case .noAccount, .headerUnverified:
            EmptyView()
        }
    }
}

/// iCloud holds a different vault than this device (spec §5): keep this one
/// here only, switch to iCloud's, or copy this device's items into iCloud's.
struct TwoVaultsSheet: View {
    let sync: SyncController
    @Environment(\.dismiss) private var dismiss
    @State private var copying = false
    @State private var secret = ""
    @State private var useRecoveryKey = false
    @State private var error: String?
    @State private var confirmingReplace = false

    private func finish() {
        if sync.lastError == nil { dismiss() }
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Text("Your iCloud account already holds a Halo vault, and it isn't the one on this device. Nothing has been uploaded or changed.")
                }
                if copying {
                    Section {
                        if useRecoveryKey {
                            TextField("iCloud vault's Recovery Key", text: $secret)
                                .font(.system(.body, design: .monospaced))
                                .autocorrectionDisabled()
                                #if os(iOS)
                                .textInputAutocapitalization(.never)
                                #endif
                        } else {
                            SecureField("iCloud vault's passphrase", text: $secret)
                        }
                        Toggle("Use Recovery Key", isOn: $useRecoveryKey)
                            .onChange(of: useRecoveryKey) { secret = "" }
                        Button("Back") {
                            secret = ""
                            error = nil
                            copying = false
                        }
                        .disabled(sync.working)
                        AsyncActionButton(
                            title: "Copy Items", identifier: "copyIntoICloud",
                            disabled: secret.isEmpty, error: $error
                        ) {
                            try await sync.copyIntoICloudVault(secret: secret, isRecoveryKey: useRecoveryKey)
                            secret = ""
                            dismiss()
                        }
                    } footer: {
                        Text("Every item on this device is re-encrypted into the iCloud vault. A snapshot is saved first. Afterwards this device unlocks with the iCloud vault's passphrase.")
                    }
                } else {
                    Section {
                        Button("Copy This Device's Items into the iCloud Vault…") { copying = true }
                            .disabled(sync.working)
                        Button("Use the iCloud Vault Instead") { confirmingReplace = true }
                            .disabled(sync.working)
                            .confirmationDialog(
                                "Replace this device's vault?", isPresented: $confirmingReplace,
                                titleVisibility: .visible
                            ) {
                                Button("Replace", role: .destructive) {
                                    Task {
                                        await sync.useICloudVault()
                                        finish()
                                    }
                                }
                                Button("Cancel", role: .cancel) {}
                            } message: {
                                Text("This device's computers, folders and credentials are removed and kept only in a snapshot file in Halo's data folder. Halo then locks until you enter the iCloud vault's passphrase.")
                            }
                        Button("Keep This Vault on This Device Only") {
                            Task {
                                await sync.keepLocalOnly()
                                finish()
                            }
                        }
                        .disabled(sync.working)
                    } footer: {
                        Text("Using the iCloud vault saves this device's vault as a snapshot first, then locks Halo until you enter the iCloud vault's passphrase.")
                    }
                }
                if let error { Text(error).foregroundStyle(.red) }
                else if let lastError = sync.lastError, !copying { Text(lastError).foregroundStyle(.red) }
            }
            .formStyle(.grouped)
            .navigationTitle("Two Vaults")
            .toolbar {
                // A copy can't stop halfway.
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.disabled(sync.working)
                }
            }
        }
        .interactiveDismissDisabled(sync.working)
    }
}

/// A one-line sync status at the foot of the sidebar; tap for Settings.
struct SyncFooter: View {
    let sync: SyncController
    let openSettings: () -> Void

    var body: some View {
        if sync.isOn {
            let summary = SyncSummary(
                status: sync.status, available: sync.available, working: sync.working, lastError: sync.lastError)
            Button(action: openSettings) {
                Label(summary.title, systemImage: summary.symbol)
                    .font(.footnote)
                    .foregroundStyle(summary.tone.color)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .buttonStyle(.plain)
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
            .accessibilityIdentifier("syncFooter")
            .background(.bar)
            #if os(macOS)
            .padding(.top, 1)
            .overlay(alignment: .top) { Divider() }
            #endif
        }
    }
}

import SwiftUI

/// Sidebar banners for a paused sync, each with the action that resolves it.
struct SyncBanners: View {
    let sync: SyncController
    @State private var choosingVault = false

    var body: some View {
        if case .paused(let reason) = sync.status?.phase {
            HStack {
                let summary = SyncSummary(status: sync.status, available: true, working: false, lastError: nil)
                Label(summary.title, systemImage: summary.symbol)
                    .foregroundStyle(summary.tone.color)
                Spacer()
                switch reason {
                case .accountChanged:
                    Button("Sync with This Account") { Task { await sync.useThisAccount() } }
                case .differentVault:
                    Button("Choose…") { choosingVault = true }
                case .zoneDeleted:
                    Button("Upload Again") { Task { await sync.uploadAgain() } }
                case .noAccount, .headerUnverified:
                    EmptyView()
                }
            }
            .disabled(sync.working)
            .accessibilityIdentifier("syncBanner")
            .sheet(isPresented: $choosingVault) { TwoVaultsSheet(sync: sync) }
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
                        } else {
                            SecureField("iCloud vault's passphrase", text: $secret)
                        }
                        Toggle("Use Recovery Key", isOn: $useRecoveryKey)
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
                        Button("Use the iCloud Vault Instead") {
                            Task {
                                await sync.useICloudVault()
                                dismiss()
                            }
                        }
                        Button("Keep This Vault on This Device Only") {
                            Task {
                                await sync.keepLocalOnly()
                                dismiss()
                            }
                        }
                    } footer: {
                        Text("Using the iCloud vault saves this device's vault as a snapshot first, then locks Halo until you enter the iCloud vault's passphrase.")
                    }
                }
                if let error { Text(error).foregroundStyle(.red) }
            }
            .formStyle(.grouped)
            .navigationTitle("Two Vaults")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
        }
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
        }
    }
}

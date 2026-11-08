import SwiftUI

struct CreateVaultFlow: View {
    @Environment(AppStore.self) private var store
    /// `.icloud` when Join found no vault in iCloud: the new vault is the iCloud one.
    var kind: VaultKind = .local
    /// New Local Vault… asks for a name; Welcome's first vault is "Halo".
    var asksName = false
    var onCancel: () -> Void
    /// Creates beside other vaults (name, passphrase); nil creates Welcome's first vault.
    var onCreate: ((String, String) async -> Void)?
    @State private var name = ""
    @State private var passphrase = ""
    @State private var confirmation = ""

    private var trimmedName: String { name.trimmingCharacters(in: .whitespaces) }

    private var canCreate: Bool {
        !passphrase.isEmpty && passphrase == confirmation && !store.busy && (!asksName || !trimmedName.isEmpty)
    }

    var body: some View {
        Form {
            if asksName {
                Section("Name") {
                    TextField("Vault name", text: $name)
                        .accessibilityIdentifier("vaultName")
                }
            }
            Section {
                SecureField("Passphrase", text: $passphrase)
                    .accessibilityIdentifier("passphrase")
                SecureField("Confirm passphrase", text: $confirmation)
                    .accessibilityIdentifier("confirmPassphrase")
            } header: {
                Text("Choose a passphrase")
            } footer: {
                if !passphrase.isEmpty && passphrase.count < 12 {
                    Text("Longer is stronger: use at least 12 characters or a few unrelated words.")
                } else if !confirmation.isEmpty && passphrase != confirmation {
                    Text("The passphrases don't match.")
                } else {
                    Text("You'll need it on new devices and when Face ID or Touch ID isn't available.")
                }
            }
            if let message = store.message {
                Text(message).foregroundStyle(.red)
            }
            Section {
                Button {
                    Task {
                        if let onCreate {
                            await onCreate(trimmedName, passphrase)
                        } else {
                            await store.createVault(passphrase: passphrase, kind: kind)
                        }
                    }
                } label: {
                    if store.busy { ProgressView() } else { Text("Create vault") }
                }
                .disabled(!canCreate)
                .accessibilityIdentifier("create")
                Button("Cancel", role: .cancel, action: onCancel)
            }
        }
        .formStyle(.grouped)
        .disabled(store.busy)
        .overlay {
            if store.busy {
                ZStack {
                    Rectangle().fill(.regularMaterial).ignoresSafeArea()
                    ProgressView("Creating your vault…")
                }
            }
        }
        .frame(maxWidth: 520)
    }
}

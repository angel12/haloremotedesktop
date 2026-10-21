import SwiftUI

struct CreateVaultFlow: View {
    @Environment(CoreStore.self) private var store
    var onCancel: () -> Void
    @State private var passphrase = ""
    @State private var confirmation = ""

    private var canCreate: Bool {
        !passphrase.isEmpty && passphrase == confirmation && !store.busy
    }

    var body: some View {
        Form {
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
                    Task { await store.createVault(passphrase: passphrase) }
                } label: {
                    if store.busy { ProgressView() } else { Text("Create vault") }
                }
                .disabled(!canCreate)
                .accessibilityIdentifier("create")
                Button("Cancel", role: .cancel, action: onCancel)
            }
        }
        .formStyle(.grouped)
        .frame(maxWidth: 520)
    }
}

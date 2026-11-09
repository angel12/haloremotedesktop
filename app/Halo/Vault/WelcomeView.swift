import SwiftUI

struct WelcomeView: View {
    @Environment(AppStore.self) private var store
    @State private var creating: VaultKind?
    @State private var joining: VaultStore?
    @State private var restoreError: String?

    var body: some View {
        if let kind = creating {
            CreateVaultFlow(kind: kind, onCancel: {
                creating = nil
                // Join found nothing and the person changed their mind: drop the entry.
                if kind == .icloud { Task { await store.abandonICloudJoin() } }
            })
        } else if let vault = joining, let sync = vault.sync {
            JoinVaultView(
                sync: sync,
                onCancel: {
                    joining = nil
                    Task { await store.abandonICloudJoin() }
                },
                onCreate: {
                    joining = nil
                    creating = .icloud
                }
            )
        } else {
            VStack(spacing: 20) {
                Image(systemName: "display")
                    .font(.system(size: 56))
                    .foregroundStyle(.tint)
                Text("Welcome to Halo")
                    .font(.largeTitle.bold())
                Text("Your connections are stored in an encrypted vault that only you can unlock.")
                    .multilineTextAlignment(.center)
                    .foregroundStyle(.secondary)
                Button("Create vault") { creating = .local }
                    .buttonStyle(.borderedProminent)
                    .accessibilityIdentifier("createVault")
                Button("Sign in to a server") { store.serverSignIn = ServerSignInRequest() }
                    .accessibilityIdentifier("signInToServer")
                RestoreBackupButton(error: $restoreError)
                if let restoreError { Text(restoreError).foregroundStyle(.red) }
                if let message = store.message { Text(message).foregroundStyle(.red) }
                VStack(spacing: 4) {
                    Button("Join vault from iCloud") { joining = store.beginICloudJoin() }
                        .disabled(!store.cloudAvailable)
                        .accessibilityIdentifier("joinVault")
                    if !store.cloudAvailable {
                        Text("iCloud sync isn't available in this build")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    }
                }
            }
            .padding(32)
            .frame(maxWidth: 520)
        }
    }
}

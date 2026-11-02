import SwiftUI

struct WelcomeView: View {
    @Environment(CoreStore.self) private var store
    @State private var creating = false
    @State private var joining = false
    @State private var restoreError: String?

    var body: some View {
        if creating {
            CreateVaultFlow(onCancel: { creating = false })
        } else if joining, let sync = store.sync {
            JoinVaultView(
                sync: sync,
                onCancel: { joining = false },
                onCreate: {
                    joining = false
                    creating = true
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
                Button("Create vault") { creating = true }
                    .buttonStyle(.borderedProminent)
                    .accessibilityIdentifier("createVault")
                RestoreBackupButton(error: $restoreError)
                if let restoreError { Text(restoreError).foregroundStyle(.red) }
                VStack(spacing: 4) {
                    Button("Join vault from iCloud") { joining = true }
                        .disabled(!(store.sync?.available ?? false))
                        .accessibilityIdentifier("joinVault")
                    if !(store.sync?.available ?? false) {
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

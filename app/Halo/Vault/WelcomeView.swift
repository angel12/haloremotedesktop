import SwiftUI

struct WelcomeView: View {
    @State private var creating = false
    @State private var restoreError: String?

    var body: some View {
        if creating {
            CreateVaultFlow(onCancel: { creating = false })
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
                    Button("Join existing vault") {}
                        .disabled(true)
                        .accessibilityIdentifier("joinVault")
                    Text("Available when sync arrives")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
            }
            .padding(32)
            .frame(maxWidth: 520)
        }
    }
}

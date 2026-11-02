import SwiftUI

/// Welcome → Join vault from iCloud (spec §5 "Join"). When iCloud's vault
/// arrives the app shows the lock screen for its passphrase.
struct JoinVaultView: View {
    let sync: SyncController
    let onCancel: () -> Void
    let onCreate: () -> Void
    @State private var result: JoinResult?

    var body: some View {
        VStack(spacing: 20) {
            Image(systemName: "icloud.and.arrow.down")
                .font(.system(size: 48))
                .foregroundStyle(.tint)
            Text("Join Your Vault")
                .font(.title.bold())
            switch result {
            case .noVaultInICloud:
                Text("There's no Halo vault in this iCloud account yet. Create one here, or turn on sync on the device that has your vault first.")
                    .multilineTextAlignment(.center)
                    .foregroundStyle(.secondary)
                Button("Create Vault", action: onCreate).buttonStyle(.borderedProminent)
                Button("Cancel", action: onCancel)
            case .failed(let message):
                Text(message).foregroundStyle(.red).multilineTextAlignment(.center)
                Button("Try Again") { Task { await join() } }.buttonStyle(.borderedProminent)
                Button("Cancel", action: cancel)
            case .joined, nil:
                if sync.working || result == .joined {
                    ProgressView("Looking for your vault in iCloud…")
                    Button("Cancel", action: cancel)
                        .accessibilityIdentifier("joinCancel")
                } else {
                    Text("Halo downloads your vault, still encrypted, from your iCloud account. You'll unlock it with its passphrase or Recovery Key.")
                        .multilineTextAlignment(.center)
                        .foregroundStyle(.secondary)
                    Button("Join") { Task { await join() } }
                        .buttonStyle(.borderedProminent)
                        .accessibilityIdentifier("joinStart")
                    Button("Cancel", action: onCancel)
                }
            }
        }
        .padding(32)
        .frame(maxWidth: 520)
    }

    /// Leaves; sync goes off again unless iCloud's vault already arrived.
    private func cancel() {
        onCancel()
        Task { await sync.abandonJoin() }
    }

    private func join() async {
        result = nil
        result = await sync.join()
    }
}

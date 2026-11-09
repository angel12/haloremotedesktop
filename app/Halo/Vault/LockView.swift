import SwiftUI

struct LockView: View {
    @Environment(AppStore.self) private var store
    private enum Mode { case biometric, passphrase, recovery }
    @State private var mode = Mode.biometric
    @State private var passphrase = ""
    @State private var recoveryCode = ""

    var body: some View {
        VStack(spacing: 20) {
            Image(systemName: "lock.fill")
                .font(.system(size: 48))
                .foregroundStyle(.tint)
            Text("Halo is locked")
                .font(.title.bold())
                .accessibilityIdentifier("lockTitle")
            let locked = store.vaults.filter { $0.phase == .locked }
            if locked.count > 1, mode != .biometric {
                Picker("Vault", selection: unlockTarget) {
                    ForEach(locked) { Text($0.name).tag(Optional($0.id)) }
                }
                .frame(maxWidth: 320)
                .accessibilityIdentifier("lockVaultPicker")
            }
            switch mode {
            case .biometric:
                Button("Unlock", systemImage: "faceid") {
                    Task { await store.unlockWithBiometrics() }
                }
                .buttonStyle(.borderedProminent)
                .accessibilityIdentifier("unlockBiometric")
                Button("Use passphrase") { mode = .passphrase }
                    .accessibilityIdentifier("usePassphrase")
            case .passphrase:
                SecureField("Passphrase", text: $passphrase)
                    .textFieldStyle(.roundedBorder)
                    .frame(maxWidth: 320)
                    .onSubmit(submitPassphrase)
                    .accessibilityIdentifier("unlockPassphrase")
                Button(action: submitPassphrase) {
                    if store.busy { ProgressView() } else { Text("Unlock") }
                }
                .buttonStyle(.borderedProminent)
                .disabled(passphrase.isEmpty || store.busy)
                .accessibilityIdentifier("unlockSubmit")
                Button("Use Recovery Key") { mode = .recovery }
                    .accessibilityIdentifier("useRecovery")
            case .recovery:
                TextField("XXXXX-XXXXX-XXXXX-XXXXX-XXXXX-XXXX", text: $recoveryCode)
                    .textFieldStyle(.roundedBorder)
                    .font(.system(.body, design: .monospaced))
                    .autocorrectionDisabled()
                    .frame(maxWidth: 380)
                    .accessibilityIdentifier("recoveryInput")
                Button("Unlock with Recovery Key") {
                    Task {
                        if await store.unlockWithRecovery(recoveryCode) { recoveryCode = "" }
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(recoveryCode.isEmpty || store.busy)
                .accessibilityIdentifier("recoverySubmit")
                Button("Use passphrase") { mode = .passphrase }
            }
            if let message = store.message {
                Text(message)
                    .font(.callout)
                    .foregroundStyle(.red)
                    .multilineTextAlignment(.center)
            }
            // A signed-out server's vaults stay locked until it's signed in to again.
            ForEach(store.servers.filter(\.isSignedOut)) { server in
                VStack(spacing: 4) {
                    Text("Signed out of \(server.host)").font(.callout).foregroundStyle(.secondary)
                    Button("Sign In Again…") {
                        store.serverSignIn = ServerSignInRequest(purpose: .signInAgain(accountId: server.id))
                    }
                    .accessibilityIdentifier("lockSignInAgain-\(server.host)")
                }
            }
        }
        .padding(32)
        .frame(maxWidth: 520)
    }

    /// The vault the passphrase and Recovery Key fields unlock; the first locked one by default.
    private var unlockTarget: Binding<String?> {
        Binding(
            get: { store.unlockTargetId ?? store.vaults.first { $0.phase == .locked }?.id },
            set: { store.unlockTargetId = $0 }
        )
    }

    private func submitPassphrase() {
        guard !store.busy, !passphrase.isEmpty else { return }
        let entered = passphrase
        Task {
            if await store.unlockWithPassphrase(entered) { passphrase = "" }
        }
    }
}

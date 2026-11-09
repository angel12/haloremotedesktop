import SwiftUI

/// A server vault's banners (server spec §5.3): signed out, with Sign In Again; and a vault
/// the server deleted (or whose access was removed), with its export and removal.
struct ServerBanners: View {
    @Environment(AppStore.self) private var store
    let vault: VaultStore
    let server: ServerStore
    @State private var removing = false

    var body: some View {
        if server.isSignedOut {
            VStack(alignment: .leading, spacing: 6) {
                Label("Signed out of \(server.host)", systemImage: "person.crop.circle.badge.xmark")
                    .foregroundStyle(.orange)
                Text("Changes made here are kept and sent after you sign in.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Button("Sign In Again…") {
                    store.serverSignIn = ServerSignInRequest(purpose: .signInAgain(accountId: server.id))
                }
                .buttonStyle(.borderless)
                .accessibilityIdentifier("signInAgain-\(vault.name)")
            }
            .accessibilityIdentifier("serverSignedOut-\(vault.name)")
        }
        if vault.gone {
            VStack(alignment: .leading, spacing: 6) {
                Label("\(vault.name) was deleted on \(server.host), or your access to it was removed.",
                      systemImage: "exclamationmark.triangle")
                    .foregroundStyle(.orange)
                    .accessibilityIdentifier("vaultGone-\(vault.name)")
                Text("It no longer syncs. Export a backup if you need what's in it, then remove it from this device.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Button("Export or Remove…") { removing = true }
                    .buttonStyle(.borderless)
                    .accessibilityIdentifier("removeGoneVault-\(vault.name)")
            }
            .sheet(isPresented: $removing) { RemoveVaultSheet(vault: vault) }
        }
    }
}

import SwiftUI

/// A vault's banners, as rows at the top of its section: sync paused (iCloud), a server
/// vault's sign-out or removal on the server, items that couldn't be read or need a newer
/// Halo, the last command error and the vault's notice.
struct VaultBanners: View {
    @Environment(AppStore.self) private var store
    let vault: VaultStore
    @State private var choosingVault = false

    var body: some View {
        let status = vault.status
        let needsNewer = status.unreadable + status.newerSchema
        Group {
            if let sync = vault.sync, case .paused = sync.status?.phase {
                SyncBanners(sync: sync) { choosingVault = true }
            }
            if let server = store.server(of: vault) {
                ServerBanners(vault: vault, server: server)
            }
            if let movedTo = vault.sync?.movedTo, !vault.isServer {
                MovedVaultBanner(vault: vault, server: movedTo)
            }
            if let move = store.moves[vault.id], move.showsInSection {
                MoveProgressRow(vault: vault, state: move)
            }
            if status.quarantined > 0 {
                HStack {
                    Label("\(status.quarantined) items couldn't be read", systemImage: "exclamationmark.triangle")
                        .foregroundStyle(.orange)
                    Spacer()
                    Button("Export…") { vault.library?.sheet = .settings }
                }
            }
            if needsNewer > 0 {
                Label("\(needsNewer) items need a newer version of Halo", systemImage: "arrow.up.circle")
                    .foregroundStyle(.secondary)
            }
            if let library = vault.library, let message = library.message {
                notice(message, color: .red) { library.message = nil }
                    .accessibilityIdentifier("errorBanner")
            }
            if let message = vault.message {
                notice(message, color: .secondary) { vault.message = nil }
                    .accessibilityIdentifier("vaultNotice")
            }
        }
        .sheet(isPresented: $choosingVault) {
            if let sync = vault.sync { TwoVaultsSheet(sync: sync) }
        }
    }

    private func notice(_ text: String, color: Color, dismiss: @escaping () -> Void) -> some View {
        HStack(alignment: .top) {
            Label(text, systemImage: "exclamationmark.circle").foregroundStyle(color)
            Spacer()
            Button("Dismiss", systemImage: "xmark", action: dismiss)
                .labelStyle(.iconOnly)
                .buttonStyle(.borderless)
        }
    }
}

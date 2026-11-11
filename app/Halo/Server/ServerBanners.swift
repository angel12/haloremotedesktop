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
        ForEach(vault.sharedNotices, id: \.identifier) { notice in
            SharedVaultNoticeRow(notice: notice) { vault.dismiss(notice) }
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

/// One shared-vault banner (server spec §7): rotation progress, a pending rotation, a
/// blocking trust problem, a refused edit or a removal by the administrator (those two can be
/// dismissed).
struct SharedVaultNoticeRow: View {
    let notice: SharedVaultNotice
    let dismiss: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .top) {
                Label(notice.title, systemImage: symbol)
                    .foregroundStyle(color)
                if notice.isDismissible {
                    Spacer()
                    Button("Dismiss", systemImage: "xmark", action: dismiss)
                        .labelStyle(.iconOnly)
                        .buttonStyle(.borderless)
                }
            }
            if case .updatingKeys(_, let progress) = notice {
                if let fraction = progress.fraction {
                    ProgressView(value: fraction)
                } else {
                    ProgressView()
                }
            }
            if let detail = notice.detail {
                Text(detail)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("sharedNotice-\(notice.identifier)")
    }

    private var symbol: String {
        switch notice {
        case .updatingKeys: "key.horizontal"
        case .rotationPending: "clock.badge.exclamationmark"
        case .trust: "exclamationmark.shield"
        case .noPermission: "lock"
        case .removedByAdmin, .leftGroups, .rulesRemovedByAdmin: "person.crop.circle.badge.minus"
        case .addingFromGroups: "person.2"
        case .grantRefused: "exclamationmark.circle"
        }
    }

    private var color: Color {
        switch notice {
        case .updatingKeys: .secondary
        case .rotationPending, .noPermission: .orange
        case .trust: .red
        case .removedByAdmin, .addingFromGroups, .leftGroups, .rulesRemovedByAdmin: .secondary
        case .grantRefused: .orange
        }
    }
}

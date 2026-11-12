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
            NoticeWithAction(notice: notice, vault: vault, server: server)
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

/// A shared-vault banner with its button (slice 5): Turn Off and Trust New Key ask first;
/// the re-add prompt opens Members. Each row owns its dialogs.
private struct NoticeWithAction: View {
    let notice: SharedVaultNotice
    let vault: VaultStore
    let server: ServerStore
    @State private var confirmingTurnOff = false
    @State private var trustingKey: String?
    @State private var showingMembers = false

    var body: some View {
        SharedVaultNoticeRow(notice: notice, action: action) { vault.dismiss(notice) }
            .confirmationDialog("Turn off recovery for \(vault.name)?", isPresented: $confirmingTurnOff,
                                titleVisibility: .visible) {
                Button("Turn Off", role: .destructive) {
                    run {
                        try await server.setRecovery(entryId: vault.id, on: false)
                        vault.recoveryTurnedOff()
                    }
                }
                .accessibilityIdentifier("confirmTurnOffRecovery")
                Button("Cancel", role: .cancel) {}
            } message: {
                Text("Admins won't be able to recover this vault. Keys will rotate.")
            }
            .confirmationDialog("Trust the server's new recovery key?", isPresented: trustingKeyShown,
                                titleVisibility: .visible, presenting: trustingKey) { fingerprint in
                Button("Trust New Key") {
                    run {
                        try await server.trustNewRecoveryKey(entryId: vault.id, fingerprint: fingerprint)
                        vault.recoveryKeyTrusted()
                    }
                }
                .accessibilityIdentifier("confirmTrustRecoveryKey")
                Button("Cancel", role: .cancel) {}
            } message: { fingerprint in
                Text("Only if a Recovery admin confirmed this fingerprint with you: \(fingerprint)")
            }
            .sheet(isPresented: $showingMembers) { MembersSheet(vault: vault, server: server) }
    }

    private var trustingKeyShown: Binding<Bool> {
        Binding(get: { trustingKey != nil }, set: { if !$0 { trustingKey = nil } })
    }

    private var action: (() -> Void)? {
        switch notice {
        case .recoveryTurnedOn: { confirmingTurnOff = true }
        // The fingerprint SHOWN is the one trusted (never one fetched again).
        case .recoveryKeyChanged(let fingerprint): { trustingKey = fingerprint }
        case .pendingRecovers: { showingMembers = true }
        default: nil
        }
    }

    /// A recovery call from a notice; a failure becomes the vault's notice.
    private func run(_ work: @escaping @MainActor () async throws -> Void) {
        Task {
            do { try await work() } catch { vault.message = presentableMessage(error) }
        }
    }
}

/// One shared-vault banner (server spec §7): rotation progress, a pending rotation, a
/// blocking trust problem, a refused edit or a removal by the administrator (those two can be
/// dismissed).
struct SharedVaultNoticeRow: View {
    let notice: SharedVaultNotice
    var action: (() -> Void)?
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
            if let action, let title = notice.actionTitle {
                Button(title, action: action)
                    .buttonStyle(.borderless)
                    .accessibilityIdentifier("noticeAction-\(notice.identifier)")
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
        case .grantRefused, .regrantRefused: "exclamationmark.circle"
        case .recoveryTurnedOn: "lifepreserver"
        case .recoveryKeyChanged: "key.slash"
        case .pendingRecovers: "person.badge.clock"
        }
    }

    private var color: Color {
        switch notice {
        case .updatingKeys: .secondary
        case .rotationPending, .noPermission: .orange
        case .trust: .red
        case .removedByAdmin, .addingFromGroups, .leftGroups, .rulesRemovedByAdmin: .secondary
        case .grantRefused, .regrantRefused, .recoveryKeyChanged, .pendingRecovers: .orange
        case .recoveryTurnedOn: .secondary
        }
    }
}

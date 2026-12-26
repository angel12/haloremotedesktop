import SwiftUI

/// Move to Server… on the iCloud vault (server spec §5.4): pick a signed-in server (or sign
/// in first), unlock its key pair if needed, then upload and switch over.
struct MoveToServerSheet: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let vault: VaultStore
    @State private var serverId: String?

    /// Signed in and reconnected this launch (the upload needs the session).
    private var candidates: [ServerStore] { store.servers.filter { $0.resumed && !$0.isSignedOut } }
    private var server: ServerStore? { Self.destination(in: candidates, selected: serverId) }

    static func destination(in candidates: [ServerStore], selected: String?) -> ServerStore? {
        candidates.first { $0.id == selected } ?? candidates.first
    }

    private var state: MoveState? { store.moves[vault.id] }

    var body: some View {
        NavigationStack {
            VStack {
                if candidates.count > 1 {
                    Picker("Server", selection: Binding(get: { server?.id }, set: { serverId = $0 })) {
                        ForEach(candidates) { Text("\($0.username) — \($0.host)").tag(Optional($0.id)) }
                    }
                    .disabled(state != nil)
                    .padding(.horizontal)
                    .accessibilityIdentifier("moveServerPicker")
                }
                if let server, !server.keyPairUnlocked, state == nil {
                    KeyPairUnlockStep(
                        server: server,
                        notice: "Unlock your account on \(server.host) to move \(vault.name) there.",
                        onCancel: { dismiss() }, onDone: {})
                        .id(server.id)
                } else {
                    form
                }
            }
            .navigationTitle("Move to Server")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(state == nil ? "Cancel" : "Close") { dismiss() }
                        .disabled(state == .uploading || state == .finishing)
                }
            }
        }
        .interactiveDismissDisabled(state == .uploading || state == .finishing)
        #if os(macOS)
        .frame(minWidth: 460, minHeight: 420)
        #endif
    }

    private var form: some View {
        Form {
            if candidates.isEmpty {
                Section {
                    Text("Sign in to a server first. Then Move to Server… uploads \(vault.name) there.")
                    Button("Sign In to a Server…") {
                        dismiss()
                        store.serverSignIn = ServerSignInRequest()
                    }
                    .accessibilityIdentifier("moveSignInFirst")
                }
            } else {
                Section {
                    Text("Halo uploads \(vault.name) to \(server?.host ?? "the server") with the same key, then tells your other devices it moved. iCloud keeps its copy as a backup until you delete it.")
                } footer: {
                    Text("Your other devices ask you to sign in to the server to keep using it.")
                }
                Section {
                    switch state {
                    case nil:
                        Button("Move \(vault.name)") { move() }
                            .disabled(server == nil || vault.phase != .unlocked)
                            .accessibilityIdentifier("startMoveToServer")
                    case .uploading?:
                        ProgressView("Uploading \(vault.name)…")
                    case .waitingForICloud(let uploaded)?:
                        Label(uploaded == 1 ? "Uploaded 1 item. Waiting for iCloud to hear about the move…"
                                            : "Uploaded \(uploaded) items. Waiting for iCloud to hear about the move…",
                              systemImage: "icloud.and.arrow.up")
                            .accessibilityIdentifier("moveWaitingForICloud")
                    case .finishing?:
                        ProgressView("Switching \(vault.name) to \(server?.host ?? "the server")…")
                    case .moved(let host)?:
                        Label("\(vault.name) now syncs with \(host).", systemImage: "checkmark.circle")
                            .accessibilityIdentifier("moveDone")
                        Button("Done") {
                            store.moves[vault.id] = nil
                            dismiss()
                        }
                    case .failed(let text)?:
                        Text(text).foregroundStyle(.red).accessibilityIdentifier("moveError")
                        Button("Try Again") { move() }
                    }
                }
            }
        }
        .formStyle(.grouped)
    }

    private func move() {
        guard let server else { return }
        Task { await store.moveToServer(vault, server: server) }
    }
}

/// On another device (server spec §5.4 step 4): the iCloud vault moved, so it stopped
/// syncing with iCloud. Signing in to that server converts it in place.
struct MovedVaultBanner: View {
    @Environment(AppStore.self) private var store
    let vault: VaultStore
    let server: String
    @State private var error: String?
    @State private var working = false

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("This vault moved to \(MovedVaultBanner.host(of: server)). Sign in to keep using it.",
                  systemImage: "arrow.right.circle")
                .foregroundStyle(.orange)
                .accessibilityIdentifier("vaultMoved-\(vault.name)")
            if let account = store.serverAccount(forMovedTo: server), account.keyPairUnlocked {
                Button("Keep Using It") {
                    working = true
                    Task {
                        defer { working = false }
                        do { try await store.convertMovedVault(vault, server: account) }
                        catch { self.error = presentableMessage(error) }
                    }
                }
                .disabled(working)
                .accessibilityIdentifier("convertMovedVault-\(vault.name)")
            } else {
                // Signed in here already: the sheet starts at the Halo passphrase.
                let signedIn = store.serverAccount(forMovedTo: server)?.resumed == true
                Button(signedIn ? "Unlock…" : "Sign In…") {
                    store.serverSignIn = ServerSignInRequest(
                        url: server, purpose: .convertMoved(entryId: vault.id))
                }
                .accessibilityIdentifier("signInMovedVault-\(vault.name)")
            }
            if let error { Text(error).font(.caption).foregroundStyle(.red) }
        }
        .buttonStyle(.borderless)
    }

    static func host(of url: String) -> String { URL(string: url)?.host() ?? url }
}

/// Delete iCloud Copy… (server spec §5.4 step 5): after a move, the CloudKit zone that
/// stayed behind as a backup goes, once the vault's name is typed.
struct DeleteICloudCopySheet: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let vault: VaultStore
    @State private var typed = ""
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Form {
                Text("iCloud still holds \(vault.name) as it was before the move. Deleting it can't be undone; the vault on \(store.server(of: vault)?.host ?? "the server") isn't affected.")
                Text("Open Halo on your other devices first; each should show that the vault moved.")
                    .foregroundStyle(.orange)
                TextField("Type \(vault.name) to confirm", text: $typed)
                    .autocorrectionDisabled()
                    .accessibilityIdentifier("deleteICloudCopyName")
                if let error { Text(error).foregroundStyle(.red) }
            }
            .formStyle(.grouped)
            .navigationTitle("Delete iCloud Copy?")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .destructiveAction) {
                    AsyncActionButton(title: "Delete", identifier: "deleteICloudCopyConfirm",
                                      disabled: typed != vault.name, error: $error) {
                        try await store.deleteICloudCopy(of: vault)
                        dismiss()
                    }
                }
            }
        }
    }
}

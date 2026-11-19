import SwiftUI

/// One vault in the sidebar and on the iPhone's root list: its header, then its tree, or
/// what to do while it's locked, failed or not set up.
struct VaultSection: View {
    @Environment(AppStore.self) private var store
    let vault: VaultStore
    let navigates: Bool

    var body: some View {
        Section(isExpanded: expanded) {
            VaultBanners(vault: vault)
            switch vault.phase {
            case .unlocked:
                if let library = vault.library {
                    VaultContents(navigates: navigates).environment(library)
                }
            case .locked:
                LockedVaultRow(vault: vault)
            case .failed(let message):
                FailedVaultRow(vault: vault, message: message)
            case .noVault:
                HStack {
                    Label("Not set up", systemImage: "questionmark.folder").foregroundStyle(.secondary)
                    Spacer()
                    Button("Remove") { Task { await store.removeVault(vault.id) } }
                        .buttonStyle(.borderless)
                }
            }
        } header: {
            VaultHeader(vault: vault)
        }
    }

    private var expanded: Binding<Bool> {
        Binding(
            get: { !store.workspace.collapsed.contains(vault.id) },
            set: { open in
                if open { store.workspace.collapsed.remove(vault.id) } else { store.workspace.collapsed.insert(vault.id) }
            }
        )
    }
}

/// An unlocked vault's rows: Favorites, the tree, Unfiled and Trash.
struct VaultContents: View {
    @Environment(LibraryStore.self) private var library
    let navigates: Bool

    private var favoritesOpen: Binding<Bool> { open("favorites") }
    private var unfiledOpen: Binding<Bool> { open("unfiled") }

    /// A group's open state, kept with the screen's layout.
    private func open(_ group: String) -> Binding<Bool> {
        let key = "\(group):\(library.vaultId)"
        let workspace = library.workspace
        return Binding(
            get: { !workspace.collapsed.contains(key) },
            set: { open in
                if open { workspace.collapsed.remove(key) } else { workspace.collapsed.insert(key) }
            }
        )
    }

    var body: some View {
        let favorites = library.favorites()
        if !favorites.isEmpty {
            DisclosureGroup(isExpanded: favoritesOpen) {
                FavoriteRows(rows: favorites, navigates: navigates)
            } label: {
                Label("Favorites", systemImage: "star")
            }
        }
        if navigates {
            CompactNodeRows(parent: nil)
        } else {
            NodeOutline(parent: nil)
        }
        let orphans = library.orphans()
        if !orphans.isEmpty {
            DisclosureGroup(isExpanded: unfiledOpen) {
                ForEach(orphans, id: \.id) { row in
                    if navigates {
                        CompactNodeLink(row: row)
                    } else {
                        NodeLabel(row: row).tag(library.item(.node(row.id))).nodeActions(row)
                    }
                }
            } label: {
                Label("Unfiled", systemImage: "tray")
            }
        }
        TrashRow(navigates: navigates)
    }
}

/// The section header: name, kind and, for iCloud and server vaults, sync's status. Drag
/// it onto another header to reorder vaults.
struct VaultHeader: View {
    @Environment(AppStore.self) private var store
    let vault: VaultStore
    @State private var renaming = false
    @State private var newName = ""
    @State private var removing = false
    @State private var account: ServerStore?
    @State private var moving = false
    @State private var showingMembers = false
    @State private var deletingICloudCopy = false

    var body: some View {
        HStack(spacing: 6) {
            Image(systemName: VaultKindLabel.symbol(vault.entry.kind))
                .accessibilityLabel(VaultKindLabel.name(vault.entry.kind))
            Text(vault.name)
            if vault.access?.canEdit == false {
                Text("View only")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 6)
                    .background(.quaternary, in: Capsule())
                    .accessibilityIdentifier("viewOnly-\(vault.name)")
            }
            if let server = store.server(of: vault), let summary = ServerStatusSummary(server.status(ofVault: vault.id)) {
                Text(summary.title)
                    .font(.caption2)
                    .foregroundStyle(summary.tone.color)
                    .lineLimit(1)
            }
            if let sync = vault.sync, sync.isOn {
                let summary = SyncSummary(
                    status: sync.status, available: sync.available, working: sync.working, lastError: sync.lastError)
                Text(summary.title)
                    .font(.caption2)
                    .foregroundStyle(summary.tone.color)
                    .lineLimit(1)
            }
        }
        .help(VaultKindLabel.name(vault.entry.kind))
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("vaultHeader-\(vault.name)")
        .draggable("halo-vault:\(vault.id)")
        .dropDestination(for: String.self) { items, _ in
            if let moved = items.first(where: { $0.hasPrefix("halo-vault:") }) {
                store.moveVault(String(moved.dropFirst("halo-vault:".count)), before: vault.id)
                return true
            }
            return store.drop(NodeDrag.parse(items), into: vault.id, parent: nil, copy: DropModifiers.optionHeld)
        }
        .contextMenu {
            // Only an unlocked vault's name can change: a locked one's would be undone on unlock.
            if vault.phase == .unlocked {
                Button("Rename…", systemImage: "pencil") {
                    newName = vault.name
                    renaming = true
                }
                .disabled(!vault.canManage)
                .accessibilityIdentifier("renameVault")
                Button("Vault Settings…", systemImage: "gearshape") {
                    store.settingsVaultId = vault.id
                    (vault.library ?? store.library)?.sheet = .settings
                }
                .accessibilityIdentifier("vaultSettings")
                Divider()
            }
            if vault.isICloud, vault.phase == .unlocked, vault.sync?.movedTo == nil {
                Button("Move to Server…", systemImage: "server.rack") { moving = true }
                    .accessibilityIdentifier("moveToServer")
            }
            if store.server(of: vault) != nil, vault.phase == .unlocked {
                Button("Members…", systemImage: "person.2") { showingMembers = true }
                    .accessibilityIdentifier("vaultMembers")
            }
            if let server = store.server(of: vault) {
                Button("Server Account…", systemImage: "person.crop.circle") { account = server }
                    .accessibilityIdentifier("serverAccount")
            }
            if vault.hasICloudCopy {
                Button("Delete iCloud Copy…", systemImage: "icloud.slash", role: .destructive) {
                    deletingICloudCopy = true
                }
                .accessibilityIdentifier("deleteICloudCopy")
            }
            Button("Remove from This Device…", systemImage: "trash", role: .destructive) { removing = true }
                .accessibilityIdentifier("removeVault")
        }
        .alert("Rename Vault", isPresented: $renaming) {
            TextField("Name", text: $newName).accessibilityIdentifier("renameVaultField")
            Button("Rename") { store.renameVault(vault.id, to: newName) }
            Button("Cancel", role: .cancel) {}
        }
        .sheet(isPresented: $removing) { RemoveVaultSheet(vault: vault) }
        .sheet(item: $account) { ServerAccountSheet(server: $0) }
        .sheet(isPresented: $showingMembers) {
            if let server = store.server(of: vault) { MembersSheet(vault: vault, server: server) }
        }
        .sheet(isPresented: $moving) { MoveToServerSheet(vault: vault) }
        .sheet(isPresented: $deletingICloudCopy) { DeleteICloudCopySheet(vault: vault) }
    }
}

/// A locked vault's section: Unlock (Face ID / Touch ID for every vault) or its passphrase
/// (a server vault's: its account's Halo passphrase).
struct LockedVaultRow: View {
    @Environment(AppStore.self) private var store
    let vault: VaultStore
    @State private var unlocking = false

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("Locked", systemImage: "lock.fill").foregroundStyle(.secondary)
            HStack {
                Button("Unlock") { Task { await store.unlockWithBiometrics() } }
                    .disabled(store.busy)
                Button("Unlock with Passphrase…") { unlocking = true }
                    .accessibilityIdentifier("unlockVault-\(vault.name)")
            }
            .buttonStyle(.borderless)
        }
        .sheet(isPresented: $unlocking) { VaultUnlockSheet(vault: vault) }
    }
}

/// A vault whose database can't be opened (spec §5). Its section says so; a damaged
/// header can be recovered from a backup.
struct FailedVaultRow: View {
    let vault: VaultStore
    let message: String
    @State private var error: String?
    @State private var removing = false

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("Can't open \(vault.name)", systemImage: "exclamationmark.triangle")
                .foregroundStyle(.orange)
                .accessibilityIdentifier("vaultFailed-\(vault.name)")
            Text(message).font(.caption).foregroundStyle(.secondary)
            if vault.recoverable {
                RestoreBackupButton(error: $error, vault: vault.id, title: "Recover from Backup…")
                    .buttonStyle(.borderless)
            }
            Button("Remove…") { removing = true }
                .buttonStyle(.borderless)
                .accessibilityIdentifier("removeFailedVault-\(vault.name)")
            if let error { Text(error).font(.caption).foregroundStyle(.red) }
        }
        .sheet(isPresented: $removing) { RemoveVaultSheet(vault: vault) }
    }
}

/// Unlocks one vault with its passphrase or Recovery Key; its key is then saved for
/// Face ID / Touch ID.
struct VaultUnlockSheet: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let vault: VaultStore
    @State private var useRecovery = false
    @State private var secret = ""

    var body: some View {
        NavigationStack {
            Form {
                Toggle("Use Recovery Key", isOn: $useRecovery)
                    .onChange(of: useRecovery) { secret = "" }
                if useRecovery {
                    TextField("XXXXX-XXXXX-XXXXX-XXXXX-XXXXX-XXXX", text: $secret)
                        .font(.system(.body, design: .monospaced))
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("vaultRecoveryInput")
                } else {
                    SecureField("Passphrase", text: $secret)
                        .onSubmit(submit)
                        .accessibilityIdentifier("vaultPassphrase")
                }
                if let server = store.server(of: vault) {
                    Text("Server vaults open with your Halo passphrase for \(server.host), and every vault from there unlocks with it.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
                if let message = vault.message {
                    Text(message).foregroundStyle(.red)
                }
            }
            .formStyle(.grouped)
            .navigationTitle("Unlock \(vault.name)")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Unlock", action: submit)
                        .disabled(secret.isEmpty || store.busy)
                        .accessibilityIdentifier("vaultUnlockSubmit")
                }
            }
        }
        .onAppear { vault.message = nil }
    }

    private func submit() {
        guard !secret.isEmpty, !store.busy else { return }
        let entered = secret
        Task {
            let ok = useRecovery
                ? await store.unlockWithRecovery(entered, vault: vault.id)
                : await store.unlockWithPassphrase(entered, vault: vault.id)
            if ok { dismiss() }
        }
    }
}

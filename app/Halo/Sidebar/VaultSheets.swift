import SwiftUI

/// The sidebar's "+" for vaults: New Local Vault…, Join iCloud Vault… (only while there is
/// no iCloud vault), Server… and Restore Backup… (Replace or Keep Both when it clashes).
struct AddVaultMenu: View {
    @Environment(AppStore.self) private var store
    @State private var creating = false
    @State private var joining: VaultStore?
    @State private var picking = false
    @State private var clash: (url: URL, existing: VaultStore)?
    @State private var error: String?

    var body: some View {
        Menu {
            Button("New Local Vault…", systemImage: "internaldrive") { creating = true }
                .accessibilityIdentifier("newLocalVault")
            // Not while a moved vault's iCloud copy remains: Delete iCloud Copy… comes first.
            if store.sync == nil, store.cloudAvailable, !store.vaults.contains(where: \.hasICloudCopy) {
                Button("Join iCloud Vault…", systemImage: "icloud.and.arrow.down") {
                    joining = store.beginICloudJoin()
                }
                .accessibilityIdentifier("joinICloudVault")
            }
            ForEach(store.servers.filter { $0.resumed && !$0.needsSignIn }) { server in
                Button("Vault from \(server.host)…", systemImage: "server.rack") {
                    store.serverSignIn = ServerSignInRequest(purpose: .addVaultFrom(accountId: server.id))
                }
                .accessibilityIdentifier("addVaultFrom-\(server.host)")
            }
            Button("Server…", systemImage: "server.rack") { store.serverSignIn = ServerSignInRequest() }
                .accessibilityIdentifier("addServerVault")
            Button("Restore Backup…", systemImage: "clock.arrow.circlepath") { picking = true }
                .accessibilityIdentifier("restoreBackupAsVault")
        } label: {
            Label("Add Vault", systemImage: "plus.rectangle.on.folder")
        }
        .accessibilityIdentifier("addVaultMenu")
        .sheet(isPresented: $creating) { NewVaultSheet() }
        .sheet(item: $joining) { JoinICloudVaultSheet(vault: $0) }
        .fileImporter(isPresented: $picking, allowedContentTypes: [.data]) { result in
            switch result {
            case .success(let url): add(url)
            case .failure(let failure): error = presentableMessage(failure)
            }
        }
        .confirmationDialog(
            "This backup is of \(clash?.existing.name ?? "a vault on this device").",
            isPresented: .init(get: { clash != nil }, set: { if !$0 { clash = nil } }),
            titleVisibility: .visible, presenting: clash
        ) { clash in
            Button("Replace \(clash.existing.name)", role: .destructive) {
                Task {
                    do { try await store.restoreBackup(from: clash.url, into: clash.existing.id) }
                    catch { self.error = presentableMessage(error) }
                }
            }
            Button("Keep Both") {
                Task {
                    do { _ = try await store.addBackup(from: clash.url, keepBoth: true) }
                    catch { self.error = presentableMessage(error) }
                }
            }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text("Keep Both adds it as a new Local vault. Replace: " + BackupRestoreConfirmation.warning)
        }
        .alert("Couldn't add the vault", isPresented: .init(get: { error != nil }, set: { if !$0 { error = nil } })) {
            Button("OK") { error = nil }
        } message: {
            Text(error ?? "")
        }
    }

    private func add(_ url: URL) {
        Task {
            do {
                if case .clash(let existing) = try await store.addBackup(from: url) { clash = (url, existing) }
            } catch {
                self.error = presentableMessage(error)
            }
        }
    }
}

/// New Local Vault…: name, passphrase, then its Recovery Key (auto-lock waits for it).
struct NewVaultSheet: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    @State private var code: String?

    var body: some View {
        NavigationStack {
            Group {
                if let code {
                    ScrollView {
                        RecoveryKeyConfirmation(code: code, notice: store.message) { dismiss() }
                            .frame(maxWidth: .infinity)
                    }
                } else {
                    CreateVaultFlow(asksName: true, onCancel: { dismiss() }) { name, passphrase in
                        code = await store.createAnotherVault(kind: .local, name: name, passphrase: passphrase)
                    }
                }
            }
            .navigationTitle("New Local Vault")
        }
        .interactiveDismissDisabled(code != nil)
        .onChange(of: code) { _, code in if code != nil { store.raiseRecoveryKeyGate() } }
        .onDisappear { store.recoveryKeyGateShown = false }
    }
}

/// Join iCloud Vault… from the sidebar. It closes when iCloud's vault arrives (its section
/// then asks for the passphrase); when iCloud has none, it can create the iCloud vault.
struct JoinICloudVaultSheet: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let vault: VaultStore
    @State private var creating = false
    @State private var code: String?

    var body: some View {
        NavigationStack {
            Group {
                if let code {
                    ScrollView {
                        RecoveryKeyConfirmation(code: code, notice: store.message) { dismiss() }
                            .frame(maxWidth: .infinity)
                    }
                } else if creating {
                    CreateVaultFlow(kind: .icloud, onCancel: leave) { _, passphrase in
                        code = await store.createAnotherVault(kind: .icloud, name: "iCloud", passphrase: passphrase)
                    }
                } else if let sync = vault.sync {
                    JoinVaultView(sync: sync, onCancel: leave, onCreate: { creating = true })
                }
            }
            .navigationTitle("iCloud Vault")
        }
        .interactiveDismissDisabled(true)
        .onChange(of: vault.phase) { _, phase in
            if phase == .locked, !creating, code == nil { dismiss() }
        }
        .onChange(of: code) { _, code in if code != nil { store.raiseRecoveryKeyGate() } }
        .onDisappear { store.recoveryKeyGateShown = false }
    }

    private func leave() {
        dismiss()
        Task { await store.abandonICloudJoin() }
    }
}

/// Remove from This Device…: a Local vault offers a backup and needs its name typed;
/// the iCloud vault only leaves this device, and asks the same while changes made here
/// haven't reached iCloud yet.
struct RemoveVaultSheet: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let vault: VaultStore
    @State private var typed = ""
    @State private var exported: BackupDocument?
    @State private var exporting = false
    @State private var error: String?

    private var check: RemovalCheck { vault.removalCheck }
    private var confirmed: Bool { !check.needsConfirmation || typed == vault.name }

    var body: some View {
        NavigationStack {
            Form {
                if vault.isServer {
                    let host = store.server(of: vault)?.host ?? "the server"
                    if vault.gone {
                        Text("This deletes \(vault.name) and everything in it from this device. \(host) no longer has it: export a backup first if you might need it.")
                    } else {
                        Text("\(vault.name) is removed from this device only. Its data stays on \(host), and you can add it again.")
                        if let warning = check.warning {
                            Text(warning)
                                .foregroundStyle(.orange)
                                .accessibilityIdentifier("removeVaultUnsent")
                        }
                    }
                } else if vault.isICloud {
                    Text("\(vault.name) is removed from this device only. Its data stays in iCloud, and you can join it again.")
                    if let warning = check.warning {
                        Text(warning)
                            .foregroundStyle(.orange)
                            .accessibilityIdentifier("removeVaultUnsent")
                    }
                } else {
                    Text("This deletes \(vault.name) and everything in it from this device. Export a backup first if you might need it.")
                }
                if check.needsConfirmation {
                    AsyncActionButton(title: "Export Backup…", identifier: "removeExportBackup",
                                      disabled: vault.core == nil, error: $error) {
                        exported = BackupDocument(url: try await store.exportBackup(vault: vault.id))
                        exporting = true
                    }
                    TextField("Type \(vault.name) to confirm", text: $typed)
                        .autocorrectionDisabled()
                        .accessibilityIdentifier("removeVaultName")
                }
                if let error { Text(error).foregroundStyle(.red) }
            }
            .formStyle(.grouped)
            .navigationTitle("Remove \(vault.name)?")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .destructiveAction) {
                    Button("Remove", role: .destructive) {
                        // A change queued since the sheet opened: it asks first.
                        vault.sync?.refresh()
                        guard confirmed else { return }
                        Task {
                            await store.removeVault(vault.id)
                            dismiss()
                        }
                    }
                    .disabled(!confirmed)
                    .accessibilityIdentifier("removeVaultConfirm")
                }
            }
            .fileExporter(
                isPresented: $exporting, document: exported, contentType: .data,
                defaultFilename: exported?.url.lastPathComponent
            ) { result in
                if case .failure(let failure) = result { error = presentableMessage(failure) }
            }
        }
        // A fresh count of what hasn't reached iCloud; it then follows the sync status.
        .onAppear { vault.sync?.refresh() }
    }
}

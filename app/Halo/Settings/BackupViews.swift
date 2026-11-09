import SwiftUI
import UniformTypeIdentifiers

/// A backup file for the save panel: a copy of the vault's database, still encrypted.
struct BackupDocument: FileDocument {
    static let readableContentTypes: [UTType] = [.data]
    let url: URL

    init(url: URL) { self.url = url }

    init(configuration: ReadConfiguration) throws {
        throw CocoaError(.featureUnsupported)
    }

    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper {
        try FileWrapper(url: url, options: .immediate)
    }
}

/// Pending replacement consent, shared by the file restore flow and its tests.
struct BackupRestoreConfirmation {
    static let warning = "This REPLACES the current vault. You need the passphrase or Recovery Key for the BACKUP, which may differ from your current password. Halo has not checked those credentials. If a current vault exists, Halo saves it as a snapshot first."
    var source: URL?
    mutating func cancel() { source = nil }
    mutating func confirm() -> URL? {
        defer { source = nil }
        return source
    }
}

/// Settings ▸ Backups: export, restore from a file, and the daily snapshots.
struct BackupSection: View {
    @Environment(AppStore.self) private var store
    var vaultId: String?
    @State private var snapshots: [SnapshotInfo] = []
    @State private var pending: SnapshotInfo?
    @State private var error: String?

    var body: some View {
        Section {
            ExportBackupButton(vault: vaultId, error: $error)
            RestoreBackupButton(error: $error, vault: vaultId)
            ForEach(snapshots, id: \.path) { snapshot in
                LabeledContent(snapshotLabel(snapshot)) {
                    Button("Restore…") { pending = snapshot }
                        .accessibilityIdentifier("restoreSnapshot")
                }
            }
            if let error { Text(error).foregroundStyle(.red) }
        } header: {
            Text("Backups")
        } footer: {
            Text(ExportBackupButton.footer + " Halo also keeps a snapshot of the vault each day you unlock it, for 7 days.")
        }
        .onAppear { snapshots = store.snapshots(vault: vaultId) }
        .onChange(of: vaultId) { snapshots = store.snapshots(vault: vaultId) }
        .confirmationDialog(
            "Restore this snapshot?", isPresented: .init(get: { pending != nil }, set: { if !$0 { pending = nil } }),
            presenting: pending
        ) { snapshot in
            Button("Cancel", role: .cancel) { pending = nil }
            Button("Replace Vault", role: .destructive) {
                Task {
                    do { try await store.restoreBackup(from: URL(filePath: snapshot.path), into: vaultId) }
                    catch { self.error = presentableMessage(error) }
                }
            }
        } message: { snapshot in
            Text("The vault goes back to \(snapshotLabel(snapshot)). " + BackupRestoreConfirmation.warning)
        }
    }

    private func snapshotLabel(_ snapshot: SnapshotInfo) -> String {
        let date = Date(timeIntervalSince1970: TimeInterval(snapshot.takenAtMs) / 1000)
        let text = date.formatted(date: .abbreviated, time: .shortened)
        return snapshot.preRestore ? "\(text) (before a restore)" : text
    }
}

/// Export Backup…: saves an encrypted copy of a vault. A server vault has no passphrase or
/// Recovery Key of its own, so its backup first gets a passphrase chosen for it and a new
/// Recovery Key (the new-vault screens); otherwise the copy would open nowhere.
struct ExportBackupButton: View {
    static let footer = "A backup is encrypted: it opens with the vault's passphrase or Recovery Key when it was made, or, for a server vault, with the passphrase and Recovery Key chosen for the backup."
    @Environment(AppStore.self) private var store
    /// The vault to export; nil means the default (see `AppStore.exportBackup`).
    var vault: String?
    var identifier = "exportBackup"
    var disabled = false
    @Binding var error: String?
    @State private var exported: BackupDocument?
    @State private var exporting = false
    @State private var choosingPassphrase = false

    var body: some View {
        AsyncActionButton(title: "Export Backup…", identifier: identifier, disabled: disabled, error: $error) {
            if store.backupNeedsPassphrase(vault: vault) {
                exported = nil
                choosingPassphrase = true
            } else {
                exported = BackupDocument(url: try await store.exportBackup(vault: vault))
                exporting = true
            }
        }
        .sheet(isPresented: $choosingPassphrase, onDismiss: { exporting = exported != nil }) {
            BackupPassphraseSheet(vault: vault) { exported = BackupDocument(url: $0) }
        }
        .fileExporter(
            isPresented: $exporting, document: exported, contentType: .data,
            defaultFilename: exported?.url.lastPathComponent
        ) { result in
            if case .failure(let failure) = result { error = presentableMessage(failure) }
        }
    }
}

/// A server vault's backup: a passphrase entered twice, then its new Recovery Key, confirmed
/// like a new vault's. `onExported` gets the file once the Recovery Key is confirmed.
struct BackupPassphraseSheet: View {
    @Environment(AppStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    var vault: String?
    let onExported: (URL) -> Void
    @State private var made: (url: URL, recoveryCode: String)?
    @State private var error: String?

    var body: some View {
        NavigationStack {
            if let made {
                ScrollView {
                    RecoveryKeyConfirmation(
                        code: made.recoveryCode,
                        intro: "If you forget the backup's passphrase, this code is the only way to open the backup. Halo can't show it again.",
                        codeIdentifier: "backupRecoveryCode"
                    ) {
                        onExported(made.url)
                        dismiss()
                    }
                    .frame(maxWidth: .infinity)
                }
                .navigationTitle("Backup Recovery Key")
                .interactiveDismissDisabled(true)
            } else {
                CreateVaultFlow(
                    onCancel: { dismiss() },
                    onCreate: { _, passphrase in
                        error = nil
                        do { made = try await store.exportBackup(vault: vault, passphrase: passphrase) }
                        catch { self.error = presentableMessage(error) }
                    },
                    heading: "Choose a passphrase for the backup",
                    explanation: "This vault opens with your server account. Its backup opens with this passphrase, or the Recovery Key shown next, without the server.",
                    createTitle: "Export Backup",
                    busyTitle: "Making the backup…",
                    error: error
                )
                .navigationTitle("Export Backup")
            }
        }
    }
}

/// Picks a backup file, confirms, and replaces the vault with it.
struct RestoreBackupButton: View {
    @Environment(AppStore.self) private var store
    @Binding var error: String?
    /// The vault to replace; nil means the default (see `AppStore.restoreBackup`).
    var vault: String?
    var title = "Restore from Backup…"
    @State private var picking = false
    @State private var confirmation = BackupRestoreConfirmation()

    var body: some View {
        Button(title) { picking = true }
            .accessibilityIdentifier("restoreBackup")
            .fileImporter(isPresented: $picking, allowedContentTypes: [.data]) { result in
                switch result {
                case .success(let url): confirmation.source = url
                case .failure(let failure): error = presentableMessage(failure)
                }
            }
            .confirmationDialog(
                "Restore this backup?", isPresented: .init(get: { confirmation.source != nil }, set: { if !$0 { confirmation.cancel() } }),
                presenting: confirmation.source
            ) { _ in
                Button("Cancel", role: .cancel) { confirmation.cancel() }
                Button("Replace Vault", role: .destructive) {
                    guard let url = confirmation.confirm() else { return }
                    Task {
                        do { try await store.restoreBackup(from: url, into: vault) }
                        catch { self.error = presentableMessage(error) }
                    }
                }
            } message: { url in
                Text("\(url.lastPathComponent): " + BackupRestoreConfirmation.warning)
            }
    }
}

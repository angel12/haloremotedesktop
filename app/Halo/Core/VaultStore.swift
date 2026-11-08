import Foundation
import Observation

enum VaultPhase: Equatable {
    /// Registered but not created yet (an iCloud join still looking).
    case noVault
    case locked
    case unlocked
    case failed(String)
}

/// One vault: its core, its Keychain item, its library while unlocked and, for the
/// iCloud vault, its sync. Owned by `AppStore`; slow Rust calls run in detached tasks.
@MainActor
@Observable
final class VaultStore: Identifiable {
    let id: String
    private(set) var entry: VaultEntry
    private(set) var phase: VaultPhase = .locked {
        didSet {
            guard phase != oldValue else { return }
            syncLibrary()
            onPhaseChange?()
        }
    }
    /// Non-nil exactly while unlocked.
    private(set) var library: LibraryStore?
    /// The iCloud vault's sync; nil for Local vaults and when the core couldn't open.
    private(set) var sync: SyncController?
    private(set) var status = CoreStatus(quarantined: 0, unreadable: 0, newerSchema: 0)
    /// A notice for this vault's own section (a failed unlock, a restore).
    var message: String?

    /// Nil when the database couldn't be opened (`phase` is `.failed`).
    @ObservationIgnored private(set) var core: HaloCore?
    /// `vaults/<id>` under Halo's root: where a vault whose core can't open is recovered.
    @ObservationIgnored let dataDir: URL?
    /// The core failed to open because of its header, so a backup can replace it.
    @ObservationIgnored let recoverable: Bool
    /// This vault's Keychain item, `vault-key.<id>`.
    @ObservationIgnored let key: VaultKeyItem
    @ObservationIgnored private var bridge: CoreBridge?
    /// Called after `phase` changes, so the app can work out its own.
    @ObservationIgnored var onPhaseChange: (() -> Void)?
    /// Called with each new library (the app restores tabs into it).
    @ObservationIgnored var onLibrary: ((LibraryStore) -> Void)?
    @ObservationIgnored private let workspace: Workspace

    init(entry: VaultEntry, registry: VaultRegistry, keyStore: VaultKeyStore, dataDir: URL?,
         cloudContainer: String?, workspace: Workspace) {
        id = entry.id
        self.entry = entry
        key = VaultKeyItem(store: keyStore, vaultId: entry.id)
        self.dataDir = dataDir
        self.workspace = workspace
        let opened = Result(catching: { try registry.core(id: entry.id) })
        switch opened {
        case .success(let core):
            recoverable = false
            phase = Self.phase(of: core)
        case .failure(let error):
            recoverable = AppStore.recoveryIsAvailable(for: error)
            phase = .failed(presentableMessage(error))
        }
        guard case .success(let core) = opened else { return }
        self.core = core
        if entry.kind == .icloud {
            sync = SyncController(core: core, containerID: cloudContainer, key: key)
        }
        let bridge = CoreBridge { [weak self] change in
            Task { @MainActor in self?.apply(change) }
        }
        self.bridge = bridge
        core.setListener(listener: bridge)
        refreshStatus()
    }

    var name: String { entry.name }
    var isICloud: Bool { entry.kind == .icloud }

    static func phase(of core: HaloCore) -> VaultPhase {
        switch core.state() {
        case .noVault: .noVault
        case .locked: .locked
        case .unlocked: .unlocked
        case .failed: .failed("Halo core failed. Restart Halo to reopen the vault.")
        }
    }

    /// Reads the core's state again (after a change, an unlock or a lock).
    func refreshPhase() {
        guard let core else { return }
        phase = Self.phase(of: core)
        refreshStatus()
    }

    func updateEntry(_ entry: VaultEntry) { self.entry = entry }

    // MARK: Creating, unlocking, locking

    /// Creates the vault. Returns its Recovery Key and whether its key reached the Keychain.
    func create(passphrase: String) async throws -> (code: String, keySaved: Bool) {
        guard let core else { throw Self.noCore }
        let info = try await Task.detached { try core.createVault(passphrase: passphrase) }.value
        let saved = (try? key.save(key: info.key.bytes)) != nil
        refreshPhase()
        return (info.recoveryCode, saved)
    }

    enum KeyUnlock: Equatable {
        case unlocked
        case wrongKey
        case failed(String)
    }

    /// Unlocks with a key read from the Keychain.
    func unlock(withKey key: Data) async -> KeyUnlock {
        guard let core else { return .failed(Self.noCore.userMessage) }
        do {
            try await Task.detached { try core.unlockWithKey(key: key) }.value
        } catch let error as HaloError where error.kind == .wrongVaultKey {
            return .wrongKey
        } catch {
            return .failed(presentableMessage(error))
        }
        refreshPhase()
        snapshotIfDue()
        return .unlocked
    }

    /// Unlocks with a passphrase or Recovery Key and keeps the key for Face ID / Touch ID.
    /// Returns whether the key was saved.
    func unlock(_ call: @escaping @Sendable (HaloCore) throws -> KeyHandoff) async throws -> Bool {
        guard let core else { throw Self.noCore }
        let handoff = try await Task.detached { try call(core) }.value
        let saved = (try? key.save(key: handoff.bytes)) != nil
        refreshPhase()
        snapshotIfDue()
        return saved
    }

    func lock() {
        core?.lock()
        refreshPhase()
    }

    // MARK: Settings

    func changePassphrase(old: String, new: String) async throws {
        let core = try unlockedCore
        try await Task.detached { try core.changePassphrase(old: old, new: new) }.value
    }

    /// For a forgotten passphrase: the Recovery Key stands in for the old one.
    func resetPassphrase(recoveryCode: String, new: String) async throws {
        let core = try unlockedCore
        try await Task.detached { try core.resetPassphraseWithRecovery(code: recoveryCode, new: new) }.value
    }

    func regenerateRecoveryKey(passphrase: String) async throws -> String {
        let core = try unlockedCore
        return try await Task.detached { try core.regenerateRecoveryKey(passphrase: passphrase) }.value
    }

    /// Writes unreadable records (still encrypted) to a temporary file for sharing.
    func exportQuarantine() throws -> URL {
        let core = try unlockedCore
        let url = FileManager.default.temporaryDirectory.appending(path: "halo-unreadable-items.jsonl")
        _ = try core.exportQuarantine(path: url.path(percentEncoded: false))
        return url
    }

    // MARK: Backups

    /// Writes a copy of the whole vault (still encrypted) to a temporary file for saving.
    func exportBackup() async throws -> URL {
        guard let core else { throw Self.noCore }
        let day = Date.now.formatted(.iso8601.year().month().day())
        let url = FileManager.default.temporaryDirectory.appending(path: "\(entry.name) Backup \(day).halobackup")
        try await Task.detached { try core.exportBackup(path: url.path(percentEncoded: false)) }.value
        return url
    }

    /// Replaces the vault with the backup or snapshot at `path` (a local copy). The current
    /// vault is kept as a snapshot first; afterwards the vault is locked and opens with the
    /// backup's passphrase or Recovery Key.
    func replace(withBackupAt path: String) async throws {
        guard let core else { throw Self.noCore }
        try await sync?.beginRestore()
        do {
            try await Task.detached { try core.restoreBackup(path: path) }.value
        } catch {
            refreshPhase()
            let incomplete = (error as? HaloError)?.kind == .restoreIncomplete
            if incomplete { key.delete() }
            await sync?.finishRestore(resume: !incomplete)
            throw error
        }
        key.delete()
        refreshPhase()
        await sync?.finishRestore()
    }

    /// Daily snapshots, newest first; empty when there are none or they can't be read.
    func snapshots() -> [SnapshotInfo] {
        (try? core?.listSnapshots()) ?? []
    }

    /// Takes today's snapshot if it hasn't been taken yet. Failures are not shown: the
    /// next unlock tries again.
    func snapshotIfDue() {
        guard let core else { return }
        Task.detached(priority: .utility) { _ = try? core.snapshotIfDue() }
    }

    func refreshStatus() {
        guard let core else { return }
        do { status = try core.status() }
        catch { phase = .failed(presentableMessage(error)) }
    }

    // MARK: Private

    static let noCore = HaloError.Failed(kind: .unexpected, message: "Halo couldn't open this vault's data.", retryable: false)

    private var unlockedCore: HaloCore {
        get throws {
            guard let core, phase == .unlocked else {
                throw HaloError.Failed(kind: .locked, message: "\(entry.name) is locked.", retryable: false)
            }
            return core
        }
    }

    private func apply(_ change: ChangeSet) {
        library?.apply(change)
        // Unlocking, locking and vault changes can change sync's phase and ours.
        if change.vault {
            sync?.refresh()
            refreshPhase()
        }
    }

    /// A library exists exactly while unlocked; locking drops every cached name.
    private func syncLibrary() {
        if phase == .unlocked {
            if library == nil, let core {
                let library = LibraryStore(core: core, vaultId: id, workspace: workspace)
                self.library = library
                onLibrary?(library)
            }
        } else {
            library?.invalidatePublicKeyLoads()
            library = nil
            // Nothing may act on a locked vault, nor be hosted in another vault's library.
            if workspace.sheet?.vault == id { workspace.sheet = nil }
            if workspace.selection?.vault == id { workspace.selection = nil }
        }
    }
}

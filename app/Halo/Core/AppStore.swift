import Foundation
import Observation
import SwiftUI

enum AppPhase: Equatable {
    case loading
    /// No vault is set up.
    case welcome
    /// The first vault was just created; its Recovery Key is on screen.
    case recoveryKey(code: String)
    /// No vault is unlocked.
    case locked
    /// At least one vault is unlocked; locked ones show in their own sidebar sections.
    case unlocked
    /// Every vault failed to open, or Halo's list of vaults couldn't be read.
    case failed(String)
}

/// What adding a backup did.
enum BackupAddition {
    case added(VaultStore)
    /// A registered vault has the backup's vault id: Replace it or Keep Both.
    case clash(VaultStore)
}

/// The app-wide store: the vault registry, a `VaultStore` per vault, the session tabs
/// (which span vaults) and auto-lock. Slow Rust calls run in detached tasks; results
/// are applied on the main actor.
@MainActor
@Observable
final class AppStore {
    /// Changing phase clears `message`: a notice belongs to the screen that showed it.
    /// Set a notice for the new screen after assigning the phase.
    private(set) var phase: AppPhase = .loading {
        didSet {
            if phase != oldValue { message = nil }
            if phase != .unlocked { recoveryKeyGateShown = false }
        }
    }
    /// In sidebar order.
    private(set) var vaults: [VaultStore] = []
    /// The open tabs; they keep running while vaults are locked.
    private(set) var sessions: SessionStore?
    private(set) var busy = false
    /// True while a Face ID / Touch ID prompt may be on screen; its sheet makes the
    /// scene inactive, which must not count as leaving on macOS.
    private(set) var authenticating = false
    /// The last user-facing error or notice; views show it and may clear it.
    var message: String?
    /// True while a newly generated Recovery Key waits for confirmation (Settings, a new
    /// vault's sheet); like the setup screen, it suppresses auto-lock. Cleared whenever
    /// the app leaves `.unlocked`.
    var recoveryKeyGateShown = false
    /// False when this build has no iCloud container (ad-hoc and test builds).
    let cloudAvailable: Bool
    /// Selection, search, sheet and collapsed sections, shared by every vault's library.
    let workspace = Workspace()
    /// The vault the lock screen's passphrase and Recovery Key fields unlock; nil means
    /// the first locked one.
    var unlockTargetId: String?
    /// The vault Settings opens on (Vault Settings… sets it).
    var settingsVaultId: String?

    @ObservationIgnored let autoLock: AutoLock
    @ObservationIgnored private var registry: VaultRegistry?
    @ObservationIgnored private let root: URL
    @ObservationIgnored private let keyStore: VaultKeyStore
    @ObservationIgnored private let cloudContainer: String?
    @ObservationIgnored private let tabsURL: URL?
    @ObservationIgnored private var started = false
    /// True while Welcome creates the first vault, so a listener-driven `.unlocked`
    /// can't flash before the Recovery Key screen.
    @ObservationIgnored private var creating = false
    @ObservationIgnored private var wasInBackground = false

    /// `root` is Halo's folder (`vaults.json`, `vaults/`, `session-tabs.json`).
    /// `remembersTabs` false keeps tabs in memory (tests). `cloudContainer` nil or empty
    /// leaves iCloud sync unavailable (tests, ad-hoc builds).
    init(root: URL, keyStore: VaultKeyStore, autoLock: AutoLock = AutoLock(), cloudContainer: String? = nil,
         remembersTabs: Bool = false) {
        self.root = root
        self.keyStore = keyStore
        self.autoLock = autoLock
        self.cloudContainer = cloudContainer
        cloudAvailable = !(cloudContainer ?? "").isEmpty
        tabsURL = remembersTabs ? root.appending(path: TabsFile.fileName) : nil
        sessions = SessionStore(dataDir: remembersTabs ? root : nil)
        do {
            registry = try VaultRegistry.open(rootDir: root.path(percentEncoded: false))
        } catch {
            phase = .failed(presentableMessage(error))
        }
        sessions?.cores = { [weak self] in self?.vaults.compactMap { $0.core } ?? [] }
        sessions?.libraryFor = { [weak self] id in self?.vault(id)?.library }
        sessions?.vaultName = { [weak self] id in self?.vault(id)?.name }
        sessions?.showsVaultNames = { [weak self] in (self?.vaults.count ?? 0) > 1 }
        if let registry {
            vaults = registry.vaults().map { makeVault($0, registry: registry) }
        }
    }

    static func makeDefault() -> AppStore {
        let config = LaunchConfig.current()
        let store = AppStore(root: config.dataDir, keyStore: config.keyStore,
                             cloudContainer: SyncController.containerFromBundle(), remembersTabs: true)
        store.sessions?.startNetworkMonitor()
        store.sessions?.startMemoryWarnings()
        return store
    }

    static func recoveryIsAvailable(for error: Error) -> Bool {
        (error as? HaloError)?.kind == .corruptHeader
    }

    // MARK: Vaults

    func vault(_ id: String?) -> VaultStore? {
        guard let id else { return nil }
        return vaults.first { $0.id == id }
    }

    /// The vault menus, Settings and new items act on: the one whose sheet is open, else
    /// the selection's, else the first unlocked one.
    var focusedVault: VaultStore? {
        let unlocked = vaults.filter { $0.phase == .unlocked }
        return unlocked.first { $0.id == workspace.sheet?.vault }
            ?? unlocked.first { $0.id == workspace.selection?.vault }
            ?? unlocked.first
    }

    /// The focused vault's library; non-nil exactly while the app is unlocked.
    var library: LibraryStore? {
        phase == .unlocked ? focusedVault?.library : nil
    }

    /// The iCloud vault's sync, if there is an iCloud vault.
    var sync: SyncController? {
        vaults.first { $0.isICloud }?.sync
    }

    var status: CoreStatus {
        focusedVault?.status ?? CoreStatus(quarantined: 0, unreadable: 0, newerSchema: 0)
    }

    /// A vault failed to open because of its header, so a backup can recover it.
    var canRecoverFromBackup: Bool {
        vaults.contains { $0.recoverable }
    }

    // MARK: Lifecycle

    func start() async {
        guard !started, registry != nil else { return }
        started = true
        if let sync { Task { await sync.start() } }
        // Spec §6 step 1: an upgraded install's saved tabs belong to its one vault.
        if let tabsURL, vaults.count == 1 { TabsFile.addVaultIds(at: tabsURL, vaultId: vaults[0].id) }
        derivePhase()
        if phase == .locked { await unlockWithBiometrics() }
    }

    /// Welcome: creates the first vault and shows its Recovery Key. An iCloud vault (Join
    /// found none in iCloud) is made on the join's entry and then turns sync on.
    func createVault(passphrase: String, kind: VaultKind = .local, name: String = "Halo") async {
        guard !busy else { return }
        busy = true
        creating = true
        defer {
            busy = false
            creating = false
        }
        do {
            let (vault, code, saved) = try await addVault(kind: kind, name: name, passphrase: passphrase)
            phase = .recoveryKey(code: code)
            if !saved { message = Self.biometricsUnavailable }
            if let sync = vault.sync { Task { await sync.turnOn() } }
        } catch {
            message = presentableMessage(error)
        }
    }

    /// Registers a vault and creates it, with its name in the encrypted record too. Returns
    /// its Recovery Key; a vault that fails to create is unregistered again. An iCloud vault
    /// reuses an entry still being joined, and keeps that entry's name.
    func addVault(kind: VaultKind, name: String, passphrase: String) async throws
        -> (vault: VaultStore, code: String, keySaved: Bool) {
        guard let registry else { throw Self.noRegistry }
        let vault: VaultStore
        if kind == .icloud, let joining = vaults.first(where: { $0.isICloud && $0.phase == .noVault }) {
            vault = joining
        } else {
            let entry = try kind == .icloud ? registry.addIcloud() : registry.createLocal(name: name)
            vault = makeVault(entry, registry: registry)
            vaults.append(vault)
        }
        do {
            let (code, saved) = try await vault.create(passphrase: passphrase)
            return (vault, code, saved)
        } catch {
            if vault.phase == .noVault { forget(vault, deleteData: true) }
            throw error
        }
    }

    func confirmRecoveryKeySaved() {
        guard case .recoveryKey = phase else { return }
        derivePhase(leavingRecoveryKey: true)
    }

    /// Join iCloud Vault…: registers the iCloud vault (or reuses one still being joined)
    /// for `JoinVaultView`. Nil, with `message`, when it can't be registered.
    func beginICloudJoin() -> VaultStore? {
        if let joining = vaults.first(where: { $0.isICloud && $0.phase == .noVault }) { return joining }
        guard let registry else { return nil }
        do {
            let vault = makeVault(try registry.addIcloud(), registry: registry)
            vaults.append(vault)
            return vault
        } catch {
            message = presentableMessage(error)
            return nil
        }
    }

    /// Leaving Join: sync goes off and the entry goes, unless iCloud's vault arrived meanwhile.
    func abandonICloudJoin() async {
        guard let vault = vaults.first(where: { $0.isICloud && $0.phase == .noVault }) else { return }
        await vault.sync?.abandonJoin()
        guard vault.phase == .noVault else { return }
        forget(vault, deleteData: true)
    }

    /// New Local Vault… or a new iCloud vault (Join found none) beside the others. Returns
    /// its Recovery Key, or nil with `message` set. An iCloud vault then turns sync on.
    func createAnotherVault(kind: VaultKind, name: String, passphrase: String) async -> String? {
        guard !busy else { return nil }
        busy = true
        defer { busy = false }
        do {
            let (vault, code, saved) = try await addVault(kind: kind, name: name, passphrase: passphrase)
            message = saved ? nil : Self.biometricsUnavailable
            if let sync = vault.sync { Task { await sync.turnOn() } }
            return code
        } catch {
            message = presentableMessage(error)
            return nil
        }
    }

    /// Restore Backup… beside other vaults: adds it as a new Local vault, or reports the
    /// vault it shares an id with, so the person picks Replace or Keep Both.
    func addBackup(from url: URL, keepBoth: Bool = false) async throws -> BackupAddition {
        try await withLocalCopy(of: url) { path in try await self.addBackup(at: path, keepBoth: keepBoth) }
    }

    /// Renames an unlocked vault: its encrypted name and the sidebar's copy. A locked
    /// vault is refused: its older encrypted name would win back on the next unlock.
    func renameVault(_ id: String, to name: String) {
        guard let registry, let vault = vault(id), vault.phase == .unlocked else { return }
        do {
            try registry.rename(id: id, name: name)
            refreshEntries()
        } catch {
            vault.message = presentableMessage(error)
        }
    }

    /// Removes a vault from this device: its tabs close, its sync stops, and its folder and
    /// Keychain item go. An iCloud vault's data stays in iCloud and can be joined again,
    /// except changes not yet sent: the Remove sheet asks first (`VaultStore.removalCheck`).
    func removeVault(_ id: String) async {
        guard let vault = vault(id) else { return }
        await vault.sync?.shutDown()
        forget(vault, deleteData: true)
    }

    // MARK: Copy and move between vaults (spec §3.5, §4.3)

    /// Copies or moves nodes (with their descendants) into vault `target` under `parent`
    /// (nil: top level). Both vaults must be unlocked. A move trashes the originals only
    /// after the copy committed (restorable from the source's Trash).
    func transfer(_ nodes: [String], from source: String, to target: String, parent: String?, copy: Bool) async {
        guard let registry, source != target, !nodes.isEmpty,
              let from = vault(source), let to = vault(target) else { return }
        guard to.phase == .unlocked else {
            from.library?.message = "Unlock \(to.name) first."
            return
        }
        guard from.phase == .unlocked else {
            to.library?.message = "Unlock \(from.name) first."
            return
        }
        do {
            if copy {
                _ = try await Task.detached {
                    try registry.copyNodes(from: source, nodeIds: nodes, to: target, toParent: parent)
                }.value
            } else {
                let outcome = try await Task.detached {
                    try registry.moveNodes(from: source, nodeIds: nodes, to: target, toParent: parent)
                }.value
                if !outcome.sourceTrashed {
                    from.message = "Copied to \(to.name), but the originals couldn't be moved to Trash."
                }
            }
        } catch {
            from.library?.message = presentableMessage(error)
        }
        // Both trees changed; refresh even if a core's listener stayed quiet.
        let changed = ChangeSet(nodes: [], structure: true, credentials: true, vault: false)
        from.library?.apply(changed)
        if !copy { from.library?.clearSelectionIfGone() }
        to.library?.apply(changed)
        if let parent { to.library?.expandedFolders.insert(parent) }
        workspace.collapsed.remove(target)
    }

    /// Sidebar nodes dropped onto `parent` in vault `target`: nodes of that vault move
    /// within it; others move between vaults, or copy with `copy` (⌥ on the Mac).
    func drop(_ drags: [NodeDrag], into target: String, parent: String?, copy: Bool) -> Bool {
        guard !drags.isEmpty else { return false }
        let here = drags.filter { $0.vault == target }.map(\.node)
        if !here.isEmpty, let library = vault(target)?.library { library.move(here, into: parent) }
        let away = Dictionary(grouping: drags.filter { $0.vault != target }, by: \.vault)
        for (source, nodes) in away {
            let ids = nodes.map(\.node)
            Task { await transfer(ids, from: source, to: target, parent: parent, copy: copy) }
        }
        return true
    }

    // MARK: Unlocking and locking

    /// One Face ID / Touch ID prompt ("Unlock Halo") reads every locked vault's key; each
    /// vault whose key is there unlocks. The item from before multiple vaults is read too
    /// and moves to the vault it opens (spec §6 step 4).
    func unlockWithBiometrics() async {
        let locked = vaults.filter { $0.phase == .locked }
        guard !busy, !locked.isEmpty else { return }
        busy = true
        authenticating = true
        defer {
            busy = false
            authenticating = false
        }
        let keys: [String: Data]
        do {
            keys = try await keyStore.load(accounts: locked.map(\.key.account) + [VaultKeyAccount.legacy],
                                           reason: "Unlock Halo")
        } catch {
            message = presentableMessage(error)
            return
        }
        // The pre-multi-vault item is offered to each vault without its own item until one
        // accepts it; it goes only once saved under its owner, or when every vault refused it.
        var legacy = keys[VaultKeyAccount.legacy]
        var legacyFailed = false
        var notices: [(VaultStore, String)] = []
        for vault in locked {
            if let own = keys[vault.key.account] {
                switch await vault.unlock(withKey: own) {
                case .unlocked: break
                case .wrongKey:
                    vault.key.delete()
                    notices.append((vault, "Use your passphrase to unlock this vault."))
                case .failed(let text): notices.append((vault, text))
                }
            } else if let candidate = legacy {
                switch await vault.unlock(withKey: candidate) {
                case .unlocked:
                    legacy = nil
                    if (try? vault.key.save(key: candidate)) != nil {
                        keyStore.delete(account: VaultKeyAccount.legacy)
                    } else {
                        notices.append((vault, Self.biometricsUnavailable))
                    }
                case .wrongKey: break
                case .failed(let text):
                    legacyFailed = true
                    notices.append((vault, text))
                }
            }
        }
        let legacyRefused = legacy != nil && !legacyFailed
        if legacyRefused { keyStore.delete(account: VaultKeyAccount.legacy) }
        derivePhase()
        if phase == .locked {
            message = notices.first?.1 ?? (legacyRefused ? "Use your passphrase to unlock this vault." : nil)
        } else {
            for (vault, text) in notices { vault.message = text }
        }
    }

    /// Unlocks vault `id`, else the first locked vault.
    func unlockWithPassphrase(_ passphrase: String, vault id: String? = nil) async -> Bool {
        await unlock(id) { core in try core.unlockWithPassphrase(passphrase: passphrase) }
    }

    func unlockWithRecovery(_ code: String, vault id: String? = nil) async -> Bool {
        await unlock(id) { core in try core.unlockWithRecovery(code: code) }
    }

    /// Lock and auto-lock lock every vault.
    func lock() {
        for vault in vaults { vault.lock() }
        derivePhase()
    }

    func scenePhaseChanged(_ scenePhase: ScenePhase) {
        switch scenePhase {
        case .active:
            // Prompt only right after an auto-lock: the Face ID sheet itself makes the
            // scene inactive, so prompting on every return would loop after a cancel.
            // Always consume the pending leave, but never auto-lock on the Recovery Key screen.
            if wasInBackground {
                wasInBackground = false
                sessions?.willEnterForeground()
            }
            // macOS apps rarely reach `.background`, so fetch on every return.
            sync?.foregrounded()
            let shouldLock = autoLock.shouldLockOnReturn()
            if shouldLock, !isShowingRecoveryKey {
                lock()
                Task { await unlockWithBiometrics() }
            }
        case .background:
            autoLock.didLeave()
            wasInBackground = true
            sessions?.didEnterBackground()
        case .inactive:
            // iOS: only a real backgrounding counts as leaving; the Face ID sheet and the
            // app switcher make the scene `.inactive`, which would loop with a 0-second
            // timeout. macOS apps rarely reach `.background`, so switching away (inactive)
            // counts, except while our own Touch ID prompt is up.
            #if os(macOS)
            if !authenticating { autoLock.didLeave() }
            #endif
            break
        @unknown default:
            break
        }
    }

    // MARK: Settings (the focused vault unless one is named)

    func changePassphrase(old: String, new: String, vault id: String? = nil) async throws {
        try await unlockedVault(id).changePassphrase(old: old, new: new)
    }

    /// For a forgotten passphrase: the Recovery Key stands in for the old one.
    func resetPassphrase(recoveryCode: String, new: String, vault id: String? = nil) async throws {
        try await unlockedVault(id).resetPassphrase(recoveryCode: recoveryCode, new: new)
    }

    /// Regenerates the Recovery Key with the gate up for the whole call, so auto-lock
    /// cannot fire in the window where the old key is dead and the new one isn't shown.
    /// Throws `.locked` when not unlocked. A failure lowers the gate. On success the gate
    /// stays up and the code is returned, unless the gate was dropped meanwhile (a lock,
    /// even one followed by a fast unlock): then nil, flag down.
    func regenerateRecoveryKeyBehindGate(passphrase: String, vault id: String? = nil) async throws -> String? {
        let vault = try unlockedVault(id)
        raiseRecoveryKeyGate()
        let code: String
        do {
            code = try await vault.regenerateRecoveryKey(passphrase: passphrase)
        } catch {
            recoveryKeyGateShown = false
            throw error
        }
        guard phase == .unlocked, vault.phase == .unlocked, recoveryKeyGateShown else {
            recoveryKeyGateShown = false
            return nil
        }
        return code
    }

    func exportQuarantine(vault id: String? = nil) throws -> URL {
        try unlockedVault(id).exportQuarantine()
    }

    /// A plain-text report with no addresses or secrets.
    func diagnosticsReport() throws -> URL {
        let info = Bundle.main.infoDictionary
        let version = "\(info?["CFBundleShortVersionString"] as? String ?? "?") (\(info?["CFBundleVersion"] as? String ?? "?"))"
        let report = """
        Halo diagnostics
        App version: \(version)
        OS: \(ProcessInfo.processInfo.operatingSystemVersionString)
        Vault: \(phase == .unlocked ? "unlocked" : "locked")
        Vaults: \(vaults.count)
        Unreadable items: \(status.quarantined)
        Items needing a newer version: \(status.unreadable + status.newerSchema)
        """
        let url = FileManager.default.temporaryDirectory.appending(path: "halo-diagnostics.txt")
        try report.write(to: url, atomically: true, encoding: .utf8)
        return url
    }

    // MARK: Backups

    /// Writes a copy of a vault (still encrypted) to a temporary file for saving.
    func exportBackup(vault id: String? = nil) async throws -> URL {
        guard let vault = vault(id) ?? focusedVault ?? vaults.first(where: { $0.core != nil }) else {
            throw VaultStore.noCore
        }
        return try await vault.exportBackup()
    }

    /// Restores a backup or snapshot. Into a named vault, or by default the vault the
    /// failed screen can recover, else the focused vault: the vault is replaced (kept as a
    /// snapshot first) and locked. On Welcome the backup is added as a new vault.
    func restoreBackup(from url: URL, into id: String? = nil) async throws {
        guard !busy else { throw VaultStore.noCore }
        busy = true
        defer { busy = false }
        let restored: VaultStore = try await withLocalCopy(of: url) { path in
            if let target = self.vault(id) ?? self.defaultRestoreTarget {
                if target.core == nil { return try await self.recover(target, from: path) }
                try await target.replace(withBackupAt: path)
                return target
            }
            switch try await self.addBackup(at: path) {
            case .added(let vault): return vault
            case .clash: return try await self.addBackup(at: path, keepBoth: true).vault
            }
        }
        derivePhase()
        let notice = "Backup restored. Unlock it with the passphrase it was made with."
        if phase == .locked {
            message = notice
        } else if restored.phase == .locked {
            restored.message = notice
        }
    }

    /// Adds a backup as a new Local vault, left locked. With `keepBoth` it gets a fresh id
    /// even though a registered vault shares its vault id; without, that case is a clash.
    func addBackup(at path: String, keepBoth: Bool = false) async throws -> BackupAddition {
        guard let registry else { throw Self.noRegistry }
        let added: BackupAdd
        if keepBoth {
            added = .added(entry: try await Task.detached { try registry.addFromBackupKeepBoth(path: path) }.value)
        } else {
            added = try await Task.detached { try registry.addFromBackup(path: path) }.value
        }
        switch added {
        case .added(let entry):
            let vault = makeVault(entry, registry: registry)
            vaults.append(vault)
            derivePhase()
            return .added(vault)
        case .alreadyRegistered(let existingId):
            guard let existing = vault(existingId) else { throw VaultStore.noCore }
            return .clash(existing)
        }
    }

    /// Daily snapshots of a vault, newest first.
    func snapshots(vault id: String? = nil) -> [SnapshotInfo] {
        (vault(id) ?? focusedVault)?.snapshots() ?? []
    }

    /// Raises the Recovery Key gate flag, but only while unlocked: a lock that landed
    /// while a regenerate was running has already cleared it and must stay cleared.
    @discardableResult
    func raiseRecoveryKeyGate() -> Bool {
        guard phase == .unlocked else { return false }
        recoveryKeyGateShown = true
        return true
    }

    /// New Computer / New Folder are allowed only with a library, no sheet up (menu
    /// commands and iPad keyboard shortcuts stay live under one) and no Recovery Key gate.
    var canCreateItems: Bool {
        library != nil && workspace.sheet == nil && !recoveryKeyGateShown
    }

    /// The sheet to present: the workspace's, while its vault has a library. A sheet whose
    /// vault locked is never shown in another vault's library.
    var openSheet: VaultSheet? {
        get {
            guard let sheet = workspace.sheet, vault(sheet.vault)?.library != nil else { return nil }
            return sheet
        }
        set { workspace.sheet = newValue }
    }

    /// Sidebar header drag: puts vault `id` where `target` is, and saves the order.
    func moveVault(_ id: String, before target: String) {
        guard id != target, let registry,
              let from = vaults.firstIndex(where: { $0.id == id }),
              let to = vaults.firstIndex(where: { $0.id == target }) else { return }
        var next = vaults
        next.insert(next.remove(at: from), at: to)
        do {
            try registry.reorder(ids: next.map { $0.id })
            vaults = next
        } catch {
            message = presentableMessage(error)
        }
    }

    // MARK: Private

    static let biometricsUnavailable =
        "Face ID / Touch ID unlock isn't available on this device; use your passphrase."

    private static let noRegistry = HaloError.Failed(
        kind: .unexpected, message: "Halo couldn't open its list of vaults.", retryable: false)

    private var isShowingRecoveryKey: Bool {
        if case .recoveryKey = phase { return true }
        return recoveryKeyGateShown && phase == .unlocked
    }

    private func makeVault(_ entry: VaultEntry, registry: VaultRegistry) -> VaultStore {
        let vault = VaultStore(
            entry: entry, registry: registry, keyStore: keyStore,
            dataDir: root.appending(path: "vaults/\(entry.id)", directoryHint: .isDirectory),
            cloudContainer: cloudContainer, workspace: workspace)
        vault.onPhaseChange = { [weak self] in self?.derivePhase() }
        vault.onLibrary = { [weak self, weak vault] library in
            guard let self else { return }
            if let vault { self.adoptName(of: vault) }
            self.sessions?.restoreIfNeeded(library: library)
        }
        return vault
    }

    /// Reads names and order back from the registry.
    private func refreshEntries() {
        guard let registry else { return }
        for entry in registry.vaults() { vault(entry.id)?.updateEntry(entry) }
    }

    /// An unlocked vault's encrypted name wins over the sidebar's copy (a rename on another
    /// device, or the iCloud vault just joined).
    private func adoptName(of vault: VaultStore) {
        guard let registry, let core = vault.core,
              let name = (try? core.vaultName()) ?? nil, name != vault.name else { return }
        try? registry.setCachedName(id: vault.id, name: name)
        refreshEntries()
    }

    /// Unregisters a vault (with `deleteData`, its folder goes too).
    private func forget(_ vault: VaultStore, deleteData: Bool) {
        do {
            try registry?.remove(id: vault.id, deleteData: deleteData)
        } catch {
            message = presentableMessage(error)
            return
        }
        sessions?.removeVault(vault.id)
        if workspace.selection?.vault == vault.id { workspace.selection = nil }
        if workspace.sheet?.vault == vault.id { workspace.sheet = nil }
        vaults.removeAll { $0.id == vault.id }
        if deleteData { vault.key.delete() }
        derivePhase()
    }

    private func unlockedVault(_ id: String?) throws -> VaultStore {
        guard phase == .unlocked, let vault = vault(id) ?? focusedVault, vault.phase == .unlocked else {
            throw HaloError.Failed(kind: .locked, message: "The vault is locked.", retryable: false)
        }
        return vault
    }

    private func unlock(_ id: String?, _ call: @escaping @Sendable (HaloCore) throws -> KeyHandoff) async -> Bool {
        let target = vault(unlockTargetId).flatMap { $0.phase == .locked ? $0 : nil }
        guard !busy, let vault = vault(id) ?? target ?? vaults.first(where: { $0.phase == .locked }),
              vault.phase == .locked else { return false }
        busy = true
        defer { busy = false }
        do {
            let saved = try await vault.unlock(call)
            derivePhase()
            if !saved { message = Self.biometricsUnavailable }
            return true
        } catch {
            if phase == .locked { message = presentableMessage(error) } else { vault.message = presentableMessage(error) }
            return false
        }
    }

    /// The vault a restore replaces when none is named: on the failed screen the one that
    /// can be recovered; nil on Welcome (the backup is added); else the focused vault.
    private var defaultRestoreTarget: VaultStore? {
        switch phase {
        case .failed: vaults.first { $0.recoverable }
        case .welcome, .loading, .recoveryKey: nil
        case .locked, .unlocked: focusedVault ?? vaults.first { $0.core != nil && $0.phase != .noVault }
        }
    }

    /// A vault whose header is damaged: Rust rewrites its database from the backup, then
    /// the vault is opened again.
    private func recover(_ vault: VaultStore, from path: String) async throws -> VaultStore {
        guard let registry, let dir = vault.dataDir else { throw Self.noRegistry }
        let dataPath = dir.path(percentEncoded: false)
        try await Task.detached { try recoverBackup(dataDir: dataPath, path: path) }.value
        let reopened = makeVault(vault.entry, registry: registry)
        if let index = vaults.firstIndex(where: { $0.id == vault.id }) { vaults[index] = reopened }
        reopened.key.delete()
        await reopened.sync?.finishRestore()
        return reopened
    }

    /// Runs `body` on a temporary copy of `url`: a file from the open panel is readable
    /// only inside its security scope, and Rust reads the copy.
    private func withLocalCopy<T>(of url: URL, _ body: (String) async throws -> T) async throws -> T {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        let copy = FileManager.default.temporaryDirectory.appending(path: "halo-restore-\(UUID().uuidString).sqlite")
        try FileManager.default.copyItem(at: url, to: copy)
        defer { try? FileManager.default.removeItem(at: copy) }
        return try await body(copy.path(percentEncoded: false))
    }

    /// The app's phase from its vaults' (spec §4.1).
    private func derivePhase(leavingRecoveryKey: Bool = false) {
        guard started, registry != nil, !creating else { return }
        if case .recoveryKey = phase, !leavingRecoveryKey { return }
        let wasWelcome = phase == .welcome
        let setUp = vaults.filter { $0.phase != .noVault }
        let next: AppPhase
        if setUp.isEmpty {
            next = .welcome
        } else if setUp.contains(where: { $0.phase == .unlocked }) {
            next = .unlocked
        } else if let failure = Self.allFailed(setUp) {
            next = .failed(failure)
        } else {
            next = .locked
        }
        phase = next
        // Joining from iCloud: the vault arrived and needs its passphrase.
        if wasWelcome, next == .locked, setUp.contains(where: { $0.isICloud }) {
            message = "Enter your vault's passphrase or Recovery Key to finish joining."
        }
    }

    /// The first failure, when every vault failed.
    private static func allFailed(_ vaults: [VaultStore]) -> String? {
        var first: String?
        for vault in vaults {
            guard case .failed(let text) = vault.phase else { return nil }
            first = first ?? text
        }
        return first
    }
}

private extension BackupAddition {
    /// The added vault (a keep-both add never clashes).
    var vault: VaultStore {
        switch self {
        case .added(let vault), .clash(let vault): vault
        }
    }
}

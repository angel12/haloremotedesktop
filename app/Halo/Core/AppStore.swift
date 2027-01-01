import Foundation
import Observation
import os
import SwiftUI

let vaultLog = Logger(subsystem: "com.spencermcguire.halord", category: "vault")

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
    /// Server accounts, one per server (server spec §5.1).
    private(set) var servers: [ServerStore] = []
    /// Per vault: the newest member-list request, and whether one of them came with Rust's event.
    @ObservationIgnored private var membersGenerations: [String: Int] = [:]
    @ObservationIgnored private var membersVerified: Set<String> = []
    /// The Server… sheet: Add Vault, Welcome, a `halo://server` link or Sign In Again.
    var serverSignIn: ServerSignInRequest?
    /// The sheet is past its form (signed in, setting up): links are ignored meanwhile.
    var serverSignInInProgress = false
    /// Move to Server, per iCloud vault entry, while it runs or waits (server spec §5.4).
    var moves: [String: MoveState] = [:]
    /// The open tabs; they keep running while vaults are locked.
    private(set) var sessions: SessionStore?
    private var working = false
    private var serverUnlockGeneration: UInt64?
    private var verifyingServerSecret = false
    var busy: Bool { working || serverUnlockGeneration != nil }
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
    let workspace: Workspace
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
    /// Wrong passphrases and Recovery Keys in a row, kept in Halo's folder.
    @ObservationIgnored private var throttle: UnlockThrottle
    @ObservationIgnored private let throttleURL: URL
    @ObservationIgnored private var started = false
    /// True while Welcome creates the first vault, so a listener-driven `.unlocked`
    /// can't flash before the Recovery Key screen.
    @ObservationIgnored private var creating = false
    @ObservationIgnored private var wasInBackground = false
    @ObservationIgnored private var lockGeneration: UInt64 = 0
    /// When each server account's Halo passphrase was last entered.
    @ObservationIgnored let passphrases: PassphraseSchedule
    /// Moves whose upload finished, waiting for iCloud before they finish: entry → account.
    @ObservationIgnored private var pendingFinishes: [String: String] = [:]
    /// Entries whose finish is running: a second call (a send and a launch retry at once)
    /// returns at once.
    @ObservationIgnored private var finishing: Set<String> = []
    /// The Rust call that switches an entry to the server (tests replace it: no iCloud there).
    @ObservationIgnored var finishMoveCall: @Sendable (ServerAccount, String) throws -> VaultEntry = { account, id in
        try account.finishMoveToServer(entryId: id)
    }
    /// Whether the CloudKit driver has sent everything, the move's settings change too,
    /// after asking it to send (tests replace it: no iCloud there).
    @ObservationIgnored var iCloudHasSent: @MainActor (VaultStore) async -> Bool = { vault in
        guard let sync = vault.sync else { return true }
        if !sync.allSent { await sync.sendForMove() }
        return sync.allSent
    }

    /// `root` is Halo's folder (`vaults.json`, `vaults/`, `session-tabs.json`, `layout.json`).
    /// `remembersTabs` false keeps tabs and the screen's layout in memory (tests). `cloudContainer` nil or empty
    /// leaves iCloud sync unavailable (tests, ad-hoc builds).
    init(root: URL, keyStore: VaultKeyStore, autoLock: AutoLock = AutoLock(), cloudContainer: String? = nil,
         remembersTabs: Bool = false, defaults: UserDefaults = .standard) {
        self.root = root
        passphrases = PassphraseSchedule(defaults: defaults)
        self.keyStore = keyStore
        self.autoLock = autoLock
        self.cloudContainer = cloudContainer
        cloudAvailable = !(cloudContainer ?? "").isEmpty
        tabsURL = remembersTabs ? root.appending(path: TabsFile.fileName) : nil
        throttleURL = root.appending(path: UnlockThrottle.fileName)
        throttle = UnlockThrottle.load(from: throttleURL)
        workspace = Workspace(layoutFile: remembersTabs ? root.appending(path: ScreenLayout.fileName) : nil)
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
            // Listeners first: `resume` (at the first unlock) may rotate a token at once.
            do {
                servers = try registry.serverAccounts().map(makeServer)
            } catch {
                message = presentableMessage(error)
            }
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
        resumePendingMoves()
        #if DEBUG
        // Use the real creation path in an isolated UI-test store. Never
        // seed an existing vault, a Keychain-backed store or a relaunch.
        let args = UserDefaults.standard
        if phase == .welcome, keyStore is NullKeyStore,
           let name = args.string(forKey: "HaloTestDataName"), name.hasPrefix("uitest-"),
           UUID(uuidString: String(name.dropFirst(7))) != nil,
           root == LaunchConfig.dataDirectory, args.bool(forKey: "HaloResetData"),
           args.bool(forKey: "HaloSeedTestVault") {
            await createVault(passphrase: "correct horse battery")
            confirmRecoveryKeySaved()
        } else {
            await DemoData.seedIfAsked(self)
        }
        #endif
    }

    /// Welcome: creates the first vault and shows its Recovery Key. An iCloud vault (Join
    /// found none in iCloud) is made on the join's entry and then turns sync on.
    func createVault(passphrase: String, kind: VaultKind = .local, name: String = "Halo") async {
        guard !busy else { return }
        working = true
        creating = true
        defer {
            working = false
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
        working = true
        defer { working = false }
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
        guard !drags.isEmpty, vault(target)?.canEdit != false else { return false }
        let here = drags.filter { $0.vault == target }.map(\.node)
        if !here.isEmpty, let library = vault(target)?.library { library.move(here, into: parent) }
        let away = Dictionary(grouping: drags.filter { $0.vault != target }, by: \.vault)
        for (source, nodes) in away {
            let ids = nodes.map(\.node)
            // A Viewer's vault can't lose items: dragging out of it copies.
            let copy = copy || vault(source)?.canEdit == false
            Task { await transfer(ids, from: source, to: target, parent: parent, copy: copy) }
        }
        return true
    }

    // MARK: Unlocking and locking

    /// One Face ID / Touch ID prompt ("Unlock Halo") reads every locked vault's key; each
    /// vault whose key is there unlocks. The item from before multiple vaults is read too
    /// and moves to the vault it opens (spec §6 step 4).
    func unlockWithBiometrics() async {
        let generation = lockGeneration
        let locked = vaults.filter { $0.phase == .locked }
        let waiting = servers.filter { !$0.resumed && !$0.needsSignIn }
        let devices = Dictionary(uniqueKeysWithValues: servers.map { ($0.id, $0.info.deviceId) })
        guard !busy, !locked.isEmpty || !waiting.isEmpty else { return }
        working = true
        var localPhase = true
        defer { if localPhase { working = false } }
        let keys: [String: Data]
        do {
            authenticating = true
            defer { authenticating = false }
            keys = try await keyStore.load(accounts: locked.map(\.key.account) + [VaultKeyAccount.legacy]
                                           + serverItems(resuming: waiting),
                                           reason: "Unlock Halo")
        } catch {
            message = presentableMessage(error)
            return
        }
        guard generation == lockGeneration else { return }
        // The pre-multi-vault item is offered to each vault without its own item until one
        // accepts it; it goes only once saved under its owner, or when every vault refused it.
        var legacy = keys[VaultKeyAccount.legacy]
        var legacyRefusals = Set<String>()
        var notices: [(VaultStore, String)] = []
        func unlockLocal(_ vault: VaultStore) async {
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
                case .wrongKey: legacyRefusals.insert(vault.id)
                case .failed(let text):
                    notices.append((vault, text))
                }
            }
        }

        // Rust may already have switched an entry while Swift is still
        // shutting down its iCloud driver. Reconcile before choosing its key.
        var pending = Set(servers.flatMap { $0.account.pendingMoves() })
        for entry in registry?.vaults() ?? [] where entry.isServer && vault(entry.id)?.isICloud == true {
            pending.insert(entry.id)
        }
        for vault in locked where !vault.isServer && !pending.contains(vault.id) {
            await unlockLocal(vault)
            guard generation == lockGeneration else { vault.lock(); return }
        }
        derivePhase()

        if !waiting.isEmpty || !pending.isEmpty || servers.contains(where: { keys[$0.privateKeyAccount] != nil }) {
            localPhase = false
            working = false
            serverUnlockGeneration = generation
            await beginAccountChange()
            defer { endServerUnlock(generation) }
            guard generation == lockGeneration else { return }
            let unlocked = await resumeServers(waiting, devices: devices, keys: keys, generation: generation)
            guard generation == lockGeneration else { return }
            // Hold the queue through grant unlock. Sign-out must lock the vault last.
            for original in locked where original.isServer || pending.contains(original.id) {
                guard let vault = vault(original.id), vault.phase == .locked else { continue }
                if let id = vault.serverAccountId {
                    guard unlocked.contains(id), let server = server(id) else { continue }
                    do {
                        try await vault.unlock(fromGrantOf: server.account)
                        if generation == lockGeneration { noteOpened(vault, on: server) }
                    } catch { notices.append((vault, presentableMessage(error))) }
                    guard generation == lockGeneration else { return }
                } else {
                    await unlockLocal(vault)
                    guard generation == lockGeneration else { vault.lock(); return }
                }
            }
        }
        // A previous save may have failed while leaving the owner unlocked. Skipping it
        // (or trying only its own item) tells us nothing about the legacy key.
        let possibleOwners = vaults.filter { $0.serverAccountId == nil }
        let legacyRefused = legacy != nil && !possibleOwners.isEmpty
            && possibleOwners.allSatisfy { legacyRefusals.contains($0.id) }
        if legacyRefused { keyStore.delete(account: VaultKeyAccount.legacy) }
        derivePhase()
        if phase == .locked {
            message = notices.first?.1 ?? (legacyRefused ? "Use your passphrase to unlock this vault." : nil)
        } else {
            for (vault, text) in notices { vault.message = text }
        }
    }

    /// Unlocks vault `id`, else the first locked vault. A server vault takes its account's
    /// Halo passphrase, which unlocks every vault of that server.
    func unlockWithPassphrase(_ passphrase: String, vault id: String? = nil) async -> Bool {
        if refusedByThrottle(vault: id) { return false }
        if let server = server(of: unlockCandidate(id)) {
            return await unlockServerVaults(server, secret: passphrase, isRecoveryKey: false)
        }
        return await unlock(id) { core in try core.unlockWithPassphrase(passphrase: passphrase) }
    }

    func unlockWithRecovery(_ code: String, vault id: String? = nil) async -> Bool {
        if refusedByThrottle(vault: id) { return false }
        if let server = server(of: unlockCandidate(id)) {
            return await unlockServerVaults(server, secret: code, isRecoveryKey: true)
        }
        return await unlock(id) { core in try core.unlockWithRecovery(code: code) }
    }

    /// Lock and auto-lock lock every vault.
    /// Server accounts forget their unlocked key pairs too; the Keychain keeps the bytes.
    func lock() {
        lockGeneration &+= 1
        serverUnlockGeneration = nil
        // Stop new grant reads before invalidating in-flight vault unlocks.
        for server in servers { server.lockKeyPair() }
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

    /// A plain-text report with no addresses or secrets: the app and vault state, then
    /// this launch's last log lines (`DiagnosticsLog`).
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

        Log since Halo opened (last \(DiagnosticsLog.lineLimit) lines, addresses removed):
        \(DiagnosticsLog.recentLines().joined(separator: "\n"))
        """
        let url = FileManager.default.temporaryDirectory.appending(path: "halo-diagnostics.txt")
        try report.write(to: url, atomically: true, encoding: .utf8)
        return url
    }

    // MARK: Backups

    /// Writes a copy of a vault (still encrypted) to a temporary file for saving.
    func exportBackup(vault id: String? = nil) async throws -> URL {
        guard let vault = backupVault(id) else { throw VaultStore.noCore }
        return try await vault.exportBackup()
    }

    /// The vault Export Backup… means: the named one, else the focused one, else the first open.
    private func backupVault(_ id: String?) -> VaultStore? {
        vault(id) ?? focusedVault ?? vaults.first(where: { $0.core != nil })
    }

    /// Whether exporting this vault asks for a backup passphrase first (a server vault).
    func backupNeedsPassphrase(vault id: String? = nil) -> Bool {
        backupVault(id)?.backupNeedsPassphrase ?? false
    }

    /// Exports a server vault with a passphrase chosen for the backup; returns the file and
    /// the backup's new Recovery Key.
    func exportBackup(vault id: String? = nil, passphrase: String) async throws -> (url: URL, recoveryCode: String) {
        guard let vault = backupVault(id) else { throw VaultStore.noCore }
        guard !busy else { throw Self.busyError }
        working = true
        defer { working = false }
        return try await vault.exportBackup(passphrase: passphrase)
    }

    /// Restores a backup or snapshot. Into a named vault, or by default the vault the
    /// failed screen can recover, else the focused vault: the vault is replaced (kept as a
    /// snapshot first) and locked. On Welcome the backup is added as a new vault.
    func restoreBackup(from url: URL, into id: String? = nil) async throws {
        guard !busy else { throw VaultStore.noCore }
        working = true
        defer { working = false }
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
        library != nil && workspace.sheet == nil && !recoveryKeyGateShown && library?.canEdit != false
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

    // MARK: Server accounts (server spec §5.1, §5.2)

    func server(_ accountId: String?) -> ServerStore? {
        guard let accountId else { return nil }
        return servers.first { $0.id == accountId }
    }

    func server(of vault: VaultStore?) -> ServerStore? {
        server(vault?.serverAccountId)
    }

    /// A `halo://server` link (the invite page's "Open in Halo"): the Server… sheet,
    /// prefilled. Other links are ignored, as is any link while a sign-in is past its form.
    func open(_ url: URL) {
        guard !serverSignInInProgress, let link = ServerLink.parse(url) else { return }
        serverSignIn = ServerSignInRequest(link: link)
    }

    // The account ID is only known after sign-in. Serialize interactive account
    // changes through Keychain cleanup, including across suspension points.
    @ObservationIgnored private var changingAccount = false
    @ObservationIgnored private var accountWaiters: [CheckedContinuation<Void, Never>] = []

    var queuedAccountChanges: Int { accountWaiters.count }

    func beginAccountChange() async {
        if changingAccount {
            await withCheckedContinuation { accountWaiters.append($0) }
        } else {
            changingAccount = true
        }
    }

    private func endServerUnlock(_ generation: UInt64) {
        // An earlier unlock must not clear the busy state of a newer one.
        if serverUnlockGeneration == generation { serverUnlockGeneration = nil }
        endAccountChange()
    }

    func endAccountChange() {
        if accountWaiters.isEmpty { changingAccount = false }
        else { accountWaiters.removeFirst().resume() }
    }

    /// Signs in to a server: the device is registered under this Mac's or iPhone's name,
    /// the refresh token goes into the Keychain, and the account starts syncing. Signing
    /// in again to the same server and user reuses its account (and resumes its vaults).
    /// Returns the account and whether it already has a key pair.
    func signInToServer(url: String, username: String, password: String, totp: String) async throws
        -> ServerSignInStep<ServerSignedInAccount> {
        guard let registry else { throw Self.noRegistry }
        await beginAccountChange()
        defer { endAccountChange() }
        try Task.checkCancellation()
        let request = ServerSignIn(url: url, username: username, password: password, totp: totp,
                                   deviceName: DeviceIdentity.name, platform: DeviceIdentity.platform)
        let outcome = try await Task.detached { try registry.signInToServer(request: request) }.value
        switch outcome {
        case .signedIn(let value): return .signedIn(await completeSignIn(value))
        case .totpRequired: return .totpRequired
        case .totpEnrolment(let info): return .totpEnrolment(info)
        }
    }

    /// Finishes a directory account's sign-in with the first authenticator code (the token
    /// from `.totpEnrolment`). A wrong code throws `.signInFailed` and spends nothing.
    func enrolTotpOnServer(url: String, token: String, totp: String) async throws -> ServerSignedInAccount {
        guard let registry else { throw Self.noRegistry }
        await beginAccountChange()
        defer { endAccountChange() }
        try Task.checkCancellation()
        let request = ServerTotpEnrolment(url: url, token: token, totp: totp,
                                          deviceName: DeviceIdentity.name, platform: DeviceIdentity.platform)
        let signedIn = try await Task.detached { try registry.enrolTotpOnServer(request: request) }.value
        return await completeSignIn(signedIn)
    }

    private func completeSignIn(_ signedIn: ServerSignedIn) async -> ServerSignedInAccount {
        let accountId = signedIn.account.info().accountId
        let server: ServerStore
        if let existing = self.server(accountId) {
            server = existing
        } else {
            server = makeServer(signedIn.account)
            servers.append(server)
        }
        if !server.signedIn(refreshToken: signedIn.refreshToken) {
            message = "Halo couldn't keep the sign-in in the Keychain; you'll sign in again next time."
        }
        await reconcileEntries()
        resumePendingMoves()
        return ServerSignedInAccount(server: server, hasKeyPair: signedIn.hasKeyPair)
    }

    /// First device: makes the key pair under a new Halo passphrase and uploads it. Returns
    /// the Recovery Key to confirm. Throws `.keyPairExists` when another device finished
    /// first: ask for the passphrase instead.
    func setUpKeyPair(_ server: ServerStore, passphrase: String) async throws -> String {
        guard !busy else { throw Self.busyError }
        working = true
        defer { working = false }
        let account = server.account
        let setup = try await Task.detached { try account.setupKeyPair(passphrase: passphrase) }.value
        if !server.savePrivateKey(setup.privateKey) { message = Self.biometricsUnavailable }
        passphrases.record(server.id)
        server.refresh()
        return setup.recoveryCode
    }

    /// Later device, or a locked account: the Halo passphrase (or the key pair's Recovery
    /// Key) unlocks the key pair; its private bytes go into the Keychain and every locked
    /// vault of that server opens.
    func unlockKeyPair(_ server: ServerStore, secret: String, isRecoveryKey: Bool) async throws {
        let generation = lockGeneration
        let attempt = try await verifyKeyPair(server, secret: secret, isRecoveryKey: isRecoveryKey)
        await openSheetVaults(of: server, attempt: attempt)
        try Task.checkCancellation()
        guard generation == lockGeneration, !server.isSignedOut, attempt.isCurrent() else {
            throw CancellationError()
        }
    }

    private func verifyKeyPair(_ server: ServerStore, secret: String, isRecoveryKey: Bool,
                               countStaleFailure: Bool = false) async throws -> KeyPairUnlock {
        let generation = lockGeneration
        let attempt = try server.account.beginKeyPairUnlock()
        let result = await Task.detached {
            isRecoveryKey ? try attempt.unlockKeyPairWithRecovery(code: secret)
                          : try attempt.unlockKeyPair(passphrase: secret)
        }.result
        guard generation == lockGeneration, !server.isSignedOut, attempt.isCurrent() else {
            // The lock screen still counts a confirmed failure after relocking.
            // A stale sheet must never enter setup on a missing-pair response.
            if case .failure(let error as HaloError) = result,
               (countStaleFailure && error.kind == .wrongPassphrase)
                || (generation == lockGeneration && server.isSignedOut && error.kind == .signedOut) {
                throw error
            }
            throw CancellationError()
        }
        let handoff = try result.get()
        if !server.savePrivateKey(handoff) { message = Self.biometricsUnavailable }
        passphrases.record(server.id)
        server.refresh()
        return attempt
    }

    /// Capture the session before the sign-in sheet dismisses.
    func reopenVaultsAfterSignIn(_ server: ServerStore) {
        guard let attempt = try? server.account.beginKeyPairUnlock() else { return }
        Task { await openSheetVaults(of: server, attempt: attempt) }
    }

    /// Keep session replacement out of the entire grant operation, including
    /// the detached Rust install. Lock-screen callers already hold this queue.
    private func openSheetVaults(of server: ServerStore, attempt: KeyPairUnlock) async {
        await beginAccountChange()
        defer { endAccountChange() }
        guard !Task.isCancelled, attempt.isCurrent(), !server.isSignedOut else { return }
        await openLockedVaults(of: server, attempt: attempt)
    }

    private func openLockedVaults(of server: ServerStore, attempt: KeyPairUnlock) async {
        guard server.keyPairUnlocked else { return }
        for vault in vaults where vault.serverAccountId == server.id && vault.phase == .locked {
            guard attempt.isCurrent(), !server.isSignedOut else { return }
            do {
                try await vault.unlock(fromGrantOf: server.account)
                guard attempt.isCurrent(), !server.isSignedOut else { return }
                noteOpened(vault, on: server)
            } catch is CancellationError {
                return
            } catch {
                guard attempt.isCurrent(), !server.isSignedOut else { return }
                vault.message = presentableMessage(error)
            }
        }
        derivePhase()
    }

    /// The account's vaults on the server (`entryId` set for those on this device).
    func serverVaults(_ server: ServerStore) async throws -> [ServerVaultInfo] {
        let account = server.account
        return try await Task.detached { try account.listVaults() }.value
    }

    /// A new server vault, unlocked and syncing (the key pair must be unlocked).
    @discardableResult
    func createServerVault(_ server: ServerStore, name: String) async throws -> VaultStore {
        let account = server.account
        let entry = try await Task.detached { try account.createVault(name: name) }.value
        return try adopt(entry)
    }

    /// Adds a vault from the server to this device, unlocked and syncing. Its name
    /// arrives with the first pull.
    @discardableResult
    func attachServerVault(_ server: ServerStore, vaultId: String) async throws -> VaultStore {
        let account = server.account
        let entry = try await Task.detached { try account.attachVault(vaultId: vaultId) }.value
        return try adopt(entry)
    }

    // MARK: Lost keys (recovery spec §5.2)

    /// Runs `body` with the busy overlay up (the new-passphrase screen while it asks for
    /// recovery). Nil when Halo was busy already.
    func whileBusy<T>(_ body: @MainActor () async -> T) async -> T? {
        guard !busy else { return nil }
        working = true
        defer { working = false }
        return await body()
    }

    /// Reads the user's own recovery request in the background (approved, or the key pair just
    /// unlocked), so its private key reaches the Keychain with no screen open.
    func readRecoveryRequest(of server: ServerStore) async {
        let account = server.account
        do {
            guard let info = try await Task.detached(operation: { try account.recoveryRequestStatus() }).value
            else { return }
            if !(await recoveryRequestReceived(info, on: server)) { message = LostKeysModel.keyNotSavedMessage }
        } catch {
            message = presentableMessage(error)
        }
    }

    /// Every read of the user's request comes here first: the private key Rust hands out ONCE,
    /// after adopting the new keys, goes into the Keychain; then the recovered vaults on this
    /// device open from their new grants (Halo doesn't attach them by itself). False when the
    /// key came but the Keychain refused it: it isn't handed out again, so the new passphrase
    /// must unlock the key pair (which saves it the usual way).
    @discardableResult
    func recoveryRequestReceived(_ info: RecoveryRequestInfo, on server: ServerStore) async -> Bool {
        var saved = true
        if let key = info.privateKey {
            saved = server.savePrivateKey(key)
            if saved { passphrases.record(server.id) }
        }
        guard info.state == .approved else { return saved }
        server.refresh()
        guard server.keyPairUnlocked else { return saved }
        let recovered = Set(info.recoveredEntries)
        for vault in vaults where recovered.contains(vault.id) && vault.serverAccountId == server.id
            && vault.phase == .locked {
            do {
                try await vault.unlock(fromGrantOf: server.account)
                noteOpened(vault, on: server)
            } catch { vault.message = presentableMessage(error) }
        }
        derivePhase()
        return saved
    }

    // MARK: Server Account sheet (server spec §5.2)

    /// The name the server's web admin shows for this device.
    func renameDevice(_ server: ServerStore, to name: String) async throws {
        let account = server.account
        let trimmed = name.trimmingCharacters(in: .whitespaces)
        try await Task.detached { try account.renameDevice(name: trimmed) }.value
    }

    /// Needs a fresh TOTP code.
    func changeServerPassword(_ server: ServerStore, current: String, new: String, totp: String) async throws {
        let account = server.account
        try await Task.detached { try account.changePassword(current: current, new: new, totp: totp) }.value
    }

    /// Face ID / Touch ID (or the device passcode) before a sensitive change, through the
    /// Keychain helper that guards the key pair's item. False: cancelled or failed. An account
    /// whose item isn't there (nothing to prompt with) goes ahead.
    func confirmItsYou(_ server: ServerStore, reason: String) async -> Bool {
        let account = server.privateKeyAccount
        guard keyStore.contains(account: account) else { return true }
        let keys = (try? await keyStore.load(accounts: [account], reason: reason)) ?? [:]
        return keys[account] != nil
    }

    /// Set New Passphrase (key pair unlocked): wraps the key pair under a new Halo passphrase
    /// without the old one. Every other device keeps the key; the Recovery Key still works.
    func setNewPassphrase(_ server: ServerStore, passphrase: String) async throws {
        let account = server.account
        try await Task.detached { try account.setNewPassphrase(passphrase: passphrase) }.value
        passphrases.record(server.id)
    }

    /// New Recovery Key (key pair unlocked): the old one stops working. Returns the code to show.
    func newRecoveryKey(_ server: ServerStore) async throws -> String {
        let account = server.account
        return try await Task.detached { try account.newRecoveryKey() }.value
    }

    /// Re-wraps the key pair under a new Halo passphrase on the server. The private key, and
    /// so its Keychain item and every vault, stay the same.
    func changeHaloPassphrase(_ server: ServerStore, old: String, new: String) async throws {
        let account = server.account
        try await Task.detached { try account.changePassphrase(old: old, new: new) }.value
        passphrases.record(server.id)
    }

    /// Sign Out of This Device: sync stops, the key pair is forgotten and the server's vaults
    /// lock (their local copies stay); the account's Keychain items go. Returns whether the
    /// server also revoked the device (false: offline or refused).
    @discardableResult
    func signOutOfServer(_ server: ServerStore) async -> Bool {
        await beginAccountChange()
        defer { endAccountChange() }
        let account = server.account
        // First, so a rotation racing the sign-out can't put the token back.
        server.beginSignOut()
        let revoked = await Task.detached { account.signOut() }.value
        server.deleteKeychainItems()
        passphrases.forget(server.id)
        server.refresh()
        for vault in vaults where vault.serverAccountId == server.id {
            // Invalidate detached grant unlocks started outside biometric resume too.
            vault.lock()
            if workspace.sheet?.vault == vault.id { workspace.sheet = nil }
        }
        derivePhase()
        // Every vault locked: the lock screen says what happened.
        if phase == .locked { message = Self.signOutNotice(host: server.host, revoked: revoked) }
        return revoked
    }

    static func signOutNotice(host: String, revoked: Bool) -> String {
        revoked
            ? "Signed out of \(host). It no longer accepts this device."
            : "Signed out on this device. \(host) couldn't be told: an admin can revoke this device in its web admin."
    }

    /// "Remove local copies" after a sign-out: each of the server's vaults leaves this
    /// device (its sync stops first); the server keeps them.
    func removeLocalCopies(of server: ServerStore) async {
        for vault in vaults where vault.serverAccountId == server.id {
            await removeVault(vault.id)
        }
    }

    /// Forgets the account (revoking a still signed-in device first, best effort). Refused
    /// (`.inUse`) while any of its vaults is on this device.
    func removeServerAccount(_ server: ServerStore) async throws {
        guard let registry else { throw Self.noRegistry }
        await beginAccountChange()
        defer { endAccountChange() }
        try Task.checkCancellation()
        let accountId = server.id
        try await Task.detached { try registry.removeServerAccount(accountId: accountId) }.value
        server.stopSavingTokens()
        server.account.setListener(listener: nil)
        server.deleteKeychainItems()
        passphrases.forget(accountId)
        servers.removeAll { $0.id == accountId }
    }

    // MARK: Move to Server (server spec §5.4)

    /// Uploads the iCloud vault to `server` under the same id and key (resumable: run it
    /// again after a failure), then finishes once iCloud has the settings change that
    /// tells other devices.
    func moveToServer(_ vault: VaultStore, server: ServerStore) async {
        guard vault.isICloud, vault.phase == .unlocked else { return }
        switch moves[vault.id] {
        case .uploading?, .finishing?: return
        default: break
        }
        moves[vault.id] = .uploading
        let (account, id) = (server.account, vault.id)
        do {
            let progress = try await Task.detached { try account.moveVaultToServer(entryId: id) }.value
            moves[id] = .waitingForICloud(uploaded: progress.uploaded)
            pendingFinishes[id] = server.id
            await finishMove(id)
        } catch {
            moves[id] = .failed(presentableMessage(error))
        }
    }

    /// Finishes a move whose upload is done: once the CloudKit driver has sent the settings
    /// change it stops, and the entry becomes a server vault in place. While iCloud hasn't
    /// got it, Rust refuses and the move waits for the next send (or the next launch).
    func finishMove(_ entryId: String) async {
        // Checked and claimed before the first suspension, so only one finish runs.
        guard !finishing.contains(entryId), let accountId = pendingFinishes[entryId],
              let server = server(accountId), let vault = vault(entryId), vault.isICloud else { return }
        if case .uploading? = moves[entryId] { return }
        finishing.insert(entryId)
        defer { finishing.remove(entryId) }
        // After every suspension: still this iCloud store (not replaced by a reconcile).
        let current = { [unowned self] in self.vault(entryId) === vault && vault.isICloud }
        // A downgraded client cannot drain future edits from a pending move.
        func canFinish() async -> Bool {
            guard let core = vault.core else { return current() }
            do { try await Task.detached { try core.checkMoveSchema() }.value }
            catch {
                if current() {
                    moves[entryId] = .failed(presentableMessage(error))
                    // Stop background retries. The persisted move survives an app update.
                    if (error as? HaloError)?.kind == .invalid { pendingFinishes[entryId] = nil }
                }
                return false
            }
            return current()
        }
        guard await canFinish() else { return }
        let sent = await iCloudHasSent(vault)
        guard current() else { return }
        if !sent {
            // A fetch during the send can block a queued save without another send callback.
            guard await canFinish() else { return }
            // onSent refreshes status before calling us. A concurrent finish
            // is coalesced above, so consume its result before returning.
            guard vault.sync?.allSent == true else {
                if moves[entryId] == nil { moves[entryId] = .waitingForICloud(uploaded: 0) }
                return
            }
        }
        // Keep sign-in reconciliation and sign-out out of the registry switch.
        await beginAccountChange()
        defer { endAccountChange() }
        guard current(), self.server(accountId) === server else { return }
        let previous = moves[entryId]
        moves[entryId] = .finishing
        await vault.sync?.shutDown()
        let (account, call) = (server.account, finishMoveCall)
        do {
            let entry = try await Task.detached { try call(account, entryId) }.value
            pendingFinishes[entryId] = nil
            if current() {
                vault.key.delete()
                replace(vault, with: entry)
            }
            moves[entryId] = .moved(host: server.host)
        } catch {
            // Most often "Waiting for iCloud": sync resumes and the next send retries.
            if current() { await vault.sync?.finishRestore() }
            let retryable = (error as? HaloError)?.isRetryable ?? false
            let back: MoveState = switch previous {
            case nil, .finishing?: .waitingForICloud(uploaded: 0)
            case let state?: state
            }
            moves[entryId] = retryable ? back : .failed(presentableMessage(error))
        }
    }

    /// Rust may switch an entry by itself (a move whose switch a crash interrupted is
    /// repaired at resume or sign-in): a store still holding it as iCloud stops its
    /// CloudKit driver, drops its vault key and becomes a server vault in place.
    func reconcileEntries() async {
        guard let registry else { return }
        await reconcile(with: registry.vaults())
    }

    func reconcile(with entries: [VaultEntry]) async {
        for entry in entries where entry.isServer {
            guard let vault = vault(entry.id), vault.isICloud else { continue }
            await vault.sync?.shutDown()
            guard self.vault(entry.id) === vault else { continue }
            vault.key.delete()
            pendingFinishes[entry.id] = nil
            replace(vault, with: entry)
        }
    }

    /// At launch and after signing in: moves whose upload finished but whose finish didn't
    /// run (`pendingMoves`) finish once iCloud has the settings change.
    func resumePendingMoves() {
        for server in servers {
            for entryId in server.account.pendingMoves() where pendingFinishes[entryId] == nil {
                pendingFinishes[entryId] = server.id
                if moves[entryId] == nil { moves[entryId] = .waitingForICloud(uploaded: 0) }
                Task { await finishMove(entryId) }
            }
        }
    }

    /// The signed-in account on the server an iCloud vault moved to, if any.
    func serverAccount(forMovedTo url: String) -> ServerStore? {
        let wanted = Self.comparable(url)
        return servers.first { Self.comparable($0.url) == wanted && !$0.isSignedOut }
    }

    /// Another device moved this iCloud vault: with the key pair unlocked, its entry becomes
    /// a server vault in place (unlocked); unsent local edits are pushed and merge.
    func convertMovedVault(_ vault: VaultStore, server: ServerStore) async throws {
        let (account, id) = (server.account, vault.id)
        let attempt = try account.beginKeyPairUnlock()
        let conversion = try await Task.detached { try account.prepareMovedVault(entryId: id) }.value
        await beginAccountChange()
        defer { endAccountChange() }
        try Task.checkCancellation()
        guard self.vault(id) === vault, vault.isICloud, !server.isSignedOut, attempt.isCurrent() else {
            throw CancellationError()
        }
        // Share the restore gate so only the operation that stopped iCloud can restart it.
        try await vault.sync?.beginRestore()
        let entry: VaultEntry
        do {
            entry = try await Task.detached { try account.commitMovedVault(prepared: conversion) }.value
        } catch {
            await vault.sync?.finishRestore()
            throw error
        }
        vault.key.delete()
        replace(vault, with: entry)
    }

    /// Delete iCloud Copy…: the CloudKit zone the move left behind, then Rust forgets it.
    func deleteICloudCopy(of vault: VaultStore) async throws {
        guard let core = vault.core else { throw VaultStore.noCore }
        guard let cloudContainer, !cloudContainer.isEmpty else { throw SyncUnavailable() }
        try await CloudZone.delete(containerID: cloudContainer)
        try core.forgetIcloudCopy()
        vault.refreshStatus()
    }

    /// Swaps a vault's store for one made from its changed entry (same id, folder, tabs and
    /// selection), e.g. iCloud → server.
    private func replace(_ vault: VaultStore, with entry: VaultEntry) {
        guard let registry, let index = vaults.firstIndex(where: { $0.id == vault.id }) else { return }
        let fresh = makeVault(entry, registry: registry)
        workspace.cancelPendingSelection(in: vault.id)
        vaults[index] = fresh
        fresh.openLibraryIfUnlocked()
        server(entry.serverAccountId)?.refreshVault(entry.id)
        derivePhase()
    }

    private static func comparable(_ url: String) -> String {
        var url = url.lowercased()
        while url.hasSuffix("/") { url.removeLast() }
        return url
    }

    /// A registry entry Rust just made: its section, then the app's phase.
    private func adopt(_ entry: VaultEntry) throws -> VaultStore {
        guard let registry else { throw Self.noRegistry }
        let vault = makeVault(entry, registry: registry)
        vaults.append(vault)
        vault.openLibraryIfUnlocked()
        server(entry.serverAccountId)?.refreshVault(entry.id)
        derivePhase()
        return vault
    }

    // MARK: Private

    static let biometricsUnavailable =
        "Face ID / Touch ID unlock isn't available on this device; use your passphrase."

    private static let busyError = HaloError.Failed(
        kind: .unexpected, message: "Halo is busy. Try again in a moment.", retryable: true)

    private static let noRegistry = HaloError.Failed(
        kind: .unexpected, message: "Halo couldn't open its list of vaults.", retryable: false)

    private var isShowingRecoveryKey: Bool {
        if case .recoveryKey = phase { return true }
        return recoveryKeyGateShown && phase == .unlocked
    }

    private func makeServer(_ account: ServerAccount) -> ServerStore {
        let server = ServerStore(account: account, keyStore: keyStore, passphrases: passphrases)
        server.onStatusChange = { [weak self, weak server] in
            guard let self, let server else { return }
            // A sign-out or a refused session locks the account's vaults in Rust.
            for vault in self.vaults where vault.serverAccountId == server.id { vault.refreshPhase() }
            self.derivePhase()
        }
        // Not persisted: sync for the vault stopped, and the next launch's sync finds it gone
        // again and calls back, so the notice returns until the copy is removed.
        server.onVaultGone = { [weak self] entry in self?.vault(entry)?.gone = true }
        // An attached vault's name arrives with its first pull.
        server.onVaultStatusChange = { [weak self, weak server] entry in
            guard let self, let server, let vault = self.vault(entry) else { return }
            self.adoptName(of: vault)
            // A pass is over once the vault synced: never leave "Adding…" up.
            if server.vaultStatuses[entry] == .synced { vault.clearGroupGrantsProgress() }
        }
        server.onMembersChanged = { [weak self, weak server] entry in
            guard let self, let server, let vault = self.vault(entry) else { return }
            vault.refreshAccess()
            Task { await self.refreshMembers(of: vault, afterEvent: true) { await server.membersInfo(entryId: vault.id) } }
        }
        server.onRotationProgress = { [weak self] entry, done, total in
            self?.vault(entry)?.rotationProgress(done: done, total: total)
        }
        server.onTrustProblem = { [weak self] entry, problem in self?.vault(entry)?.report(problem) }
        server.onRecordForbidden = { [weak self] entry in self?.vault(entry)?.recordForbidden() }
        server.onMembersRemovedByAdmin = { [weak self] entry, names in
            self?.vault(entry)?.membersRemovedByAdmin(names)
        }
        server.onGroupRulesRemovedByAdmin = { [weak self] entry, names in
            self?.vault(entry)?.groupRulesRemovedByAdmin(names)
        }
        server.onGroupGrantsProgress = { [weak self] entry, adding, sequence in
            self?.vault(entry)?.groupGrantsProgress(adding: adding, sequence: sequence)
        }
        server.onGroupGrantRefused = { [weak self, weak server] entry, username, reason in
            guard let self, let server, let vault = self.vault(entry) else { return }
            Task {
                await self.noteGroupGrantRefused(vault, username: username, reason: reason) {
                    await server.membersInfo(entryId: vault.id)
                }
            }
        }
        server.onMembersLeftGroups = { [weak self] entry, names in
            self?.vault(entry)?.membersLeftGroups(names)
        }
        // Admin recovery (slice 5): the counts, request state and progress live on the server.
        server.onRecoveryTurnedOn = { [weak self] entry in self?.vault(entry)?.noteRecoveryTurnedOn() }
        server.onRecoveryKeyChanged = { [weak self] entry, fingerprint in
            self?.vault(entry)?.noteRecoveryKeyChanged(fingerprint: fingerprint)
        }
        server.onPendingRecoversChanged = { [weak self, weak server] entry in
            guard let self, let server, let vault = self.vault(entry) else { return }
            vault.notePendingRecoversChanged()
            Task { await Self.refreshPendingRecovers(of: vault, on: server) }
        }
        server.onRegrantRefused = { [weak self, weak server] vaultId, message in
            guard let self, let server else { return }
            Task { await self.noteRegrantRefused(vaultId: vaultId, message: message, on: server) }
        }
        // Lost keys: the approved request's private key comes once, from the next status read.
        server.onRecoveryRequestChanged = { [weak self, weak server] state in
            guard let self, let server, state == .approved else { return }
            Task { await self.readRecoveryRequest(of: server) }
        }
        server.onKeyPairUnlocked = { [weak self, weak server] in
            // Only a request that may still hand over keys (a decided one has none to give).
            guard let self, let server, let state = server.recoveryRequestState,
                  state == .open || state == .approved else { return }
            Task { await self.readRecoveryRequest(of: server) }
        }
        return server
    }

    /// A Manager's count of members waiting for a re-add (none for anyone else).
    static func refreshPendingRecovers(of vault: VaultStore, on server: ServerStore) async {
        guard vault.access?.role == .manager else {
            vault.pendingRecovers(count: 0)
            return
        }
        if let count = await server.pendingRecoverCount(entryId: vault.id) { vault.pendingRecovers(count: count) }
    }

    /// A refused re-grant shows in the vault's section, or on the server when the vault isn't here.
    func noteRegrantRefused(vaultId: String, message: String, on server: ServerStore) async {
        if let entry = await server.entryId(ofServerVault: vaultId), let vault = vault(entry) {
            vault.regrantRefused(message: message)
        } else {
            server.noteRegrantRefused(vaultId: vaultId, message: message)
        }
    }

    /// A refused group grant: the notice, then the member list is read again.
    func noteGroupGrantRefused(_ vault: VaultStore, username: String, reason: String,
                               fetch: @escaping () async -> MembersInfo?) async {
        vault.groupGrantRefused(username: username, reason: reason)
        await refreshMembers(of: vault, fetch: fetch)
    }

    /// Reads a shared vault's member list and updates its role, rotation state and notices.
    /// Only the newest request of a vault is applied: a slow earlier answer can't undo a later one.
    /// `afterEvent` marks Rust's `membersChanged` (a verified refetch), which survives being
    /// overtaken by a later plain refresh.
    func refreshMembers(of vault: VaultStore, afterEvent: Bool = false,
                        fetch: @escaping () async -> MembersInfo?) async {
        guard vault.phase == .unlocked else { return }
        let generation = (membersGenerations[vault.id] ?? 0) + 1
        membersGenerations[vault.id] = generation
        if afterEvent { membersVerified.insert(vault.id) }
        let info = await fetch()
        guard membersGenerations[vault.id] == generation else { return }
        let verified = membersVerified.remove(vault.id) != nil
        vault.membersChanged(info: info, afterVerifiedRefetch: verified)
    }

    /// After a server vault opened: a Manager's "Key rotation pending" is read from the server.
    private func noteOpened(_ vault: VaultStore, on server: ServerStore) {
        guard vault.access?.role == .manager else { return }
        Task { await refreshMembers(of: vault) { await server.membersInfo(entryId: vault.id) } }
        Task { await Self.refreshPendingRecovers(of: vault, on: server) }
    }

    /// The Keychain items the unlock prompt reads for server accounts: the refresh token
    /// of each account not resumed yet, and every account's private key unless its
    /// passphrase is due. Server vaults open only when their key was read in this prompt.
    func serverItems(resuming waiting: [ServerStore]) -> [String] {
        var items = waiting.map(\.refreshTokenAccount)
        for server in servers where !server.isSignedOut && !server.passphraseDue {
            items.append(server.privateKeyAccount)
        }
        return items
    }

    /// Resumes the accounts in `waiting` with what the prompt read (launch: the
    /// listener is already set), and hands the key pair to accounts already running.
    /// Returns the accounts whose key pair is now unlocked from the Keychain.
    private func resumeServers(_ waiting: [ServerStore], devices: [String: String],
                               keys: [String: Data], generation: UInt64) async -> Set<String> {
        // The caller holds the account queue. Ignore credentials read for
        // a device that was replaced while the prompt was open.
        var unlocked: Set<String> = []
        for server in servers where !server.isSignedOut && devices[server.id] == server.info.deviceId {
            let key = keys[server.privateKeyAccount]
            if waiting.contains(where: { $0 === server }) {
                let token = keys[server.refreshTokenAccount].map { String(decoding: $0, as: UTF8.self) }
                // The item is there but wasn't read: the prompt was cancelled.
                if token == nil, keyStore.contains(account: server.refreshTokenAccount) { continue }
                await server.resume(refreshToken: token, privateKey: key)
            } else if key != nil, !server.keyPairUnlocked, server.resumed {
                await server.resume(refreshToken: "", privateKey: key)
            }
            guard generation == lockGeneration else { server.lockKeyPair(); break }
            if key != nil, !server.isSignedOut, server.keyPairUnlocked { unlocked.insert(server.id) }
        }
        await reconcileEntries()
        return unlocked
    }

    /// The vault a passphrase or Recovery Key unlocks: `id`, the lock screen's target, or
    /// the first locked vault.
    private func unlockCandidate(_ id: String?) -> VaultStore? {
        let target = vault(unlockTargetId).flatMap { $0.phase == .locked ? $0 : nil }
        return vault(id) ?? target ?? vaults.first(where: { $0.phase == .locked })
    }

    /// The lock screen and a server vault's section: the Halo passphrase (or Recovery
    /// Key) unlocks the key pair, then every locked vault of that server.
    private func unlockServerVaults(_ server: ServerStore, secret: String, isRecoveryKey: Bool) async -> Bool {
        guard !busy else { return false }
        func needsSignIn() -> Bool {
            guard server.isSignedOut else { return false }
            let text = "Sign in to \(server.host) again."
            if phase == .locked { message = text } else { notify(server, text) }
            return true
        }
        guard !needsSignIn() else { return false }
        let generation = lockGeneration
        let device = server.info.deviceId
        var keys: [String: Data] = [:]
        if !server.resumed {
            working = true
            authenticating = true
            defer { working = false; authenticating = false }
            keys = (try? await keyStore.load(accounts: [server.refreshTokenAccount], reason: "Unlock Halo")) ?? [:]
        }
        guard generation == lockGeneration else { return false }
        serverUnlockGeneration = generation
        await beginAccountChange()
        defer { endServerUnlock(generation) }
        guard generation == lockGeneration, device == server.info.deviceId, !needsSignIn() else { return false }
        if !server.resumed {
            _ = await resumeServers([server], devices: [server.id: device], keys: keys, generation: generation)
            guard generation == lockGeneration, !needsSignIn() else { return false }
            if !server.resumed {
                let text = "Unlock with Face ID / Touch ID first to reconnect to \(server.host)."
                if phase == .locked { message = text } else { notify(server, text) }
                return false
            }
        }
        // A verification ahead of us may have activated the retry limit.
        guard !refusedByThrottle(vault: vaults.first { $0.serverAccountId == server.id }?.id) else { return false }
        let attempt: KeyPairUnlock
        do {
            verifyingServerSecret = true
            defer { verifyingServerSecret = false }
            attempt = try await verifyKeyPair(server, secret: secret, isRecoveryKey: isRecoveryKey, countStaleFailure: true)
            guard generation == lockGeneration else { return false }
            unlockSucceeded()
        } catch {
            // A confirmed wrong secret still counts if the screen has relocked.
            let text = unlockFailed(error)
            guard generation == lockGeneration else { return false }
            if phase == .locked { message = text } else { notify(server, text) }
            return false
        }
        await openLockedVaults(of: server, attempt: attempt)
        return generation == lockGeneration && !server.isSignedOut && attempt.isCurrent()
    }

    /// A notice in each locked section of `server`'s vaults.
    private func notify(_ server: ServerStore, _ text: String) {
        for vault in vaults where vault.serverAccountId == server.id && vault.phase == .locked {
            vault.message = text
        }
    }

    private func makeVault(_ entry: VaultEntry, registry: VaultRegistry) -> VaultStore {
        let vault = VaultStore(
            entry: entry, registry: registry, keyStore: keyStore,
            dataDir: root.appending(path: "vaults/\(entry.id)", directoryHint: .isDirectory),
            cloudContainer: cloudContainer, workspace: workspace)
        vault.onPhaseChange = { [weak self] in self?.derivePhase() }
        vault.sync?.onSent = { [weak self, weak vault] in
            guard let self, let id = vault?.id, self.pendingFinishes[id] != nil else { return }
            Task { await self.finishMove(id) }
        }
        vault.onVaultChange = { [weak self, weak vault] in
            if let self, let vault { self.adoptName(of: vault) }
        }
        vault.onLibrary = { [weak self, weak vault] library in
            guard let self else { return }
            if let vault { self.adoptName(of: vault) }
            self.sessions?.restoreIfNeeded(library: library)
        }
        return vault
    }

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
        workspace.cancelPendingSelection(in: vault.id)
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
        guard !busy, let vault = unlockCandidate(id), vault.phase == .locked else { return false }
        // Relocking releases biometric unlock, but both secret paths share a retry limit.
        guard !verifyingServerSecret else {
            let text = "Wait for the previous unlock attempt to finish."
            if phase == .locked { message = text } else { vault.message = text }
            return false
        }
        working = true
        defer { working = false }
        do {
            let saved = try await vault.unlock(call)
            unlockSucceeded()
            derivePhase()
            if !saved { message = Self.biometricsUnavailable }
            return true
        } catch {
            let text = unlockFailed(error)
            if phase == .locked { message = text } else { vault.message = text }
            return false
        }
    }

    // MARK: Unlock throttle

    /// True, with a message saying how long to wait, while too many wrong tries in a
    /// row hold off the next passphrase or Recovery Key.
    private func refusedByThrottle(vault id: String?) -> Bool {
        let now = Date.now
        let before = throttle
        let until = throttle.waitUntil(now: now)
        if throttle != before { throttle.save(to: throttleURL) }
        guard let until else { return false }
        let text = UnlockThrottle.waitMessage(until: until, now: now)
        if phase == .locked {
            message = text
        } else if let vault = unlockCandidate(id) {
            if let server = server(of: vault) { notify(server, text) } else { vault.message = text }
        }
        vaultLog.notice("unlock refused: waiting after \(self.throttle.failures, privacy: .public) wrong tries")
        return true
    }

    /// The message for a failed unlock. A wrong passphrase or Recovery Key counts
    /// toward the throttle, and says so once the next try has to wait.
    private func unlockFailed(_ error: Error) -> String {
        let text = presentableMessage(error)
        guard (error as? HaloError)?.kind == .wrongPassphrase else { return text }
        let now = Date.now
        throttle.recordFailure(now: now)
        throttle.save(to: throttleURL)
        vaultLog.notice("unlock failed: wrong passphrase or Recovery Key (\(self.throttle.failures, privacy: .public) in a row)")
        guard let until = throttle.waitUntil(now: now) else { return text }
        return "That didn't unlock the vault. \(UnlockThrottle.waitMessage(until: until, now: now))"
    }

    private func unlockSucceeded() {
        guard throttle != UnlockThrottle() else { return }
        throttle.reset()
        throttle.save(to: throttleURL)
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

import Foundation
import Observation

/// What Remove from This Device… must ask before it deletes a vault's folder.
enum RemovalCheck: Equatable {
    /// A Local vault: everything in it exists only here.
    case local
    /// The iCloud vault, with the changes made here that haven't reached iCloud yet
    /// (nil when Halo can't tell). Its other data stays in iCloud.
    case iCloud(unsent: Int?)
    /// A server vault: the server keeps it, unless the server deleted it (`gone`), but not
    /// the changes made here that haven't reached it yet (nil when Halo can't tell).
    case server(host: String, gone: Bool, unsent: Int?)

    /// Removing deletes something only this device has: the sheet offers Export Backup…
    /// and asks for the vault's name to be typed.
    var needsConfirmation: Bool {
        switch self {
        case .local: true
        case .iCloud(let unsent): unsent != 0
        case .server(_, let gone, let unsent): gone || unsent != 0
        }
    }

    /// For the iCloud vault and server vaults, what removing would lose. A server vault the
    /// server deleted says so itself.
    var warning: String? {
        switch self {
        case .local: nil
        case .iCloud(let unsent): Self.unsentWarning(unsent, reaching: "iCloud")
        case .server(_, true, _): nil
        case .server(let host, false, let unsent): Self.unsentWarning(unsent, reaching: host)
        }
    }

    /// "*n* changes made on this device haven't reached *place* yet…"; nil for none.
    static func unsentWarning(_ unsent: Int?, reaching place: String) -> String? {
        switch unsent {
        case 0: nil
        case nil:
            "Halo can't tell whether the changes made on this device reached \(place). Removing deletes any that haven't."
        case 1: "1 change made on this device hasn't reached \(place) yet. Removing deletes it."
        case let count?: "\(count) changes made on this device haven't reached \(place) yet. Removing deletes them."
        }
    }
}

enum VaultPhase: Equatable {
    /// Registered but not created yet (an iCloud join still looking).
    case noVault
    case locked
    case unlocked
    case failed(String)
}

/// One vault: its core, its Keychain item, its library while unlocked and, for the
/// iCloud vault, its sync. A server vault syncs in Rust (its `ServerStore` reports the
/// status) and opens from its grant with the account's key pair. Owned by `AppStore`;
/// slow Rust calls run in detached tasks.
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
    /// A server vault the server deleted, or whose access was removed: its sync stopped and
    /// the local copy waits to be exported and removed (server spec §5.3).
    var gone = false
    /// A vault moved to a server from this device whose iCloud zone is still there
    /// (Delete iCloud Copy… offers to remove it).
    private(set) var hasICloudCopy = false
    /// False for a Viewer of a shared vault (a vault with no role is fully editable).
    var canEdit: Bool { access?.canEdit ?? true }
    /// False unless a Manager of a shared vault (a vault with no role is the owner's): renaming
    /// the vault is a vault setting, which the server allows Managers only.
    var canManage: Bool { access?.canManage ?? true }

    /// A shared server vault's role and scope for this member; nil for every other vault
    /// (full access) and while locked. Refreshed on unlock and on `membersChanged`.
    private(set) var access: VaultAccess? {
        didSet { library?.access = access }
    }
    /// While this device rotates the vault's keys: records done of the total counted.
    private(set) var rotation: RotationProgress?
    /// A Manager's vault whose server still wants a key rotation ("Key rotation pending").
    private(set) var rotationDue = false
    /// A failed trust check, from the live follower or from opening: a blocking notice.
    private(set) var trustProblem: TrustProblem?
    /// The server refused a change made here: "You no longer have permission to edit this".
    var permissionNotice = false
    /// Members a server administrator cut off whose removal this device signed (§5.4), until
    /// dismissed: "<name> was removed by the server administrator".
    private(set) var adminRemovals: [String] = []
    /// People still to add from directory groups (`groupGrantsProgress`); 0 once the pass is done.
    private(set) var groupGrantsAdding: UInt32 = 0
    @ObservationIgnored private var lastGrantSequence: UInt64 = 0
    /// The most notices kept; the oldest are dropped.
    static let groupNoticeLimit = 10
    /// Dismissible directory-group notices (refused grants, departures, rules removed by an
    /// administrator), oldest first; an identical notice is kept once.
    private(set) var groupNotices: [SharedVaultNotice] = []
    /// Admin recovery (slice 5): this Manager device turned the vault recoverable by itself
    /// (`recoveryTurnedOn`), until dismissed or turned off.
    private(set) var recoveryTurnedOn = false
    /// The server's recovery key changed to one this device can't confirm (`recoveryKeyChanged`):
    /// the fingerprint to compare with a Recovery admin, until the Manager trusts it.
    private(set) var changedRecoveryKey: String?
    /// Members an admin's approval reset who wait for a Manager's re-add (`pendingRecovers()`).
    private(set) var pendingRecoverCount = 0
    /// Bumped by each `pendingRecoversChanged` for this vault, so an open Members sheet reads
    /// its "Waiting for you" list again.
    private(set) var pendingRecoversNotices = 0
    /// Refused background re-grants (`recoveryRegrantRefused`), oldest first, until dismissed.
    private(set) var regrantRefusals: [String] = []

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
    /// Called after the vault's own record changed (a server vault's name arrives with its
    /// first pull).
    @ObservationIgnored var onVaultChange: (() -> Void)?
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
        if phase == .unlocked { access = core.access() }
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
    var isServer: Bool { entry.isServer }
    /// A server vault's account.
    var serverAccountId: String? { entry.serverAccountId }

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
        let next = Self.phase(of: core)
        // Before `phase` changes, so the library made for it already knows its role.
        access = next == .unlocked ? core.access() : nil
        if next != .unlocked {
            // A locked or signed-out vault runs no pass: the banner must not outlive it.
            groupGrantsAdding = 0
            rotation = nil
            rotationDue = false
        }
        phase = next
        refreshStatus()
    }

    /// A vault's role refreshed from the cached member log (works offline).
    func refreshAccess() {
        access = phase == .unlocked ? core?.access() : nil
    }

    // MARK: Shared vaults

    struct RotationProgress: Equatable {
        var done: UInt32
        var total: UInt32

        /// 0...1, or nil while the records are still being counted.
        var fraction: Double? { total == 0 ? nil : min(1, Double(done) / Double(total)) }
    }

    /// `membersChanged`: the member list or the keys changed (a rotation, when this device
    /// ran it, has ended). `info` is `VaultMembers.list()`, nil when it couldn't be read.
    /// `afterVerifiedRefetch` is true only for Rust's own event, which fires after it verified
    /// the log and grant again; a plain `list()` proves nothing about the keys.
    func membersChanged(info: MembersInfo?, afterVerifiedRefetch: Bool = false) {
        refreshAccess()
        // The rotation ended, or there is none: never leave the progress banner up.
        if info?.rotating != true { rotation = nil }
        if afterVerifiedRefetch {
            switch trustProblem {
            case .logMismatch?, .keysMismatch?: trustProblem = nil
            default: break
            }
        }
        guard let info else { return }
        // A changed key stays a blocking warning while anyone's pin still shows it.
        if case .keyChanged? = trustProblem, !info.members.contains(where: { $0.trust == .keyChanged }) {
            trustProblem = nil
        }
        rotationDue = info.rotationDue && info.myRole == .manager
    }

    /// `rotationProgress` (only on the rotating device).
    func rotationProgress(done: UInt32, total: UInt32) {
        rotation = RotationProgress(done: done, total: total)
    }

    /// `vaultTrustProblem`, or an open that failed with the matching error.
    func report(_ problem: TrustProblem) { trustProblem = problem }

    /// An error that opened nothing: a trust problem becomes the blocking notice.
    func noteOpenError(_ error: Error) {
        if let problem = (error as? HaloError)?.trustProblem { trustProblem = problem }
    }

    /// `recordForbidden`: the local copy was put back to the server's; lists are reloaded.
    func recordForbidden() {
        permissionNotice = true
        library?.refreshCredentials()
        library?.noteChanged()
    }

    /// `membersRemovedByAdmin`: this device signed these removals on the server's word.
    func membersRemovedByAdmin(_ usernames: [String]) {
        for name in usernames where !adminRemovals.contains(name) {
            adminRemovals.append(name)
        }
    }

    /// `groupGrantsProgress`: people still to add from directory groups; 0 clears the banner.
    /// `sequence` is assigned by the bridge in callback order: an update older than the last
    /// applied one (callbacks hop to the main actor out of order) is ignored.
    func groupGrantsProgress(adding: UInt32, sequence: UInt64? = nil) {
        if let sequence {
            guard sequence > lastGrantSequence else { return }
            lastGrantSequence = sequence
        }
        groupGrantsAdding = adding
    }

    /// The vault synced after a pass (level-triggered): the banner can't stay up.
    func clearGroupGrantsProgress() { groupGrantsAdding = 0 }

    /// `groupGrantRefused`: a pending grant this device wouldn't sign (username "" for the
    /// "...and n more" summary).
    func groupGrantRefused(username: String, reason: String) {
        addGroupNotice(.grantRefused(username: username, reason: reason))
    }

    /// `membersLeftGroups`: the rotation removed members the directory cut off. One notice per call.
    func membersLeftGroups(_ usernames: [String]) {
        guard !usernames.isEmpty else { return }
        addGroupNotice(.leftGroups(usernames: usernames))
    }

    /// `groupRulesRemovedByAdmin`: this device signed the removal of rules an administrator deleted.
    func groupRulesRemovedByAdmin(_ groupNames: [String]) {
        guard !groupNames.isEmpty else { return }
        addGroupNotice(.rulesRemovedByAdmin(groupNames: groupNames))
    }

    // MARK: Admin recovery (slice 5)

    /// `recoveryTurnedOn`: "<vault> is now recoverable by admins", with Turn Off.
    func noteRecoveryTurnedOn() { recoveryTurnedOn = true }

    /// Recovery was turned off here: the one-time notice has served its purpose.
    func recoveryTurnedOff() { recoveryTurnedOn = false }

    /// `recoveryKeyChanged`: the Manager compares `fingerprint` and may trust it.
    func noteRecoveryKeyChanged(fingerprint: String) { changedRecoveryKey = fingerprint }

    /// `trustNewRecoveryKey` succeeded: the vault moved to the new key.
    func recoveryKeyTrusted() { changedRecoveryKey = nil }

    /// `pendingRecovers()` was read again (`pendingRecoversChanged`, a Manager's open).
    func pendingRecovers(count: Int) { pendingRecoverCount = max(0, count) }

    /// `pendingRecoversChanged` fired for this vault.
    func notePendingRecoversChanged() { pendingRecoversNotices &+= 1 }

    /// `recoveryRegrantRefused` for this vault: a holder pass signed nothing for a member.
    func regrantRefused(message: String) {
        guard !regrantRefusals.contains(message) else { return }
        regrantRefusals.append(message)
        if regrantRefusals.count > Self.groupNoticeLimit {
            regrantRefusals.removeFirst(regrantRefusals.count - Self.groupNoticeLimit)
        }
    }

    private func addGroupNotice(_ notice: SharedVaultNotice) {
        guard !groupNotices.contains(notice) else { return }
        groupNotices.append(notice)
        if groupNotices.count > Self.groupNoticeLimit {
            groupNotices.removeFirst(groupNotices.count - Self.groupNoticeLimit)
        }
    }

    /// Dismisses a banner the person may dismiss (a refused edit, a removal by the administrator,
    /// a directory-group notice, a recovery notice).
    func dismiss(_ notice: SharedVaultNotice) {
        switch notice {
        case .noPermission: permissionNotice = false
        case .removedByAdmin(let username): adminRemovals.removeAll { $0 == username }
        case .grantRefused, .leftGroups, .rulesRemovedByAdmin: groupNotices.removeAll { $0 == notice }
        case .recoveryTurnedOn: recoveryTurnedOn = false
        case .regrantRefused(let message): regrantRefusals.removeAll { $0 == message }
        default: break
        }
    }

    /// The banners a shared vault shows, in order (spec §7, §8).
    var sharedNotices: [SharedVaultNotice] {
        var notices: [SharedVaultNotice] = []
        if let rotation { notices.append(.updatingKeys(vault: name, progress: rotation)) }
        else if rotationDue { notices.append(.rotationPending) }
        if let trustProblem { notices.append(.trust(trustProblem, vault: name)) }
        if let changedRecoveryKey { notices.append(.recoveryKeyChanged(fingerprint: changedRecoveryKey)) }
        if pendingRecoverCount > 0 { notices.append(.pendingRecovers(count: pendingRecoverCount)) }
        if permissionNotice { notices.append(.noPermission) }
        notices += adminRemovals.map { .removedByAdmin(username: $0) }
        if groupGrantsAdding > 0 { notices.append(.addingFromGroups(count: groupGrantsAdding)) }
        notices += groupNotices
        if recoveryTurnedOn { notices.append(.recoveryTurnedOn(vault: name)) }
        notices += regrantRefusals.map { .regrantRefused(message: $0) }
        return notices
    }

    func updateEntry(_ entry: VaultEntry) { self.entry = entry }

    /// A vault Rust handed over already unlocked (a new or attached server vault): `phase`
    /// was set in `init`, which runs no observer, so its library is made here.
    func openLibraryIfUnlocked() {
        guard phase == .unlocked, library == nil else { return }
        syncLibrary()
        onPhaseChange?()
    }

    // MARK: Creating, unlocking, locking

    /// Creates the vault. Returns its Recovery Key and whether its key reached the Keychain.
    func create(passphrase: String) async throws -> (code: String, keySaved: Bool) {
        guard let core else { throw Self.noCore }
        let name = entry.name
        let info = try await Task.detached {
            let info = try core.createVault(passphrase: passphrase)
            // The encrypted name, so a backup or another device gets it too. The vault
            // exists by now: a failure here must not lose its Recovery Key, and only
            // leaves the sidebar's copy of the name.
            try? core.setVaultName(name: name)
            return info
        }.value
        let saved = (try? key.save(key: info.key.bytes)) != nil
        refreshPhase()
        return (info.recoveryCode, saved)
    }

    enum KeyUnlock: Equatable {
        case unlocked
        case wrongKey
        case failed(String)
    }

    @ObservationIgnored private var lockGeneration: UInt64 = 0

    /// Unlocks with a key read from the Keychain.
    func unlock(withKey key: Data) async -> KeyUnlock {
        guard let core else { return .failed(Self.noCore.userMessage) }
        let generation = lockGeneration
        do {
            try await Task.detached { try core.unlockWithKey(key: key) }.value
            guard generation == lockGeneration else {
                core.lock()
                return .failed("The vault was locked.")
            }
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
        let generation = lockGeneration
        let handoff = try await Task.detached { try call(core) }.value
        guard generation == lockGeneration else {
            core.lock()
            throw CancellationError()
        }
        let saved = (try? key.save(key: handoff.bytes)) != nil
        refreshPhase()
        snapshotIfDue()
        return saved
    }

    /// A server vault: opens the grant cached in its database with the account's key
    /// pair (works offline). Nothing is kept in the Keychain for the vault itself.
    func unlock(fromGrantOf account: ServerAccount) async throws {
        guard core != nil else { throw Self.noCore }
        let id = id
        let generation = lockGeneration
        do {
            _ = try await Task.detached { try account.unlockVault(entryId: id) }.value
        } catch {
            // Rust rejects stale grants before publishing. A newer attempt may
            // already have opened this same core, so don't lock it again here.
            guard generation == lockGeneration else { throw CancellationError() }
            noteOpenError(error)
            throw error
        }
        guard generation == lockGeneration else { throw CancellationError() }
        trustProblem = nil
        refreshPhase()
        snapshotIfDue()
    }

    func lock() {
        lockGeneration &+= 1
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
        let url = FileManager.default.temporaryDirectory.appending(path: Self.backupFileName(vaultName: entry.name, day: day))
        try await Task.detached { try core.exportBackup(path: url.path(percentEncoded: false)) }.value
        return url
    }

    /// A server vault has no passphrase or Recovery Key of its own: its backup needs a
    /// passphrase chosen for it (`exportBackup(passphrase:)`), or it would open nowhere.
    var backupNeedsPassphrase: Bool {
        guard let core else { return false }
        return (try? core.backupNeedsPassphrase()) ?? false
    }

    /// Exports a vault that `backupNeedsPassphrase` (unlocked): the copy also opens with
    /// `passphrase` and the returned Recovery Key, shown once. This vault is unchanged.
    func exportBackup(passphrase: String) async throws -> (url: URL, recoveryCode: String) {
        guard let core else { throw Self.noCore }
        let day = Date.now.formatted(.iso8601.year().month().day())
        let url = FileManager.default.temporaryDirectory.appending(path: Self.backupFileName(vaultName: entry.name, day: day))
        let code = try await Task.detached {
            try core.exportBackupWithPassphrase(path: url.path(percentEncoded: false), passphrase: passphrase)
        }.value
        return (url, code)
    }

    /// "<vault> Backup <day>.halobackup", with characters a file name can't hold (a path
    /// separator, ":" or a control character) replaced by "-". A name of only dots, which
    /// would read as a folder or hide the file, becomes "Vault".
    static func backupFileName(vaultName: String, day: String) -> String {
        let unsafe = CharacterSet(charactersIn: "/\\:").union(.controlCharacters)
        var safe = String(String.UnicodeScalarView(vaultName.unicodeScalars.map {
            unsafe.contains($0) ? "-" : $0
        }))
        if safe.allSatisfy({ $0 == "." }) { safe = "Vault" }
        return "\(safe) Backup \(day).halobackup"
    }

    /// What removing this vault from the device would lose. Reads the sync status as last
    /// refreshed (`sync?.refresh()` first for a fresh count). With sync off nothing is
    /// queued, so what this device has may not be in iCloud: that counts as unknown.
    /// A server vault's changes not yet pushed (nil when Halo can't tell).
    var unsentToServer: Int? {
        guard isServer, let core, let status = try? core.sync().status() else { return nil }
        return Int(status.pending)
    }

    var removalCheck: RemovalCheck {
        if case .server(let url, _) = entry.kind {
            return .server(host: URL(string: url)?.host() ?? url, gone: gone, unsent: unsentToServer)
        }
        guard isICloud else { return .local }
        guard let status = sync?.status, status.phase != .off else { return .iCloud(unsent: nil) }
        return .iCloud(unsent: Int(status.pending))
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
        snapshotTask = Task.detached(priority: .utility) { _ = try? core.snapshotIfDue() }
    }

    /// The latest `snapshotIfDue` run, so tests can wait for it rather than poll.
    @ObservationIgnored private(set) var snapshotTask: Task<Void, Never>?

    func refreshStatus() {
        guard let core else { return }
        do { status = try core.status() }
        catch { phase = .failed(presentableMessage(error)) }
        hasICloudCopy = isServer && ((try? core.hasIcloudCopy()) ?? false)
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
            onVaultChange?()
        }
    }

    /// A library exists exactly while unlocked; locking drops every cached name.
    private func syncLibrary() {
        if phase == .unlocked {
            if library == nil, let core {
                let library = LibraryStore(core: core, vaultId: id, workspace: workspace)
                library.access = access
                self.library = library
                onLibrary?(library)
            }
        } else {
            workspace.cancelPendingSelection(in: id)
            library?.invalidatePublicKeyLoads()
            library = nil
            // Nothing may act on a locked vault, nor be hosted in another vault's library.
            if workspace.sheet?.vault == id { workspace.sheet = nil }
            if workspace.selection?.vault == id { workspace.selection = nil }
        }
    }
}

/// A banner of a shared vault (server spec §7).
enum SharedVaultNotice: Equatable {
    case updatingKeys(vault: String, progress: VaultStore.RotationProgress)
    case rotationPending
    case trust(TrustProblem, vault: String)
    case noPermission
    /// A Manager's device signed the removal of a member a server administrator cut off.
    case removedByAdmin(username: String)
    /// A Manager's device is adding people the vault's group rules admit (quiet, not dismissible).
    case addingFromGroups(count: UInt32)
    /// A pending group grant this device refused; the username is empty for the "...and n more" line.
    case grantRefused(username: String, reason: String)
    /// Members the directory cut off, removed by this device's rotation.
    case leftGroups(usernames: [String])
    /// Rules the server's administrator deleted; this device signed their removal.
    case rulesRemovedByAdmin(groupNames: [String])
    /// A Manager's device turned admin recovery on by itself (dismissible; Turn Off).
    case recoveryTurnedOn(vault: String)
    /// Managers: the server's recovery key changed to one this device can't confirm (Trust New Key).
    case recoveryKeyChanged(fingerprint: String)
    /// Managers: members whose keys an admin reset wait to be re-added or removed.
    case pendingRecovers(count: Int)
    /// A background holder pass refused to re-grant a recovered member here (dismissible).
    case regrantRefused(message: String)

    var title: String {
        switch self {
        case .updatingKeys(let vault, _): "Updating keys for \(vault)…"
        case .rotationPending: "Key rotation pending"
        case .trust(let problem, let vault): SharedVaultWording.message(for: problem, vault: vault).title
        case .noPermission: "You no longer have permission to edit this"
        case .removedByAdmin(let username): "\(username) was removed by the server administrator"
        case .addingFromGroups(let count): "Adding \(count) \(count == 1 ? "member" : "members") from groups…"
        case .grantRefused(let username, let reason): username.isEmpty ? reason : "\(username): \(reason)"
        case .leftGroups(let usernames):
            "\(usernames.joined(separator: ", ")) no longer \(usernames.count == 1 ? "has" : "have") access through their groups."
        case .rulesRemovedByAdmin(let groupNames):
            "An administrator removed the group rules for \(groupNames.joined(separator: ", "))."
        case .recoveryTurnedOn(let vault): "\(vault) is now recoverable by admins"
        case .recoveryKeyChanged: "The server's recovery key changed"
        case .pendingRecovers(let count): "Waiting for you: \(count) \(count == 1 ? "member" : "members") with reset keys"
        case .regrantRefused: "Couldn't recover a member's access to this vault"
        }
    }

    var detail: String? {
        switch self {
        case .updatingKeys: nil
        case .rotationPending:
            "Halo will try again the next time this vault opens. Members who were removed are already cut off."
        case .trust(let problem, let vault): SharedVaultWording.message(for: problem, vault: vault).detail
        case .noPermission: "Your change was undone. Ask a Manager if you need to edit here."
        case .removedByAdmin:
            "Halo signed the removal for this vault and changed its keys. Ask your server's admin if this is unexpected."
        case .addingFromGroups, .grantRefused, .leftGroups, .rulesRemovedByAdmin: nil
        case .recoveryTurnedOn:
            "If a member loses their passphrase and Recovery Key, a Recovery admin can give them this vault back."
        case .recoveryKeyChanged(let fingerprint):
            "Compare this fingerprint with a Recovery admin before you trust it: \(fingerprint). Until then this vault stays on its old key."
        case .pendingRecovers:
            "An admin approved a reset of their keys. Re-add them or remove them in Members; until then this vault's keys can't change."
        case .regrantRefused(let message): message
        }
    }

    var isDismissible: Bool {
        switch self {
        case .noPermission, .removedByAdmin, .grantRefused, .leftGroups, .rulesRemovedByAdmin: true
        case .recoveryTurnedOn, .regrantRefused: true
        default: false
        }
    }

    /// The notice's button, if it has one.
    var actionTitle: String? {
        switch self {
        case .recoveryTurnedOn: "Turn Off…"
        case .recoveryKeyChanged: "Trust New Key…"
        case .pendingRecovers: "Members…"
        default: nil
        }
    }

    var identifier: String {
        switch self {
        case .updatingKeys: "rotationProgress"
        case .rotationPending: "rotationPending"
        case .trust(.keyChanged, _): "trustKeyChanged"
        case .trust(.logMismatch, _): "trustLogMismatch"
        case .trust(.keysMismatch, _): "trustKeysMismatch"
        case .noPermission: "noPermission"
        case .removedByAdmin(let username): "removedByAdmin-\(username)"
        case .addingFromGroups: "addingFromGroups"
        case .grantRefused(let username, let reason): "grantRefused-\(username)-\(reason)"
        case .leftGroups(let usernames): "leftGroups-\(usernames.joined(separator: ","))"
        case .rulesRemovedByAdmin(let groupNames): "rulesRemovedByAdmin-\(groupNames.joined(separator: ","))"
        case .recoveryTurnedOn: "recoveryTurnedOn"
        case .recoveryKeyChanged: "recoveryKeyChanged"
        case .pendingRecovers: "pendingRecovers"
        case .regrantRefused(let message): "regrantRefused-\(message)"
        }
    }
}

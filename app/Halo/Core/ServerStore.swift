import Foundation
import Observation
#if os(iOS)
import UIKit
#endif

/// Receives a server account's callbacks on Halo's sync thread (server spec §5.1 step 4).
/// A rotated refresh token is written inline to a fresh Keychain slot without
/// reading the protected value. Everything else hops to the main actor; nothing here calls the account
/// (its blocking methods fail inside a callback).
final class ServerBridge: ServerAccountListener, @unchecked Sendable {
    private let keyStore: VaultKeyStore
    private let defaults: UserDefaults
    static func signOutKey(_ id: String) -> String { "HaloServerSignedOut.\(id)" }

    /// Serializes token writes with sign-out.
    private let lock = NSLock()
    private var saving = true
    private var rotatedDevice: String?
    private var progressSequence: UInt64 = 0
    private let onStatus: @Sendable () -> Void
    private let onVaultStatus: @Sendable (String) -> Void
    private let onVaultGone: @Sendable (String) -> Void
    private let onMembers: @Sendable (String) -> Void
    private let onRotation: @Sendable (String, UInt32, UInt32) -> Void
    private let onTrustProblem: @Sendable (String, TrustProblem) -> Void
    private let onForbidden: @Sendable (String, String) -> Void
    private let onAdminRemoved: @Sendable (String, [String]) -> Void
    private let onGroupRulesRemoved: @Sendable (String, [String]) -> Void
    private let onGroupGrantsProgress: @Sendable (String, UInt32, UInt64) -> Void
    private let onGroupGrantRefused: @Sendable (String, String, String) -> Void
    private let onLeftGroups: @Sendable (String, [String]) -> Void
    private let onRecoveryRequests: @Sendable (UInt32) -> Void
    private let onRecoveryHolders: @Sendable (UInt32) -> Void
    private let onPendingRecovers: @Sendable (String) -> Void
    private let onRecoveryRequestState: @Sendable (RecoveryRequestState) -> Void
    private let onRecoveryTurnedOn: @Sendable (String) -> Void
    private let onRecoveryKeyChanged: @Sendable (String, String) -> Void
    private let onRecoveryProgress: @Sendable (UInt32, UInt32, UInt64) -> Void
    private let onRegrantRefused: @Sendable (String, String) -> Void

    init(keyStore: VaultKeyStore, defaults: UserDefaults = .standard, onStatus: @escaping @Sendable () -> Void,
         onVaultStatus: @escaping @Sendable (String) -> Void, onVaultGone: @escaping @Sendable (String) -> Void,
         onMembers: @escaping @Sendable (String) -> Void = { _ in },
         onRotation: @escaping @Sendable (String, UInt32, UInt32) -> Void = { _, _, _ in },
         onTrustProblem: @escaping @Sendable (String, TrustProblem) -> Void = { _, _ in },
         onForbidden: @escaping @Sendable (String, String) -> Void = { _, _ in },
         onAdminRemoved: @escaping @Sendable (String, [String]) -> Void = { _, _ in },
         onGroupRulesRemoved: @escaping @Sendable (String, [String]) -> Void = { _, _ in },
         onGroupGrantsProgress: @escaping @Sendable (String, UInt32, UInt64) -> Void = { _, _, _ in },
         onGroupGrantRefused: @escaping @Sendable (String, String, String) -> Void = { _, _, _ in },
         onLeftGroups: @escaping @Sendable (String, [String]) -> Void = { _, _ in },
         onRecoveryRequests: @escaping @Sendable (UInt32) -> Void = { _ in },
         onRecoveryHolders: @escaping @Sendable (UInt32) -> Void = { _ in },
         onPendingRecovers: @escaping @Sendable (String) -> Void = { _ in },
         onRecoveryRequestState: @escaping @Sendable (RecoveryRequestState) -> Void = { _ in },
         onRecoveryTurnedOn: @escaping @Sendable (String) -> Void = { _ in },
         onRecoveryKeyChanged: @escaping @Sendable (String, String) -> Void = { _, _ in },
         onRecoveryProgress: @escaping @Sendable (UInt32, UInt32, UInt64) -> Void = { _, _, _ in },
         onRegrantRefused: @escaping @Sendable (String, String) -> Void = { _, _ in }) {
        self.keyStore = keyStore
        self.defaults = defaults
        self.onStatus = onStatus
        self.onVaultStatus = onVaultStatus
        self.onVaultGone = onVaultGone
        self.onMembers = onMembers
        self.onRotation = onRotation
        self.onTrustProblem = onTrustProblem
        self.onForbidden = onForbidden
        self.onAdminRemoved = onAdminRemoved
        self.onGroupRulesRemoved = onGroupRulesRemoved
        self.onGroupGrantsProgress = onGroupGrantsProgress
        self.onGroupGrantRefused = onGroupGrantRefused
        self.onLeftGroups = onLeftGroups
        self.onRecoveryRequests = onRecoveryRequests
        self.onRecoveryHolders = onRecoveryHolders
        self.onPendingRecovers = onPendingRecovers
        self.onRecoveryRequestState = onRecoveryRequestState
        self.onRecoveryTurnedOn = onRecoveryTurnedOn
        self.onRecoveryKeyChanged = onRecoveryKeyChanged
        self.onRecoveryProgress = onRecoveryProgress
        self.onRegrantRefused = onRegrantRefused
    }

    /// True only once stored: Rust keeps the new token unused until then and asks again.
    /// Refused once the account signed out or was removed, so a late rotation can't put
    /// back the item the sign-out deleted.
    func saveRefreshToken(accountId: String, deviceId: String, token: String) -> Bool {
        lock.withLock {
            guard saving, persist(token, accountId: accountId) else { return false }
            rotatedDevice = deviceId
            return true
        }
    }

    /// The driver can rotate before the sign-in result reaches the main actor.
    func saveInitialToken(accountId: String, deviceId: String, token: String) -> Bool {
        lock.withLock {
            saving = true
            if rotatedDevice == deviceId { return true }
            if persist(token, accountId: accountId) { return true }
            defaults.set(true, forKey: Self.signOutKey(accountId))
            return false
        }
    }

    private func persist(_ token: String, accountId: String) -> Bool {
        do {
            try keyStore.save(key: Data(token.utf8), account: VaultKeyAccount.refreshToken(accountId))
            defaults.removeObject(forKey: Self.signOutKey(accountId))
            return true
        } catch {
            return false
        }
    }

    /// Sign-out or removal: no more tokens are saved. A new sign-in turns saving back on.
    func setSaving(_ on: Bool) { lock.withLock { saving = on } }

    func statusChanged(accountId: String) { onStatus() }
    func vaultStatusChanged(entryId: String) { onVaultStatus(entryId) }
    func vaultGone(entryId: String) { onVaultGone(entryId) }
    func membersChanged(entryId: String) { onMembers(entryId) }
    func rotationProgress(entryId: String, done: UInt32, total: UInt32) { onRotation(entryId, done, total) }
    func vaultTrustProblem(entryId: String, problem: TrustProblem) { onTrustProblem(entryId, problem) }
    func recordForbidden(entryId: String, recordId: String) { onForbidden(entryId, recordId) }
    func membersRemovedByAdmin(entryId: String, usernames: [String]) { onAdminRemoved(entryId, usernames) }
    func groupRulesRemovedByAdmin(entryId: String, groupNames: [String]) { onGroupRulesRemoved(entryId, groupNames) }
    func groupGrantsProgress(entryId: String, adding: UInt32) {
        // Numbered here, on the callback thread, before the hop to the main actor.
        let sequence = lock.withLock { () -> UInt64 in
            progressSequence += 1
            return progressSequence
        }
        onGroupGrantsProgress(entryId, adding, sequence)
    }
    func groupGrantRefused(entryId: String, username: String, reason: String) {
        onGroupGrantRefused(entryId, username, reason)
    }
    func membersLeftGroups(entryId: String, usernames: [String]) { onLeftGroups(entryId, usernames) }

    // Recovery (slice 5).
    func recoveryRequestsChanged(count: UInt32) { onRecoveryRequests(count) }
    func recoveryHoldersChanged(count: UInt32) { onRecoveryHolders(count) }
    func pendingRecoversChanged(entryId: String) { onPendingRecovers(entryId) }
    func recoveryRequestChanged(state: RecoveryRequestState) { onRecoveryRequestState(state) }
    func recoveryTurnedOn(entryId: String) { onRecoveryTurnedOn(entryId) }
    func recoveryKeyChanged(entryId: String, fingerprint: String) { onRecoveryKeyChanged(entryId, fingerprint) }
    func recoveryProgress(done: UInt32, total: UInt32) {
        // Numbered like `groupGrantsProgress`: the hops to the main actor may reorder.
        let sequence = lock.withLock { () -> UInt64 in
            progressSequence += 1
            return progressSequence
        }
        onRecoveryProgress(done, total, sequence)
    }
    func recoveryRegrantRefused(vaultId: String, message: String) { onRegrantRefused(vaultId, message) }
}

/// A server account's recovery state from its listener (slice 5): the Recovery admin's badge
/// counts, the user's own request, a pass's progress and the refused re-grants of vaults
/// this device doesn't have. Plain state, so it is testable without an account.
struct ServerRecoveryState: Equatable {
    /// One refused background re-grant (`recoveryRegrantRefused`) of a server vault not on this device.
    struct RegrantRefusal: Equatable, Hashable {
        var vaultId: String
        var message: String
    }

    /// Open recovery requests (holders and break-glass only); 0 clears the badge.
    var requestCount: UInt32 = 0
    /// Recovery admins waiting to be given the key; 0 clears the badge.
    var waitingHolderCount: UInt32 = 0
    /// The state of this user's own latest request; nil when they never asked.
    var requestState: RecoveryRequestState?
    /// The vaults of a recovery pass (an approval, a holder's re-grants); nil once done.
    var progress: VaultStore.RotationProgress?
    /// Refused re-grants of vaults that aren't on this device, oldest first, until dismissed.
    var regrantRefusals: [RegrantRefusal] = []
    private var lastProgressSequence: UInt64 = 0

    /// The most refusals kept; the oldest are dropped.
    static let refusalLimit = 10

    /// `recoveryProgress`: `sequence` is the bridge's numbering; an older update is ignored
    /// (returns false). The pass is over once every vault is done (or there was none).
    @discardableResult
    mutating func progress(done: UInt32, total: UInt32, sequence: UInt64? = nil) -> Bool {
        if let sequence {
            guard sequence > lastProgressSequence else { return false }
            lastProgressSequence = sequence
        }
        progress = total == 0 || done >= total ? nil : VaultStore.RotationProgress(done: done, total: total)
        return true
    }

    mutating func regrantRefused(vaultId: String, message: String) {
        let refusal = RegrantRefusal(vaultId: vaultId, message: message)
        guard !regrantRefusals.contains(refusal) else { return }
        regrantRefusals.append(refusal)
        if regrantRefusals.count > Self.refusalLimit {
            regrantRefusals.removeFirst(regrantRefusals.count - Self.refusalLimit)
        }
    }

    mutating func dismiss(_ refusal: RegrantRefusal) { regrantRefusals.removeAll { $0 == refusal } }
}

/// One server account (one per server): its sign-in state, its sync status and its
/// vaults' statuses. Owned by `AppStore`; blocking `ServerAccount` calls run in
/// detached tasks.
@MainActor
@Observable
final class ServerStore: Identifiable {
    /// The server's user id (`VaultKind.server(url:accountId:)`).
    let id: String
    private(set) var info: ServerAccountInfo
    private(set) var status: ServerStatus
    /// Per server vault entry, as last reported.
    private(set) var vaultStatuses: [String: ServerStatus] = [:]
    /// Resumed or signed in during this launch.
    private(set) var resumed = false
    /// There was no refresh token, or this device signed out: "Sign in again".
    private(set) var needsSignIn = false
    /// Recovery (slice 5), from the listener.
    private(set) var recovery = ServerRecoveryState()

    @ObservationIgnored let account: ServerAccount
    @ObservationIgnored let keyStore: VaultKeyStore
    @ObservationIgnored let passphrases: PassphraseSchedule
    @ObservationIgnored private var bridge: ServerBridge?
    /// Called after the account's status changes (a sign-out locks its vaults in Rust).
    @ObservationIgnored var onStatusChange: (() -> Void)?
    /// Called with an entry id the server deleted or took away.
    @ObservationIgnored var onVaultGone: ((String) -> Void)?
    /// Called after a vault's status changed (a pull may have brought its name).
    @ObservationIgnored var onVaultStatusChange: ((String) -> Void)?
    /// Shared vaults (spec §7): the member list or the keys changed, a rotation advanced
    /// (done, total), a trust check failed, the server refused a record change.
    @ObservationIgnored var onMembersChanged: ((String) -> Void)?
    @ObservationIgnored var onRotationProgress: ((String, UInt32, UInt32) -> Void)?
    @ObservationIgnored var onTrustProblem: ((String, TrustProblem) -> Void)?
    @ObservationIgnored var onRecordForbidden: ((String) -> Void)?
    /// This device signed the removal of members a server administrator cut off (usernames).
    @ObservationIgnored var onMembersRemovedByAdmin: ((String, [String]) -> Void)?
    /// Directory groups (slice 4): rules an administrator deleted (group names), people still to
    /// add, a refused grant (username, reason), members the directory cut off (usernames).
    @ObservationIgnored var onGroupRulesRemovedByAdmin: ((String, [String]) -> Void)?
    @ObservationIgnored var onGroupGrantsProgress: ((String, UInt32, UInt64) -> Void)?
    @ObservationIgnored var onGroupGrantRefused: ((String, String, String) -> Void)?
    @ObservationIgnored var onMembersLeftGroups: ((String, [String]) -> Void)?
    /// Recovery events that require action beyond updating the observed counts and progress.
    @ObservationIgnored var onPendingRecoversChanged: ((String) -> Void)?
    @ObservationIgnored var onRecoveryRequestChanged: ((RecoveryRequestState) -> Void)?
    @ObservationIgnored var onRecoveryTurnedOn: ((String) -> Void)?
    @ObservationIgnored var onRecoveryKeyChanged: ((String, String) -> Void)?
    /// Refusals identify the vault by server id.
    @ObservationIgnored var onRegrantRefused: ((String, String) -> Void)?
    /// Called after `refresh` found the key pair newly unlocked (an approved recovery hands
    /// over its private key on the next status read).
    @ObservationIgnored var onKeyPairUnlocked: (() -> Void)?

    /// Sets the listener first, as `resume` and token rotation need it.
    init(account: ServerAccount, keyStore: VaultKeyStore, passphrases: PassphraseSchedule) {
        self.account = account
        self.keyStore = keyStore
        self.passphrases = passphrases
        let info = account.info()
        id = info.accountId
        self.info = info
        status = account.status()
        needsSignIn = passphrases.defaults.bool(forKey: ServerBridge.signOutKey(id))
        let bridge = ServerBridge(
            keyStore: keyStore, defaults: passphrases.defaults,
            onStatus: { [weak self] in Task { @MainActor in self?.refresh() } },
            onVaultStatus: { [weak self] entry in Task { @MainActor in self?.refreshVault(entry) } },
            onVaultGone: { [weak self] entry in Task { @MainActor in self?.onVaultGone?(entry) } },
            onMembers: { [weak self] entry in Task { @MainActor in self?.onMembersChanged?(entry) } },
            onRotation: { [weak self] entry, done, total in
                Task { @MainActor in self?.onRotationProgress?(entry, done, total) }
            },
            onTrustProblem: { [weak self] entry, problem in
                Task { @MainActor in self?.onTrustProblem?(entry, problem) }
            },
            onForbidden: { [weak self] entry, _ in Task { @MainActor in self?.onRecordForbidden?(entry) } },
            onAdminRemoved: { [weak self] entry, names in
                Task { @MainActor in self?.onMembersRemovedByAdmin?(entry, names) }
            },
            onGroupRulesRemoved: { [weak self] entry, names in
                Task { @MainActor in self?.onGroupRulesRemovedByAdmin?(entry, names) }
            },
            onGroupGrantsProgress: { [weak self] entry, adding, sequence in
                Task { @MainActor in self?.onGroupGrantsProgress?(entry, adding, sequence) }
            },
            onGroupGrantRefused: { [weak self] entry, username, reason in
                Task { @MainActor in self?.onGroupGrantRefused?(entry, username, reason) }
            },
            onLeftGroups: { [weak self] entry, names in
                Task { @MainActor in self?.onMembersLeftGroups?(entry, names) }
            },
            onRecoveryRequests: { [weak self] count in Task { @MainActor in self?.recoveryRequestsChanged(count) } },
            onRecoveryHolders: { [weak self] count in Task { @MainActor in self?.recoveryHoldersChanged(count) } },
            onPendingRecovers: { [weak self] entry in Task { @MainActor in self?.onPendingRecoversChanged?(entry) } },
            onRecoveryRequestState: { [weak self] state in
                Task { @MainActor in self?.recoveryRequestChanged(state) }
            },
            onRecoveryTurnedOn: { [weak self] entry in Task { @MainActor in self?.onRecoveryTurnedOn?(entry) } },
            onRecoveryKeyChanged: { [weak self] entry, fingerprint in
                Task { @MainActor in self?.onRecoveryKeyChanged?(entry, fingerprint) }
            },
            onRecoveryProgress: { [weak self] done, total, sequence in
                Task { @MainActor in self?.recovery.progress(done: done, total: total, sequence: sequence) }
            },
            onRegrantRefused: { [weak self] vaultId, message in
                Task { @MainActor in self?.onRegrantRefused?(vaultId, message) }
            }
        )
        bridge.setSaving(!needsSignIn)
        self.bridge = bridge
        account.setListener(listener: bridge)
    }

    var host: String { info.host }
    /// No token, a sign-out here, or a session the server refused (revoked, disabled, idle).
    var isSignedOut: Bool { needsSignIn || (resumed && status == .signedOut) }
    var url: String { info.url }
    var username: String { info.username }
    var keyPairUnlocked: Bool { info.keyPairUnlocked }
    var refreshTokenAccount: String { VaultKeyAccount.refreshToken(id) }
    var privateKeyAccount: String { VaultKeyAccount.serverKey(id) }
    /// "Require passphrase every N days": the server's latest answer, else the one kept
    /// from the last live session (at launch nothing has been refreshed yet).
    var passphraseEveryDays: UInt32? { info.passphraseEveryDays ?? passphrases.period(id) }
    var passphraseDue: Bool { passphrases.isDue(id, everyDays: passphraseEveryDays) }
    /// Open recovery requests for a Recovery admin's badge.
    var recoveryRequestCount: UInt32 { recovery.requestCount }
    /// Recovery admins waiting to be given the key, for the badge.
    var waitingHolderCount: UInt32 { recovery.waitingHolderCount }
    /// This user's own latest recovery request (nil: never asked).
    var recoveryRequestState: RecoveryRequestState? { recovery.requestState }
    /// A recovery pass's vaults done of the total; nil when none is running.
    var recoveryProgress: VaultStore.RotationProgress? { recovery.progress }

    /// What a vault of this account shows: nil before the account was resumed (its
    /// vaults are locked anyway), signed out without a token, else its own status.
    func status(ofVault entryId: String) -> ServerStatus? {
        if needsSignIn { return .signedOut }
        guard resumed else { return nil }
        return vaultStatuses[entryId] ?? status
    }

    /// Reads `info` and `status` again (cheap; safe on the main actor).
    func refresh() {
        let wasUnlocked = info.keyPairUnlocked
        info = account.info()
        status = account.status()
        recovery.requestState = info.recoveryRequest
        // While a session is live, `info` carries the server's setting (nil = off).
        if resumed, status != .signedOut { passphrases.recordPeriod(id, everyDays: info.passphraseEveryDays) }
        for entry in Array(vaultStatuses.keys) { vaultStatuses[entry] = account.vaultStatus(entryId: entry) }
        onStatusChange?()
        if !wasUnlocked, info.keyPairUnlocked { onKeyPairUnlocked?() }
    }

    // MARK: Recovery (slice 5)

    func recoveryRequestsChanged(_ count: UInt32) {
        recovery.requestCount = count
    }

    func recoveryHoldersChanged(_ count: UInt32) {
        recovery.waitingHolderCount = count
    }

    func recoveryRequestChanged(_ state: RecoveryRequestState) {
        recovery.requestState = state
        onRecoveryRequestChanged?(state)
    }

    /// A refused re-grant of a server vault this device doesn't have: shown on the account.
    func noteRegrantRefused(vaultId: String, message: String) {
        recovery.regrantRefused(vaultId: vaultId, message: message)
    }

    func dismiss(_ refusal: ServerRecoveryState.RegrantRefusal) { recovery.dismiss(refusal) }

    /// The entry on this device of a SERVER vault id (blocks on the network: runs detached);
    /// nil when it isn't here or the list can't be read.
    func entryId(ofServerVault vaultId: String) async -> String? {
        let account = account
        let listed = await Task.detached { try? account.listVaults() }.value
        return listed?.first { $0.vaultId == vaultId }?.entryId
    }

    /// How many members of a vault wait for a Manager's re-add (Managers only; nil when the
    /// list can't be read or isn't this member's to see). Blocks on the network: runs detached.
    func pendingRecoverCount(entryId: String) async -> Int? {
        let account = account
        return await Task.detached { try? account.vaultMembers(entryId: entryId).pendingRecovers().count }.value
    }

    /// Turns a vault's admin recovery on or off (Managers; Off asks for a rotation).
    func setRecovery(entryId: String, on: Bool) async throws {
        let account = account
        try await Task.detached { try account.vaultMembers(entryId: entryId).setRecovery(on: on) }.value
    }

    /// Trusts the server's new recovery key, by the fingerprint the Manager was SHOWN.
    func trustNewRecoveryKey(entryId: String, fingerprint: String) async throws {
        let account = account
        try await Task.detached {
            try account.vaultMembers(entryId: entryId).trustNewRecoveryKey(fingerprint: fingerprint)
        }.value
    }

    func refreshVault(_ entryId: String) {
        vaultStatuses[entryId] = account.vaultStatus(entryId: entryId)
        onVaultStatusChange?(entryId)
    }

    /// The vault's members object for the Members sheet (needs the key pair unlocked).
    func vaultMembers(entryId: String) async throws -> VaultMembers {
        let account = account
        return try await Task.detached { try account.vaultMembers(entryId: entryId) }.value
    }

    /// The vault's member list (blocks on the network: runs detached). Nil when it can't be
    /// read (offline, locked, not a manager's concern): callers keep what they had.
    func membersInfo(entryId: String) async -> MembersInfo? {
        let account = account
        return await Task.detached { try? account.vaultMembers(entryId: entryId).list() }.value
    }

    /// Starts syncing with the Keychain's refresh token (nil: none there, so "Sign in
    /// again") and, when it was read, the key pair's private bytes.
    func resume(refreshToken: String?, privateKey: Data?) async {
        let account = account
        let token = refreshToken ?? ""
        do {
            try await Task.detached { try account.resume(refreshToken: token, privateKey: privateKey) }.value
            resumed = true
            needsSignIn = false
        } catch let error as HaloError where error.kind == .signedOut {
            needsSignIn = true
        } catch {
            // A damaged key item (`.invalid`) goes; anything else keeps it for next time.
            // Either way resume without it: the passphrase unlocks the key pair.
            if (error as? HaloError)?.kind == .invalid { keyStore.delete(account: privateKeyAccount) }
            resumed = (try? await Task.detached { try account.resume(refreshToken: token, privateKey: nil) }.value) != nil
            needsSignIn = !resumed
        }
        refresh()
    }

    /// Prevent a retained Keychain item from undoing an offline sign-out on relaunch.
    func beginSignOut() {
        stopSavingTokens()
        passphrases.defaults.set(true, forKey: ServerBridge.signOutKey(id))
        needsSignIn = true
    }

    func signedIn(refreshToken: String) -> Bool {
        let saved = bridge?.saveInitialToken(accountId: id, deviceId: account.info().deviceId, token: refreshToken)
        resumed = true
        needsSignIn = false
        refresh()
        return saved == true
    }

    /// Keeps the key pair's private bytes for Face ID / Touch ID. Returns whether saved.
    @discardableResult
    func savePrivateKey(_ handoff: KeyHandoff) -> Bool {
        (try? keyStore.save(key: handoff.bytes, account: privateKeyAccount)) != nil
    }

    /// Forgets this account's Keychain items (sign-out, removal).
    func deleteKeychainItems() {
        keyStore.delete(account: refreshTokenAccount)
        keyStore.delete(account: privateKeyAccount)
    }

    /// Before signing out or removing the account: rotated tokens are no longer saved.
    func stopSavingTokens() { bridge?.setSaving(false) }

    /// Halo locked: Rust forgets the unlocked key pair (the Keychain keeps its bytes).
    func lockKeyPair() {
        account.lockKeyPair()
        refresh()
    }

}

extension VaultEntry {
    /// The server account of a server vault.
    var serverAccountId: String? {
        if case .server(_, let accountId) = kind { return accountId }
        return nil
    }

    var isServer: Bool { serverAccountId != nil }
}

/// The device name the server shows in its web admin (server spec §5.1 step 2), and the
/// platform it records.
enum DeviceIdentity {
    @MainActor
    static var name: String {
        #if os(macOS)
        Host.current().localizedName ?? "Mac"
        #else
        UIDevice.current.name
        #endif
    }

    static var platform: String {
        #if os(macOS)
        "macOS"
        #else
        "iOS"
        #endif
    }
}

/// "Require passphrase every N days" (server spec §3.3): the server sends the period, the
/// app enforces it. Until it's due, Face ID / Touch ID may use the key pair's Keychain item.
struct PassphraseSchedule {
    let defaults: UserDefaults

    private static func key(_ accountId: String) -> String { "HaloServerPassphraseAt.\(accountId)" }

    func lastEntered(_ accountId: String) -> Date? {
        defaults.object(forKey: Self.key(accountId)) as? Date
    }

    func record(_ accountId: String, at date: Date = .now) {
        defaults.set(date, forKey: Self.key(accountId))
    }

    func forget(_ accountId: String) {
        defaults.removeObject(forKey: Self.key(accountId))
        defaults.removeObject(forKey: Self.periodKey(accountId))
    }

    private static func periodKey(_ accountId: String) -> String { "HaloServerPassphraseDays.\(accountId)" }

    /// The period last seen while a session was live (0 = off), for launch.
    func period(_ accountId: String) -> UInt32? {
        (defaults.object(forKey: Self.periodKey(accountId)) as? Int).map { UInt32(clamping: $0) }
    }

    func recordPeriod(_ accountId: String, everyDays: UInt32?) {
        defaults.set(Int(everyDays ?? 0), forKey: Self.periodKey(accountId))
    }

    func isDue(_ accountId: String, everyDays: UInt32?, now: Date = .now) -> Bool {
        Self.isDue(lastEntered: lastEntered(accountId), everyDays: everyDays, now: now)
    }

    static func isDue(lastEntered: Date?, everyDays: UInt32?, now: Date) -> Bool {
        guard let everyDays, everyDays > 0 else { return false }
        guard let lastEntered else { return true }
        return now.timeIntervalSince(lastEntered) >= Double(everyDays) * 86_400
    }
}

import Foundation
import Observation
#if os(iOS)
import UIKit
#endif

/// Receives a server account's callbacks on Halo's sync thread (server spec §5.1 step 4).
/// A rotated refresh token is written inline: a Keychain delete + add, which never
/// prompts. Everything else hops to the main actor; nothing here calls the account
/// (its blocking methods fail inside a callback).
final class ServerBridge: ServerAccountListener, @unchecked Sendable {
    private let keyStore: VaultKeyStore
    /// Guards `saving`.
    private let lock = NSLock()
    private var saving = true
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

    init(keyStore: VaultKeyStore, onStatus: @escaping @Sendable () -> Void,
         onVaultStatus: @escaping @Sendable (String) -> Void, onVaultGone: @escaping @Sendable (String) -> Void,
         onMembers: @escaping @Sendable (String) -> Void = { _ in },
         onRotation: @escaping @Sendable (String, UInt32, UInt32) -> Void = { _, _, _ in },
         onTrustProblem: @escaping @Sendable (String, TrustProblem) -> Void = { _, _ in },
         onForbidden: @escaping @Sendable (String, String) -> Void = { _, _ in },
         onAdminRemoved: @escaping @Sendable (String, [String]) -> Void = { _, _ in },
         onGroupRulesRemoved: @escaping @Sendable (String, [String]) -> Void = { _, _ in },
         onGroupGrantsProgress: @escaping @Sendable (String, UInt32, UInt64) -> Void = { _, _, _ in },
         onGroupGrantRefused: @escaping @Sendable (String, String, String) -> Void = { _, _, _ in },
         onLeftGroups: @escaping @Sendable (String, [String]) -> Void = { _, _ in }) {
        self.keyStore = keyStore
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
    }

    /// True only once stored: Rust keeps the new token unused until then and asks again.
    /// Refused once the account signed out or was removed, so a late rotation can't put
    /// back the item the sign-out deleted.
    func saveRefreshToken(accountId: String, token: String) -> Bool {
        guard lock.withLock({ saving }) else { return false }
        do {
            try keyStore.save(key: Data(token.utf8), account: VaultKeyAccount.refreshToken(accountId))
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

    /// Sets the listener first, as `resume` and token rotation need it.
    init(account: ServerAccount, keyStore: VaultKeyStore, passphrases: PassphraseSchedule) {
        self.account = account
        self.keyStore = keyStore
        self.passphrases = passphrases
        let info = account.info()
        id = info.accountId
        self.info = info
        status = account.status()
        let bridge = ServerBridge(
            keyStore: keyStore,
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
            }
        )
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

    /// What a vault of this account shows: nil before the account was resumed (its
    /// vaults are locked anyway), signed out without a token, else its own status.
    func status(ofVault entryId: String) -> ServerStatus? {
        if needsSignIn { return .signedOut }
        guard resumed else { return nil }
        return vaultStatuses[entryId] ?? status
    }

    /// Reads `info` and `status` again (cheap; safe on the main actor).
    func refresh() {
        info = account.info()
        status = account.status()
        // While a session is live, `info` carries the server's setting (nil = off).
        if resumed, status != .signedOut { passphrases.recordPeriod(id, everyDays: info.passphraseEveryDays) }
        for entry in Array(vaultStatuses.keys) { vaultStatuses[entry] = account.vaultStatus(entryId: entry) }
        onStatusChange?()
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

    /// After a sign-in: the new refresh token is already in the Keychain.
    func signedIn() {
        bridge?.setSaving(true)
        resumed = true
        needsSignIn = false
        refresh()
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

    /// Marks the account signed out locally (after `signOut()`).
    func markSignedOut() {
        stopSavingTokens()
        needsSignIn = true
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

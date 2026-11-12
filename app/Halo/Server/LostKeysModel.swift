import Foundation
import Observation

/// The three `ServerAccount` calls of the lost-keys flow (server recovery spec §5.2). Each
/// blocks on the network, so callers run them in detached tasks. A protocol so tests can fake it.
protocol LostKeysAccount: AnyObject, Sendable {
    func requestRecovery(passphrase: String) throws -> String
    func recoveryRequestStatus() throws -> RecoveryRequestInfo?
    func cancelRecoveryRequest() throws
}

extension ServerAccount: LostKeysAccount {}

/// Where the key pair step starts once an account is signed in: an open recovery request
/// shows the waiting screen, an account whose keys an administrator reset goes straight to the
/// lost-keys step (spec §5.6), otherwise the passphrase (or a new one on the first device).
enum KeyPairStart: Equatable {
    case unlocked
    case newPassphrase
    case passphrase
    case lostKeys
    case waiting

    static func after(hasKeyPair: Bool, keyPairUnlocked: Bool, keysReset: Bool,
                      request: RecoveryRequestState?) -> KeyPairStart {
        if keyPairUnlocked { return .unlocked }
        if request == .open { return .waiting }
        if keysReset { return .lostKeys }
        return hasKeyPair ? .passphrase : .newPassphrase
    }

    /// From the account's own `info()` (fresh after a sign-in; the listener's request state
    /// may not have arrived yet).
    static func of(_ info: ServerAccountInfo, hasKeyPair: Bool = true) -> KeyPairStart {
        after(hasKeyPair: hasKeyPair, keyPairUnlocked: info.keyPairUnlocked,
              keysReset: info.keysReset, request: info.recoveryRequest)
    }

    @MainActor
    static func of(_ server: ServerStore, hasKeyPair: Bool = true) -> KeyPairStart {
        server.refresh()
        return of(server.info, hasKeyPair: hasKeyPair)
    }
}

/// Lost both the passphrase and the Recovery Key (spec §5.2): the typed-username check, the
/// request, and the waiting screen's state. Every status read is handed to `received` first,
/// with its private key (which Rust gives out once, after adopting the new keys): the app saves
/// it to the Keychain there and opens the recovered vaults, and answers false when the key
/// came but couldn't be saved. The model never keeps it.
@MainActor @Observable
final class LostKeysModel {
    enum Phase: Equatable {
        case loading
        /// Never asked (or the request is gone).
        case none
        case open
        case approved
        case denied
        case cancelled
        case expired
    }

    enum RequestOutcome: Equatable {
        /// The new Recovery Key to confirm.
        case code(String)
        /// A request is open already: show the waiting screen.
        case pending
        /// `error` says why.
        case failed
    }

    /// A vault of the request on the waiting screen.
    struct VaultRow: Identifiable, Equatable {
        /// The server's vault id.
        let id: String
        let shortId: String
        let name: String
        let status: String
        let recovered: Bool
    }

    static let keyNotSavedMessage =
        "Couldn't save your new key on this device. Unlock with your new passphrase to finish."

    let username: String
    /// The new private key came but couldn't be saved: unlocking with the new passphrase
    /// hands it over again (and saves it the usual way).
    private(set) var keyNotSaved = false
    /// The latest answer, without its private key.
    private(set) var info: RecoveryRequestInfo?
    private(set) var loaded = false
    private(set) var working = false
    var error: String?

    @ObservationIgnored private let account: any LostKeysAccount
    @ObservationIgnored private let received: @MainActor (RecoveryRequestInfo) async -> Bool
    @ObservationIgnored private var generation = 0

    init(account: any LostKeysAccount, username: String,
         received: @escaping @MainActor (RecoveryRequestInfo) async -> Bool = { _ in true }) {
        self.account = account
        self.username = username
        self.received = received
    }

    /// The typed username must be the account's, ignoring case and surrounding space.
    static func usernameMatches(_ typed: String, username: String) -> Bool {
        let typed = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        let username = username.trimmingCharacters(in: .whitespacesAndNewlines)
        return !typed.isEmpty && typed.caseInsensitiveCompare(username) == .orderedSame
    }

    func usernameMatches(_ typed: String) -> Bool { Self.usernameMatches(typed, username: username) }

    var phase: Phase {
        guard loaded else { return .loading }
        switch info?.state {
        case nil: return .none
        case .open: return .open
        case .approved: return .approved
        case .denied: return .denied
        case .cancelled: return .cancelled
        case .expired: return .expired
        }
    }

    var canCancel: Bool { phase == .open }
    var canAskAgain: Bool { [.none, .denied, .cancelled, .expired].contains(phase) }

    var headline: String {
        switch phase {
        case .loading, .open: "Waiting for a Recovery admin"
        case .none: "You haven't asked for recovery."
        case .approved: "Recovery approved"
        case .denied: "Your recovery request was denied. Contact your administrator."
        case .cancelled: "You cancelled your recovery request."
        case .expired: "Your recovery request expired."
        }
    }

    var detail: String? {
        switch phase {
        case .open:
            let expires = info.map { Date(timeIntervalSince1970: TimeInterval($0.expiresAt)) }
            let until = expires.map { " It expires \($0.formatted(date: .abbreviated, time: .shortened))." } ?? ""
            return "A Recovery admin will check with you in person or by phone before approving.\(until) If your passphrase turns up, cancel the request."
        case .approved:
            return "Your new keys are ready. Vaults recoverable by admins come back one by one; other shared vaults come back when a Manager re-adds you."
        case .expired:
            return "Requests expire after 7 days. Ask again to make a new one."
        case .loading, .none, .denied, .cancelled:
            return nil
        }
    }

    /// "Your new key: 12345 …" while the request is open and this device knows the new keys.
    var fingerprintLine: String? {
        guard phase == .open, let fingerprint = info?.fingerprint else { return nil }
        return "Your new key: \(fingerprint)"
    }

    /// The vaults the request listed, in its order. `name` maps an entry id on this device to
    /// its vault's name; others show their short id.
    func rows(name: (String) -> String?) -> [VaultRow] {
        (info?.vaults ?? []).map { vault in
            let shortId = String(vault.vaultId.prefix(8))
            let named = vault.entryId.flatMap(name) ?? "Vault \(shortId)"
            let status = switch vault.state {
            case .recovered: "Recovered"
            case .waitingForHolder: "Waiting for a Recovery admin"
            case .waitingForManager: "Waiting for a Manager of \(named)"
            }
            return VaultRow(id: vault.vaultId, shortId: shortId, name: named, status: status,
                            recovered: vault.state == .recovered)
        }
    }

    /// Entries on this device whose vault came back: they open from their new grant.
    var recoveredEntries: [String] {
        guard info?.state == .approved else { return [] }
        return (info?.vaults ?? []).filter { $0.state == .recovered }.compactMap(\.entryId)
    }

    /// Makes the new key pair under `passphrase` and asks for approval.
    func request(passphrase: String) async -> RequestOutcome {
        guard !working else { return .failed }
        working = true
        error = nil
        defer { working = false }
        let account = account
        do {
            return .code(try await Task.detached { try account.requestRecovery(passphrase: passphrase) }.value)
        } catch let failure as HaloError where failure.kind == .recoveryRequestPending {
            return .pending
        } catch {
            self.error = presentableMessage(error)
            return .failed
        }
    }

    /// Reads the request again. Only the newest read is shown; every read is handed on.
    func refresh() async {
        generation += 1
        let mine = generation
        let account = account
        do {
            var answer = try await Task.detached { try account.recoveryRequestStatus() }.value
            var saved = true
            if let answer { saved = await received(answer) }
            answer?.privateKey = nil
            if !saved { keyNotSaved = true }
            guard mine == generation else { return }
            info = answer
            error = keyNotSaved ? Self.keyNotSavedMessage : nil
        } catch {
            guard mine == generation else { return }
            self.error = presentableMessage(error)
        }
        loaded = true
    }

    /// Withdraws the open request (the passphrase turned up); the old keys stay.
    func cancel() async -> Bool {
        guard !working else { return false }
        working = true
        error = nil
        let account = account
        do {
            try await Task.detached { try account.cancelRecoveryRequest() }.value
            working = false
            await refresh()
            return true
        } catch {
            working = false
            self.error = presentableMessage(error)
            return false
        }
    }
}

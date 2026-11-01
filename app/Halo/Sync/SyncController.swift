import CloudKit
import Foundation
import Observation

/// Receives Rust's sync notifications and hops. Never blocks.
final class SyncBridge: SyncListener {
    private let onOutbox: @Sendable () -> Void
    private let onStatus: @Sendable () -> Void

    init(onOutbox: @escaping @Sendable () -> Void, onStatus: @escaping @Sendable () -> Void) {
        self.onOutbox = onOutbox
        self.onStatus = onStatus
    }

    func outboxChanged() { onOutbox() }
    func statusChanged() { onStatus() }
}

/// What joining found.
enum JoinResult: Equatable {
    /// iCloud's vault arrived; the vault is now locked until its passphrase is entered.
    case joined
    case noVaultInICloud
    case failed(String)
}

/// Owns iCloud sync for the app: the driver's lifetime, the account checks,
/// and the actions the sync UI offers (spec 2026-11-01 §5–§6).
@MainActor
@Observable
final class SyncController {
    /// Nil until read, and when this build can't sync.
    private(set) var status: SyncStatus?
    private(set) var working = false
    private(set) var lastSynced: Date?
    /// The last CloudKit or account problem, shown with the status.
    private(set) var lastError: String?

    /// False when this build has no iCloud container (ad-hoc and test builds).
    let available: Bool

    @ObservationIgnored private let engine: SyncEngine
    @ObservationIgnored private let container: CKContainer?
    @ObservationIgnored private let keyStore: VaultKeyStore
    @ObservationIgnored private var driver: CloudSyncDriver?
    @ObservationIgnored private var bridge: SyncBridge?

    /// `containerID` comes from the `HaloCloudContainer` Info.plist key; empty means unavailable.
    init(core: HaloCore, containerID: String?, keyStore: VaultKeyStore) {
        engine = core.sync()
        self.keyStore = keyStore
        if let containerID, !containerID.isEmpty {
            container = CKContainer(identifier: containerID)
            available = true
        } else {
            container = nil
            available = false
        }
        let bridge = SyncBridge(
            onOutbox: { [weak self] in Task { await self?.driver?.registerPending() } },
            onStatus: { [weak self] in Task { @MainActor in self?.refresh() } }
        )
        self.bridge = bridge
        engine.setListener(listener: bridge)
        refresh()
    }

    static func containerFromBundle() -> String? {
        Bundle.main.object(forInfoDictionaryKey: "HaloCloudContainer") as? String
    }

    var isOn: Bool {
        guard let status else { return false }
        return status.phase != .off
    }

    // MARK: Lifecycle

    /// At launch: resumes sync if it was on.
    func start() async {
        refresh()
        guard available, isOn else { return }
        await startDriver()
        await checkAccount()
    }

    /// Turns sync on with the signed-in account; iCloud empty means this
    /// device's vault uploads (spec §5 "Turn on sync").
    func turnOn() async {
        await run {
            let account = try await self.currentAccount()
            try self.engine.enable(account: account)
            await self.startDriver()
            try await self.firstFetch()
        }
    }

    /// Works without a container too: a database with sync on can be opened by an ad-hoc build.
    func turnOff() async {
        working = true
        defer {
            working = false
            refresh()
        }
        await driver?.stop()
        driver = nil
        do {
            try engine.disable()
            lastError = nil
        } catch {
            lastError = presentableMessage(error)
        }
    }

    /// Joins the vault in iCloud from a device with no vault (spec §5 "Join").
    func join() async -> JoinResult {
        guard available else { return .failed("iCloud sync isn't available in this build.") }
        working = true
        defer { working = false }
        do {
            let account = try await currentAccount()
            try engine.enable(account: account)
            await startDriver()
            try await driver?.fetch()
            let done = try engine.initialFetchDone()
            refresh()
            // The fetch handler may have finished the first fetch already; sync is off then.
            if done == .noVaultInICloud || (done == .notWaiting && status?.phase == .off) {
                await driver?.stop()
                driver = nil
                refresh()
                return .noVaultInICloud
            }
            return .joined
        } catch {
            try? engine.disable()
            await driver?.stop()
            driver = nil
            refresh()
            return .failed(presentableMessage(error))
        }
    }

    /// Coming back to the foreground: fetch what other devices changed.
    /// Quiet: failures show up through the engine's events.
    func foregrounded() {
        guard isOn, let driver else { return }
        Task { try? await driver.fetch() }
    }

    func syncNow() async {
        await run {
            if self.driver == nil { await self.startDriver() }
            await self.checkAccount()
            try await self.driver?.fetch()
            _ = try self.engine.initialFetchDone()
            try await self.driver?.send()
            self.lastSynced = .now
        }
    }

    /// The user confirmed syncing with the newly signed-in account.
    func useThisAccount() async {
        await run {
            let account = try await self.currentAccount()
            await self.driver?.stop()
            self.driver = nil
            try self.engine.useAccount(account: account)
            await self.startDriver()
            try await self.firstFetch()
        }
    }

    /// After the iCloud data was deleted: upload this vault again.
    func uploadAgain() async {
        await run {
            guard try await self.accountMatchesBinding() else { throw AccountMismatch() }
            await self.driver?.stop()
            self.driver = nil
            try self.engine.uploadAgain()
            await self.startDriver()
            try await self.firstFetch()
        }
    }

    // MARK: Two vaults (spec §5)

    func keepLocalOnly() async {
        await turnOff()
    }

    /// Replaces this device's vault with iCloud's (snapshotted first). The
    /// vault locks; the old vault's key leaves the Keychain.
    func useICloudVault() async {
        await run {
            try self.engine.useRemoteVault()
            self.keyStore.delete()
        }
    }

    /// Copies this device's items into iCloud's vault. Slow (key derivation).
    func copyIntoICloudVault(secret: String, isRecoveryKey: Bool) async throws {
        working = true
        defer {
            working = false
            refresh()
        }
        guard try await accountMatchesBinding() else { throw AccountMismatch() }
        let engine = self.engine
        let handoff = try await Task.detached {
            try engine.copyIntoRemoteVault(secret: secret, isRecoveryKey: isRecoveryKey)
        }.value
        do {
            try keyStore.save(key: handoff.bytes)
        } catch {
            keyStore.delete()
            lastError = "Face ID / Touch ID unlock isn't available for this vault yet; use its passphrase."
        }
        await driver?.registerPending()
        try? await driver?.send()
    }

    // MARK: Small actions

    func retry(id: String) {
        try? engine.retryFlagged(id: id)
        refresh()
    }

    func dismissNotice() {
        try? engine.clearNotice()
        lastError = nil
        refresh()
    }

    func refresh() {
        status = try? engine.status()
    }

    // MARK: Private

    private func run(_ body: @escaping @MainActor () async throws -> Void) async {
        guard available else { return }
        working = true
        defer {
            working = false
            refresh()
        }
        do {
            try await body()
            lastError = nil
        } catch {
            lastError = presentableMessage(error)
        }
    }

    private func startDriver() async {
        guard let container, driver == nil else { return }
        let driver = CloudSyncDriver(container: container, sync: engine) { [weak self] event in
            Task { @MainActor in self?.handle(event) }
        }
        self.driver = driver
        await driver.start()
    }

    /// The first fetch after turning on, joining or a new account; then what
    /// Rust decided.
    private func firstFetch() async throws {
        try await driver?.fetch()
        if try engine.initialFetchDone() == .uploading {
            await driver?.registerPending()
            try await driver?.send()
        }
        lastSynced = .now
    }

    /// The signed-in iCloud account's record name, or an error a person can act on.
    private func currentAccount() async throws -> String {
        guard let container else { throw SyncUnavailable() }
        guard try await container.accountStatus() == .available else { throw NoICloudAccount() }
        return try await container.userRecordID().recordName
    }

    /// Whether the signed-in account is the one sync is bound to. On a mismatch
    /// Rust pauses (or keeps its safety pause).
    private func accountMatchesBinding() async throws -> Bool {
        let current = try await currentAccount()
        if current == status?.account { return true }
        _ = try? engine.accountChanged(account: current)
        return false
    }

    /// Compares the signed-in account with the one sync is bound to (Rust pauses on a change).
    /// Only a definite "no account" counts as signed out; an unknown state changes nothing.
    private func checkAccount() async {
        guard let container else { return }
        var account: String?
        switch try? await container.accountStatus() {
        case .available:
            guard let name = try? await container.userRecordID().recordName else { return }
            account = name
        case .noAccount, .restricted:
            account = nil
        default:
            return
        }
        let check = try? engine.accountChanged(account: account)
        refresh()
        if check == .same, status?.phase == .awaitingFirstFetch {
            try? await firstFetch()
            refresh()
        }
    }

    private func handle(_ event: DriverEvent) {
        switch event {
        case .accountChanged:
            Task { await checkAccount() }
        case .zoneDeleted:
            refresh()
        case .fetched:
            lastSynced = .now
            lastError = nil
            // Actions that are working own their first fetch.
            if !working, status?.phase == .awaitingFirstFetch {
                Task {
                    if (try? engine.initialFetchDone()) == .uploading {
                        await driver?.registerPending()
                        try? await driver?.send()
                    }
                    refresh()
                }
            }
            refresh()
        case .sent(let hadFailures):
            lastSynced = .now
            if !hadFailures { lastError = nil }
            refresh()
        case .failed(let message):
            lastError = message
            refresh()
        }
    }
}

struct SyncUnavailable: LocalizedError {
    var errorDescription: String? { "iCloud sync isn't available in this build." }
}

struct AccountMismatch: LocalizedError {
    var errorDescription: String? { "A different iCloud account is signed in. Confirm it first." }
}

struct NoICloudAccount: LocalizedError {
    var errorDescription: String? { "Sign in to iCloud in Settings to sync." }
}

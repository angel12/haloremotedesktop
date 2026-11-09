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
    /// The server this vault moved to (server spec §5.4): iCloud sync stopped for it here.
    private(set) var movedTo: String?
    /// Called after the driver sent changes without failures (a Move to Server waits for it).
    @ObservationIgnored var onSent: (() -> Void)?

    /// False when this build has no iCloud container (ad-hoc and test builds).
    let available: Bool

    @ObservationIgnored private let core: HaloCore
    @ObservationIgnored private let engine: SyncEngine
    @ObservationIgnored private let container: CKContainer?
    @ObservationIgnored private let key: VaultKeyItem
    @ObservationIgnored private var driver: CloudSyncDriver?
    @ObservationIgnored private var bridge: SyncBridge?
    @ObservationIgnored private var lastForegroundFetch: Date?
    @ObservationIgnored private var driverGeneration = UUID()
    @ObservationIgnored private var restoring = false

    /// `containerID` comes from the `HaloCloudContainer` Info.plist key; empty means unavailable.
    init(core: HaloCore, containerID: String?, key: VaultKeyItem) {
        self.core = core
        engine = core.sync()
        self.key = key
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

    /// At launch: resumes sync if it was on. The account is compared before
    /// the engine starts, so nothing is sent for an account that changed.
    func start() async {
        refresh()
        guard available, isOn, !restoring else { return }
        let generation = driverGeneration
        await compareAccount()
        guard generation == driverGeneration, !restoring else { return }
        await startDriver()
        guard generation == driverGeneration, !restoring else { return }
        if !working, status?.phase == .awaitingFirstFetch {
            try? await firstFetch()
            refresh()
        }
    }

    /// Stops callbacks before Rust can replace the vault. A rejected restore also
    /// resumes with a new driver, loaded from the unchanged persisted state.
    func beginRestore() async throws {
        guard !working else { throw WaitingForICloud() }
        restoring = true
        working = true
        driverGeneration = UUID()
        let old = driver
        driver = nil
        await old?.stop()
    }

    func finishRestore(resume: Bool = true) async {
        defer { working = false }
        restoring = !resume
        refresh()
        guard resume, available, isOn, await compareAccount() == .same else { return }
        await startDriver()
        if status?.phase == .awaitingFirstFetch { try? await firstFetch() }
        refresh()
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
        guard !restoring else { return }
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
        guard !restoring, available else { return .failed("iCloud sync isn't available in this build.") }
        working = true
        defer { working = false }
        do {
            let account = try await currentAccount()
            try engine.enable(account: account)
            await startDriver()
            try await driver?.fetch()
            lastSynced = .now
            lastError = nil
            let done = try engine.initialFetchDone()
            refresh()
            // The fetch handler may have finished the first fetch already; sync is off then.
            if done == .noVaultInICloud || (done == .notWaiting && status?.phase == .off) {
                await driver?.stop()
                driver = nil
                refresh()
                return .noVaultInICloud
            }
            if hasVault { return .joined }
            // No header yet: say why rather than spin (sync stays on and keeps fetching).
            return .failed(SyncSummary(status: status, available: true, working: false, lastError: lastError).title)
        } catch {
            // The header already arrived: the vault is here and the engine keeps fetching on its own.
            if hasVault {
                refresh()
                return .joined
            }
            try? engine.disable()
            await driver?.stop()
            driver = nil
            refresh()
            return .failed(presentableMessage(error))
        }
    }

    /// Leaving the Join screen: turns sync off again, unless a vault arrived meanwhile.
    /// Rust is disabled before the driver stops, so a header arriving while it
    /// stops is ignored (Rust drops server input while Off) instead of landing
    /// on a device whose sync is then off.
    func abandonJoin() async {
        guard !restoring else { return }
        guard !hasVault else { return }
        try? engine.disable()
        await driver?.stop()
        driver = nil
        refresh()
    }

    /// The vault is leaving this device: the driver stops and nothing more is fetched or
    /// sent. Nothing in iCloud changes.
    func shutDown() async {
        restoring = true
        driverGeneration = UUID()
        let old = driver
        driver = nil
        await old?.stop()
        refresh()
    }

    /// Whether this device has a vault (locked or not).
    var hasVault: Bool { core.state() != .noVault }

    /// Coming back to the foreground: fetch what other devices changed, at
    /// most every 30 seconds. Quiet: failures show up through the engine's events.
    func foregrounded() {
        guard isOn, let driver else { return }
        if let last = lastForegroundFetch, Date.now.timeIntervalSince(last) < 30 { return }
        lastForegroundFetch = .now
        Task {
            if (try? await driver.fetch()) != nil {
                lastSynced = .now
                lastError = nil
            }
        }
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
            self.key.delete()
        }
    }

    /// Copies this device's items into iCloud's vault. Slow (key derivation).
    func copyIntoICloudVault(secret: String, isRecoveryKey: Bool) async throws {
        guard !working, !restoring else { throw WaitingForICloud() }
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
            try key.save(key: handoff.bytes)
        } catch {
            key.delete()
            lastError = "Face ID / Touch ID unlock isn't available for this vault yet; use its passphrase."
        }
        await driver?.registerPending()
        try? await driver?.send()
    }

    // MARK: Small actions

    func retry(id: String) {
        guard !restoring else { return }
        try? engine.retryFlagged(id: id)
        refresh()
    }

    func dismissNotice() {
        guard !restoring else { return }
        try? engine.clearNotice()
        lastError = nil
        refresh()
    }

    func refresh() {
        status = try? engine.status()
        movedTo = (try? engine.movedTo()) ?? nil
    }

    /// Whether every change made here has reached iCloud (the move's settings change too).
    var allSent: Bool { status?.pending == 0 }

    /// A Move to Server: sends what's queued now (the settings change carrying the move).
    func sendForMove() async {
        guard available, !restoring, let driver else { return }
        await driver.registerPending()
        try? await driver.send()
        refresh()
    }

    // MARK: Private

    private func run(_ body: @escaping @MainActor () async throws -> Void) async {
        guard available, !working, !restoring else { return }
        working = true
        defer {
            working = false
            refresh()
        }
        do {
            try await body()
            lastError = nil
        } catch where Self.handledByEngine(error) {
            // The engine's events already handled it (conflicts, cancellation).
        } catch {
            lastError = presentableMessage(error)
        }
    }

    /// Errors from a manual fetch or send that aren't the person's problem:
    /// per-record failures the engine's events handle, and cancelled operations.
    nonisolated static func handledByEngine(_ error: Error) -> Bool {
        switch (error as? CKError)?.code {
        case .partialFailure, .operationCancelled: true
        default: false
        }
    }

    private func startDriver() async {
        guard !restoring, let container, driver == nil else { return }
        let generation = driverGeneration
        let driver = CloudSyncDriver(container: container, sync: engine) { [weak self] event in
            Task { @MainActor in
                guard let self, self.driverGeneration == generation, !self.restoring else { return }
                self.handle(event)
            }
        }
        self.driver = driver
        await driver.start()
    }

    /// The first fetch after turning on, joining or a new account; then what
    /// Rust decided.
    private func firstFetch() async throws {
        let generation = driverGeneration
        guard let activeDriver = driver, !restoring else { throw CancellationError() }
        try await activeDriver.fetch()
        guard generation == driverGeneration, !restoring else { throw CancellationError() }
        if try engine.initialFetchDone() == .uploading {
            await activeDriver.registerPending()
            guard generation == driverGeneration, !restoring else { throw CancellationError() }
            try await activeDriver.send()
        }
        lastSynced = .now
    }

    /// The signed-in iCloud account's record name, or an error a person can act on.
    private func currentAccount() async throws -> String {
        guard let container else { throw SyncUnavailable() }
        switch try await container.accountStatus() {
        case .available: break
        case .couldNotDetermine, .temporarilyUnavailable: throw WaitingForICloud()
        default: throw NoICloudAccount()
        }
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
    @discardableResult
    private func compareAccount() async -> AccountCheck? {
        guard let container else { return nil }
        let generation = driverGeneration
        var account: String?
        switch try? await container.accountStatus() {
        case .available:
            guard let name = try? await container.userRecordID().recordName else { return nil }
            account = name
        case .noAccount, .restricted:
            account = nil
        default:
            return nil
        }
        guard generation == driverGeneration else { return nil }
        let check = try? engine.accountChanged(account: account)
        refresh()
        return check
    }

    /// `compareAccount`, then the first fetch if one is due. An action that is
    /// working owns its own first fetch.
    private func checkAccount() async {
        let check = await compareAccount()
        if check == .same, !working, status?.phase == .awaitingFirstFetch {
            try? await firstFetch()
            refresh()
        }
    }

    private func handle(_ event: DriverEvent) {
        switch event {
        case .accountChanged:
            let generation = driverGeneration
            Task {
                guard generation == driverGeneration, !restoring else { return }
                await checkAccount()
            }
        case .zoneDeleted:
            refresh()
        case .fetched:
            // Not a sync by itself: a fetch counts once `fetch()` returns without throwing.
            // Actions that are working own their first fetch.
            if !working, status?.phase == .awaitingFirstFetch {
                let generation = driverGeneration
                Task {
                    guard generation == driverGeneration, !restoring else { return }
                    if (try? engine.initialFetchDone()) == .uploading {
                        await driver?.registerPending()
                        guard generation == driverGeneration, !restoring else { return }
                        try? await driver?.send()
                    }
                    refresh()
                }
            }
            refresh()
        case .sent(let hadFailures):
            if !hadFailures {
                lastSynced = .now
                lastError = nil
            }
            refresh()
            if !hadFailures { onSent?() }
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

struct WaitingForICloud: LocalizedError {
    var errorDescription: String? { "iCloud isn't reachable right now. Try again in a moment." }
}

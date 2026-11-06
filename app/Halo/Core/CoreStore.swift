import Foundation
import Observation
import SwiftUI

enum AppPhase: Equatable {
    case loading
    case welcome
    case recoveryKey(code: String)
    case locked
    case unlocked
    case failed(String)
}

/// The app's single source of truth for vault state. All Rust calls that may be
/// slow run in detached tasks; results are applied on the main actor.
@MainActor
@Observable
final class CoreStore {
    /// Changing phase clears `message`: a notice belongs to the screen that showed it.
    /// Set a notice for the new screen after assigning the phase.
    private(set) var phase: AppPhase = .loading {
        didSet {
            if phase != oldValue { message = nil }
            syncLibrary()
        }
    }
    /// Non-nil exactly while unlocked.
    private(set) var library: LibraryStore?
    /// The open session tabs; they keep running while the vault is locked.
    private(set) var sessions: SessionStore?
    /// iCloud sync; nil only when Halo couldn't open its data.
    private(set) var sync: SyncController?
    private(set) var status = CoreStatus(quarantined: 0, unreadable: 0, newerSchema: 0)
    private(set) var busy = false
    /// True while a Face ID / Touch ID prompt may be on screen; its sheet makes the
    /// scene inactive, which must not count as leaving on macOS.
    private(set) var authenticating = false
    /// The last user-facing error or notice; views show it and may clear it.
    var message: String?
    /// True while Settings shows a newly generated Recovery Key for confirmation; like the
    /// setup screen, it suppresses auto-lock. Cleared whenever the vault leaves `.unlocked`.
    var recoveryKeyGateShown = false

    @ObservationIgnored private var recoveryConfig: LaunchConfig?
    @ObservationIgnored private var core: HaloCore?
    @ObservationIgnored private var keyStore: VaultKeyStore
    @ObservationIgnored let autoLock: AutoLock
    @ObservationIgnored private var bridge: CoreBridge?
    /// True while `createVault` runs, so a listener-driven `.unlocked` can't flash
    /// before the Recovery Key screen.
    @ObservationIgnored private var creating = false
    @ObservationIgnored private var wasInBackground = false

    /// `dataDir` is where open tabs are remembered; nil keeps them in memory (tests).
    /// `cloudContainer` nil or empty leaves iCloud sync unavailable (tests, ad-hoc builds).
    init(
        core: HaloCore, keyStore: VaultKeyStore, autoLock: AutoLock = AutoLock(), dataDir: URL? = nil,
        cloudContainer: String? = nil
    ) {
        self.core = core
        self.keyStore = keyStore
        self.autoLock = autoLock
        sessions = SessionStore(core: core, dataDir: dataDir)
        sync = SyncController(core: core, containerID: cloudContainer, keyStore: keyStore)
        let bridge = CoreBridge { [weak self] change in
            Task { @MainActor in self?.apply(change) }
        }
        self.bridge = bridge
        core.setListener(listener: bridge)
    }

    /// A store that could not open its data folder.
    init(failure: String, recoveryConfig: LaunchConfig? = nil) {
        self.recoveryConfig = recoveryConfig
        core = nil
        keyStore = NullKeyStore()
        autoLock = AutoLock()
        phase = .failed(failure)
    }

    var canRecoverFromBackup: Bool { recoveryConfig != nil }

    static func recoveryIsAvailable(for error: Error) -> Bool {
        (error as? HaloError)?.kind == .corruptHeader
    }

    static func makeDefault() -> CoreStore {
        let config = LaunchConfig.current()
        do {
            let core = try HaloCore.open(dataDir: config.dataDir.path(percentEncoded: false))
            let store = CoreStore(
                core: core, keyStore: config.keyStore, dataDir: config.dataDir,
                cloudContainer: SyncController.containerFromBundle())
            store.sessions?.startNetworkMonitor()
            store.sessions?.startMemoryWarnings()
            return store
        } catch {
            return CoreStore(failure: presentableMessage(error), recoveryConfig: recoveryIsAvailable(for: error) ? config : nil)
        }
    }

    // MARK: Lifecycle

    func start() async {
        guard let core, phase == .loading else { return }
        Task { await sync?.start() }
        switch core.state() {
        case .failed: phase = .failed("Halo core failed. Restart Halo to reopen the vault.")
        case .noVault: phase = .welcome
        case .unlocked: phase = .unlocked
        case .locked:
            phase = .locked
            await unlockWithBiometrics()
        }
    }

    func createVault(passphrase: String) async {
        guard let core else { return }
        busy = true
        creating = true
        defer {
            busy = false
            creating = false
        }
        do {
            let info = try await Task.detached { try core.createVault(passphrase: passphrase) }.value
            var saved = true
            do {
                try keyStore.save(key: info.key.bytes)
            } catch {
                saved = false
            }
            phase = .recoveryKey(code: info.recoveryCode)
            if !saved { message = Self.biometricsUnavailable }
        } catch {
            message = presentableMessage(error)
        }
    }

    func confirmRecoveryKeySaved() {
        guard case .recoveryKey = phase, let core else { return }
        switch core.state() {
        case .failed: phase = .failed("Halo core failed. Restart Halo to reopen the vault.")
        case .unlocked:
            phase = .unlocked
            refreshStatus()
        case .locked: phase = .locked
        case .noVault: phase = .welcome
        }
    }

    func unlockWithBiometrics() async {
        guard let core, phase == .locked else { return }
        busy = true
        authenticating = true
        defer {
            busy = false
            authenticating = false
        }
        do {
            guard let key = try await keyStore.load(reason: "Unlock your Halo vault") else { return }
            try await Task.detached { try core.unlockWithKey(key: key) }.value
            phase = .unlocked
            refreshStatus()
            snapshotIfDue()
        } catch let error as HaloError where error.kind == .wrongVaultKey {
            keyStore.delete()
            message = "Use your passphrase to unlock this vault."
        } catch {
            message = presentableMessage(error)
        }
    }

    func unlockWithPassphrase(_ passphrase: String) async -> Bool {
        await unlock { core in try core.unlockWithPassphrase(passphrase: passphrase) }
    }

    func unlockWithRecovery(_ code: String) async -> Bool {
        await unlock { core in try core.unlockWithRecovery(code: code) }
    }

    func lock() {
        core?.lock()
        if core?.state() == .failed {
            phase = .failed("Halo core failed. Restart Halo to reopen the vault.")
        } else if phase == .unlocked { phase = .locked }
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

    // MARK: Settings

    private var unlockedCore: HaloCore {
        get throws {
            guard let core, phase == .unlocked else {
                throw HaloError.Failed(kind: .locked, message: "The vault is locked.", retryable: false)
            }
            return core
        }
    }

    func changePassphrase(old: String, new: String) async throws {
        let core = try unlockedCore
        try await Task.detached { try core.changePassphrase(old: old, new: new) }.value
    }

    /// For a forgotten passphrase: the Recovery Key stands in for the old one.
    func resetPassphrase(recoveryCode: String, new: String) async throws {
        let core = try unlockedCore
        try await Task.detached { try core.resetPassphraseWithRecovery(code: recoveryCode, new: new) }.value
    }

    /// Regenerates the Recovery Key with the gate up for the whole call, so auto-lock
    /// cannot fire in the window where the old key is dead and the new one isn't shown.
    /// Throws `.locked` when not unlocked. A failure lowers the gate. On success the gate
    /// stays up and the code is returned, unless the gate was dropped meanwhile (a lock,
    /// even one followed by a fast unlock): then nil, flag down.
    func regenerateRecoveryKeyBehindGate(passphrase: String) async throws -> String? {
        let core = try unlockedCore
        raiseRecoveryKeyGate()
        let code: String
        do {
            code = try await Task.detached { try core.regenerateRecoveryKey(passphrase: passphrase) }.value
        } catch {
            recoveryKeyGateShown = false
            throw error
        }
        guard phase == .unlocked, recoveryKeyGateShown else {
            recoveryKeyGateShown = false
            return nil
        }
        return code
    }

    /// Writes unreadable records (still encrypted) to a temporary file for sharing.
    func exportQuarantine() throws -> URL {
        let core = try unlockedCore
        let url = FileManager.default.temporaryDirectory.appending(path: "halo-unreadable-items.jsonl")
        _ = try core.exportQuarantine(path: url.path(percentEncoded: false))
        return url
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
        Unreadable items: \(status.quarantined)
        Items needing a newer version: \(status.unreadable + status.newerSchema)
        """
        let url = FileManager.default.temporaryDirectory.appending(path: "halo-diagnostics.txt")
        try report.write(to: url, atomically: true, encoding: .utf8)
        return url
    }

    // MARK: Backups

    /// Writes a copy of the whole vault (still encrypted) to a temporary file for saving.
    func exportBackup() async throws -> URL {
        guard let core else { throw Self.noCore }
        let day = Date.now.formatted(.iso8601.year().month().day())
        let url = FileManager.default.temporaryDirectory.appending(path: "Halo Backup \(day).halobackup")
        try await Task.detached { try core.exportBackup(path: url.path(percentEncoded: false)) }.value
        return url
    }

    /// Replaces the vault with a backup or snapshot. The current vault is kept as a
    /// snapshot first, and the vault is locked afterwards: it opens with the backup's
    /// passphrase or Recovery Key.
    func restoreBackup(from url: URL) async throws {
        guard !busy else { throw Self.noCore }
        busy = true
        defer { busy = false }
        // A file from the open panel is readable only inside this scope; Rust reads a copy.
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        let copy = FileManager.default.temporaryDirectory.appending(path: "halo-restore-\(UUID().uuidString).sqlite")
        try FileManager.default.copyItem(at: url, to: copy)
        defer { try? FileManager.default.removeItem(at: copy) }
        if let core {
            try await sync?.beginRestore()
            do {
                try await Task.detached { try core.restoreBackup(path: copy.path(percentEncoded: false)) }.value
            } catch {
                syncPhaseWithCore()
                let incomplete = (error as? HaloError)?.kind == .restoreIncomplete
                if incomplete { keyStore.delete() }
                await sync?.finishRestore(resume: !incomplete)
                throw error
            }
            keyStore.delete()
            syncPhaseWithCore()
            await sync?.finishRestore()
        } else {
            guard let config = recoveryConfig else { throw Self.noCore }
            let dataPath = config.dataDir.path(percentEncoded: false)
            try await Task.detached {
                try recoverBackup(dataDir: dataPath, path: copy.path(percentEncoded: false))
            }.value
            let recovered = try HaloCore.open(dataDir: config.dataDir.path(percentEncoded: false))
            core = recovered
            keyStore = config.keyStore
            keyStore.delete()
            sessions = SessionStore(core: recovered, dataDir: config.dataDir)
            sync = SyncController(core: recovered, containerID: SyncController.containerFromBundle(), keyStore: keyStore)
            let bridge = CoreBridge { [weak self] change in
                Task { @MainActor in self?.apply(change) }
            }
            self.bridge = bridge
            recovered.setListener(listener: bridge)
            sessions?.startNetworkMonitor()
            sessions?.startMemoryWarnings()
            await sync?.finishRestore()
        }
        syncPhaseWithCore()
        if phase == .locked {
            message = "Backup restored. Unlock it with the passphrase it was made with."
        }
    }

    /// Daily snapshots, newest first; empty when there are none or they can't be read.
    func snapshots() -> [SnapshotInfo] {
        (try? core?.listSnapshots()) ?? []
    }

    /// Takes today's snapshot if it hasn't been taken yet. Failures are not shown: the
    /// next unlock tries again.
    private func snapshotIfDue() {
        guard let core else { return }
        Task.detached(priority: .utility) { _ = try? core.snapshotIfDue() }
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
        guard let library else { return false }
        return library.sheet == nil && !recoveryKeyGateShown
    }

    // MARK: Private

    private static let biometricsUnavailable =
        "Face ID / Touch ID unlock isn't available on this device; use your passphrase."

    private var isShowingRecoveryKey: Bool {
        if case .recoveryKey = phase { return true }
        return recoveryKeyGateShown && phase == .unlocked
    }

    private func unlock(_ call: @escaping @Sendable (HaloCore) throws -> KeyHandoff) async -> Bool {
        guard let core, phase == .locked else { return false }
        busy = true
        defer { busy = false }
        do {
            let handoff = try await Task.detached { try call(core) }.value
            var saved = true
            do {
                try keyStore.save(key: handoff.bytes)
            } catch {
                saved = false
            }
            phase = .unlocked
            if !saved { message = Self.biometricsUnavailable }
            refreshStatus()
            snapshotIfDue()
            return true
        } catch {
            message = presentableMessage(error)
            return false
        }
    }

    private func apply(_ change: ChangeSet) {
        library?.apply(change)
        // Unlocking, locking and vault changes can change sync's phase.
        if change.vault { sync?.refresh() }
        guard change.vault, !creating else { return }
        if case .recoveryKey = phase { return }
        syncPhaseWithCore()
    }

    private func syncPhaseWithCore() {
        guard let core else { return }
        let joined = phase == .welcome
        switch core.state() {
        case .failed: phase = .failed("Halo core failed. Restart Halo to reopen the vault.")
        case .noVault: phase = .welcome
        case .locked:
            phase = .locked
            // Joining from iCloud: the vault arrived and needs its passphrase.
            if joined { message = "Enter your vault's passphrase or Recovery Key to finish joining." }
        case .unlocked: phase = .unlocked
        }
        refreshStatus()
    }

    private static let noCore = HaloError.Failed(kind: .unexpected, message: "Halo couldn't open its data folder.", retryable: false)

    /// A library exists exactly while unlocked; locking drops every cached name.
    private func syncLibrary() {
        if phase == .unlocked {
            if library == nil, let core {
                let library = LibraryStore(core: core)
                self.library = library
                sessions?.restoreIfNeeded(library: library)
            }
        } else {
            library?.invalidatePublicKeyLoads()
            library = nil
            recoveryKeyGateShown = false
        }
    }

    private func refreshStatus() {
        if let core {
            do { status = try core.status() }
            catch { phase = .failed(presentableMessage(error)) }
        }
    }
}

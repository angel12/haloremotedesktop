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
    private(set) var phase: AppPhase = .loading
    private(set) var status = CoreStatus(quarantined: 0, unreadable: 0, newerSchema: 0)
    private(set) var busy = false
    /// The last user-facing error or notice; views show it and may clear it.
    var message: String?

    @ObservationIgnored private let core: HaloCore?
    @ObservationIgnored private let keyStore: VaultKeyStore
    @ObservationIgnored let autoLock: AutoLock
    @ObservationIgnored private var bridge: CoreBridge?

    init(core: HaloCore, keyStore: VaultKeyStore, autoLock: AutoLock = AutoLock()) {
        self.core = core
        self.keyStore = keyStore
        self.autoLock = autoLock
        let bridge = CoreBridge { [weak self] change in
            Task { @MainActor in self?.apply(change) }
        }
        self.bridge = bridge
        core.setListener(listener: bridge)
    }

    /// A store that could not open its data folder.
    init(failure: String) {
        core = nil
        keyStore = NullKeyStore()
        autoLock = AutoLock()
        phase = .failed(failure)
    }

    static func makeDefault() -> CoreStore {
        let config = LaunchConfig.current()
        do {
            let core = try HaloCore.open(dataDir: config.dataDir.path(percentEncoded: false))
            return CoreStore(core: core, keyStore: config.keyStore)
        } catch {
            return CoreStore(failure: presentableMessage(error))
        }
    }

    // MARK: Lifecycle

    func start() async {
        guard let core, phase == .loading else { return }
        switch core.state() {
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
        defer { busy = false }
        do {
            let info = try await Task.detached { try core.createVault(passphrase: passphrase) }.value
            do {
                try keyStore.save(key: info.key.bytes)
            } catch {
                message = "Face ID / Touch ID unlock isn't available on this device; use your passphrase."
            }
            phase = .recoveryKey(code: info.recoveryCode)
        } catch {
            message = presentableMessage(error)
        }
    }

    func confirmRecoveryKeySaved() {
        guard case .recoveryKey = phase, let core else { return }
        switch core.state() {
        case .unlocked:
            phase = .unlocked
            refreshStatus()
        case .locked: phase = .locked
        case .noVault: phase = .welcome
        }
    }

    func unlockWithBiometrics() async {
        guard let core, phase == .locked else { return }
        do {
            guard let key = try await keyStore.load(reason: "Unlock your Halo vault") else { return }
            try await Task.detached { try core.unlockWithKey(key: key) }.value
            phase = .unlocked
            refreshStatus()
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
        if phase == .unlocked { phase = .locked }
    }

    func scenePhaseChanged(_ scenePhase: ScenePhase) {
        switch scenePhase {
        case .active:
            // Prompt only right after an auto-lock: the Face ID sheet itself makes the
            // scene inactive, so prompting on every return would loop after a cancel.
            // Always consume the pending leave, but never auto-lock on the Recovery Key screen.
            let shouldLock = autoLock.shouldLockOnReturn()
            if shouldLock, !isShowingRecoveryKey {
                lock()
                Task { await unlockWithBiometrics() }
            }
        case .background:
            // Only a real backgrounding counts as leaving: the Face ID sheet makes the
            // scene `.inactive`, which would otherwise loop with a 0-second timeout.
            autoLock.didLeave()
        case .inactive:
            break
        @unknown default:
            break
        }
    }

    // MARK: Private

    private var isShowingRecoveryKey: Bool {
        if case .recoveryKey = phase { return true }
        return false
    }

    private func unlock(_ call: @escaping @Sendable (HaloCore) throws -> KeyHandoff) async -> Bool {
        guard let core, phase == .locked else { return false }
        busy = true
        defer { busy = false }
        do {
            let handoff = try await Task.detached { try call(core) }.value
            message = nil
            do {
                try keyStore.save(key: handoff.bytes)
            } catch {
                message = "Face ID / Touch ID unlock isn't available on this device; use your passphrase."
            }
            phase = .unlocked
            refreshStatus()
            return true
        } catch {
            message = presentableMessage(error)
            return false
        }
    }

    private func apply(_ change: ChangeSet) {
        guard change.vault, let core else { return }
        if case .recoveryKey = phase { return }
        switch core.state() {
        case .noVault: phase = .welcome
        case .locked: phase = .locked
        case .unlocked: phase = .unlocked
        }
        refreshStatus()
    }

    private func refreshStatus() {
        if let core { status = core.status() }
    }
}

import Foundation
import Observation

/// The Members sheet's Recovery and "Waiting for you" sections (server recovery spec, slice 5):
/// whether admins can recover the vault, the Managers' switch, the server's changed recovery
/// key, and members an admin's approval reset who wait for a Manager's re-add.
///
/// Every `VaultMembers` call verifies the member log (most also talk to the server), so each
/// runs detached. It shares the sheet's `VaultMembers`: `readd(userId:)` acts on the keys the
/// last `pendingRecovers()` of that same object showed, which is the list on screen.
@MainActor
@Observable
final class VaultRecoveryModel {
    private(set) var recovery: VaultRecovery?
    /// Members waiting for a re-add, as the last `pendingRecovers()` gave them.
    private(set) var pending: [PendingRecoverInfo] = []
    private(set) var loaded = false
    /// A change is in flight.
    private(set) var working = false
    /// The Manager switched recovery off: the confirmation is showing.
    var confirmingTurnOff = false
    var error: String?
    /// Members put off with Not now (until the sheet closes; nothing is signed).
    private(set) var postponed: Set<String> = []

    /// Recovery was turned on (true) or off (false) here.
    @ObservationIgnored var onRecoveryChanged: (@MainActor (Bool) -> Void)?
    /// The new recovery key was trusted.
    @ObservationIgnored var onKeyTrusted: (@MainActor () -> Void)?
    /// How many members wait for a re-add, after each read (for the vault's banner).
    @ObservationIgnored var onPendingCount: (@MainActor (Int) -> Void)?
    /// A re-add or removal changed the member list.
    @ObservationIgnored var onMembersChanged: (@MainActor () async -> Void)?
    /// A failed call, so a trust problem reaches the vault's banner.
    @ObservationIgnored var onError: (@MainActor (Error) -> Void)?
    @ObservationIgnored let members: any VaultMembersProtocol
    @ObservationIgnored private let managerProvider: @MainActor () -> Bool
    @ObservationIgnored private let changedKeyProvider: @MainActor () -> String?
    @ObservationIgnored private var generation = 0

    /// `isManager` is asked each time (the member list may arrive later); `changedKey` is the
    /// fingerprint of the `recoveryKeyChanged` notice, nil when there is none.
    init(members: any VaultMembersProtocol, isManager: @escaping @MainActor () -> Bool,
         changedKey: @escaping @MainActor () -> String? = { nil }) {
        self.members = members
        managerProvider = isManager
        changedKeyProvider = changedKey
    }

    static let turnOffMessage = "Admins won't be able to recover this vault. Keys will rotate."
    static let neverOnMessage = "Recovery was never turned on for this vault."

    var isManager: Bool { managerProvider() }
    var isOn: Bool { recovery?.state == .on }
    var statusText: String { isOn ? "Recoverable by admins" : "Not recoverable" }
    /// The recovery key's fingerprint while recovery is on.
    var fingerprint: String? { isOn ? recovery?.fingerprint : nil }
    var showsToggle: Bool { isManager }
    /// The fingerprint to compare and trust (Managers only); exactly the one the notice gave.
    var changedKey: String? { isManager ? changedKeyProvider() : nil }
    /// The rows of "Waiting for you".
    var waiting: [PendingRecoverInfo] { pending.filter { !postponed.contains($0.userId) } }
    var showsWaiting: Bool { isManager && !waiting.isEmpty }

    /// "bob (keys reset)".
    static func rowTitle(_ info: PendingRecoverInfo) -> String { "\(info.username) (keys reset)" }

    /// "Approved <date> by carol".
    static func approvedLine(_ info: PendingRecoverInfo) -> String {
        let date = Date(timeIntervalSince1970: TimeInterval(info.approvedAt))
            .formatted(date: .abbreviated, time: .shortened)
        if let by = info.approvedBy, !by.isEmpty { return "Approved \(date) by \(by)" }
        return "Approved \(date)"
    }

    /// A rotation (or a removal's) refused because a member waits for a re-add: Rust's
    /// `Invalid` "<name>'s keys were reset. Re-add or remove <name> first."
    static func isWaitingForReadd(_ error: Error) -> Bool {
        guard let halo = error as? HaloError, halo.kind == .invalid else { return false }
        return halo.userMessage.contains("Re-add or remove ")
    }

    /// The state for everyone, then (Managers) who waits for a re-add.
    func reload() async {
        let members = members
        do {
            recovery = try await Task.detached { try members.recovery() }.value
        } catch {
            fail(error)
        }
        await reloadPending()
        loaded = true
    }

    /// `pendingRecoversChanged` fired for this vault: read the list again.
    func pendingRecoversChanged() async { await reloadPending() }

    /// Managers only (anyone else is refused with notAllowed). Of overlapping reads only the
    /// newest answer is kept.
    func reloadPending() async {
        guard isManager else {
            pending = []
            return
        }
        generation += 1
        let mine = generation
        let members = members
        do {
            let fresh = try await Task.detached { try members.pendingRecovers() }.value
            guard mine == generation else { return }
            pending = fresh
            onPendingCount?(fresh.count)
        } catch {
            guard mine == generation else { return }
            fail(error)
        }
    }

    /// The switch moved. On takes effect at once; Off asks first (`confirmTurnOff`).
    func toggle(to on: Bool) async {
        guard isManager, !working else { return }
        if on {
            guard !isOn else { return }
            if await change({ try $0.setRecovery(on: true) }) { onRecoveryChanged?(true) }
        } else if isOn {
            confirmingTurnOff = true
        }
    }

    /// The confirmation said Turn Off: signs recovery_off; a rotation follows.
    @discardableResult
    func confirmTurnOff() async -> Bool {
        confirmingTurnOff = false
        guard isManager, !working else { return false }
        var blockedByReadd = false
        let done = await change({ try $0.setRecovery(on: false) }) { error in
            // Off's rotation is refused while a member waits for a re-add: say who, in Rust's words.
            if Self.isWaitingForReadd(error) {
                blockedByReadd = true
                return nil
            }
            // Any other Invalid: a vault never turned on has nothing to turn off.
            return (error as? HaloError)?.kind == .invalid ? Self.neverOnMessage : nil
        }
        if done { onRecoveryChanged?(false) }
        // Bring the Waiting for you prompt up to date: it is how the refusal is resolved.
        if blockedByReadd { await reloadPending() }
        return done
    }

    /// Trusts the server's new recovery key: `fingerprint` must be the one shown.
    @discardableResult
    func trustNewKey(fingerprint: String) async -> Bool {
        guard isManager, !working else { return false }
        let done = await change({ try $0.trustNewRecoveryKey(fingerprint: fingerprint) })
        if done { onKeyTrusted?() }
        return done
    }

    /// Re-add: the member gets the vault's keys again, sealed to the new keys shown.
    @discardableResult
    func readd(_ info: PendingRecoverInfo) async -> Bool {
        guard isManager, !working else { return false }
        let id = info.userId
        guard await change({ try $0.readd(userId: id) }) else { return false }
        pending.removeAll { $0.userId == id }
        await onMembersChanged?()
        return true
    }

    /// Remove Instead: as Remove (a rotation follows).
    @discardableResult
    func removeInstead(_ info: PendingRecoverInfo) async -> Bool {
        guard isManager, !working else { return false }
        let id = info.userId
        guard await change({ try $0.removeInstead(userId: id) }) else { return false }
        pending.removeAll { $0.userId == id }
        await onMembersChanged?()
        return true
    }

    /// Not now: hides the row here; nothing is signed and the vault's banner stays.
    func notNow(_ info: PendingRecoverInfo) { postponed.insert(info.userId) }

    /// Runs a change, then reads the state again; false (with `error` set) when it failed.
    private func change(_ body: @escaping @Sendable (any VaultMembersProtocol) throws -> Void,
                        wording: (Error) -> String? = { _ in nil }) async -> Bool {
        let members = members
        working = true
        do {
            try await Task.detached { try body(members) }.value
        } catch {
            working = false
            fail(error, wording: wording(error))
            return false
        }
        working = false
        error = nil
        await reload()
        return true
    }

    private func fail(_ error: Error, wording: String? = nil) {
        self.error = wording ?? presentableMessage(error)
        onError?(error)
    }
}

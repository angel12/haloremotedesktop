import Foundation
import Observation

/// The `ServerAccount` calls of the Recovery screen. Each blocks on the network, so the model
/// runs them in detached tasks. A protocol so tests can fake it.
protocol RecoveryAccount: AnyObject, Sendable {
    func recoveryStatus() throws -> RecoveryStatus
    func recoveryRequests() throws -> [RecoveryRequestView]
    func waitingHolders() throws -> [HolderInfo]
    func setUpRecovery() throws -> String
    func replaceRecoveryKey() throws -> String
    func confirmBreakGlassCode(typed: String) throws
    func useBreakGlassCode(code: String) throws
    func makeMeAHolder() throws
    func shareRecoveryKey(userId: String) throws
    func approveRecoveryRequest(id: String) throws
    func denyRecoveryRequest(id: String) throws
}

extension ServerAccount: RecoveryAccount {}

extension RecoveryRequestView: Identifiable {}

/// The Recovery screen's wording (server recovery spec §3, §5.3, §8.2).
enum RecoveryPresentation {
    /// The role line under the fingerprint; nil for someone with no part in recovery.
    static func roleTitle(_ role: RecoveryRole) -> String? {
        switch role {
        case .none: nil
        case .waiting: "Waiting for a holder"
        case .holder: "Holder"
        case .breakGlass: "Break-glass session"
        }
    }

    /// "2 recoverable, 1 needs a Manager".
    static func vaultCounts(recoverable: UInt32, manager: UInt32) -> String {
        "\(recoverable) recoverable, \(manager) \(manager == 1 ? "needs" : "need") a Manager"
    }

    static func checkLine(username: String) -> String {
        "Check with \(username) in person or by phone and compare this fingerprint with the one on their screen."
    }

    static let codeIntro = "Print it or write it down. It's the only copy outside Halo."
}

/// The Recovery screen's state: the server's recovery key and this account's part in it, the
/// open requests and the Recovery admins waiting for the key (holders and break-glass
/// sessions), and the set-up / replace / break-glass flows.
///
/// Approvals act only on requests of the latest `recoveryRequests()` answer (the FFI binds an
/// approval to the keys it listed), so the list is not re-read while a request is open in the
/// approval sheet or an approval runs; such a reload waits until it closes.
@MainActor
@Observable
final class RecoveryModel {
    /// What the screen offers, in order.
    enum Section: Hashable {
        case setUp, holders, requests, replace, useBreakGlass, makeMeAHolder
    }

    /// A break-glass code shown once, waiting to be typed back.
    struct PendingCode: Equatable {
        var code: String
        /// Replacing the key (else setting it up).
        var replacing: Bool
    }

    private(set) var status: RecoveryStatus?
    private(set) var requests: [RecoveryRequestView] = []
    private(set) var holders: [HolderInfo] = []
    private(set) var loaded = false
    private(set) var loading = false
    /// A call other than a reload is in flight.
    private(set) var working = false
    /// The request being approved.
    private(set) var approvingId: String?
    private(set) var pendingCode: PendingCode?
    /// The account is flagged as a Recovery admin (`ServerAccountInfo.recoveryAdmin`).
    var isRecoveryAdmin = false
    /// The request open in the approval sheet.
    var selectedId: String?
    var error: String?
    /// Something to look at that isn't a failure (an approval that stood but left a vault).
    var warning: String?
    var notice: String?
    /// A refused typed-back code, shown with the code.
    var codeError: String?
    /// A refused break-glass code, shown with its field.
    var breakGlassError: String?
    /// Called after the lists were read or changed: open requests, waiting holders (the badge).
    @ObservationIgnored var onCounts: (@MainActor (UInt32, UInt32) -> Void)?

    @ObservationIgnored private let account: any RecoveryAccount
    @ObservationIgnored private let progressSource: @MainActor () -> VaultStore.RotationProgress?
    @ObservationIgnored private var reloadAgain = false

    /// `progress` reads the account's `recoveryProgress` (from the listener).
    init(account: any RecoveryAccount,
         progress: @escaping @MainActor () -> VaultStore.RotationProgress? = { nil }) {
        self.account = account
        self.progressSource = progress
    }

    var role: RecoveryRole { status?.role ?? RecoveryRole.none }
    /// A holder or a break-glass session: may approve, share and replace.
    var holdsKey: Bool { role == .holder || role == .breakGlass }

    var sections: [Section] {
        guard let status else { return [] }
        guard status.setUp else { return isRecoveryAdmin ? [.setUp] : [] }
        guard holdsKey else { return [.useBreakGlass] }
        var shown: [Section] = holders.isEmpty ? [] : [.holders]
        shown += [.requests, .replace]
        if role == .breakGlass, isRecoveryAdmin { shown.append(.makeMeAHolder) }
        return shown
    }

    /// Open requests plus Recovery admins waiting for the key.
    var badgeCount: UInt32 { UInt32(requests.count + holders.count) }

    /// The vaults of the approval running now, done of total.
    var progress: VaultStore.RotationProgress? { approvingId == nil ? nil : progressSource() }

    /// The request in the approval sheet, from the latest list.
    var selected: RecoveryRequestView? { selectedId.flatMap { id in requests.first { $0.id == id } } }

    /// The status, then (holders and break-glass sessions) the requests and waiting holders.
    /// Deferred while an approval sheet is open or a call runs.
    func reload() async {
        guard !loading, !working, selectedId == nil else {
            reloadAgain = true
            return
        }
        loading = true
        defer { loading = false }
        repeat {
            reloadAgain = false
            await fetch()
        } while reloadAgain
    }

    /// The approval sheet closed: a reload that waited for it runs now.
    func closeRequest() async {
        selectedId = nil
        await catchUp()
    }

    /// Runs a reload that was deferred while a call ran, once no request is open.
    private func catchUp() async {
        if reloadAgain, selectedId == nil { await reload() }
    }

    private func fetch() async {
        let account = account
        do {
            let status = try await Task.detached { try account.recoveryStatus() }.value
            if status.setUp, status.role == .holder || status.role == .breakGlass {
                let (requests, holders) = try await Task.detached {
                    (try account.recoveryRequests(), try account.waitingHolders())
                }.value
                self.requests = requests
                self.holders = holders
            } else {
                requests = []
                holders = []
            }
            self.status = status
            error = nil
            countsChanged()
        } catch {
            self.error = presentableMessage(error)
        }
        loaded = true
    }

    private func countsChanged() { onCounts?(UInt32(requests.count), UInt32(holders.count)) }

    // MARK: Set up and replace

    /// Set Up Recovery: a new key's break-glass code to show; nothing is uploaded yet.
    func startSetUp() async {
        await startCode(replacing: false) { try $0.setUpRecovery() }
    }

    /// Replace Recovery Key: a new key's code, confirmed the same way.
    func startReplace() async {
        await startCode(replacing: true) { try $0.replaceRecoveryKey() }
    }

    private func startCode(replacing: Bool,
                           _ body: @escaping @Sendable (any RecoveryAccount) throws -> String) async {
        guard let code = await run(body) else { return }
        codeError = nil
        pendingCode = PendingCode(code: code, replacing: replacing)
    }

    /// The code typed back in full: uploads the key when it matches. False (with `codeError`)
    /// when it doesn't, so the person can try again.
    func confirmCode(_ typed: String) async -> Bool {
        guard let pending = pendingCode else { return false }
        let account = account
        let typed = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        working = true
        do {
            try await Task.detached { try account.confirmBreakGlassCode(typed: typed) }.value
        } catch {
            working = false
            codeError = presentableMessage(error)
            return false
        }
        working = false
        pendingCode = nil
        codeError = nil
        notice = pending.replacing
            ? "The recovery key was replaced. Vaults move to it when a Manager opens them."
            : "Recovery is set up."
        await reload()
        return true
    }

    /// Closes the code without confirming it: nothing was uploaded (Halo forgets it at lock).
    func cancelCode() {
        pendingCode = nil
        codeError = nil
    }

    // MARK: Holders

    /// Never to a key that changed since it was pinned (the FFI refuses it too).
    func canShare(with holder: HolderInfo) -> Bool { holder.trust != .keyChanged && holdsKey }

    func share(with holder: HolderInfo) async {
        let userId = holder.userId
        guard await run({ try $0.shareRecoveryKey(userId: userId) }) != nil else { return }
        holders.removeAll { $0.userId == userId }
        notice = "\(holder.username) now holds the recovery key."
        countsChanged()
        await catchUp()
    }

    // MARK: Requests

    /// Approves a request of the latest list. True when the approval stood, including one whose
    /// error says "The request was approved, but…" (shown as `warning`, not offered again).
    func approve(id: String) async -> Bool {
        let approved = await runApproval(id: id)
        await catchUp()
        return approved
    }

    private func runApproval(id: String) async -> Bool {
        guard let request = requests.first(where: { $0.id == id }) else {
            error = "This request is no longer open."
            return false
        }
        let account = account
        working = true
        approvingId = id
        error = nil
        warning = nil
        defer {
            working = false
            approvingId = nil
        }
        do {
            try await Task.detached { try account.approveRecoveryRequest(id: id) }.value
            notice = "\(request.username) was approved."
        } catch let failure as HaloError where failure.userMessage.hasPrefix(RecoveryWording.approvedButPrefix) {
            warning = failure.userMessage
        } catch {
            self.error = presentableMessage(error)
            return false
        }
        decided(id)
        return true
    }


    /// Denies a request of the latest list; the person is told to contact their administrator.
    func deny(id: String) async -> Bool {
        guard let request = requests.first(where: { $0.id == id }) else {
            error = "This request is no longer open."
            return false
        }
        guard await run({ try $0.denyRecoveryRequest(id: id) }) != nil else { return false }
        notice = "\(request.username)'s request was denied."
        decided(id)
        await catchUp()
        return true
    }

    private func decided(_ id: String) {
        requests.removeAll { $0.id == id }
        if selectedId == id { selectedId = nil }
        countsChanged()
    }

    // MARK: Break-glass

    /// Acts as a holder until Halo locks. False (with `breakGlassError`) when refused.
    func useBreakGlass(code: String) async -> Bool {
        let code = code.trimmingCharacters(in: .whitespacesAndNewlines)
        let account = account
        working = true
        do {
            try await Task.detached { try account.useBreakGlassCode(code: code) }.value
        } catch {
            working = false
            breakGlassError = presentableMessage(error)
            return false
        }
        working = false
        breakGlassError = nil
        notice = "You can act as a holder until Halo locks."
        await reload()
        return true
    }

    /// In a break-glass session of a flagged account: gives this account the key.
    func makeMeAHolder() async {
        guard await run({ try $0.makeMeAHolder() }) != nil else { return }
        notice = "You now hold the recovery key."
        await reload()
    }

    /// Runs a call with `working` set; nil (with `error` set) when it failed.
    private func run<T: Sendable>(_ body: @escaping @Sendable (any RecoveryAccount) throws -> T) async -> T? {
        let account = account
        working = true
        defer { working = false }
        do {
            let value = try await Task.detached { try body(account) }.value
            error = nil
            return value
        } catch {
            self.error = presentableMessage(error)
            return nil
        }
    }
}

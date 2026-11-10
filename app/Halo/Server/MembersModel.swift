import Foundation
import Observation

/// What the Members sheet shows and allows (server spec §7), apart from the views.
enum MemberPresentation {
    /// "All credentials", "3 credentials" ("1 credential"), "No credentials".
    static func scopeSummary(_ scope: CredentialScope) -> String {
        switch scope {
        case .all: "All credentials"
        case .none: "No credentials"
        case .selected(let ids):
            switch ids.count {
            case 0: "No credentials"
            case 1: "1 credential"
            default: "\(ids.count) credentials"
            }
        }
    }

    static func roleTitle(_ role: MemberRole) -> String {
        switch role {
        case .viewer: "Viewer"
        case .editor: "Editor"
        case .manager: "Manager"
        }
    }

    enum Badge: Equatable {
        case verified
        case new
        case keyChanged
        case removalPending

        var title: String {
            switch self {
            case .verified: "Verified"
            case .new: "New"
            case .keyChanged: "Key changed"
            case .removalPending: "Removal pending"
            }
        }

        /// Only a changed key is shown in red.
        var isWarning: Bool { self == .keyChanged }
    }

    /// A departed member shows "Removal pending"; otherwise the key's trust.
    static func badge(for member: MemberInfo) -> Badge {
        if member.departed { return .removalPending }
        return badge(for: member.trust)
    }

    static func badge(for trust: KeyTrust) -> Badge {
        switch trust {
        case .verified: .verified
        case .new: .new
        case .keyChanged: .keyChanged
        }
    }

    /// "ada (you)" for the current user.
    static func displayName(_ member: MemberInfo) -> String {
        member.isMe ? "\(member.username) (you)" : member.username
    }
}

/// What one row of the member list offers, for the current user's role.
struct MemberActions: Equatable {
    var canVerify: Bool
    var canEdit: Bool
    var canRemove: Bool

    static func of(_ member: MemberInfo, myRole: MemberRole) -> MemberActions {
        let manager = myRole == .manager
        return MemberActions(
            // Comparing fingerprints is for everyone else, whatever the role.
            canVerify: !member.isMe,
            canEdit: manager && !member.departed,
            canRemove: manager && !member.isMe)
    }
}

/// Role and scope as picked in the Add Member and edit sheets.
struct MemberDraft: Equatable {
    enum ScopeKind: String, CaseIterable, Identifiable {
        case all, selected, none
        var id: String { rawValue }
        var title: String {
            switch self {
            case .all: "All credentials"
            case .selected: "Selected credentials"
            case .none: "No credentials"
            }
        }
    }

    var role: MemberRole = .viewer
    var scopeKind: ScopeKind = .none
    var selected: Set<String> = []

    init(role: MemberRole = .viewer, scope: CredentialScope = .none) {
        self.role = role
        switch scope {
        case .all: scopeKind = .all
        case .none: scopeKind = .none
        case .selected(let ids):
            scopeKind = .selected
            selected = Set(ids)
        }
        if role == .manager { scopeKind = .all }
    }

    /// A Manager always has scope All.
    var scopePickerShown: Bool { role != .manager }

    var scope: CredentialScope {
        if role == .manager { return .all }
        switch scopeKind {
        case .all: return .all
        case .none: return .none
        case .selected: return .selected(credentialIds: selected.sorted())
        }
    }

    /// Selected with nothing ticked would be "none": ask for a pick instead.
    var isComplete: Bool { role == .manager || scopeKind != .selected || !selected.isEmpty }
}

/// The Members sheet's state. Every `VaultMembers` call blocks on the network (it verifies the
/// member log first), so each runs in a detached task.
@MainActor
@Observable
final class MembersModel {
    private(set) var info: MembersInfo?
    private(set) var loaded = false
    /// A call is in flight.
    private(set) var working = false
    var error: String?
    /// Called with the error of a failed call, so a trust problem reaches the vault's banner.
    @ObservationIgnored var onError: (@MainActor (Error) -> Void)?
    @ObservationIgnored let members: any VaultMembersProtocol

    init(members: any VaultMembersProtocol) { self.members = members }

    var myRole: MemberRole? { info?.myRole }
    var isManager: Bool { myRole == .manager }
    var list: [MemberInfo] { info?.members ?? [] }

    func actions(for member: MemberInfo) -> MemberActions {
        MemberActions.of(member, myRole: myRole ?? .viewer)
    }

    /// Your own fingerprint (local and cheap).
    func myFingerprint() -> FingerprintInfo { members.myFingerprint() }

    func reload() async {
        if let fresh = await run({ try $0.list() }) { info = fresh }
        loaded = true
    }

    @discardableResult
    func add(userId: String, draft: MemberDraft) async -> Bool {
        let (role, scope) = (draft.role, draft.scope)
        return await mutate { try $0.add(userId: userId, role: role, scope: scope) }
    }

    @discardableResult
    func change(userId: String, draft: MemberDraft) async -> Bool {
        let (role, scope) = (draft.role, draft.scope)
        return await mutate { try $0.change(userId: userId, role: role, scope: scope) }
    }

    @discardableResult
    func remove(userId: String) async -> Bool { await mutate { try $0.remove(userId: userId) } }

    /// Signs your own removal. The server then reports the vault gone for this device.
    func leave() async -> Bool { await run({ try $0.leave() }) != nil }

    @discardableResult
    func markVerified(userId: String) async -> Bool { await mutate { try $0.markVerified(userId: userId) } }

    /// A scanned code for the person `userId`, whose key trust here is `trust` (nil: no pin
    /// yet): compares it with the key pinned for them and, on a match, reloads the list (they
    /// are now Verified). Without a usable pin the core can only answer "no", so say why instead.
    func verifyScan(_ payload: String, userId: String, trust: KeyTrust?) async -> VerifyOutcome {
        guard let scanned = FingerprintQR.userId(in: payload) else { return .notHaloCode }
        guard scanned == userId else { return .wrongPerson }
        guard let trust else { return .notSeenYet }
        if trust == .keyChanged { return .keyChanged }
        let members = members
        working = true
        defer { working = false }
        do {
            let matched = try await Task.detached { try members.verifyQr(payload: payload) }.value
            if matched { await reload() }
            return matched ? .verified : .mismatch
        } catch let error as HaloError where error.kind == .invalid {
            return .notHaloCode
        } catch {
            onError?(error)
            return .failed(presentableMessage(error))
        }
    }

    func credentials() async -> [CredentialChoice] { await run({ try $0.credentials() }) ?? [] }

    func search(_ query: String) async throws -> [UserCandidate] {
        let members = members
        return try await Task.detached { try members.searchUsers(query: query) }.value
    }

    /// Runs a change and reloads the list after it; false (with `error` set) when it failed.
    private func mutate(_ body: @escaping @Sendable (any VaultMembersProtocol) throws -> Void) async -> Bool {
        guard await run(body) != nil else { return false }
        await reload()
        return true
    }

    private func run<T: Sendable>(_ body: @escaping @Sendable (any VaultMembersProtocol) throws -> T) async -> T? {
        let members = members
        working = true
        defer { working = false }
        do {
            let value = try await Task.detached { try body(members) }.value
            error = nil
            return value
        } catch {
            self.error = presentableMessage(error)
            onError?(error)
            return nil
        }
    }
}

/// The Add Member search: live results, debounced, the latest query wins.
@MainActor
@Observable
final class UserSearchModel {
    private(set) var results: [UserCandidate] = []
    private(set) var searching = false
    var error: String?
    @ObservationIgnored let debounce: Duration
    @ObservationIgnored private let search: (String) async throws -> [UserCandidate]
    @ObservationIgnored private var task: Task<Void, Never>?
    /// Calls to the server so far (a test hook).
    @ObservationIgnored private(set) var searchCount = 0

    init(debounce: Duration = .milliseconds(300), search: @escaping (String) async throws -> [UserCandidate]) {
        self.debounce = debounce
        self.search = search
    }

    /// The text changed: waits for the debounce, then searches. A newer change cancels this one.
    func queryChanged(_ query: String) {
        task?.cancel()
        let trimmed = query.trimmingCharacters(in: .whitespaces)
        guard !trimmed.isEmpty else {
            results = []
            searching = false
            error = nil
            return
        }
        searching = true
        task = Task { [debounce] in
            try? await Task.sleep(for: debounce)
            guard !Task.isCancelled else { return }
            await run(trimmed)
        }
    }

    /// Resolves once the pending search (if any) finished.
    func settled() async { await task?.value }

    private func run(_ query: String) async {
        searchCount += 1
        do {
            let found = try await search(query)
            guard !Task.isCancelled else { return }
            results = found
            error = nil
        } catch {
            guard !Task.isCancelled else { return }
            results = []
            self.error = presentableMessage(error)
        }
        searching = false
    }
}

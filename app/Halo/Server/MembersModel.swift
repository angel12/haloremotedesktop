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
        /// The pin moved to keys an admin-approved reset gave the person, not compared since.
        case keysReset(Date)

        var title: String {
            switch self {
            case .verified: "Verified"
            case .new: "New"
            case .keyChanged: "Key changed"
            case .removalPending: "Removal pending"
            case .keysReset(let date): "Keys reset \(date.formatted(date: .abbreviated, time: .omitted))"
            }
        }

        /// Only a changed key is shown in red (a reset key is new, with its own caption).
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
        case .keysReset(let at): .keysReset(Date(timeIntervalSince1970: TimeInterval(at)))
        }
    }

    /// "via halo-ops, halo-users" under a member the directory groups keep; nil for one added by hand.
    static func viaLine(_ member: MemberInfo) -> String? {
        member.viaGroups.isEmpty ? nil : "via " + member.viaGroups.joined(separator: ", ")
    }

    /// What to say before changing a rule-managed member by hand (R17); nil for anyone else.
    static func handEditWarning(for member: MemberInfo) -> String? {
        member.viaGroups.isEmpty ? nil : "Editing by hand stops their groups from managing them."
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

    /// `shown` is the fingerprint on screen: only that key is marked as compared.
    @discardableResult
    func markVerified(userId: String, shown: FingerprintInfo) async -> Bool {
        if await mutate({ try $0.markVerified(userId: userId, shown: shown) }) { return true }
        // Their key may be another one now: opening the sheet again must show the current one.
        let refusal = error
        await reload()
        error = refusal
        return false
    }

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

/// A live search: results, debounced, the latest query wins. Add Member searches people with it,
/// Add Group Rule searches directory groups.
@MainActor
@Observable
final class SearchModel<Item: Sendable> {
    private(set) var results: [Item] = []
    private(set) var searching = false
    var error: String?
    @ObservationIgnored let debounce: Duration
    @ObservationIgnored private let search: (String) async throws -> [Item]
    /// How a failure reads (the default is the app-wide wording).
    @ObservationIgnored private let describe: (Error) -> String
    @ObservationIgnored private var task: Task<Void, Never>?

    init(debounce: Duration = .milliseconds(300),
         describe: @escaping (Error) -> String = { presentableMessage($0) },
         search: @escaping (String) async throws -> [Item]) {
        self.debounce = debounce
        self.describe = describe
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
        do {
            let found = try await search(query)
            guard !Task.isCancelled else { return }
            results = found
            error = nil
        } catch {
            guard !Task.isCancelled else { return }
            results = []
            self.error = describe(error)
        }
        searching = false
    }
}

/// The Add Member search.
typealias UserSearchModel = SearchModel<UserCandidate>

/// "Shared by *name*" in "Vault from *host*…". It rests on the server's unverified data, so the
/// only badge it can carry is the warning "Key changed"; "Verified" and "New" wait until the
/// vault is added and its log checked.
struct SharerSummary: Equatable {
    let name: String
    /// `.keyChanged` or nil.
    let badge: MemberPresentation.Badge?

    var line: String { "Shared by \(name)" }

    /// Nil for a vault the person made, or already has on this device.
    init?(_ info: ServerVaultInfo) {
        guard let name = info.sharedBy, !name.isEmpty else { return nil }
        self.name = name
        badge = info.sharedByTrust == .keyChanged ? .keyChanged : nil
    }
}

/// A credential's "Shared with" (Managers, server spec §7): the members who hold it by scope
/// All, and the Selected members the Manager can tick.
@MainActor
@Observable
final class CredentialSharingModel {
    private(set) var loaded = false
    private(set) var saving = false
    var error: String?
    /// Members with scope All (they hold every credential; never changed here).
    private(set) var allAccess: [MemberInfo] = []
    /// Members with scope Selected (the ones this screen can share with or take away from).
    private(set) var selectable: [MemberInfo] = []
    /// Their ids ticked now.
    private(set) var shared: Set<String> = []
    private var original: Set<String> = []
    @ObservationIgnored let members: any VaultMembersProtocol
    @ObservationIgnored let credentialId: String

    init(members: any VaultMembersProtocol, credentialId: String) {
        self.members = members
        self.credentialId = credentialId
    }

    /// Un-sharing is a narrowing: the vault's keys rotate afterwards.
    var narrows: Bool { !original.subtracting(shared).isEmpty }
    var changed: Bool { shared != original }

    /// "All-access members", then the Selected members holding it, by name.
    var summary: String { Self.summary(allAccess: allAccess, sharedWith: selectable.filter { original.contains($0.userId) }) }

    static func summary(allAccess: [MemberInfo], sharedWith: [MemberInfo]) -> String {
        var parts: [String] = []
        if !allAccess.isEmpty { parts.append("All-access members") }
        parts += sharedWith.map(\.username)
        return parts.isEmpty ? "No one" : parts.joined(separator: ", ")
    }

    func load() async {
        let (members, id) = (members, credentialId)
        do {
            let (info, holders) = try await Task.detached {
                (try members.list(), try members.credentialSharing(credentialId: id))
            }.value
            let live = info.members.filter { !$0.departed }
            allAccess = live.filter { $0.scope == .all }
            selectable = live.filter { if case .selected = $0.scope { true } else { false } }
            let held = Set(holders)
            shared = Set(selectable.map(\.userId)).intersection(held)
            original = shared
            error = nil
        } catch {
            self.error = presentableMessage(error)
        }
        loaded = true
    }

    func setShared(_ enabled: Bool, for userId: String) {
        guard !saving else { return }
        if enabled { shared.insert(userId) } else { shared.remove(userId) }
    }

    func discardChanges() {
        guard !saving else { return }
        shared = original
        error = nil
    }

    /// Posts one change per member affected. True when it went through.
    func save() async -> Bool {
        guard !saving, changed else { return false }
        let (members, id, ids) = (members, credentialId, shared.sorted())
        saving = true
        defer { saving = false }
        do {
            try await Task.detached { try members.setCredentialSharing(credentialId: id, userIds: ids) }.value
            original = Set(ids)
            error = nil
            return true
        } catch {
            self.error = presentableMessage(error)
            return false
        }
    }
}

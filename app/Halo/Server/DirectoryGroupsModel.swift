import Foundation
import Observation

/// What the Directory groups section says (server spec §5.6 and §7), apart from the views.
enum GroupRulePresentation {
    /// "Viewer · No credentials".
    static func summary(_ rule: GroupRuleInfo) -> String {
        "\(MemberPresentation.roleTitle(rule.role)) · \(MemberPresentation.scopeSummary(rule.scope))"
    }

    /// "1 person", "3 people".
    static func people(_ rule: GroupRuleInfo) -> String {
        rule.matchingUsers == 1 ? "1 person" : "\(rule.matchingUsers) people"
    }

    static let removedByAdmin = "Removed by an administrator"
    static let trustLine = "Halo trusts this server to say who is in each group."

    static func removeMessage(_ rule: GroupRuleInfo) -> String {
        "People who are only in this vault through \(rule.groupName) lose access."
    }

    /// A rule never makes a Manager.
    static let roles: [MemberRole] = [.viewer, .editor]

    /// Directory-aware wording for errors of the group calls.
    static func message(_ error: Error, host: String) -> String {
        if let halo = error as? HaloError {
            switch halo.kind {
            case .directoryUnavailable: return "\(host) can't reach its directory. Try again later."
            case .notAllowed: return "Only Managers can change group rules."
            default: break
            }
        }
        return presentableMessage(error)
    }
}

/// The Directory groups section's state. Like `MembersModel`, every call blocks on the network,
/// so each runs detached; of overlapping list refreshes only the newest answer is kept.
@MainActor
@Observable
final class DirectoryGroupsModel {
    private(set) var rules: [GroupRuleInfo] = []
    private(set) var loaded = false
    private(set) var working = false
    var error: String?
    @ObservationIgnored var onError: (@MainActor (Error) -> Void)?
    @ObservationIgnored let members: any VaultMembersProtocol
    @ObservationIgnored let host: String
    @ObservationIgnored private let managerProvider: @MainActor () -> Bool
    @ObservationIgnored private var generation = 0
    /// The error came from an add or remove (a later list refresh must not hide it).
    @ObservationIgnored private var errorFromChange = false

    /// `isManager` is asked each time: the member list may arrive after this model is made.
    init(members: any VaultMembersProtocol, host: String, isManager: @escaping @MainActor () -> Bool) {
        self.members = members
        self.host = host
        managerProvider = isManager
    }

    /// Managers change rules; everyone else reads them.
    var canManage: Bool { managerProvider() }

    func reload() async {
        generation += 1
        let mine = generation
        let members = members
        do {
            let fresh = try await Task.detached { try members.rules() }.value
            guard mine == generation else { return }
            rules = fresh
            if !errorFromChange { error = nil }
        } catch {
            guard mine == generation else { return }
            if !errorFromChange { fail(error) }
        }
        loaded = true
    }

    /// Dismisses the error (the user moves on).
    func clearError() {
        error = nil
        errorFromChange = false
    }

    /// Adds a rule for `group` and reloads the list; false (with `error` set) when it failed.
    @discardableResult
    func add(group: DirectoryGroupInfo, draft: MemberDraft) async -> Bool {
        guard !working else { return false }
        guard canManage else { failChange(Self.notAllowed); return false }
        let (role, scope) = (draft.role, draft.scope)
        return await mutate { _ = try $0.addRule(groupDn: group.dn, groupName: group.name, role: role, scope: scope) }
    }

    @discardableResult
    func remove(_ rule: GroupRuleInfo) async -> Bool {
        guard !working else { return false }
        guard canManage else { failChange(Self.notAllowed); return false }
        let id = rule.ruleId
        return await mutate { try $0.removeRule(ruleId: id) }
    }

    /// Group search for Add Group Rule (throws the raw error; the search model words it).
    func search(_ query: String) async throws -> [DirectoryGroupInfo] {
        let members = members
        return try await Task.detached { try members.searchGroups(query: query) }.value
    }

    func describe(_ error: Error) -> String { GroupRulePresentation.message(error, host: host) }

    private static let notAllowed = HaloError.Failed(kind: .notAllowed, message: "", retryable: false)

    private func mutate(_ body: @escaping @Sendable (any VaultMembersProtocol) throws -> Void) async -> Bool {
        let members = members
        working = true
        defer { working = false }
        do {
            try await Task.detached { try body(members) }.value
            clearError()
        } catch {
            failChange(error)
            return false
        }
        await reload()
        return true
    }

    private func failChange(_ error: Error) {
        errorFromChange = true
        fail(error)
    }

    private func fail(_ error: Error) {
        self.error = GroupRulePresentation.message(error, host: host)
        onError?(error)
    }
}

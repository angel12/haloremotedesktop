import XCTest
@testable import Halo

/// Fake `VaultMembers`: records calls and answers from fixtures.
final class FakeMembers: VaultMembersProtocol, @unchecked Sendable {
    private let lock = NSLock()
    private var _calls: [String] = []
    private var _queries: [String] = []
    var info = MembersInfo(members: [], myRole: .manager, rotationDue: false, rotating: false)
    var failing: HaloError?
    var candidates: [UserCandidate] = []

    var calls: [String] { lock.withLock { _calls } }
    var queries: [String] { lock.withLock { _queries } }

    private func record(_ call: String) throws {
        lock.withLock { _calls.append(call) }
        if let failing { throw failing }
    }

    func add(userId: String, role: MemberRole, scope: CredentialScope) throws { try record("add \(userId) \(role) \(scope)") }
    func change(userId: String, role: MemberRole, scope: CredentialScope) throws { try record("change \(userId) \(role) \(scope)") }
    func credentialSharing(credentialId: String) throws -> [String] { [] }
    func credentials() throws -> [CredentialChoice] { [CredentialChoice(id: "c1", name: "Root")] }
    func leave() throws { try record("leave") }
    func list() throws -> MembersInfo { try record("list"); return info }
    func markVerified(userId: String) throws { try record("verify \(userId)") }
    func myFingerprint() -> FingerprintInfo { FingerprintInfo(digits: "11111", qrPayload: "halo-fp:me:00") }
    func remove(userId: String) throws { try record("remove \(userId)") }
    func searchUsers(query: String) throws -> [UserCandidate] {
        lock.withLock { _queries.append(query) }
        return candidates.filter { $0.username.hasPrefix(query) }
    }
    func setCredentialSharing(credentialId: String, userIds: [String]) throws {}
    func verifyQr(payload: String) throws -> Bool { false }
}

@MainActor
final class MembersModelTests: XCTestCase {
    private let fp = FingerprintInfo(digits: "12345", qrPayload: "halo-fp:u:00")

    private func member(_ name: String, role: MemberRole = .viewer, scope: CredentialScope = .none,
                        trust: KeyTrust = .new, me: Bool = false, departed: Bool = false) -> MemberInfo {
        MemberInfo(userId: "id-\(name)", username: name, role: role, scope: scope, trust: trust,
                   fingerprint: fp, isMe: me, departed: departed)
    }

    func testScopeSummaryText() {
        XCTAssertEqual(MemberPresentation.scopeSummary(.all), "All credentials")
        XCTAssertEqual(MemberPresentation.scopeSummary(.none), "No credentials")
        XCTAssertEqual(MemberPresentation.scopeSummary(.selected(credentialIds: ["a", "b", "c"])), "3 credentials")
        XCTAssertEqual(MemberPresentation.scopeSummary(.selected(credentialIds: ["a"])), "1 credential")
        XCTAssertEqual(MemberPresentation.scopeSummary(.selected(credentialIds: [])), "No credentials")
    }

    func testBadgeChoice() {
        XCTAssertEqual(MemberPresentation.badge(for: member("a", trust: .verified)), .verified)
        XCTAssertEqual(MemberPresentation.badge(for: member("a", trust: .new)), .new)
        XCTAssertEqual(MemberPresentation.badge(for: member("a", trust: .keyChanged)), .keyChanged)
        XCTAssertTrue(MemberPresentation.Badge.keyChanged.isWarning)
        XCTAssertFalse(MemberPresentation.Badge.verified.isWarning)
        XCTAssertEqual(MemberPresentation.badge(for: member("a", trust: .verified, departed: true)), .removalPending,
                       "a departed member shows Removal pending whatever their key")
        XCTAssertEqual(MemberPresentation.displayName(member("ada", me: true)), "ada (you)")
        XCTAssertEqual(MemberPresentation.displayName(member("bea")), "bea")
    }

    func testWhichActionsEachRoleSees() {
        let other = member("bea")
        let me = member("ada", role: .manager, me: true)
        XCTAssertEqual(MemberActions.of(other, myRole: .manager),
                       MemberActions(canVerify: true, canEdit: true, canRemove: true))
        XCTAssertEqual(MemberActions.of(me, myRole: .manager),
                       MemberActions(canVerify: false, canEdit: true, canRemove: false))
        XCTAssertEqual(MemberActions.of(other, myRole: .editor),
                       MemberActions(canVerify: true, canEdit: false, canRemove: false))
        XCTAssertEqual(MemberActions.of(other, myRole: .viewer),
                       MemberActions(canVerify: true, canEdit: false, canRemove: false))
        XCTAssertEqual(MemberActions.of(member("cy", departed: true), myRole: .manager),
                       MemberActions(canVerify: true, canEdit: false, canRemove: true),
                       "a Manager's device signs a departed member's removal")
    }

    func testDraftScope() {
        var draft = MemberDraft()
        XCTAssertEqual(draft.scope, .none)
        draft.scopeKind = .selected
        XCTAssertFalse(draft.isComplete)
        draft.selected = ["b", "a"]
        XCTAssertEqual(draft.scope, .selected(credentialIds: ["a", "b"]))
        XCTAssertTrue(draft.isComplete)
        draft.role = .manager
        XCTAssertEqual(draft.scope, .all, "a Manager always has scope All")
        XCTAssertFalse(draft.scopePickerShown)
        XCTAssertEqual(MemberDraft(role: .editor, scope: .selected(credentialIds: ["x"])).selected, ["x"])
        XCTAssertEqual(MemberDraft(role: .manager, scope: .none).scopeKind, .all)
    }

    func testSearchDebouncesAndTheLatestQueryWins() async {
        let fake = FakeMembers()
        fake.candidates = [UserCandidate(userId: "u1", username: "bea", trust: .new, fingerprint: fp),
                           UserCandidate(userId: "u2", username: "bob", trust: .new, fingerprint: fp)]
        let search = UserSearchModel(debounce: .milliseconds(80)) { try fake.searchUsers(query: $0) }
        search.queryChanged("b")
        search.queryChanged("be")
        search.queryChanged("bea")
        await search.settled()
        XCTAssertEqual(fake.queries, ["bea"], "typing quickly asks the server once")
        XCTAssertEqual(search.results.map(\.username), ["bea"])
        search.queryChanged("  ")
        XCTAssertTrue(search.results.isEmpty)
        XCTAssertEqual(fake.queries.count, 1, "an empty query asks nothing")
    }

    func testASearchFailureShowsTheMessage() async {
        let search = UserSearchModel(debounce: .milliseconds(1)) { _ in
            throw HaloError.Failed(kind: .serverUnreachable, message: "No connection.", retryable: true)
        }
        search.queryChanged("x")
        await search.settled()
        XCTAssertEqual(search.error, "No connection.")
        XCTAssertTrue(search.results.isEmpty)
    }

    func testAChangeReloadsTheListAndAFailureShowsItsMessage() async {
        let fake = FakeMembers()
        let model = MembersModel(members: fake)
        await model.reload()
        XCTAssertTrue(model.loaded)
        XCTAssertTrue(model.isManager)
        var draft = MemberDraft(role: .editor, scope: .all)
        let added = await model.add(userId: "u1", draft: draft)
        XCTAssertTrue(added)
        XCTAssertEqual(fake.calls.suffix(2), ["add u1 editor all", "list"])
        draft.role = .manager
        fake.failing = HaloError.Failed(kind: .lastManager, message: "raw", retryable: false)
        var reported: Error?
        model.onError = { reported = $0 }
        let removed = await model.remove(userId: "u1")
        XCTAssertFalse(removed)
        XCTAssertEqual(model.error, "A vault needs at least one Manager. Make someone else a Manager first.")
        XCTAssertNotNil(reported)
        fake.failing = nil
        let left = await model.leave()
        XCTAssertTrue(left)
        XCTAssertNil(model.error)
    }
}

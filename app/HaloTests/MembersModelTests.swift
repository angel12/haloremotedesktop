import CoreImage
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
    var holders: [String] = []
    func credentialSharing(credentialId: String) throws -> [String] {
        try record("sharing \(credentialId)")
        return holders
    }
    func credentials() throws -> [CredentialChoice] { [CredentialChoice(id: "c1", name: "Root")] }
    func leave() throws { try record("leave") }
    func list() throws -> MembersInfo { try record("list"); return info }
    /// Refuses only `markVerified`, as when the key moved while its fingerprint was on screen.
    var verifyRefusal: HaloError?
    func markVerified(userId: String, shown: FingerprintInfo) throws {
        try record("verify \(userId) \(shown.digits)")
        if let verifyRefusal { throw verifyRefusal }
    }
    func myFingerprint() -> FingerprintInfo { FingerprintInfo(digits: "11111", qrPayload: "halo-fp:me:00") }
    func remove(userId: String) throws { try record("remove \(userId)") }
    func searchUsers(query: String) throws -> [UserCandidate] {
        lock.withLock { _queries.append(query) }
        return candidates.filter { $0.username.hasPrefix(query) }
    }
    var onShare: (@Sendable () -> Void)?
    func setCredentialSharing(credentialId: String, userIds: [String]) throws {
        onShare?()
        try record("share \(credentialId) \(userIds)")
    }
    var groupRules: [GroupRuleInfo] = []
    var groups: [DirectoryGroupInfo] = []
    /// The first `rules()` answers late, with what it saw when it was asked (a test hook).
    var firstRulesAnswerIsSlow = false
    func rules() throws -> [GroupRuleInfo] {
        let seen = lock.withLock { groupRules }
        try record("rules")
        if firstRulesAnswerIsSlow, calls.filter({ $0 == "rules" }).count == 1 { Thread.sleep(forTimeInterval: 0.3) }
        return seen
    }
    func searchGroups(query: String) throws -> [DirectoryGroupInfo] {
        try record("searchGroups \(query)")
        return groups.filter { $0.name.hasPrefix(query) }
    }
    func addRule(groupDn: String, groupName: String, role: MemberRole, scope: CredentialScope) throws -> String {
        try record("addRule \(groupName) \(role) \(scope)")
        return "rule-1"
    }
    func removeRule(ruleId: String) throws { try record("removeRule \(ruleId)") }
    var qrMatches = true
    func verifyQr(payload: String) throws -> Bool {
        try record("verifyQr \(payload)")
        return qrMatches
    }
    // Recovery (slice 5).
    var historyItems: [HistoryItem] = []
    var pending: [PendingRecoverInfo] = []
    var vaultRecovery = VaultRecovery(state: .notSet, fingerprint: nil)
    func history() throws -> [HistoryItem] { try record("history"); return historyItems }
    func pendingRecovers() throws -> [PendingRecoverInfo] { try record("pendingRecovers"); return pending }
    func readd(userId: String) throws { try record("readd \(userId)") }
    func recovery() throws -> VaultRecovery { try record("recovery"); return vaultRecovery }
    func removeInstead(userId: String) throws { try record("removeInstead \(userId)") }
    var setRecoveryError: HaloError?
    func setRecovery(on: Bool) throws {
        if let setRecoveryError { throw setRecoveryError }
        try record("setRecovery \(on)")
    }
    func trustNewRecoveryKey(fingerprint: String) throws { try record("trustNewRecoveryKey \(fingerprint)") }
}

@MainActor
final class MembersModelTests: XCTestCase {
    private let fp = FingerprintInfo(digits: "12345", qrPayload: "halo-fp:u:00")

    private func member(_ name: String, role: MemberRole = .viewer, scope: CredentialScope = .none,
                        trust: KeyTrust = .new, me: Bool = false, departed: Bool = false) -> MemberInfo {
        MemberInfo(userId: "id-\(name)", username: name, role: role, scope: scope, trust: trust,
                   fingerprint: fp, isMe: me, departed: departed, viaGroups: [])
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

    /// Slice 5: a pin moved by an admin-approved reset is "Keys reset <date>", not a warning.
    func testAResetKeyIsCaptionedWithItsDateAndIsNoWarning() {
        let at = Date(timeIntervalSince1970: 1_800_000_000)
        let badge = MemberPresentation.badge(for: member("bob", trust: .keysReset(at: 1_800_000_000)))
        XCTAssertEqual(badge, .keysReset(at))
        XCTAssertEqual(badge.title, "Keys reset \(at.formatted(date: .abbreviated, time: .omitted))")
        XCTAssertFalse(badge.isWarning)
        XCTAssertEqual(MemberPresentation.badge(for: .keysReset(at: 0)), .keysReset(Date(timeIntervalSince1970: 0)))
        XCTAssertEqual(MemberPresentation.badge(for: member("bob", trust: .keysReset(at: 5), departed: true)),
                       .removalPending)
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

    /// The core gets the fingerprint that was on screen. When it refuses because the key moved,
    /// the list reloads for the next look and the reason stays.
    func testMarkingVerifiedSendsTheShownFingerprintAndKeepsARefusal() async {
        let fake = FakeMembers()
        let model = MembersModel(members: fake)
        fake.verifyRefusal = HaloError.Failed(
            kind: .invalid, message: "bob's fingerprint changed while you were comparing it.", retryable: false)
        let refused = await model.markVerified(userId: "u", shown: fp)
        XCTAssertFalse(refused)
        XCTAssertEqual(fake.calls, ["verify u 12345", "list"])
        XCTAssertEqual(model.error, "bob's fingerprint changed while you were comparing it.")
        fake.verifyRefusal = nil
        let marked = await model.markVerified(userId: "u", shown: fp)
        XCTAssertTrue(marked)
        XCTAssertNil(model.error)
    }

    func testAChangeReloadsTheListAndAFailureShowsItsMessage() async {
        let fake = FakeMembers()
        let model = MembersModel(members: fake)
        await model.reload()
        XCTAssertTrue(model.loaded)
        XCTAssertTrue(model.isManager)
        let draft = MemberDraft(role: .editor, scope: .all)
        let added = await model.add(userId: "u1", draft: draft)
        XCTAssertTrue(added)
        XCTAssertEqual(fake.calls.suffix(2), ["add u1 editor all", "list"])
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

    // MARK: Verify

    func testTheQRImageIsCrispAndCarriesThePayload() throws {
        let payload = "halo-fp:7d1f6c1e-2c0b-4a77-9d4e-0a1b2c3d4e5f:" + String(repeating: "ab", count: 32)
        let image = try XCTUnwrap(FingerprintQR.image(for: payload, scale: 6))
        XCTAssertEqual(image.width, image.height)
        XCTAssertEqual(image.width % 6, 0, "whole pixels per module")
        // 21 modules is the smallest QR code; the quiet zone adds 4 on each side.
        XCTAssertGreaterThanOrEqual(image.width, (21 + 8) * 6)
        let longer = try XCTUnwrap(FingerprintQR.image(for: payload + payload, scale: 6))
        XCTAssertGreaterThan(longer.width, image.width, "more data, more modules")
        guard let detector = CIDetector(ofType: CIDetectorTypeQRCode, context: nil, options: nil) else {
            throw XCTSkip("Core Image QR detection is unavailable.")
        }
        let decoded = try XCTUnwrap(detector.features(in: CIImage(cgImage: image)).first as? CIQRCodeFeature)
        XCTAssertEqual(decoded.messageString, payload)
    }

    func testThePayloadNamesItsUser() {
        XCTAssertEqual(FingerprintQR.userId(in: "halo-fp:abc-123:00ff"), "abc-123")
        XCTAssertNil(FingerprintQR.userId(in: "https://example.com"))
        XCTAssertNil(FingerprintQR.userId(in: "halo-fp:nocolon"))
        XCTAssertNil(FingerprintQR.userId(in: "halo-fp::00"))
    }

    func testScanOutcomesMapFromTheCore() async {
        let fake = FakeMembers()
        let model = MembersModel(members: fake)
        let code = "halo-fp:u1:00ff"
        let verified = await model.verifyScan(code, userId: "u1", trust: .new)
        XCTAssertEqual(verified, .verified)
        XCTAssertEqual(fake.calls.suffix(2), ["verifyQr \(code)", "list"], "a match reloads the list")
        fake.qrMatches = false
        let mismatch = await model.verifyScan(code, userId: "u1", trust: .new)
        XCTAssertEqual(mismatch, .mismatch)
        XCTAssertFalse(mismatch.isMatch)
        XCTAssertTrue(mismatch.message.contains("Doesn't match"))
        let before = fake.calls.count
        let wrong = await model.verifyScan("halo-fp:u2:00ff", userId: "u1", trust: .new)
        XCTAssertEqual(wrong, .wrongPerson)
        let foreign = await model.verifyScan("hello", userId: "u1", trust: .new)
        XCTAssertEqual(foreign, .notHaloCode)
        XCTAssertEqual(fake.calls.count, before, "neither reaches the core")
        let before2 = fake.calls.count
        let unseen = await model.verifyScan(code, userId: "u1", trust: nil)
        XCTAssertEqual(unseen, .notSeenYet, "no pin: not a mismatch")
        XCTAssertFalse(unseen.message.contains("Doesn't match"))
        let changedKey = await model.verifyScan(code, userId: "u1", trust: .keyChanged)
        XCTAssertEqual(changedKey, .keyChanged)
        XCTAssertEqual(fake.calls.count, before2, "neither asks the core")
        fake.failing = HaloError.Failed(kind: .invalid, message: "bad", retryable: false)
        let invalid = await model.verifyScan(code, userId: "u1", trust: .new)
        XCTAssertEqual(invalid, .notHaloCode)
        fake.failing = HaloError.Failed(kind: .keyChanged, message: "bob's key changed.", retryable: false)
        let changed = await model.verifyScan(code, userId: "u1", trust: .new)
        XCTAssertEqual(changed, .failed("bob's key changed."))
    }
}

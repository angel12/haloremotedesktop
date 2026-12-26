import XCTest
@testable import Halo

@MainActor
final class DirectoryGroupsModelTests: XCTestCase {
    private let fp = FingerprintInfo(digits: "12345", qrPayload: "halo-fp:u:00")

    private func rule(_ name: String, role: MemberRole = .viewer, scope: CredentialScope = .none,
                      people: UInt32 = 3, removed: Bool = false) -> GroupRuleInfo {
        GroupRuleInfo(ruleId: "r-\(name)", groupDn: "cn=\(name),dc=x", groupName: name, role: role, scope: scope,
                      matchingUsers: people, removedByAdmin: removed)
    }

    private func model(_ fake: FakeMembers, manager: Bool = true) -> DirectoryGroupsModel {
        DirectoryGroupsModel(members: fake, host: "acme.example", isManager: { manager })
    }

    func testTheListShowsRulesWithTheirSummaries() async {
        let fake = FakeMembers()
        fake.groupRules = [rule("halo-ops", role: .editor, scope: .selected(credentialIds: ["c1"]), people: 1),
                           rule("halo-users", removed: true)]
        let groups = model(fake)
        await groups.reload()
        XCTAssertTrue(groups.loaded)
        XCTAssertEqual(groups.rules.map(\.groupName), ["halo-ops", "halo-users"])
        XCTAssertEqual(GroupRulePresentation.summary(groups.rules[0]), "Editor · 1 credential")
        XCTAssertEqual(GroupRulePresentation.people(groups.rules[0]), "1 person")
        XCTAssertEqual(GroupRulePresentation.people(groups.rules[1]), "3 people")
        XCTAssertTrue(groups.rules[1].removedByAdmin)
        XCTAssertEqual(GroupRulePresentation.removedByAdmin, "Removed by an administrator")
        XCTAssertEqual(GroupRulePresentation.trustLine, "Halo trusts this server to say who is in each group.")
    }

    func testAddingARuleForEachScopeReloadsTheList() async {
        let fake = FakeMembers()
        let groups = model(fake)
        let group = DirectoryGroupInfo(dn: "cn=halo-ops,dc=x", name: "halo-ops")
        let drafts = [MemberDraft(role: .viewer, scope: .none), MemberDraft(role: .editor, scope: .all),
                      MemberDraft(role: .viewer, scope: .selected(credentialIds: ["c1"]))]
        for draft in drafts {
            let added = await groups.add(group: group, draft: draft)
            XCTAssertTrue(added)
        }
        XCTAssertEqual(fake.calls, ["addRule halo-ops viewer none", "rules",
                                    "addRule halo-ops editor all", "rules",
                                    "addRule halo-ops viewer selected(credentialIds: [\"c1\"])", "rules"])
    }

    func testRemovingARuleSignsItsRemovalAndReloads() async {
        let fake = FakeMembers()
        fake.groupRules = [rule("halo-ops")]
        let groups = model(fake)
        await groups.reload()
        let removed = await groups.remove(groups.rules[0])
        XCTAssertTrue(removed)
        XCTAssertEqual(fake.calls, ["rules", "removeRule r-halo-ops", "rules"])
        XCTAssertEqual(GroupRulePresentation.removeMessage(rule("halo-ops")),
                       "People who are only in this vault through halo-ops lose access.")
    }

    func testANonManagerReadsButNeverCallsTheCore() async {
        let fake = FakeMembers()
        fake.groupRules = [rule("halo-ops")]
        let groups = model(fake, manager: false)
        await groups.reload()
        XCTAssertFalse(groups.canManage)
        XCTAssertEqual(groups.rules.count, 1)
        let added = await groups.add(group: DirectoryGroupInfo(dn: "d", name: "n"), draft: MemberDraft())
        let removed = await groups.remove(groups.rules[0])
        XCTAssertFalse(added)
        XCTAssertFalse(removed)
        XCTAssertEqual(groups.error, "Only Managers can change group rules.")
        XCTAssertEqual(fake.calls, ["rules"])
    }

    func testSearchDebouncesAndAsksForTheLatestQuery() async {
        let fake = FakeMembers()
        fake.groups = [DirectoryGroupInfo(dn: "d1", name: "halo-ops"), DirectoryGroupInfo(dn: "d2", name: "halo-users"),
                       DirectoryGroupInfo(dn: "d3", name: "sales")]
        let groups = model(fake)
        let search = SearchModel<DirectoryGroupInfo>(debounce: .milliseconds(80)) { try await groups.search($0) }
        search.queryChanged("h")
        search.queryChanged("halo")
        search.queryChanged("halo-o")
        await search.settled()
        XCTAssertEqual(fake.calls, ["searchGroups halo-o"])
        XCTAssertEqual(search.results.map(\.name), ["halo-ops"])
    }

    func testDirectoryDownAndNotAllowedReadInline() async {
        let fake = FakeMembers()
        let groups = model(fake)
        fake.failing = HaloError.Failed(kind: .directoryUnavailable, message: "raw", retryable: true)
        let search = SearchModel<DirectoryGroupInfo>(debounce: .milliseconds(1), describe: { groups.describe($0) }) {
            try await groups.search($0)
        }
        search.queryChanged("x")
        await search.settled()
        XCTAssertEqual(search.error, "acme.example can't reach its directory. Try again later.")
        await groups.reload()
        XCTAssertEqual(groups.error, "acme.example can't reach its directory. Try again later.")
        fake.failing = HaloError.Failed(kind: .notAllowed, message: "raw", retryable: false)
        var reported: Error?
        groups.onError = { reported = $0 }
        let added = await groups.add(group: DirectoryGroupInfo(dn: "d", name: "n"), draft: MemberDraft())
        XCTAssertFalse(added)
        XCTAssertEqual(groups.error, "Only Managers can change group rules.")
        XCTAssertNotNil(reported)
        fake.failing = nil
        await groups.reload()
        XCTAssertEqual(groups.error, "Only Managers can change group rules.",
                       "a background refresh doesn't hide a failed change")
        let ok = await groups.add(group: DirectoryGroupInfo(dn: "d", name: "n"), draft: MemberDraft())
        XCTAssertTrue(ok)
        XCTAssertNil(groups.error, "the next change that works clears it")
    }

    func testTwoAddsAtOnceMakeOneCall() async {
        let fake = FakeMembers()
        let groups = model(fake)
        let group = DirectoryGroupInfo(dn: "d", name: "halo-ops")
        async let first = groups.add(group: group, draft: MemberDraft())
        async let second = groups.add(group: group, draft: MemberDraft())
        let results = await [first, second]
        XCTAssertEqual(results.filter { $0 }.count, 1)
        XCTAssertEqual(fake.calls.filter { $0.hasPrefix("addRule") }.count, 1)
        XCTAssertFalse(groups.working)
    }

    func testAFailedAddShowsTheErrorAndReloadsNothing() async {
        let fake = FakeMembers()
        fake.groupRules = [rule("keep")]
        let groups = model(fake)
        await groups.reload()
        fake.failing = HaloError.Failed(kind: .directoryUnavailable, message: "raw", retryable: true)
        let added = await groups.add(group: DirectoryGroupInfo(dn: "d", name: "n"), draft: MemberDraft())
        XCTAssertFalse(added)
        XCTAssertEqual(groups.error, "acme.example can't reach its directory. Try again later.")
        XCTAssertEqual(groups.rules.map(\.groupName), ["keep"])
        XCTAssertEqual(fake.calls.suffix(1), ["addRule n viewer none"], "no reload after a failure")
        XCTAssertFalse(groups.working, "the sheet can be used again")
    }

    func testOnlyTheNewestListAnswerIsKept() async throws {
        let fake = FakeMembers()
        fake.firstRulesAnswerIsSlow = true
        fake.groupRules = [rule("old")]
        let groups = model(fake)
        let first = Task { await groups.reload() }
        let deadline = ContinuousClock.now + .seconds(2)
        while !fake.calls.contains("rules") {
            guard ContinuousClock.now < deadline else {
                first.cancel()
                return XCTFail("The first reload never requested group rules.")
            }
            try await Task.sleep(for: .milliseconds(5))
        }
        fake.groupRules = [rule("new")]
        await groups.reload()
        await first.value
        XCTAssertEqual(groups.rules.map(\.groupName), ["new"], "the slower, older answer is dropped")
    }

    func testRuleManagedMembersShowViaAndWarnBeforeAHandEdit() {
        let byHand = MemberInfo(userId: "u1", username: "bea", role: .viewer, scope: .none, trust: .new,
                                fingerprint: fp, isMe: false, departed: false, viaGroups: [])
        var managed = byHand
        managed.viaGroups = ["halo-ops", "halo-users"]
        XCTAssertNil(MemberPresentation.viaLine(byHand))
        XCTAssertNil(MemberPresentation.handEditWarning(for: byHand))
        XCTAssertEqual(MemberPresentation.viaLine(managed), "via halo-ops, halo-users")
        XCTAssertEqual(MemberPresentation.handEditWarning(for: managed),
                       "Editing by hand stops their groups from managing them.")
    }
}

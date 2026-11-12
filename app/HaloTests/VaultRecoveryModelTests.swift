import XCTest
@testable import Halo

@MainActor
final class VaultRecoveryModelTests: XCTestCase {
    private func bob(_ fingerprint: String = "12345 67890") -> PendingRecoverInfo {
        PendingRecoverInfo(userId: "id-bob", username: "bob", fingerprint: fingerprint,
                           approvedAt: 1_800_000_000, approvedBy: "carol")
    }

    private func model(_ fake: FakeMembers, manager: Bool = true,
                       changedKey: String? = nil) -> VaultRecoveryModel {
        VaultRecoveryModel(members: fake, isManager: { manager }, changedKey: { changedKey })
    }

    func testEveryMemberSeesTheStateButOnlyManagersGetTheToggle() async {
        let fake = FakeMembers()
        fake.vaultRecovery = VaultRecovery(state: .on, fingerprint: "11111 22222 33333")
        let viewer = model(fake, manager: false)
        await viewer.reload()
        XCTAssertEqual(viewer.statusText, "Recoverable by admins")
        XCTAssertEqual(viewer.fingerprint, "11111 22222 33333")
        XCTAssertFalse(viewer.showsToggle, "only Managers turn recovery on or off")
        XCTAssertFalse(viewer.showsWaiting)
        XCTAssertEqual(fake.calls, ["recovery"], "a non-Manager never asks for pendingRecovers (notAllowed)")

        let manager = model(fake)
        await manager.reload()
        XCTAssertTrue(manager.showsToggle)
        XCTAssertTrue(manager.isOn)

        fake.vaultRecovery = VaultRecovery(state: .off, fingerprint: nil)
        await manager.reload()
        XCTAssertEqual(manager.statusText, "Not recoverable")
        XCTAssertNil(manager.fingerprint)
        XCTAssertFalse(manager.isOn)
        fake.vaultRecovery = VaultRecovery(state: .notSet, fingerprint: nil)
        await manager.reload()
        XCTAssertEqual(manager.statusText, "Not recoverable")
    }

    func testTurningOffAsksFirstAndThenCallsSetRecoveryFalse() async {
        let fake = FakeMembers()
        fake.vaultRecovery = VaultRecovery(state: .on, fingerprint: "1")
        let recovery = model(fake)
        var turned: [Bool] = []
        recovery.onRecoveryChanged = { turned.append($0) }
        await recovery.reload()
        let before = fake.calls.count
        await recovery.toggle(to: false)
        XCTAssertTrue(recovery.confirmingTurnOff, "turning off asks first")
        XCTAssertEqual(fake.calls.count, before, "nothing is signed before the confirmation")
        XCTAssertTrue(recovery.isOn, "the toggle stays on until confirmed")
        XCTAssertEqual(VaultRecoveryModel.turnOffMessage, "Admins won't be able to recover this vault. Keys will rotate.")

        fake.vaultRecovery = VaultRecovery(state: .off, fingerprint: nil)
        let done = await recovery.confirmTurnOff()
        XCTAssertTrue(done)
        XCTAssertFalse(recovery.confirmingTurnOff)
        XCTAssertTrue(fake.calls.contains("setRecovery false"))
        XCTAssertEqual(fake.calls.last, "pendingRecovers", "the state is read again after")
        XCTAssertFalse(recovery.isOn)
        XCTAssertEqual(turned, [false])
    }

    func testTurningOnNeedsNoConfirmation() async {
        let fake = FakeMembers()
        let recovery = model(fake)
        await recovery.reload()
        await recovery.toggle(to: true)
        XCTAssertFalse(recovery.confirmingTurnOff)
        XCTAssertTrue(fake.calls.contains("setRecovery true"))
    }

    func testTurningOffAVaultNeverTurnedOnSaysSoPlainly() async {
        let fake = FakeMembers()
        let recovery = model(fake)
        await recovery.reload()
        let before = fake.calls.count
        // Rust's own text (server_recovery_vault.rs `never_turned_on`).
        fake.failing = HaloError.Failed(kind: .invalid, message: "Recovery was never turned on for this vault.",
                                        retryable: false)
        let done = await recovery.confirmTurnOff()
        XCTAssertFalse(done)
        XCTAssertEqual(recovery.error, "Recovery was never turned on for this vault.")
        XCTAssertEqual(fake.calls.count, before + 1, "only setRecovery: nothing waits for a re-add")
    }

    func testATurnOffBlockedByAMemberWaitingForReaddSaysWhoAndShowsThePrompt() async {
        let fake = FakeMembers()
        fake.vaultRecovery = VaultRecovery(state: .on, fingerprint: "1")
        // Rust's own text (server_members.rs): Off's rotation is refused while bob waits.
        let blocked = HaloError.Failed(kind: .invalid, message: "bob's keys were reset. Re-add or remove bob first.",
                                       retryable: false)
        let members = RefusingSetRecovery(fake, error: blocked)
        let recovery = VaultRecoveryModel(members: members, isManager: { true })
        await recovery.reload()
        XCTAssertFalse(recovery.showsWaiting)
        await recovery.toggle(to: false)
        XCTAssertTrue(recovery.confirmingTurnOff)
        fake.pending = [bob()]
        let done = await recovery.confirmTurnOff()
        XCTAssertFalse(done)
        XCTAssertEqual(recovery.error, "bob's keys were reset. Re-add or remove bob first.",
                       "not masked as never turned on")
        XCTAssertEqual(fake.calls.last, "pendingRecovers", "the Waiting for you list is read again")
        XCTAssertTrue(recovery.showsWaiting)
        XCTAssertEqual(recovery.waiting.map(\.username), ["bob"])
    }

    func testANonManagerCanNotTurnItOff() async {
        let fake = FakeMembers()
        fake.vaultRecovery = VaultRecovery(state: .on, fingerprint: "1")
        let recovery = model(fake, manager: false)
        await recovery.reload()
        await recovery.toggle(to: false)
        XCTAssertFalse(recovery.confirmingTurnOff)
        let done = await recovery.confirmTurnOff()
        XCTAssertFalse(done)
        XCTAssertFalse(fake.calls.contains { $0.hasPrefix("setRecovery") })
    }

    func testTrustNewKeyPassesTheFingerprintShown() async {
        let fake = FakeMembers()
        var trusted = false
        let recovery = model(fake, changedKey: "99999 88888")
        recovery.onKeyTrusted = { trusted = true }
        await recovery.reload()
        XCTAssertEqual(recovery.changedKey, "99999 88888")
        let done = await recovery.trustNewKey(fingerprint: "99999 88888")
        XCTAssertTrue(done)
        XCTAssertTrue(trusted)
        XCTAssertTrue(fake.calls.contains("trustNewRecoveryKey 99999 88888"))
        XCTAssertNil(model(fake, manager: false, changedKey: "1").changedKey, "only Managers trust a key")
    }

    func testReaddRemovesTheRowAndRefreshesMembers() async {
        let fake = FakeMembers()
        fake.pending = [bob()]
        let recovery = model(fake)
        var membersReloaded = 0
        var counts: [Int] = []
        recovery.onMembersChanged = { membersReloaded += 1 }
        recovery.onPendingCount = { counts.append($0) }
        await recovery.reload()
        XCTAssertTrue(recovery.showsWaiting)
        XCTAssertEqual(recovery.waiting.map(\.username), ["bob"])
        XCTAssertEqual(VaultRecoveryModel.rowTitle(bob()), "bob (keys reset)")
        XCTAssertEqual(counts, [1])

        fake.pending = []
        let done = await recovery.readd(bob())
        XCTAssertTrue(done)
        let readdIndex = fake.calls.firstIndex(of: "readd id-bob")
        XCTAssertNotNil(readdIndex)
        XCTAssertEqual(fake.calls[0..<(readdIndex ?? 0)].last, "pendingRecovers",
                       "readd follows a pendingRecovers on the same VaultMembers")
        XCTAssertTrue(recovery.waiting.isEmpty)
        XCTAssertFalse(recovery.showsWaiting)
        XCTAssertEqual(membersReloaded, 1)
        XCTAssertEqual(counts.last, 0)
    }

    func testAFailedReaddKeepsTheRowAndSaysWhy() async {
        let fake = FakeMembers()
        fake.pending = [bob()]
        let recovery = model(fake)
        await recovery.reload()
        fake.failing = HaloError.Failed(kind: .keyChanged, message: "bob's key changed.", retryable: false)
        let done = await recovery.readd(bob())
        XCTAssertFalse(done)
        XCTAssertEqual(recovery.error, "bob's key changed.")
        XCTAssertEqual(recovery.waiting.map(\.username), ["bob"])
    }

    func testNotNowHidesTheRowAndRemoveInsteadSignsTheRemoval() async {
        let fake = FakeMembers()
        let carol = PendingRecoverInfo(userId: "id-carol", username: "carol", fingerprint: "2",
                                       approvedAt: 0, approvedBy: nil)
        fake.pending = [bob(), carol]
        let recovery = model(fake)
        var membersReloaded = 0
        recovery.onMembersChanged = { membersReloaded += 1 }
        await recovery.reload()
        recovery.notNow(bob())
        XCTAssertEqual(recovery.waiting.map(\.username), ["carol"])
        XCTAssertFalse(fake.calls.contains { $0.contains("id-bob") }, "Not now signs nothing")
        fake.pending = [bob()]
        let removed = await recovery.removeInstead(carol)
        XCTAssertTrue(removed)
        XCTAssertTrue(fake.calls.contains("removeInstead id-carol"))
        XCTAssertEqual(membersReloaded, 1)
        XCTAssertTrue(recovery.waiting.isEmpty, "bob stays put off for now")
    }

    func testTheReaddPromptAppearsWhenPendingRecoversChangedFires() async throws {
        let fake = FakeMembers()
        let recovery = model(fake)
        await recovery.reload()
        XCTAssertFalse(recovery.showsWaiting)

        let store = try await TestVault.unlockedStore()
        let vault = try XCTUnwrap(store.vaults.first)
        let before = vault.pendingRecoversNotices
        fake.pending = [bob()]
        let fired = expectation(description: "observed")
        withObservationTracking { _ = vault.pendingRecoversNotices } onChange: { fired.fulfill() }
        vault.notePendingRecoversChanged()
        await fulfillment(of: [fired], timeout: 1)
        XCTAssertEqual(vault.pendingRecoversNotices, before + 1)
        await recovery.pendingRecoversChanged()
        XCTAssertTrue(recovery.showsWaiting)
        XCTAssertEqual(recovery.waiting.map(\.username), ["bob"])
    }

    func testABlockedRotationNamesTheMemberToReadd() {
        let error = HaloError.Failed(kind: .invalid, message: "bob's keys were reset. Re-add or remove bob first.",
                                     retryable: false)
        XCTAssertEqual(presentableMessage(error), "bob's keys were reset. Re-add or remove bob first.")
        XCTAssertTrue(VaultRecoveryModel.isWaitingForReadd(error))
        XCTAssertFalse(VaultRecoveryModel.isWaitingForReadd(
            HaloError.Failed(kind: .invalid, message: "other", retryable: false)))
    }
}

/// Wraps `FakeMembers`, but `setRecovery` throws `error` (every other call goes through, recorded).
private final class RefusingSetRecovery: VaultMembersProtocol, @unchecked Sendable {
    let base: FakeMembers
    let error: HaloError
    init(_ base: FakeMembers, error: HaloError) {
        self.base = base
        self.error = error
    }
    func setRecovery(on: Bool) throws { throw error }
    func add(userId: String, role: MemberRole, scope: CredentialScope) throws { try base.add(userId: userId, role: role, scope: scope) }
    func change(userId: String, role: MemberRole, scope: CredentialScope) throws { try base.change(userId: userId, role: role, scope: scope) }
    func credentialSharing(credentialId: String) throws -> [String] { try base.credentialSharing(credentialId: credentialId) }
    func credentials() throws -> [CredentialChoice] { try base.credentials() }
    func leave() throws { try base.leave() }
    func list() throws -> MembersInfo { try base.list() }
    func markVerified(userId: String) throws { try base.markVerified(userId: userId) }
    func myFingerprint() -> FingerprintInfo { base.myFingerprint() }
    func remove(userId: String) throws { try base.remove(userId: userId) }
    func searchUsers(query: String) throws -> [UserCandidate] { try base.searchUsers(query: query) }
    func setCredentialSharing(credentialId: String, userIds: [String]) throws {
        try base.setCredentialSharing(credentialId: credentialId, userIds: userIds)
    }
    func rules() throws -> [GroupRuleInfo] { try base.rules() }
    func searchGroups(query: String) throws -> [DirectoryGroupInfo] { try base.searchGroups(query: query) }
    func addRule(groupDn: String, groupName: String, role: MemberRole, scope: CredentialScope) throws -> String {
        try base.addRule(groupDn: groupDn, groupName: groupName, role: role, scope: scope)
    }
    func removeRule(ruleId: String) throws { try base.removeRule(ruleId: ruleId) }
    func verifyQr(payload: String) throws -> Bool { try base.verifyQr(payload: payload) }
    func history() throws -> [HistoryItem] { try base.history() }
    func pendingRecovers() throws -> [PendingRecoverInfo] { try base.pendingRecovers() }
    func readd(userId: String) throws { try base.readd(userId: userId) }
    func recovery() throws -> VaultRecovery { try base.recovery() }
    func removeInstead(userId: String) throws { try base.removeInstead(userId: userId) }
    func trustNewRecoveryKey(fingerprint: String) throws { try base.trustNewRecoveryKey(fingerprint: fingerprint) }
}

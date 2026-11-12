import XCTest
@testable import Halo

/// A server account's recovery calls, scripted. `gate`, when set, holds `approveRecoveryRequest`
/// until signalled (to look at the model mid-approval).
final class FakeRecoveryAccount: RecoveryAccount, @unchecked Sendable {
    private let lock = NSLock()
    private var _calls: [String] = []
    var status = RecoveryStatus(setUp: false, fingerprint: nil, qr: nil, keyChanged: false, role: .none,
                                waitingHolders: 0, openRequests: 0)
    var requests: [RecoveryRequestView] = []
    var holders: [HolderInfo] = []
    var code = "ABCDE-FGHJK-MNPQR"
    /// Errors by call name ("approve", "useBreakGlass", ...).
    var failing: [String: HaloError] = [:]
    var gate: DispatchSemaphore?

    var calls: [String] { lock.withLock { _calls } }

    private func record(_ call: String, _ name: String) throws {
        lock.withLock { _calls.append(call) }
        if let error = lock.withLock({ failing[name] }) { throw error }
    }

    func recoveryStatus() throws -> RecoveryStatus { try record("status", "status"); return lock.withLock { status } }
    func recoveryRequests() throws -> [RecoveryRequestView] {
        try record("requests", "requests")
        return lock.withLock { requests }
    }
    func waitingHolders() throws -> [HolderInfo] { try record("holders", "holders"); return lock.withLock { holders } }
    func setUpRecovery() throws -> String { try record("setUp", "setUp"); return code }
    func replaceRecoveryKey() throws -> String { try record("replace", "replace"); return code }
    func confirmBreakGlassCode(typed: String) throws {
        try record("confirm \(typed)", "confirm")
        guard typed == code else {
            throw HaloError.Failed(kind: .invalid, message: "That isn't the code shown. Check it and type it again.",
                                   retryable: false)
        }
        lock.withLock { status.setUp = true; status.role = .holder; status.fingerprint = "11111 22222" }
    }
    func useBreakGlassCode(code: String) throws {
        try record("useBreakGlass \(code)", "useBreakGlass")
        lock.withLock { status.role = .breakGlass }
    }
    func makeMeAHolder() throws {
        try record("makeMeAHolder", "makeMeAHolder")
        lock.withLock { status.role = .holder }
    }
    func shareRecoveryKey(userId: String) throws {
        try record("share \(userId)", "share")
        lock.withLock { holders.removeAll { $0.userId == userId } }
    }
    func approveRecoveryRequest(id: String) throws {
        lock.withLock { _calls.append("approve \(id)") }
        gate?.wait()
        if let error = lock.withLock({ failing["approve"] }) { throw error }
        lock.withLock { requests.removeAll { $0.id == id } }
    }
    func denyRecoveryRequest(id: String) throws {
        try record("deny \(id)", "deny")
        lock.withLock { requests.removeAll { $0.id == id } }
    }
}

/// A value the test changes while the model reads it.
@MainActor
final class TestBox<Value> {
    var value: Value
    init(_ value: Value) { self.value = value }
}

@MainActor
final class RecoveryModelTests: XCTestCase {
    private func status(_ role: RecoveryRole, setUp: Bool = true) -> RecoveryStatus {
        RecoveryStatus(setUp: setUp, fingerprint: setUp ? "12345 67890 12345 67890 12345 67890" : nil,
                       qr: setUp ? "halo-recovery-fp:00" : nil, keyChanged: false, role: role,
                       waitingHolders: 0, openRequests: 0)
    }

    private func request(_ id: String, _ username: String) -> RecoveryRequestView {
        RecoveryRequestView(id: id, username: username, createdAt: 1_700_000_000, deviceName: "iPhone",
                            ip: "10.0.0.2", fingerprint: "55555 66666 77777 88888 99999 00000",
                            recoverableVaults: 2, managerVaults: 1)
    }

    private func holder(_ username: String, trust: KeyTrust = .new) -> HolderInfo {
        HolderInfo(userId: "u-\(username)", username: username, fingerprint: "33333 44444", trust: trust)
    }

    /// Polls until `condition` holds (a detached call reached the fake), failing after two seconds.
    private func waitUntil(_ condition: () -> Bool) async {
        for _ in 0..<200 where !condition() { try? await Task.sleep(for: .milliseconds(10)) }
        XCTAssertTrue(condition())
    }

    func testSectionsPerRole() async {
        let fake = FakeRecoveryAccount()
        let model = RecoveryModel(account: fake)

        fake.status = status(.none, setUp: false)
        model.isRecoveryAdmin = true
        await model.reload()
        XCTAssertEqual(model.sections, [.setUp])
        model.isRecoveryAdmin = false
        XCTAssertEqual(model.sections, [], "only Recovery admins set up recovery")

        fake.status = status(.none)
        await model.reload()
        XCTAssertEqual(model.sections, [.useBreakGlass])
        XCTAssertFalse(fake.calls.contains("requests"), "requests are for holders only")

        fake.status = status(.waiting)
        model.isRecoveryAdmin = true
        await model.reload()
        XCTAssertEqual(model.sections, [.useBreakGlass])

        fake.status = status(.holder)
        fake.holders = [holder("bob")]
        await model.reload()
        XCTAssertEqual(model.sections, [.holders, .requests, .replace])
        fake.holders = []
        await model.reload()
        XCTAssertEqual(model.sections, [.requests, .replace], "no holders: no Holders to Confirm")

        fake.status = status(.breakGlass)
        await model.reload()
        XCTAssertEqual(model.sections, [.requests, .replace, .makeMeAHolder])
        model.isRecoveryAdmin = false
        XCTAssertEqual(model.sections, [.requests, .replace], "Make Me a Holder only once flagged")
    }

    func testSetUpRefusesMistypedConfirmation() async {
        let fake = FakeRecoveryAccount()
        fake.status = status(.none, setUp: false)
        let model = RecoveryModel(account: fake)
        model.isRecoveryAdmin = true
        await model.reload()

        await model.startSetUp()
        XCTAssertEqual(model.pendingCode?.code, fake.code)
        XCTAssertEqual(model.pendingCode?.replacing, false)

        let refused = await model.confirmCode("ABCDE-FGHJK-WRONG")
        XCTAssertFalse(refused)
        XCTAssertEqual(model.codeError, "That isn't the code shown. Check it and type it again.")
        XCTAssertNotNil(model.pendingCode, "the code stays on screen to try again")

        let confirmed = await model.confirmCode(fake.code)
        XCTAssertTrue(confirmed)
        XCTAssertNil(model.pendingCode)
        XCTAssertNil(model.codeError)
        XCTAssertEqual(model.status?.setUp, true, "status read again after the upload")
        XCTAssertEqual(model.sections, [.requests, .replace])
    }

    func testReplaceUsesTheSameConfirmation() async {
        let fake = FakeRecoveryAccount()
        fake.status = status(.holder)
        let model = RecoveryModel(account: fake)
        await model.reload()
        await model.startReplace()
        XCTAssertEqual(model.pendingCode?.replacing, true)
        model.cancelCode()
        XCTAssertNil(model.pendingCode)
        XCTAssertEqual(fake.calls.filter { $0.hasPrefix("confirm") }, [])
    }

    func testApproveShowsProgressAndRemovesTheRequest() async {
        let fake = FakeRecoveryAccount()
        fake.status = status(.holder)
        fake.requests = [request("r1", "bea"), request("r2", "cy")]
        let gate = DispatchSemaphore(value: 0)
        fake.gate = gate
        let pass = TestBox<VaultStore.RotationProgress?>(VaultStore.RotationProgress(done: 1, total: 2))
        let model = RecoveryModel(account: fake, progress: { pass.value })
        await model.reload()
        XCTAssertNil(model.progress, "no progress line outside an approval")

        let approval = Task { await model.approve(id: "r1") }
        await waitUntil { fake.calls.contains("approve r1") }
        XCTAssertEqual(model.approvingId, "r1")
        XCTAssertEqual(model.progress, VaultStore.RotationProgress(done: 1, total: 2))
        pass.value = nil
        gate.signal()
        let approved = await approval.value

        XCTAssertTrue(approved)
        XCTAssertNil(model.approvingId)
        XCTAssertEqual(model.requests.map(\.id), ["r2"])
        XCTAssertEqual(model.notice, "bea was approved.")
        XCTAssertNil(model.error)
    }

    func testApprovedButIsAWarningNotAFailure() async {
        let fake = FakeRecoveryAccount()
        fake.status = status(.holder)
        fake.requests = [request("r1", "bea")]
        let message = "The request was approved, but Ops couldn't be recovered: its recovery copy doesn't check out."
        fake.failing["approve"] = HaloError.Failed(kind: .escrowMismatch, message: message, retryable: false)
        let model = RecoveryModel(account: fake)
        await model.reload()

        let approved = await model.approve(id: "r1")
        XCTAssertTrue(approved, "the approval stood")
        XCTAssertEqual(model.requests, [], "not offered for approval again")
        XCTAssertEqual(model.warning, message)
        XCTAssertNil(model.error)
    }

    func testApproveFailureKeepsTheRequest() async {
        let fake = FakeRecoveryAccount()
        fake.status = status(.holder)
        fake.requests = [request("r1", "bea")]
        fake.failing["approve"] = HaloError.Failed(kind: .keyChanged, message: "bea's key changed", retryable: false)
        let model = RecoveryModel(account: fake)
        await model.reload()

        let approved = await model.approve(id: "r1")
        XCTAssertFalse(approved)
        XCTAssertEqual(model.requests.map(\.id), ["r1"])
        XCTAssertEqual(model.error, "bea's key changed")
    }

    func testApproveOnlyFromTheListedRequests() async {
        let fake = FakeRecoveryAccount()
        fake.status = status(.holder)
        let model = RecoveryModel(account: fake)
        await model.reload()
        let approved = await model.approve(id: "elsewhere")
        XCTAssertFalse(approved)
        XCTAssertFalse(fake.calls.contains { $0.hasPrefix("approve") })
        XCTAssertNotNil(model.error)
    }

    func testDenyRemovesTheRequest() async {
        let fake = FakeRecoveryAccount()
        fake.status = status(.breakGlass)
        fake.requests = [request("r1", "bea")]
        let model = RecoveryModel(account: fake)
        await model.reload()
        let denied = await model.deny(id: "r1")
        XCTAssertTrue(denied)
        XCTAssertEqual(fake.calls.last, "deny r1")
        XCTAssertEqual(model.requests, [])
        XCTAssertEqual(model.notice, "bea's request was denied.")
    }

    func testBreakGlassMismatchErrorText() async {
        let fake = FakeRecoveryAccount()
        fake.status = status(.none)
        fake.failing["useBreakGlass"] = HaloError.Failed(kind: .breakGlassMismatch, message: "raw", retryable: false)
        let model = RecoveryModel(account: fake)
        await model.reload()
        let used = await model.useBreakGlass(code: "XXXX")
        XCTAssertFalse(used)
        XCTAssertEqual(model.breakGlassError, "That code doesn't match this server's recovery key.")
        XCTAssertEqual(model.status?.role, RecoveryRole.none)
    }

    func testBreakGlassThenMakeMeAHolder() async {
        let fake = FakeRecoveryAccount()
        fake.status = status(.waiting)
        let model = RecoveryModel(account: fake)
        model.isRecoveryAdmin = true
        await model.reload()
        let used = await model.useBreakGlass(code: " ABCD ")
        XCTAssertTrue(used)
        XCTAssertTrue(fake.calls.contains("useBreakGlass ABCD"), "the code is trimmed")
        XCTAssertEqual(model.status?.role, .breakGlass)
        XCTAssertTrue(model.sections.contains(.makeMeAHolder))
        await model.makeMeAHolder()
        XCTAssertEqual(model.status?.role, .holder)
        XCTAssertFalse(model.sections.contains(.makeMeAHolder))
    }

    func testShareRemovesTheHolder() async {
        let fake = FakeRecoveryAccount()
        fake.status = status(.holder)
        fake.holders = [holder("bob"), holder("dee", trust: .keyChanged)]
        let model = RecoveryModel(account: fake)
        await model.reload()
        XCTAssertTrue(model.canShare(with: model.holders[0]))
        XCTAssertFalse(model.canShare(with: model.holders[1]), "a changed key is never shared to")
        await model.share(with: model.holders[0])
        XCTAssertEqual(fake.calls.last, "share u-bob")
        XCTAssertEqual(model.holders.map(\.username), ["dee"])
        XCTAssertEqual(model.notice, "bob now holds the recovery key.")
    }

    func testBadgeCount() async {
        let fake = FakeRecoveryAccount()
        fake.status = status(.holder)
        fake.requests = [request("r1", "bea"), request("r2", "cy")]
        fake.holders = [holder("bob")]
        let model = RecoveryModel(account: fake)
        let counts = TestBox<[[UInt32]]>([])
        model.onCounts = { counts.value.append([$0, $1]) }
        await model.reload()
        XCTAssertEqual(model.badgeCount, 3)
        XCTAssertEqual(counts.value.last, [2, 1])
        _ = await model.deny(id: "r2")
        XCTAssertEqual(model.badgeCount, 2)
        XCTAssertEqual(counts.value.last, [1, 1])

        fake.status = status(.none)
        await model.reload()
        XCTAssertEqual(model.badgeCount, 0)
        XCTAssertEqual(counts.value.last, [0, 0])
    }

    func testPresentation() {
        XCTAssertEqual(RecoveryPresentation.vaultCounts(recoverable: 2, manager: 1), "2 recoverable, 1 needs a Manager")
        XCTAssertEqual(RecoveryPresentation.vaultCounts(recoverable: 0, manager: 3), "0 recoverable, 3 need a Manager")
        XCTAssertEqual(RecoveryPresentation.checkLine(username: "bea"),
                       "Check with bea in person or by phone and compare this fingerprint with the one on their screen.")
        XCTAssertEqual(RecoveryPresentation.roleTitle(.holder), "Holder")
        XCTAssertEqual(RecoveryPresentation.roleTitle(.waiting), "Waiting for a holder")
        XCTAssertEqual(RecoveryPresentation.roleTitle(.breakGlass), "Break-glass session")
        XCTAssertNil(RecoveryPresentation.roleTitle(.none))
    }
}

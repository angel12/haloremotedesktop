import XCTest
@testable import Halo

/// Fake account for the lost-keys flow: records calls and answers from fixtures.
final class FakeLostKeysAccount: LostKeysAccount, @unchecked Sendable {
    private let lock = NSLock()
    private var _calls: [String] = []
    private var _status: RecoveryRequestInfo?
    var failing: HaloError?
    var code = "AAAAA-BBBBB-CCCCC-DDDDD-EEEEE-FFFF"

    var calls: [String] { lock.withLock { _calls } }
    var status: RecoveryRequestInfo? {
        get { lock.withLock { _status } }
        set { lock.withLock { _status = newValue } }
    }

    private func record(_ call: String) throws {
        lock.withLock { _calls.append(call) }
        if let failing { throw failing }
    }

    func requestRecovery(passphrase: String) throws -> String {
        try record("request \(passphrase)")
        status = LostKeysModelTests.info(.open)
        return code
    }

    /// Like Rust: the private key comes once, in the first answer after adoption.
    func recoveryRequestStatus() throws -> RecoveryRequestInfo? {
        try record("status")
        return lock.withLock {
            let answer = _status
            _status?.privateKey = nil
            return answer
        }
    }

    func cancelRecoveryRequest() throws {
        try record("cancel")
        status?.state = .cancelled
    }
}

@MainActor
final class LostKeysModelTests: XCTestCase {
    nonisolated static func info(_ state: RecoveryRequestState, vaults: [RequestVaultInfo] = [],
                                 privateKey: KeyHandoff? = nil) -> RecoveryRequestInfo {
        RecoveryRequestInfo(state: state, createdAt: 1_700_000_000, expiresAt: 1_700_604_800,
                            vaults: vaults, privateKey: privateKey)
    }

    func testTheUsernameMustMatchIgnoringCaseAndSurroundingSpace() {
        XCTAssertTrue(LostKeysModel.usernameMatches("bea", username: "bea"))
        XCTAssertTrue(LostKeysModel.usernameMatches("  BeA \n", username: "bea"))
        XCTAssertFalse(LostKeysModel.usernameMatches("be", username: "bea"))
        XCTAssertFalse(LostKeysModel.usernameMatches("b ea", username: "bea"))
        XCTAssertFalse(LostKeysModel.usernameMatches("   ", username: "bea"))
        let model = LostKeysModel(account: FakeLostKeysAccount(), username: "Bea")
        XCTAssertTrue(model.usernameMatches(" bea"))
        XCTAssertFalse(model.usernameMatches("cy"))
    }

    func testRequestReturnsTheRecoveryKeyThenTheRequestIsOpen() async {
        let fake = FakeLostKeysAccount()
        let model = LostKeysModel(account: fake, username: "bea")
        let outcome = await model.request(passphrase: "bea new passphrase")
        XCTAssertEqual(outcome, .code(fake.code))
        XCTAssertEqual(fake.calls, ["request bea new passphrase"])
        await model.refresh()
        XCTAssertEqual(model.phase, .open)
        XCTAssertEqual(model.headline, "Waiting for a Recovery admin")
        XCTAssertTrue(model.canCancel)
        XCTAssertFalse(model.canAskAgain)
    }

    func testAnOpenRequestAlreadyThereGoesToTheWaitingScreen() async {
        let fake = FakeLostKeysAccount()
        fake.failing = HaloError.Failed(kind: .recoveryRequestPending, message: "raw", retryable: false)
        let model = LostKeysModel(account: fake, username: "bea")
        let outcome = await model.request(passphrase: "p")
        XCTAssertEqual(outcome, .pending)
        XCTAssertNil(model.error)
    }

    func testARequestFailureShowsItsMessage() async {
        let fake = FakeLostKeysAccount()
        fake.failing = HaloError.Failed(kind: .serverUnreachable, message: "No connection.", retryable: true)
        let model = LostKeysModel(account: fake, username: "bea")
        let outcome = await model.request(passphrase: "p")
        XCTAssertEqual(outcome, .failed)
        XCTAssertEqual(model.error, "No connection.")
    }

    func testOpenThenApprovedShowsTheVaultRowsAndHandsOverTheKeyOnce() async {
        let fake = FakeLostKeysAccount()
        fake.status = Self.info(.open)
        var received: [RecoveryRequestInfo] = []
        let model = LostKeysModel(account: fake, username: "bea") { received.append($0) }
        XCTAssertEqual(model.phase, .loading)
        await model.refresh()
        XCTAssertEqual(model.phase, .open)
        XCTAssertTrue(model.rows { _ in nil }.isEmpty)

        let key = KeyHandoff(bytes: Data([1, 2, 3]))
        fake.status = Self.info(.approved, vaults: [
            RequestVaultInfo(entryId: "e1", vaultId: "11111111-aaaa", state: .recovered),
            RequestVaultInfo(entryId: nil, vaultId: "22222222-bbbb", state: .waitingForHolder),
            RequestVaultInfo(entryId: "e3", vaultId: "33333333-cccc", state: .waitingForManager),
        ], privateKey: key)
        await model.refresh()
        XCTAssertEqual(model.phase, .approved)
        XCTAssertFalse(model.canCancel)
        XCTAssertEqual(received.map(\.privateKey), [nil, key], "every answer is passed on; the key with the first")
        XCTAssertNil(model.info?.privateKey, "the model never keeps the private key")
        XCTAssertEqual(model.recoveredEntries, ["e1"])

        let names = ["e1": "Ops", "e3": "Finance"]
        let rows = model.rows { names[$0] }
        XCTAssertEqual(rows.map(\.shortId), ["11111111", "22222222", "33333333"])
        XCTAssertEqual(rows.map(\.name), ["Ops", "Vault 22222222", "Finance"])
        XCTAssertEqual(rows.map(\.status), ["Recovered", "Waiting for a Recovery admin",
                                            "Waiting for a Manager of Finance"])
        XCTAssertEqual(rows.map(\.recovered), [true, false, false])

        await model.refresh()
        XCTAssertEqual(received.last?.privateKey, nil, "the key arrives once")
    }

    func testDeniedAndExpiredOfferAskAgain() async {
        let fake = FakeLostKeysAccount()
        let model = LostKeysModel(account: fake, username: "bea")
        fake.status = Self.info(.denied)
        await model.refresh()
        XCTAssertEqual(model.phase, .denied)
        XCTAssertEqual(model.headline, "Your recovery request was denied. Contact your administrator.")
        XCTAssertTrue(model.canAskAgain)
        XCTAssertFalse(model.canCancel)
        fake.status = Self.info(.expired)
        await model.refresh()
        XCTAssertEqual(model.phase, .expired)
        XCTAssertTrue(model.canAskAgain)
        fake.status = nil
        await model.refresh()
        XCTAssertEqual(model.phase, .none)
        XCTAssertTrue(model.canAskAgain)
    }

    func testCancelCallsTheAccount() async {
        let fake = FakeLostKeysAccount()
        fake.status = Self.info(.open)
        let model = LostKeysModel(account: fake, username: "bea")
        await model.refresh()
        let cancelled = await model.cancel()
        XCTAssertTrue(cancelled)
        XCTAssertEqual(fake.calls, ["status", "cancel", "status"])
        XCTAssertEqual(model.phase, .cancelled)

        fake.failing = HaloError.Failed(kind: .serverUnreachable, message: "No connection.", retryable: true)
        let again = await model.cancel()
        XCTAssertFalse(again)
        XCTAssertEqual(model.error, "No connection.")
    }

    func testARefreshFailureKeepsWhatWasShown() async {
        let fake = FakeLostKeysAccount()
        fake.status = Self.info(.open)
        let model = LostKeysModel(account: fake, username: "bea")
        await model.refresh()
        fake.failing = HaloError.Failed(kind: .serverUnreachable, message: "No connection.", retryable: true)
        await model.refresh()
        XCTAssertEqual(model.phase, .open)
        XCTAssertEqual(model.error, "No connection.")
    }

    func testWhereTheKeyPairStepStartsAfterSignIn() {
        typealias Start = KeyPairStart
        XCTAssertEqual(Start.after(hasKeyPair: true, keyPairUnlocked: false, keysReset: false, request: .open),
                       .waiting, "an open request shows the waiting screen")
        XCTAssertEqual(Start.after(hasKeyPair: true, keyPairUnlocked: false, keysReset: true, request: .open),
                       .waiting)
        XCTAssertEqual(Start.after(hasKeyPair: false, keyPairUnlocked: false, keysReset: true, request: nil),
                       .lostKeys, "a reset account goes straight to the lost-keys step")
        XCTAssertEqual(Start.after(hasKeyPair: true, keyPairUnlocked: false, keysReset: true, request: .denied),
                       .lostKeys)
        XCTAssertEqual(Start.after(hasKeyPair: true, keyPairUnlocked: false, keysReset: false, request: .approved),
                       .passphrase)
        XCTAssertEqual(Start.after(hasKeyPair: true, keyPairUnlocked: false, keysReset: false, request: nil),
                       .passphrase)
        XCTAssertEqual(Start.after(hasKeyPair: false, keyPairUnlocked: false, keysReset: false, request: nil),
                       .newPassphrase)
        XCTAssertEqual(Start.after(hasKeyPair: true, keyPairUnlocked: true, keysReset: false, request: .approved),
                       .unlocked)
    }
}

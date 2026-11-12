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
                                 fingerprint: String? = nil, privateKey: KeyHandoff? = nil) -> RecoveryRequestInfo {
        RecoveryRequestInfo(state: state, createdAt: 1_700_000_000, expiresAt: 1_700_604_800,
                            vaults: vaults, fingerprint: fingerprint, privateKey: privateKey)
    }

    nonisolated static func accountInfo(unlocked: Bool = false, keysReset: Bool = false,
                                        request: RecoveryRequestState? = nil) -> ServerAccountInfo {
        ServerAccountInfo(accountId: "u-bea", url: "https://halo.example.com", host: "halo.example.com",
                          username: "bea", deviceId: "d1", plainHttp: false, keyPairUnlocked: unlocked,
                          passphraseEveryDays: nil, source: .local, recoveryAdmin: false,
                          keysReset: keysReset, recoveryRequest: request)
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
        let model = LostKeysModel(account: fake, username: "bea") {
            received.append($0)
            return true
        }
        XCTAssertEqual(model.phase, .loading)
        await model.refresh()
        XCTAssertEqual(model.phase, .open)
        XCTAssertTrue(model.rows { _ in nil }.isEmpty)
        XCTAssertNil(model.fingerprintLine, "no fingerprint known on this device")
        fake.status = Self.info(.open, fingerprint: "12345 67890 12345 67890 12345 67890")
        await model.refresh()
        XCTAssertEqual(model.fingerprintLine, "Your new key: 12345 67890 12345 67890 12345 67890")

        let key = KeyHandoff(bytes: Data([1, 2, 3]))
        fake.status = Self.info(.approved, vaults: [
            RequestVaultInfo(entryId: "e1", vaultId: "11111111-aaaa", state: .recovered),
            RequestVaultInfo(entryId: nil, vaultId: "22222222-bbbb", state: .waitingForHolder),
            RequestVaultInfo(entryId: "e3", vaultId: "33333333-cccc", state: .waitingForManager),
        ], fingerprint: "12345 67890 12345 67890 12345 67890", privateKey: key)
        await model.refresh()
        XCTAssertEqual(model.phase, .approved)
        XCTAssertNil(model.fingerprintLine, "shown only while the admin still compares it")
        XCTAssertFalse(model.keyNotSaved)
        XCTAssertFalse(model.canCancel)
        XCTAssertEqual(received.map(\.privateKey), [nil, nil, key], "every answer is passed on; the key with the first")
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

    func testAKeyTheKeychainRefusedSendsTheUserToUnlock() async {
        let fake = FakeLostKeysAccount()
        fake.status = Self.info(.approved, privateKey: KeyHandoff(bytes: Data([9])))
        let model = LostKeysModel(account: fake, username: "bea") { $0.privateKey == nil }
        await model.refresh()
        XCTAssertTrue(model.keyNotSaved)
        XCTAssertEqual(model.error, "Couldn't save your new key on this device. Unlock with your new passphrase to finish.")
        await model.refresh()
        XCTAssertTrue(model.keyNotSaved, "the key isn't handed out again: still unlock to finish")
        XCTAssertEqual(model.error, LostKeysModel.keyNotSavedMessage)
    }

    /// Right after a sign-in only `info()` is fresh: the listener's request state comes later.
    func testTheSignInRouteReadsTheAccountInfo() {
        XCTAssertEqual(KeyPairStart.of(Self.accountInfo(request: .open)), .waiting)
        XCTAssertEqual(KeyPairStart.of(Self.accountInfo(keysReset: true), hasKeyPair: false), .lostKeys)
        XCTAssertEqual(KeyPairStart.of(Self.accountInfo()), .passphrase)
        XCTAssertEqual(KeyPairStart.of(Self.accountInfo(), hasKeyPair: false), .newPassphrase)
        XCTAssertEqual(KeyPairStart.of(Self.accountInfo(unlocked: true, request: .open)), .unlocked)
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

/// A `ServerAccount` without Rust behind it: `info()` and the request status come from fixtures.
final class FakeServerAccount: ServerAccount, @unchecked Sendable {
    private let lock = NSLock()
    private var _info: ServerAccountInfo
    private var _status: RecoveryRequestInfo?

    init(info: ServerAccountInfo) {
        _info = info
        super.init(noHandle: NoHandle())
    }

    required init(unsafeFromHandle handle: UInt64) { fatalError("not used") }

    var fakeInfo: ServerAccountInfo {
        get { lock.withLock { _info } }
        set { lock.withLock { _info = newValue } }
    }
    var fakeStatus: RecoveryRequestInfo? {
        get { lock.withLock { _status } }
        set { lock.withLock { _status = newValue } }
    }

    override func info() -> ServerAccountInfo { fakeInfo }
    override func status() -> ServerStatus { .synced }
    override func setListener(listener: ServerAccountListener?) {}
    var failing: HaloError?
    override func recoveryRequestStatus() throws -> RecoveryRequestInfo? {
        if let failing = lock.withLock({ failing }) { throw failing }
        return fakeStatus
    }
}

private struct RefusingKeyStore: VaultKeyStore {
    func save(key: Data, account: String) throws { throw KeychainError(status: -34018) }
    func load(accounts: [String], reason: String) async throws -> [String: Data] { [:] }
    func delete(account: String) {}
}

@MainActor
final class RecoveredKeyHandoffTests: XCTestCase {
    private func server(_ account: FakeServerAccount, keys: VaultKeyStore) -> ServerStore {
        ServerStore(account: account, keyStore: keys,
                    passphrases: PassphraseSchedule(defaults: UserDefaults(suiteName: UUID().uuidString)!))
    }

    /// The sheet's route reads the account's info, not the listener's state (nil until an event).
    func testAnOpenRequestAtSignInShowsTheWaitingScreen() {
        let account = FakeServerAccount(info: LostKeysModelTests.accountInfo(request: .open))
        let server = server(account, keys: EphemeralKeyStore())
        XCTAssertEqual(KeyPairStart.of(server), .waiting)
        account.fakeInfo = LostKeysModelTests.accountInfo(keysReset: true)
        XCTAssertEqual(KeyPairStart.of(server, hasKeyPair: false), .lostKeys)
    }

    func testTheKeyPairUnlockingIsNoticedOnce() {
        let account = FakeServerAccount(info: LostKeysModelTests.accountInfo())
        let server = server(account, keys: EphemeralKeyStore())
        var unlocked = 0
        server.onKeyPairUnlocked = { unlocked += 1 }
        server.refresh()
        XCTAssertEqual(unlocked, 0)
        account.fakeInfo = LostKeysModelTests.accountInfo(unlocked: true, request: .approved)
        server.refresh()
        XCTAssertEqual(unlocked, 1)
        server.refresh()
        XCTAssertEqual(unlocked, 1, "only the change from locked to unlocked")
    }

    func testTheRecoveredKeyGoesToTheKeychain() async {
        let keys = EphemeralKeyStore()
        let account = FakeServerAccount(info: LostKeysModelTests.accountInfo(unlocked: true, request: .approved))
        let server = server(account, keys: keys)
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: keys)
        let info = LostKeysModelTests.info(.approved, privateKey: KeyHandoff(bytes: Data([7, 7])))
        let saved = await store.recoveryRequestReceived(info, on: server)
        XCTAssertTrue(saved)
        XCTAssertEqual(keys.items[server.privateKeyAccount], Data([7, 7]))
        XCTAssertEqual(server.recoveryRequestState, .approved)
    }

    func testARefusedKeychainSaveIsReported() async {
        let account = FakeServerAccount(info: LostKeysModelTests.accountInfo(unlocked: true, request: .approved))
        let server = server(account, keys: RefusingKeyStore())
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: RefusingKeyStore())
        let info = LostKeysModelTests.info(.approved, privateKey: KeyHandoff(bytes: Data([7])))
        let saved = await store.recoveryRequestReceived(info, on: server)
        XCTAssertFalse(saved)
        let none = await store.recoveryRequestReceived(LostKeysModelTests.info(.approved), on: server)
        XCTAssertTrue(none, "no key, nothing to save")
    }

    func testABackgroundReadSurfacesItsError() async {
        let account = FakeServerAccount(info: LostKeysModelTests.accountInfo(unlocked: true, request: .approved))
        account.fakeStatus = LostKeysModelTests.info(.approved, privateKey: KeyHandoff(bytes: Data([7])))
        let server = server(account, keys: RefusingKeyStore())
        let store = AppStore(root: URL(filePath: TestVault.freshDir()), keyStore: RefusingKeyStore())
        await store.readRecoveryRequest(of: server)
        XCTAssertEqual(store.message, LostKeysModel.keyNotSavedMessage)
        account.failing = HaloError.Failed(kind: .serverUnreachable, message: "No connection.", retryable: true)
        await store.readRecoveryRequest(of: server)
        XCTAssertEqual(store.message, "No connection.")
    }
}

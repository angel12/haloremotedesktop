import Security
import XCTest
@testable import Halo

@MainActor
final class ServerStoreTests: XCTestCase {
    // MARK: Keychain items (server spec §5.1 step 4)

    /// Final review M2: the sign-in sheet shows a disabled account's error as Rust words it.
    func testASignedOutErrorShowsItsOwnMessage() {
        let disabled = HaloError.Failed(
            kind: .signedOut, message: "This account is disabled. Ask your server's admin.", retryable: false)
        XCTAssertEqual(presentableMessage(disabled), "This account is disabled. Ask your server's admin.")
    }

    func testServerItemsAreNamedPerAccount() {
        XCTAssertEqual(VaultKeyAccount.refreshToken("u1"), "server-refresh.u1")
        XCTAssertEqual(VaultKeyAccount.serverKey("u1"), "server-key.u1")
        XCTAssertNotEqual(VaultKeyAccount.serverKey("u1"), VaultKeyAccount.of("u1"))
    }

    func testARotatedTokenReplacesTheItemAndReportsSaved() {
        let keys = EphemeralKeyStore()
        let bridge = ServerBridge(keyStore: keys, onStatus: {}, onVaultStatus: { _ in }, onVaultGone: { _ in })
        XCTAssertTrue(bridge.saveRefreshToken(accountId: "u1", deviceId: "d1", token: "first"))
        XCTAssertTrue(bridge.saveRefreshToken(accountId: "u1", deviceId: "d1", token: "second"))
        XCTAssertEqual(keys.items, [VaultKeyAccount.refreshToken("u1"): Data("second".utf8)])
        XCTAssertEqual(keys.loads, 0, "saving never prompts")
    }

    /// After a sign-out a late rotation must not put back the deleted item.
    func testASignedOutBridgeRefusesTokensUntilSignedInAgain() throws {
        let keys = EphemeralKeyStore()
        let defaults = try Self.freshDefaults()
        let marker = ServerBridge.signOutKey("u1")
        defaults.set(true, forKey: marker)
        let bridge = ServerBridge(keyStore: keys, defaults: defaults, onStatus: {},
                                  onVaultStatus: { _ in }, onVaultGone: { _ in })
        bridge.setSaving(false)
        XCTAssertFalse(bridge.saveRefreshToken(accountId: "u1", deviceId: "d1", token: "late"))
        XCTAssertTrue(keys.items.isEmpty)
        XCTAssertTrue(defaults.bool(forKey: marker))
        bridge.setSaving(true)
        XCTAssertTrue(bridge.saveRefreshToken(accountId: "u1", deviceId: "d1", token: "new"))
        XCTAssertTrue(bridge.saveInitialToken(accountId: "u1", deviceId: "d1", token: "obsolete"))
        XCTAssertEqual(keys.items[VaultKeyAccount.refreshToken("u1")], Data("new".utf8))
        XCTAssertFalse(defaults.bool(forKey: marker))
        XCTAssertTrue(bridge.saveInitialToken(accountId: "u1", deviceId: "d2", token: "replacement"))
        XCTAssertEqual(keys.items[VaultKeyAccount.refreshToken("u1")], Data("replacement".utf8))
    }

    /// Refresh tokens rotate while the device may be locked; keys stay WhenUnlocked.
    func testRefreshTokensAreWritableAfterFirstUnlock() {
        XCTAssertEqual(KeychainVault.accessibility(for: VaultKeyAccount.refreshToken("u1")) as String,
                       kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly as String)
        XCTAssertEqual(KeychainVault.accessibility(for: VaultKeyAccount.serverKey("u1")) as String,
                       kSecAttrAccessibleWhenUnlockedThisDeviceOnly as String)
        XCTAssertEqual(KeychainVault.accessibility(for: VaultKeyAccount.of("v1")) as String,
                       kSecAttrAccessibleWhenUnlockedThisDeviceOnly as String)
    }

    func testATokenTheKeychainRefusesIsReportedUnsaved() {
        let bridge = ServerBridge(keyStore: RefusingKeyStore(status: -25293), onStatus: {},
                                  onVaultStatus: { _ in }, onVaultGone: { _ in })
        XCTAssertFalse(bridge.saveRefreshToken(accountId: "u1", deviceId: "d1", token: "t"))
    }

    func testWithoutAKeychainTokensStayInMemoryAndNothingIsFound() {
        let keys = NullKeyStore()
        let bridge = ServerBridge(keyStore: keys, onStatus: {}, onVaultStatus: { _ in }, onVaultGone: { _ in })
        XCTAssertTrue(bridge.saveRefreshToken(accountId: "u1", deviceId: "d1", token: "t"))
    }

    func testCallbacksHopWithoutCallingTheAccount() async {
        let gone = expectation(description: "gone")
        let bridge = ServerBridge(keyStore: EphemeralKeyStore(), onStatus: {}, onVaultStatus: { _ in },
                                  onVaultGone: { entry in
                                      XCTAssertEqual(entry, "e1")
                                      gone.fulfill()
                                  })
        // Rust calls from its sync thread.
        DispatchQueue.global().async { bridge.vaultGone(entryId: "e1") }
        await fulfillment(of: [gone], timeout: 5)
    }

    // MARK: Recovery (slice 5)

    /// Each of the eight recovery callbacks reaches its handler, from Rust's thread, and hops
    /// to the main actor the way `ServerStore` wires them.
    func testTheBridgeForwardsTheEightRecoveryCallbacksToTheMainActor() async {
        let seen = Seen()
        let names = ["requests", "holders", "pending", "state", "turnedOn", "keyChanged", "progress", "refused"]
        let arrived = names.map { expectation(description: $0) }
        let hop: @Sendable (Int, String) -> Void = { index, value in
            Task { @MainActor in
                seen.values.append("\(names[index]) \(value)")
                arrived[index].fulfill()
            }
        }
        let bridge = ServerBridge(
            keyStore: EphemeralKeyStore(), onStatus: {}, onVaultStatus: { _ in }, onVaultGone: { _ in },
            onRecoveryRequests: { hop(0, "\($0)") },
            onRecoveryHolders: { hop(1, "\($0)") },
            onPendingRecovers: { hop(2, $0) },
            onRecoveryRequestState: { hop(3, "\($0)") },
            onRecoveryTurnedOn: { hop(4, $0) },
            onRecoveryKeyChanged: { hop(5, "\($0) \($1)") },
            onRecoveryProgress: { hop(6, "\($0)/\($1) #\($2)") },
            onRegrantRefused: { hop(7, "\($0) \($1)") })
        DispatchQueue.global().async {
            bridge.recoveryRequestsChanged(count: 2)
            bridge.recoveryHoldersChanged(count: 1)
            bridge.pendingRecoversChanged(entryId: "e1")
            bridge.recoveryRequestChanged(state: .approved)
            bridge.recoveryTurnedOn(entryId: "e2")
            bridge.recoveryKeyChanged(entryId: "e3", fingerprint: "11111")
            bridge.recoveryProgress(done: 1, total: 3)
            bridge.recoveryRegrantRefused(vaultId: "v9", message: "No.")
        }
        await fulfillment(of: arrived, timeout: 5)
        XCTAssertEqual(Set(seen.values), ["requests 2", "holders 1", "pending e1", "state approved", "turnedOn e2",
                                          "keyChanged e3 11111", "progress 1/3 #1", "refused v9 No."])
    }

    func testTheBridgeNumbersRecoveryProgressInOrder() {
        let lock = NSLock()
        nonisolated(unsafe) var sequences: [UInt64] = []
        let bridge = ServerBridge(keyStore: EphemeralKeyStore(), onStatus: {}, onVaultStatus: { _ in },
                                  onVaultGone: { _ in },
                                  onRecoveryProgress: { _, _, sequence in lock.withLock { sequences.append(sequence) } })
        for n in 0..<3 { bridge.recoveryProgress(done: UInt32(n), total: 3) }
        XCTAssertEqual(lock.withLock { sequences }, [1, 2, 3])
    }

    func testRecoveryProgress() {
        var state = ServerRecoveryState()
        XCTAssertTrue(state.progress(done: 1, total: 4, sequence: 2))
        XCTAssertEqual(state.progress, VaultStore.RotationProgress(done: 1, total: 4))
        XCTAssertFalse(state.progress(done: 0, total: 4, sequence: 1), "an older update is ignored")
        XCTAssertEqual(state.progress?.done, 1)
        XCTAssertTrue(state.progress(done: 4, total: 4, sequence: 3))
        XCTAssertNil(state.progress, "a finished pass leaves no progress")
        state.progress(done: 0, total: 0)
        XCTAssertNil(state.progress, "a pass with no vaults shows nothing")
    }

    func testRefusedRegrantsOfVaultsNotHereAreKeptOnceUntilDismissed() {
        var state = ServerRecoveryState()
        state.regrantRefused(vaultId: "v1", message: "No.")
        state.regrantRefused(vaultId: "v1", message: "No.")
        state.regrantRefused(vaultId: "v2", message: "No.")
        XCTAssertEqual(state.regrantRefusals.map(\.vaultId), ["v1", "v2"])
        state.dismiss(state.regrantRefusals[0])
        XCTAssertEqual(state.regrantRefusals.map(\.vaultId), ["v2"])
        for n in 0..<(ServerRecoveryState.refusalLimit + 2) { state.regrantRefused(vaultId: "w\(n)", message: "No.") }
        XCTAssertEqual(state.regrantRefusals.count, ServerRecoveryState.refusalLimit)
        XCTAssertEqual(state.regrantRefusals.last?.vaultId, "w\(ServerRecoveryState.refusalLimit + 1)")
    }

    // MARK: Passphrase every N days

    func testThePassphraseIsDueOnlyWhenTheServerAsksAndTheTimeIsUp() {
        let now = Date(timeIntervalSince1970: 1_000_000)
        XCTAssertFalse(PassphraseSchedule.isDue(lastEntered: nil, everyDays: nil, now: now))
        XCTAssertFalse(PassphraseSchedule.isDue(lastEntered: nil, everyDays: 0, now: now))
        XCTAssertTrue(PassphraseSchedule.isDue(lastEntered: nil, everyDays: 7, now: now))
        XCTAssertFalse(PassphraseSchedule.isDue(lastEntered: now.addingTimeInterval(-6 * 86_400), everyDays: 7, now: now))
        XCTAssertTrue(PassphraseSchedule.isDue(lastEntered: now.addingTimeInterval(-7 * 86_400), everyDays: 7, now: now))
    }

    func testTheScheduleRemembersEachAccount() throws {
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "halo-test-\(UUID().uuidString)"))
        let schedule = PassphraseSchedule(defaults: defaults)
        let then = Date(timeIntervalSince1970: 5)
        schedule.record("u1", at: then)
        XCTAssertEqual(schedule.lastEntered("u1"), then)
        XCTAssertNil(schedule.lastEntered("u2"))
        schedule.forget("u1")
        XCTAssertNil(schedule.lastEntered("u1"))
    }

    /// At launch the server hasn't answered yet: the period kept from the last session counts.
    func testTheKeptPeriodCountsWhenTheServerHasntAnswered() throws {
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "halo-test-\(UUID().uuidString)"))
        let schedule = PassphraseSchedule(defaults: defaults)
        schedule.record("u1", at: .now.addingTimeInterval(-2 * 86_400))
        XCTAssertFalse(schedule.isDue("u1", everyDays: schedule.period("u1")))
        schedule.recordPeriod("u1", everyDays: 1)
        XCTAssertTrue(schedule.isDue("u1", everyDays: schedule.period("u1")))
        schedule.recordPeriod("u1", everyDays: nil)
        XCTAssertEqual(schedule.period("u1"), 0, "off")
        XCTAssertFalse(schedule.isDue("u1", everyDays: schedule.period("u1")))
    }

    // MARK: Against test-halo-server

    /// Sign in, key pair, a new server vault; then a relaunch resumes the account and opens
    /// the vault from its grant with one prompt; without the refresh token it asks to sign in.
    func testSignInCreateAVaultAndResumeOnRelaunch() async throws {
        try XCTSkipUnless(TestHaloServer.isRunning, "test-halo-server isn't running")
        let keys = EphemeralKeyStore()
        let root = URL(filePath: TestVault.freshDir())
        let first = AppStore(root: root, keyStore: keys, defaults: try Self.freshDefaults())
        await first.start()
        XCTAssertEqual(first.phase, .welcome)
        let server = try await TestHaloServer.signIn(first)
        XCTAssertTrue(server.keyPairUnlocked)
        XCTAssertEqual(server.host, "127.0.0.1")
        XCTAssertNotNil(keys.items[VaultKeyAccount.refreshToken(server.id)])
        XCTAssertEqual(keys.items[VaultKeyAccount.serverKey(server.id)]?.count, 64)

        let vault = try await first.createServerVault(server, name: "Team")
        XCTAssertTrue(vault.isServer)
        XCTAssertEqual(vault.serverAccountId, server.id)
        XCTAssertEqual(vault.phase, .unlocked)
        XCTAssertNotNil(vault.library)
        XCTAssertEqual(first.phase, .unlocked)
        XCTAssertNotNil(first.library)
        XCTAssertNil(keys.items[VaultKeyAccount.of(vault.id)], "a server vault opens from its grant")
        let listed = try await first.serverVaults(server)
        XCTAssertTrue(listed.contains { $0.entryId == vault.id })
        first.lock()
        XCTAssertFalse(server.keyPairUnlocked, "locking forgets the key pair")
        XCTAssertEqual(vault.phase, .locked)

        // A relaunch: a second store on the same root.
        let defaults = try Self.freshDefaults()
        let second = AppStore(root: root, keyStore: keys, defaults: defaults)
        XCTAssertEqual(second.servers.map(\.id), [server.id])
        // Passphrase every day, last entered two days ago: the prompt skips the key.
        second.passphrases.recordPeriod(server.id, everyDays: 1)
        second.passphrases.record(server.id, at: .now.addingTimeInterval(-2 * 86_400))
        XCTAssertFalse(second.serverItems(resuming: second.servers).contains(VaultKeyAccount.serverKey(server.id)))
        XCTAssertTrue(second.serverItems(resuming: second.servers).contains(VaultKeyAccount.refreshToken(server.id)))
        second.passphrases.forget(server.id)
        XCTAssertTrue(second.serverItems(resuming: []).contains(VaultKeyAccount.serverKey(server.id)))
        let before = keys.loads
        await second.start()
        XCTAssertEqual(keys.loads - before, 1, "one prompt")
        let resumed = try XCTUnwrap(second.servers.first)
        XCTAssertTrue(resumed.resumed)
        XCTAssertTrue(resumed.keyPairUnlocked)
        XCTAssertEqual(second.vault(vault.id)?.phase, .unlocked)
        XCTAssertEqual(second.phase, .unlocked)

        // Its own copy: the running second store saves rotated tokens into `keys`.
        let noToken = EphemeralKeyStore()
        noToken.items = keys.items
        noToken.delete(account: VaultKeyAccount.refreshToken(server.id))
        let third = AppStore(root: root, keyStore: noToken, defaults: try Self.freshDefaults())
        await third.start()
        let signedOut = try XCTUnwrap(third.servers.first)
        XCTAssertTrue(signedOut.needsSignIn)
        XCTAssertEqual(signedOut.status(ofVault: vault.id), .signedOut)
        let opened = await third.unlockWithPassphrase("unused", vault: vault.id)
        XCTAssertFalse(opened)
        XCTAssertEqual(third.message, "Sign in to \(signedOut.host) again.")

        // Simulate termination before remote revocation and Keychain cleanup.
        resumed.beginSignOut()
        XCTAssertNotNil(keys.items[resumed.refreshTokenAccount])
        let offline = AppStore(root: root, keyStore: keys, defaults: defaults)
        await offline.start()
        let retained = try XCTUnwrap(offline.servers.first)
        XCTAssertTrue(retained.needsSignIn)
        XCTAssertFalse(retained.resumed)
        XCTAssertFalse(offline.serverItems(resuming: []).contains(retained.privateKeyAccount))
    }
}

extension ServerStoreTests {
    static func freshDefaults() throws -> UserDefaults {
        try XCTUnwrap(UserDefaults(suiteName: "halo-test-\(UUID().uuidString)"))
    }
}

/// Values seen on the main actor.
@MainActor
private final class Seen: Sendable {
    var values: [String] = []
}

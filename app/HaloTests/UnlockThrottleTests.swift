import XCTest
@testable import Halo

final class UnlockThrottleTests: XCTestCase {
    private let start = Date(timeIntervalSince1970: 1_800_000_000)

    func testFiveFreeTriesThenLongerWaits() {
        var throttle = UnlockThrottle()
        for _ in 0..<4 { throttle.recordFailure(now: start) }
        XCTAssertNil(throttle.waitUntil(now: start), "four wrong tries don't wait")
        let waits: [TimeInterval] = [30, 60, 300, 900, 900]
        for wait in waits {
            throttle.recordFailure(now: start)
            XCTAssertEqual(throttle.waitUntil(now: start), start.addingTimeInterval(wait))
        }
    }

    func testTheWaitEnds() {
        var throttle = UnlockThrottle()
        for _ in 0..<5 { throttle.recordFailure(now: start) }
        XCTAssertNotNil(throttle.waitUntil(now: start.addingTimeInterval(29)))
        XCTAssertNil(throttle.waitUntil(now: start.addingTimeInterval(30)))
    }

    func testAClockSetBackRestartsTheWaitInsteadOfBlocking() {
        var throttle = UnlockThrottle()
        for _ in 0..<5 { throttle.recordFailure(now: start) }
        let dayEarlier = start.addingTimeInterval(-86_400)
        XCTAssertEqual(throttle.waitUntil(now: dayEarlier), dayEarlier.addingTimeInterval(30))
        XCTAssertNil(throttle.waitUntil(now: dayEarlier.addingTimeInterval(30)))
    }

    func testResetClearsTheCount() {
        var throttle = UnlockThrottle()
        for _ in 0..<7 { throttle.recordFailure(now: start) }
        throttle.reset()
        XCTAssertEqual(throttle, UnlockThrottle())
        XCTAssertNil(throttle.waitUntil(now: start))
    }

    func testWaitMessages() {
        XCTAssertEqual(UnlockThrottle.waitMessage(until: start.addingTimeInterval(30), now: start),
                       "Too many wrong tries. Try again in 30 seconds.")
        XCTAssertEqual(UnlockThrottle.waitMessage(until: start.addingTimeInterval(0.2), now: start),
                       "Too many wrong tries. Try again in 1 second.")
        XCTAssertEqual(UnlockThrottle.waitMessage(until: start.addingTimeInterval(60), now: start),
                       "Too many wrong tries. Try again in 1 minute.")
        XCTAssertEqual(UnlockThrottle.waitMessage(until: start.addingTimeInterval(241), now: start),
                       "Too many wrong tries. Try again in 5 minutes.")
    }

    func testSavedAndLoadedFromAFile() {
        let url = FileManager.default.temporaryDirectory.appending(path: "\(UUID().uuidString).json")
        var throttle = UnlockThrottle()
        for _ in 0..<6 { throttle.recordFailure(now: start) }
        throttle.save(to: url)
        XCTAssertEqual(UnlockThrottle.load(from: url), throttle)
        throttle.reset()
        throttle.save(to: url)
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path(percentEncoded: false)),
                       "a cleared count leaves no file")
        XCTAssertEqual(UnlockThrottle.load(from: url), UnlockThrottle())
    }
}

@MainActor
final class UnlockThrottleStoreTests: XCTestCase {
    private func lockedStore(root: URL) async -> AppStore {
        let store = AppStore(root: root, keyStore: NullKeyStore())
        await store.start()
        await store.createVault(passphrase: "pw")
        store.confirmRecoveryKeySaved()
        store.lock()
        return store
    }

    func testAfterFiveWrongTriesEvenTheRightPassphraseWaits() async throws {
        let root = URL(filePath: TestVault.freshDir())
        let store = await lockedStore(root: root)
        for attempt in 1...5 {
            let ok = await store.unlockWithPassphrase("wrong")
            XCTAssertFalse(ok)
            if attempt < 5 { XCTAssertFalse(store.message?.contains("Try again in") ?? false) }
        }
        XCTAssertEqual(store.message, "That didn't unlock the vault. Too many wrong tries. Try again in 30 seconds.")
        let right = await store.unlockWithPassphrase("pw")
        XCTAssertFalse(right, "the wait holds even for the right passphrase")
        XCTAssertEqual(store.phase, .locked)
        XCTAssertTrue(store.message?.hasPrefix("Too many wrong tries.") ?? false)

        // Quitting and opening Halo again doesn't clear the count.
        let relaunched = AppStore(root: root, keyStore: NullKeyStore())
        await relaunched.start()
        let afterRelaunch = await relaunched.unlockWithPassphrase("pw")
        XCTAssertFalse(afterRelaunch)
        XCTAssertTrue(relaunched.message?.hasPrefix("Too many wrong tries.") ?? false)
    }

    func testARightPassphraseClearsTheCount() async throws {
        let root = URL(filePath: TestVault.freshDir())
        let store = await lockedStore(root: root)
        for _ in 1...4 { _ = await store.unlockWithPassphrase("wrong") }
        let ok = await store.unlockWithPassphrase("pw")
        XCTAssertTrue(ok)
        XCTAssertEqual(UnlockThrottle.load(from: root.appending(path: UnlockThrottle.fileName)), UnlockThrottle())
        store.lock()
        for _ in 1...4 { _ = await store.unlockWithPassphrase("wrong") }
        let again = await store.unlockWithPassphrase("pw")
        XCTAssertTrue(again, "four more wrong tries are free again")
    }

    func testRecoveryKeyTyposDontCount() async throws {
        let store = await lockedStore(root: URL(filePath: TestVault.freshDir()))
        for _ in 1...6 { _ = await store.unlockWithRecovery("AAAAA-AAAAA-AAAAA-AAAAA-AAAAA-AAAA") }
        let ok = await store.unlockWithPassphrase("pw")
        XCTAssertTrue(ok, "typos and malformed keys aren't guesses")
    }
}

import XCTest
@testable import Halo

@MainActor
final class AutoLockTests: XCTestCase {
    func testLocksOnlyAfterTimeout() {
        var now = Date(timeIntervalSince1970: 1_000)
        let defaults = UserDefaults(suiteName: UUID().uuidString)!
        let auto = AutoLock(defaults: defaults, now: { now })
        XCTAssertEqual(auto.timeoutSeconds, 300)
        auto.didLeave()
        now += 299
        XCTAssertFalse(auto.shouldLockOnReturn())
        auto.didLeave()
        now += 301
        XCTAssertTrue(auto.shouldLockOnReturn())
        XCTAssertFalse(auto.shouldLockOnReturn(), "a return without leaving never locks")
    }

    func testNeverAndImmediately() {
        var now = Date(timeIntervalSince1970: 0)
        let defaults = UserDefaults(suiteName: UUID().uuidString)!
        let auto = AutoLock(defaults: defaults, now: { now })
        auto.timeoutSeconds = AutoLock.never
        auto.didLeave(); now += 10_000
        XCTAssertFalse(auto.shouldLockOnReturn())
        auto.timeoutSeconds = 0
        auto.didLeave()
        XCTAssertTrue(auto.shouldLockOnReturn())
    }
}

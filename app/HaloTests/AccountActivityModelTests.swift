import XCTest
@testable import Halo

final class FakeActivitySource: ActivitySource, @unchecked Sendable {
    private let lock = NSLock()
    private var _befores: [UInt64?] = []
    var pages: [ActivityPage] = []
    var failing: HaloError?

    var befores: [UInt64?] { lock.withLock { _befores } }

    func accountActivity(before: UInt64?) throws -> ActivityPage {
        try lock.withLock {
            _befores.append(before)
            if let failing { throw failing }
            return pages.removeFirst()
        }
    }
}

@MainActor
final class AccountActivityModelTests: XCTestCase {
    private func item(_ text: String) -> ActivityItem {
        ActivityItem(time: 1_700_000_000, text: text, deviceName: "Mac", ip: nil)
    }

    func testPagingAppendsAndStopsWhenNextIsNil() async {
        let source = FakeActivitySource()
        source.pages = [ActivityPage(items: [item("a"), item("b")], next: 42),
                        ActivityPage(items: [item("c")], next: nil)]
        let model = AccountActivityModel(source: source)
        XCTAssertFalse(model.loaded)
        await model.reload()
        XCTAssertEqual(model.items.map(\.text), ["a", "b"])
        XCTAssertTrue(model.canLoadMore)
        await model.loadMore()
        XCTAssertEqual(model.items.map(\.text), ["a", "b", "c"])
        XCTAssertFalse(model.canLoadMore)
        await model.loadMore()
        XCTAssertEqual(source.befores, [nil, 42], "no third call once next is nil")
    }

    func testEmptyStateAndReloadReplaces() async {
        let source = FakeActivitySource()
        source.pages = [ActivityPage(items: [], next: nil), ActivityPage(items: [item("x")], next: nil)]
        let model = AccountActivityModel(source: source)
        await model.reload()
        XCTAssertTrue(model.isEmpty)
        await model.reload()
        XCTAssertEqual(model.items.map(\.text), ["x"])
        XCTAssertFalse(model.isEmpty)
    }

    func testErrorsSurfaceThroughPresentableMessage() async {
        let source = FakeActivitySource()
        source.failing = HaloError.Failed(kind: .serverUnreachable, message: "No connection.", retryable: true)
        let model = AccountActivityModel(source: source)
        await model.reload()
        XCTAssertEqual(model.error, presentableMessage(HaloError.Failed(kind: .serverUnreachable, message: "No connection.", retryable: true)))
        XCTAssertTrue(model.items.isEmpty)
        XCTAssertFalse(model.isEmpty)
    }
}

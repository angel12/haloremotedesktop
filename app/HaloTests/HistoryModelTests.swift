import XCTest
@testable import Halo

@MainActor
final class HistoryModelTests: XCTestCase {
    private func item(_ seq: UInt64, _ text: String, kind: HistoryKind = .added) -> HistoryItem {
        HistoryItem(seq: seq, time: Int64(1_800_000_000 + seq), text: text, kind: kind)
    }

    func testHistoryListsItemsNewestFirstWithDates() async {
        let fake = FakeMembers()
        fake.historyItems = [item(3, "ada turned on recovery by admins", kind: .recoveryOn),
                             item(2, "ada added bob as Viewer"),
                             item(1, "ada created the vault", kind: .created)]
        let history = HistoryModel(members: fake)
        XCTAssertFalse(history.loaded)
        await history.reload()
        XCTAssertTrue(history.loaded)
        XCTAssertEqual(history.items.map(\.text), ["ada turned on recovery by admins", "ada added bob as Viewer",
                                                   "ada created the vault"])
        XCTAssertEqual(fake.calls, ["history"])
        XCTAssertEqual(HistoryModel.date(of: history.items[0]), Date(timeIntervalSince1970: 1_800_000_003))
        XCTAssertFalse(history.isEmpty)
    }

    func testOutOfOrderAnswersAreShownNewestFirst() async {
        let fake = FakeMembers()
        fake.historyItems = [item(1, "first"), item(3, "third"), item(2, "second")]
        let history = HistoryModel(members: fake)
        await history.reload()
        XCTAssertEqual(history.items.map(\.text), ["third", "second", "first"])
    }

    func testAnEmptyHistoryAndAFailure() async {
        let fake = FakeMembers()
        let history = HistoryModel(members: fake)
        await history.reload()
        XCTAssertTrue(history.isEmpty)
        fake.failing = HaloError.Failed(kind: .serverUnreachable, message: "No connection.", retryable: true)
        await history.reload()
        XCTAssertEqual(history.error, "No connection.")
        XCTAssertFalse(history.isEmpty, "a failure is not an empty history")
    }
}

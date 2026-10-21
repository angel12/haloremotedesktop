import XCTest
@testable import Halo

final class SmokeTests: XCTestCase {
    func testCoreOpensAnEmptyFolder() throws {
        let dir = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        let core = try HaloCore.open(dataDir: dir.path(percentEncoded: false))
        XCTAssertEqual(core.state(), .noVault)
    }
}

import XCTest
@testable import Halo

final class CredentialSubmissionTests: XCTestCase {
    func testRequiredAndOptionalNames() {
        for required in [true, false] {
            for name in ["", " \n\t", " user "] {
                XCTAssertFalse(CredentialSubmission.canSubmit(username: name, secret: "", needsUsername: required))
                XCTAssertEqual(CredentialSubmission.canSubmit(username: name, secret: "secret", needsUsername: required),
                               !required || name == " user ")
            }
        }
        XCTAssertEqual(CredentialSubmission.normalizedUsername(" user \n"), "user")
    }
}

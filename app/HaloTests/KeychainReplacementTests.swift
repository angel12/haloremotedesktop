import Security
import XCTest
@testable import Halo

final class KeychainReplacementTests: XCTestCase {
    func testLockedItemIsNeverReplacedByAnAdd() {
        XCTAssertThrowsError(try KeychainVault.save(key: Data([1]), account: "test", update: { _, _ in
            errSecInteractionNotAllowed
        }, add: { _ in
            XCTFail("A failed update must preserve the previous item")
            return errSecSuccess
        })) { error in
            XCTAssertEqual((error as? KeychainError)?.status, errSecInteractionNotAllowed)
        }
    }

    func testBackgroundRotationPreservesTokenOnInsertionFailure() {
        let name = VaultKeyAccount.refreshToken("test")
        XCTAssertThrowsError(try KeychainVault.save(key: Data([2]), account: name, update: { _, _ in
            XCTFail("A background rotation must not update a protected item")
            return errSecInteractionNotAllowed
        }, remove: { query in
            XCTAssertNotEqual((query as NSDictionary)[kSecAttrAccount] as? String, name)
            return errSecItemNotFound
        }, add: { query in
            (query as NSDictionary)[kSecAttrAccount] as? String == name ? errSecDuplicateItem : errSecNotAvailable
        })) { error in
            XCTAssertEqual((error as? KeychainError)?.status, errSecNotAvailable)
        }
    }

    func testExistingKeyIsUpdatedInPlace() throws {
        let key = Data([2])
        try KeychainVault.save(key: key, account: "test", update: { query, changes in
            XCTAssertEqual((query as NSDictionary)[kSecAttrAccount] as? String, "test")
            XCTAssertEqual((changes as NSDictionary)[kSecValueData] as? Data, key)
            return errSecSuccess
        }, add: { _ in
            XCTFail("Unexpected insertion")
            return errSecDuplicateItem
        })
    }

    func testOnlyMissingItemsAreAddedWithAccessControl() throws {
        var added = false
        try KeychainVault.save(key: Data([3]), account: "test", update: { _, _ in
            errSecItemNotFound
        }, add: { query in
            added = true
            XCTAssertNotNil((query as NSDictionary)[kSecAttrAccessControl])
            return errSecSuccess
        })
        XCTAssertTrue(added)
    }
}

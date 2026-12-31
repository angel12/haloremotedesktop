import Security
import XCTest
@testable import Halo

final class KeychainReplacementTests: XCTestCase {
    func testInterruptedReplacementKeepsNewestValueAcrossWraparound() throws {
        for account in [VaultKeyAccount.of("test"), VaultKeyAccount.serverKey("test"),
                        VaultKeyAccount.refreshToken("test")] {
            var items = [account: Data([0])]
            func current() -> String? {
                KeychainVault.currentSlot(account, exists: { items[$0] != nil })
            }
            for value in 1...4 {
                let old = try XCTUnwrap(current())
                let key = Data([UInt8(value)])
                // Simulate a crash after insertion by failing the old item's deletion.
                try KeychainVault.save(key: key, account: account,
                    exists: { items[$0] != nil }, remove: { query in
                        let name = (query as NSDictionary)[kSecAttrAccount] as! String
                        if name == old { return errSecNotAvailable }
                        items[name] = nil
                        return errSecSuccess
                    }, add: { query in
                        let item = query as NSDictionary
                        let name = item[kSecAttrAccount] as! String
                        XCTAssertNil(items[name])
                        XCTAssertNotNil(item[kSecAttrAccessControl])
                        items[name] = item[kSecValueData] as? Data
                        return errSecSuccess
                    })
                XCTAssertEqual(items.count, 2)
                XCTAssertEqual(items[try XCTUnwrap(current())], key)
            }
        }
    }

    func testFailedDeletionAfterWraparoundCannotExposeStaleItem() {
        let name = VaultKeyAccount.refreshToken("test")
        var items: Set = [name, name + ".third"]
        XCTAssertThrowsError(try KeychainVault.delete(account: name,
            exists: { items.contains($0) }, remove: { query in
                let slot = (query as NSDictionary)[kSecAttrAccount] as! String
                if slot == name + ".third" { return errSecNotAvailable }
                items.remove(slot)
                return errSecSuccess
            }))
        XCTAssertEqual(KeychainVault.currentSlot(name, exists: items.contains), name)
    }

    func testFailedInsertionKeepsCurrentItem() {
        let name = VaultKeyAccount.refreshToken("test")
        XCTAssertThrowsError(try KeychainVault.save(key: Data([2]), account: name,
            exists: { $0 == name }, remove: { query in
                XCTAssertNotEqual((query as NSDictionary)[kSecAttrAccount] as? String, name)
                return errSecItemNotFound
            }, add: { _ in errSecNotAvailable })) { error in
                XCTAssertEqual((error as? KeychainError)?.status, errSecNotAvailable)
            }
    }
}

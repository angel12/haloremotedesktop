import XCTest
@testable import Halo

final class CredentialFormTests: XCTestCase {
    func testCreatingNeedsASecret() {
        XCTAssertEqual(CredentialSecretForm(kind: .password).validate(), .invalid("Enter a password."))
        XCTAssertEqual(CredentialSecretForm(kind: .sshKey).validate(), .invalid("Paste or import a private key."))
        XCTAssertEqual(CredentialSecretForm(kind: .password, password: "pw").validate(),
                       .ok(.password(password: "pw")))
        XCTAssertEqual(CredentialSecretForm(kind: .sshKey, privateKey: "KEY", keyPassphrase: "p").validate(),
                       .ok(.sshKey(privateKey: "KEY", passphrase: "p")))
    }

    func testEditingWithBlankSecretKeepsTheStoredOne() {
        XCTAssertEqual(CredentialSecretForm(kind: .password, existingKind: .password).validate(), .ok(nil))
        XCTAssertEqual(CredentialSecretForm(kind: .sshKey, existingKind: .sshKey).validate(), .ok(nil))
    }

    func testChangingTheTypeNeedsANewSecret() {
        XCTAssertEqual(CredentialSecretForm(kind: .sshKey, existingKind: .password).validate(),
                       .invalid("Enter a new password or key to change the type."))
        XCTAssertEqual(CredentialSecretForm(kind: .password, existingKind: .sshKey).validate(),
                       .invalid("Enter a new password or key to change the type."))
        XCTAssertEqual(CredentialSecretForm(kind: .password, password: "pw", existingKind: .sshKey).validate(),
                       .ok(.password(password: "pw")))
    }

    func testNewKeyPassphraseNeedsTheKey() {
        XCTAssertEqual(CredentialSecretForm(kind: .sshKey, keyPassphrase: "p", existingKind: .sshKey).validate(),
                       .invalid("Enter the key to change its passphrase."))
    }

    func testTypeChangeHidesTheKeepHint() {
        XCTAssertTrue(CredentialSecretForm(kind: .password, existingKind: .password).keepsStoredSecret)
        XCTAssertFalse(CredentialSecretForm(kind: .sshKey, existingKind: .password).keepsStoredSecret)
        XCTAssertFalse(CredentialSecretForm(kind: .password).keepsStoredSecret)
    }
}

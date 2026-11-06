import XCTest
@testable import Halo

final class CredentialFormTests: XCTestCase {
    /// A password a Proxmox connection uses is an old token, and its editor suggests the token type.
    func testACredentialUsedByProxmoxHoldsAToken() {
        func row(_ tags: [ProtocolTag]) -> NodeRow {
            NodeRow(id: "n", parentId: nil, kind: .host, name: "pve", icon: nil, color: nil, address: "pve",
                    protocols: tags,
                    endpoints: tags.map { EndpointRow(id: "\($0)", protocol: $0, label: nil, isDefault: false) },
                    hasChildren: false, favorite: false, deleted: false)
        }
        XCTAssertTrue(CredentialEditor.holdsToken(usedBy: [row([.ssh]), row([.ssh, .proxmox])]))
        XCTAssertFalse(CredentialEditor.holdsToken(usedBy: [row([.ssh, .rdp])]))
        XCTAssertFalse(CredentialEditor.holdsToken(usedBy: []))
    }

    /// The setup help names the three privileges a token needs (spec §8).
    func testTheTokenHelpNamesThePrivileges() {
        let help = ProxmoxHelp.steps.joined(separator: " ")
        for privilege in ["VM.Console", "VM.Audit", "VM.PowerMgmt", "Datacenter → Permissions → API Tokens",
                          "user@realm!name"] {
            XCTAssertTrue(help.contains(privilege), privilege)
        }
    }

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

    func testAnApiTokenNeedsItsSecret() {
        XCTAssertEqual(CredentialSecretForm(kind: .apiToken).validate(), .invalid("Enter the token secret."))
        XCTAssertEqual(CredentialSecretForm(kind: .apiToken, password: "s").validate(),
                       .ok(.apiToken(secret: "s")))
        XCTAssertEqual(CredentialSecretForm(kind: .apiToken, existingKind: .apiToken).validate(), .ok(nil))
    }

    /// A password becomes a token (and back) keeping its secret; a key can't.
    func testAPasswordAndATokenSwitchKeepingTheSecret() {
        XCTAssertEqual(CredentialSecretForm(kind: .apiToken, existingKind: .password).validate(), .ok(nil))
        XCTAssertTrue(CredentialSecretForm(kind: .apiToken, existingKind: .password).keepsStoredSecret)
        XCTAssertEqual(CredentialSecretForm(kind: .password, existingKind: .apiToken).validate(), .ok(nil))
        XCTAssertEqual(CredentialSecretForm(kind: .apiToken, existingKind: .sshKey).validate(),
                       .invalid("Enter a new password or key to change the type."))
    }

    /// Proxmox connections list only tokens; the others never list one.
    func testThePickerOffersTheTypesAProtocolTakes() {
        XCTAssertTrue(CredentialPicker.fits(.apiToken, protocol: .proxmox))
        XCTAssertFalse(CredentialPicker.fits(.password, protocol: .proxmox))
        XCTAssertFalse(CredentialPicker.fits(.apiToken, protocol: .ssh))
        XCTAssertTrue(CredentialPicker.fits(.sshKey, protocol: .ssh))
        XCTAssertTrue(CredentialPicker.fits(.password, protocol: .rdp))
        XCTAssertTrue(CredentialPicker.fits(.apiToken, protocol: nil))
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

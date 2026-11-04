import XCTest
@testable import Halo

final class CredentialFormTests: XCTestCase {
    /// A credential a Proxmox connection uses holds an API token, and its editor says so.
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

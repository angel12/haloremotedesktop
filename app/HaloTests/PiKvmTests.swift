import XCTest
@testable import Halo

/// GL.iNet / PiKVM tabs (spec §7).
@MainActor
final class PiKvmTests: XCTestCase {
    private func kvmTab() -> SessionTab {
        SessionTab(hostId: "h", endpointId: "e", hostName: "kvm", graphical: .piKvm, settings: .standard)
    }

    func testAKvmIsOfferedAndItsTabStartsWithTheKvmsCapabilities() {
        XCTAssertTrue(ProtocolTag.all.contains(.piKvm), "offered in New Computer and Add Connection")
        let tab = kvmTab()
        XCTAssertEqual(tab.capabilities, .kvm)
        XCTAssertEqual(tab.graphics?.capabilities, .kvm)
        XCTAssertTrue(tab.usesCertificates)
        XCTAssertTrue(tab.explainsUnsupported)
        let vnc = SessionTab(hostId: "h", endpointId: "v", hostName: "mac", graphical: .vnc, settings: .standard)
        XCTAssertEqual(vnc.capabilities, .desktop)
        XCTAssertEqual(vnc.graphics?.capabilities, .desktop)
        XCTAssertFalse(vnc.explainsUnsupported)
        XCTAssertEqual(GraphicalCapabilities.expected(for: .proxmox), .desktop)
    }

    func testTheCertificatePromptSaysKvm() {
        var details = CertificateDetails(
            host: "10.99.1.149", port: 443, sha256: "AB:CD", subject: "CN=glkvm", issuer: "CN=glkvm",
            notBeforeMs: 0, notAfterMs: 0, trustedBySystem: false, nameMatches: false, kind: .new)
        details.server = CertificateServer(for: .piKvm)
        let wording = details.wording(now: Date(timeIntervalSince1970: 0))
        XCTAssertEqual(wording.title, "Trust This KVM?")
        XCTAssertEqual(wording.headline, "Halo hasn't seen this KVM's certificate before.")
        XCTAssertEqual(wording.server, "10.99.1.149", "443 is the KVM's usual port")
        XCTAssertEqual(wording.name, "It's issued to glkvm, not 10.99.1.149. A KVM names its own certificate "
                       + "after itself, so this is usual.")
        XCTAssertEqual(CertificateServer(for: .rdp), .windows)
        XCTAssertEqual(CertificateServer(for: .proxmox), .proxmox)
        details.server = .proxmox
        XCTAssertEqual(details.wording(now: Date(timeIntervalSince1970: 0)).title, "Trust This Server?")
    }

    func testAKvmsUnsupportedSentenceStandsAlone() {
        let noH264 = CloseReason.unsupported(what: "This KVM doesn't offer H.264 video.")
        XCTAssertEqual(noH264.message(host: "kvm", explainsUnsupported: true), "This KVM doesn't offer H.264 video.")
        XCTAssertEqual(noH264.message(host: "kvm"),
                       "kvm needs something Halo doesn't support yet: This KVM doesn't offer H.264 video.")
    }
}

#if os(macOS)
import AppKit
import XCTest
@testable import Halo

final class RemoteAppTrustTests: XCTestCase {
    @MainActor
    func testChangedCertificateRequiresExplicitTrust() {
        let details = CertificateDetails(
            host: "pc.local", port: 3389, sha256: "AB:CD", subject: "CN=PC", issuer: "CN=PC",
            notBeforeMs: 1_792_454_400_000, notAfterMs: 1_803_859_200_000,
            trustedBySystem: true, nameMatches: true,
            kind: .changed(oldSha256: "EF:01", oldNotAfterMs: 1_792_454_400_000))
        let accepted = RemoteAppSession.askTrust(details) { alert in
            XCTAssertEqual(alert.alertStyle, .critical)
            XCTAssertTrue(alert.informativeText.contains("SHA-256: AB:CD"))
            XCTAssertTrue(alert.informativeText.contains("Previous SHA-256: EF:01"))
            XCTAssertTrue(alert.informativeText.contains("Previous expiry: "))
            XCTAssertEqual(alert.buttons.map(\.title), ["Cancel", "Trust"])
            XCTAssertEqual(alert.buttons.map(\.keyEquivalent), ["\r", ""])
            return .alertFirstButtonReturn
        }
        XCTAssertFalse(accepted)
        XCTAssertTrue(RemoteAppSession.askTrust(details) { _ in .alertSecondButtonReturn })
    }
}
#endif

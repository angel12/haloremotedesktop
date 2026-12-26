import os
import XCTest
@testable import Halo

final class DiagnosticsLogTests: XCTestCase {
    func testAddressesAreRemoved() {
        let cases: [(String, String)] = [
            ("connecting to 192.168.1.20", "connecting to <address>"),
            ("refused by 10.0.0.2:3389", "refused by <address>"),
            ("host fe80::1 and 2001:db8::8a2e:370:7334", "host <address> and <address>"),
            ("full 2001:0db8:85a3:0000:0000:8a2e:0370:7334 here", "full <address> here"),
            ("loopback ::1", "loopback <address>"),
            ("compressed ::2 and ::abcd:1", "compressed <address> and <address>"),
            ("[::1:2:3:4:5:6:7] or ::", "[<address>] or <address>"),
            ("Halo.example.com and Swift.private.local", "<address> and <address>"),
            ("Halo.NetworkKind.refused.example.com:443", "<address>"),
            ("opened nas.local", "opened <address>"),
            ("cert for rdp.example.com:443 changed", "cert for <address> changed"),
        ]
        for (line, redacted) in cases {
            XCTAssertEqual(DiagnosticsLog.redact(line), redacted, line)
        }
    }

    func testMappedAddressDoesNotLeaveIPv4Octets() {
        XCTAssertFalse(DiagnosticsLog.redact("::ffff:192.168.1.20").contains("168.1.20"))
    }

    func testCloseDiagnosticsOmitServerText() {
        XCTAssertEqual(CloseReason.authFailed(message: "private").diagnosticName, "authFailed")
        XCTAssertEqual(CloseReason.remoteClosed(exitStatus: nil, message: "private").diagnosticName, "remoteClosed")
    }

    func testOrdinaryTextIsKept() {
        let kept = [
            "reconnected 10:15:00",
            "Halo 1.0.0 (745)",
            "closed, network(kind: Halo.NetworkKind.refused)",
            "reconnecting(attempt: 2, nextRetrySecs: 4)",
            "8F1C2D3E-1111-2222-3333-444455556666 vnc: connected",
        ]
        for line in kept {
            XCTAssertEqual(DiagnosticsLog.redact(line), line)
        }
    }

    /// This launch's Halo lines are read back with their category and level, and
    /// addresses in them are removed.
    func testRecentLinesReadThisLaunchsLog() {
        let log = Logger(subsystem: DiagnosticsLog.subsystem, category: "tests")
        let marker = UUID().uuidString
        log.notice("diagnostics test \(marker, privacy: .public) via 172.20.0.5 to \("pc.local", privacy: .private)")
        let lines = DiagnosticsLog.recentLines()
        guard let line = lines.last(where: { $0.contains(marker) }) else {
            return XCTFail("the test's line wasn't read back: \(lines.suffix(3))")
        }
        // A private value may read back as "<private>" or, in a process reading its own
        // log, in clear; either way the address is gone.
        XCTAssertTrue(line.contains("[tests] notice: diagnostics test \(marker) via <address> to <"), line)
        XCTAssertTrue(line.hasSuffix("<address>") || line.hasSuffix("<private>"), line)
        XCTAssertFalse(line.contains("172.20.0.5"))
        XCTAssertFalse(line.contains("pc.local"))
        XCTAssertLessThanOrEqual(DiagnosticsLog.recentLines(limit: 1).count, 1)
    }
}

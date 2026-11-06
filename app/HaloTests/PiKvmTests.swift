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

    func testTheSignalFollowsTheEventsAndANewSessionStartsWithIt() {
        let tab = kvmTab()
        XCTAssertTrue(tab.videoSignal)
        tab.apply(.videoSignal(online: false))
        XCTAssertFalse(tab.videoSignal)
        tab.apply(.videoSignal(online: true))
        XCTAssertTrue(tab.videoSignal)
        tab.apply(.videoSignal(online: false))
        tab.apply(.closed(reason: .network(kind: .lost)))
        XCTAssertTrue(tab.videoSignal, "a closed tab shows its closed overlay, not the lost signal")
    }

    func testTypeClipboardChecksLengthAndUntypableCharacters() {
        let none: (String) -> [String] = { _ in [] }
        XCTAssertEqual(TypeClipboard.check("", untypable: none), .nothing)
        XCTAssertEqual(TypeClipboard.check("hello", untypable: none), .ready)
        XCTAssertEqual(TypeClipboard.check(String(repeating: "a", count: 1024), untypable: none), .ready)
        XCTAssertEqual(TypeClipboard.check(String(repeating: "a", count: TypeClipboard.maxBytes + 1)), .tooLarge)
        guard case .confirm(let long) = TypeClipboard.check(String(repeating: "a", count: 1025), untypable: none) else {
            return XCTFail("long text asks first")
        }
        XCTAssertEqual(long.title, "Type 1025 Characters?")
        XCTAssertEqual(long.message, "Halo types the clipboard as key presses, so this takes a while. "
                       + "Keep the computer's window in front until it's done.")
        guard case .confirm(let skips) = TypeClipboard.check("café") else {
            return XCTFail("Rust says é can't be typed")
        }
        XCTAssertEqual(skips.title, "Skip Some Characters?")
        XCTAssertEqual(skips.message, "The KVM can't type \u{201C}é\u{201D}, so Halo will skip it.")
        XCTAssertEqual(TypeClipboard.check("line one\nline\ttwo"), .ready, "line breaks and tabs are typed")
    }

    func testListsNameUpToFiveCharacters() {
        XCTAssertEqual(TypeClipboard.list(["é"]), "\u{201C}é\u{201D}")
        XCTAssertEqual(TypeClipboard.list(["é", "ü"]), "\u{201C}é\u{201D} and \u{201C}ü\u{201D}")
        XCTAssertEqual(TypeClipboard.list(["a", "b", "c"]),
                       "\u{201C}a\u{201D}, \u{201C}b\u{201D} and \u{201C}c\u{201D}")
        XCTAssertEqual(TypeClipboard.list(["1", "2", "3", "4", "5", "6", "7"]),
                       "\u{201C}1\u{201D}, \u{201C}2\u{201D}, \u{201C}3\u{201D}, \u{201C}4\u{201D}, "
                       + "\u{201C}5\u{201D} and 2 more")
    }

    func testTheTabTypesAtOnceOrAfterTheQuestion() throws {
        let tab = kvmTab()
        var typed: [InputEvent] = []
        tab.graphics?.onInput = { typed.append($0) }
        tab.typeClipboard("")
        XCTAssertTrue(typed.isEmpty)
        tab.typeClipboard("hello")
        XCTAssertEqual(typed, [.text(text: "hello")])
        tab.typeClipboard("café")
        XCTAssertEqual(typed.count, 1, "asks first")
        XCTAssertEqual(tab.pendingType?.question.title, "Skip Some Characters?")
        tab.pendingType = nil // Cancel
        XCTAssertEqual(typed.count, 1)
        tab.typeClipboard("café")
        tab.type(try XCTUnwrap(tab.pendingType))
        XCTAssertNil(tab.pendingType)
        XCTAssertEqual(typed.last, .text(text: "café"))
        tab.typeClipboard(String(repeating: "a", count: TypeClipboard.maxBytes + 1))
        XCTAssertEqual(tab.notice, TypeClipboard.tooLargeNotice)
        XCTAssertEqual(typed.count, 2)
    }

    func testTheHelpCoversTheLoginTwoFactorCodesAndTheCertificate() {
        XCTAssertEqual(PiKvmHelp.title, "Signing In to a KVM")
        let text = PiKvmHelp.steps.joined(separator: " ")
        XCTAssertTrue(text.contains("web page"), text)
        XCTAssertTrue(text.contains("two-factor"), text)
        XCTAssertTrue(text.contains("certificate"), text)
    }
}

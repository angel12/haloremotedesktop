import XCTest
@testable import Halo

final class SessionModelTests: XCTestCase {
    func testPhasesFromSessionStates() {
        XCTAssertEqual(TabPhase(.connecting), .connecting)
        XCTAssertEqual(TabPhase(.authenticating), .authenticating)
        XCTAssertEqual(TabPhase(.connected), .connected)
        XCTAssertEqual(TabPhase(.reconnecting(attempt: 2, nextRetrySecs: 4)),
                       .reconnecting(attempt: 2, nextRetrySecs: 4))
    }

    func testStatusDotsAndLiveness() {
        XCTAssertEqual(TabPhase.connected.dot, .green)
        XCTAssertEqual(TabPhase.connecting.dot, .amber)
        XCTAssertEqual(TabPhase.reconnecting(attempt: 1, nextRetrySecs: 1).dot, .amber)
        XCTAssertEqual(TabPhase.closed(.authFailed(message: nil)).dot, .red)
        XCTAssertEqual(TabPhase.unavailable("x").dot, .red)
        XCTAssertEqual(TabPhase.notConnected.dot, .grey)
        XCTAssertTrue(TabPhase.authenticating.isLive)
        XCTAssertFalse(TabPhase.closed(.userClosed).isLive)
        XCTAssertFalse(TabPhase.notConnected.isLive)
    }

    func testCloseMessagesAndEditOffers() {
        XCTAssertEqual(CloseReason.network(kind: .dns).message(host: "db01"), "Couldn't find db01.")
        XCTAssertEqual(CloseReason.network(kind: .refused).message(host: "db01"), "db01 refused the connection.")
        XCTAssertEqual(CloseReason.network(kind: .timeout).message(host: "db01"), "db01 didn't respond.")
        XCTAssertEqual(CloseReason.network(kind: .lost).message(host: "db01"), "The connection to db01 was lost.")
        XCTAssertEqual(CloseReason.authFailed(message: nil).message(host: "db01"), "Sign-in to db01 failed.")
        XCTAssertEqual(CloseReason.authFailed(message: "too many viewers").message(host: "db01"),
                       "Sign-in to db01 failed: too many viewers")
        XCTAssertEqual(CloseReason.remoteClosed(exitStatus: 0, message: nil).message(host: "db01"), "Session ended.")
        XCTAssertEqual(CloseReason.remoteClosed(exitStatus: 3, message: nil).message(host: "db01"),
                       "Session ended (exit status 3).")
        XCTAssertEqual(CloseReason.remoteClosed(exitStatus: nil, message: "You signed out of Windows.")
            .message(host: "pc01"), "You signed out of Windows.")
        XCTAssertTrue(CloseReason.network(kind: .refused).offersEdit())
        XCTAssertFalse(CloseReason.network(kind: .lost).offersEdit())
        XCTAssertTrue(CloseReason.authFailed(message: nil).offersEdit())
        XCTAssertFalse(CloseReason.hostKeyChanged.offersEdit())
    }

    /// Proxmox's internal errors are sentences for the user; elsewhere they stay hidden.
    func testProxmoxExplainsItsInternalErrors() {
        let noGuest = CloseReason.internal(message: "No guest 104 on pve2.")
        XCTAssertEqual(noGuest.message(host: "pve", explained: true), "No guest 104 on pve2.")
        XCTAssertEqual(noGuest.message(host: "pve"), "Something went wrong in Halo.")
        XCTAssertEqual(CloseReason.internal(message: "").message(host: "pve", explained: true),
                       "Something went wrong in Halo.")
        XCTAssertTrue(noGuest.offersEdit(explained: true), "the guest is in the connection's settings")
        XCTAssertFalse(noGuest.offersEdit())
    }

    func testExtraKeyBytesFollowTheCursorMode() {
        XCTAssertEqual(ExtraKey.up.bytes(applicationCursor: false), [0x1b, 0x5b, 0x41])
        XCTAssertEqual(ExtraKey.up.bytes(applicationCursor: true), [0x1b, 0x4f, 0x41])
        XCTAssertEqual(ExtraKey.left.bytes(applicationCursor: false), [0x1b, 0x5b, 0x44])
        XCTAssertEqual(ExtraKey.home.bytes(applicationCursor: true), [0x1b, 0x4f, 0x48])
        XCTAssertEqual(ExtraKey.esc.bytes(applicationCursor: false), [0x1b])
        XCTAssertEqual(ExtraKey.tab.bytes(applicationCursor: false), [0x09])
        XCTAssertEqual(ExtraKey.f1.bytes(applicationCursor: false), Array("\u{1b}OP".utf8))
        XCTAssertEqual(ExtraKey.f5.bytes(applicationCursor: false), Array("\u{1b}[15~".utf8))
        XCTAssertEqual(ExtraKey.f12.bytes(applicationCursor: false), Array("\u{1b}[24~".utf8))
        XCTAssertEqual(ExtraKey.pageDown.bytes(applicationCursor: true), Array("\u{1b}[6~".utf8))
        XCTAssertEqual(ExtraKey.pipe.bytes(applicationCursor: false), Array("|".utf8))
        XCTAssertEqual(ExtraKey.secondPage.count, 16)
    }

    func testStickyModifiers() {
        XCTAssertEqual(StickyState.off.next, .latched)
        XCTAssertEqual(StickyState.latched.next, .locked)
        XCTAssertEqual(StickyState.locked.next, .off)
        XCTAssertEqual(StickyState.latched.afterKey, .off)
        XCTAssertEqual(StickyState.locked.afterKey, .locked)
    }

    func testThemes() {
        XCTAssertEqual(TerminalTheme(id: "dracula"), .dracula)
        XCTAssertEqual(TerminalTheme(id: "neon"), .dark)
        for theme in TerminalTheme.allCases {
            XCTAssertEqual(theme.palette(dark: false).ansi.count, 16, "\(theme)")
            XCTAssertEqual(theme.palette(dark: true).ansi.count, 16, "\(theme)")
        }
        XCTAssertEqual(TerminalTheme(id: "default"), .system)
        XCTAssertNotEqual(TerminalTheme.system.palette(dark: true).background,
                          TerminalTheme.system.palette(dark: false).background)
        XCTAssertEqual(TerminalTheme.dark.palette(dark: false), TerminalTheme.dark.palette(dark: true))
        XCTAssertEqual(TerminalTheme.dark.palette(dark: false).background, 0x000000)
        XCTAssertEqual(TerminalTheme.dark.palette(dark: false).foreground, 0xFFFFFF)
        XCTAssertEqual(TerminalTheme.dracula.palette(dark: false), TerminalTheme.dracula.palette(dark: true))
    }

    func testTabsFileRoundTrips() throws {
        let url = FileManager.default.temporaryDirectory.appending(path: "\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: url) }
        let file = TabsFile(tabs: [.init(hostId: "h1", endpointId: "e1"), .init(hostId: "h2", endpointId: "e2")],
                            selected: 1)
        file.save(to: url)
        XCTAssertEqual(TabsFile.load(from: url), file)
        let text = try String(contentsOf: url, encoding: .utf8)
        XCTAssertFalse(text.contains("name"), "only ids are stored: \(text)")
        try Data("garbage".utf8).write(to: url)
        XCTAssertNil(TabsFile.load(from: url))
    }

    private static func certificate(trusted: Bool = false, nameMatches: Bool = true,
                                    kind: CertificateKind = .new) -> CertificateDetails {
        CertificateDetails(host: "pc01.local", port: 3389, sha256: "AB:CD", subject: "CN=PC01", issuer: "CN=PC01",
                           notBeforeMs: 1_790_812_800_000, notAfterMs: 1_806_537_600_000, trustedBySystem: trusted,
                           nameMatches: nameMatches, kind: kind)
    }

    /// Spec §5's wording, with dates in a fixed locale and time zone.
    func testCertificatePromptWording() {
        let now = Date(timeIntervalSince1970: 1_793_188_800) // 2026-10-28 12:00 UTC
        func wording(_ details: CertificateDetails) -> CertificateWording {
            details.wording(now: now, locale: Locale(identifier: "en_US"), timeZone: TimeZone(identifier: "UTC")!)
        }
        let new = wording(Self.certificate())
        XCTAssertEqual(new.title, "Trust This Computer?")
        XCTAssertEqual(new.headline, "Halo hasn't seen this computer's certificate before.")
        XCTAssertNil(new.warning)
        XCTAssertEqual(new.server, "pc01.local")
        XCTAssertEqual(new.validity, "October 1, 2026 to April 1, 2027")
        XCTAssertEqual(new.authority, "Self-signed, or not trusted by this device")
        XCTAssertNil(new.name)
        XCTAssertEqual(wording(Self.certificate(trusted: true)).authority, "Issued by an authority this device trusts")
        XCTAssertEqual(wording(Self.certificate(nameMatches: false)).name,
                       "It's issued to PC01, not pc01.local. Windows names its certificate after the computer, "
                           + "so this is usual.")

        let expired = wording(Self.certificate(kind: .changed(oldSha256: "EF", oldNotAfterMs: 1_792_454_400_000)))
        XCTAssertEqual(expired.title, "Certificate Changed")
        XCTAssertEqual(expired.headline, "The certificate for pc01.local has changed.")
        XCTAssertEqual(expired.warning, "The previous certificate expired on October 20, 2026. Windows renews its "
                           + "own certificate, so this is expected if nothing else changed.")
        XCTAssertEqual(expired.previous, "EF")
        XCTAssertEqual(expired.previousExpiry, "October 20, 2026")
        XCTAssertNil(new.previous)
        XCTAssertNil(new.previousExpiry)
        let expiring = wording(Self.certificate(kind: .changed(oldSha256: "EF", oldNotAfterMs: 1_794_700_800_000)))
        XCTAssertEqual(expiring.warning, "The previous certificate expires on November 15, 2026. Windows renews its "
                           + "own certificate, so this is expected if nothing else changed.", "within 30 days")
        let early = wording(Self.certificate(kind: .changed(oldSha256: "EF", oldNotAfterMs: 1_803_859_200_000)))
        XCTAssertEqual(early.warning, "This could mean someone is intercepting the connection.")
        let unknown = wording(Self.certificate(kind: .changed(oldSha256: "EF", oldNotAfterMs: 0)))
        XCTAssertEqual(unknown.warning, "This could mean someone is intercepting the connection.",
                       "no expiry known: no hint")
        XCTAssertEqual(unknown.previous, "EF")
        XCTAssertNil(unknown.previousExpiry)

        var other = Self.certificate()
        other.port = 3390
        XCTAssertEqual(wording(other).server, "pc01.local:3390")
        other.subject = "O=Example, CN=pc01.example.com"
        XCTAssertEqual(other.commonName, "pc01.example.com")
        other.subject = "O=Example"
        XCTAssertEqual(other.commonName, "O=Example", "no common name: the whole subject")
    }

    /// A Proxmox server's certificate: "server", port 8006 left out, and Proxmox's own hints.
    func testProxmoxCertificateWording() {
        let now = Date(timeIntervalSince1970: 1_793_188_800) // 2026-10-28 12:00 UTC
        func wording(_ details: CertificateDetails) -> CertificateWording {
            details.wording(now: now, locale: Locale(identifier: "en_US"), timeZone: TimeZone(identifier: "UTC")!)
        }
        var pve = CertificateDetails(host: "pve.home.arpa", port: 8006, sha256: "AB:CD", subject: "CN=pve1.home.arpa",
                                     issuer: "CN=Proxmox Virtual Environment", notBeforeMs: 1_790_812_800_000,
                                     notAfterMs: 1_806_537_600_000, trustedBySystem: false, nameMatches: false,
                                     kind: .new)
        pve.server = .proxmox
        let new = wording(pve)
        XCTAssertEqual(new.title, "Trust This Server?")
        XCTAssertEqual(new.headline, "Halo hasn't seen this server's certificate before.")
        XCTAssertEqual(new.server, "pve.home.arpa")
        XCTAssertEqual(new.name, "It's issued to pve1.home.arpa, not pve.home.arpa. Proxmox VE names its own certificate "
                       + "after the node, so this is usual for an address it doesn't list.")
        pve.port = 3389
        XCTAssertEqual(wording(pve).server, "pve.home.arpa:3389")
        pve.kind = .changed(oldSha256: "EF:01", oldNotAfterMs: 1_793_188_800_000 - 86_400_000)
        XCTAssertEqual(wording(pve).warning, "The previous certificate expired on October 27, 2026. "
                       + "Proxmox VE renews its certificates, so this is expected if nothing else changed.")
    }

    func testCertificateClosesSayCertificate() {
        XCTAssertEqual(CloseReason.trustRejected.message(host: "pc01", certificates: true),
                       "Not connected: the certificate wasn't trusted.")
        XCTAssertEqual(CloseReason.hostKeyChanged.message(host: "pc01", certificates: true),
                       "The certificate changed. Reconnect to check the new one.")
        XCTAssertEqual(CloseReason.hostKeyChanged.message(host: "db01"), "Not connected: the host key wasn't trusted.")
    }

    @MainActor
    func testACertificatePromptIsAnsweredAsTrust() {
        let tab = SessionTab(hostId: "h", endpointId: "e", hostName: "pc01", graphical: .rdp, settings: .standard)
        XCTAssertEqual(tab.title, "pc01 · RDP")
        tab.apply(.certificatePrompt(promptId: 7, host: "pc01.local", port: 3389, sha256: "AB:CD", subject: "CN=PC01",
                                     issuer: "CN=PC01", notBeforeMs: 1_790_812_800_000,
                                     notAfterMs: 1_806_537_600_000, trustedBySystem: false, nameMatches: true,
                                     kind: .new))
        XCTAssertEqual(tab.prompt, .certificate(promptId: 7, details: Self.certificate()))
        XCTAssertEqual(tab.prompt?.id, 7)
        tab.answerTrust(true)
        XCTAssertNil(tab.prompt)

        // A changed certificate carries the pin it replaces; Cancel answers it too.
        let changed = CertificateKind.changed(oldSha256: "EF", oldNotAfterMs: 1_792_454_400_000)
        tab.apply(.certificatePrompt(promptId: 8, host: "pc01.local", port: 3389, sha256: "AB:CD", subject: "CN=PC01",
                                     issuer: "CN=PC01", notBeforeMs: 1_790_812_800_000,
                                     notAfterMs: 1_806_537_600_000, trustedBySystem: false, nameMatches: true,
                                     kind: changed))
        XCTAssertEqual(tab.prompt, .certificate(promptId: 8, details: Self.certificate(kind: changed)))
        tab.answerTrust(false)
        XCTAssertNil(tab.prompt)
    }

    /// The off state waits for Start or Close; it's live but not connected.
    func testTheGuestOffPhase() {
        XCTAssertEqual(TabPhase(.guestOff), .guestOff)
        XCTAssertTrue(TabPhase.guestOff.isLive, "the session waits for Start")
        XCTAssertEqual(TabPhase.guestOff.dot, .grey)
        XCTAssertEqual(TabPhase.guestOff.accessibilityValue, "off")
    }

    /// The start prompt is answered as trust; Start from the off screen says "Starting…"
    /// until the console connects or the start fails.
    @MainActor
    func testStartingAGuest() {
        let tab = SessionTab(hostId: "h", endpointId: "e", hostName: "pve", graphical: .proxmox, settings: .standard)
        tab.guest = ProxmoxGuestRecord(node: "pve1", vmid: 101, kind: .qemu, name: "db-01")
        tab.apply(.startGuestPrompt(promptId: 9, name: "db-01"))
        XCTAssertEqual(tab.prompt, .startGuest(promptId: 9, name: "db-01"))
        XCTAssertEqual(tab.prompt?.id, 9)
        tab.answerTrust(true)
        XCTAssertNil(tab.prompt)
        XCTAssertTrue(tab.starting, "Start was chosen at the prompt")

        tab.apply(.state(state: .guestOff))
        XCTAssertEqual(tab.phase, .guestOff)
        XCTAssertTrue(tab.isGuestOff, "the power menu offers Start")
        XCTAssertFalse(tab.starting)
        tab.power(.start)
        XCTAssertTrue(tab.starting)
        tab.apply(.state(state: .connecting))
        XCTAssertTrue(tab.starting, "still starting while the console connects")
        tab.apply(.state(state: .connected))
        XCTAssertFalse(tab.starting)
        XCTAssertFalse(tab.isGuestOff)

        // A failed start: a notice, then the off screen again.
        tab.apply(.state(state: .guestOff))
        tab.power(.start)
        tab.apply(.state(state: .connecting))
        tab.apply(.notice(message: "db-01 didn't start in time."))
        tab.apply(.state(state: .guestOff))
        XCTAssertFalse(tab.starting)
        XCTAssertEqual(tab.notice, "db-01 didn't start in time.")

        // Start in the power menu of a running tab isn't "starting" from the off screen.
        tab.apply(.state(state: .connected))
        tab.power(.start)
        XCTAssertFalse(tab.starting)
    }

    @MainActor
    func testStaleStoppedStatusDoesNotEnablePower() {
        let tab = SessionTab(hostId: "h", endpointId: "e", hostName: "pve", graphical: .proxmox, settings: .standard)
        tab.apply(.guestStatus(state: .stopped, uptimeSecs: 0))
        tab.apply(.startGuestPrompt(promptId: 1, name: "db-01"))
        tab.answerTrust(false)
        tab.apply(.closed(reason: .userClosed))
        XCTAssertEqual(tab.phase, .notConnected)
        XCTAssertFalse(tab.isGuestOff)

        tab.apply(.state(state: .connecting))
        XCTAssertFalse(tab.isGuestOff)
        tab.apply(.state(state: .connected))
        XCTAssertTrue(tab.isGuestOff)
    }

    /// Spec §6 step 1: a file from before multiple vaults gains the vault id.
    func testATabsFileFromBeforeVaultsGainsTheVaultId() throws {
        let url = FileManager.default.temporaryDirectory.appending(path: "\(UUID().uuidString).json")
        try Data(#"{"tabs":[{"hostId":"h1","endpointId":"e1"}],"selected":0}"#.utf8).write(to: url)
        XCTAssertEqual(TabsFile.load(from: url)?.tabs.first?.vaultId, nil)
        XCTAssertTrue(TabsFile.addVaultIds(at: url, vaultId: "v1"))
        XCTAssertEqual(TabsFile.load(from: url),
                       TabsFile(tabs: [.init(vaultId: "v1", hostId: "h1", endpointId: "e1")], selected: 0))
        XCTAssertFalse(TabsFile.addVaultIds(at: url, vaultId: "v2"), "ids already there stay")
    }

    /// Disconnect ends a live session and leaves the tab, offering Connect;
    /// it does nothing to a tab that isn't live.
    @MainActor
    func testDisconnectKeepsTheTab() {
        let tab = SessionTab(hostId: "h", endpointId: "e", hostName: "pc", graphical: .vnc, settings: .standard)
        tab.disconnect()
        XCTAssertEqual(tab.phase, .notConnected)

        for live in [SessionState.connecting, .authenticating, .connected, .reconnecting(attempt: 2, nextRetrySecs: 4)] {
            tab.apply(.state(state: live))
            XCTAssertTrue(tab.phase.isLive)
            tab.disconnect()
            XCTAssertEqual(tab.phase, .notConnected, "\(live)")
            XCTAssertNil(tab.prompt)
        }

        tab.apply(.closed(reason: .network(kind: .refused)))
        tab.disconnect()
        if case .closed = tab.phase {} else { XCTFail("a closed tab keeps its message, got \(tab.phase)") }
    }
}

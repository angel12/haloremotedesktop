import XCTest
@testable import Halo

final class GraphicsModelTests: XCTestCase {
    func testSmartSizingLetterboxesAndActualSizeIsOneToOne() {
        var g = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: CGSize(width: 500, height: 500))
        XCTAssertEqual(g.scale, 0.5)
        XCTAssertEqual(g.frame, CGRect(x: 0, y: 125, width: 500, height: 250), "letterboxed top and bottom")
        XCTAssertFalse(g.canPan)
        g.mode = .actualSize
        XCTAssertEqual(g.scale, 1)
        XCTAssertEqual(g.frame, CGRect(x: -250, y: 0, width: 1000, height: 500), "centred, wider than the view")
        XCTAssertTrue(g.canPan)
    }

    /// Issue 17: half a pixel off at 1:1, the nearest sampler drops and doubles columns.
    func testOneToOneSitsOnWholePixels() {
        var g = DisplayGeometry(desktop: CGSize(width: 1000, height: 600), view: CGSize(width: 1001, height: 600))
        XCTAssertEqual(g.scale, 1, "an odd-width view over an even-width desktop")
        XCTAssertEqual(g.frame, CGRect(x: 0, y: 0, width: 1000, height: 600))
        g = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: CGSize(width: 500, height: 500),
                            mode: .actualSize)
        g.panBy(dx: 10.4, dy: 0)
        XCTAssertEqual(g.frame.origin, CGPoint(x: -240, y: 0), "a fractional pan too")
    }

    func testPanningStopsAtTheDesktopsEdges() {
        var g = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: CGSize(width: 500, height: 500),
                                mode: .actualSize)
        g.panBy(dx: 100, dy: 40)
        XCTAssertEqual(g.frame.origin, CGPoint(x: -150, y: 0), "no vertical pan: the desktop fits")
        g.panBy(dx: 1000, dy: 0)
        XCTAssertEqual(g.frame.minX, 0, "the left edge stops at the view's")
        g.panBy(dx: -5000, dy: 0)
        XCTAssertEqual(g.frame.maxX, 500, "and the right edge too")
    }

    func testViewPointsMapToDesktopPixels() {
        var g = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: CGSize(width: 500, height: 500))
        XCTAssertEqual(g.desktopPoint(at: CGPoint(x: 250, y: 250)), PixelPoint(x: 500, y: 250))
        XCTAssertEqual(g.desktopPoint(at: CGPoint(x: -10, y: 10)), PixelPoint(x: 0, y: 0), "clamped into the desktop")
        XCTAssertEqual(g.desktopPoint(at: CGPoint(x: 600, y: 600)), PixelPoint(x: 999, y: 499))
        XCTAssertEqual(g.viewPoint(x: 500, y: 250), CGPoint(x: 250, y: 250))
        g.mode = .actualSize
        XCTAssertEqual(g.desktopPoint(at: CGPoint(x: 0, y: 0)), PixelPoint(x: 250, y: 0))
    }

    func testAZeroSizedViewMapsToTheOrigin() {
        let smart = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: .zero)
        XCTAssertEqual(smart.desktopPoint(at: CGPoint(x: 5, y: 5)), PixelPoint(x: 0, y: 0), "scale is 0: no trap")
        // Actual size stays 1:1 (centred on a zero view), so it maps normally.
        let actual = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: .zero, mode: .actualSize)
        XCTAssertEqual(actual.desktopPoint(at: CGPoint(x: 5, y: 5)), PixelPoint(x: 505, y: 255))
    }

    func testZoomKeepsTheAnchorStillAndResets() {
        var g = DisplayGeometry(desktop: CGSize(width: 400, height: 400), view: CGSize(width: 400, height: 400))
        let anchor = CGPoint(x: 100, y: 300)
        let under = g.desktopPoint(at: anchor)
        g.zoomBy(2, anchor: anchor)
        XCTAssertEqual(g.scale, 2)
        XCTAssertEqual(g.desktopPoint(at: anchor), under, "the point under the fingers stays put")
        g.zoomBy(100, anchor: anchor)
        XCTAssertEqual(g.scale, DisplayGeometry.maxZoom)
        g.zoomBy(0.001, anchor: anchor)
        XCTAssertEqual(g.scale, 1, "never smaller than the mode's own scale")
        g.zoomBy(3, anchor: anchor)
        g.resetZoom()
        XCTAssertEqual(g.frame, CGRect(x: 0, y: 0, width: 400, height: 400))
    }

    func testAShrinkingDesktopSettlesThePan() {
        var g = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: CGSize(width: 500, height: 500),
                                mode: .actualSize)
        g.panBy(dx: 250, dy: 0)
        g.desktop = CGSize(width: 400, height: 300)
        g.settle()
        XCTAssertEqual(g.frame, CGRect(x: 50, y: 100, width: 400, height: 300), "centred again")
    }

    func testTheKeyboardMovesAFittedDesktopUpWithoutShrinkingIt() {
        // iPhone portrait: a wide desktop letterboxed in a tall view.
        var g = DisplayGeometry(desktop: CGSize(width: 1000, height: 500), view: CGSize(width: 500, height: 1000))
        XCTAssertEqual(g.frame, CGRect(x: 0, y: 375, width: 500, height: 250))
        g.coveredBottom = 600
        XCTAssertEqual(g.scale, 0.5, "the same size")
        XCTAssertEqual(g.frame, CGRect(x: 0, y: 75, width: 500, height: 250), "centred in the 400 px still showing")
        XCTAssertFalse(g.canPan)
        g.coveredBottom = 0
        XCTAssertEqual(g.frame, CGRect(x: 0, y: 375, width: 500, height: 250), "back when the keyboard goes")
    }

    func testUnderTheKeyboardADesktopPansToItsBottomEdge() {
        // iPad: the desktop fills the view; the keyboard covers 400 of its 800 px.
        var g = DisplayGeometry(desktop: CGSize(width: 1200, height: 800), view: CGSize(width: 1200, height: 800))
        g.coveredBottom = 400
        XCTAssertEqual(g.frame.size, CGSize(width: 1200, height: 800))
        XCTAssertTrue(g.canPan, "the part under the keyboard can be brought up")
        g.panBy(dx: 0, dy: -10_000)
        XCTAssertEqual(g.frame.maxY, 400, "the desktop's bottom stops at the keyboard's top")
        g.panBy(dx: 0, dy: 10_000)
        XCTAssertEqual(g.frame.minY, 0)
        // A point under the keyboard is brought into view.
        g.reveal(g.viewPoint(x: 600, y: 700), margin: 40)
        XCTAssertEqual(g.viewPoint(x: 600, y: 700).y, 360)
        g.coveredBottom = 0
        XCTAssertEqual(g.frame, CGRect(x: 0, y: 0, width: 1200, height: 800), "settles when the keyboard goes")
    }

    func testPointerMovesAreLimitedTo120ASecond() {
        var t = PointerThrottle()
        XCTAssertEqual(t.move(to: PixelPoint(x: 1, y: 1), at: 0), PixelPoint(x: 1, y: 1), "the first move goes at once")
        XCTAssertNil(t.move(to: PixelPoint(x: 2, y: 2), at: 0.001))
        XCTAssertNil(t.move(to: PixelPoint(x: 3, y: 3), at: 0.002), "a newer move replaces the waiting one")
        XCTAssertNil(t.due(at: 0.005), "not yet")
        XCTAssertEqual(t.due(at: 0.009), PixelPoint(x: 3, y: 3))
        XCTAssertNil(t.due(at: 0.02), "nothing waits now")
        XCTAssertNil(t.move(to: PixelPoint(x: 4, y: 4), at: 0.0095))
        XCTAssertEqual(t.flush(at: 0.0096), PixelPoint(x: 4, y: 4), "a click takes the waiting move first")
        XCTAssertNil(t.flush(at: 0.0097))
        // 1000 moves over one second send at most 121 (one at each end).
        var t2 = PointerThrottle()
        var sent = 0
        for i in 0..<1000 {
            let now = Double(i) / 1000
            if t2.move(to: PixelPoint(x: UInt32(i), y: 0), at: now) != nil { sent += 1 }
            if t2.due(at: now) != nil { sent += 1 }
        }
        XCTAssertLessThanOrEqual(sent, 121)
        XCTAssertGreaterThanOrEqual(sent, 100)
    }

    func testCursorShapesKeepTheirHotspotInside() throws {
        let rgba = Data(repeating: 255, count: 4 * 3 * 2)
        let c = try XCTUnwrap(RemoteCursor(width: 4, height: 3, hotspotX: 9, hotspotY: 1, rgba: Data(count: 48)))
        XCTAssertEqual(c.hotspotX, 3, "clamped into the shape")
        XCTAssertEqual(c.hotspotY, 1)
        XCTAssertNil(RemoteCursor(width: 0, height: 0, hotspotX: 0, hotspotY: 0, rgba: Data()), "hidden")
        XCTAssertNil(RemoteCursor(width: 4, height: 3, hotspotX: 0, hotspotY: 0, rgba: rgba), "wrong length")
        XCTAssertNil(RemoteCursor(width: .max, height: .max, hotspotX: 0, hotspotY: 0, rgba: Data()), "no overflow")
        let arrow = RemoteCursor.arrow
        XCTAssertEqual(arrow.rgba.count, arrow.width * arrow.height * 4)
        XCTAssertEqual(arrow.hotspotX, 0)
    }

    func testSettingsComeFromTheInspectorModel() {
        func model(_ fields: [(String, FieldValue)]) -> InspectorModel {
            InspectorModel(title: "t", sections: [InspectorSection(
                id: "s", title: "Screen Sharing",
                fields: fields.map { key, value in
                    FieldModel(key: key, label: key, kind: .toggle, value: value, origin: .own,
                               inheritable: true, overridden: true)
                })], links: [])
        }
        XCTAssertEqual(GraphicalSettings(model: nil, protocol: .vnc), .standard)
        let s = GraphicalSettings(model: model([
            ("screen_sharing.scaling", .choice(id: "actual_size")),
            ("screen_sharing.resize_to_window", .bool(value: false)),
            ("screen_sharing.clipboard", .bool(value: false)),
            ("ssh.font_size", .integer(value: 3)),
        ]), protocol: .screenSharing)
        XCTAssertEqual(s.scaling, .actualSize)
        XCTAssertFalse(s.resizeToWindow)
        XCTAssertFalse(s.clipboard)
        XCTAssertFalse(s.viewOnly)
        XCTAssertTrue(GraphicalSettings(model: model([("vnc.view_only", .bool(value: true))]), protocol: .vnc)
            .viewOnly)
        XCTAssertEqual(GraphicalSettings(model: model([("vnc.scaling", .choice(id: "stretch"))]), protocol: .vnc)
            .scaling, .smartSizing, "unknown ids fall back")
        XCTAssertEqual(GraphicalSettings.scalingKey(for: .vnc), "vnc.scaling")
        XCTAssertEqual(GraphicalSettings.scalingKey(for: .rdp), "rdp.scaling")
        XCTAssertNil(GraphicalSettings.scalingKey(for: .ssh))
    }

    func testRdpSettingsComeFromTheInspectorModel() {
        let fields: [(String, FieldValue)] = [
            ("rdp.resolution", .resolution(mode: "fixed", width: 1280, height: 720)),
            ("rdp.scaling", .choice(id: "actual_size")),
            ("rdp.dpi_scale", .choice(id: "low_resolution")),
            ("rdp.clipboard", .bool(value: false)),
            ("rdp.keyboard_layout", .text(value: "de-CH")),
        ]
        let model = InspectorModel(title: "t", sections: [InspectorSection(
            id: "s", title: "Remote Desktop",
            fields: fields.map { key, value in
                FieldModel(key: key, label: key, kind: .toggle, value: value, origin: .own,
                           inheritable: true, overridden: true)
            })], links: [])
        let s = GraphicalSettings(model: model, protocol: .rdp)
        XCTAssertEqual(s.rdp, RdpDisplay(resolution: .fixed(width: 1280, height: 720), scaling: .lowResolution))
        XCTAssertEqual(s.scaling, .actualSize)
        XCTAssertFalse(s.clipboard)
        XCTAssertFalse(s.viewOnly, "RDP has no view-only")
        XCTAssertEqual(s.keyboardLayout, "de-CH")
        XCTAssertNil(GraphicalSettings.standard.rdp, "VNC and Screen Sharing have no RDP display")
        // Without a model (the inspector failed, or the connection is in the Trash).
        XCTAssertEqual(GraphicalSettings(model: nil, protocol: .rdp).rdp, RdpDisplay(), "RDP keeps its defaults")
        XCTAssertNil(GraphicalSettings(model: nil, protocol: .vnc).rdp)
        XCTAssertNil(GraphicalSettings(model: nil, protocol: .screenSharing).rdp)
        XCTAssertEqual(RdpResolution(mode: "match_display", width: 0, height: 0), .matchDisplay)
        XCTAssertEqual(RdpResolution(mode: "fixed", width: 0, height: 0), .fitWindow, "no size: fit the window")
    }

    /// An iPhone uses Resolution on iPhone unless it's Same as Resolution; nothing else does.
    func testAnIPhoneUsesItsOwnResolution() {
        func model(_ phone: FieldValue) -> InspectorModel {
            let fields: [(String, FieldValue)] = [
                ("rdp.resolution", .resolution(mode: "fit_window", width: 0, height: 0)),
                ("rdp.phone_resolution", phone),
            ]
            return InspectorModel(title: "t", sections: [InspectorSection(
                id: "s", title: "Remote Desktop",
                fields: fields.map { key, value in
                    FieldModel(key: key, label: key, kind: .toggle, value: value, origin: .own,
                               inheritable: true, overridden: true)
                })], links: [])
        }
        let hd = model(.resolution(mode: "fixed", width: 1920, height: 1080))
        XCTAssertEqual(GraphicalSettings(model: hd, protocol: .rdp, phone: true).rdp?.resolution,
                       .fixed(width: 1920, height: 1080))
        XCTAssertEqual(GraphicalSettings(model: hd, protocol: .rdp, phone: false).rdp?.resolution, .fitWindow)
        let same = model(.resolution(mode: "same_as_resolution", width: 0, height: 0))
        XCTAssertEqual(GraphicalSettings(model: same, protocol: .rdp, phone: true).rdp?.resolution, .fitWindow)
        XCTAssertTrue(GraphicalSettings(model: same, protocol: .rdp, phone: true).phone)
    }

    /// A Proxmox console reads `proxmox.*` (VNC's settings) and opens at the view's size.
    func testProxmoxSettingsComeFromTheInspectorModel() {
        let fields: [(String, FieldValue)] = [
            ("proxmox.scaling", .choice(id: "actual_size")),
            ("proxmox.resize_to_window", .bool(value: false)),
            ("proxmox.view_only", .bool(value: true)),
            ("proxmox.clipboard", .bool(value: false)),
        ]
        let model = InspectorModel(title: "t", sections: [InspectorSection(
            id: "s", title: "Proxmox Console",
            fields: fields.map { key, value in
                FieldModel(key: key, label: key, kind: .toggle, value: value, origin: .own,
                           inheritable: true, overridden: true)
            })], links: [])
        let s = GraphicalSettings(model: model, protocol: .proxmox)
        XCTAssertEqual(s.scaling, .actualSize)
        XCTAssertFalse(s.resizeToWindow)
        XCTAssertTrue(s.viewOnly)
        XCTAssertFalse(s.clipboard)
        XCTAssertTrue(s.sizesConsole)
        XCTAssertNil(s.rdp, "a console has no RDP display")
        XCTAssertFalse(s.playsSound)
        XCTAssertTrue(GraphicalSettings(model: nil, protocol: .proxmox).sizesConsole)
        XCTAssertFalse(GraphicalSettings(model: nil, protocol: .vnc).sizesConsole)
        XCTAssertEqual(GraphicalSettings.scalingKey(for: .proxmox), "proxmox.scaling")
    }

    func testAGuestIsNamedByItsNameOrId() {
        let web = ProxmoxGuestRecord(node: "pve2", vmid: 104, kind: .qemu, name: "web-01")
        XCTAssertEqual(web.summary, "web-01 · VM 104 on pve2")
        XCTAssertEqual(web.displayName, "web-01")
        let unnamed = ProxmoxGuestRecord(node: "pve1", vmid: 200, kind: .lxc, name: nil)
        XCTAssertEqual(unnamed.summary, "CT 200 on pve1")
        XCTAssertEqual(unnamed.displayName, "CT 200")
    }

    /// The power menu's header counts the uptime on from when Rust reported it.
    func testTheGuestStatusHeader() {
        let at = Date(timeIntervalSince1970: 1_000_000)
        let running = GuestStatus(state: .running, uptimeSecs: 3 * 86_400, at: at)
        XCTAssertEqual(running.header(now: at), "Running · up 3 d")
        XCTAssertEqual(GuestStatus(state: .running, uptimeSecs: 3_000, at: at).header(now: at + 600),
                       "Running · up 1 h", "50 min, then 10 more")
        XCTAssertEqual(GuestStatus(state: .running, uptimeSecs: 0, at: at).header(now: at + 5), "Running",
                       "just started")
        XCTAssertEqual(GuestStatus(state: .stopped, uptimeSecs: 0, at: at).header(now: at), "Off")
        XCTAssertEqual(GuestStatus(state: .paused, uptimeSecs: 9, at: at).header(now: at), "Paused")
        XCTAssertEqual(GuestStatus(state: .unknown, uptimeSecs: 0, at: at).header(now: at), "State unknown")
        XCTAssertEqual(GuestStatus.duration(59), "59 s")
        XCTAssertEqual(GuestStatus.duration(60), "1 min")
        XCTAssertEqual(GuestStatus.duration(86_399), "23 h")
    }

    /// Spec §8's table: Reset only for a VM, Start only when off, and what each one asks.
    func testThePowerMenu() {
        XCTAssertEqual(PowerActionRecord.menu(kind: .qemu, off: false), [.reboot, .shutdown, .reset, .stop])
        XCTAssertEqual(PowerActionRecord.menu(kind: .lxc, off: false), [.reboot, .shutdown, .stop])
        XCTAssertEqual(PowerActionRecord.menu(kind: .qemu, off: true), [.start])
        XCTAssertEqual(PowerActionRecord.menu(kind: .lxc, off: true), [.start])
        XCTAssertEqual([PowerActionRecord.start, .reboot, .shutdown, .reset, .stop].map(\.title),
                       ["Start", "Reboot", "Shut Down", "Reset", "Stop"])
        XCTAssertEqual(PowerActionRecord.shutdown.id, "shutdown")
        XCTAssertNil(PowerActionRecord.start.confirmation(name: "web-01"))
        XCTAssertEqual(PowerActionRecord.reboot.confirmation(name: "web-01"),
                       PowerConfirmation(title: "Reboot web-01?",
                                         message: "Halo asks web-01's operating system to restart."))
        XCTAssertEqual(PowerActionRecord.shutdown.confirmation(name: "web-01")?.title, "Shut down web-01?")
        XCTAssertEqual(PowerActionRecord.reset.confirmation(name: "web-01"),
                       PowerConfirmation(title: "Reset web-01?",
                                         message: "This is like pressing the reset button; unsaved work is lost."))
        XCTAssertEqual(PowerActionRecord.stop.confirmation(name: "web-01"),
                       PowerConfirmation(title: "Stop web-01?", message: "This is like pulling the power cord."))
        XCTAssertEqual([PowerActionRecord.reboot, .shutdown, .reset, .stop].map(\.isDestructive),
                       [false, false, true, true])
    }

    /// The picker searches names, IDs and nodes, and lists by ID.
    func testThePickerSearchesAndSorts() {
        let guests = [
            GuestSummaryRecord(node: "pve1", vmid: 200, kind: .lxc, name: "dns", state: .running),
            GuestSummaryRecord(node: "pve1", vmid: 101, kind: .qemu, name: "db-01", state: .stopped),
            GuestSummaryRecord(node: "pve2", vmid: 100, kind: .qemu, name: "web-01", state: .running),
        ]
        XCTAssertEqual(GuestSummaryRecord.listed(guests, matching: "").map(\.vmid), [100, 101, 200])
        XCTAssertEqual(GuestSummaryRecord.listed(guests, matching: " DB ").map(\.vmid), [101])
        XCTAssertEqual(GuestSummaryRecord.listed(guests, matching: "pve2").map(\.vmid), [100])
        XCTAssertEqual(GuestSummaryRecord.listed(guests, matching: "CT 200").map(\.vmid), [200])
        XCTAssertEqual(GuestSummaryRecord.listed(guests, matching: "10").map(\.vmid), [100, 101])
        XCTAssertEqual(guests[0].record, ProxmoxGuestRecord(node: "pve1", vmid: 200, kind: .lxc, name: "dns"))
    }

    /// What the picker says for each error, and the certificate it asks about.
    func testThePickerExplainsWhyItHasNoGuests() {
        XCTAssertEqual(ProxmoxListError.TokenRejected.explanation(host: "pve"),
                       "The API token was rejected. Check the token ID and secret in its credential.")
        XCTAssertEqual(ProxmoxListError.Forbidden(message: "Permission check failed").explanation(host: "pve"),
                       "The token can't list guests (it needs VM.Audit). Proxmox said \u{201C}Permission check failed\u{201D}")
        XCTAssertEqual(ProxmoxListError.Network(kind: .refused).explanation(host: "pve"), "pve refused the connection.")
        XCTAssertEqual(ProxmoxListError.Other(message: "Proxmox couldn't find that.").explanation(host: "pve"),
                       "Proxmox couldn't find that.")
        XCTAssertEqual(ProxmoxListError.Locked.explanation(host: "pve"), "Unlock the vault to choose a guest.")
        XCTAssertEqual(ProxmoxListError.NotFound.explanation(host: "pve"), "That connection no longer exists.")
        XCTAssertFalse(ProxmoxListError.Locked.offersHelp)
        XCTAssertFalse(ProxmoxListError.NotFound.offersHelp)
        XCTAssertTrue(ProxmoxListError.NoGuestToken.offersHelp)
        XCTAssertFalse(ProxmoxListError.Network(kind: .dns).offersHelp)
        XCTAssertNil(ProxmoxListError.TokenRejected.certificate)

        let cert = ServerCertificate(host: "pve.home.arpa", port: 8006, sha256: "AB:CD", subject: "CN=pve1",
                                     issuer: "CN=Proxmox", notBeforeMs: 0, notAfterMs: 1_000,
                                     trustedBySystem: false, nameMatches: false)
        let new = try! XCTUnwrap(ProxmoxListError.Untrusted(certificate: cert).certificate)
        XCTAssertEqual(new.kind, .new)
        XCTAssertEqual(new.server, .proxmox)
        XCTAssertEqual(new.sha256, "AB:CD")
        let changed = try! XCTUnwrap(ProxmoxListError.CertificateChanged(certificate: cert, oldSha256: "EF",
                                                                         oldNotAfterMs: 5).certificate)
        XCTAssertEqual(changed.kind, .changed(oldSha256: "EF", oldNotAfterMs: 5))
    }

    /// Advanced's typed fields name a guest only when complete, and keep a matching name.
    func testATypedGuest() {
        let saved = ProxmoxGuestRecord(node: "pve1", vmid: 100, kind: .qemu, name: "web-01")
        XCTAssertEqual(ProxmoxGuestRecord.typed(node: " pve1 ", vmid: "100", kind: .qemu, keeping: saved), saved)
        XCTAssertEqual(ProxmoxGuestRecord.typed(node: "pve1", vmid: "101", kind: .qemu, keeping: saved),
                       ProxmoxGuestRecord(node: "pve1", vmid: 101, kind: .qemu, name: nil))
        XCTAssertNil(ProxmoxGuestRecord.typed(node: "", vmid: "100", kind: .qemu, keeping: nil))
        XCTAssertNil(ProxmoxGuestRecord.typed(node: "pve1", vmid: "0", kind: .qemu, keeping: nil))
        XCTAssertNil(ProxmoxGuestRecord.typed(node: "pve1", vmid: "web", kind: .lxc, keeping: nil))
    }

    func testDisplayScalingIdsAndTitles() {
        XCTAssertEqual(DisplayScaling.menu.map(\.title),
                       ["Auto", "100%", "125%", "150%", "200%", "300%", "Low resolution"])
        for scaling in DisplayScaling.menu + [.percent(175)] {
            XCTAssertEqual(DisplayScaling(id: scaling.id), scaling)
        }
        XCTAssertNil(DisplayScaling(id: "big"))
        XCTAssertNil(DisplayScaling(id: "0"))
    }

    /// Spec §8's table: FitWindow is the view and MatchDisplay the screen, in
    /// pixels (points for Low resolution); Fixed is its own size.
    func testTheFirstSizeFollowsTheResolutionAndScaling() {
        let mac = DisplaySpace(view: CGSize(width: 2000, height: 1200), screen: CGSize(width: 3024, height: 1964),
                               pointScale: 2)
        let phone = DisplaySpace(view: CGSize(width: 1206, height: 2622), screen: CGSize(width: 1206, height: 2622),
                                 pointScale: 3)
        let plain = DisplaySpace(view: CGSize(width: 1000, height: 700), screen: CGSize(width: 1920, height: 1080),
                                 pointScale: 1)
        func first(_ resolution: RdpResolution, _ scaling: DisplayScaling, _ space: DisplaySpace) -> SizeRequest {
            RdpDisplay(resolution: resolution, scaling: scaling).first(in: space)
        }
        XCTAssertEqual(first(.fitWindow, .auto, mac), SizeRequest(width: 2000, height: 1200, scalePercent: 200))
        XCTAssertEqual(first(.fitWindow, .auto, phone), SizeRequest(width: 1206, height: 2622, scalePercent: 300))
        XCTAssertEqual(first(.fitWindow, .auto, plain), SizeRequest(width: 1000, height: 700, scalePercent: 100))
        XCTAssertEqual(first(.fitWindow, .percent(150), mac), SizeRequest(width: 2000, height: 1200, scalePercent: 150))
        XCTAssertEqual(first(.fitWindow, .lowResolution, mac), SizeRequest(width: 1000, height: 600, scalePercent: 100))
        XCTAssertEqual(first(.fitWindow, .lowResolution, phone), SizeRequest(width: 402, height: 874, scalePercent: 100))
        XCTAssertEqual(first(.matchDisplay, .auto, mac), SizeRequest(width: 3024, height: 1964, scalePercent: 200))
        XCTAssertEqual(first(.matchDisplay, .lowResolution, mac),
                       SizeRequest(width: 1512, height: 982, scalePercent: 100))
        XCTAssertEqual(first(.matchDisplay, .percent(125), plain),
                       SizeRequest(width: 1920, height: 1080, scalePercent: 125))
        let fixed = RdpResolution.fixed(width: 1280, height: 720)
        XCTAssertEqual(first(fixed, .auto, mac), SizeRequest(width: 1280, height: 720, scalePercent: 100))
        XCTAssertEqual(first(fixed, .percent(200), phone), SizeRequest(width: 1280, height: 720, scalePercent: 200))
        XCTAssertEqual(first(fixed, .lowResolution, mac), SizeRequest(width: 1280, height: 720, scalePercent: 100))
        // Auto is clamped to 100–500%.
        let huge = DisplaySpace(view: CGSize(width: 800, height: 600), screen: .zero, pointScale: 6)
        XCTAssertEqual(first(.fitWindow, .auto, huge).scalePercent, 500)
        let tiny = DisplaySpace(view: CGSize(width: 800, height: 600), screen: .zero, pointScale: 0.5)
        XCTAssertEqual(first(.fitWindow, .auto, tiny).scalePercent, 100)

        let open = GraphicalOpen(rdp: RdpDisplay(), space: mac, keyboardLayout: "en-GB")
        XCTAssertEqual(open, GraphicalOpen(width: 2000, height: 1200, scalePercent: 200, keyboardLayout: "en-GB",
                                             phone: false))
    }

    /// Sizes are fitted as Rust's `DisplayRequest::fit` fits them, so
    /// starting a session doesn't send a redundant Display Control request.
    func testSizesAreEvenAndClampedAsDisplayControlAccepts() {
        let plain = DisplaySpace(view: CGSize(width: 1179, height: 2556), screen: CGSize(width: 1, height: 9000),
                                 pointScale: 1)
        XCTAssertEqual(RdpDisplay().first(in: plain), SizeRequest(width: 1178, height: 2556, scalePercent: 100),
                       "an odd width rounds down to even")
        XCTAssertEqual(RdpDisplay(resolution: .matchDisplay).first(in: plain),
                       SizeRequest(width: 200, height: 8192, scalePercent: 100), "each side 200–8192")
        XCTAssertEqual(RdpDisplay(resolution: .fixed(width: 9001, height: 10)).first(in: plain),
                       SizeRequest(width: 8192, height: 200, scalePercent: 100))
        XCTAssertEqual(RdpDisplay(resolution: .fixed(width: 1281, height: 721)).first(in: plain),
                       SizeRequest(width: 1280, height: 721, scalePercent: 100), "only the width is made even")
        XCTAssertEqual(RdpDisplay().request(view: CGSize(width: 1601, height: 100), pointScale: 1),
                       SizeRequest(width: 1600, height: 200, scalePercent: 100), "live resizes too")
        let low = RdpDisplay(scaling: .lowResolution)
        XCTAssertEqual(low.request(view: CGSize(width: 1179, height: 2556), pointScale: 3),
                       SizeRequest(width: 392, height: 852, scalePercent: 100), "393 points round down to 392")
    }

    func testOnlyFitWindowFollowsTheView() {
        let view = CGSize(width: 1600, height: 1000)
        XCTAssertEqual(RdpDisplay().request(view: view, pointScale: 2),
                       SizeRequest(width: 1600, height: 1000, scalePercent: 200))
        XCTAssertEqual(RdpDisplay(scaling: .lowResolution).request(view: view, pointScale: 2),
                       SizeRequest(width: 800, height: 500, scalePercent: 100))
        XCTAssertNil(RdpDisplay(resolution: .matchDisplay).request(view: view, pointScale: 2))
        XCTAssertNil(RdpDisplay(resolution: .fixed(width: 800, height: 600)).request(view: view, pointScale: 2))
    }

    @MainActor
    func testKeyboardLayoutTags() {
        XCTAssertEqual(KeyboardLayout.tag(setting: "auto") { "de-DE" }, "de-DE")
        XCTAssertEqual(KeyboardLayout.tag(setting: " ") { "de-DE" }, "de-DE")
        XCTAssertEqual(KeyboardLayout.tag(setting: "fr-CA") { "de-DE" }, "fr-CA")
        XCTAssertEqual(KeyboardLayout.tag(macSource: "com.apple.keylayout.British", languages: ["en", "af"]), "en-GB")
        XCTAssertEqual(KeyboardLayout.tag(macSource: "com.apple.keylayout.SwissGerman", languages: ["de"]), "de-CH")
        XCTAssertEqual(KeyboardLayout.tag(macSource: "com.apple.keylayout.German", languages: ["de", "af"]), "de")
        XCTAssertEqual(KeyboardLayout.tag(macSource: "com.apple.keylayout.Canadian", languages: ["en", "af"]), "en",
                       "Canadian English is US-like")
        XCTAssertEqual(KeyboardLayout.tag(macSource: "com.apple.keylayout.US", languages: []), "en-US")
        // Layouts whose first language ("pt", "fr") would pick another country's keys.
        let regions = [
            "Brazilian-Pro": "en-US-x-intl", "Brazilian": "en-US", "Brazilian-ABNT2": "pt-BR",
            "CanadianFrench-PC": "fr-CA", "Canadian-CSA": "fr-CA-x-csa", "USInternational-PC": "en-US-x-intl",
        ]
        for (layout, tag) in regions {
            XCTAssertEqual(KeyboardLayout.tag(macSource: "com.apple.keylayout.\(layout)", languages: ["pt", "fr"]), tag,
                           layout)
        }
        XCTAssertFalse(KeyboardLayout.hardware.isEmpty)
    }
}

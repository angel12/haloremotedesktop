import XCTest
@testable import Halo

@MainActor
final class SessionStoreTests: XCTestCase {
    private var defaults: UserDefaults!

    override func setUp() async throws {
        defaults = UserDefaults(suiteName: "SessionStoreTests-\(UUID().uuidString)")
    }

    private struct Fixture {
        let core: HaloCore
        let store: AppStore
        let library: LibraryStore
        let sessions: SessionStore
    }

    /// An unlocked vault and a session store remembering tabs in `dataDir`.
    private func fixture(dataDir: URL? = nil) async throws -> Fixture {
        let dir = dataDir ?? FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        let store = AppStore(root: dir, keyStore: EphemeralKeyStore())
        await store.start()
        if store.phase == .welcome {
            await store.createVault(passphrase: "pw")
            store.confirmRecoveryKeySaved()
        } else {
            _ = await store.unlockWithPassphrase("pw")
        }
        let library = try XCTUnwrap(store.library)
        let core = library.core
        let sessions = SessionStore(dataDir: dir, defaults: defaults)
        sessions.cores = { [core] }
        return Fixture(core: core, store: store, library: library, sessions: sessions)
    }

    /// A computer at 127.0.0.1 whose one connection uses `port`.
    private func computer(_ name: String, port: Int64, protocol tag: ProtocolTag = .ssh,
                          in f: Fixture) throws -> (NodeRow, EndpointRow) {
        let id = try XCTUnwrap(f.library.newComputer(name: name, address: "127.0.0.1", protocols: [tag], parent: nil))
        let endpoint = try XCTUnwrap(f.library.row(id)?.endpoints.first)
        f.library.setField(.endpoint(host: id, endpoint: endpoint.id), key: "port",
                           input: .set(value: .integer(value: port)))
        return (try XCTUnwrap(f.library.row(id)), endpoint)
    }

    /// Returns as soon as `condition` holds. The limit only matters to a failing test, and
    /// hosted CI runners can stall for tens of seconds.
    private func waitUntil(_ timeout: TimeInterval = 60, _ condition: () -> Bool) async {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() && Date() < deadline {
            try? await Task.sleep(for: .milliseconds(50))
        }
    }

    /// Waits for `tab` to ask about its server's certificate. Reconnects if the connection
    /// timed out: a stalled CI runner can use up the app's whole connect timeout.
    private func waitForCertificatePrompt(_ tab: SessionTab, in f: Fixture) async {
        await waitUntil {
            if tab.phase == .closed(.network(kind: .timeout)) { f.sessions.connect(tab, library: f.library) }
            return if case .certificate? = tab.prompt { true } else { false }
        }
    }

    private static func screen(of tab: SessionTab) -> String {
        String(decoding: tab.terminal!.view.getTerminal().getBufferAsData(), as: UTF8.self)
    }

    // Port 9 (discard) is closed on test machines: connections are refused at once.

    func testOpenFocusesAnExistingTabUnlessANewOneIsAsked() async throws {
        let f = try await fixture()
        let (host, endpoint) = try computer("a", port: 9, in: f)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        XCTAssertEqual(f.sessions.tabs.count, 1)
        XCTAssertEqual(f.sessions.selected?.title, "a · SSH")
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        XCTAssertEqual(f.sessions.tabs.count, 1, "the existing tab is focused")
        f.sessions.open(host: host, endpoint: endpoint, library: f.library, newTab: true)
        XCTAssertEqual(f.sessions.tabs.count, 2)
        XCTAssertEqual(f.sessions.selectedId, f.sessions.tabs[1].id)
    }

    func testConnectingAComputerSwitchesToItsRunningTab() async throws {
        let f = try await fixture()
        let id = try XCTUnwrap(f.library.newComputer(name: "m", address: "127.0.0.1", protocols: [.ssh, .rdp],
                                                     parent: nil))
        let host = try XCTUnwrap(f.library.row(id))
        let (other, _) = try computer("o", port: 9, in: f)
        let rdp = try XCTUnwrap(host.endpoints.first { $0.protocol == .rdp })
        let ssh = try XCTUnwrap(SessionStore.defaultEndpoint(of: host))
        XCTAssertNotEqual(ssh.id, rdp.id, "SSH is the default")

        // A tab on the computer's non-default connection, then another computer's tab in front.
        f.sessions.open(host: host, endpoint: rdp, library: f.library)
        let running = try XCTUnwrap(f.sessions.selected)
        running.phase = .connected
        f.sessions.open(host: other, library: f.library)
        XCTAssertEqual(f.sessions.tabs.count, 2)
        XCTAssertTrue(f.sessions.isConnected(host: host.id))
        XCTAssertTrue(f.sessions.isConnected(host: host.id, endpoint: rdp.id))
        XCTAssertFalse(f.sessions.isConnected(host: host.id, endpoint: ssh.id))

        f.sessions.connect(.node(host.id), library: f.library)
        XCTAssertEqual(f.sessions.tabs.count, 2, "no new tab")
        XCTAssertEqual(f.sessions.selectedId, running.id, "the running tab is in front")

        // Once it has ended, connecting opens the default connection again.
        running.phase = .closed(.userClosed)
        XCTAssertFalse(f.sessions.isConnected(host: host.id))
        f.sessions.connect(.node(host.id), library: f.library)
        XCTAssertEqual(f.sessions.tabs.count, 3)
        XCTAssertEqual(f.sessions.selected?.endpointId, ssh.id)
    }

    func testARemoteDesktopTabConnectsWithItsSettings() async throws {
        let f = try await fixture()
        let (host, endpoint) = try computer("pc01", port: 9, protocol: .rdp, in: f)
        let target = Target.endpoint(host: host.id, endpoint: endpoint.id)
        f.library.setField(target, key: "rdp.dpi_scale", input: .set(value: .choice(id: "150")))
        f.library.setField(target, key: "rdp.clipboard", input: .set(value: .bool(value: false)))
        XCTAssertTrue(SessionStore.isGraphical(.rdp))
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)
        XCTAssertEqual(tab.title, "pc01 · RDP")
        XCTAssertNotNil(tab.graphics)
        XCTAssertNil(tab.terminal)
        XCTAssertEqual(tab.displayScaling, .percent(150))
        XCTAssertEqual(tab.graphics?.displayScaling, .percent(150))
        XCTAssertFalse(tab.sendsClipboard)
        XCTAssertFalse(tab.viewOnly)
        await waitUntil { tab.phase == .closed(.network(kind: .refused)) }
        XCTAssertEqual(tab.phase, .closed(.network(kind: .refused)))

        // The tab's own choice outlives the setting when it connects again.
        tab.displayScaling = .lowResolution
        f.sessions.connect(tab, library: f.library)
        XCTAssertEqual(tab.graphics?.displayScaling, .lowResolution)
        await waitUntil { tab.phase == .closed(.network(kind: .refused)) }
        XCTAssertEqual(tab.phase, .closed(.network(kind: .refused)))
    }

    func testARemoteDesktopTabWaitsForItsViewBeforeConnecting() async throws {
        let f = try await fixture()
        f.sessions.layoutWait = .seconds(30)
        let (host, endpoint) = try computer("pc01", port: 9, protocol: .rdp, in: f)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)
        XCTAssertEqual(tab.phase, .connecting)
        XCTAssertNil(tab.session, "no session before the view has a size")
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertNil(tab.session)
        tab.graphics?.viewResized(pixels: CGSize(width: 1000, height: 700))
        await waitUntil { tab.phase == .closed(.network(kind: .refused)) }
        XCTAssertEqual(tab.phase, .closed(.network(kind: .refused)), "it connected once the view had a size")
        // Now laid out, Reconnect connects at once.
        f.sessions.connect(tab, library: f.library)
        XCTAssertNotNil(tab.session)
        // Closing a tab that's still waiting drops its connect.
        let (other, rdp) = try computer("pc02", port: 9, protocol: .rdp, in: f)
        f.sessions.open(host: other, endpoint: rdp, library: f.library)
        let waiting = try XCTUnwrap(f.sessions.selected)
        f.sessions.close(waiting)
        waiting.graphics?.viewResized(pixels: CGSize(width: 1000, height: 700))
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertNil(waiting.session)
        XCTAssertEqual(waiting.phase, .connecting, "nothing connected, so nothing changed")
        // VNC doesn't wait.
        let (mac, vnc) = try computer("mac", port: 9, protocol: .vnc, in: f)
        f.sessions.open(host: mac, endpoint: vnc, library: f.library)
        XCTAssertNotNil(f.sessions.selected?.session)
    }

    /// Sound starts with the session that connects, once, however often
    /// Connect was asked while the tab waited for its layout; only with
    /// "Play on this device".
    func testAWaitingRemoteDesktopTabStartsItsSoundOnce() async throws {
        let f = try await fixture()
        f.sessions.layoutWait = .seconds(30)
        let (host, endpoint) = try computer("pc01", port: 9, protocol: .rdp, in: f)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)
        XCTAssertNotNil(tab.audio)
        XCTAssertFalse(tab.readsAudio, "no sound before the session")
        f.sessions.connect(tab, library: f.library)
        f.sessions.connect(tab, library: f.library)
        XCTAssertEqual(tab.audioStarts, 0)
        tab.graphics?.viewResized(pixels: CGSize(width: 1000, height: 700))
        await waitUntil { tab.phase == .closed(.network(kind: .refused)) }
        XCTAssertEqual(tab.phase, .closed(.network(kind: .refused)))
        XCTAssertEqual(tab.audioStarts, 1, "one session, one reader")
        XCTAssertFalse(tab.readsAudio, "a closed session's sound stops")

        // Reconnecting reads the new session's sound; "Off" reads none.
        f.sessions.connect(tab, library: f.library)
        XCTAssertTrue(tab.readsAudio)
        XCTAssertEqual(tab.audioStarts, 2)
        await waitUntil { tab.phase == .closed(.network(kind: .refused)) }
        XCTAssertEqual(tab.phase, .closed(.network(kind: .refused)))
        let target = Target.endpoint(host: host.id, endpoint: endpoint.id)
        XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target), protocol: .rdp).playsSound, true)
        f.library.setField(target, key: "rdp.audio", input: .set(value: .choice(id: "off")))
        XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target), protocol: .rdp).playsSound, false)
        f.sessions.connect(tab, library: f.library)
        XCTAssertFalse(tab.readsAudio)
        XCTAssertEqual(tab.audioStarts, 2)
        XCTAssertFalse(GraphicalSettings.standard.playsSound, "VNC has no sound")
        let (mac, vnc) = try computer("mac", port: 9, protocol: .vnc, in: f)
        f.sessions.open(host: mac, endpoint: vnc, library: f.library)
        XCTAssertNil(f.sessions.selected?.audio)
    }

    /// Only the selected tab's view is in a window, so a laid-out tab that
    /// connects again from elsewhere starts at its last size, not the screen's.
    func testALaidOutRemoteDesktopTabReconnectsAtItsLastSize() async throws {
        let f = try await fixture()
        f.sessions.layoutWait = .seconds(30)
        let (host, endpoint) = try computer("pc01", port: 9, protocol: .rdp, in: f)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)
        let graphics = try XCTUnwrap(tab.graphics)
        graphics.viewResized(pixels: CGSize(width: 1000, height: 700))
        await waitUntil { tab.phase == .closed(.network(kind: .refused)) }
        XCTAssertEqual(tab.phase, .closed(.network(kind: .refused)))
        // Off screen, the view has no window: its space falls back.
        graphics.space = { DisplaySpace(view: .zero, screen: CGSize(width: 3024, height: 1964), pointScale: 2) }
        let (other, ssh) = try computer("other", port: 9, in: f)
        f.sessions.open(host: other, endpoint: ssh, library: f.library)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        XCTAssertNotNil(tab.session, "a laid-out tab doesn't wait")
        let open = try XCTUnwrap(f.sessions.lastGraphicalOpen)
        XCTAssertEqual([open.width, open.height, open.scalePercent], [1000, 700, 200],
                       "the laid-out view's size, at the space's scale")
        await waitUntil { tab.phase == .closed(.network(kind: .refused)) }
        XCTAssertEqual(tab.phase, .closed(.network(kind: .refused)))
    }

    /// The `GraphicalOpen` a connecting tab sends, for each resolution and scaling.
    func testTheGraphicalOpenFollowsTheSettings() {
        let space = DisplaySpace(view: CGSize(width: 2000, height: 1200), screen: CGSize(width: 3024, height: 1964),
                                 pointScale: 2)
        func open(_ resolution: RdpResolution, _ scaling: DisplayScaling, layout: String = "auto") -> GraphicalOpen {
            var settings = GraphicalSettings.standard
            settings.rdp = RdpDisplay(resolution: resolution, scaling: scaling)
            settings.keyboardLayout = layout
            return SessionStore.graphicalOpen(settings: settings, space: space) { "de-CH" }
        }
        let fixed = RdpResolution.fixed(width: 1280, height: 720)
        let cases: [(RdpResolution, DisplayScaling, UInt32, UInt32, UInt32)] = [
            (.fitWindow, .auto, 2000, 1200, 200), (.fitWindow, .percent(150), 2000, 1200, 150),
            (.fitWindow, .lowResolution, 1000, 600, 100),
            (.matchDisplay, .auto, 3024, 1964, 200), (.matchDisplay, .percent(125), 3024, 1964, 125),
            (.matchDisplay, .lowResolution, 1512, 982, 100),
            (fixed, .auto, 1280, 720, 100), (fixed, .percent(200), 1280, 720, 200),
            (fixed, .lowResolution, 1280, 720, 100),
        ]
        for (resolution, scaling, width, height, scale) in cases {
            XCTAssertEqual(open(resolution, scaling),
                           GraphicalOpen(width: width, height: height, scalePercent: scale, keyboardLayout: "de-CH",
                                         phone: false),
                           "\(resolution) \(scaling)")
        }
        XCTAssertEqual(open(.fitWindow, .auto, layout: "fr-FR").keyboardLayout, "fr-FR", "the setting, unless auto")
        var phone = GraphicalSettings.standard
        phone.rdp = RdpDisplay()
        phone.phone = true
        XCTAssertTrue(SessionStore.graphicalOpen(settings: phone, space: space) { "de-CH" }.phone,
                      "Rust reconnects at the iPhone resolution")
        XCTAssertEqual(SessionStore.graphicalOpen(settings: .standard, space: space) { "de-CH" }, .ignored,
                       "VNC and Screen Sharing")
        var console = GraphicalSettings.standard
        console.sizesConsole = true
        XCTAssertEqual(SessionStore.graphicalOpen(settings: console, space: space) { "de-CH" },
                       GraphicalOpen(width: 2000, height: 1200, scalePercent: 100, keyboardLayout: "", phone: false),
                       "a Proxmox console opens at the view's size")
        let unlaid = DisplaySpace(view: .zero, screen: .zero, pointScale: 1)
        XCTAssertEqual(SessionStore.graphicalOpen(settings: console, space: unlaid) { "de-CH" }.width, 0)
    }

    /// Proxmox Console opens in a graphical tab, and its own errors reach the overlay.
    func testAProxmoxTabIsAGraphicalTab() async throws {
        let f = try await fixture()
        f.sessions.layoutWait = .milliseconds(10)
        let (host, endpoint) = try computer("pve", port: 9, protocol: .proxmox, in: f)
        XCTAssertTrue(ProtocolTag.all.contains(.proxmox), "offered in Add Connection")
        XCTAssertTrue(SessionStore.isGraphical(.proxmox))
        XCTAssertTrue(SessionStore.waitsForLayout(.proxmox))
        XCTAssertFalse(SessionStore.waitsForLayout(.vnc))
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)
        XCTAssertEqual(tab.title, "pve · PVC")
        XCTAssertNotNil(tab.graphics)
        XCTAssertTrue(tab.usesCertificates)
        XCTAssertNil(tab.audio)
        await waitUntil { if case .closed = tab.phase { true } else { false } }
        // No guest is chosen, so Rust stops before it connects.
        XCTAssertEqual(tab.phase, .closed(.internal(message: "Choose a guest in the inspector first.")))
        XCTAssertEqual(f.sessions.lastGraphicalOpen?.scalePercent, 100)
        XCTAssertEqual(f.sessions.lastGraphicalOpen?.keyboardLayout, "")
        XCTAssertNil(tab.guest)
        XCTAssertEqual(tab.guestName, "pve", "no guest: the computer's name")

        // A guest chosen since is read when the tab connects again.
        let web = ProxmoxGuestRecord(node: "pve2", vmid: 104, kind: .qemu, name: "web-01")
        try f.core.setProxmoxGuest(host: host.id, endpoint: endpoint.id, guest: web)
        f.sessions.connect(tab, library: f.library)
        XCTAssertEqual(tab.guest, web)
        XCTAssertEqual(tab.guestName, "web-01")
        tab.apply(.guestStatus(state: .running, uptimeSecs: 90))
        XCTAssertEqual(tab.guestStatus?.uptimeSecs, 90)
        XCTAssertFalse(tab.isGuestOff)
        tab.apply(.guestStatus(state: .stopped, uptimeSecs: 0))
        XCTAssertFalse(tab.isGuestOff, "a stopped status alone doesn't offer Start unless connected")
        tab.apply(.state(state: .connected))
        XCTAssertTrue(tab.isGuestOff)
    }

    func testAVNCTabAsksAboutEncryptionFirst() async throws {
        let f = try await fixture()
        let (host, endpoint) = try computer("vnc", port: 9, protocol: .vnc, in: f)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)
        XCTAssertEqual(tab.title, "vnc · VNC")
        XCTAssertNotNil(tab.graphics)
        XCTAssertNil(tab.terminal)
        await waitUntil { tab.prompt != nil }
        XCTAssertEqual(tab.prompt, .insecure(promptId: tab.prompt?.id ?? 0, host: "127.0.0.1", port: 9,
                                             kind: .unencrypted))
        tab.answerTrust(false)
        await waitUntil { tab.phase == .closed(.trustRejected) }
        XCTAssertEqual(tab.phase, .closed(.trustRejected), "declining closes, as for a host key")
    }

    func testAMemoryWarningLeavesTabsWithoutASessionAlone() async throws {
        let f = try await fixture()
        let (host, endpoint) = try computer("vnc", port: 9, protocol: .vnc, in: f)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)
        await waitUntil { tab.prompt != nil }
        tab.answerTrust(false)
        await waitUntil { tab.phase == .closed(.trustRejected) }
        let (other, ssh) = try computer("db", port: 9, in: f)
        f.sessions.open(host: other, endpoint: ssh, library: f.library)
        XCTAssertNotEqual(f.sessions.selected?.id, tab.id)
        XCTAssertFalse(try XCTUnwrap(tab.graphics).hasSource)
        f.sessions.didReceiveMemoryWarning()
        XCTAssertEqual(f.sessions.tabs.count, 2)
    }

    func testGraphicalTabsComeBackAndKeepTheirKind() async throws {
        let dir = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        do {
            let f = try await fixture(dataDir: dir)
            let (mac, sharing) = try computer("mac", port: 9, protocol: .screenSharing, in: f)
            f.sessions.open(host: mac, endpoint: sharing, library: f.library)
            let (db, ssh) = try computer("db", port: 9, in: f)
            f.sessions.open(host: db, endpoint: ssh, library: f.library)
        }
        let f = try await fixture(dataDir: dir)
        f.sessions.restoreIfNeeded(library: f.library)
        XCTAssertEqual(f.sessions.tabs.map(\.title), ["mac · Screen Sharing", "db · SSH"])
        let mac = f.sessions.tabs[0]
        XCTAssertNotNil(mac.graphics)
        XCTAssertTrue(mac.isScreenSharing)
        XCTAssertTrue(mac.tooltip.hasSuffix("Not encrypted"))
        XCTAssertNotNil(f.sessions.tabs[1].terminal)
        f.sessions.close(mac)
        XCTAssertEqual(f.sessions.tabs.map(\.hostName), ["db"])
    }

    func testGraphicalEventsReachTheView() throws {
        let tab = SessionTab(hostId: "h", endpointId: "e", hostName: "mac", graphical: .screenSharing,
                             settings: .standard)
        let graphics = try XCTUnwrap(tab.graphics)
        tab.apply(.desktopResized(width: 1440, height: 900))
        XCTAssertEqual(graphics.geometry.desktop, CGSize(width: 1440, height: 900))
        tab.apply(.cursor(width: 1, height: 1, hotspotX: 5, hotspotY: 5, rgba: Data(count: 4)))
        XCTAssertEqual(graphics.cursor?.hotspotX, 0, "clamped")
        tab.apply(.cursor(width: 0, height: 0, hotspotX: 0, hotspotY: 0, rgba: Data()))
        XCTAssertTrue(graphics.cursorHidden)
        tab.displayMode = .actualSize
        XCTAssertEqual(graphics.mode, .actualSize)
        XCTAssertFalse(graphics.live)
        tab.apply(.state(state: .connected))
        XCTAssertTrue(graphics.live)
        tab.apply(.closed(reason: .trustRejected))
        XCTAssertFalse(graphics.live)
        tab.apply(.insecurePrompt(promptId: 7, host: "mac", port: 5900, kind: .noPassword))
        XCTAssertEqual(tab.prompt?.id, 7)
    }

    func testTheRemoteClipboardReachesThePasteboard() async throws {
        let f = try await fixture()
        let (host, endpoint) = try computer("vnc", port: 9, protocol: .vnc, in: f)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let back = try XCTUnwrap(f.sessions.selected)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library, newTab: true)
        XCTAssertFalse(back.isFront())
        XCTAssertTrue(try XCTUnwrap(f.sessions.selected).isFront())

        let board = FakePasteboard()
        try XCTUnwrap(back.graphics).pasteboard = board
        back.apply(.clipboard(text: "copied"))
        XCTAssertEqual(board.text, ClipboardSync.platform.automatic ? "copied" : nil,
                       "iOS takes it only for the tab in front")
        f.sessions.select(back)
        back.apply(.clipboard(text: "again"))
        XCTAssertEqual(board.text, "again")
    }

    func testTheDisplayModeCanBecomeTheConnectionsDefault() async throws {
        let f = try await fixture()
        let (host, endpoint) = try computer("vnc", port: 9, protocol: .vnc, in: f)
        let target = Target.endpoint(host: host.id, endpoint: endpoint.id)
        f.library.setField(target, key: "vnc.view_only", input: .set(value: .bool(value: true)))
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)
        XCTAssertTrue(tab.viewOnly, "the toolbar shows the lock")
        XCTAssertTrue(tab.sendsClipboard, "the clipboard setting is on by default")
        XCTAssertEqual(tab.displayMode, .smartSizing)
        tab.displayMode = .actualSize
        XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target), protocol: .vnc).scaling, .smartSizing,
                       "changing the mode alone doesn't save it")
        f.sessions.saveDisplayModeAsDefault(tab, library: f.library)
        XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target), protocol: .vnc).scaling, .actualSize)
    }

    func testRemoteDesktopScalingAndDisplayModeCanBecomeTheConnectionsDefaults() async throws {
        let f = try await fixture()
        let (host, endpoint) = try computer("pc01", port: 9, protocol: .rdp, in: f)
        let target = Target.endpoint(host: host.id, endpoint: endpoint.id)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)
        XCTAssertEqual(tab.displayScaling, .auto)
        XCTAssertEqual(tab.graphics?.followsView, true, "Fit window is the built-in default")
        tab.displayScaling = .percent(200)
        XCTAssertEqual(tab.graphics?.displayScaling, .percent(200))
        XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target), protocol: .rdp).rdp?.scaling, .auto,
                       "changing the scaling alone doesn't save it")
        f.sessions.saveDisplayScalingAsDefault(tab, library: f.library)
        XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target), protocol: .rdp).rdp?.scaling, .percent(200))
        tab.displayScaling = .lowResolution
        f.sessions.saveDisplayScalingAsDefault(tab, library: f.library)
        XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target), protocol: .rdp).rdp?.scaling, .lowResolution)
        tab.displayMode = .actualSize
        f.sessions.saveDisplayModeAsDefault(tab, library: f.library)
        XCTAssertEqual(GraphicalSettings(model: f.library.inspector(target), protocol: .rdp).scaling, .actualSize)
    }

    func testFullScreenEndsWhenATerminalTabIsShown() async throws {
        let f = try await fixture()
        let (mac, sharing) = try computer("mac", port: 9, protocol: .screenSharing, in: f)
        let (db, ssh) = try computer("db", port: 9, in: f)
        f.sessions.open(host: db, endpoint: ssh, library: f.library)
        f.sessions.open(host: mac, endpoint: sharing, library: f.library)
        f.sessions.fullScreen = true
        f.sessions.selectNumber(1)
        XCTAssertFalse(f.sessions.fullScreen)
    }

    func testInsecurePromptsSayWhatIsntProtected() {
        XCTAssertTrue(InsecureKind.unencrypted.explanation(screenSharing: true)
            .contains("Your password is protected, but the screen and keyboard aren't."))
        XCTAssertTrue(InsecureKind.unencrypted.explanation(screenSharing: false)
            .contains("The screen, keyboard and password aren't protected."))
        XCTAssertEqual(InsecureKind.noPassword.explanation(screenSharing: false),
                       "This VNC server doesn't ask for a password.")
        XCTAssertEqual(InsecureKind.unencrypted.confirmTitle, "Continue")
        XCTAssertEqual(InsecureKind.noPassword.confirmTitle, "Connect")
    }

    func testARefusedConnectionShowsWhy() async throws {
        let f = try await fixture()
        let (host, endpoint) = try computer("closed", port: 9, in: f)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)
        await waitUntil { tab.phase == .closed(.network(kind: .refused)) }
        XCTAssertEqual(tab.phase, .closed(.network(kind: .refused)))
    }

    func testSelectingAndReordering() async throws {
        let f = try await fixture()
        for name in ["a", "b", "c"] {
            let (host, endpoint) = try computer(name, port: 9, in: f)
            f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        }
        let names = { f.sessions.tabs.map(\.hostName) }
        XCTAssertEqual(f.sessions.selected?.hostName, "c")
        f.sessions.selectNumber(1)
        XCTAssertEqual(f.sessions.selected?.hostName, "a")
        f.sessions.selectNumber(9)
        XCTAssertEqual(f.sessions.selected?.hostName, "c", "⌘9 is the last tab")
        f.sessions.selectNext()
        XCTAssertEqual(f.sessions.selected?.hostName, "a", "next wraps around")
        f.sessions.selectPrevious()
        XCTAssertEqual(f.sessions.selected?.hostName, "c")
        f.sessions.move(f.sessions.tabs[2], to: f.sessions.tabs[0])
        XCTAssertEqual(names(), ["c", "a", "b"])
        f.sessions.move(f.sessions.tabs[0], to: f.sessions.tabs[2])
        XCTAssertEqual(names(), ["a", "b", "c"])
    }

    func testPickingATabShowsItsConnectionInTheInspector() async throws {
        let f = try await fixture()
        f.sessions.libraryFor = { [library = f.library] _ in library }
        let (a, aEndpoint) = try computer("a", port: 9, in: f)
        let (b, bEndpoint) = try computer("b", port: 9, in: f)
        f.library.selection = .node(a.id)
        f.sessions.open(host: a, endpoint: aEndpoint, library: f.library)
        XCTAssertEqual(f.library.selection, .node(a.id), "connecting from a computer's row keeps that row")
        f.sessions.open(host: b, endpoint: bEndpoint, library: f.library)
        XCTAssertEqual(f.library.selection, .endpoint(host: b.id, endpoint: bEndpoint.id))
        f.sessions.select(f.sessions.tabs[0])
        XCTAssertEqual(f.library.selection, .endpoint(host: a.id, endpoint: aEndpoint.id))
        f.sessions.selectNext()
        XCTAssertEqual(f.library.selection, .endpoint(host: b.id, endpoint: bEndpoint.id))
        // Clicking the tab that is already showing brings its connection back.
        f.library.selection = .node(a.id)
        f.sessions.select(f.sessions.tabs[1])
        XCTAssertEqual(f.library.selection, .endpoint(host: b.id, endpoint: bEndpoint.id))
        // iPhone: the selection is the folder on screen and stays.
        f.store.workspace.selectsNewItems = false
        f.sessions.select(f.sessions.tabs[0])
        XCTAssertEqual(f.library.selection, .endpoint(host: b.id, endpoint: bEndpoint.id))
    }

    func testClosingAsksOnlyForConnectedTabsAndSelectsANeighbour() async throws {
        let f = try await fixture()
        for name in ["a", "b"] {
            let (host, endpoint) = try computer(name, port: 9, in: f)
            f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        }
        let b = try XCTUnwrap(f.sessions.selected)
        b.phase = .connected
        f.sessions.requestClose(b)
        XCTAssertEqual(f.sessions.pendingClose?.id, b.id, "a connected tab asks first")
        f.sessions.close(b)
        XCTAssertNil(f.sessions.pendingClose)
        XCTAssertEqual(f.sessions.selected?.hostName, "a")

        defaults.set(false, forKey: SessionStore.confirmCloseKey)
        let a = try XCTUnwrap(f.sessions.selected)
        a.phase = .connected
        f.sessions.requestClose(a)
        XCTAssertNil(f.sessions.pendingClose, "the setting turns the question off")
        XCTAssertTrue(f.sessions.tabs.isEmpty)
        XCTAssertNil(f.sessions.selectedId)
    }

    func testDuplicateTabsAndPendingSelectionSurvivePartialRestore() async throws {
        let dir = URL(filePath: TestVault.freshDir())
        let f = try await fixture(dataDir: dir)
        let (a, ea) = try computer("a", port: 9, in: f)
        let (b, eb) = try computer("b", port: 9, in: f)
        let other = LibraryStore(core: f.core, vaultId: "other")
        let first = TabsFile.Entry(vaultId: f.library.vaultId, hostId: a.id, endpointId: ea.id)
        let second = TabsFile.Entry(vaultId: other.vaultId, hostId: b.id, endpointId: eb.id)
        let file = dir.appending(path: TabsFile.fileName)
        for selected in 0...2 {
            let original = TabsFile(tabs: [first, second, first], selected: selected)
            original.save(to: file)
            let sessions = SessionStore(dataDir: dir)
            sessions.restoreIfNeeded(library: other)
            XCTAssertEqual(sessions.tabs.map(\.hostName), ["b"])
            XCTAssertEqual(TabsFile.load(from: file), original)
            sessions.restoreIfNeeded(library: f.library)
            XCTAssertEqual(sessions.tabs.map(\.hostName), ["a", "b", "a"])
            XCTAssertEqual(sessions.selectedId, sessions.tabs[selected].id)
            XCTAssertEqual(TabsFile.load(from: file), original)
        }
        let sessions = SessionStore(dataDir: dir)
        sessions.restoreIfNeeded(library: other)
        sessions.select(try XCTUnwrap(sessions.selected))
        sessions.restoreIfNeeded(library: f.library)
        XCTAssertEqual(sessions.selectedId, sessions.tabs[1].id, "explicit selection overrides the pending one")
        XCTAssertEqual(TabsFile.load(from: file)?.selected, 1)
    }

    func testSurvivingTabUsesTheCurrentLibraryAfterUnlock() async throws {
        let f = try await fixture()
        let (host, endpoint) = try computer("a", port: 9, in: f)
        let sessions = try XCTUnwrap(f.store.sessions)
        sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(sessions.selected)
        tab.shutDown()
        f.store.lock()
        let input = CredentialInput(name: "a", username: "user", domain: nil, secret: .password(password: "pw"))
        XCTAssertEqual(tab.saveForMeHandler?(input), "Unlock the vault to save this sign-in.")
        _ = await f.store.unlockWithPassphrase("pw")
        let current = try XCTUnwrap(f.store.library)
        XCTAssertFalse(current === f.library)
        current.access = VaultAccess(role: .viewer, scope: .none, canEdit: false,
                                     canCreateCredentials: false, canManage: false)
        XCTAssertEqual(tab.accessProvider()?.role, .viewer)
        XCTAssertNotEqual(tab.saveForMeHandler?(input), "Unlock the vault to save this sign-in.")
    }

    func testTabsComeBackDisconnectedAndTrashedOnesCanOnlyClose() async throws {
        let dir = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        var trashedId = ""
        do {
            let f = try await fixture(dataDir: dir)
            for name in ["kept", "trashed", "deleted"] {
                let (host, endpoint) = try computer(name, port: 9, in: f)
                f.sessions.open(host: host, endpoint: endpoint, library: f.library)
                if name == "trashed" { trashedId = host.id }
            }
            f.sessions.selectNumber(1)
            let deleted = try XCTUnwrap(f.library.children(of: nil).first { $0.name == "deleted" })
            f.library.trash([deleted.id])
            f.library.emptyTrash()
            f.library.trash([trashedId])
        }
        let f = try await fixture(dataDir: dir)
        f.sessions.restoreIfNeeded(library: f.library)
        XCTAssertEqual(f.sessions.tabs.map(\.hostName), ["kept", "trashed"], "deleted connections are dropped")
        XCTAssertEqual(f.sessions.tabs[0].phase, .notConnected)
        XCTAssertEqual(f.sessions.tabs[1].phase, .unavailable("This connection is in the Trash."))
        XCTAssertEqual(f.sessions.selected?.hostName, "kept")
        f.sessions.restoreIfNeeded(library: f.library)
        XCTAssertEqual(f.sessions.tabs.count, 2, "restores once per launch")
    }

    func testNoticesAreKeptForTheBannerAndSurviveOutput() async throws {
        let tab = SessionTab(hostId: "h", endpointId: "e", hostName: "db01", protocolTitle: "SSH",
                             appearance: .standard)
        tab.apply(.notice(message: "Halo couldn't save the password."))
        tab.apply(.output(bytes: Data("hi".utf8)))
        XCTAssertEqual(tab.notice, "Halo couldn't save the password.")
        tab.apply(.state(state: .connected))
        XCTAssertEqual(tab.phase, .connected)
        XCTAssertEqual(tab.notice, "Halo couldn't save the password.")
    }

    func testAppearanceComesFromTheConnectionSettings() async throws {
        let f = try await fixture()
        let (host, endpoint) = try computer("styled", port: 9, in: f)
        let target = Target.endpoint(host: host.id, endpoint: endpoint.id)
        XCTAssertEqual(TerminalAppearance(model: f.library.inspector(target)), .standard)
        f.library.setField(target, key: "ssh.theme", input: .set(value: .choice(id: "dracula")))
        f.library.setField(target, key: "ssh.font_size", input: .set(value: .integer(value: 16)))
        let appearance = TerminalAppearance(model: f.library.inspector(target))
        XCTAssertEqual(appearance.theme, .dracula)
        XCTAssertEqual(appearance.fontSize, 16)
        XCTAssertEqual(appearance.fontFamily, "SF Mono")
    }

    /// End to end against `test-sshd` (CI starts it; locally run
    /// `cargo run -p halo-ssh-testserver --bin test-sshd`). Skipped when it isn't running.
    func testSignInSavesTheCredentialAndConnects() async throws {
        try XCTSkipUnless(TestServer.isRunning, "test-sshd isn't listening on 127.0.0.1:2222")
        let f = try await fixture()
        let (host, endpoint) = try computer("local", port: 2222, in: f)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)

        await waitUntil { if case .trust? = tab.prompt { true } else { false } }
        tab.answerTrust(true)
        await waitUntil { if case .credential? = tab.prompt { true } else { false } }
        guard case .credential(_, _, let reason, let canSave, _, _)? = tab.prompt else {
            return XCTFail("expected a credential prompt, got \(String(describing: tab.prompt))")
        }
        XCTAssertEqual(reason, .missing)
        XCTAssertTrue(canSave)
        tab.answerCredential(CredentialAnswer(username: "halo", secret: "halo-test", save: true))
        await waitUntil { tab.phase == .connected }
        XCTAssertEqual(tab.phase, .connected)
        // test-sshd echoes its input, so typed text must come back onto the screen.
        tab.terminal?.type(Array("echo hello\r".utf8))
        await waitUntil { Self.screen(of: tab).contains("hello") }
        XCTAssertTrue(Self.screen(of: tab).contains("hello"))
        await waitUntil { f.library.credentials.contains { $0.name == "halo@127.0.0.1" } }
        XCTAssertTrue(f.library.credentials.contains { $0.name == "halo@127.0.0.1" })
        f.sessions.close(tab)
    }

    /// End to end against `test-rdpd` (locally run
    /// `cargo run -p halo-rdp-testserver --bin test-rdpd`; CI starts it from Plan E3):
    /// the certificate prompt, NLA sign-in, the first frame through the real
    /// renderer, then a resize with a new scale. Skipped when it isn't running.
    func testRemoteDesktopTrustsSignsInAndDrawsTheTestPatternThroughAResize() async throws {
        try XCTSkipUnless(TestServer.rdpIsRunning, "test-rdpd isn't listening on 127.0.0.1:3390")
        let f = try await fixture()
        let (host, endpoint) = try computer("rdpd", port: 3390, protocol: .rdp, in: f)
        // The log covers the server's life: earlier runs are in it too.
        let before = TestServer.rdpLog()
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)
        // test-rdpd sends a tone: into a fake output, so nothing sounds.
        try XCTUnwrap(tab.audio).output = FakeAudioOutput()
        let graphics = try XCTUnwrap(tab.graphics)
        try XCTSkipUnless(graphics.canDraw, "no Metal device")
        // The tab waits for its view; laid out at 800 × 600 pixels at 100%,
        // the session starts at that size.
        graphics.space = { DisplaySpace(view: CGSize(width: 800, height: 600), screen: .zero, pointScale: 1) }
        graphics.viewResized(pixels: CGSize(width: 800, height: 600))

        await waitForCertificatePrompt(tab, in: f)
        guard case .certificate(_, let details)? = tab.prompt else {
            return XCTFail("expected a certificate prompt, got \(String(describing: tab.prompt))")
        }
        XCTAssertEqual(details.kind, .new)
        XCTAssertFalse(details.trustedBySystem, "test-rdpd's certificate is its own")
        XCTAssertEqual(details.sha256.count, 32 * 3 - 1, "SHA-256 as hex pairs with colons")
        tab.answerTrust(true)
        await waitUntil { if case .credential? = tab.prompt { true } else { false } }
        tab.answerCredential(CredentialAnswer(username: "halo", secret: "halo-test", save: false))
        await waitUntil { tab.phase == .connected }
        XCTAssertEqual(tab.phase, .connected)
        await waitUntil { graphics.geometry.desktop == CGSize(width: 800, height: 600) }
        XCTAssertEqual(graphics.geometry.desktop, CGSize(width: 800, height: 600))
        let first = await drawsThePattern(graphics)
        XCTAssertTrue(first, "the first frame matches the test pattern")

        // A smaller view at 150%: the remote follows at once, with a new epoch.
        graphics.viewResized(pixels: CGSize(width: 640, height: 480))
        tab.displayScaling = .percent(150)
        await waitUntil { graphics.geometry.desktop == CGSize(width: 640, height: 480) }
        XCTAssertEqual(graphics.geometry.desktop, CGSize(width: 640, height: 480))
        let resized = await drawsThePattern(graphics)
        XCTAssertTrue(resized, "the resized frame matches too")
        // This session's Display Control requests: the resize once, not the first size.
        let log = TestServer.rdpLog()
        func added(_ prefix: String) -> Int {
            TestServer.lines(in: log, startingWith: prefix) - TestServer.lines(in: before, startingWith: prefix)
        }
        XCTAssertEqual(added("size 640 480 150"), 1, log)
        XCTAssertEqual(added("size 800 600"), 0, "the session started at the view's size: \(log)")
        f.sessions.close(tab)
    }

    /// End to end against `test-rdpd` (CI starts it from Plan E3): Send Keys,
    /// typed text, a click and Paste to Remote reach the server, as its log
    /// shows, and its tone reaches the tab in front, which plays it (here into
    /// a fake output, so nothing sounds). Skipped when it isn't running.
    func testRemoteDesktopInputReachesTheServerAndItsSoundPlaysInFront() async throws {
        try XCTSkipUnless(TestServer.rdpIsRunning, "test-rdpd isn't listening on 127.0.0.1:3390")
        let f = try await fixture()
        let (host, endpoint) = try computer("rdpd", port: 3390, protocol: .rdp, in: f)
        let before = TestServer.rdpLog()
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)
        let graphics = try XCTUnwrap(tab.graphics)
        let audio = try XCTUnwrap(tab.audio)
        let output = FakeAudioOutput()
        audio.output = output
        graphics.space = { DisplaySpace(view: CGSize(width: 800, height: 600), screen: .zero, pointScale: 1) }
        graphics.viewResized(pixels: CGSize(width: 800, height: 600))
        await waitForCertificatePrompt(tab, in: f)
        tab.answerTrust(true)
        await waitUntil { if case .credential? = tab.prompt { true } else { false } }
        tab.answerCredential(CredentialAnswer(username: "halo", secret: "halo-test", save: false))
        await waitUntil { tab.phase == .connected }
        XCTAssertEqual(tab.phase, .connected)
        await waitUntil { graphics.geometry.desktop == CGSize(width: 800, height: 600) }

        // The server's 44.1 kHz stereo tone plays while the tab is in front...
        await waitUntil { output.scheduled.count >= 5 }
        XCTAssertGreaterThanOrEqual(output.scheduled.count, 5)
        XCTAssertEqual(output.starts.first?.0, 44_100)
        XCTAssertEqual(output.starts.first?.1, 2)
        XCTAssertTrue(tab.readsAudio)
        // ...and a tab in the back reads its sound and discards it.
        tab.isFront = { false }
        let received = audio.received
        await waitUntil { audio.received >= received + 5 }
        XCTAssertGreaterThanOrEqual(audio.received, received + 5)
        XCTAssertFalse(audio.isPlaying)
        XCTAssertEqual(output.stops, 1)

        // Ctrl+Alt+Del from Send Keys, typed text, a click and Paste to Remote.
        let now = ProcessInfo.processInfo.systemUptime
        graphics.send(KeyCombo.windowsKeys[0])
        graphics.type("é")
        graphics.pointerMoved(to: CGPoint(x: 100, y: 50), at: now)
        graphics.button(.left, down: true, at: now)
        graphics.button(.left, down: false, at: now)
        let text = "Grüße 你好 \(UUID().uuidString.prefix(8))"
        graphics.pasteToRemote(text)
        let expected = [
            "key 1 1d 0", "key 1 38 0", "key 1 53 1", "key 0 53 1", "key 0 38 0", "key 0 1d 0",
            "uni 1 e9", "uni 0 e9", "ptr left 1 100 50", "ptr left 0 100 50", "cut \(text)",
        ]
        func added(_ line: String) -> Int {
            let count = { (log: String) in log.split(separator: "\n").filter { $0 == line }.count }
            return count(TestServer.rdpLog()) - count(before)
        }
        await waitUntil { expected.allSatisfy { added($0) >= 1 } }
        for line in expected {
            XCTAssertEqual(added(line), 1, "\(line) in \(TestServer.rdpLog().suffix(400))")
        }
        f.sessions.close(tab)
        XCTAssertFalse(tab.readsAudio)
    }

    /// A Proxmox connection with test-pved's token, saved on the connection.
    private func proxmoxComputer(in f: Fixture, token: Bool = true) throws -> (NodeRow, EndpointRow) {
        let (host, endpoint) = try computer("pved", port: 8007, protocol: .proxmox, in: f)
        if token {
            XCTAssertTrue(f.library.createCredential(CredentialInput(
                name: "pved", username: "halo@pve!test", domain: nil,
                secret: .password(password: "halo-test-secret"))))
            let id = try XCTUnwrap(f.library.credentials.first { $0.name == "pved" }?.id)
            f.library.setCredential(.endpoint(host: host.id, endpoint: endpoint.id), choice: .saved(id: id))
        }
        return (host, endpoint)
    }

    /// End to end against `test-pved` (locally run
    /// `cargo run -p halo-proxmox-testserver --bin test-pved`; CI starts it from Plan G1):
    /// the picker asks about the certificate, lists the guests and saves one;
    /// its console draws the test pattern; Stop leaves the off screen and
    /// Start brings the console back. Skipped when it isn't running.
    func testProxmoxPickerConsoleAndPower() async throws {
        try XCTSkipUnless(TestServer.pvedIsRunning, "test-pved isn't listening on 127.0.0.1:8007")
        let f = try await fixture()
        let (host, endpoint) = try proxmoxComputer(in: f)

        let picker = GuestPickerModel(endpointId: endpoint.id)
        await picker.load(f.library)
        guard case .failed(let error) = picker.phase, let certificate = error.certificate else {
            return XCTFail("expected a certificate to trust, got \(picker.phase)")
        }
        XCTAssertEqual(certificate.kind, .new)
        XCTAssertEqual(certificate.server, .proxmox)
        await picker.trust(certificate, library: f.library)
        XCTAssertEqual(picker.shown.map(\.vmid), [100, 101, 200])
        XCTAssertEqual(picker.shown.map(\.name), ["web-01", "db-01", "dns"])
        XCTAssertEqual(picker.shown.map(\.kind), [.qemu, .qemu, .lxc])
        let web = try XCTUnwrap(picker.shown.first)
        XCTAssertTrue(f.library.setProxmoxGuest(host: host.id, endpoint: endpoint.id, guest: web.record))

        let before = TestServer.pvedLog()
        f.sessions.layoutWait = .milliseconds(10)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)
        let graphics = try XCTUnwrap(tab.graphics)
        try XCTSkipUnless(graphics.canDraw, "no Metal device")
        // The picker pinned the certificate and the token is saved: no prompts.
        await waitUntil { tab.phase == .connected }
        XCTAssertEqual(tab.phase, .connected)
        XCTAssertNil(tab.prompt)
        XCTAssertEqual(tab.guestName, "web-01")
        await waitUntil { tab.guestStatus?.state == .running }
        XCTAssertEqual(tab.guestStatus?.state, .running)
        let drawn = await drawsThePattern(graphics)
        XCTAssertTrue(drawn, "the console draws the test pattern")

        tab.power(.stop)
        await waitUntil { tab.phase == .guestOff }
        XCTAssertEqual(tab.phase, .guestOff)
        XCTAssertTrue(tab.isGuestOff)
        tab.power(.start)
        XCTAssertTrue(tab.starting)
        await waitUntil { tab.phase == .connected }
        XCTAssertEqual(tab.phase, .connected)
        XCTAssertFalse(tab.starting)

        let log = TestServer.pvedLog()
        func added(_ prefix: String) -> Int {
            TestServer.lines(in: log, startingWith: prefix) - TestServer.lines(in: before, startingWith: prefix)
        }
        XCTAssertEqual(added("POST /nodes/pve1/qemu/100/status/stop 200 halo@pve!test"), 1)
        XCTAssertEqual(added("POST /nodes/pve1/qemu/100/status/start 200 halo@pve!test"), 1)
        f.sessions.close(tab)
    }

    /// A stopped guest asks before it's started; the token is asked for when
    /// none is saved, and the session's certificate prompt says "server".
    func testProxmoxAsksForTheCertificateTokenAndStart() async throws {
        try XCTSkipUnless(TestServer.pvedIsRunning, "test-pved isn't listening on 127.0.0.1:8007")
        let f = try await fixture()
        let (host, endpoint) = try proxmoxComputer(in: f, token: false)
        let db = ProxmoxGuestRecord(node: "pve1", vmid: 101, kind: .qemu, name: "db-01")
        XCTAssertTrue(f.library.setProxmoxGuest(host: host.id, endpoint: endpoint.id, guest: db))
        f.sessions.layoutWait = .milliseconds(10)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)

        await waitForCertificatePrompt(tab, in: f)
        guard case .certificate(_, let details)? = tab.prompt else {
            return XCTFail("expected a certificate prompt, got \(String(describing: tab.prompt))")
        }
        XCTAssertEqual(details.server, .proxmox)
        XCTAssertEqual(details.wording(now: .now).title, "Trust This Server?")
        tab.answerTrust(true)
        await waitUntil { if case .credential? = tab.prompt { true } else { false } }
        guard case .credential(_, let kind, _, _, _, _)? = tab.prompt else { return XCTFail("no token prompt") }
        XCTAssertEqual(kind, .apiToken(idHint: nil))
        tab.answerCredential(CredentialAnswer(username: "halo@pve!test", secret: "halo-test-secret", save: false))
        await waitUntil { if case .startGuest? = tab.prompt { true } else { false } }
        XCTAssertEqual(tab.prompt, .startGuest(promptId: tab.prompt?.id ?? 0, name: "db-01"))
        tab.answerTrust(false)
        await waitUntil { tab.phase == .notConnected }
        XCTAssertEqual(tab.phase, .notConnected, "Cancel leaves a tab that can connect again")

        // Again: the certificate is pinned now, the token isn't saved, and Start starts db-01.
        f.sessions.connect(tab, library: f.library)
        await waitUntil { if case .credential? = tab.prompt { true } else { false } }
        tab.answerCredential(CredentialAnswer(username: "halo@pve!test", secret: "halo-test-secret", save: false))
        await waitUntil { if case .startGuest? = tab.prompt { true } else { false } }
        tab.answerTrust(true)
        await waitUntil { tab.phase == .connected }
        XCTAssertEqual(tab.phase, .connected)

        // Leave db-01 stopped for the next run.
        tab.power(.stop)
        await waitUntil { tab.phase == .guestOff }
        XCTAssertEqual(tab.phase, .guestOff)
        f.sessions.close(tab)
    }

    /// Ticks the tab's controller until the renderer draws the test pattern at
    /// the current desktop size, 1:1.
    private func drawsThePattern(_ graphics: GraphicalController) async -> Bool {
        for _ in 0..<200 {
            graphics.tick(now: ProcessInfo.processInfo.systemUptime)
            graphics.renderer?.waitForUploads()
            let desktop = graphics.geometry.desktop
            let (w, h) = (Int(desktop.width), Int(desktop.height))
            if w > 1, let renderer = graphics.renderer, renderer.texture?.width == w,
               renderer.texture?.height == h {
                let out = renderer.render(DisplayGeometry(desktop: desktop, view: desktop, mode: .actualSize))
                var want = [UInt8]()
                want.reserveCapacity(w * h * 4)
                for y in 0..<h {
                    for x in 0..<w {
                        var px = TestFramebuffer.pattern(x: x, y: y)
                        px[3] = 255
                        want.append(contentsOf: px)
                    }
                }
                if out == want { return true }
            }
            try? await Task.sleep(for: .milliseconds(50))
        }
        return false
    }

    /// End to end against `test-vncd` (locally run
    /// `cargo run -p halo-vnc-testserver --bin test-vncd`; CI starts it from Plan D3).
    /// Skipped when it isn't running.
    func testScreenSharingSignInDrawsTheTestPatternThroughAResize() async throws {
        try XCTSkipUnless(TestServer.vncIsRunning, "test-vncd isn't listening on 127.0.0.1:5959")
        let f = try await fixture()
        let (host, endpoint) = try computer("vncd", port: 5959, protocol: .screenSharing, in: f)
        f.sessions.open(host: host, endpoint: endpoint, library: f.library)
        let tab = try XCTUnwrap(f.sessions.selected)
        let graphics = try XCTUnwrap(tab.graphics)
        try XCTSkipUnless(graphics.canDraw, "no Metal device")

        await waitUntil { if case .insecure? = tab.prompt { true } else { false } }
        tab.answerTrust(true)
        await waitUntil { if case .credential? = tab.prompt { true } else { false } }
        tab.answerCredential(CredentialAnswer(username: "halo", secret: "halo-test", save: false))
        await waitUntil { tab.phase == .connected }
        XCTAssertEqual(tab.phase, .connected)
        let first = await drawsThePattern(graphics)
        XCTAssertTrue(first, "the first frame matches the test pattern")

        // The view changes size: after the delay the remote follows, with a new epoch.
        graphics.viewResized(pixels: CGSize(width: 640, height: 480))
        await waitUntil { graphics.geometry.desktop == CGSize(width: 640, height: 480) }
        XCTAssertEqual(graphics.geometry.desktop, CGSize(width: 640, height: 480))
        let resized = await drawsThePattern(graphics)
        XCTAssertTrue(resized, "the resized frame matches too")
        f.sessions.close(tab)
    }
}

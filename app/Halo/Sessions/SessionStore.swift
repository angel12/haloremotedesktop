import Foundation
import Network
import Observation
#if os(iOS)
import UIKit
#endif

/// A request to show a connection's settings (from a tab's Edit Connection).
struct EditRequest: Identifiable, Equatable {
    let id = UUID()
    let vault: String
    let host: String
    let endpoint: String
}

/// The open tabs, across vaults. Lives as long as the app, so sessions keep running
/// while vaults are locked; the lock screen covers them. Sessions open through the
/// library (`library.core`) of the tab's vault.
@MainActor
@Observable
final class SessionStore {
    private(set) var tabs: [SessionTab] = []
    var selectedId: SessionTab.ID? {
        didSet {
            selected?.bell = false
            // Full screen is for remote screens.
            if selected?.graphics == nil { fullScreen = false }
            save()
        }
    }
    /// iPhone and iPad: the selected remote screen fills the window (tabs, the
    /// sidebar and the status bar hide). The Mac uses window full screen.
    var fullScreen = false
    /// iPhone: the sessions screen is in front of the tree.
    var showingSessions = false
    /// Set by Edit Connection; the main view shows that connection's settings.
    var editRequest: EditRequest?
    /// A connected tab waiting for the user to confirm closing it.
    var pendingClose: SessionTab?

    @ObservationIgnored private let tabsURL: URL?
    @ObservationIgnored private let defaults: UserDefaults
    /// Saved tabs of vaults that haven't unlocked yet this launch, in file order; nil
    /// until the file is read.
    @ObservationIgnored private var pending: [TabsFile.Entry]?
    /// The saved file's selected entry, selected when its vault restores.
    @ObservationIgnored private var pendingSelection: TabsFile.Entry?
    /// The saved file's entries as read at launch, and each restored tab's place in it,
    /// to keep the order across vaults.
    @ObservationIgnored private var fileOrder: [TabsFile.Entry] = []
    @ObservationIgnored private var savedIndex: [SessionTab.ID: Int] = [:]
    @ObservationIgnored private var restoredVaults: Set<String> = []
    @ObservationIgnored private var monitor: NWPathMonitor?
    @ObservationIgnored private var networkAvailable: Bool?
    @ObservationIgnored private var memoryWarnings: NSObjectProtocol?
    #if os(iOS)
    @ObservationIgnored private var backgroundTask: UIBackgroundTaskIdentifier = .invalid
    #endif

    static let confirmCloseKey = "confirmCloseConnectedTab"
    /// iOS: more graphical tabs than this get a memory warning (spec §7).
    static let graphicalTabWarning = 6

    /// Every vault's open core, for network changes (AppStore sets it).
    @ObservationIgnored var cores: () -> [HaloCore] = { [] }
    /// An unlocked vault's library, by vault id.
    @ObservationIgnored var libraryFor: (String) -> LibraryStore? = { _ in nil }
    /// A vault's name, by id.
    @ObservationIgnored var vaultName: (String) -> String? = { _ in nil }
    /// True with more than one vault: tabs then name theirs.
    @ObservationIgnored var showsVaultNames: () -> Bool = { false }

    /// `dataDir` nil keeps tabs in memory only (tests).
    init(dataDir: URL?, defaults: UserDefaults = .standard) {
        tabsURL = dataDir?.appending(path: TabsFile.fileName)
        self.defaults = defaults
    }

    var selected: SessionTab? { tabs.first { $0.id == selectedId } }

    /// Tabs with a working connection, for the quit confirmation.
    var connectedCount: Int { tabs.filter { $0.phase == .connected }.count }

    /// "Confirm before closing a connected tab" (Settings), on unless turned off.
    var confirmsClose: Bool {
        defaults.object(forKey: Self.confirmCloseKey) as? Bool ?? true
    }

    // MARK: Opening

    /// The connection a tap opens: the default one, else the first.
    static func defaultEndpoint(of row: NodeRow) -> EndpointRow? {
        row.endpoints.first(where: \.isDefault) ?? row.endpoints.first
    }

    /// Every protocol connects: SSH, Remote Desktop, VNC, Screen Sharing, Proxmox Console and GL.iNet / PiKVM.
    static func canConnect(_ endpoint: EndpointRow) -> Bool { true }

    static func isGraphical(_ tag: ProtocolTag) -> Bool { tag != .ssh }

    /// RDP and Proxmox start at the view's size, so a new tab waits for its layout.
    static func waitsForLayout(_ tag: ProtocolTag) -> Bool { tag == .rdp || tag == .proxmox }

    /// Opens a connection: focuses its existing tab unless `newTab`, else adds one and connects.
    func open(host: NodeRow, endpoint: EndpointRow, library: LibraryStore, newTab: Bool = false) {
        guard Self.canConnect(endpoint) else { return }
        if !newTab, let existing = tabs.first(where: { $0.endpointId == endpoint.id && $0.vaultId == library.vaultId }) {
            select(existing)
            if !existing.phase.isLive, existing.prompt == nil { connect(existing, library: library) }
            return
        }
        let tab = makeTab(vaultId: library.vaultId, hostId: host.id, endpoint: endpoint, hostName: host.name,
                          library: library)
        tabs.append(tab)
        select(tab)
        connect(tab, library: library)
        #if os(iOS)
        if tab.graphics != nil, tabs.filter({ $0.graphics != nil }).count > Self.graphicalTabWarning {
            tab.notice = "More than \(Self.graphicalTabWarning) screens are open. "
                + "If memory runs short, background screens are redrawn when you return to them."
        }
        #endif
    }

    /// A computer's running tab, to switch to instead of connecting again: the
    /// selected one if it's for this computer, else its default connection's,
    /// else the first. Nil when none of the computer's tabs is live.
    func liveTab(host: String, vault: String? = nil, defaultEndpoint: String? = nil) -> SessionTab? {
        let live = tabs.filter { $0.hostId == host && (vault == nil || $0.vaultId == vault) && $0.phase.isLive }
        return live.first { $0.id == selectedId }
            ?? live.first { $0.endpointId == defaultEndpoint }
            ?? live.first
    }

    /// Connect on a computer (double-click, ⌘↩, a tap): switches to its running
    /// tab if it has one, whichever connection it uses; else opens its default connection.
    func open(host: NodeRow, library: LibraryStore) {
        let endpoint = Self.defaultEndpoint(of: host)
        if let tab = liveTab(host: host.id, vault: library.vaultId, defaultEndpoint: endpoint?.id) {
            select(tab)
            return
        }
        guard let endpoint else { return }
        open(host: host, endpoint: endpoint, library: library)
    }

    /// The sidebar's green dot: a computer, or one of its connections, has a connected tab.
    func isConnected(host: String, endpoint: String? = nil, vault: String? = nil) -> Bool {
        tabs.contains {
            $0.hostId == host && (endpoint == nil || $0.endpointId == endpoint)
                && (vault == nil || $0.vaultId == vault) && $0.phase == .connected
        }
    }

    /// Starts a new session for the tab (Connect, Reconnect). Its scrollback or last frame stays.
    /// An RDP or Proxmox tab whose view hasn't been laid out yet (it has just
    /// opened) waits for its size, at most `layoutWait`, so the desktop starts at it.
    /// One laid out before starts at once, at its last size, even off screen.
    func connect(_ tab: SessionTab, library: LibraryStore) {
        guard owns(tab, library) else { return }
        if let row = library.row(tab.hostId) { tab.hostName = row.name }
        if tab.endpointProtocol == .proxmox {
            tab.guest = library.proxmoxGuest(host: tab.hostId, endpoint: tab.endpointId)
        }
        guard Self.waitsForLayout(tab.endpointProtocol), let graphics = tab.graphics, !graphics.hasLayout else {
            return openSession(tab, library: library)
        }
        tab.detach()
        tab.prompt = nil
        tab.phase = .connecting
        let wait = layoutWait
        tab.pendingConnect = Task { [weak self, weak tab, weak library] in
            _ = await graphics.waitForLayout(limit: wait)
            guard let self, let tab, let library, !Task.isCancelled else { return }
            self.openSession(tab, library: library)
        }
    }

    /// The last `GraphicalOpen` a tab connected with (tests read it).
    @ObservationIgnored private(set) var lastGraphicalOpen: GraphicalOpen?

    /// RDP and Proxmox: how long a connecting tab waits for its view's first layout before
    /// it falls back to its window's or the screen's size.
    var layoutWait: Duration = .seconds(1)

    /// RDP connects at its "Resolution on iPhone" setting (tests set it).
    var isPhone: Bool = {
        #if os(iOS)
        UIDevice.current.userInterfaceIdiom == .phone
        #else
        false
        #endif
    }()

    /// What `openGraphical` is given: RDP's first size, scale and keyboard
    /// layout from its settings and where the view is; Proxmox's console size
    /// (the view's). VNC and Screen Sharing ignore it.
    static func graphicalOpen(settings: GraphicalSettings, space: DisplaySpace,
                              hardwareKeyboard: () -> String) -> GraphicalOpen {
        if settings.sizesConsole { return GraphicalOpen(console: space) }
        guard let rdp = settings.rdp else { return .ignored }
        let keyboard = KeyboardLayout.tag(setting: settings.keyboardLayout, hardware: hardwareKeyboard)
        return GraphicalOpen(rdp: rdp, space: space, keyboardLayout: keyboard, phone: settings.phone)
    }

    private func openSession(_ tab: SessionTab, library: LibraryStore) {
        let model = library.inspector(.endpoint(host: tab.hostId, endpoint: tab.endpointId))
        do {
            if let graphics = tab.graphics {
                var settings = GraphicalSettings(model: model, protocol: tab.endpointProtocol, phone: isPhone)
                // The display scaling stays as the user left it, as the display mode does.
                settings.rdp?.scaling = tab.displayScaling
                graphics.update(settings: settings)
                tab.viewOnly = settings.viewOnly
                tab.sendsClipboard = settings.clipboard
                let view = Self.graphicalOpen(settings: settings, space: graphics.openSpace) { KeyboardLayout.hardware }
                lastGraphicalOpen = view
                tab.attach(.graphical(try library.core.openGraphical(endpointId: tab.endpointId, view: view)))
            } else if let terminal = tab.terminal {
                terminal.update(appearance: TerminalAppearance(model: model))
                tab.attach(.ssh(try library.core.openSsh(endpointId: tab.endpointId,
                                                         cols: UInt16(clamping: terminal.cols),
                                                         rows: UInt16(clamping: terminal.rows))))
            }
        } catch {
            tab.detach()
            tab.phase = .unavailable(presentableMessage(error))
        }
    }

    /// Whether `library` is the tab's vault. A tab of a locked vault keeps its last screen
    /// until that vault unlocks; `notify` says so on the tab.
    private func owns(_ tab: SessionTab, _ library: LibraryStore, notify: Bool = true) -> Bool {
        if tab.vaultId.isEmpty || tab.vaultId == library.vaultId { return true }
        if notify { tab.notice = "Unlock \(vaultName(tab.vaultId) ?? "its vault") first." }
        return false
    }

    func duplicate(_ tab: SessionTab, library: LibraryStore) {
        guard owns(tab, library) else { return }
        guard let host = library.row(tab.hostId),
              let endpoint = host.endpoints.first(where: { $0.id == tab.endpointId }) else { return }
        open(host: host, endpoint: endpoint, library: library, newTab: true)
    }

    private func makeTab(vaultId: String, hostId: String, endpoint: EndpointRow, hostName: String,
                         library: LibraryStore?) -> SessionTab {
        let model = library?.inspector(.endpoint(host: hostId, endpoint: endpoint.id))
        let tab = Self.isGraphical(endpoint.protocol)
            ? SessionTab(hostId: hostId, endpointId: endpoint.id, hostName: hostName, graphical: endpoint.protocol,
                         settings: GraphicalSettings(model: model, protocol: endpoint.protocol, phone: isPhone),
                         vaultId: vaultId)
            : SessionTab(hostId: hostId, endpointId: endpoint.id, hostName: hostName,
                         protocolTitle: endpoint.protocol.shortTitle, appearance: TerminalAppearance(model: model),
                         vaultId: vaultId)
        if showsVaultNames() { tab.vaultName = vaultName(vaultId) }
        if endpoint.protocol == .proxmox {
            tab.guest = library?.proxmoxGuest(host: hostId, endpoint: endpoint.id)
        }
        tab.accessProvider = { [weak library] in library?.access }
        tab.saveForMeHandler = { [weak library] input in library?.saveForMe(hostId: hostId, credential: input) }
        tab.onBell = { [weak self, weak tab] in
            guard let self, let tab, tab.id != self.selectedId else { return }
            tab.bell = true
        }
        tab.isFront = { [weak self, weak tab] in
            guard let self, let tab, tab.id == self.selectedId else { return false }
            #if os(iOS)
            return UIApplication.shared.applicationState == .active
            #else
            return true
            #endif
        }
        return tab
    }

    /// The toolbar's Save as Connection Default: the tab's display mode
    /// becomes the connection's own scaling setting.
    func saveDisplayModeAsDefault(_ tab: SessionTab, library: LibraryStore) {
        guard owns(tab, library, notify: false),
              let key = GraphicalSettings.scalingKey(for: tab.endpointProtocol) else { return }
        library.setField(.endpoint(host: tab.hostId, endpoint: tab.endpointId), key: key,
                         input: .set(value: .choice(id: tab.displayMode.rawValue)))
    }

    /// The Display Scaling menu's Save as Connection Default (RDP): the tab's
    /// scaling becomes the connection's own `rdp.dpi_scale`.
    func saveDisplayScalingAsDefault(_ tab: SessionTab, library: LibraryStore) {
        guard owns(tab, library, notify: false), tab.endpointProtocol == .rdp else { return }
        library.setField(.endpoint(host: tab.hostId, endpoint: tab.endpointId), key: "rdp.dpi_scale",
                         input: .set(value: .choice(id: tab.displayScaling.id)))
    }

    // MARK: Closing

    /// Closes a tab, first asking if it's connected and the setting says to.
    func requestClose(_ tab: SessionTab) {
        if tab.phase == .connected && confirmsClose {
            pendingClose = tab
        } else {
            close(tab)
        }
    }

    func close(_ tab: SessionTab) {
        if pendingClose?.id == tab.id { pendingClose = nil }
        tab.shutDown()
        guard let index = tabs.firstIndex(where: { $0.id == tab.id }) else { return }
        tabs.remove(at: index)
        if selectedId == tab.id {
            selectedId = tabs.isEmpty ? nil : tabs[min(index, tabs.count - 1)].id
        }
        if tabs.isEmpty { showingSessions = false }
        save()
    }

    // MARK: Selection and order

    /// Selects `tab` and shows its connection in the inspector (Mac and iPad).
    func select(_ tab: SessionTab) {
        selectedId = tab.id
        libraryFor(tab.vaultId)?.reveal(host: tab.hostId, endpoint: tab.endpointId)
    }

    /// ⌘1–⌘9: the n-th tab (1-based); ⌘9 is always the last one, as in browsers.
    func selectNumber(_ n: Int) {
        guard !tabs.isEmpty, n >= 1 else { return }
        let index = n == 9 ? tabs.count - 1 : n - 1
        guard tabs.indices.contains(index) else { return }
        select(tabs[index])
    }

    func selectNext() { step(1) }
    func selectPrevious() { step(-1) }

    private func step(_ delta: Int) {
        guard !tabs.isEmpty else { return }
        let current = tabs.firstIndex { $0.id == selectedId } ?? 0
        select(tabs[(current + delta + tabs.count) % tabs.count])
    }

    /// Drag to reorder: puts `tab` where `target` is.
    func move(_ tab: SessionTab, to target: SessionTab) {
        guard tab.id != target.id,
              let from = tabs.firstIndex(where: { $0.id == tab.id }),
              let to = tabs.firstIndex(where: { $0.id == target.id }) else { return }
        tabs.move(fromOffsets: IndexSet(integer: from), toOffset: to > from ? to + 1 : to)
        save()
    }

    // MARK: Persistence

    private func save() {
        guard let tabsURL else { return }
        loadPending()
        let open = tabs.map { TabsFile.Entry(vaultId: $0.vaultId, hostId: $0.hostId, endpointId: $0.endpointId) }
        // Saved tabs of vaults still locked stay in the file, after the open ones.
        let file = TabsFile(tabs: open + (pending ?? []), selected: tabs.firstIndex { $0.id == selectedId })
        file.save(to: tabsURL)
    }

    /// Reads the saved file once per launch.
    private func loadPending() {
        guard pending == nil else { return }
        let file = tabsURL.flatMap(TabsFile.load(from:))
        pending = file?.tabs ?? []
        fileOrder = pending ?? []
        if let file, let index = file.selected, file.tabs.indices.contains(index) {
            pendingSelection = file.tabs[index]
        }
    }

    /// Brings back last launch's tabs of this library's vault, disconnected, the first
    /// time it unlocks, each at its old place among the other vaults' tabs. Tabs for
    /// deleted connections are dropped; ones in the Trash can only be closed.
    func restoreIfNeeded(library: LibraryStore) {
        guard restoredVaults.insert(library.vaultId).inserted, tabsURL != nil else { return }
        loadPending()
        guard let saved = pending else { return }
        var waiting: [TabsFile.Entry] = []
        var selectNow: SessionTab?
        for entry in saved {
            guard entry.vaultId == nil || entry.vaultId == library.vaultId else {
                waiting.append(entry)
                continue
            }
            guard let tab = restoredTab(entry, library: library) else { continue }
            // Its place in the file as read at launch (two identical entries can't both
            // be open: `open` focuses an existing tab).
            let place = fileOrder.firstIndex(of: entry) ?? Int.max - 1
            let at = tabs.firstIndex { (savedIndex[$0.id] ?? Int.max) > place } ?? tabs.count
            tabs.insert(tab, at: at)
            savedIndex[tab.id] = place
            if entry == pendingSelection { selectNow = tab }
        }
        pending = waiting
        if selectedId == nil { selectedId = selectNow?.id ?? tabs.first?.id }
    }

    private func restoredTab(_ entry: TabsFile.Entry, library: LibraryStore) -> SessionTab? {
        if let row = library.row(entry.hostId),
           let endpoint = row.endpoints.first(where: { $0.id == entry.endpointId }) {
            return makeTab(vaultId: library.vaultId, hostId: row.id, endpoint: endpoint, hostName: row.name,
                           library: library)
        }
        if let node = try? library.core.node(id: entry.hostId),
           let endpoint = node.endpoints.first(where: { $0.id == entry.endpointId }) {
            let tab = makeTab(vaultId: library.vaultId, hostId: node.id, endpoint: endpoint, hostName: node.name,
                              library: nil)
            tab.phase = .unavailable("This connection is in the Trash.")
            return tab
        }
        return nil
    }

    /// A vault left this device: its tabs close and its saved tabs are forgotten.
    func removeVault(_ id: String) {
        for tab in tabs where tab.vaultId == id { close(tab) }
        loadPending()
        pending?.removeAll { $0.vaultId == id }
        restoredVaults.remove(id)
        save()
    }

    // MARK: Platform events

    /// Watches reachability and tells the core when the network comes back.
    func startNetworkMonitor() {
        guard monitor == nil else { return }
        let monitor = NWPathMonitor()
        monitor.pathUpdateHandler = { [weak self] path in
            let available = path.status == .satisfied
            Task { @MainActor in self?.networkChanged(available) }
        }
        monitor.start(queue: DispatchQueue(label: "halo.network"))
        self.monitor = monitor
    }

    /// iOS: on a low-memory warning, graphical tabs in the background free
    /// their textures; Rust keeps the pixels, so they're redrawn when shown.
    func startMemoryWarnings() {
        #if os(iOS)
        guard memoryWarnings == nil else { return }
        memoryWarnings = NotificationCenter.default.addObserver(
            forName: UIApplication.didReceiveMemoryWarningNotification, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.didReceiveMemoryWarning() }
        }
        #endif
    }

    func didReceiveMemoryWarning() {
        for tab in tabs where tab.id != selectedId {
            // Without a framebuffer there's nothing to upload again from.
            if let graphics = tab.graphics, graphics.hasSource { graphics.dropTexture() }
        }
    }

    func networkChanged(_ available: Bool) {
        guard available != networkAvailable else { return }
        networkAvailable = available
        for core in cores() { core.networkChanged(available: available) }
    }

    /// iOS: asks for a little time so a quick app switch doesn't drop sessions.
    func didEnterBackground() {
        #if os(iOS)
        guard backgroundTask == .invalid, tabs.contains(where: { $0.phase.isLive }) else { return }
        backgroundTask = UIApplication.shared.beginBackgroundTask(withName: "Halo sessions") { [weak self] in
            MainActor.assumeIsolated { self?.endBackgroundTask() }
        }
        #endif
    }

    /// Back in front: sessions waiting to reconnect retry at once.
    func willEnterForeground() {
        #if os(iOS)
        endBackgroundTask()
        #endif
        if tabs.contains(where: { $0.phase.isLive }) {
            for core in cores() { core.networkChanged(available: true) }
        }
    }

    #if os(iOS)
    private func endBackgroundTask() {
        guard backgroundTask != .invalid else { return }
        UIApplication.shared.endBackgroundTask(backgroundTask)
        backgroundTask = .invalid
    }
    #endif
}

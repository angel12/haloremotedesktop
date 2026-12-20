import SwiftUI

/// Mac and regular-width iPad: the one bar over the center column. The open
/// tabs fill it, then the screen's Paste to Remote (or Type Clipboard), then
/// ⋯ with everything else: the screen's controls and the app's.
struct TopBar: ToolbarContent {
    @Environment(SessionStore.self) private var sessions
    /// How wide the tabs may be: the center column less the bar's buttons.
    let tabsWidth: CGFloat

    #if os(iOS)
    private let tabsPlacement = ToolbarItemPlacement.topBarLeading
    #else
    private let tabsPlacement = ToolbarItemPlacement.navigation
    #endif

    /// Room for each of Paste to Remote and Type Clipboard, with the space between items.
    private static let clipboardButtonWidth: CGFloat = 50

    /// The connected screen tab whose Paste to Remote and Type Clipboard show, and which of them.
    private var clipboardButtons: (tab: SessionTab, paste: Bool, type: Bool)? {
        guard let tab = sessions.selected, tab.graphics != nil, !tab.viewOnly else { return nil }
        let paste = tab.sendsClipboard && tab.capabilities.clipboardSync
        let type = tab.capabilities.typeText
        return paste || type ? (tab, paste, type) : nil
    }

    var body: some ToolbarContent {
        let clipboard = clipboardButtons
        if !sessions.tabs.isEmpty && !sessions.fullScreen {
            let buttons = CGFloat((clipboard?.paste == true ? 1 : 0) + (clipboard?.type == true ? 1 : 0))
            ToolbarItem(placement: tabsPlacement) {
                SessionTabBar(maxWidth: max(tabsWidth - buttons * Self.clipboardButtonWidth, 120))
            }
            .sharedBackgroundVisibility(.hidden)
        }
        if let clipboard {
            // Its own circle, without the bar's glass around it.
            ToolbarItem(placement: .primaryAction) {
                Group {
                    if clipboard.paste { PasteToRemoteButton(tab: clipboard.tab) }
                    if clipboard.type { TypeClipboardButton(tab: clipboard.tab) }
                }
                .tabLibrary(clipboard.tab)
            }
            .sharedBackgroundVisibility(.hidden)
        }
        ToolbarItem(placement: .primaryAction) { MoreMenu() }
    }
}

/// ⋯: the selected screen's controls (Power, Display, Send Keys, keyboard,
/// touch mode, full screen) and the selected tab's Disconnect, then Connect,
/// Credentials, Settings, Lock and the inspector.
struct MoreMenu: View {
    @Environment(AppStore.self) private var store
    @Environment(LibraryStore.self) private var library
    @Environment(SessionStore.self) private var sessions
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif
    /// A Proxmox power action waiting for its confirmation.
    @State private var asking: PowerActionRecord?

    private var screen: SessionTab? {
        sessions.selected.flatMap { $0.graphics != nil ? $0 : nil }
    }

    var body: some View {
        let confirming = screen.flatMap { tab in asking.map { (tab, $0) } }
        let confirmation = confirming.flatMap { tab, action in action.confirmation(name: tab.guestName) }
        Menu {
            if let tab = sessions.selected {
                Section(tab.title) {
                    if tab.graphics != nil { ScreenMenuItems(tab: tab, asking: $asking).tabLibrary(tab) }
                    DisconnectButton(tab: tab)
                }
            }
            Section {
                #if os(iOS)
                // On the Mac, ⌘↩ belongs to the Session menu.
                Button("Connect", systemImage: "play.fill") { sessions.connectSelection(library: library) }
                    .disabled(!sessions.canConnectSelection(library: library))
                    .accessibilityIdentifier("connectSelection")
                #endif
                Button("Credentials", systemImage: "key") { library.sheet = .credentials }
                    .accessibilityIdentifier("credentialsButton")
                Button("Settings", systemImage: "gearshape") { library.sheet = .settings }
                    .accessibilityIdentifier("settingsButton")
                Button("Lock", systemImage: "lock") { store.lock() }
                    .accessibilityIdentifier("lock")
                Button(store.workspace.inspectorHidden ? "Show Inspector" : "Hide Inspector",
                       systemImage: "sidebar.right") { store.workspace.inspectorHidden.toggle() }
                    .disabled(sessions.fullScreen)
                    .accessibilityIdentifier("inspectorToggle")
            }
        } label: {
            Label("More", systemImage: "ellipsis")
        }
        #if os(macOS)
        .menuIndicator(.hidden)
        #endif
        .help("More")
        .accessibilityIdentifier("moreMenu")
        .alert(confirmation?.title ?? "", isPresented: Binding(
            get: { confirmation != nil }, set: { if !$0 { asking = nil } }
        ), presenting: confirming) { pair in
            Button("Cancel", role: .cancel) { asking = nil }
                .keyboardShortcut(.defaultAction)
                .accessibilityIdentifier("powerCancel")
            Button(pair.1.title, role: pair.1.isDestructive ? .destructive : nil) {
                asking = nil
                pair.0.power(pair.1)
            }
            .accessibilityIdentifier("powerConfirm")
        } message: { _ in
            Text(confirmation?.message ?? "")
        }
    }
}

/// The selected screen's part of ⋯. A view-only screen has only its display
/// controls and full screen.
private struct ScreenMenuItems: View {
    let tab: SessionTab
    @Binding var asking: PowerActionRecord?

    var body: some View {
        if tab.endpointProtocol == .proxmox {
            Menu {
                PowerMenuItems(tab: tab, asking: $asking)
            } label: {
                Label("Power", systemImage: "power")
            }
            .disabled(!PowerMenuItems.usable(tab))
            .accessibilityIdentifier("powerMenu")
        }
        DisplayModeMenu(tab: tab)
        if tab.endpointProtocol == .rdp { DisplayScalingMenu(tab: tab) }
        if !tab.viewOnly {
            SendKeysMenu(tab: tab)
            #if os(iOS)
            KeyboardButton(tab: tab)
            TouchModeButton(tab: tab)
            #endif
        }
        FullScreenButton()
        if tab.viewOnly {
            Label("View Only", systemImage: "lock.fill")
                .accessibilityIdentifier("viewOnly")
        }
    }
}

/// ⌃⌘L, ⌥⌘I and (iPad) ⌘↩, whose buttons now live in ⋯, where a menu's
/// shortcuts only work while it's open.
struct MainShortcuts: View {
    @Environment(AppStore.self) private var store
    @Environment(LibraryStore.self) private var library
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        Group {
            Button("Lock") { store.lock() }
                .keyboardShortcut("l", modifiers: [.command, .control])
            Button("Inspector") { if !sessions.fullScreen { store.workspace.inspectorHidden.toggle() } }
                .keyboardShortcut("i", modifiers: [.command, .option])
            #if os(iOS)
            Button("Connect") { sessions.connectSelection(library: library) }
                .keyboardShortcut(.return, modifiers: .command)
                .disabled(!sessions.canConnectSelection(library: library))
            #endif
        }
        .opacity(0)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

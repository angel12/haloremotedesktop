import SwiftUI

/// The status dot every tab shows.
struct StatusDot: View {
    let phase: TabPhase

    var body: some View {
        Circle()
            .fill(color)
            .frame(width: 8, height: 8)
            .accessibilityHidden(true)
    }

    private var color: Color {
        switch phase.dot {
        case .green: .green
        case .amber: .orange
        case .red: .red
        case .grey: .gray
        }
    }
}

/// Close, Reconnect, Duplicate and Edit Connection, shared by the Mac tab bar and the iPhone strip.
struct TabActions: View {
    @Environment(SessionStore.self) private var sessions
    @Environment(LibraryStore.self) private var library
    let tab: SessionTab

    var body: some View {
        Button("Close", systemImage: "xmark") { sessions.requestClose(tab) }
        Button("Reconnect", systemImage: "arrow.clockwise") { sessions.connect(tab, library: library) }
            .disabled({ if case .unavailable = tab.phase { return true } else { return false } }())
        DisconnectButton(tab: tab)
        Button("Duplicate", systemImage: "plus.square.on.square") { sessions.duplicate(tab, library: library) }
        Button("Edit Connection", systemImage: "slider.horizontal.3") {
            sessions.editRequest = EditRequest(vault: tab.vaultId, host: tab.hostId, endpoint: tab.endpointId)
        }
    }
}

/// Ends a tab's session and keeps the tab, to connect again later. Only while it's live.
struct DisconnectButton: View {
    let tab: SessionTab

    var body: some View {
        Button("Disconnect", systemImage: "bolt.horizontal.circle") { tab.disconnect() }
            .disabled(!tab.phase.isLive)
            .accessibilityIdentifier("disconnect")
    }
}

/// Mac and regular-width iPad: closable, reorderable document tabs, in the top bar.
/// As wide as its tabs, up to `maxWidth`, then it scrolls. A toolbar item is as wide
/// as its frame, so a wider one would push the bar's buttons into its » overflow.
struct SessionTabBar: View {
    @Environment(SessionStore.self) private var sessions
    let maxWidth: CGFloat
    /// The tabs' own width.
    @State private var tabsWidth: CGFloat = 0

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 4) {
                ForEach(sessions.tabs) { tab in
                    TabBarItem(tab: tab, selected: tab.id == sessions.selectedId)
                }
            }
            .padding(.horizontal, 2)
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { tabsWidth = $0 }
        }
        .frame(width: max(min(tabsWidth, maxWidth), 0))
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
        .accessibilityIdentifier("tabBar")
    }
}

private struct TabBarItem: View {
    @Environment(SessionStore.self) private var sessions
    let tab: SessionTab
    let selected: Bool
    @State private var hovering = false

    var body: some View {
        HStack(spacing: 6) {
            StatusDot(phase: tab.phase)
            Text(tab.title).lineLimit(1)
            if tab.bell {
                Image(systemName: "bell.fill").font(.caption2).foregroundStyle(.orange)
                    .accessibilityLabel("Bell")
            }
            Button {
                sessions.requestClose(tab)
            } label: {
                Image(systemName: "xmark").font(.caption2.bold())
            }
            .buttonStyle(.borderless)
            .opacity(hovering || selected ? 1 : 0)
            .accessibilityLabel("Close \(tab.title)")
            .accessibilityIdentifier("closeTab-\(tab.hostName)")
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 5)
        .background(selected ? Color.accentColor.opacity(0.18) : Color.clear,
                    in: RoundedRectangle(cornerRadius: 6))
        .contentShape(Rectangle())
        .onTapGesture { sessions.select(tab) }
        .onHover { hovering = $0 }
        .help(tab.tooltip)
        .contextMenu { TabActions(tab: tab).tabLibrary(tab) }
        .draggable(tab.id.uuidString)
        .dropDestination(for: String.self) { items, _ in
            guard let id = items.first.flatMap(UUID.init(uuidString:)),
                  let dragged = sessions.tabs.first(where: { $0.id == id }) else { return false }
            sessions.move(dragged, to: tab)
            return true
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("tab-\(tab.hostName)")
        .accessibilityValue(tab.phase.accessibilityValue)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// The center column while tabs are open (Mac, regular-width iPad).
struct SessionArea: View {
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        VStack(spacing: 0) {
            if let tab = sessions.selected {
                SessionContentView(tab: tab).id(tab.id).tabLibrary(tab)
            } else {
                Spacer()
            }
        }
        .background { SessionShortcuts() }
        #if os(iOS)
        .statusBarHidden(sessions.fullScreen)
        #endif
    }
}

/// ⌘W, ⌘1–9, ⌃Tab / ⌃⇧Tab and ⌘+ / ⌘− / ⌘0 for hardware keyboards on iPad.
/// On the Mac these live in the Session menu (`SessionCommands`).
struct SessionShortcuts: View {
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        #if os(iOS)
        Group {
            Button("Close Tab") { if let tab = sessions.selected { sessions.requestClose(tab) } }
                .keyboardShortcut("w", modifiers: .command)
            Button("Next Tab") { sessions.selectNext() }
                .keyboardShortcut(.tab, modifiers: .control)
            Button("Previous Tab") { sessions.selectPrevious() }
                .keyboardShortcut(.tab, modifiers: [.control, .shift])
            ForEach(1...9, id: \.self) { n in
                Button("Tab \(n)") { sessions.selectNumber(n) }
                    .keyboardShortcut(KeyEquivalent(Character("\(n)")), modifiers: .command)
            }
            Button("Bigger") { sessions.selected?.terminal?.adjustFont(by: 1) }
                .keyboardShortcut("+", modifiers: .command)
            Button("Smaller") { sessions.selected?.terminal?.adjustFont(by: -1) }
                .keyboardShortcut("-", modifiers: .command)
            Button("Actual Size") { sessions.selected?.terminal?.resetFont() }
                .keyboardShortcut("0", modifiers: .command)
        }
        .opacity(0)
        .accessibilityHidden(true)
        #endif
    }
}

/// Asks before closing a connected tab (Settings can turn this off).
struct CloseTabConfirmation: ViewModifier {
    @Environment(SessionStore.self) private var sessions

    func body(content: Content) -> some View {
        @Bindable var sessions = sessions
        content.confirmationDialog(
            "Close the connection to \(sessions.pendingClose?.hostName ?? "this computer")?",
            isPresented: Binding(get: { sessions.pendingClose != nil },
                                 set: { if !$0 { sessions.pendingClose = nil } }),
            titleVisibility: .visible,
            presenting: sessions.pendingClose
        ) { tab in
            Button("Close Tab", role: .destructive) { sessions.close(tab) }
                .accessibilityIdentifier("confirmCloseTab")
        } message: { _ in
            Text("The session will be disconnected.")
        }
    }
}

extension View {
    func closeTabConfirmation() -> some View { modifier(CloseTabConfirmation()) }
}

/// Gives a tab's views its own vault's library, so Reconnect, Duplicate and Save as
/// Connection Default act there. A locked vault's tab gets the main library, and
/// `SessionStore.connect` answers "Unlock … first."
struct TabLibrary: ViewModifier {
    @Environment(SessionStore.self) private var sessions
    @Environment(LibraryStore.self) private var library
    let tab: SessionTab

    func body(content: Content) -> some View {
        content.environment(sessions.libraryFor(tab.vaultId) ?? library)
    }
}

extension View {
    func tabLibrary(_ tab: SessionTab) -> some View { modifier(TabLibrary(tab: tab)) }
}

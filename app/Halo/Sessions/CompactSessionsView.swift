import SwiftUI

/// iPhone (and compact-width iPad): full-screen sessions with a tab strip at the top.
/// ☰ returns to the tree with sessions still running; ＋ goes there to add one.
struct CompactSessionsView: View {
    @Environment(SessionStore.self) private var sessions
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @State private var stripRevealed = false

    /// Landscape on iPhone: the strip hides until asked for.
    private var landscape: Bool { verticalSizeClass == .compact }

    var body: some View {
        VStack(spacing: 0) {
            if (!landscape || stripRevealed) && !sessions.fullScreen {
                TabStrip()
                    .transition(.move(edge: .top))
            }
            ZStack(alignment: .topTrailing) {
                if let tab = sessions.selected {
                    SessionContentView(tab: tab).id(tab.id).tabLibrary(tab)
                } else {
                    Color.clear
                }
                if landscape && !stripRevealed && !sessions.fullScreen {
                    Button {
                        withAnimation { stripRevealed = true }
                    } label: {
                        Image(systemName: "rectangle.topthird.inset.filled")
                            .padding(8)
                            .background(.regularMaterial, in: Circle())
                    }
                    .padding(8)
                    .accessibilityLabel("Show tabs")
                    .accessibilityIdentifier("showTabs")
                }
            }
        }
        .overlay(alignment: .bottom) {
            if let tab = sessions.selected, tab.graphics != nil {
                FloatingSessionToolbar(tab: tab).tabLibrary(tab)
            }
        }
        #if os(iOS)
        .statusBarHidden(sessions.fullScreen)
        .persistentSystemOverlays(sessions.fullScreen ? .hidden : .automatic)
        #endif
        .background { SessionShortcuts() }
        .closeTabConfirmation()
        .onChange(of: landscape) { _, _ in stripRevealed = false }
        .onChange(of: sessions.selectedId) { _, _ in if landscape { withAnimation { stripRevealed = false } } }
    }
}

/// ☰, the scrollable tab chips, ＋. Swipe across it to switch tabs.
struct TabStrip: View {
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        HStack(spacing: 8) {
            Button {
                sessions.showingSessions = false
            } label: {
                Image(systemName: "line.3.horizontal").font(.title3)
            }
            .accessibilityLabel("Connections")
            .accessibilityIdentifier("backToTree")
            ScrollViewReader { proxy in
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(sessions.tabs) { tab in
                            TabChip(tab: tab, selected: tab.id == sessions.selectedId).id(tab.id)
                        }
                    }
                }
                .onChange(of: sessions.selectedId) { _, id in
                    if let id { withAnimation { proxy.scrollTo(id) } }
                }
            }
            Button {
                sessions.showingSessions = false
            } label: {
                Image(systemName: "plus").font(.title3)
            }
            .accessibilityLabel("New session")
            .accessibilityIdentifier("addSession")
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(.bar)
        .simultaneousGesture(
            DragGesture(minimumDistance: 30).onEnded { value in
                guard abs(value.translation.width) > abs(value.translation.height) * 2 else { return }
                if value.translation.width < -60 { sessions.selectNext() }
                if value.translation.width > 60 { sessions.selectPrevious() }
            }
        )
    }
}

private struct TabChip: View {
    @Environment(SessionStore.self) private var sessions
    let tab: SessionTab
    let selected: Bool

    var body: some View {
        HStack(spacing: 5) {
            StatusDot(phase: tab.phase)
            Text(tab.hostName).lineLimit(1)
            if tab.bell { Image(systemName: "bell.fill").font(.caption2).foregroundStyle(.orange) }
        }
        .font(.subheadline)
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(selected ? Color.accentColor.opacity(0.2) : Color.secondary.opacity(0.12), in: Capsule())
        .onTapGesture { sessions.select(tab) }
        .contextMenu {
            // With several vaults the menu's header names the tab's vault.
            let header = [tab.vaultName, tab.isScreenSharing ? "Not encrypted" : nil]
                .compactMap { $0 }.joined(separator: " · ")
            if header.isEmpty {
                TabActions(tab: tab).tabLibrary(tab)
            } else {
                Section(header) { TabActions(tab: tab).tabLibrary(tab) }
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isButton)
        .accessibilityIdentifier("tab-\(tab.hostName)")
        .accessibilityValue(tab.phase.accessibilityValue)
    }
}

/// On the tree: returns to the open sessions.
struct SessionsPill: View {
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        if !sessions.tabs.isEmpty, !sessions.showingSessions {
            Button {
                sessions.showingSessions = true
            } label: {
                Label(sessions.tabs.count == 1 ? "1 session" : "\(sessions.tabs.count) sessions",
                      systemImage: "terminal")
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .background(.regularMaterial, in: Capsule())
            }
            .padding(.bottom, 8)
            .accessibilityIdentifier("sessionsPill")
        }
    }
}

extension View {
    /// Puts the sessions pill at the bottom of one screen. It's an inset, not an
    /// overlay, so it sits above the bottom search field instead of on top of it.
    func sessionsPill() -> some View {
        safeAreaInset(edge: .bottom) { SessionsPill() }
    }
}

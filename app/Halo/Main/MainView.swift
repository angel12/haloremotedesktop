import SwiftUI

struct MainView: View {
    @Environment(AppStore.self) private var store
    let library: LibraryStore
    let sessions: SessionStore
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif

    var body: some View {
        Group {
            #if os(iOS)
            if sizeClass == .compact { CompactMainView() } else { RegularMainView() }
            #else
            RegularMainView()
            #endif
        }
        .environment(library)
        .environment(sessions)
        .safeAreaInset(edge: .bottom) {
            if let message = store.message {
                Text(message)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .padding(8)
                    .frame(maxWidth: .infinity)
                    .background(.bar)
                    .accessibilityIdentifier("coreNotice")
            }
        }
        // A container, so overlays like the sessions pill keep their own identifiers.
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("mainView")
    }
}

struct RegularMainView: View {
    #if os(iOS)
    static let barButtonsWidth: CGFloat = 190
    #else
    static let barButtonsWidth: CGFloat = 120
    #endif

    @Environment(AppStore.self) private var store
    @Environment(LibraryStore.self) private var library
    @Environment(SessionStore.self) private var sessions
    @State private var columns = NavigationSplitViewVisibility.automatic
    /// The center column's width, which the top bar's tabs share with its buttons.
    @State private var centerWidth: CGFloat = 600

    /// Shown unless hidden (which is remembered) or a remote screen is full screen.
    private var showInspector: Binding<Bool> {
        let workspace = store.workspace
        return Binding(
            get: { !workspace.inspectorHidden && !sessions.fullScreen },
            set: { shown in if !sessions.fullScreen { workspace.inspectorHidden = !shown } }
        )
    }

    var body: some View {
        @Bindable var store = store
        NavigationSplitView(columnVisibility: $columns) {
            SidebarView()
                .navigationSplitViewColumnWidth(min: 220, ideal: 260)
        } detail: {
            Group {
                if sessions.tabs.isEmpty {
                    SessionPlaceholderView(item: library.selection)
                } else {
                    SessionArea()
                }
            }
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { centerWidth = $0 }
            .background { MainShortcuts() }
            // Room for Paste, ⋯ and the bar's own buttons (iPad's sidebar button).
            .toolbar { TopBar(tabsWidth: centerWidth - Self.barButtonsWidth) }
        }
        .inspector(isPresented: showInspector) {
            InspectorPane(item: library.selection)
                .inspectorColumnWidth(min: 300, ideal: 340, max: 480)
                #if os(macOS)
                // In the inspector's own toolbar section, so it sits over the inspector
                // and stays at the window's edge while the inspector is closed.
                .toolbar {
                    Spacer()
                    InspectorToggle()
                }
                #endif
        }
        #if os(macOS)
        // The tabs take the title's place (the Window menu still shows it).
        .toolbar(removing: .title)
        #endif
        .sheet(item: $store.openSheet) { sheet in
            if let sheetLibrary = store.vault(sheet.vault)?.library {
                SheetHost(sheet: sheet.sheet).environment(sheetLibrary)
            }
        }
        .closeTabConfirmation()
        .onChange(of: sessions.editRequest) { _, request in
            guard let request else { return }
            store.workspace.selection = VaultItem(
                vault: request.vault, item: .endpoint(host: request.host, endpoint: request.endpoint))
            store.workspace.inspectorHidden = false
            sessions.editRequest = nil
        }
        .onAppear { store.workspace.selectsNewItems = true }
        // iPad full screen: only the remote screen (the inspector hides with `showInspector`).
        .onChange(of: sessions.fullScreen) { _, full in
            columns = full ? .detailOnly : .automatic
        }
    }
}

/// iPhone navigation state, so rows and Edit Connection can push the editor.
@MainActor
@Observable
final class CompactNavigation {
    var path = NavigationPath()
}

struct CompactMainView: View {
    @Environment(AppStore.self) private var store
    @Environment(LibraryStore.self) private var library
    @Environment(SessionStore.self) private var sessions
    @State private var navigation = CompactNavigation()

    var body: some View {
        @Bindable var store = store
        @Bindable var sessions = sessions
        @Bindable var navigation = navigation
        NavigationStack(path: $navigation.path) {
            CompactListView(parent: nil, title: "Halo")
                .sessionsPill()
                .navigationDestination(for: VaultItem.self) { CompactDestination(item: $0).sessionsPill() }
                .navigationDestination(for: Target.self) { InspectorView(target: $0).sessionsPill() }
        }
        .environment(navigation)
        .sheet(item: $store.openSheet) { sheet in
            if let sheetLibrary = store.vault(sheet.vault)?.library {
                SheetHost(sheet: sheet.sheet).environment(sheetLibrary)
            }
        }
        #if os(iOS)
        .fullScreenCover(isPresented: $sessions.showingSessions) {
            CompactSessionsView()
                .environment(library)
                .environment(sessions)
        }
        #endif
        .onChange(of: sessions.editRequest) { _, request in
            guard let request else { return }
            sessions.showingSessions = false
            navigation.path.append(VaultItem(
                vault: request.vault, item: .endpoint(host: request.host, endpoint: request.endpoint)))
            sessions.editRequest = nil
        }
        // The selection here means "the folder on screen", so new items don't take it.
        .onAppear { store.workspace.selectsNewItems = false }
    }
}

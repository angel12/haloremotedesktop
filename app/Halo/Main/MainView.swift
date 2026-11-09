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
    @Environment(AppStore.self) private var store
    @Environment(LibraryStore.self) private var library
    @Environment(SessionStore.self) private var sessions
    @State private var showInspector = true
    @State private var inspectorBeforeFullScreen = true
    @State private var columns = NavigationSplitViewVisibility.automatic

    private var inspectorToggle: some View {
        Button("Inspector", systemImage: "sidebar.right") { showInspector.toggle() }
            .keyboardShortcut("i", modifiers: [.command, .option])
    }

    var body: some View {
        @Bindable var store = store
        NavigationSplitView(columnVisibility: $columns) {
            SidebarView()
                .navigationSplitViewColumnWidth(min: 220, ideal: 260)
        } detail: {
            if sessions.tabs.isEmpty {
                SessionPlaceholderView(item: library.selection)
            } else {
                SessionArea()
            }
        }
        .inspector(isPresented: $showInspector) {
            InspectorPane(item: library.selection)
                .inspectorColumnWidth(min: 300, ideal: 340, max: 480)
                #if os(macOS)
                // In the inspector's own toolbar section, so the other items end
                // at its edge instead of spilling over it. It stays when closed.
                .toolbar {
                    Spacer()
                    inspectorToggle
                }
                #endif
        }
        .toolbar {
            MainToolbar(library: library)
            #if os(iOS)
            ToolbarItem { inspectorToggle }
            #endif
        }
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
            showInspector = true
            sessions.editRequest = nil
        }
        .onAppear { store.workspace.selectsNewItems = true }
        // iPad full screen: only the remote screen.
        .onChange(of: sessions.fullScreen) { _, full in
            columns = full ? .detailOnly : .automatic
            if full {
                inspectorBeforeFullScreen = showInspector
                showInspector = false
            } else {
                showInspector = inspectorBeforeFullScreen
            }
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

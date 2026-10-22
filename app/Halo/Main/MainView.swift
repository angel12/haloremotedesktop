import SwiftUI

struct MainView: View {
    @Environment(CoreStore.self) private var store
    let library: LibraryStore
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
        .accessibilityIdentifier("mainView")
    }
}

struct RegularMainView: View {
    @Environment(LibraryStore.self) private var library
    @State private var showInspector = true

    var body: some View {
        @Bindable var library = library
        NavigationSplitView {
            SidebarView()
                .navigationSplitViewColumnWidth(min: 220, ideal: 260)
        } detail: {
            SessionPlaceholderView(item: library.selection)
        }
        .inspector(isPresented: $showInspector) {
            InspectorPane(item: library.selection)
                .inspectorColumnWidth(min: 300, ideal: 340, max: 480)
        }
        .toolbar {
            MainToolbar(library: library)
            ToolbarItem {
                Button("Inspector", systemImage: "sidebar.right") { showInspector.toggle() }
                    .keyboardShortcut("i", modifiers: [.command, .option])
            }
        }
        .sheet(item: $library.sheet) { SheetHost(sheet: $0) }
        .onAppear { library.selectsNewItems = true }
    }
}

struct CompactMainView: View {
    @Environment(LibraryStore.self) private var library

    var body: some View {
        @Bindable var library = library
        NavigationStack {
            CompactListView(parent: nil, title: "Halo")
                .navigationDestination(for: SidebarItem.self) { CompactDestination(item: $0) }
                .navigationDestination(for: Target.self) { InspectorView(target: $0) }
        }
        .sheet(item: $library.sheet) { SheetHost(sheet: $0) }
        // The selection here means "the folder on screen", so new items don't take it.
        .onAppear { library.selectsNewItems = false }
    }
}

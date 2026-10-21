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
                .toolbar { MainToolbar(library: library) }
        }
        .sheet(item: $library.sheet) { SheetHost(sheet: $0) }
    }
}

// MARK: Stubs, replaced by Tasks 2-5

struct SidebarView: View {
    var body: some View { Text("Sidebar") }
}

struct SessionPlaceholderView: View {
    let item: SidebarItem?
    var body: some View { Text("Select a computer") }
}

struct InspectorPane: View {
    let item: SidebarItem?
    var body: some View { Text("Inspector") }
}

struct SheetHost: View {
    let sheet: MainSheet
    var body: some View { Text("Sheet") }
}

struct CompactListView: View {
    let parent: String?
    let title: String
    var body: some View { Text(title) }
}

struct CompactDestination: View {
    let item: SidebarItem
    var body: some View { Text("Destination") }
}

struct InspectorView: View {
    let target: Target
    var body: some View { Text("Inspector") }
}

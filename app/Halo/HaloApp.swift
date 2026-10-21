import SwiftUI

@main
struct HaloApp: App {
    @State private var store = CoreStore.makeDefault()

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(store)
        }
        #if os(macOS)
        .commands { LibraryCommands(store: store) }
        #endif
    }
}

#if os(macOS)
/// File menu: New Computer (⌘N) and New Folder (⇧⌘N) replace New Window, because every
/// window would share the one library selection and sheet. Disabled while locked.
struct LibraryCommands: Commands {
    let store: CoreStore

    var body: some Commands {
        CommandGroup(replacing: .newItem) {
            Button("New Computer") {
                guard let library = store.library else { return }
                library.sheet = .newComputer(parent: library.parentForNew())
            }
            .keyboardShortcut("n", modifiers: .command)
            .disabled(!store.canCreateItems)
            Button("New Folder") {
                guard let library = store.library else { return }
                library.sheet = .newFolder(parent: library.parentForNew())
            }
            .keyboardShortcut("n", modifiers: [.command, .shift])
            .disabled(!store.canCreateItems)
        }
    }
}
#endif

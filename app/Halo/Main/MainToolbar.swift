import SwiftUI

/// Add, credentials, settings and lock, shared by both layouts.
struct MainToolbar: ToolbarContent {
    @Environment(CoreStore.self) private var store
    let library: LibraryStore

    var body: some ToolbarContent {
        ToolbarItemGroup(placement: .primaryAction) {
            Menu {
                Button("New Computer", systemImage: "desktopcomputer") {
                    library.sheet = .newComputer(parent: library.parentForNew())
                }
                // On macOS, ⌘N / ⇧⌘N belong to LibraryCommands (the File menu).
                #if os(iOS)
                .keyboardShortcut("n", modifiers: .command)
                #endif
                .disabled(!store.canCreateItems)
                .accessibilityIdentifier("newComputer")
                Button("New Folder", systemImage: "folder.badge.plus") {
                    library.sheet = .newFolder(parent: library.parentForNew())
                }
                #if os(iOS)
                .keyboardShortcut("n", modifiers: [.command, .shift])
                #endif
                .disabled(!store.canCreateItems)
                .accessibilityIdentifier("newFolder")
            } label: {
                Label("Add", systemImage: "plus")
            }
            .accessibilityIdentifier("addMenu")
            Button("Credentials", systemImage: "key") { library.sheet = .credentials }
                .accessibilityIdentifier("credentialsButton")
            Button("Settings", systemImage: "gearshape") { library.sheet = .settings }
                .accessibilityIdentifier("settingsButton")
            Button("Lock", systemImage: "lock") { store.lock() }
                .keyboardShortcut("l", modifiers: [.command, .control])
                .accessibilityIdentifier("lock")
        }
    }
}

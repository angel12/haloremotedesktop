import SwiftUI

/// Credentials, settings and lock, shared by both layouts. On iPhone it also holds
/// Add; on Mac and iPad, Add sits beside the sidebar's search field instead.
struct MainToolbar: ToolbarContent {
    @Environment(AppStore.self) private var store
    @Environment(SessionStore.self) private var sessions
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif
    let library: LibraryStore

    var body: some ToolbarContent {
        ToolbarItemGroup(placement: .primaryAction) {
            #if os(iOS)
            if sizeClass == .compact { AddMenu(library: library) }
            // On macOS, ⌘↩ belongs to the Session menu (SessionCommands); iPhone rows connect on tap.
            if sizeClass != .compact {
                Button("Connect", systemImage: "play.fill") { sessions.connectSelection(library: library) }
                    .keyboardShortcut(.return, modifiers: .command)
                    .disabled(!sessions.canConnectSelection(library: library))
                    .accessibilityIdentifier("connectSelection")
            }
            #endif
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

/// New Computer and New Folder.
struct AddMenu: View {
    @Environment(AppStore.self) private var store
    let library: LibraryStore

    var body: some View {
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
            let unlocked = store.vaults.filter { $0.phase == .unlocked }
            // Offered whenever there is a choice of vaults, listing only those that can be edited:
            // one editable vault beside a View-only one is still worth targeting.
            let editable = unlocked.filter(\.canEdit)
            if unlocked.count > 1, !editable.isEmpty {
                Menu("New Computer in", systemImage: "desktopcomputer") {
                    ForEach(editable) { vault in
                        Button(vault.name) { vault.library?.sheet = .newComputer(parent: nil) }
                            .accessibilityIdentifier("newComputerIn-\(vault.name)")
                    }
                }
                .disabled(!store.canCreateItems)
                .accessibilityIdentifier("newComputerIn")
            }
        } label: {
            Label("Add", systemImage: "plus")
        }
        .accessibilityIdentifier("addMenu")
    }
}

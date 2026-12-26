import SwiftUI

@main
struct HaloApp: App {
    @State private var store = AppStore.makeDefault()
    #if os(macOS)
    @NSApplicationDelegateAdaptor private var appDelegate: AppDelegate
    #endif

    init() {
        // Clear any private clipboard staging left by a previous process.
        try? FileManager.default.removeItem(at: RDPClipboard.stagingRoot)
        #if DEBUG && os(iOS)
        // UI tests: XCUITest waits for animations to finish after every step. On a busy
        // CI runner, closing the sign-in sheet as a session connected sometimes left one
        // that never reported finishing, and every later step waited 60 s.
        if UserDefaults.standard.bool(forKey: "HaloNoAnimations") { UIView.setAnimationsEnabled(false) }
        #endif
    }

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(store)
                #if os(macOS)
                .onAppear { appDelegate.store = store }
                #endif
        }
        #if os(macOS)
        .commands {
            LibraryCommands(store: store)
            SessionCommands(store: store)
        }
        #endif
    }
}

#if os(macOS)
/// File menu: New Computer (⌘N) and New Folder (⇧⌘N) replace New Window, because every
/// window would share the one library selection and sheet. Disabled while locked.
struct LibraryCommands: Commands {
    let store: AppStore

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

/// ⌘W closes the selected tab (the window when there are none); the Session menu
/// connects, switches tabs and sizes the terminal font.
struct SessionCommands: Commands {
    let store: AppStore

    private var sessions: SessionStore? { store.sessions }
    private var unlocked: Bool { store.library != nil }

    var body: some Commands {
        CommandGroup(replacing: .saveItem) {
            Button(closesTab ? "Close Tab" : "Close Window") {
                if closesTab, let sessions, let tab = sessions.selected {
                    sessions.requestClose(tab)
                } else {
                    NSApp.keyWindow?.performClose(nil)
                }
            }
            .keyboardShortcut("w", modifiers: .command)
        }
        CommandMenu("Session") {
            Button("Connect") {
                if let library = store.library { sessions?.connectSelection(library: library) }
            }
            .keyboardShortcut(.return, modifiers: .command)
            .disabled(!canConnect)
            Button("Connect in New Tab") {
                if let library = store.library { sessions?.connectSelection(library: library, newTab: true) }
            }
            .keyboardShortcut(.return, modifiers: [.command, .option])
            .disabled(!canConnect)
            Button("Disconnect") { sessions?.selected?.disconnect() }
                .keyboardShortcut("d", modifiers: [.command, .shift])
                .disabled(!canDisconnect)
            Divider()
            Button("Show Next Tab") { sessions?.selectNext() }
                .keyboardShortcut(.tab, modifiers: .control)
                .disabled(!hasTabs)
            Button("Show Previous Tab") { sessions?.selectPrevious() }
                .keyboardShortcut(.tab, modifiers: [.control, .shift])
                .disabled(!hasTabs)
            ForEach(1...9, id: \.self) { n in
                Button(n == 9 ? "Last Tab" : "Tab \(n)") { sessions?.selectNumber(n) }
                    .keyboardShortcut(KeyEquivalent(Character("\(n)")), modifiers: .command)
                    .disabled(!hasTabs)
            }
            Divider()
            Button("Bigger") { sessions?.selected?.terminal?.adjustFont(by: 1) }
                .keyboardShortcut("+", modifiers: .command)
                .disabled(!canSize)
            Button("Smaller") { sessions?.selected?.terminal?.adjustFont(by: -1) }
                .keyboardShortcut("-", modifiers: .command)
                .disabled(!canSize)
            Button("Actual Size") { sessions?.selected?.terminal?.resetFont() }
                .keyboardShortcut("0", modifiers: .command)
                .disabled(!canSize)
        }
    }

    private var closesTab: Bool {
        unlocked && sessions?.selected != nil && store.library?.sheet == nil
    }

    private var canDisconnect: Bool { unlocked && sessions?.selected?.phase.isLive == true }

    /// Font sizes are for terminal tabs.
    private var canSize: Bool { unlocked && sessions?.selected?.terminal != nil }

    private var hasTabs: Bool { unlocked && !(sessions?.tabs.isEmpty ?? true) }

    private var canConnect: Bool {
        guard let library = store.library, let sessions else { return false }
        return library.sheet == nil && sessions.canConnectSelection(library: library)
    }
}

/// Asks before quitting with connected sessions.
final class AppDelegate: NSObject, NSApplicationDelegate {
    @MainActor weak var store: AppStore?

    @MainActor
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        let count = store?.sessions?.connectedCount ?? 0
        guard count > 0 else { return .terminateNow }
        let alert = NSAlert()
        alert.messageText = count == 1 ? "Quit and close 1 session?" : "Quit and close \(count) sessions?"
        alert.informativeText = "Connected sessions will be disconnected."
        alert.addButton(withTitle: "Quit")
        alert.addButton(withTitle: "Cancel")
        return alert.runModal() == .alertFirstButtonReturn ? .terminateNow : .terminateCancel
    }
}
#endif

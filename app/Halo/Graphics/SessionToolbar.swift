import SwiftUI
import UniformTypeIdentifiers
#if os(macOS)
import AppKit
#endif

/// The graphical session's controls: Proxmox's power menu, display mode
/// (with Save as Connection Default), RDP's display scaling, Send Keys, Paste to Remote or Type Clipboard, the keyboard
/// and trackpad/touch buttons (iOS), full screen and the view-only lock. A
/// view-only session gets no input controls.
struct SessionToolbarItems: View {
    let tab: SessionTab

    var body: some View {
        if tab.endpointProtocol == .proxmox { PowerMenu(tab: tab) }
        DisplayModeMenu(tab: tab)
        if tab.endpointProtocol == .rdp { DisplayScalingMenu(tab: tab) }
        if !tab.viewOnly {
            SendKeysMenu(tab: tab)
            if tab.sendsClipboard && tab.capabilities.clipboardSync { PasteToRemoteButton(tab: tab) }
            if tab.capabilities.typeText { TypeClipboardButton(tab: tab) }
            #if os(iOS)
            KeyboardButton(tab: tab)
            TouchModeButton(tab: tab)
            #endif
        }
        FullScreenButton()
        if tab.viewOnly {
            Image(systemName: "lock.fill")
                .foregroundStyle(.secondary)
                .help("View only: Halo sends no input or clipboard")
                .accessibilityLabel("View only")
                .accessibilityIdentifier("viewOnly")
        }
    }
}

/// Proxmox: Reboot, Shut Down, Reset (VMs only) and Stop, each asked first
/// with Cancel as the default; Start when the guest is off. The header shows
/// the guest's state.
struct PowerMenu: View {
    let tab: SessionTab
    @State private var asking: PowerActionRecord?

    var body: some View {
        let confirmation = asking?.confirmation(name: tab.guestName)
        Menu {
            PowerMenuItems(tab: tab, asking: $asking)
        } label: {
            Label("Power", systemImage: "power")
        }
        .disabled(!PowerMenuItems.usable(tab))
        .help("Power")
        .accessibilityIdentifier("powerMenu")
        .alert(confirmation?.title ?? "", isPresented: Binding(
            get: { asking != nil }, set: { if !$0 { asking = nil } }
        ), presenting: asking) { action in
            Button("Cancel", role: .cancel) { asking = nil }
                .keyboardShortcut(.defaultAction)
                .accessibilityIdentifier("powerCancel")
            Button(action.title, role: action.isDestructive ? .destructive : nil) {
                asking = nil
                tab.power(action)
            }
            .accessibilityIdentifier("powerConfirm")
        } message: { _ in
            Text(confirmation?.message ?? "")
        }
    }
}

/// The power actions, under a header with the guest's state. One that needs
/// confirming goes to `asking`, for the menu's owner to ask.
struct PowerMenuItems: View {
    let tab: SessionTab
    @Binding var asking: PowerActionRecord?

    static func usable(_ tab: SessionTab) -> Bool {
        guard tab.guest != nil else { return false }
        return tab.phase == .connected || tab.isGuestOff
    }

    var body: some View {
        Section(tab.guestStatus?.header(now: .now) ?? tab.guestName) {
            ForEach(PowerActionRecord.menu(kind: tab.guest?.kind ?? .qemu, off: tab.isGuestOff),
                    id: \.self) { action in
                Button(action.title, systemImage: action.symbol) {
                    if action.confirmation(name: tab.guestName) == nil { tab.power(action) } else {
                        asking = action
                    }
                }
                .accessibilityIdentifier("power-\(action.id)")
            }
        }
    }
}

/// Shortcuts the local system keeps for itself, sent to the remote: Windows
/// shortcuts on RDP tabs.
struct SendKeysMenu: View {
    let tab: SessionTab

    var body: some View {
        Menu {
            ForEach(KeyCombo.sendKeys(for: tab.endpointProtocol)) { combo in
                Button(combo.title) { tab.graphics?.send(combo) }
            }
            Menu("Function Keys") {
                ForEach(KeyCombo.functionKeys) { combo in
                    Button(combo.title) { tab.graphics?.send(combo) }
                }
            }
        } label: {
            Label("Send Keys", systemImage: "command")
        }
        .help("Send Keys")
        .accessibilityIdentifier("sendKeys")
    }
}

/// Sends the pasteboard to the remote clipboard. A system paste
/// button, so iOS doesn't ask before Halo reads the pasteboard.
struct PasteToRemoteButton: View {
    let tab: SessionTab

    var body: some View {
        Group {
            if tab.endpointProtocol == .rdp {
                #if os(iOS)
                PasteButton(supportedContentTypes: [.text, .html, .rtf, .url, .image, .data, .fileURL]) { providers in
                    tab.graphics?.pasteProviders(providers, sendShortcut: false)
                }
                #else
                PasteButton(supportedContentTypes: [.text, .html, .rtf, .image, .fileURL]) { _ in
                    Task { @MainActor in tab.graphics?.pasteToRemoteFromToolbar() }
                }
                #endif
            } else {
                PasteButton(payloadType: String.self) { strings in
                    let text = strings.joined(separator: "\n")
                    Task { @MainActor in tab.graphics?.pasteToRemote(text) }
                }
            }
        }
        .toolbarPasteStyle()
        .help("Paste to Remote")
        .accessibilityIdentifier("pasteToRemote")
    }
}

/// GL.iNet / PiKVM: types the pasteboard's text into the computer as key
/// presses, asking first when it's long or has characters the KVM can't type.
/// iOS: a system paste button, so the pasteboard is read only on this tap,
/// without the paste prompt.
struct TypeClipboardButton: View {
    let tab: SessionTab

    var body: some View {
        button
            .help("Type Clipboard")
            .accessibilityIdentifier("typeClipboard")
            .alert(tab.pendingType?.question.title ?? "", isPresented: Binding(
                get: { tab.pendingType != nil }, set: { if !$0 { tab.pendingType = nil } }
            ), presenting: tab.pendingType) { pending in
                Button("Cancel", role: .cancel) { tab.pendingType = nil }
                    .keyboardShortcut(.defaultAction)
                Button("Type") { tab.type(pending) }
            } message: { pending in
                Text(pending.question.message)
            }
    }

    @ViewBuilder private var button: some View {
        #if os(iOS)
        PasteButton(payloadType: String.self) { strings in
            let text = strings.joined(separator: "\n")
            Task { @MainActor in tab.typeClipboard(text) }
        }
        .toolbarPasteStyle()
        #else
        Button("Type Clipboard", systemImage: "keyboard.badge.ellipsis") {
            tab.typeClipboard(tab.graphics?.pasteboard.string ?? "")
        }
        #endif
    }
}

extension View {
    /// A system paste button drawn like the toolbar's other buttons: the
    /// symbol alone in a neutral gray circle, not the accent-colored rounded
    /// square it draws by default. Its symbol stays white whatever the style
    /// says, so the gray is dark enough to read it in light and dark mode.
    func toolbarPasteStyle() -> some View {
        labelStyle(.iconOnly)
            .buttonBorderShape(.circle)
            .tint(.gray)
    }
}

#if os(iOS)
/// Shows or hides the software keyboard (and its extra keys).
struct KeyboardButton: View {
    let tab: SessionTab

    var body: some View {
        Button {
            tab.graphics?.view.toggleKeyboard()
        } label: {
            Label("Keyboard", systemImage: tab.hasKeyboard ? "keyboard.chevron.compact.down" : "keyboard")
        }
        .accessibilityValue(tab.hasKeyboard ? "shown" : "hidden")
        .accessibilityIdentifier("keyboardButton")
    }
}

/// Switches between trackpad and direct touch.
struct TouchModeButton: View {
    @Bindable var tab: SessionTab

    var body: some View {
        Button {
            tab.touchMode = tab.touchMode == .trackpad ? .direct : .trackpad
        } label: {
            Label(tab.touchMode.title, systemImage: tab.touchMode == .trackpad
                  ? "rectangle.and.hand.point.up.left" : "hand.point.up.left")
        }
        .accessibilityValue(tab.touchMode.title)
        .accessibilityIdentifier("touchMode")
    }
}
#endif

struct DisplayModeMenu: View {
    @Environment(SessionStore.self) private var sessions
    @Environment(LibraryStore.self) private var library
    @Bindable var tab: SessionTab

    var body: some View {
        Menu {
            Picker("Display", selection: $tab.displayMode) {
                ForEach(DisplayMode.allCases) { mode in
                    Text(mode.title).tag(mode)
                }
            }
            .pickerStyle(.inline)
            Divider()
            Button("Save as Connection Default") { sessions.saveDisplayModeAsDefault(tab, library: library) }
                .accessibilityIdentifier("saveDisplayDefault")
        } label: {
            Label("Display", systemImage: tab.displayMode == .smartSizing
                  ? "arrow.down.right.and.arrow.up.left" : "1.magnifyingglass")
        }
        .accessibilityValue(tab.displayMode.title)
        .accessibilityIdentifier("displayMode")
    }
}

/// RDP: the scale Windows draws at, or Low resolution. With FitWindow in
/// Smart sizing it applies at once; in Actual size when Smart sizing is
/// chosen or on the next connection; with Fixed or MatchDisplay on the next connection.
struct DisplayScalingMenu: View {
    @Environment(SessionStore.self) private var sessions
    @Environment(LibraryStore.self) private var library
    @Bindable var tab: SessionTab

    /// The menu's choices, plus another percentage the connection's setting chose.
    private var choices: [DisplayScaling] {
        let menu = DisplayScaling.menu
        return menu.contains(tab.displayScaling) ? menu : menu + [tab.displayScaling]
    }

    /// When a change doesn't apply at once. `followsView` isn't observable:
    /// it reflects the settings read at the last connect.
    private var waitNote: String? {
        guard let graphics = tab.graphics else { return nil }
        if !graphics.followsView { return "Applies the next time you connect" }
        return tab.displayMode == .smartSizing ? nil : "Applies in Smart Sizing or the next time you connect"
    }

    var body: some View {
        Menu {
            Picker("Display Scaling", selection: $tab.displayScaling) {
                ForEach(choices) { scaling in
                    Text(scaling.title).tag(scaling)
                }
            }
            .pickerStyle(.inline)
            if let waitNote {
                Text(waitNote)
            }
            Divider()
            Button("Save as Connection Default") { sessions.saveDisplayScalingAsDefault(tab, library: library) }
                .accessibilityIdentifier("saveScalingDefault")
        } label: {
            Label("Display Scaling", systemImage: "textformat.size")
        }
        .help("Display Scaling")
        .accessibilityValue(tab.displayScaling.title)
        .accessibilityIdentifier("displayScaling")
    }
}

struct FullScreenButton: View {
    @Environment(SessionStore.self) private var sessions

    var body: some View {
        Button {
            #if os(macOS)
            NSApp.keyWindow?.toggleFullScreen(nil)
            #else
            withAnimation { sessions.fullScreen.toggle() }
            #endif
        } label: {
            Label("Full Screen", systemImage: sessions.fullScreen
                  ? "arrow.down.right.and.arrow.up.left.rectangle" : "arrow.up.left.and.arrow.down.right.rectangle")
        }
        .accessibilityIdentifier("fullScreen")
    }
}

/// iPhone: the toolbar floats over the remote screen, and can be dragged
/// out of the way.
struct FloatingSessionToolbar: View {
    let tab: SessionTab
    @State private var offset: CGSize = .zero
    @GestureState private var drag: CGSize = .zero

    var body: some View {
        HStack(spacing: 16) {
            Image(systemName: "line.3.horizontal")
                .foregroundStyle(.secondary)
                .accessibilityHidden(true)
            SessionToolbarItems(tab: tab)
                .labelStyle(.iconOnly)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .background(.regularMaterial, in: Capsule())
        .offset(x: offset.width + drag.width, y: offset.height + drag.height)
        .gesture(
            DragGesture()
                .updating($drag) { value, state, _ in state = value.translation }
                .onEnded { value in
                    offset.width += value.translation.width
                    offset.height += value.translation.height
                }
        )
        .padding(.bottom, 12)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("sessionToolbar")
    }
}

import SwiftUI

/// One tab's terminal or remote desktop, its status overlay and its prompt sheets.
struct SessionContentView: View {
    @Environment(SessionStore.self) private var sessions
    @Environment(LibraryStore.self) private var library
    @Environment(\.colorScheme) private var colorScheme
    let tab: SessionTab

    var body: some View {
        @Bindable var tab = tab
        ZStack {
            if let terminal = tab.terminal {
                TerminalHostView(terminal: terminal, focused: tab.phase == .connected && tab.prompt == nil)
            } else if let graphics = tab.graphics {
                GraphicalHostView(controller: graphics, focused: tab.phase == .connected && tab.prompt == nil)
                    #if os(iOS)
                    // The view keeps its size under the keyboard (resizing it would resize
                    // the remote desktop); the desktop moves up within it instead.
                    .ignoresSafeArea(.keyboard)
                    #endif
                if !graphics.canDraw {
                    Text("This device can't draw remote screens (no Metal).")
                        .foregroundStyle(.secondary)
                }
                if tab.phase == .connected && !tab.videoSignal {
                    NoSignalOverlay()
                }
            }
            if tab.phase != .connected {
                SessionStatusOverlay(tab: tab)
            }
        }
        .overlay(alignment: .top) {
            VStack(spacing: 0) {
                #if os(macOS)
                if tab.keyboardHint {
                    KeyboardHint(host: tab.hostName)
                        .task {
                            try? await Task.sleep(for: .seconds(3))
                            tab.keyboardHint = false
                        }
                }
                #endif
                if let notice = tab.notice {
                    NoticeBanner(message: notice) { tab.notice = nil }
                        // Notices are informational: they fade after a while.
                        .task(id: notice) {
                            try? await Task.sleep(for: .seconds(10))
                            if tab.notice == notice { tab.notice = nil }
                        }
                }
            }
        }
        .background(Color(white: colorScheme == .dark ? 0.12 : 1))
        .onAppear { tab.terminal?.setDarkMode(colorScheme == .dark) }
        .onChange(of: colorScheme) { _, scheme in tab.terminal?.setDarkMode(scheme == .dark) }
        .sheet(item: Binding(get: { tab.prompt }, set: { _ in })) { prompt in
            SessionPromptSheet(tab: tab, prompt: prompt)
        }
    }
}

/// Connecting, reconnecting, closed and not-connected states, over the scrollback or last frame.
struct SessionStatusOverlay: View {
    @Environment(SessionStore.self) private var sessions
    @Environment(LibraryStore.self) private var library
    let tab: SessionTab

    var body: some View {
        VStack(spacing: 12) {
            switch tab.phase {
            case .connecting, .authenticating:
                ProgressView()
                Text(tab.starting ? "Starting \(tab.guestName)…"
                     : tab.phase == .connecting ? "Connecting to \(tab.hostName)…" : "Signing in…")
                    .accessibilityIdentifier("overlayProgress")
                Button("Cancel") { sessions.close(tab) }
                    .accessibilityIdentifier("overlayCancel")
            case .reconnecting(let attempt, let secs):
                ProgressView()
                Text("Reconnecting… (attempt \(attempt), next try in \(secs) s)")
                HStack {
                    Button("Retry Now") { tab.retryNow() }
                        .accessibilityIdentifier("overlayRetry")
                    Button("Cancel") { sessions.close(tab) }
                }
            case .closed(let reason):
                Text(reason.message(host: tab.hostName, certificates: tab.usesCertificates,
                                    explained: tab.endpointProtocol == .proxmox,
                                    explainsUnsupported: tab.explainsUnsupported))
                    .multilineTextAlignment(.center)
                    .accessibilityIdentifier("overlayMessage")
                HStack {
                    Button("Reconnect") { sessions.connect(tab, library: library) }
                        .buttonStyle(.borderedProminent)
                        .accessibilityIdentifier("overlayReconnect")
                    if reason.offersEdit(explained: tab.endpointProtocol == .proxmox) { editButton }
                }
            case .notConnected:
                Text("Not connected")
                HStack {
                    Button("Connect") { sessions.connect(tab, library: library) }
                        .buttonStyle(.borderedProminent)
                        .accessibilityIdentifier("overlayConnect")
                    editButton
                }
            case .guestOff:
                Text("\(tab.guestName) is off")
                    .accessibilityIdentifier("overlayMessage")
                HStack {
                    Button("Start") { tab.power(.start) }
                        .buttonStyle(.borderedProminent)
                        .accessibilityIdentifier("overlayStart")
                    Button("Close") { sessions.close(tab) }
                        .accessibilityIdentifier("overlayClose")
                }
            case .unavailable(let message):
                Text(message).multilineTextAlignment(.center)
                    .accessibilityIdentifier("overlayMessage")
                Button("Close Tab") { sessions.close(tab) }
                    .accessibilityIdentifier("overlayClose")
            case .connected:
                EmptyView()
            }
        }
        .padding(20)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
        .padding()
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("sessionOverlay")
    }

    private var editButton: some View {
        Button("Edit Connection") {
            sessions.editRequest = EditRequest(vault: tab.vaultId, host: tab.hostId, endpoint: tab.endpointId)
        }
        .accessibilityIdentifier("overlayEdit")
    }
}

/// Mac: shown for a few seconds when keys start going to the remote screen.
struct KeyboardHint: View {
    let host: String

    var body: some View {
        Label("Keys go to \(host). Press ⌃⌥⌘ together to use them in Halo.", systemImage: "keyboard")
            .font(.callout)
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(.regularMaterial, in: Capsule())
            .padding(8)
            .allowsHitTesting(false)
            .accessibilityIdentifier("keyboardHint")
    }
}

/// A dismissible line over the terminal, for `SessionEvent.notice`.
struct NoticeBanner: View {
    let message: String
    let dismiss: () -> Void

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
            Text(message).font(.callout)
            Spacer(minLength: 0)
            Button(action: dismiss) {
                Image(systemName: "xmark").font(.caption.bold())
            }
            .buttonStyle(.borderless)
            .accessibilityLabel("Dismiss")
        }
        .padding(10)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 10))
        .padding(8)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("sessionNotice")
    }
}

/// GL.iNet / PiKVM: the computer behind the KVM sends no video (it's off,
/// asleep or unplugged). Shown over the last frame; input still goes through.
struct NoSignalOverlay: View {
    var body: some View {
        Label("No video from the computer", systemImage: "video.slash")
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .background(.regularMaterial, in: Capsule())
            .allowsHitTesting(false)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("noSignal")
    }
}

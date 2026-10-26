import Foundation
import Observation

/// One tab: a connection, its terminal, and (while connected) its Rust session.
/// The terminal outlives sessions, so Reconnect keeps the scrollback.
@MainActor
@Observable
final class SessionTab: Identifiable {
    let id = UUID()
    let hostId: String
    let endpointId: String
    var hostName: String
    var protocolTitle: String
    var phase: TabPhase = .notConnected
    /// The question the session is waiting on, shown as a sheet over the tab.
    var prompt: TabPrompt?
    /// A bell rang while the tab was in the background.
    var bell = false
    /// The remote window title (OSC 0/2), for tooltips.
    var remoteTitle: String?
    /// Something went wrong that doesn't end the session (a save failed); shown as a banner.
    var notice: String?

    @ObservationIgnored let terminal: TerminalController
    @ObservationIgnored private(set) var session: SshSession?
    @ObservationIgnored private var pump: Task<Void, Never>?
    /// The store decides whether a bell marks the tab (only when it isn't selected).
    @ObservationIgnored var onBell: (() -> Void)?

    var title: String { "\(hostName) · \(protocolTitle)" }

    init(hostId: String, endpointId: String, hostName: String, protocolTitle: String,
         appearance: TerminalAppearance) {
        self.hostId = hostId
        self.endpointId = endpointId
        self.hostName = hostName
        self.protocolTitle = protocolTitle
        terminal = TerminalController(appearance: appearance)
        terminal.onInput = { [weak self] bytes in self?.session?.send(bytes: Data(bytes)) }
        terminal.onResize = { [weak self] cols, rows in
            self?.session?.resize(cols: UInt16(clamping: cols), rows: UInt16(clamping: rows))
        }
        terminal.onTitle = { [weak self] title in self?.remoteTitle = title }
        terminal.onBell = { [weak self] in self?.onBell?() }
    }

    /// Starts relaying a new session's events. Any previous session is closed.
    func attach(_ session: SshSession) {
        detach()
        self.session = session
        phase = .connecting
        prompt = nil
        pump = Task { [weak self] in
            while !Task.isCancelled {
                let event = await session.nextEvent()
                guard let self, !Task.isCancelled else { return }
                self.apply(event)
                if case .closed = event { return }
            }
        }
    }

    /// Closes the session (if any) and stops relaying its events.
    func detach() {
        pump?.cancel()
        pump = nil
        session?.close()
        session = nil
    }

    func apply(_ event: SessionEvent) {
        switch event {
        case .state(let state):
            phase = TabPhase(state)
        case .output(let bytes):
            terminal.feed(bytes)
        case .reconnected(let atMs):
            let time = Date(timeIntervalSince1970: TimeInterval(atMs) / 1000)
            terminal.feedMarker("reconnected \(time.formatted(date: .omitted, time: .shortened))")
        case .trustPrompt(let id, let host, let port, let keyType, let fingerprint, let kind):
            prompt = .trust(promptId: id, host: host, port: port, keyType: keyType, fingerprint: fingerprint, kind: kind)
        case .credentialPrompt(let id, let kind, let reason, let canSave, let savingReplaces, let message):
            prompt = .credential(promptId: id, kind: kind, reason: reason, canSave: canSave,
                                 savingReplaces: savingReplaces, message: message)
        case .kbdInteractivePrompt(let id, let name, let instructions, let prompts):
            prompt = .kbd(promptId: id, name: name, instructions: instructions, prompts: prompts)
        case .notice(let message):
            notice = message
        case .insecurePrompt, .desktopResized, .cursor, .clipboard, .bell:
            break // Graphical sessions only; terminal tabs never see these.
        case .closed(let reason):
            prompt = nil
            session = nil
            // Closing from a prompt (Cancel) leaves a tab the user can connect again.
            phase = reason == .userClosed ? .notConnected : .closed(reason)
        }
    }

    func answerTrust(_ trust: Bool) {
        guard case .trust(let id, _, _, _, _, _)? = prompt else { return }
        prompt = nil
        session?.answerTrust(promptId: id, trust: trust)
    }

    /// `nil` cancels, which ends the connection attempt.
    func answerCredential(_ answer: CredentialAnswer?) {
        guard case .credential(let id, _, _, _, _, _)? = prompt else { return }
        prompt = nil
        session?.answerCredential(promptId: id, answer: answer)
    }

    func answerKbd(_ answers: [String]?) {
        guard case .kbd(let id, _, _, _)? = prompt else { return }
        prompt = nil
        session?.answerKbdInteractive(promptId: id, answers: answers)
    }

    /// Skips the wait before the next automatic reconnect attempt.
    func retryNow() {
        session?.reconnect()
    }
}

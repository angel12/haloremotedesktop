import Foundation
import Observation
import os

/// Session lifecycle (connects, reconnect attempts, closes), so a reconnect
/// storm can be traced afterwards with `log show`. Never logs secrets.
let sessionLog = Logger(subsystem: "com.spencermcguire.halord", category: "session")

/// One tab: a connection, its terminal or remote desktop view, and (while
/// connected) its Rust session. The view outlives sessions, so Reconnect keeps
/// the scrollback or the last frame.
@MainActor
@Observable
final class SessionTab: Identifiable {
    let id = UUID()
    /// The vault the connection belongs to ("" in tests that build tabs by hand).
    let vaultId: String
    let hostId: String
    let endpointId: String
    let endpointProtocol: ProtocolTag
    var hostName: String
    var protocolTitle: String
    var phase: TabPhase = .notConnected {
        didSet {
            graphics?.live = phase == .connected
            // Starting lasts until the guest's console connects, or the start fails.
            if phase.isLive == false || phase == .connected || phase == .guestOff { starting = false }
            if phase == .connected { commitSaveForMe() }
            if phase.isLive == false { pendingSaveForMe = nil }
        }
    }
    /// Proxmox: Start was pressed on the off screen; the overlay says "Starting…".
    var starting = false
    /// The question the session is waiting on, shown as a sheet over the tab.
    var prompt: TabPrompt?
    /// A bell rang while the tab was in the background.
    var bell = false
    /// The remote window title (OSC 0/2), for tooltips.
    var remoteTitle: String?
    /// Something went wrong that doesn't end the session (a save failed); shown as a banner.
    var notice: String?
    /// Graphical tabs: how the desktop fits the view (the toolbar changes it).
    var displayMode: DisplayMode = .smartSizing {
        didSet { graphics?.mode = displayMode }
    }
    /// Graphical tabs: the VNC connection is view-only (the toolbar shows a lock).
    var viewOnly = false
    /// Graphical tabs: the connection's clipboard setting (Paste to Remote shows when on).
    var sendsClipboard = true
    /// Graphical tabs: what the remote end can do; the protocol's expected
    /// set until a session opens, then the session's (the toolbar reads it).
    var capabilities: GraphicalCapabilities = .desktop {
        didSet { graphics?.capabilities = capabilities }
    }
    /// GL.iNet / PiKVM: the computer behind the KVM is sending video. False
    /// shows "No video from the computer" over the last frame.
    var videoSignal = true
    /// Type Clipboard's question and the text it is about (the toolbar's alert).
    struct PendingType: Equatable {
        var text: String
        var question: TypeClipboard.Question
    }

    /// GL.iNet / PiKVM: text Type Clipboard asks about before typing it.
    var pendingType: PendingType?
    /// RDP tabs: Windows' display scaling (the toolbar changes it; with
    /// FitWindow it applies at once, otherwise on the next connection).
    var displayScaling: DisplayScaling = .auto {
        didSet { graphics?.displayScaling = displayScaling }
    }
    /// Graphical tabs on iPhone and iPad: trackpad or direct touch (the toolbar switches it).
    var touchMode: TouchMode = .trackpad {
        didSet { graphics?.touchMode = touchMode }
    }
    /// Proxmox tabs: the guest the connection opens, read from its settings
    /// when the tab opens and each time it connects.
    var guest: ProxmoxGuestRecord?
    /// Proxmox tabs: the guest's power state, for the power menu.
    var guestStatus: GuestStatus?
    /// Mac: keys just started going to the remote; the view says how to get them back.
    var keyboardHint = false
    /// Graphical tabs: the screen has the keyboard (iOS: the software keyboard is up).
    var hasKeyboard = false

    /// SSH tabs.
    @ObservationIgnored let terminal: TerminalController?
    /// Remote Desktop, VNC and Screen Sharing tabs.
    @ObservationIgnored let graphics: GraphicalController?
    /// Remote Desktop tabs: the remote's sound, played while the tab is in front.
    @ObservationIgnored let audio: AudioPlayer?
    @ObservationIgnored private(set) var session: TabSession?
    @ObservationIgnored private var pump: Task<Void, Never>?
    /// RDP: reads the session's sound (`next_audio`).
    @ObservationIgnored private var audioPump: Task<Void, Never>?
    /// RDP: how many sessions' sound the tab has started reading (tests read it).
    @ObservationIgnored private(set) var audioStarts = 0
    /// RDP: a connect waiting for the view's first layout (the store starts it).
    @ObservationIgnored var pendingConnect: Task<Void, Never>?
    /// The store decides whether a bell marks the tab (only when it isn't selected).
    @ObservationIgnored var onBell: (() -> Void)?
    /// Whether the tab is the one on screen (iOS takes the remote's clipboard only then).
    @ObservationIgnored var isFront: () -> Bool = { true }
    /// The vault's role for this member (nil: not a shared vault). Read when a prompt shows.
    @ObservationIgnored var accessProvider: () -> VaultAccess? = { nil }
    /// Keeps a sign-in for this computer for this member only (`saveForMe`); returns an error message.
    @ObservationIgnored var saveForMeHandler: ((CredentialInput) -> String?)?
    /// A sign-in the person asked to keep with Save for me, saved once the connection succeeds.
    @ObservationIgnored private var pendingSaveForMe: CredentialInput?

    var title: String { "\(hostName) · \(protocolTitle)" }

    /// Proxmox: what the power menu and its questions call the guest.
    var guestName: String { guest?.displayName ?? hostName }

    /// Proxmox: the guest is switched off, so the power menu offers Start.
    var isGuestOff: Bool { phase == .guestOff || (phase == .connected && guestStatus?.state == .stopped) }

    /// RDP: the session's sound is being read.
    var readsAudio: Bool { audioPump != nil }

    /// RDP, Proxmox and KVM servers prove themselves with a certificate, not a host key.
    var usesCertificates: Bool { [.rdp, .proxmox, .piKvm].contains(endpointProtocol) }

    /// GL.iNet / PiKVM: an "unsupported" close is a sentence for the user.
    var explainsUnsupported: Bool { endpointProtocol == .piKvm }

    /// Screen Sharing tabs say they aren't encrypted (in the tooltip and the iPhone menu).
    var isScreenSharing: Bool { endpointProtocol == .screenSharing }

    /// The vault's name when more than one vault is registered (tooltips, the iPhone chip menu).
    var vaultName: String?
    /// Mac and iPad tab tooltip: the remote title, and Screen Sharing's badge.
    var tooltip: String {
        var base = remoteTitle ?? title
        if let vaultName { base += " — \(vaultName)" }
        return isScreenSharing ? "\(base) — Not encrypted" : base
    }

    /// A terminal tab (SSH).
    init(hostId: String, endpointId: String, hostName: String, protocolTitle: String,
         appearance: TerminalAppearance, vaultId: String = "") {
        self.vaultId = vaultId
        self.hostId = hostId
        self.endpointId = endpointId
        endpointProtocol = .ssh
        self.hostName = hostName
        self.protocolTitle = protocolTitle
        let terminal = TerminalController(appearance: appearance)
        self.terminal = terminal
        graphics = nil
        audio = nil
        terminal.onInput = { [weak self] bytes in self?.ssh?.send(bytes: Data(bytes)) }
        terminal.onResize = { [weak self] cols, rows in
            self?.ssh?.resize(cols: UInt16(clamping: cols), rows: UInt16(clamping: rows))
        }
        terminal.onTitle = { [weak self] title in self?.remoteTitle = title }
        terminal.onBell = { [weak self] in self?.onBell?() }
    }

    /// A remote screen tab (Remote Desktop, VNC or Screen Sharing).
    init(hostId: String, endpointId: String, hostName: String, graphical tag: ProtocolTag,
         settings: GraphicalSettings, vaultId: String = "") {
        self.vaultId = vaultId
        self.hostId = hostId
        self.endpointId = endpointId
        endpointProtocol = tag
        self.hostName = hostName
        protocolTitle = tag.shortTitle
        displayMode = settings.scaling
        displayScaling = settings.rdp?.scaling ?? .auto
        viewOnly = settings.viewOnly
        sendsClipboard = settings.clipboard
        // The controller sets its own in its init; didSet doesn't run in an initializer.
        capabilities = .expected(for: tag)
        terminal = nil
        let graphics = GraphicalController(settings: settings, protocol: tag)
        self.graphics = graphics
        audio = tag == .rdp ? AudioPlayer() : nil
        graphics.onInput = { [weak self] event in self?.graphical?.input(event: event) }
        graphics.onRequestSize = { [weak self] size in
            self?.graphical?.requestSize(width: size.width, height: size.height, scalePercent: size.scalePercent)
        }
        graphics.onClipboard = { [weak self] text in
            // Reject before UniFFI copies the Swift string into Rust.
            guard text.utf8.count <= 1024 * 1024 else {
                self?.notice = "Clipboard text is too large. Copy at most 1 MiB and try again."
                return false
            }
            return self?.graphical?.sendClipboard(text: text) ?? false
        }
        if tag == .rdp {
            graphics.onRichClipboard = { [weak self] parts in
                guard self?.graphical?.sendRichClipboard(parts: parts) == true else {
                    self?.notice = "Halo couldn’t share this clipboard. Check file names and size."
                    return false
                }
                return true
            }
            graphics.onClipboardError = { [weak self] message in self?.notice = message }
        }
        graphics.onCaptureStarted = { [weak self] in self?.keyboardHint = true }
        graphics.onKeyboardChanged = { [weak self] focused in self?.hasKeyboard = focused }
    }

    private var ssh: SshSession? {
        if case .ssh(let s)? = session { s } else { nil }
    }

    private var graphical: GraphicalSession? {
        if case .graphical(let s)? = session { s } else { nil }
    }

    /// Starts relaying a new session's events. Any previous session is closed.
    func attach(_ session: TabSession) {
        detach()
        self.session = session
        if case .graphical(let s) = session, let graphics,
           let framebuffer = HaloFramebuffer(handle: s.framebufferHandle()) {
            graphics.attach(framebuffer)
        }
        if case .graphical(let s) = session {
            capabilities = s.capabilities()
            startAudio(s)
        }
        guestStatus = nil
        videoSignal = true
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

    /// Closes the session (if any) and stops relaying its events. A graphical
    /// tab first finishes its uploads and releases the framebuffer.
    func detach() {
        pendingConnect?.cancel()
        pendingConnect = nil
        pump?.cancel()
        pump = nil
        stopAudio()
        graphics?.detach()
        session?.close()
        session = nil
    }

    /// RDP with sound played here: reads the session's sound until it closes.
    /// Each block asks whether the tab is in front, so only that tab plays;
    /// the others read and discard theirs. `attach` stops any earlier reading
    /// first, so a tab that waited for its layout starts once.
    private func startAudio(_ session: GraphicalSession) {
        guard let audio, graphics?.settings.playsSound == true else { return }
        audioStarts += 1
        audioPump = Task { [weak self] in
            while let chunk = await session.nextAudio() {
                guard let self, !Task.isCancelled else { return }
                audio.play(chunk, front: self.isFront(), at: ProcessInfo.processInfo.systemUptime)
            }
        }
    }

    private func stopAudio() {
        audioPump?.cancel()
        audioPump = nil
        audio?.stop()
    }

    /// Ends the session but keeps the tab, which then offers Connect again.
    func disconnect() {
        guard phase.isLive else { return }
        sessionLog.notice("\(self.hostId, privacy: .public): disconnected by the user")
        detach()
        phase = .notConnected
    }

    /// The tab is going away: also stops its display link.
    func shutDown() {
        graphics?.view.stopDisplayLink()
        detach()
    }

    func apply(_ event: SessionEvent) {
        switch event {
        case .state(let state):
            let proto = String(describing: endpointProtocol), what = String(describing: state)
            sessionLog.notice("\(self.hostId, privacy: .public) \(proto, privacy: .public): \(what, privacy: .public)")
            phase = TabPhase(state)
        case .output(let bytes):
            terminal?.feed(bytes)
        case .reconnected(let atMs):
            graphics?.clipboardReconnected()
            sessionLog.notice("\(self.hostId, privacy: .public): reconnected")
            let time = Date(timeIntervalSince1970: TimeInterval(atMs) / 1000)
            terminal?.feedMarker("reconnected \(time.formatted(date: .omitted, time: .shortened))")
        case .trustPrompt(let id, let host, let port, let keyType, let fingerprint, let kind):
            prompt = .trust(promptId: id, host: host, port: port, keyType: keyType, fingerprint: fingerprint, kind: kind)
        case .credentialPrompt(let id, let kind, let reason, let canSave, let savingReplaces, let message):
            pendingSaveForMe = nil
            prompt = .credential(promptId: id, kind: kind, reason: reason, canSave: canSave,
                                 savingReplaces: savingReplaces, message: message)
        case .kbdInteractivePrompt(let id, let name, let instructions, let prompts):
            prompt = .kbd(promptId: id, name: name, instructions: instructions, prompts: prompts)
        case .notice(let message):
            notice = message
        case .insecurePrompt(let id, let host, let port, let kind):
            prompt = .insecure(promptId: id, host: host, port: port, kind: kind)
        case .certificatePrompt(let id, let host, let port, let sha256, let subject, let issuer, let notBeforeMs,
                                let notAfterMs, let trustedBySystem, let nameMatches, let kind):
            var details = CertificateDetails(
                host: host, port: port, sha256: sha256, subject: subject, issuer: issuer, notBeforeMs: notBeforeMs,
                notAfterMs: notAfterMs, trustedBySystem: trustedBySystem, nameMatches: nameMatches, kind: kind)
            details.server = CertificateServer(for: endpointProtocol)
            prompt = .certificate(promptId: id, details: details)
        case .startGuestPrompt(let id, let name):
            prompt = .startGuest(promptId: id, name: name)
        case .guestStatus(let state, let uptimeSecs):
            guestStatus = GuestStatus(state: state, uptimeSecs: uptimeSecs, at: .now)
        case .desktopResized(let width, let height):
            graphics?.desktopResized(width: width, height: height)
        case .cursor(let width, let height, let hotspotX, let hotspotY, let rgba):
            // An empty shape hides the cursor.
            graphics?.setCursor(RemoteCursor(width: width, height: height, hotspotX: hotspotX,
                                             hotspotY: hotspotY, rgba: rgba))
        case .clipboardEcho:
            graphics?.remoteClipboardEcho(isFront: isFront())
        case .clipboardFiles(let enabled):
            graphics?.fileClipboardEnabled = enabled
        case .richClipboard(let parts):
            graphics?.remoteClipboard(parts, isFront: isFront())
        case .clipboard(let text):
            graphics?.remoteClipboard(text, isFront: isFront())
        case .bell:
            onBell?()
        case .videoSignal(let online):
            videoSignal = online
        case .remoteWindows:
            // Only RemoteApp sessions send these, and they aren't tabs.
            break
        case .closed(let reason):
            sessionLog.notice("\(self.hostId, privacy: .public): closed, \(reason.diagnosticName, privacy: .public)")
            prompt = nil
            videoSignal = true
            session = nil
            stopAudio()
            graphics?.detach()
            // Closing from a prompt (Cancel) leaves a tab the user can connect again.
            phase = reason == .userClosed ? .notConnected : .closed(reason)
        }
    }

    /// Answers a host-key, insecure-connection, certificate or start-guest prompt.
    func answerTrust(_ trust: Bool) {
        let id: UInt64
        switch prompt {
        case .trust(let promptId, _, _, _, _, _)?, .insecure(let promptId, _, _, _)?,
             .certificate(let promptId, _)?, .startGuest(let promptId, _)?: id = promptId
        default: return
        }
        if case .startGuest? = prompt, trust { starting = true }
        prompt = nil
        session?.answerTrust(promptId: id, trust: trust)
    }

    /// `nil` cancels, which ends the connection attempt.
    /// With `saveForMe`, the sign-in is also kept for this member after the connection works.
    func answerCredential(_ answer: CredentialAnswer?, saveForMe: CredentialInput? = nil) {
        guard case .credential(let id, _, _, _, _, _)? = prompt else { return }
        prompt = nil
        pendingSaveForMe = answer == nil ? nil : saveForMe
        session?.answerCredential(promptId: id, answer: answer)
    }

    /// Save for me, once the sign-in worked: a failed or rejected attempt keeps nothing.
    private func commitSaveForMe() {
        guard let input = pendingSaveForMe else { return }
        pendingSaveForMe = nil
        if let message = saveForMeHandler?(input) { notice = message }
    }

    func answerKbd(_ answers: [String]?) {
        guard case .kbd(let id, _, _, _)? = prompt else { return }
        prompt = nil
        ssh?.answerKbdInteractive(promptId: id, answers: answers)
    }

    /// Proxmox: starts, reboots, shuts down, resets or stops the guest. Rust
    /// reports the outcome as a notice, a status or the off state.
    func power(_ action: PowerActionRecord) {
        if action == .start && phase == .guestOff { starting = true }
        graphical?.power(action: action)
    }

    /// Skips the wait before the next automatic reconnect attempt.
    func retryNow() {
        session?.reconnect()
    }

    /// Type Clipboard: types `text` at once, or asks first when it's long or
    /// has characters the KVM can't type. Empty text does nothing; text over
    /// 1 MiB is refused with a notice.
    func typeClipboard(_ text: String) {
        switch TypeClipboard.check(text) {
        case .nothing: break
        case .tooLarge: notice = TypeClipboard.tooLargeNotice
        case .ready: graphics?.typeText(text)
        case .confirm(let question): pendingType = PendingType(text: text, question: question)
        }
    }

    /// The alert's Type: types the text it asked about.
    func type(_ pending: PendingType) {
        pendingType = nil
        graphics?.typeText(pending.text)
    }
}

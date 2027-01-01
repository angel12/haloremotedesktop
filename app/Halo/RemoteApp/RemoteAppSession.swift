#if os(macOS)
import AppKit
import os

private let remoteAppLog = Logger(subsystem: "com.spencermcguire.halord", category: "remoteapp")

/// A RemoteApp opened from an RD Web `.rdp` file: one RDP session whose
/// remote windows each get a Mac window of their own.
///
/// The remote desktop is the main screen's visible area, in pixels at the
/// screen's scale, so a remote pixel is a Mac pixel and remote (0, 0) is the
/// top left of the area below the menu bar. Each window shows its rectangle of
/// the shared framebuffer; the Windows title bar and borders are in those
/// pixels, so moving, resizing and the window buttons are the server's.
@MainActor
final class RemoteAppSession {
    /// Open sessions, kept alive until they close.
    private static var sessions: [RemoteAppSession] = []

    let name: String
    private let session: GraphicalSession
    /// Backing scale: remote pixels per Mac point.
    private let scale: CGFloat
    /// Where remote (0, 0) is, in screen points (top left of the visible frame).
    private let origin: CGPoint
    private var windows: [UInt32: RemoteAppWindow] = [:]
    private var framebuffer: HaloFramebuffer?
    private var epoch: UInt64?
    /// Windows whose pixels must be copied on the next frame.
    private var dirty = Set<UInt32>()
    private var timer: Timer?
    private var pump: Task<Void, Never>?
    private var keys = HeldKeys()
    private(set) var cursor: NSCursor = .arrow
    private var clipboard = ClipboardSync.platform

    // MARK: Opening

    /// Opens the program in an RD Web `.rdp` file, signing in as `username`
    /// when given (a workspace's) and asking otherwise.
    static func open(core: HaloCore, rdpFile data: Data, username: String? = nil, password: String? = nil) {
        do {
            let info = try remoteAppInfo(rdpFile: data)
            guard let screen = NSScreen.main else { return }
            let scale = screen.backingScaleFactor
            let frame = screen.visibleFrame
            let view = GraphicalOpen(
                width: UInt32(frame.width * scale), height: UInt32(frame.height * scale),
                scalePercent: UInt32((scale * 100).rounded()),
                keyboardLayout: KeyboardLayout.tag(setting: "auto") { KeyboardLayout.hardware },
                phone: false)
            let session = try core.openRemoteApp(rdpFile: data, view: view, username: username,
                                                 password: password)
            let app = RemoteAppSession(name: info.name, session: session, scale: scale,
                                       origin: CGPoint(x: frame.minX, y: frame.maxY))
            app.clipboard.enabled = info.clipboard
            sessions.append(app)
            remoteAppLog.notice("opening RemoteApp")
            app.start()
        } catch {
            alert("Couldn't open the RemoteApp.", presentableMessage(error))
        }
    }

    private init(name: String, session: GraphicalSession, scale: CGFloat, origin: CGPoint) {
        self.name = name
        self.session = session
        self.scale = scale
        self.origin = origin
        // Opening a RemoteApp does not share the pre-existing Mac clipboard.
        clipboard.wrote(changeCount: SystemPasteboard.shared.changeCount)
    }

    private func start() {
        framebuffer = HaloFramebuffer(handle: session.framebufferHandle())
        let session = session
        pump = Task { [weak self] in
            while !Task.isCancelled {
                let event = await session.nextEvent()
                guard let self, !Task.isCancelled else { return }
                self.apply(event)
                if case .closed = event { return }
            }
        }
        let timer = Timer(timeInterval: 1.0 / 60, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.render() }
        }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
    }

    // MARK: Events

    private func apply(_ event: SessionEvent) {
        switch event {
        case .remoteWindows(let list, let active):
            update(list, active: active)
        case .certificatePrompt(let id, let host, let port, let sha256, let subject, let issuer, let notBeforeMs,
                                let notAfterMs, let trustedBySystem, let nameMatches, let kind):
            let details = CertificateDetails(host: host, port: port, sha256: sha256, subject: subject, issuer: issuer,
                                             notBeforeMs: notBeforeMs, notAfterMs: notAfterMs,
                                             trustedBySystem: trustedBySystem, nameMatches: nameMatches, kind: kind)
            session.answerTrust(promptId: id, trust: Self.askTrust(details) { $0.runModal() })
        case .credentialPrompt(let id, _, let reason, _, _, let message):
            session.answerCredential(promptId: id, answer: askCredential(reason: reason, message: message))
        case .cursor(let width, let height, let hotspotX, let hotspotY, let rgba):
            setCursor(RemoteCursor(width: width, height: height, hotspotX: hotspotX, hotspotY: hotspotY,
                                   rgba: rgba))
        case .clipboardFiles(let enabled):
            clipboard.fileStreaming = enabled
        case .clipboardEcho:
            guard clipboard.enabled else { return }
            clipboard.receivedEcho(changeCount: SystemPasteboard.shared.changeCount)
        case .clipboard(let text):
            guard clipboard.enabled else { return }
            clipboard.lastSentText = nil
            SystemPasteboard.shared.setString(text)
            markRemoteCopy()
        case .richClipboard(let parts):
            guard clipboard.enabled else { return }
            if parts.isEmpty {
                clipboard.remoteOffer(changeCount: SystemPasteboard.shared.changeCount)
            } else {
                clipboard.wrote(changeCount: SystemPasteboard.shared.changeCount)
                clipboard.lastSentText = nil
                if SystemPasteboard.shared.writeRDP(parts) { markRemoteCopy() }
                else { Self.alert(name, "Halo couldn’t read the remote clipboard.") }
            }
        case .desktopResized:
            dirty.formUnion(windows.keys)
        case .notice(let message):
            Self.alert(name, message)
        case .state(let state):
            remoteAppLog.notice("RemoteApp: \(String(describing: state), privacy: .public)")
        case .closed(let reason):
            finish(reason)
        case .trustPrompt(let id, _, _, _, _, _), .insecurePrompt(let id, _, _, _),
             .startGuestPrompt(let id, _):
            session.answerTrust(promptId: id, trust: false)
        case .reconnected:
            clipboard.reconnected()
        case .kbdInteractivePrompt, .output, .guestStatus, .bell, .videoSignal:
            break
        }
    }

    private func finish(_ reason: CloseReason) {
        remoteAppLog.notice("RemoteApp: closed, \(reason.diagnosticName, privacy: .public)")
        timer?.invalidate()
        timer = nil
        for window in windows.values { window.dismiss() }
        windows.removeAll()
        framebuffer = nil
        Self.sessions.removeAll { $0 === self }
        switch reason {
        // Closed here, or the program exited and Windows ended the session.
        case .userClosed, .remoteClosed: break
        default: Self.alert("\(name) closed.", reason.message(host: name, certificates: true))
        }
    }

    // MARK: Windows

    /// Remote pixels to a Mac window frame in screen points.
    private func frame(of w: RemoteWindow) -> NSRect {
        NSRect(x: origin.x + CGFloat(w.x) / scale,
               y: origin.y - (CGFloat(w.y) + CGFloat(w.height)) / scale,
               width: CGFloat(w.width) / scale, height: CGFloat(w.height) / scale)
    }

    private func update(_ list: [RemoteWindow], active: UInt32?) {
        let ids = Set(list.map(\.id))
        for (id, window) in windows where !ids.contains(id) {
            window.dismiss()
            windows[id] = nil
        }
        // Bottom of the Z order first, so later windows order above earlier ones.
        for info in list {
            let window: RemoteAppWindow
            if let existing = windows[info.id] {
                window = existing
                if existing.info != info { dirty.insert(info.id) }
            } else {
                window = RemoteAppWindow(info: info, app: self)
                windows[info.id] = window
                dirty.insert(info.id)
            }
            let wasMinimized = window.info.minimized
            window.info = info
            window.title = info.title.isEmpty ? name : info.title
            window.level = info.transient ? .popUpMenu : (info.topmost ? .floating : .normal)
            if !info.minimized {
                window.setFrame(frame(of: info), display: false)
            }
            if info.owner != 0, let owner = windows[info.owner], window.parent !== owner,
               !owner.isMiniaturized {
                window.parent?.removeChildWindow(window)
                owner.addChildWindow(window, ordered: .above)
            }
            if info.minimized {
                if window.isVisible, !window.isMiniaturized { window.miniaturize(nil) }
            } else if window.isMiniaturized {
                window.deminiaturize(nil)
            } else if !window.isVisible || wasMinimized {
                window.orderFront(nil)
            }
        }
        if let active, let window = windows[active], !window.info.transient, !window.isKeyWindow,
           !window.info.minimized, NSApp.isActive {
            window.makeKeyAndOrderFront(nil)
        }
    }

    /// Copies the changed windows' pixels out of the framebuffer.
    private func render() {
        guard let framebuffer, !windows.isEmpty, let frame = framebuffer.lock(maxDamage: 64) else { return }
        defer { framebuffer.unlock() }
        if frame.epoch != epoch {
            epoch = frame.epoch
            framebuffer.ackEpoch(frame.epoch)
            dirty.formUnion(windows.keys)
        }
        for damage in frame.damage {
            let rect = CGRect(x: damage.x, y: damage.y, width: damage.width, height: damage.height)
            for (id, window) in windows where window.remoteRect.intersects(rect) {
                dirty.insert(id)
            }
        }
        for id in dirty {
            windows[id]?.show(Self.crop(frame, window: windows[id]?.remoteRect ?? .zero))
        }
        dirty.removeAll()
    }

    /// `rect` of the frame as an image; parts off the desktop are black.
    private static func crop(_ frame: LockedFrame, window rect: CGRect) -> CGImage? {
        guard let width = Int(exactly: rect.width), let height = Int(exactly: rect.height),
              (1...16384).contains(width), (1...16384).contains(height),
              width * height <= 32 * 1024 * 1024 else { return nil }
        let bounds = CGRect(x: 0, y: 0, width: frame.width, height: frame.height)
        let visible = rect.intersection(bounds)
        let rowBytes = width * 4
        var data = Data(count: rowBytes * height)
        if !visible.isNull, visible.width > 0, visible.height > 0 {
            let srcX = Int(visible.minX), srcY = Int(visible.minY)
            let dstX = srcX - Int(rect.minX), dstY = srcY - Int(rect.minY)
            let copyBytes = Int(visible.width) * 4
            data.withUnsafeMutableBytes { dst in
                guard let base = dst.baseAddress else { return }
                for row in 0..<Int(visible.height) {
                    let from = frame.pixels + (srcY + row) * frame.stride + srcX * 4
                    let to = base + (dstY + row) * rowBytes + dstX * 4
                    to.copyMemory(from: from, byteCount: copyBytes)
                }
            }
        }
        guard let provider = CGDataProvider(data: data as CFData) else { return nil }
        // BGRX in memory: 32-bit little-endian xRGB.
        let info = CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipFirst.rawValue
                                | CGBitmapInfo.byteOrder32Little.rawValue)
        return CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32,
                       bytesPerRow: rowBytes, space: CGColorSpace(name: CGColorSpace.sRGB)!,
                       bitmapInfo: info, provider: provider, decode: nil, shouldInterpolate: false,
                       intent: .defaultIntent)
    }

    private func setCursor(_ shape: RemoteCursor?) {
        guard let shape else {
            cursor = NSCursor(image: NSImage(size: NSSize(width: 1, height: 1)), hotSpot: .zero)
            return applyCursor()
        }
        guard let provider = CGDataProvider(data: shape.rgba as CFData),
              let image = CGImage(width: shape.width, height: shape.height, bitsPerComponent: 8,
                                  bitsPerPixel: 32, bytesPerRow: shape.width * 4,
                                  space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                  bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.last.rawValue),
                                  provider: provider, decode: nil, shouldInterpolate: false,
                                  intent: .defaultIntent) else { return }
        let size = NSSize(width: CGFloat(shape.width) / scale, height: CGFloat(shape.height) / scale)
        cursor = NSCursor(image: NSImage(cgImage: image, size: size),
                          hotSpot: NSPoint(x: CGFloat(shape.hotspotX) / scale,
                                           y: CGFloat(shape.hotspotY) / scale))
        applyCursor()
    }

    private func applyCursor() {
        for window in windows.values { window.invalidateCursorRects(for: window.remoteView) }
        if windows.values.contains(where: { $0.isKeyWindow }) { cursor.set() }
    }

    // MARK: Input (from the windows)

    func send(_ event: InputEvent) {
        session.input(event: event)
    }

    /// A Mac window point to remote desktop pixels.
    func pointer(_ point: NSPoint, in window: RemoteAppWindow) {
        let x = max(0, CGFloat(window.info.x) + point.x * scale)
        let y = max(0, CGFloat(window.info.y) + point.y * scale)
        guard x <= CGFloat(UInt32.max), y <= CGFloat(UInt32.max) else { return }
        send(.pointerMove(x: UInt32(x), y: UInt32(y)))
    }

    func macKey(code: UInt16, kind: MacKeyKind, flags: UInt) {
        guard let usage = MacKeyCodes.usage(code) else { return }
        switch kind {
        case .down:
            if usage == HIDUsage.v, !keys.isHeld(usage),
               [HIDUsage.leftGUI, HIDUsage.rightGUI, HIDUsage.leftControl, HIDUsage.rightControl].contains(where: keys.isHeld),
               !syncClipboard(forPaste: true) { return }
            key(usage, down: true)
        case .up: key(usage, down: false)
        case .flagsChanged:
            if usage == HIDUsage.capsLock {
                key(usage, down: true)
                key(usage, down: false)
            } else if let flag = MacKeyCodes.flag(for: usage) {
                key(usage, down: flags & flag != 0 && !keys.isHeld(usage))
            }
        }
    }

    private func key(_ usage: UInt32, down: Bool) {
        let (event, _) = keys.key(usage, down: down)
        if let event { send(event) }
    }

    func windowBecameKey(_ window: RemoteAppWindow) {
        session.remoteApp(command: .activate(windowId: window.info.id, active: true))
        _ = syncClipboard(forPaste: false)
    }

    private func markRemoteCopy() {
        let board = SystemPasteboard.shared
        board.remoteChangeCount = board.changeCount
        clipboard.wrote(changeCount: board.changeCount)
    }

    private func syncClipboard(forPaste: Bool) -> Bool {
        let board = SystemPasteboard.shared
        let count = board.changeCount
        guard forPaste || count != board.remoteChangeCount,
              clipboard.shouldSend(changeCount: count, forPaste: forPaste) else { return true }
        do {
            guard let parts = try board.readRDP(includeFiles: forPaste) else {
                clipboard.sendRejected(changeCount: count)
                return false
            }
            guard !parts.isEmpty else { return true }
            try clipboard.checkSupport(parts)
            guard session.sendRichClipboard(parts: parts) else { throw ClipboardError.unsupported }
            clipboard.sent(parts, changeCount: count)
            return true
        } catch {
            clipboard.sendRejected(changeCount: count)
            if forPaste { Self.alert(name, error.localizedDescription) }
            return false
        }
    }

    func windowResignedKey(_ window: RemoteAppWindow) {
        // Another of this app's windows may take over; let go of keys either way.
        for event in keys.releaseAll() { send(event) }
    }

    func command(_ command: RemoteAppCommand) {
        session.remoteApp(command: command)
    }

    // MARK: Prompts

    static func askTrust(_ details: CertificateDetails, present: (NSAlert) -> NSApplication.ModalResponse) -> Bool {
        let wording = details.wording(now: .now)
        let alert = NSAlert()
        alert.messageText = details.isChanged ? wording.headline : "Trust the certificate for \(wording.server)?"
        var lines = [String]()
        if let warning = wording.warning { lines.append(warning) }
        lines += ["Subject: \(details.subject)", "Issuer: \(details.issuer)", "Valid: \(wording.validity)",
                  "SHA-256: \(details.sha256)", wording.authority]
        if let name = wording.name { lines.append(name) }
        if let previous = wording.previous { lines.append("Previous SHA-256: \(previous)") }
        if let expiry = wording.previousExpiry { lines.append("Previous expiry: \(expiry)") }
        alert.informativeText = lines.joined(separator: "\n")
        if details.isChanged {
            alert.alertStyle = .critical
            alert.addButton(withTitle: "Cancel").keyEquivalent = "\r"
            alert.addButton(withTitle: "Trust").keyEquivalent = ""
            return present(alert) == .alertSecondButtonReturn
        }
        alert.addButton(withTitle: "Trust")
        alert.addButton(withTitle: "Cancel")
        return present(alert) == .alertFirstButtonReturn
    }

    private func askCredential(reason: PromptReason, message: String?) -> CredentialAnswer? {
        let alert = NSAlert()
        alert.messageText = reason == .rejected ? "Sign-in failed. Try again." : "Sign in to open \(name)"
        alert.informativeText = message ?? "Use your Windows account (DOMAIN\\name)."
        let user = NSTextField(frame: NSRect(x: 0, y: 30, width: 260, height: 24))
        user.placeholderString = "DOMAIN\\name"
        let password = NSSecureTextField(frame: NSRect(x: 0, y: 0, width: 260, height: 24))
        password.placeholderString = "Password"
        let fields = NSView(frame: NSRect(x: 0, y: 0, width: 260, height: 54))
        fields.addSubview(user)
        fields.addSubview(password)
        alert.accessoryView = fields
        alert.addButton(withTitle: "Sign In")
        alert.addButton(withTitle: "Cancel")
        alert.window.initialFirstResponder = user
        guard alert.runModal() == .alertFirstButtonReturn else { return nil }
        return CredentialAnswer(username: user.stringValue, secret: password.stringValue, save: false)
    }

    static func alert(_ title: String, _ text: String) {
        let alert = NSAlert()
        alert.messageText = title
        alert.informativeText = text
        alert.runModal()
    }
}

/// The Mac window for one remote window: borderless, showing the remote's
/// own frame and title bar.
@MainActor
final class RemoteAppWindow: NSWindow, NSWindowDelegate {
    var info: RemoteWindow
    private weak var app: RemoteAppSession?
    let remoteView = RemoteAppView()

    /// The window's rectangle on the remote desktop, in pixels.
    var remoteRect: CGRect {
        CGRect(x: Int(info.x), y: Int(info.y), width: Int(info.width), height: Int(info.height))
    }

    init(info: RemoteWindow, app: RemoteAppSession) {
        self.info = info
        self.app = app
        super.init(contentRect: NSRect(x: 0, y: 0, width: 100, height: 100),
                   styleMask: [.borderless, .miniaturizable], backing: .buffered, defer: false)
        isReleasedWhenClosed = false
        hasShadow = !info.transient
        backgroundColor = .black
        acceptsMouseMovedEvents = true
        // Mission Control and ⌘` treat it as a document window.
        collectionBehavior = info.transient ? [.transient, .ignoresCycle] : [.managed]
        remoteView.attach(to: self)
        contentView = remoteView
        delegate = self
    }

    override var canBecomeKey: Bool { !info.transient }
    override var canBecomeMain: Bool { !info.transient }

    func show(_ image: CGImage?) {
        remoteView.layer?.contents = image
    }

    /// Closes the Mac window without asking the server (it already said so).
    func dismiss() {
        delegate = nil
        parent?.removeChildWindow(self)
        orderOut(nil)
        close()
    }

    /// ⌘W and File ▸ Close Window ask the remote window to close.
    override func performClose(_ sender: Any?) {
        app?.command(.close(windowId: info.id))
    }

    var session: RemoteAppSession? { app }

    func windowDidBecomeKey(_ notification: Notification) {
        app?.windowBecameKey(self)
    }

    func windowDidResignKey(_ notification: Notification) {
        app?.windowResignedKey(self)
    }

    func windowDidDeminiaturize(_ notification: Notification) {
        if info.minimized { app?.command(.restore(windowId: info.id)) }
    }

    func windowDidMiniaturize(_ notification: Notification) {
        if !info.minimized { app?.command(.minimize(windowId: info.id)) }
    }
}

/// Draws a remote window's pixels and sends the mouse and keyboard to it.
@MainActor
final class RemoteAppView: NSView {
    private weak var owner: RemoteAppWindow?
    private var primaryButton: MouseButton?
    var onButton: ((MouseButton, Bool) -> Void)?

    func attach(to owner: RemoteAppWindow) {
        self.owner = owner
        onButton = { [weak owner] button, down in
            owner?.session?.send(.button(button: button, down: down))
        }
        wantsLayer = true
        layer?.contentsGravity = .resize
        layer?.magnificationFilter = .nearest
    }

    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        for area in trackingAreas { removeTrackingArea(area) }
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseMoved, .activeAlways, .inVisibleRect,
                                                                .cursorUpdate],
                                       owner: self))
    }

    override func resetCursorRects() {
        if let cursor = owner?.session?.cursor { addCursorRect(bounds, cursor: cursor) }
    }

    override func cursorUpdate(with event: NSEvent) {
        owner?.session?.cursor.set()
    }

    private func move(_ event: NSEvent) {
        guard let owner else { return }
        owner.session?.pointer(convert(event.locationInWindow, from: nil), in: owner)
    }

    private func button(_ event: NSEvent, _ button: MouseButton, down: Bool) {
        move(event)
        onButton?(button, down)
    }

    private static func other(_ number: Int) -> MouseButton? {
        switch number {
        case 2: .middle
        case 3: .back
        case 4: .forward
        default: nil
        }
    }

    override func mouseMoved(with event: NSEvent) { move(event) }
    override func mouseDragged(with event: NSEvent) { move(event) }
    override func rightMouseDragged(with event: NSEvent) { move(event) }
    override func otherMouseDragged(with event: NSEvent) { move(event) }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        // Control can change during a drag. Release the button we pressed.
        let pressed: MouseButton = event.modifierFlags.contains(.control) ? .right : .left
        primaryButton = pressed
        button(event, pressed, down: true)
    }

    override func mouseUp(with event: NSEvent) {
        guard let pressed = primaryButton else { return }
        primaryButton = nil
        button(event, pressed, down: false)
    }

    override func rightMouseDown(with event: NSEvent) { button(event, .right, down: true) }
    override func rightMouseUp(with event: NSEvent) { button(event, .right, down: false) }

    override func otherMouseDown(with event: NSEvent) {
        if let b = Self.other(event.buttonNumber) { button(event, b, down: true) }
    }

    override func otherMouseUp(with event: NSEvent) {
        if let b = Self.other(event.buttonNumber) { button(event, b, down: false) }
    }

    override func scrollWheel(with event: NSEvent) {
        move(event)
        // Points for trackpads; a wheel's lines become 10 points (one notch).
        let factor: CGFloat = event.hasPreciseScrollingDeltas ? 1 : 10
        owner?.session?.send(.scroll(dx: Float(-event.scrollingDeltaX * factor),
                                     dy: Float(-event.scrollingDeltaY * factor)))
    }

    override func keyDown(with event: NSEvent) {
        owner?.session?.macKey(code: event.keyCode, kind: .down, flags: event.modifierFlags.rawValue)
    }

    override func keyUp(with event: NSEvent) {
        owner?.session?.macKey(code: event.keyCode, kind: .up, flags: event.modifierFlags.rawValue)
    }

    override func flagsChanged(with event: NSEvent) {
        owner?.session?.macKey(code: event.keyCode, kind: .flagsChanged, flags: event.modifierFlags.rawValue)
    }
}
#endif

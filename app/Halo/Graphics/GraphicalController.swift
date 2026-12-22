import CoreGraphics
import Foundation
import MetalKit

/// Owns one graphical tab's view, renderer and display state for the tab's
/// whole life (like `TerminalController`), so the last frame survives tab
/// switches and reconnects. Turns ticks into uploads and draws; keys, pointer
/// and touch input into `InputEvent`s; the clipboard into remote formats;
/// and view sizes into size requests.
@MainActor
final class GraphicalController {
    let view: MetalSessionView
    /// `nil` without Metal. Internal for the pixel tests.
    let renderer: FrameRenderer?
    private var source: FramebufferSource?
    /// Whether the session is connected. Off, the system cursor shows and the
    /// Metal cursor doesn't draw (over the status overlay there's no remote pointer).
    var live = false {
        didSet {
            if live != oldValue {
                cursorChanged()
                updateCapture()
            }
        }
    }
    /// A session's framebuffer is attached, so a dropped texture can be uploaded again.
    var hasSource: Bool { source != nil }

    private(set) var geometry = DisplayGeometry(desktop: CGSize(width: 1, height: 1), view: .zero)
    private(set) var settings: GraphicalSettings
    /// What the session's remote end can do (the tab sets it when a session
    /// opens). Without `cursorOverlay` nothing is drawn at the pointer and
    /// the Mac keeps its own; without `remoteResize` the remote is never
    /// asked to match the view; without `clipboardSync` the pasteboard is
    /// never sent.
    var capabilities: GraphicalCapabilities {
        didSet {
            guard capabilities != oldValue else { return }
            clipboard.enabled = sendsClipboard
            cursorChanged()
        }
    }

    private var sendsClipboard: Bool { settings.clipboard && !settings.viewOnly && capabilities.clipboardSync }
    /// The server's cursor; `nil` until it sends one (the default arrow shows).
    private(set) var cursor: RemoteCursor?
    /// The server hid its cursor.
    private(set) var cursorHidden = false
    /// Where the local pointer is, in desktop pixels; `nil` while it's outside.
    private(set) var pointer: PixelPoint?
    private var throttle = PointerThrottle()
    private var needsDraw = true
    private var resizeTask: Task<Void, Never>?
    private(set) var lastRequestedSize: SizeRequest?
    /// Layout has given the view a size (RDP's first size waits for it).
    private(set) var hasLayout = false
    private var askedFirstSize = false

    /// The view has the keyboard: it's first responder (and, on the Mac, its window is key).
    private(set) var hasFocus = false
    /// Keys go to the remote: focused, connected and not view-only.
    private(set) var capturing = false
    private var keys = HeldKeys()
    /// The extra keys row's ⌃, ⌥ and ⌘ (iOS).
    var sticky = StickyModifiers() {
        didSet { if sticky != oldValue { onStickyChanged?() } }
    }
    /// iPhone and iPad: trackpad or direct touch (the toolbar switches it).
    var touchMode: TouchMode = .trackpad {
        didSet { if touchMode != oldValue { flushPendingTap(at: ProcessInfo.processInfo.systemUptime) } }
    }
    /// The trackpad cursor in desktop pixels, kept fractional so slow moves add up.
    private var trackpadAt: CGPoint?
    /// Direct touch: a one-finger drag is holding the left button.
    private var fingerDragging = false
    /// Trackpad mode: when a tap's click is waiting to see if a tap-drag follows.
    private(set) var pendingTap: TimeInterval?
    /// Trackpad mode: a tap's click was held back for the second touch that came.
    private var heldTap = false
    private var clipboard = ClipboardSync.platform
    #if os(iOS)
    private var providerPaste: Task<Void, Never>?
    #endif
    var fileClipboardEnabled: Bool {
        get { clipboard.fileStreaming }
        set { clipboard.fileStreaming = newValue }
    }
    private var lastClipboardCheck: TimeInterval = -.infinity
    /// Where the clipboard sync reads and writes; tests swap in a fake.
    var pasteboard: PasteboardAccess = SystemPasteboard.shared

    /// Keyboard and pointer input for the session.
    var onInput: ((InputEvent) -> Void)?
    /// Asks the remote desktop for a size in pixels, and Windows for a scale (RDP).
    var onRequestSize: ((SizeRequest) -> Void)?
    /// Where the view is: its size, its screen's and pixels per point. Tests swap in their own.
    var space: @MainActor () -> DisplaySpace = { DisplaySpace(view: .zero, screen: .zero, pointScale: 1) }
    /// Text for the remote clipboard.
    var onClipboard: ((String) -> Bool)?
    var onRichClipboard: (([ClipboardPart]) -> Bool)?
    var onClipboardError: ((String) -> Void)?
    /// Keys started going to the remote (the Mac shows how to get them back).
    var onCaptureStarted: (() -> Void)?
    /// The view gained or lost the keyboard (iOS: the keyboard button shows it).
    var onKeyboardChanged: ((Bool) -> Void)?
    var onStickyChanged: (() -> Void)?

    /// How often the Mac looks at the pasteboard while the screen has focus.
    static let clipboardInterval: TimeInterval = 0.5
    /// Trackpad mode: how long a tap's click waits for a second touch, which
    /// makes it a tap-drag (a drag, without the click) or a double click.
    /// Sent at once, the click and the drag's press would reach the remote as
    /// a double click (Windows opens or maximizes what's under the cursor).
    static let tapDragWindow: TimeInterval = 0.35
    /// How close, in points, the trackpad cursor gets to an edge before the view pans.
    static let edgeMargin: CGFloat = 40

    /// How long the view's size must stay put before the remote is asked to match it.
    static let resizeDelay: Duration = .milliseconds(500)

    /// iOS draws its own arrow until the server sends a cursor; the Mac shows
    /// the system arrow instead.
    #if os(macOS)
    static let drawsDefaultArrow = false
    #else
    static let drawsDefaultArrow = true
    #endif

    /// What the extra keys row calls ⌘: "Win" on RDP tabs.
    let commandKey: CommandKeyLabel

    init(settings: GraphicalSettings, protocol tag: ProtocolTag = .vnc) {
        self.settings = settings
        capabilities = .expected(for: tag)
        commandKey = CommandKeyLabel(for: tag)
        clipboard.enabled = settings.clipboard && !settings.viewOnly && capabilities.clipboardSync
        renderer = FrameRenderer()
        view = MetalSessionView(device: renderer?.device)
        geometry.mode = settings.scaling
        geometry.view = view.drawableSize
        space = { [weak view] in view?.space ?? DisplaySpace(view: .zero, screen: .zero, pointScale: 1) }
        view.onTick = { [weak self] now in self?.tick(now: now) }
        view.onDraw = { [weak self] view in self?.draw(in: view) }
        view.onResize = { [weak self] size in self?.viewResized(pixels: size) }
        view.onFocus = { [weak self] focused in self?.focusChanged(focused) }
        view.capturesKeys = { [weak self] in self?.capturing ?? false }
        view.onPointer = { [weak self] p in self?.pointerMoved(to: p, at: ProcessInfo.processInfo.systemUptime) }
        #if os(macOS)
        view.onKey = { [weak self] code, kind, flags in self?.macKey(code: code, kind: kind, flags: flags) }
        view.onPointerExit = { [weak self] in self?.pointerExited() }
        view.onButton = { [weak self] b, down in self?.button(b, down: down, at: ProcessInfo.processInfo.systemUptime) }
        view.onScroll = { [weak self] dx, dy in self?.scroll(dx: dx, dy: dy, at: ProcessInfo.processInfo.systemUptime) }
        view.onOptionScroll = { [weak self] px, py, sx, sy in
            self?.optionScroll(panX: px, panY: py, scrollX: sx, scrollY: sy, at: ProcessInfo.processInfo.systemUptime)
        }
        #else
        view.onPinch = { [weak self] factor, anchor in self?.zoom(by: factor, anchor: anchor) }
        view.onResetZoom = { [weak self] in self?.resetZoom() }
        view.onTap = { [weak self] point, button, scale in
            self?.touchTap(at: point, button: button, pointScale: scale, at: ProcessInfo.processInfo.systemUptime)
        }
        view.onPress = { [weak self] down, point in
            self?.touchPress(down: down, at: point, now: ProcessInfo.processInfo.systemUptime)
        }
        view.onDrag = { [weak self] point, dx, dy, dt, scale in
            self?.touchDragged(to: point, dx: dx, dy: dy, dt: dt, pointScale: scale,
                               at: ProcessInfo.processInfo.systemUptime)
        }
        view.onOneFingerDrag = { [weak self] dx, dy, dt, scale in
            self?.oneFingerDrag(dx: dx, dy: dy, dt: dt, pointScale: scale, at: ProcessInfo.processInfo.systemUptime)
        }
        view.onOneFingerPan = { [weak self] phase, point in
            self?.oneFingerPan(phase, at: point, now: ProcessInfo.processInfo.systemUptime)
        }
        view.onSecondTouch = { [weak self] down in
            self?.secondTouch(down: down, at: ProcessInfo.processInfo.systemUptime)
        }
        view.onPointerButton = { [weak self] button, down, point in
            self?.pointerButton(button, down: down, at: point, now: ProcessInfo.processInfo.systemUptime)
        }
        view.onScrollRemote = { [weak self] dx, dy, scale in
            self?.touchScroll(dx: dx, dy: dy, pointScale: scale, at: ProcessInfo.processInfo.systemUptime)
        }
        view.onKey = { [weak self] usage, down in self?.key(usage, down: down) }
        view.onText = { [weak self] text in self?.type(text) }
        view.onKeyTap = { [weak self] usage in self?.tapKey(usage) }
        view.onPaste = { [weak self] in self?.pasteFromKeyboard() }
        view.onKeyboardCover = { [weak self] pixels, pointScale in
            self?.keyboardCovers(pixels: pixels, pointScale: pointScale)
        }
        let bar = GraphicalKeysBar(controller: self)
        view.keysBar = bar
        onStickyChanged = { [weak bar] in bar?.rebuild() }
        #endif
    }

    /// Whether Metal is there to draw with.
    var canDraw: Bool { renderer != nil }

    var mode: DisplayMode {
        get { geometry.mode }
        set {
            guard newValue != geometry.mode else { return }
            geometry.mode = newValue
            geometry.resetZoom()
            needsDraw = true
            requestFittingSize()
        }
    }

    /// RDP: the tab's display scaling. With FitWindow a change asks for the
    /// new scale at once; otherwise it waits for the next connection.
    var displayScaling: DisplayScaling {
        get { settings.rdp?.scaling ?? .auto }
        set {
            guard settings.rdp != nil, newValue != settings.rdp?.scaling else { return }
            settings.rdp?.scaling = newValue
            requestFittingSize()
        }
    }

    /// RDP with FitWindow: the desktop follows the view, so scaling applies at once.
    var followsView: Bool { settings.rdp?.followsView ?? false }

    /// New settings, read again on every connect. The display mode stays as
    /// the user left it.
    func update(settings: GraphicalSettings) {
        self.settings = settings
        clipboard.enabled = sendsClipboard
        updateCapture()
    }

    // MARK: Session

    /// Starts drawing a new session's framebuffer.
    func attach(_ source: FramebufferSource) {
        renderer?.reset()
        self.source = source
        askedFirstSize = false
        lastRequestedSize = nil
        cursor = nil
        cursorHidden = false
        throttle = PointerThrottle()
        pointer = nil
        trackpadAt = nil
        #if os(iOS)
        providerPaste?.cancel()
        #endif
        clipboard.reset()
        cursorChanged()
    }

    /// Stops drawing: no more ticks, uploads finished (and unlocked), the
    /// framebuffer released. The last frame stays in the texture.
    func detach() {
        resizeTask?.cancel()
        renderer?.waitForUploads()
        throttle = PointerThrottle()
        pointer = nil
        trackpadAt = nil
        keys = HeldKeys()
        source = nil
    }

    /// The tab is closing for good.
    func stop() {
        view.stopDisplayLink()
        detach()
    }

    func desktopResized(width: UInt32, height: UInt32) {
        geometry.desktop = CGSize(width: Int(width), height: Int(height))
        geometry.settle()
        needsDraw = true
        // iOS shows the trackpad cursor from the start, in the middle; the
        // remote's pointer goes there on the next tick.
        if Self.drawsDefaultArrow, touchMode == .trackpad, pointer == nil, source != nil {
            let middle = PixelPoint(x: width / 2, y: height / 2)
            pointer = middle
            throttle.queue(middle)
        }
        // The first size of a session is the server's: ask for the view's now.
        if !askedFirstSize {
            askedFirstSize = true
            requestFittingSize()
        }
    }

    func setCursor(_ shape: RemoteCursor?) {
        cursor = shape
        cursorHidden = shape == nil
        cursorChanged()
    }

    /// Low memory while the tab is in the background.
    func dropTexture() {
        renderer?.dropTexture()
        needsDraw = true
    }

    // MARK: Drawing

    func tick(now: TimeInterval) {
        if let renderer, let source, renderer.upload(from: source) { needsDraw = true }
        if let tap = pendingTap, now - tap >= Self.tapDragWindow { flushPendingTap(at: now) }
        if let p = throttle.due(at: now) { onInput?(.pointerMove(x: p.x, y: p.y)) }
        if capturing, now - lastClipboardCheck >= Self.clipboardInterval {
            lastClipboardCheck = now
            sendPasteboardIfChanged()
        }
        if needsDraw {
            needsDraw = false
            view.draw()
        }
    }

    private func draw(in view: MetalSessionView) {
        guard let renderer, let pass = view.currentRenderPassDescriptor, let drawable = view.currentDrawable,
              let commands = renderer.commandQueue.makeCommandBuffer() else {
            needsDraw = true // try again on the next tick
            return
        }
        renderer.draw(into: commands, pass: pass, geometry: geometry, cursor: cursorPlacement)
        commands.present(drawable)
        commands.commit()
    }

    /// The overlay: the server's shape (or the default arrow) at the pointer.
    var cursorPlacement: CursorPlacement? {
        guard live, capabilities.cursorOverlay, let pointer, !cursorHidden,
              let shape = cursor ?? (Self.drawsDefaultArrow ? .arrow : nil) else { return nil }
        return CursorPlacement(shape: shape, x: CGFloat(pointer.x), y: CGFloat(pointer.y))
    }

    private func cursorChanged() {
        #if os(macOS)
        view.hidesSystemCursor = live && capabilities.cursorOverlay && (cursor != nil || cursorHidden)
        #endif
        needsDraw = true
    }

    // MARK: Size

    func viewResized(pixels: CGSize) {
        if pixels.width >= 1 && pixels.height >= 1 { hasLayout = true }
        geometry.view = pixels
        geometry.settle()
        needsDraw = true
        resizeTask?.cancel()
        resizeTask = Task { [weak self] in
            try? await Task.sleep(for: Self.resizeDelay)
            guard !Task.isCancelled else { return }
            self?.requestFittingSize()
        }
    }

    /// Where a session opens: `space`, but once laid out, the view's last
    /// drawable size, since a tab that isn't selected has no window and
    /// `space` would fall back to the screen.
    var openSpace: DisplaySpace {
        var open = space()
        if hasLayout, geometry.view.width >= 1, geometry.view.height >= 1 { open.view = geometry.view }
        return open
    }

    /// Waits until layout gives the view a size, at most `limit`. True if it did.
    func waitForLayout(limit: Duration) async -> Bool {
        let deadline = ContinuousClock.now + limit
        while !hasLayout, ContinuousClock.now < deadline, !Task.isCancelled {
            try? await Task.sleep(for: .milliseconds(20))
        }
        return hasLayout
    }

    /// Asks the remote to match the view, with Smart sizing, when the settings
    /// say to and the size or scale is new. RDP: FitWindow, at the tab's
    /// display scaling. VNC: `resize_to_window` and not view-only, at 100%.
    /// Actual size never resizes the remote, and a KVM never does.
    private func requestFittingSize() {
        guard capabilities.remoteResize, source != nil, geometry.mode == .smartSizing, geometry.view.width >= 1, geometry.view.height >= 1
        else { return }
        let request: SizeRequest
        if let rdp = settings.rdp {
            guard let asked = rdp.request(view: geometry.view, pointScale: space().pointScale) else { return }
            request = asked
        } else {
            guard settings.resizeToWindow, !settings.viewOnly else { return }
            request = SizeRequest(width: UInt32(geometry.view.width.rounded()),
                                  height: UInt32(geometry.view.height.rounded()), scalePercent: 100)
        }
        guard request != lastRequestedSize else { return }
        lastRequestedSize = request
        onRequestSize?(request)
    }

    // MARK: Pointer (positions in view pixels)

    func pointerMoved(to point: CGPoint, at now: TimeInterval) {
        flushPendingTap(at: now)
        trackpadAt = nil
        setPointer(geometry.desktopPoint(at: point), at: now)
    }

    private func setPointer(_ p: PixelPoint, at now: TimeInterval) {
        guard p != pointer else { return }
        pointer = p
        if cursorPlacement != nil { needsDraw = true }
        if let send = throttle.move(to: p, at: now) { onInput?(.pointerMove(x: send.x, y: send.y)) }
    }

    func pointerExited() {
        pointer = nil
        needsDraw = true
    }

    func button(_ button: MouseButton, down: Bool, at now: TimeInterval) {
        flushPendingTap(at: now)
        if let p = throttle.flush(at: now) { onInput?(.pointerMove(x: p.x, y: p.y)) }
        onInput?(.button(button: button, down: down))
    }

    func scroll(dx: CGFloat, dy: CGFloat, at now: TimeInterval) {
        flushPendingTap(at: now)
        if let p = throttle.flush(at: now) { onInput?(.pointerMove(x: p.x, y: p.y)) }
        onInput?(.scroll(dx: Float(dx), dy: Float(dy)))
    }

    /// How much further than the fingers' travel over the desktop a touch
    /// scroll goes: a wheel click moves the remote less than its step.
    static let touchScrollGain: CGFloat = 4

    /// Fingers scrolling: the remote scrolls `touchScrollGain` times as far as
    /// they moved over the desktop on screen, so a fitted desktop scrolls further per point.
    func touchScroll(dx: CGFloat, dy: CGFloat, pointScale: CGFloat, at now: TimeInterval) {
        let k = Self.touchScrollGain * pointScale / (geometry.scale > 0 ? geometry.scale : 1)
        scroll(dx: dx * k, dy: dy * k, at: now)
    }

    // MARK: Local zoom and pan

    func pan(dx: CGFloat, dy: CGFloat) {
        geometry.panBy(dx: dx, dy: dy)
        needsDraw = true
    }

    /// ⌥-scroll: pans when the desktop is larger than the view, otherwise
    /// scrolls the remote.
    func optionScroll(panX: CGFloat, panY: CGFloat, scrollX: CGFloat, scrollY: CGFloat, at now: TimeInterval) {
        if geometry.canPan {
            pan(dx: panX, dy: panY)
        } else {
            scroll(dx: scrollX, dy: scrollY, at: now)
        }
    }

    func zoom(by factor: CGFloat, anchor: CGPoint) {
        geometry.zoomBy(factor, anchor: anchor)
        needsDraw = true
    }

    func resetZoom() {
        geometry.resetZoom()
        needsDraw = true
    }

    /// The software keyboard (or the keys row over a hardware one) covers the
    /// bottom `pixels` of the view, or nothing. The desktop moves up into the
    /// part still showing and pans to keep the pointer there, where typing
    /// usually goes; a desktop taller than that part can be panned.
    func keyboardCovers(pixels: CGFloat, pointScale: CGFloat) {
        guard pixels != geometry.coveredBottom else { return }
        geometry.coveredBottom = pixels
        if pixels > 0, let pointer {
            geometry.reveal(geometry.viewPoint(x: CGFloat(pointer.x), y: CGFloat(pointer.y)),
                            margin: Self.edgeMargin * pointScale)
        }
        needsDraw = true
    }

    // MARK: Keyboard

    /// The view gained or lost the keyboard.
    func focusChanged(_ focused: Bool) {
        hasFocus = focused
        onKeyboardChanged?(focused)
        updateCapture()
    }

    private func updateCapture() {
        let now = hasFocus && live && !settings.viewOnly
        guard now != capturing else { return }
        capturing = now
        if now {
            onCaptureStarted?()
            sendPasteboardIfChanged()
        } else {
            releaseKeys()
        }
    }

    /// A hardware key (a HID usage) went down or up.
    func key(_ usage: UInt32, down: Bool) {
        flushPendingTap(at: ProcessInfo.processInfo.systemUptime)
        let (event, release) = keys.key(usage, down: down)
        if let event { onInput?(event) }
        if release { view.releaseKeyboard() }
    }

    /// A Mac key event: a key's down or up, or a modifier's change (whose
    /// direction comes from the flags).
    func macKey(code: UInt16, kind: MacKeyKind, flags: UInt) {
        guard let usage = MacKeyCodes.usage(code) else { return }
        switch kind {
        case .down:
            // The Mac monitor forwards shortcuts directly. Synchronize before
            // the first V press; a rejected copy must not paste stale text.
            if usage == HIDUsage.v, !keys.isHeld(usage), clipboard.enabled,
               [HIDUsage.leftGUI, HIDUsage.rightGUI, HIDUsage.leftControl, HIDUsage.rightControl]
                .contains(where: { keys.isHeld($0) }),
               !sendPasteboardIfChanged(forPaste: true) { return }
            key(usage, down: true)
        case .up: key(usage, down: false)
        case .flagsChanged:
            if usage == HIDUsage.capsLock {
                // Caps Lock reports its state, not the key: a press each time it changes.
                key(usage, down: true)
                key(usage, down: false)
            } else if let flag = MacKeyCodes.flag(for: usage) {
                // Set and not yet held: this key went down. Otherwise it came
                // up (the flag stays set while the other side is held).
                key(usage, down: flags & flag != 0 && !keys.isHeld(usage))
            }
        }
    }

    /// Lets go of every key the remote thinks is held.
    func releaseKeys() {
        for event in keys.releaseAll() { onInput?(event) }
    }

    /// Text from the software keyboard, inside any sticky modifiers.
    func type(_ text: String) {
        for event in sticky.wrap([.text(text: text)]) { onInput?(event) }
    }

    /// A key pressed and released (the software keyboard's ⌫), inside any sticky modifiers.
    func tapKey(_ usage: UInt32) {
        for event in sticky.wrap([.key(usage: usage, down: true), .key(usage: usage, down: false)]) {
            onInput?(event)
        }
    }

    /// The extra keys row.
    func extraKey(_ key: ExtraKey) {
        for event in sticky.wrap(key.remoteEvents) { onInput?(event) }
    }

    /// Send Keys.
    func send(_ combo: KeyCombo) {
        for event in combo.events { onInput?(event) }
    }

    /// Type Clipboard (KVM): the remote end types the text as key presses.
    /// Not wrapped in sticky modifiers: ⌘ held around a paste would turn it into shortcuts.
    func typeText(_ text: String) {
        onInput?(.text(text: text))
    }

    func toggleKeyboard() {
        view.toggleKeyboard()
    }

    // MARK: Clipboard

    func clipboardReconnected() {
        #if os(iOS)
        providerPaste?.cancel()
        #endif
        clipboard.reconnected()
    }

    /// Leave unchanged text alone even on paste. The remote may now hold
    /// an image or another format that never reaches the Mac pasteboard.
    @discardableResult
    private func sendPasteboardIfChanged(forPaste: Bool = false) -> Bool {
        let count = pasteboard.changeCount
        // Another tab's copy is eligible for explicit paste only.
        guard forPaste || count != pasteboard.remoteChangeCount,
              clipboard.shouldSend(changeCount: count, forPaste: forPaste) else { return true }
        guard copyPasteboard(includeFiles: forPaste) else {
            clipboard.sendRejected(changeCount: count)
            return false
        }
        return true
    }

    @discardableResult
    private func copyPasteboard(includeFiles: Bool = true) -> Bool {
        guard clipboard.enabled else { return false }
        guard let onRichClipboard else { return pasteboard.string.map(pasteToRemote) ?? true }
        do {
            guard let parts = try pasteboard.readRDP(includeFiles: includeFiles) else { return false }
            guard !parts.isEmpty else { return true }
            if parts.count == 1, case .text(let text) = parts[0] { return pasteToRemote(text) }
            try clipboard.checkSupport(parts)
            guard onRichClipboard(parts) else { return false }
            clipboard.sent(parts, changeCount: pasteboard.changeCount)
            return true
        } catch {
            onClipboardError?(error.localizedDescription)
            return false
        }
    }

    func pasteToRemoteFromToolbar() {
        copyPasteboard()
    }

    func remoteClipboard(_ parts: [ClipboardPart], isFront: Bool) {
        guard clipboard.shouldWrite(isFront: isFront), onRichClipboard != nil else { return }
        if parts.isEmpty {
            clipboard.remoteOffer(changeCount: pasteboard.changeCount)
            #if os(iOS)
            if clipboard.lastSentText == nil { providerPaste?.cancel() }
            #endif
            return
        }
        #if os(iOS)
        providerPaste?.cancel()
        #endif
        clipboard.wrote(changeCount: pasteboard.changeCount)
        guard pasteboard.writeRDP(parts) else {
            onClipboardError?("Halo couldn’t read the remote clipboard.")
            return
        }
        clipboard.lastSentText = nil
        pasteboard.remoteChangeCount = pasteboard.changeCount
        clipboard.wrote(changeCount: pasteboard.changeCount)
    }

    /// Paste to Remote: the text goes to the remote clipboard.
    @discardableResult
    func pasteToRemote(_ text: String) -> Bool {
        guard clipboard.enabled, onClipboard?(text) == true else { return false }
        clipboard.lastSentText = text
        clipboard.sent(changeCount: pasteboard.changeCount)
        return true
    }

    #if os(iOS)
    func pasteProviders(_ providers: [NSItemProvider], sendShortcut: Bool) {
        guard clipboard.enabled, live, onRichClipboard != nil else { return }
        providerPaste?.cancel()
        let count = pasteboard.changeCount
        if providers.isEmpty {
            clipboard.wrote(changeCount: count)
            if sendShortcut { sendPasteShortcut() }
            return
        }
        providerPaste = Task { [weak self] in
            do {
                let parts = try await IOSClipboard.read(providers)
                guard !Task.isCancelled, let self, self.live, self.clipboard.enabled,
                      self.pasteboard.changeCount == count, !sendShortcut || self.capturing else { return }
                try self.clipboard.checkSupport(parts)
                guard self.onRichClipboard?(parts) == true else { return }
                self.clipboard.sent(parts, changeCount: count)
                if sendShortcut { self.sendPasteShortcut() }
            } catch {
                if !Task.isCancelled { self?.onClipboardError?(error.localizedDescription) }
            }
        }
    }
    #endif

    /// iOS ⌘V: the pasteboard goes to the remote clipboard, then the remote
    /// gets ⌘V. ⌘ is usually held already (its press came through).
    func pasteFromKeyboard() {
        guard capturing else { return }
        if clipboard.enabled {
            if onRichClipboard != nil {
                #if os(iOS)
                if clipboard.needsPaste(changeCount: pasteboard.changeCount) {
                    pasteProviders(UIPasteboard.general.itemProviders, sendShortcut: true)
                    return
                }
                #else
                guard sendPasteboardIfChanged(forPaste: true) else { return }
                #endif
            } else if !copyPasteboard() { return }
        }
        sendPasteShortcut()
    }

    private func sendPasteShortcut() {
        let v: [InputEvent] = [.key(usage: HIDUsage.v, down: true), .key(usage: HIDUsage.v, down: false)]
        if keys.isHeld(HIDUsage.leftGUI) || keys.isHeld(HIDUsage.rightGUI) {
            for event in v { onInput?(event) }
        } else {
            send(KeyCombo(title: "⌘V", usages: [HIDUsage.leftGUI, HIDUsage.v]))
        }
    }

    func remoteClipboardEcho(isFront: Bool) {
        guard clipboard.shouldWrite(isFront: isFront) else { return }
        clipboard.receivedEcho(changeCount: pasteboard.changeCount)
    }

    /// Text the remote copied. `isFront`: the tab is the one on screen.
    func remoteClipboard(_ text: String, isFront: Bool) {
        guard clipboard.shouldWrite(isFront: isFront) else { return }
        // RDP classifies echoes before queuing. Text-only protocols still
        // need local echo detection.
        if onRichClipboard == nil && text == clipboard.lastSentText { return }
        #if os(iOS)
        providerPaste?.cancel()
        #endif
        // The remote has moved on: the same text later is its own copy, not an echo.
        clipboard.lastSentText = nil
        pasteboard.setString(text)
        pasteboard.remoteChangeCount = pasteboard.changeCount
        clipboard.wrote(changeCount: pasteboard.changeCount)
    }

    // MARK: Touch (positions in view pixels, finger travel in points)

    /// A tap: in trackpad mode a click where the cursor is, in direct touch
    /// a click where the finger is.
    /// In trackpad mode a left click waits `tapDragWindow` for a second
    /// touch; the second touch's own tap makes it a double click.
    func touchTap(at point: CGPoint, button: MouseButton, pointScale: CGFloat, at now: TimeInterval) {
        if touchMode == .direct {
            pointerMoved(to: point, at: now)
        } else if pointer == nil {
            trackpadMoved(dx: 0, dy: 0, dt: 1, pointScale: pointScale, at: now)
        }
        if touchMode == .trackpad, button == .left {
            if heldTap {
                heldTap = false
                click(.left, at: now)
                click(.left, at: now)
            } else {
                flushPendingTap(at: now)
                pendingTap = now
            }
            return
        }
        click(button, at: now)
    }

    /// Trackpad mode: the second touch of a tap-drag went down (the waiting
    /// click is held for it), or went away with neither a drag nor a tap
    /// (the click is sent after all).
    func secondTouch(down: Bool, at now: TimeInterval) {
        if down {
            guard pendingTap != nil else { return }
            pendingTap = nil
            heldTap = true
        } else if heldTap {
            heldTap = false
            click(.left, at: now)
        }
    }

    /// Sends a tap's click that was waiting, before anything else reaches the remote.
    private func flushPendingTap(at now: TimeInterval) {
        guard pendingTap != nil else { return }
        pendingTap = nil
        click(.left, at: now)
    }

    private func click(_ button: MouseButton, at now: TimeInterval) {
        self.button(button, down: true, at: now)
        self.button(button, down: false, at: now)
    }

    /// A long press starting (`down`) or ending: the left button. In direct
    /// touch it starts where the finger is.
    func touchPress(down: Bool, at point: CGPoint, now: TimeInterval) {
        // A tap-drag: the drag takes the place of the tap's click.
        if down { heldTap = false }
        if down, touchMode == .direct { pointerMoved(to: point, at: now) }
        button(.left, down: down, at: now)
    }

    /// The finger moving during a long press: a drag.
    func touchDragged(to point: CGPoint, dx: CGFloat, dy: CGFloat, dt: TimeInterval, pointScale: CGFloat,
                      at now: TimeInterval) {
        if touchMode == .direct {
            pointerMoved(to: point, at: now)
        } else {
            trackpadMoved(dx: dx, dy: dy, dt: dt, pointScale: pointScale, at: now)
        }
    }

    /// One finger moving: the trackpad cursor, or in direct touch the view
    /// when it's zoomed in (otherwise `oneFingerPan` drags with the button held).
    func oneFingerDrag(dx: CGFloat, dy: CGFloat, dt: TimeInterval, pointScale: CGFloat, at now: TimeInterval) {
        if touchMode == .direct {
            if !fingerDragging { pan(dx: dx * pointScale, dy: dy * pointScale) }
        } else {
            trackpadMoved(dx: dx, dy: dy, dt: dt, pointScale: pointScale, at: now)
        }
    }

    /// Direct touch, with the whole desktop in view: a one-finger drag holds
    /// the left button from where the finger touched down until it lifts.
    /// Zoomed in, the drag pans the view instead (a long press still drags).
    func oneFingerPan(_ phase: DragPhase, at point: CGPoint, now: TimeInterval) {
        switch phase {
        case .began:
            guard touchMode == .direct, !geometry.canPan else { return }
            fingerDragging = true
            pointerMoved(to: point, at: now)
            button(.left, down: true, at: now)
        case .moved:
            if fingerDragging { pointerMoved(to: point, at: now) }
        case .ended:
            guard fingerDragging else { return }
            fingerDragging = false
            pointerMoved(to: point, at: now)
            button(.left, down: false, at: now)
        }
    }

    /// A trackpad's or mouse's button: pressed where the pointer is, so a
    /// click-and-drag drags on the remote.
    func pointerButton(_ button: MouseButton, down: Bool, at point: CGPoint, now: TimeInterval) {
        pointerMoved(to: point, at: now)
        self.button(button, down: down, at: now)
    }

    /// Moves the trackpad cursor by an accelerated finger movement, and pans
    /// a desktop larger than the view when the cursor nears its edge.
    func trackpadMoved(dx: CGFloat, dy: CGFloat, dt: TimeInterval, pointScale: CGFloat, at now: TimeInterval) {
        // A tap's click lands where the cursor was when the finger tapped.
        flushPendingTap(at: now)
        let travel = TrackpadMotion.travel(dx: dx, dy: dy, dt: dt)
        let start = trackpadAt ?? pointer.map { CGPoint(x: CGFloat($0.x), y: CGFloat($0.y)) }
            ?? CGPoint(x: geometry.desktop.width / 2, y: geometry.desktop.height / 2)
        let scale = geometry.scale > 0 ? geometry.scale : 1
        let maxX = max(geometry.desktop.width - 1, 0), maxY = max(geometry.desktop.height - 1, 0)
        let at = CGPoint(x: min(max(start.x + travel.dx * pointScale / scale, 0), maxX),
                         y: min(max(start.y + travel.dy * pointScale / scale, 0), maxY))
        trackpadAt = at
        setPointer(PixelPoint(x: UInt32(at.x), y: UInt32(at.y)), at: now)
        if geometry.canPan {
            geometry.reveal(geometry.viewPoint(x: at.x, y: at.y), margin: Self.edgeMargin * pointScale)
            needsDraw = true
        }
    }
}

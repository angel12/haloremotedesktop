import MetalKit
#if os(macOS)
import AppKit
#else
import GameController
import UIKit
#endif

/// The view a graphical tab draws into. It doesn't draw on its own
/// (`isPaused`): while it's in a window, its display link calls `onTick`,
/// and the controller asks for a frame only when something changed. It turns
/// keyboard, mouse and gesture input into calls on the controller; positions
/// are in drawable pixels from the top left.
final class MetalSessionView: MTKView {
    var onTick: ((TimeInterval) -> Void)?
    var onDraw: ((MetalSessionView) -> Void)?
    var onResize: ((CGSize) -> Void)?
    /// The view gained or lost the keyboard.
    var onFocus: ((Bool) -> Void)?
    /// Whether keys go to the remote now (the controller decides).
    var capturesKeys: () -> Bool = { false }
    /// The pointer's position: the Mac's mouse, an iPad's trackpad or mouse.
    var onPointer: ((CGPoint) -> Void)?
    #if os(macOS)
    /// A key event: the Mac key code, its kind and the raw modifier flags.
    var onKey: ((UInt16, MacKeyKind, UInt) -> Void)?
    var onPointerExit: (() -> Void)?
    var onButton: ((MouseButton, Bool) -> Void)?
    var onScroll: ((CGFloat, CGFloat) -> Void)?
    /// ⌥-scroll: pan amounts in pixels, then the scroll amounts. The controller
    /// pans a desktop larger than the view and otherwise scrolls the remote.
    var onOptionScroll: ((CGFloat, CGFloat, CGFloat, CGFloat) -> Void)?
    /// True while the overlay draws the cursor, so the system one hides.
    var hidesSystemCursor = false {
        didSet {
            if hidesSystemCursor != oldValue { window?.invalidateCursorRects(for: self) }
        }
    }
    private static let blankCursor = NSCursor(image: NSImage(size: NSSize(width: 1, height: 1)), hotSpot: .zero)
    private var keyMonitor: Any?
    private var windowObservers: [NSObjectProtocol] = []
    #else
    var onPinch: ((CGFloat, CGPoint) -> Void)?
    var onResetZoom: (() -> Void)?
    /// A tap: where (pixels), which button, and pixels per point.
    var onTap: ((CGPoint, MouseButton, CGFloat) -> Void)?
    /// A long press starting (true) or ending, and where.
    var onPress: ((Bool, CGPoint) -> Void)?
    /// Trackpad mode: the second touch of a tap-drag went down (true), or
    /// went away without a drag or a tap (false).
    var onSecondTouch: ((Bool) -> Void)?
    /// The finger moving during a long press: where (pixels), how far (points), over how long, pixels per point.
    var onDrag: ((CGPoint, CGFloat, CGFloat, TimeInterval, CGFloat) -> Void)?
    /// One finger moving: how far (points), over how long, pixels per point.
    var onOneFingerDrag: ((CGFloat, CGFloat, TimeInterval, CGFloat) -> Void)?
    /// One finger's drag starting (where it touched down), moving or ending, in pixels.
    var onOneFingerPan: ((DragPhase, CGPoint) -> Void)?
    /// A trackpad or mouse button going down or up, and where (pixels).
    var onPointerButton: ((MouseButton, Bool, CGPoint) -> Void)?
    /// Two fingers, a trackpad or a mouse wheel scrolling: points, positive down
    /// and right, then pixels per point.
    var onScrollRemote: ((CGFloat, CGFloat, CGFloat) -> Void)?
    /// A hardware key (a HID usage) went down or up.
    var onKey: ((UInt32, Bool) -> Void)?
    /// Text from the software keyboard.
    var onText: ((String) -> Void)?
    /// A key the software keyboard pressed and released (⌫).
    var onKeyTap: ((UInt32) -> Void)?
    /// ⌘V on a hardware keyboard.
    var onPaste: (() -> Void)?
    /// How many pixels at the bottom of the view the keyboard covers (0 when
    /// it's gone), and the screen's points-to-pixels scale.
    var onKeyboardCover: ((CGFloat, CGFloat) -> Void)?
    /// The keyboard's last frame on screen, kept for layout changes while it's up.
    private var keyboardFrame: CGRect?
    /// The extra keys row, shown above the software keyboard.
    var keysBar: UIView?
    private var lastMove: TimeInterval = 0
    private var lastDrag: (point: CGPoint, time: TimeInterval)?
    /// A tap, then a finger down that has moved far enough to hold the button.
    private var tapDragging = false
    /// A two-finger scroll still going after the fingers lifted.
    private var glide: ScrollGlide?
    private var scrollTranslation = CGPoint.zero
    private var keyboardObservers: [NSObjectProtocol] = []
    /// The tab is connected with no prompt up, so a hardware keyboard's keys
    /// belong here (the host view sets it).
    var wantsKeyboard = false {
        didSet { if wantsKeyboard, !oldValue { takeHardwareKeyboard() } }
    }
    private var focusRetry: Task<Void, Never>?
    private var tapGesture: UITapGestureRecognizer?
    private var tapDragGesture: UILongPressGestureRecognizer?
    #endif

    private var link: CADisplayLink?

    init(device: MTLDevice?) {
        super.init(frame: CGRect(x: 0, y: 0, width: 640, height: 400), device: device)
        colorPixelFormat = FrameRenderer.pixelFormat
        framebufferOnly = true
        isPaused = true
        enableSetNeedsDisplay = false
        autoResizeDrawable = true
        delegate = self
        #if os(macOS)
        setAccessibilityIdentifier("graphicalSession")
        setAccessibilityRole(.image)
        #else
        accessibilityIdentifier = "graphicalSession"
        isMultipleTouchEnabled = true
        addGestures()
        let center = NotificationCenter.default
        for name in [Notification.Name.GCKeyboardDidConnect, .GCKeyboardDidDisconnect] {
            keyboardObservers.append(center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated {
                    self?.reloadInputViews()
                    // A keyboard attached (or found) after the tab connected.
                    if name == .GCKeyboardDidConnect { self?.takeHardwareKeyboard() }
                }
            })
        }
        // The keyboard and its keys row cover the bottom of the screen.
        keyboardObservers.append(center.addObserver(forName: UIResponder.keyboardWillChangeFrameNotification,
                                                    object: nil, queue: .main) { [weak self] note in
            let frame = (note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? NSValue)?.cgRectValue
            MainActor.assumeIsolated { self?.keyboardMoved(to: frame) }
        })
        keyboardObservers.append(center.addObserver(forName: UIResponder.keyboardWillHideNotification,
                                                    object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.keyboardMoved(to: nil) }
        })
        // Switching apps takes the keyboard away: keys still held are let go.
        for (name, focused) in [(UIApplication.willResignActiveNotification, false),
                                (UIApplication.didBecomeActiveNotification, true)] {
            keyboardObservers.append(center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated {
                    if let self, self.isFirstResponder { self.onFocus?(focused) }
                }
            })
        }
        #endif
    }

    @available(*, unavailable)
    required init(coder: NSCoder) {
        fatalError("not used from storyboards")
    }

    isolated deinit {
        #if os(macOS)
        if let keyMonitor { NSEvent.removeMonitor(keyMonitor) }
        windowObservers.forEach(NotificationCenter.default.removeObserver)
        #else
        keyboardObservers.forEach(NotificationCenter.default.removeObserver)
        #endif
    }

    // MARK: Display link: runs only while the view is on screen

    private func updateDisplayLink() {
        link?.invalidate()
        link = nil
        guard window != nil else { return }
        #if os(macOS)
        let link = displayLink(target: self, selector: #selector(step(_:)))
        #else
        let link = CADisplayLink(target: self, selector: #selector(step(_:)))
        #endif
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    /// Stops ticking for good (the tab is closing).
    func stopDisplayLink() {
        link?.invalidate()
        link = nil
        onTick = nil
    }

    @objc private func step(_ link: CADisplayLink) {
        #if os(iOS)
        if glide != nil, let travel = glide?.step(dt: link.targetTimestamp - link.timestamp) {
            onScrollRemote?(travel.dx, travel.dy, scale)
        } else {
            glide = nil
        }
        #endif
        onTick?(link.timestamp)
    }

    #if os(macOS)
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        updateDisplayLink()
        windowObservers.forEach(NotificationCenter.default.removeObserver)
        windowObservers = []
        guard let window else {
            if let monitor = keyMonitor {
                NSEvent.removeMonitor(monitor)
                keyMonitor = nil
            }
            onFocus?(false)
            return
        }
        // Switching apps or windows (⌘Tab included) takes the keyboard away:
        // keys still held on the remote are let go.
        for name in [NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification] {
            windowObservers.append(NotificationCenter.default.addObserver(forName: name, object: window, queue: .main) {
                [weak self] _ in
                MainActor.assumeIsolated { self?.focusMayHaveChanged() }
            })
        }
    }

    // MARK: Keyboard: while the view has focus, every key goes to the remote

    override func becomeFirstResponder() -> Bool {
        let ok = super.becomeFirstResponder()
        if ok { focusMayHaveChanged(firstResponder: true) }
        return ok
    }

    override func resignFirstResponder() -> Bool {
        let ok = super.resignFirstResponder()
        if ok { focusMayHaveChanged(firstResponder: false) }
        return ok
    }

    private func focusMayHaveChanged(firstResponder: Bool? = nil) {
        let focused = (firstResponder ?? (window?.firstResponder === self)) && window?.isKeyWindow == true
        if focused, keyMonitor == nil {
            // A local monitor sees key events before the menus do, so ⌘Q,
            // ⌘W and the rest reach the remote too.
            keyMonitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp, .flagsChanged]) {
                [weak self] event in
                let kind: MacKeyKind = switch event.type {
                case .keyDown: .down
                case .keyUp: .up
                default: .flagsChanged
                }
                let (window, code, flags) = (event.windowNumber, event.keyCode, event.modifierFlags.rawValue)
                let captured = MainActor.assumeIsolated {
                    self?.capture(window: window, code: code, kind: kind, flags: flags) == true
                }
                return captured ? nil : event
            }
        } else if !focused, let monitor = keyMonitor {
            NSEvent.removeMonitor(monitor)
            keyMonitor = nil
        }
        onFocus?(focused)
    }

    /// Sends a key event to the remote when keys are captured; true if it did.
    private func capture(window number: Int, code: UInt16, kind: MacKeyKind, flags: UInt) -> Bool {
        guard let window, window.windowNumber == number, window.firstResponder === self, capturesKeys() else {
            return false
        }
        onKey?(code, kind, flags)
        return true
    }

    /// The ⌃⌥⌘ chord: the window takes the keyboard back.
    func releaseKeyboard() {
        if window?.firstResponder === self { window?.makeFirstResponder(nil) }
    }

    // Keys that aren't captured (not connected, view-only) go nowhere, without a beep.
    override func keyDown(with event: NSEvent) {}
    override func keyUp(with event: NSEvent) {}
    override func flagsChanged(with event: NSEvent) {}

    // MARK: Mouse

    override var acceptsFirstResponder: Bool { true }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseMoved, .mouseEnteredAndExited,
                                                               .activeInKeyWindow, .inVisibleRect],
                                       owner: self))
    }

    override func resetCursorRects() {
        addCursorRect(bounds, cursor: hidesSystemCursor ? Self.blankCursor : .arrow)
    }

    private func pixels(_ event: NSEvent) -> CGPoint {
        let p = convertToBacking(convert(event.locationInWindow, from: nil))
        let height = convertToBacking(bounds).height
        // AppKit's y grows upward; the desktop's grows downward.
        return CGPoint(x: p.x, y: height - p.y)
    }

    override func mouseMoved(with event: NSEvent) { onPointer?(pixels(event)) }
    override func mouseDragged(with event: NSEvent) { onPointer?(pixels(event)) }
    override func rightMouseDragged(with event: NSEvent) { onPointer?(pixels(event)) }
    override func otherMouseDragged(with event: NSEvent) { onPointer?(pixels(event)) }
    override func mouseExited(with event: NSEvent) { onPointerExit?() }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        press(.left, true, event)
    }

    override func mouseUp(with event: NSEvent) { press(.left, false, event) }
    override func rightMouseDown(with event: NSEvent) { press(.right, true, event) }
    override func rightMouseUp(with event: NSEvent) { press(.right, false, event) }
    override func otherMouseDown(with event: NSEvent) { press(Self.button(event), true, event) }
    override func otherMouseUp(with event: NSEvent) { press(Self.button(event), false, event) }

    private func press(_ button: MouseButton, _ down: Bool, _ event: NSEvent) {
        onPointer?(pixels(event))
        onButton?(button, down)
    }

    private static func button(_ event: NSEvent) -> MouseButton {
        switch event.buttonNumber {
        case 3: .back
        case 4: .forward
        default: .middle
        }
    }

    override func scrollWheel(with event: NSEvent) {
        // Points for trackpads; a wheel's lines become 10 points (one notch).
        let factor: CGFloat = event.hasPreciseScrollingDeltas ? 1 : 10
        let dx = -event.scrollingDeltaX * factor, dy = -event.scrollingDeltaY * factor
        if event.modifierFlags.contains(.option) {
            let scale = window?.backingScaleFactor ?? 1
            onOptionScroll?(-dx * scale, -dy * scale, dx, dy)
        } else {
            onScroll?(dx, dy)
        }
    }
    #else
    override func didMoveToWindow() {
        super.didMoveToWindow()
        updateDisplayLink()
        takeHardwareKeyboard()
        reportKeyboardCover()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        reportKeyboardCover()
    }

    private func keyboardMoved(to frame: CGRect?) {
        keyboardFrame = frame
        reportKeyboardCover()
    }

    /// How much of the view the keyboard covers, from the bottom up. A
    /// floating iPad keyboard (narrower than the view) or one that's gone
    /// covers nothing: the floating one can be moved out of the way.
    private func reportKeyboardCover() {
        var covered: CGFloat = 0
        if let keyboardFrame, let window, !keyboardFrame.isEmpty {
            let local = convert(keyboardFrame, from: window.screen.coordinateSpace)
            let overlap = bounds.intersection(local)
            if !overlap.isNull, overlap.height > 0, local.width >= bounds.width - 1 {
                covered = max(bounds.maxY - overlap.minY, 0)
            }
        }
        let scale = self.scale
        onKeyboardCover?((covered * scale).rounded(), scale)
    }

    /// With a hardware keyboard attached, takes the keyboard when the tab
    /// wants it. Becoming first responder can fail or be undone while a sheet
    /// (a sign-in prompt) is still going away, so it tries again for a moment.
    private func takeHardwareKeyboard() {
        guard wantsKeyboard, GCKeyboard.coalesced != nil, !isFirstResponder else { return }
        if window != nil { _ = becomeFirstResponder() }
        focusRetry?.cancel()
        focusRetry = Task { [weak self] in
            for _ in 0..<6 {
                try? await Task.sleep(for: .milliseconds(250))
                guard let self, !Task.isCancelled, self.wantsKeyboard, GCKeyboard.coalesced != nil else { return }
                if !self.isFirstResponder, self.window != nil { _ = self.becomeFirstResponder() }
            }
        }
    }

    /// A tap or click on the screen gives it a hardware keyboard's keys, as a
    /// click does on the Mac. The software keyboard still waits for its button.
    private func takeKeyboardOnTouch() {
        if GCKeyboard.coalesced != nil, !isFirstResponder { _ = becomeFirstResponder() }
    }

    // MARK: Gestures

    private func addGestures() {
        // Fingers and the Pencil; a trackpad's or mouse's clicks have their own recognizers below.
        let touches = [UITouch.TouchType.direct, .pencil].map { NSNumber(value: $0.rawValue) }
        addGestureRecognizer(UIPinchGestureRecognizer(target: self, action: #selector(pinched(_:))))
        let reset = UITapGestureRecognizer(target: self, action: #selector(doubleTapped))
        reset.numberOfTouchesRequired = 2
        reset.numberOfTapsRequired = 2
        reset.allowedTouchTypes = touches
        addGestureRecognizer(reset)
        let rightClick = UITapGestureRecognizer(target: self, action: #selector(twoFingerTapped(_:)))
        rightClick.numberOfTouchesRequired = 2
        rightClick.require(toFail: reset)
        rightClick.allowedTouchTypes = touches
        addGestureRecognizer(rightClick)
        let click = UITapGestureRecognizer(target: self, action: #selector(tapped(_:)))
        click.allowedTouchTypes = touches
        click.delegate = self
        addGestureRecognizer(click)
        tapGesture = click
        let press = UILongPressGestureRecognizer(target: self, action: #selector(pressed(_:)))
        press.minimumPressDuration = 0.35
        press.allowedTouchTypes = touches
        addGestureRecognizer(press)
        // Tap, then touch again and drag: holds the left button, as on a Mac
        // trackpad. It recognizes alongside the tap, whose click would
        // otherwise make it fail before the second touch.
        let tapDrag = UILongPressGestureRecognizer(target: self, action: #selector(tapDragged(_:)))
        tapDrag.numberOfTapsRequired = 1
        tapDrag.minimumPressDuration = 0
        tapDrag.allowableMovement = .greatestFiniteMagnitude
        tapDrag.allowedTouchTypes = touches
        tapDrag.delegate = self
        addGestureRecognizer(tapDrag)
        tapDragGesture = tapDrag
        let move = UIPanGestureRecognizer(target: self, action: #selector(oneFingerPanned(_:)))
        move.maximumNumberOfTouches = 1
        move.allowedTouchTypes = touches
        addGestureRecognizer(move)
        let scroll = UIPanGestureRecognizer(target: self, action: #selector(scrolled(_:)))
        scroll.minimumNumberOfTouches = 2
        scroll.maximumNumberOfTouches = 2
        scroll.allowedTouchTypes = touches
        addGestureRecognizer(scroll)
        // A trackpad's or mouse's main button: down where the pointer is,
        // held while it moves (a drag), up when let go.
        let pointerTypes = [NSNumber(value: UITouch.TouchType.indirectPointer.rawValue)]
        let pointerPress = UILongPressGestureRecognizer(target: self, action: #selector(pointerPressed(_:)))
        pointerPress.minimumPressDuration = 0
        pointerPress.allowableMovement = .greatestFiniteMagnitude
        pointerPress.allowedTouchTypes = pointerTypes
        addGestureRecognizer(pointerPress)
        // Its secondary click (a two-finger click on a trackpad): a right click.
        let pointerRightClick = UITapGestureRecognizer(target: self, action: #selector(pointerRightClicked(_:)))
        pointerRightClick.buttonMaskRequired = .secondary
        pointerRightClick.allowedTouchTypes = pointerTypes
        addGestureRecognizer(pointerRightClick)
        // An iPad's trackpad or mouse: its wheel and two-finger scrolls, and the pointer.
        let wheel = UIPanGestureRecognizer(target: self, action: #selector(scrolled(_:)))
        wheel.allowedScrollTypesMask = .all
        wheel.allowedTouchTypes = []
        addGestureRecognizer(wheel)
        addGestureRecognizer(UIHoverGestureRecognizer(target: self, action: #selector(hovered(_:))))
    }

    private var scale: CGFloat { window?.screen.scale ?? contentScaleFactor }

    private func pixels(_ g: UIGestureRecognizer) -> CGPoint {
        let p = g.location(in: self)
        return CGPoint(x: p.x * scale, y: p.y * scale)
    }

    @objc private func pinched(_ g: UIPinchGestureRecognizer) {
        guard g.state == .changed else { return }
        onPinch?(g.scale, pixels(g))
        g.scale = 1
    }

    @objc private func doubleTapped() {
        onResetZoom?()
    }

    @objc private func tapped(_ g: UITapGestureRecognizer) {
        takeKeyboardOnTouch()
        onTap?(pixels(g), .left, scale)
    }

    @objc private func twoFingerTapped(_ g: UITapGestureRecognizer) {
        takeKeyboardOnTouch()
        onTap?(pixels(g), .right, scale)
    }

    @objc private func pointerPressed(_ g: UILongPressGestureRecognizer) {
        switch g.state {
        case .began:
            takeKeyboardOnTouch()
            onPointerButton?(.left, true, pixels(g))
        case .changed:
            onPointer?(pixels(g))
        case .ended, .cancelled, .failed:
            onPointerButton?(.left, false, pixels(g))
        default:
            break
        }
    }

    @objc private func pointerRightClicked(_ g: UITapGestureRecognizer) {
        takeKeyboardOnTouch()
        onPointerButton?(.right, true, pixels(g))
        onPointerButton?(.right, false, pixels(g))
    }

    @objc private func pressed(_ g: UILongPressGestureRecognizer) {
        let now = CACurrentMediaTime()
        switch g.state {
        case .began:
            takeKeyboardOnTouch()
            lastDrag = (g.location(in: self), now)
            onPress?(true, pixels(g))
        case .changed:
            let p = g.location(in: self)
            if let last = lastDrag {
                onDrag?(pixels(g), p.x - last.point.x, p.y - last.point.y, now - last.time, scale)
            }
            lastDrag = (p, now)
        case .ended, .cancelled, .failed:
            lastDrag = nil
            onPress?(false, pixels(g))
        default:
            break
        }
    }

    /// The second touch of a double tap: a drag holding the left button once
    /// it moves, otherwise the double tap's second click.
    @objc private func tapDragged(_ g: UILongPressGestureRecognizer) {
        let now = CACurrentMediaTime()
        let p = g.location(in: self)
        switch g.state {
        case .began:
            tapDragging = false
            lastDrag = (p, now)
            onSecondTouch?(true)
        case .changed:
            guard let last = lastDrag else { return }
            if !tapDragging {
                // A finger never stays quite still: a tap isn't a drag.
                guard hypot(p.x - last.point.x, p.y - last.point.y) > 4 else { return }
                tapDragging = true
                onPress?(true, pixels(g))
            }
            onDrag?(pixels(g), p.x - last.point.x, p.y - last.point.y, now - last.time, scale)
            lastDrag = (p, now)
        case .ended, .cancelled, .failed:
            if tapDragging {
                onPress?(false, pixels(g))
            } else if g.state == .ended {
                onTap?(pixels(g), .left, scale)
            } else {
                onSecondTouch?(false)
            }
            tapDragging = false
            lastDrag = nil
        default:
            break
        }
    }

    @objc private func oneFingerPanned(_ g: UIPanGestureRecognizer) {
        let now = CACurrentMediaTime()
        switch g.state {
        case .began:
            lastMove = now
            // The pan begins once the finger has moved a little: the drag starts where it touched down.
            let p = g.location(in: self), t = g.translation(in: self)
            onOneFingerPan?(.began, CGPoint(x: (p.x - t.x) * scale, y: (p.y - t.y) * scale))
            onOneFingerPan?(.moved, pixels(g))
        case .changed:
            let t = g.translation(in: self)
            onOneFingerDrag?(t.x, t.y, now - lastMove, scale)
            onOneFingerPan?(.moved, pixels(g))
            lastMove = now
            g.setTranslation(.zero, in: self)
        case .ended, .cancelled, .failed:
            onOneFingerPan?(.ended, pixels(g))
        default:
            break
        }
    }

    /// The second touch of a tap-drag is the tap-drag's (its click or its
    /// drag), not the tap's. (UIView's method, which the delegate shares.)
    override func gestureRecognizerShouldBegin(_ g: UIGestureRecognizer) -> Bool {
        guard g === tapGesture, let tapDrag = tapDragGesture else { return super.gestureRecognizerShouldBegin(g) }
        return tapDrag.state == .possible || tapDrag.state == .failed
    }

    /// A finger down stops a glide, as in a scroll view.
    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        glide = nil
        super.touchesBegan(touches, with: event)
    }

    @objc private func scrolled(_ g: UIPanGestureRecognizer) {
        switch g.state {
        case .began:
            glide = nil
            scrollTranslation = .zero
        case .changed, .ended:
            break
        default:
            glide = nil
            return
        }
        // Resetting the recognizer's translation also resets its velocity.
        let t = g.translation(in: self)
        if t != scrollTranslation {
            onScrollRemote?(scrollTranslation.x - t.x, scrollTranslation.y - t.y, scale)
            scrollTranslation = t
        }
        if g.state == .ended {
            glide = ScrollGlide.released(velocity: g.velocity(in: self), wheel: !g.allowedScrollTypesMask.isEmpty)
        }
    }

    @objc private func hovered(_ g: UIHoverGestureRecognizer) {
        guard g.state == .began || g.state == .changed else { return }
        onPointer?(pixels(g))
    }

    // MARK: Keyboard

    override var canBecomeFirstResponder: Bool { true }

    override var inputAccessoryView: UIView? {
        GCKeyboard.coalesced == nil ? keysBar : nil
    }

    override func becomeFirstResponder() -> Bool {
        let ok = super.becomeFirstResponder()
        if ok { onFocus?(true) }
        return ok
    }

    override func resignFirstResponder() -> Bool {
        let ok = super.resignFirstResponder()
        if ok { onFocus?(false) }
        return ok
    }

    /// The toolbar's keyboard button.
    func toggleKeyboard() {
        focusRetry?.cancel()
        if isFirstResponder {
            _ = resignFirstResponder()
        } else {
            _ = becomeFirstResponder()
        }
    }

    /// The ⌃⌥⌘ chord on a hardware keyboard.
    func releaseKeyboard() {
        focusRetry?.cancel()
        if isFirstResponder { _ = resignFirstResponder() }
    }

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        var rest = Set<UIPress>()
        for press in presses {
            guard let key = press.key, capturesKeys() else {
                rest.insert(press)
                continue
            }
            // Every key goes to the remote; `paste(_:)` is the clipboard path for ⌘V
            // (if UIKit calls it, the V press isn't delivered here).
            onKey?(UInt32(key.keyCode.rawValue), true)
        }
        if !rest.isEmpty { super.pressesBegan(rest, with: event) }
    }

    override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        release(presses, with: event, super.pressesEnded)
    }

    override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        release(presses, with: event, super.pressesCancelled)
    }

    private func release(_ presses: Set<UIPress>, with event: UIPressesEvent?,
                         _ next: (Set<UIPress>, UIPressesEvent?) -> Void) {
        var rest = Set<UIPress>()
        for press in presses {
            guard let key = press.key, capturesKeys() else {
                rest.insert(press)
                continue
            }
            onKey?(UInt32(key.keyCode.rawValue), false)
        }
        if !rest.isEmpty { next(rest, event) }
    }

    override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
        if action == #selector(paste(_:)) { return capturesKeys() }
        return super.canPerformAction(action, withSender: sender)
    }

    override func paste(_ sender: Any?) {
        onPaste?()
    }

    // The software keyboard types plain text: no corrections or smart punctuation.
    var autocorrectionType: UITextAutocorrectionType = .no
    var autocapitalizationType: UITextAutocapitalizationType = .none
    var spellCheckingType: UITextSpellCheckingType = .no
    var smartQuotesType: UITextSmartQuotesType = .no
    var smartDashesType: UITextSmartDashesType = .no
    var smartInsertDeleteType: UITextSmartInsertDeleteType = .no
    #endif
}

#if os(iOS)
extension MetalSessionView: UIGestureRecognizerDelegate {
    /// The tap that starts a tap-drag clicks as it lifts, alongside the tap-drag waiting for its second touch.
    func gestureRecognizer(_ g: UIGestureRecognizer,
                           shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer) -> Bool {
        (g === tapGesture && other === tapDragGesture) || (g === tapDragGesture && other === tapGesture)
    }

}

extension MetalSessionView: UIKeyInput {
    var hasText: Bool { true }

    func insertText(_ text: String) {
        onText?(text)
    }

    func deleteBackward() {
        onKeyTap?(HIDUsage.deleteBackward)
    }
}
#endif

extension MetalSessionView: MTKViewDelegate {
    func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {
        onResize?(size)
    }

    func draw(in view: MTKView) {
        onDraw?(self)
    }
}

extension MetalSessionView {
    /// The drawable's size once the view is in a window and laid out. Before
    /// that it's the view's window's content area, or failing that the
    /// screen's; FitWindow corrects it once the view has a size.
    var space: DisplaySpace {
        #if os(macOS)
        let screen = window?.screen ?? NSScreen.main
        let scale = window?.backingScaleFactor ?? screen?.backingScaleFactor ?? 1
        let points = window?.contentLayoutRect.size ?? screen?.visibleFrame.size ?? bounds.size
        let screenPoints = screen?.frame.size ?? points
        #else
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        let scene = window?.windowScene ?? scenes.first { $0.activationState == .foregroundActive } ?? scenes.first
        let screen = scene?.screen
        let scale = screen?.scale ?? max(traitCollection.displayScale, 1)
        let points = scene?.keyWindow?.bounds.size ?? screen?.bounds.size ?? bounds.size
        let screenPoints = screen?.bounds.size ?? points
        #endif
        let laidOut = window != nil && drawableSize.width >= 1 && drawableSize.height >= 1
        return DisplaySpace(
            view: laidOut ? drawableSize : CGSize(width: points.width * scale, height: points.height * scale),
            screen: CGSize(width: screenPoints.width * scale, height: screenPoints.height * scale),
            pointScale: scale)
    }
}

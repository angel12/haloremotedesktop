import MetalKit
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// The view a graphical tab draws into. It doesn't draw on its own
/// (`isPaused`): while it's in a window, its display link calls `onTick`,
/// and the controller asks for a frame only when something changed. It turns
/// mouse and gesture input into calls on the controller; positions are in
/// drawable pixels from the top left.
final class MetalSessionView: MTKView {
    var onTick: ((TimeInterval) -> Void)?
    var onDraw: ((MetalSessionView) -> Void)?
    var onResize: ((CGSize) -> Void)?
    #if os(macOS)
    var onPointer: ((CGPoint) -> Void)?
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
    #else
    var onPan: ((CGFloat, CGFloat) -> Void)?
    var onPinch: ((CGFloat, CGPoint) -> Void)?
    var onResetZoom: (() -> Void)?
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
        #endif
    }

    @available(*, unavailable)
    required init(coder: NSCoder) {
        fatalError("not used from storyboards")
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
        onTick?(link.timestamp)
    }

    #if os(macOS)
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        updateDisplayLink()
    }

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
    }

    // MARK: Gestures (touch input to the remote comes with Plan D3)

    private func addGestures() {
        addGestureRecognizer(UIPinchGestureRecognizer(target: self, action: #selector(pinched(_:))))
        let pan = UIPanGestureRecognizer(target: self, action: #selector(panned(_:)))
        pan.minimumNumberOfTouches = 2
        pan.maximumNumberOfTouches = 2
        addGestureRecognizer(pan)
        let reset = UITapGestureRecognizer(target: self, action: #selector(doubleTapped))
        reset.numberOfTouchesRequired = 2
        reset.numberOfTapsRequired = 2
        addGestureRecognizer(reset)
    }

    private var scale: CGFloat { window?.screen.scale ?? contentScaleFactor }

    @objc private func pinched(_ g: UIPinchGestureRecognizer) {
        guard g.state == .changed else { return }
        let p = g.location(in: self)
        onPinch?(g.scale, CGPoint(x: p.x * scale, y: p.y * scale))
        g.scale = 1
    }

    @objc private func panned(_ g: UIPanGestureRecognizer) {
        guard g.state == .changed else { return }
        let t = g.translation(in: self)
        onPan?(t.x * scale, t.y * scale)
        g.setTranslation(.zero, in: self)
    }

    @objc private func doubleTapped() {
        onResetZoom?()
    }
    #endif
}

extension MetalSessionView: MTKViewDelegate {
    func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {
        onResize?(size)
    }

    func draw(in view: MTKView) {
        onDraw?(self)
    }
}

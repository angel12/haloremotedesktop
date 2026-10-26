import CoreGraphics
import Foundation
import MetalKit

/// Owns one graphical tab's view, renderer and display state for the tab's
/// whole life (like `TerminalController`), so the last frame survives tab
/// switches and reconnects. Turns ticks into uploads and draws, pointer input
/// into `InputEvent`s, and view sizes into size requests.
@MainActor
final class GraphicalController {
    let view: MetalSessionView
    /// `nil` without Metal. Internal for the pixel tests.
    let renderer: FrameRenderer?
    private var source: FramebufferSource?
    /// Whether the session is connected. Off, the system cursor shows and the
    /// Metal cursor doesn't draw (over the status overlay there's no remote pointer).
    var live = false {
        didSet { if live != oldValue { cursorChanged() } }
    }
    /// A session's framebuffer is attached, so a dropped texture can be uploaded again.
    var hasSource: Bool { source != nil }

    private(set) var geometry = DisplayGeometry(desktop: CGSize(width: 1, height: 1), view: .zero)
    private(set) var settings: GraphicalSettings
    /// The server's cursor; `nil` until it sends one (the default arrow shows).
    private(set) var cursor: RemoteCursor?
    /// The server hid its cursor.
    private(set) var cursorHidden = false
    /// Where the local pointer is, in desktop pixels; `nil` while it's outside.
    private(set) var pointer: PixelPoint?
    private var throttle = PointerThrottle()
    private var needsDraw = true
    private var resizeTask: Task<Void, Never>?
    private(set) var lastRequestedSize: PixelPoint?
    private var askedFirstSize = false

    /// Keyboard and pointer input for the session.
    var onInput: ((InputEvent) -> Void)?
    /// Asks the remote desktop for a size in pixels.
    var onRequestSize: ((UInt32, UInt32) -> Void)?

    /// How long the view's size must stay put before the remote is asked to match it.
    static let resizeDelay: Duration = .milliseconds(500)

    /// iOS draws its own arrow until the server sends a cursor; the Mac shows
    /// the system arrow instead.
    #if os(macOS)
    static let drawsDefaultArrow = false
    #else
    static let drawsDefaultArrow = true
    #endif

    init(settings: GraphicalSettings) {
        self.settings = settings
        renderer = FrameRenderer()
        view = MetalSessionView(device: renderer?.device)
        geometry.mode = settings.scaling
        geometry.view = view.drawableSize
        view.onTick = { [weak self] now in self?.tick(now: now) }
        view.onDraw = { [weak self] view in self?.draw(in: view) }
        view.onResize = { [weak self] size in self?.viewResized(pixels: size) }
        #if os(macOS)
        view.onPointer = { [weak self] p in self?.pointerMoved(to: p, at: ProcessInfo.processInfo.systemUptime) }
        view.onPointerExit = { [weak self] in self?.pointerExited() }
        view.onButton = { [weak self] b, down in self?.button(b, down: down, at: ProcessInfo.processInfo.systemUptime) }
        view.onScroll = { [weak self] dx, dy in self?.scroll(dx: dx, dy: dy, at: ProcessInfo.processInfo.systemUptime) }
        view.onOptionScroll = { [weak self] px, py, sx, sy in
            self?.optionScroll(panX: px, panY: py, scrollX: sx, scrollY: sy, at: ProcessInfo.processInfo.systemUptime)
        }
        #else
        view.onPan = { [weak self] dx, dy in self?.pan(dx: dx, dy: dy) }
        view.onPinch = { [weak self] factor, anchor in self?.zoom(by: factor, anchor: anchor) }
        view.onResetZoom = { [weak self] in self?.resetZoom() }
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

    /// New settings, read again on every connect. The display mode stays as
    /// the user left it.
    func update(settings: GraphicalSettings) {
        self.settings = settings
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
        cursorChanged()
    }

    /// Stops drawing: no more ticks, uploads finished (and unlocked), the
    /// framebuffer released. The last frame stays in the texture.
    func detach() {
        resizeTask?.cancel()
        renderer?.waitForUploads()
        throttle = PointerThrottle()
        pointer = nil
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
        if let p = throttle.due(at: now) { onInput?(.pointerMove(x: p.x, y: p.y)) }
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
        guard live, let pointer, !cursorHidden,
              let shape = cursor ?? (Self.drawsDefaultArrow ? .arrow : nil) else { return nil }
        return CursorPlacement(shape: shape, x: CGFloat(pointer.x), y: CGFloat(pointer.y))
    }

    private func cursorChanged() {
        #if os(macOS)
        view.hidesSystemCursor = live && (cursor != nil || cursorHidden)
        #endif
        needsDraw = true
    }

    // MARK: Size

    func viewResized(pixels: CGSize) {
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

    /// Asks the remote to match the view, when the settings and mode say to
    /// (`resize_to_window`, Smart sizing, not view-only) and the size is new.
    private func requestFittingSize() {
        guard source != nil, settings.resizeToWindow, !settings.viewOnly, geometry.mode == .smartSizing,
              geometry.view.width >= 1, geometry.view.height >= 1 else { return }
        let size = PixelPoint(x: UInt32(geometry.view.width.rounded()), y: UInt32(geometry.view.height.rounded()))
        guard size != lastRequestedSize else { return }
        lastRequestedSize = size
        onRequestSize?(size.x, size.y)
    }

    // MARK: Pointer (positions in view pixels)

    func pointerMoved(to point: CGPoint, at now: TimeInterval) {
        let p = geometry.desktopPoint(at: point)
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
        if let p = throttle.flush(at: now) { onInput?(.pointerMove(x: p.x, y: p.y)) }
        onInput?(.button(button: button, down: down))
    }

    func scroll(dx: CGFloat, dy: CGFloat, at now: TimeInterval) {
        if let p = throttle.flush(at: now) { onInput?(.pointerMove(x: p.x, y: p.y)) }
        onInput?(.scroll(dx: Float(dx), dy: Float(dy)))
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
}

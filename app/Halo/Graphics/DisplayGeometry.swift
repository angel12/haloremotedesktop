import CoreGraphics

/// How a remote desktop fits its view: the connection's `scaling` setting.
/// Raw values are the Rust inspector's choice ids.
enum DisplayMode: String, CaseIterable, Identifiable {
    case smartSizing = "smart_sizing"
    case actualSize = "actual_size"

    var id: String { rawValue }

    var title: String {
        switch self {
        case .smartSizing: "Smart Sizing"
        case .actualSize: "Actual Size"
        }
    }
}

/// A pixel on the remote desktop.
struct PixelPoint: Equatable {
    var x: UInt32
    var y: UInt32
}

/// Where the remote desktop sits in its view, all in pixels. Smart sizing
/// fits the whole desktop (letterboxed); actual size shows it 1:1. Pinch zoom
/// multiplies either, and `pan` moves a desktop larger than the view.
/// On iOS the software keyboard (and its keys row) covers the bottom of the
/// view: the desktop then sits in the part still showing, `visible`, at the
/// same scale, so the remote isn't resized each time the keyboard comes up.
struct DisplayGeometry: Equatable {
    /// The remote desktop (framebuffer) size.
    var desktop: CGSize
    /// The view's drawable size.
    var view: CGSize
    var mode: DisplayMode = .smartSizing
    /// Local zoom on top of the mode's scale, 1...maxZoom.
    private(set) var zoom: CGFloat = 1
    /// How far the desktop is moved from centred; kept so no gap shows at an
    /// edge of a desktop larger than the view.
    private(set) var pan: CGPoint = .zero
    /// How many pixels at the bottom of the view something covers (the keyboard).
    var coveredBottom: CGFloat = 0 {
        didSet { settle() }
    }

    static let maxZoom: CGFloat = 8

    init(desktop: CGSize, view: CGSize, mode: DisplayMode = .smartSizing) {
        self.desktop = desktop
        self.view = view
        self.mode = mode
    }

    /// Desktop pixels to view pixels.
    var scale: CGFloat {
        guard desktop.width > 0, desktop.height > 0 else { return 1 }
        let base = mode == .smartSizing ? min(view.width / desktop.width, view.height / desktop.height) : 1
        return base * zoom
    }

    /// The part of the view that shows: all of it, less what the keyboard covers.
    var visible: CGSize {
        CGSize(width: view.width, height: max(view.height - min(max(coveredBottom, 0), view.height), 0))
    }

    /// The desktop's rectangle in the view. At 1:1 it sits on whole pixels:
    /// half a pixel off, the renderer's nearest sampler drops and doubles
    /// columns (issue 17).
    var frame: CGRect {
        let size = CGSize(width: desktop.width * scale, height: desktop.height * scale)
        let p = clamped(pan, for: size)
        let shown = visible
        var origin = CGPoint(x: (shown.width - size.width) / 2 + p.x, y: (shown.height - size.height) / 2 + p.y)
        if scale == 1 {
            origin = CGPoint(x: origin.x.rounded(.down), y: origin.y.rounded(.down))
        }
        return CGRect(origin: origin, size: size)
    }

    /// Whether the desktop is bigger than the part of the view that shows, so panning means something.
    var canPan: Bool {
        let shown = visible
        return frame.width > shown.width || frame.height > shown.height
    }

    /// The desktop pixel under a view point, clamped to the desktop.
    func desktopPoint(at point: CGPoint) -> PixelPoint {
        // A collapsed view has no scale; dividing by it would give inf or NaN.
        guard scale.isFinite, scale > 0 else { return PixelPoint(x: 0, y: 0) }
        let f = frame
        let x = ((point.x - f.minX) / scale).rounded(.down)
        let y = ((point.y - f.minY) / scale).rounded(.down)
        return PixelPoint(x: UInt32(min(max(x, 0), max(desktop.width - 1, 0))),
                          y: UInt32(min(max(y, 0), max(desktop.height - 1, 0))))
    }

    /// A desktop position in view pixels.
    func viewPoint(x: CGFloat, y: CGFloat) -> CGPoint {
        let f = frame
        return CGPoint(x: f.minX + x * scale, y: f.minY + y * scale)
    }

    mutating func panBy(dx: CGFloat, dy: CGFloat) {
        pan = clamped(CGPoint(x: pan.x + dx, y: pan.y + dy),
                      for: CGSize(width: desktop.width * scale, height: desktop.height * scale))
    }

    /// Zooms by `factor`, keeping the desktop point under `anchor` (view pixels) still.
    mutating func zoomBy(_ factor: CGFloat, anchor: CGPoint) {
        let before = frame
        let newZoom = min(max(zoom * factor, 1), Self.maxZoom)
        guard newZoom != zoom, before.width > 0, before.height > 0 else { return }
        let u = (anchor.x - before.minX) / before.width
        let v = (anchor.y - before.minY) / before.height
        zoom = newZoom
        let size = CGSize(width: desktop.width * scale, height: desktop.height * scale)
        // Put the anchor's desktop point back under the anchor.
        let shown = visible
        let centred = CGPoint(x: (shown.width - size.width) / 2, y: (shown.height - size.height) / 2)
        pan = clamped(CGPoint(x: anchor.x - u * size.width - centred.x,
                              y: anchor.y - v * size.height - centred.y), for: size)
    }

    /// Back to the mode's own scale, centred (a two-finger double-tap).
    mutating func resetZoom() {
        zoom = 1
        pan = .zero
    }

    /// Re-applies the pan limits after the view, desktop or mode changed.
    mutating func settle() {
        pan = clamped(pan, for: CGSize(width: desktop.width * scale, height: desktop.height * scale))
    }

    private func clamped(_ p: CGPoint, for size: CGSize) -> CGPoint {
        let shown = visible
        let limitX = max((size.width - shown.width) / 2, 0)
        let limitY = max((size.height - shown.height) / 2, 0)
        return CGPoint(x: min(max(p.x, -limitX), limitX), y: min(max(p.y, -limitY), limitY))
    }
}

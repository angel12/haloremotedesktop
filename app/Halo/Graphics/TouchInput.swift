import CoreGraphics
import Foundation

/// How touches drive the remote pointer on iPhone and iPad (the toolbar
/// switches it). Trackpad moves a cursor relatively; direct touch clicks
/// where the finger is.
enum TouchMode: String, CaseIterable, Identifiable {
    case trackpad
    case direct

    var id: String { rawValue }

    var title: String {
        switch self {
        case .trackpad: "Trackpad"
        case .direct: "Direct Touch"
        }
    }
}

/// Trackpad acceleration: slow finger movements move the cursor as far as
/// the finger went, faster ones further (up to `maxGain` times).
enum TrackpadMotion {
    /// Points a second below which the cursor follows the finger 1:1.
    static let slowSpeed: CGFloat = 300
    /// Points a second over `slowSpeed` that add one to the gain.
    static let speedPerGain: CGFloat = 1500
    static let maxGain: CGFloat = 2

    /// How far the cursor moves, in points, for a finger movement of
    /// `dx`, `dy` points over `dt` seconds.
    static func travel(dx: CGFloat, dy: CGFloat, dt: TimeInterval) -> CGVector {
        let speed = hypot(dx, dy) / CGFloat(max(dt, 1.0 / 240))
        let gain = min(1 + max(speed - slowSpeed, 0) / speedPerGain, maxGain)
        return CGVector(dx: dx * gain, dy: dy * gain)
    }
}

extension DisplayGeometry {
    /// Pans a zoomed or actual-size desktop so a view point stays at least
    /// `margin` pixels inside the view (the trackpad cursor pushing an edge).
    mutating func reveal(_ point: CGPoint, margin: CGFloat) {
        func push(_ v: CGFloat, _ size: CGFloat) -> CGFloat {
            let m = min(margin, size / 2)
            if v < m { return m - v }
            if v > size - m { return size - m - v }
            return 0
        }
        panBy(dx: push(point.x, view.width), dy: push(point.y, view.height))
    }
}

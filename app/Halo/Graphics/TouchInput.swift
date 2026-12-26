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

/// Where a one-finger drag is: touched down, moving, or lifted.
enum DragPhase {
    case began, moved, ended
}

/// Trackpad acceleration: slow finger movements move the cursor `baseGain`
/// times as far as the finger went, faster ones further (up to `maxGain` times that).
enum TrackpadMotion {
    /// The cursor's travel for a slow finger, a little short of it for precision.
    static let baseGain: CGFloat = 0.8
    /// Points a second below which the gain stays at `baseGain`.
    static let slowSpeed: CGFloat = 300
    /// Points a second over `slowSpeed` that add one to the gain.
    static let speedPerGain: CGFloat = 1500
    static let maxGain: CGFloat = 2

    /// How far the cursor moves, in points, for a finger movement of
    /// `dx`, `dy` points over `dt` seconds.
    static func travel(dx: CGFloat, dy: CGFloat, dt: TimeInterval) -> CGVector {
        let speed = hypot(dx, dy) / CGFloat(max(dt, 1.0 / 240))
        let gain = baseGain * min(1 + max(speed - slowSpeed, 0) / speedPerGain, maxGain)
        return CGVector(dx: dx * gain, dy: dy * gain)
    }
}

/// Scrolling that carries on after the fingers lift, slowing like a
/// scroll view's: each step returns how far to scroll, `nil` once stopped.
struct ScrollGlide {
    /// Points a second below which a release doesn't glide, or a glide stops.
    static let minSpeed: CGFloat = 60
    /// The share of its speed a glide keeps after one second.
    static let decayPerSecond: CGFloat = 0.135

    private(set) var velocity: CGVector

    init(velocity: CGVector) { self.velocity = velocity }

    /// UIKit already supplies momentum for indirect scroll events. A finger
    /// flick continues in the opposite direction to the finger's movement.
    static func released(velocity: CGPoint, wheel: Bool) -> ScrollGlide? {
        guard !wheel, hypot(velocity.x, velocity.y) >= minSpeed else { return nil }
        return ScrollGlide(velocity: CGVector(dx: -velocity.x, dy: -velocity.y))
    }

    mutating func step(dt: TimeInterval) -> CGVector? {
        guard hypot(velocity.dx, velocity.dy) >= Self.minSpeed else { return nil }
        let t = CGFloat(dt)
        let travel = CGVector(dx: velocity.dx * t, dy: velocity.dy * t)
        let keep = pow(Self.decayPerSecond, t)
        velocity = CGVector(dx: velocity.dx * keep, dy: velocity.dy * keep)
        return travel
    }
}

extension DisplayGeometry {
    /// Pans a zoomed or actual-size desktop so a view point stays at least
    /// `margin` pixels inside the part of the view that shows (the trackpad
    /// cursor pushing an edge, or the keyboard coming up over the pointer).
    mutating func reveal(_ point: CGPoint, margin: CGFloat) {
        let shown = visible
        func push(_ v: CGFloat, _ size: CGFloat) -> CGFloat {
            let m = min(margin, size / 2)
            if v < m { return m - v }
            if v > size - m { return size - m - v }
            return 0
        }
        panBy(dx: push(point.x, shown.width), dy: push(point.y, shown.height))
    }
}

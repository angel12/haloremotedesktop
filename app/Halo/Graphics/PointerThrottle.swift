import Foundation

/// Limits pointer moves to 120 a second (Rust sends every move it gets). A move
/// that comes too soon waits, and a newer one replaces it; the display tick
/// sends it when its time comes. Buttons and scrolls take the waiting move
/// first, so the remote sees them where the pointer is.
struct PointerThrottle {
    static let interval: TimeInterval = 1.0 / 120

    private var lastSent: TimeInterval = -.infinity
    private(set) var pending: PixelPoint?

    /// The move to send now, if any.
    mutating func move(to point: PixelPoint, at now: TimeInterval) -> PixelPoint? {
        if now - lastSent >= Self.interval {
            lastSent = now
            pending = nil
            return point
        }
        pending = point
        return nil
    }

    /// From the display tick: the waiting move, once its time has come.
    mutating func due(at now: TimeInterval) -> PixelPoint? {
        guard let p = pending, now - lastSent >= Self.interval else { return nil }
        lastSent = now
        pending = nil
        return p
    }

    /// Before a button or scroll: the waiting move, whatever the time.
    mutating func flush(at now: TimeInterval) -> PixelPoint? {
        guard let p = pending else { return nil }
        lastSent = now
        pending = nil
        return p
    }
}

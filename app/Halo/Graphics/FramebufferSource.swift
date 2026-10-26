import Foundation
import halo_ffiFFI

/// A damaged rectangle, in framebuffer pixels.
struct DamageRect: Equatable {
    var x: Int
    var y: Int
    var width: Int
    var height: Int
}

/// One lock of a framebuffer: where its pixels are and what changed since the
/// last lock. The pixels may only be read until `unlock`.
struct LockedFrame {
    /// Page-aligned BGRA (the fourth byte is unused); `length` is whole pages.
    let pixels: UnsafeMutableRawPointer
    let width: Int
    let height: Int
    /// Bytes from one row to the next.
    let stride: Int
    let length: Int
    /// Changes when the desktop is resized; the memory then moves.
    let epoch: UInt64
    let damage: [DamageRect]
}

/// What the renderer draws from: a graphical session's framebuffer (or a
/// test's). `unlock` and `ackEpoch` may be called from any thread.
protocol FramebufferSource: AnyObject, Sendable {
    /// Blocks while a previous lock is outstanding: call `unlock` exactly once
    /// after every frame returned, before locking again. `nil` locks nothing.
    func lock(maxDamage: Int) -> LockedFrame?
    func unlock()
    /// The renderer now draws from `epoch`, so older memory can go.
    func ackEpoch(_ epoch: UInt64)
}

/// A `GraphicalSession`'s framebuffer, through the `halo_fb_*` C interface.
/// Releases its handle when the last reference goes (the renderer keeps one
/// until its uploads finish).
final class HaloFramebuffer: FramebufferSource, @unchecked Sendable {
    // The C functions are thread-safe; the handle itself never changes.
    private let handle: OpaquePointer

    /// Takes ownership of a handle from `GraphicalSession.framebufferHandle()`.
    init?(handle: UInt64) {
        guard let pointer = OpaquePointer(bitPattern: UInt(handle)) else { return nil }
        self.handle = pointer
    }

    deinit {
        halo_fb_release(handle)
    }

    func lock(maxDamage: Int) -> LockedFrame? {
        var fb = HaloFb()
        var rects = [HaloRect](repeating: HaloRect(), count: max(maxDamage, 1))
        var count: UInt32 = 0
        let locked = rects.withUnsafeMutableBufferPointer {
            halo_fb_lock(handle, &fb, $0.baseAddress, UInt32($0.count), &count)
        }
        guard locked else { return nil }
        guard let pixels = fb.ptr else {
            halo_fb_unlock(handle)
            return nil
        }
        return LockedFrame(
            pixels: UnsafeMutableRawPointer(pixels), width: Int(fb.width), height: Int(fb.height),
            stride: Int(fb.stride), length: fb.len, epoch: fb.epoch,
            damage: rects.prefix(Int(count)).map {
                DamageRect(x: Int($0.x), y: Int($0.y), width: Int($0.w), height: Int($0.h))
            })
    }

    func unlock() {
        halo_fb_unlock(handle)
    }

    func ackEpoch(_ epoch: UInt64) {
        halo_fb_ack_epoch(handle, epoch)
    }
}

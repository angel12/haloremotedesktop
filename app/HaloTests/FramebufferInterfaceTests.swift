import XCTest
import halo_ffiFFI

/// The framebuffer's C interface (halo_fb.h) is visible to Swift and linked.
final class FramebufferInterfaceTests: XCTestCase {
    func testNullArgumentsAreRefused() {
        var fb = HaloFb()
        var count: UInt32 = 0
        XCTAssertFalse(halo_fb_lock(nil, &fb, nil, 0, &count))
        XCTAssertNil(fb.ptr)
        halo_fb_unlock(nil)
        halo_fb_ack_epoch(nil, 1)
        halo_fb_release(nil)
    }
}

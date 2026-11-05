//! A BGRA8 framebuffer shared between a protocol decoder and the GPU: page-aligned
//! memory, merged damage, and a lock that can be released from any thread.

mod buffer;
mod framebuffer;
mod rect;

pub use buffer::{page_size, ROW_ALIGN};
pub use framebuffer::{Framebuffer, PixelsMut, Snapshot, MAX_DAMAGE};
pub use rect::Rect;

/// Per-buffer CPU ceiling. Reserve headroom for replacement, retained epochs,
/// protocol decode scratch, and GPU storage in addition to this allocation.
pub const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;

/// Checks aligned allocation bytes before a protocol accepts desktop dimensions.
pub fn desktop_fits(width: u32, height: u32) -> bool {
    width != 0
        && height != 0
        && (width as usize)
            .checked_mul(4)
            .and_then(|n| n.checked_next_multiple_of(ROW_ALIGN))
            .and_then(|n| n.checked_mul(height as usize))
            .and_then(|n| n.checked_next_multiple_of(page_size()))
            .is_some_and(|n| n <= MAX_FRAME_BYTES)
}

#[cfg(test)]
mod limit_tests {
    use super::*;
    #[test]
    fn aligned_area_is_checked_without_allocating() {
        assert!(desktop_fits(3840, 2160));
        assert!(!desktop_fits(16384, 16384));
        assert!(!desktop_fits(u32::MAX, u32::MAX));
        assert!(!desktop_fits(1, u32::MAX));
        assert!(!desktop_fits(0, 1));
        let fb = Framebuffer::new(1, 1);
        assert!(!fb.try_resize(16384, 16384));
        assert_eq!(fb.size(), (1, 1));
    }
}

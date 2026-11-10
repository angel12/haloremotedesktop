//! A BGRA8 framebuffer shared between a protocol decoder and the GPU: page-aligned
//! memory, merged damage, and a lock that can be released from any thread.

mod buffer;
mod framebuffer;
mod rect;

pub use buffer::{page_size, ROW_ALIGN};
pub use framebuffer::{Frame, Framebuffer, PixelsMut, Snapshot, MAX_DAMAGE};
pub use rect::Rect;

/// Aligned CPU frame ceiling: supports 5K (57 MiB), 6K (78 MiB), and
/// side-by-side 4K (64 MiB), including 256-byte rows and VM page rounding.
/// GPU storage is additional; protocol scratch has its own budget. Admission is not
/// an allocation guarantee on memory-constrained devices.
pub const MAX_FRAME_BYTES: usize = 96 * 1024 * 1024;

/// Current, replacement, and one full-size retired epoch may coexist.
pub const MAX_STORAGE_BYTES: usize = 3 * MAX_FRAME_BYTES;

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
        for (w, h) in [(3840, 2160), (5120, 2880), (6016, 3384), (7680, 2160)] {
            assert!(desktop_fits(w, h), "{w}x{h}");
        }
        assert!(desktop_fits(6144, 4096)); // exactly 96 MiB
        assert!(!desktop_fits(6145, 4096)); // row alignment crosses the ceiling
        assert!(!desktop_fits(6144, 4097));
        assert!(!desktop_fits(16384, 16384));
        assert!(!desktop_fits(u32::MAX, u32::MAX));
        assert!(!desktop_fits(1, u32::MAX));
        assert!(!desktop_fits(0, 1));
        let fb = Framebuffer::new(1, 1);
        assert!(!fb.try_resize(16384, 16384));
        assert_eq!(fb.size(), (1, 1));
    }
}

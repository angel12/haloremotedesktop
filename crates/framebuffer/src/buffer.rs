use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::ptr::NonNull;

/// Row strides are multiples of this, which Metal's buffer-to-texture copies accept.
pub const ROW_ALIGN: usize = 256;

/// The VM page size (16 KB on Apple Silicon). Never assume 4096.
pub fn page_size() -> usize {
    // SAFETY: sysconf has no preconditions.
    let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if n > 0 {
        n as usize
    } else {
        4096
    }
}

/// Page-aligned BGRA8 pixels: what `MTLBuffer(bytesNoCopy:)` requires.
pub(crate) struct Buffer {
    ptr: NonNull<u8>,
    layout: Layout,
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub epoch: u64,
}

// SAFETY: the buffer exclusively owns its allocation, so moving it to another thread is fine.
unsafe impl Send for Buffer {}
// SAFETY: a shared `&Buffer` only exposes a raw pointer and plain fields; all
// mutation through that pointer is serialized by the Framebuffer lock.
unsafe impl Sync for Buffer {}

impl Buffer {
    /// Opaque black, `width` × `height` (at least 1 × 1).
    pub fn new(width: u32, height: u32, epoch: u64) -> Self {
        Self::with_page(width, height, epoch, page_size())
    }

    pub(crate) fn with_page(width: u32, height: u32, epoch: u64, page: usize) -> Self {
        Self::try_with_page(width, height, epoch, page).expect("framebuffer allocation failed")
    }

    pub fn try_new(width: u32, height: u32, epoch: u64) -> Option<Self> {
        Self::try_with_page(width, height, epoch, page_size())
    }

    fn try_with_page(width: u32, height: u32, epoch: u64, page: usize) -> Option<Self> {
        let (width, height) = (width.max(1), height.max(1));
        let row_bytes = (width as usize).checked_mul(4)?;
        let stride = row_bytes.checked_next_multiple_of(ROW_ALIGN)?;
        let len = stride
            .checked_mul(height as usize)
            .and_then(|n| n.checked_next_multiple_of(page))?;
        let layout = Layout::from_size_align(len, page).ok()?;
        // SAFETY: the layout has a non-zero size (at least one page).
        let raw = unsafe { alloc_zeroed(layout) };
        let ptr = NonNull::new(raw)?;
        let buf = Self {
            ptr,
            layout,
            width,
            height,
            stride,
            epoch,
        };
        // SAFETY: freshly allocated and zero-initialized, `len` bytes, exclusively ours.
        let bytes = unsafe { std::slice::from_raw_parts_mut(buf.ptr.as_ptr(), len) };
        for px in bytes.as_chunks_mut::<4>().0 {
            *px = [0, 0, 0, 255];
        }
        Some(buf)
    }

    pub fn ptr(&self) -> *mut u8 {
        self.ptr.as_ptr()
    }

    pub fn len(&self) -> usize {
        self.layout.size()
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: allocated in `with_page` with this layout.
        unsafe { dealloc(self.ptr.as_ptr(), self.layout) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_page_aligned_with_256_byte_rows() {
        for page in [4096, 16384] {
            let b = Buffer::with_page(1921, 1081, 1, page);
            assert_eq!(b.ptr() as usize % page, 0, "base on a page");
            assert_eq!(b.len() % page, 0, "length is whole pages");
            assert_eq!(b.stride, 7936, "1921 px × 4 rounded up to 256");
            assert!(b.len() >= b.stride * 1081);
        }
    }

    #[test]
    fn starts_opaque_black_and_never_empty() {
        let b = Buffer::new(0, 0, 1);
        assert_eq!((b.width, b.height), (1, 1));
        // SAFETY: the buffer is at least one page long.
        let px = unsafe { std::slice::from_raw_parts(b.ptr(), 4) };
        assert_eq!(px, &[0, 0, 0, 255]);
    }

    #[test]
    fn the_page_size_is_sane() {
        let p = page_size();
        assert!(p.is_power_of_two() && p >= 4096, "{p}");
    }
}

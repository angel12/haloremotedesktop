//! The C interface the Metal view uses to read a session's framebuffer
//! without copying (`include/halo_fb.h`). A handle is an owned
//! `Arc<Framebuffer>` from `GraphicalSession::framebuffer_handle`; Swift
//! passes it back to `halo_fb_release` exactly once.

use std::sync::Arc;

use halo_framebuffer::Framebuffer;

/// Opaque to C.
pub struct HaloFbHandle(Arc<Framebuffer>);

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HaloFb {
    pub ptr: *mut u8,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub len: usize,
    pub epoch: u64,
}

impl Default for HaloFb {
    fn default() -> Self {
        Self {
            ptr: std::ptr::null_mut(),
            width: 0,
            height: 0,
            stride: 0,
            len: 0,
            epoch: 0,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HaloRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// A new owned handle, as a `u64` for UniFFI.
pub(crate) fn new_handle(fb: Arc<Framebuffer>) -> u64 {
    Box::into_raw(Box::new(HaloFbHandle(fb))) as usize as u64
}

/// Locks the pixels for the GPU and takes the damage since the last call:
/// at most `max` rects into `rects`, their count into `n` (more become one
/// bounding box). Blocks while a decoder is writing, and while a previous lock
/// is still outstanding: each successful lock must be followed by exactly one
/// `halo_fb_unlock` before the next lock (two locks in a row deadlock), so a
/// caller that unlocks from a GPU completion handler must skip a frame while
/// an upload is in flight. Returns false (and locks nothing) if an argument
/// is null or `max` is 0.
///
/// # Safety
/// `h` is a live handle that has not been released and stays live for the
/// call; `out` and `n` are writable and properly aligned; `rects` is properly
/// aligned with room for `max` rects.
#[no_mangle]
pub unsafe extern "C" fn halo_fb_lock(
    h: *mut HaloFbHandle,
    out: *mut HaloFb,
    rects: *mut HaloRect,
    max: u32,
    n: *mut u32,
) -> bool {
    if h.is_null() || out.is_null() || n.is_null() || rects.is_null() || max == 0 {
        return false;
    }
    let fb = &(*h).0;
    let (snap, damage) = fb.lock(max as usize);
    *out = HaloFb {
        ptr: snap.ptr,
        width: snap.width,
        height: snap.height,
        stride: snap.stride as u32,
        len: snap.len,
        epoch: snap.epoch,
    };
    let count = damage.len().min(max as usize);
    for (i, r) in damage.iter().take(count).enumerate() {
        *rects.add(i) = HaloRect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: r.h,
        };
    }
    *n = count as u32;
    true
}

/// Ends a lock. Callable from any thread (a Metal completion handler).
///
/// # Safety
/// `h` is a live handle, locked by `halo_fb_lock`.
#[no_mangle]
pub unsafe extern "C" fn halo_fb_unlock(h: *mut HaloFbHandle) {
    if let Some(h) = h.as_ref() {
        h.0.unlock();
    }
}

/// The UI now draws from `epoch`: memory from older sizes can go.
///
/// # Safety
/// `h` is a live handle. All GPU reads of older epochs must have completed.
#[no_mangle]
pub unsafe extern "C" fn halo_fb_ack_epoch(h: *mut HaloFbHandle, epoch: u64) {
    if let Some(h) = h.as_ref() {
        h.0.ack_epoch(epoch);
    }
}

/// Frees the handle. The framebuffer itself lives while its session does.
///
/// # Safety
/// `h` came from `framebuffer_handle` and is released exactly once.
/// Release must be serialized after the final unlock, epoch acknowledgment,
/// and completion of every GPU command using any pointer obtained from this
/// handle. No callback may subsequently access the handle or its pixels.
/// The Swift upload completion retains FramebufferSource to enforce this lifetime.
#[no_mangle]
pub unsafe extern "C" fn halo_fb_release(h: *mut HaloFbHandle) {
    if !h.is_null() {
        drop(Box::from_raw(h));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use halo_framebuffer::Rect;

    use super::*;

    #[test]
    fn handle_owns_pixels_after_session_drops_until_final_unlock_and_release() {
        let fb = Arc::new(Framebuffer::new(2, 2));
        let weak = Arc::downgrade(&fb);
        let handle = new_handle(fb) as usize as *mut HaloFbHandle;
        let mut out = HaloFb::default();
        let mut rect = HaloRect::default();
        let mut count = 0;
        // SAFETY: the sole handle stays live through the simulated GPU read and
        // final unlock; no access occurs after its serialized release.
        unsafe {
            assert!(halo_fb_lock(handle, &mut out, &mut rect, 1, &mut count));
            assert!(weak.upgrade().is_some());
            assert_eq!(*out.ptr.add(3), 255);
            halo_fb_unlock(handle);
            halo_fb_ack_epoch(handle, out.epoch);
            halo_fb_release(handle);
        }
        assert!(weak.upgrade().is_none());
    }

    /// Calls the C functions as Swift does, with a handle that went through `u64`.
    #[test]
    fn the_c_interface_locks_reports_damage_and_follows_epochs() {
        let fb = Arc::new(Framebuffer::new(64, 32));
        let h = new_handle(fb.clone()) as usize as *mut HaloFbHandle;
        let mut out = HaloFb::default();
        let mut rects = [HaloRect::default(); 4];
        let mut n = 0u32;
        unsafe {
            assert!(halo_fb_lock(h, &mut out, rects.as_mut_ptr(), 4, &mut n));
            assert_eq!((out.width, out.height, out.epoch), (64, 32, 1));
            assert_eq!(out.stride % 256, 0);
            assert_eq!(out.ptr as usize % halo_framebuffer::page_size(), 0);
            assert_eq!(n, 1, "a new framebuffer is all damaged");
            assert_eq!(
                rects[0],
                HaloRect {
                    x: 0,
                    y: 0,
                    w: 64,
                    h: 32
                }
            );
            // Unlocked from another thread, as a completion handler does.
            let raw = h as usize;
            std::thread::spawn(move || halo_fb_unlock(raw as *mut HaloFbHandle))
                .join()
                .unwrap();
        }
        fb.write(|p| p.fill(Rect::new(1, 2, 3, 4), [9, 9, 9, 255]));
        fb.resize(10, 10);
        unsafe {
            assert!(halo_fb_lock(h, &mut out, rects.as_mut_ptr(), 4, &mut n));
            assert_eq!((out.width, out.epoch, n), (10, 2, 1));
            halo_fb_unlock(h);
            assert_eq!(fb.retired_count(), 1);
            halo_fb_ack_epoch(h, 2);
            assert_eq!(fb.retired_count(), 0);
            assert!(!halo_fb_lock(h, &mut out, std::ptr::null_mut(), 4, &mut n));
            assert!(!halo_fb_lock(h, &mut out, rects.as_mut_ptr(), 0, &mut n));
            halo_fb_release(h);
        }
        assert_eq!(
            Arc::strong_count(&fb),
            1,
            "release dropped the handle's Arc"
        );
        // The framebuffer isn't left locked.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            fb.write(|_| ());
            tx.send(()).unwrap();
        });
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
    }
}

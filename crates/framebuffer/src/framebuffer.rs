use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::buffer::Buffer;
use crate::rect::Rect;

/// Damage rects kept before they collapse into one bounding box (spike 4).
pub const MAX_DAMAGE: usize = 32;

/// What the UI sees while it holds the lock. `ptr` stays valid until the UI
/// acknowledges a newer epoch with [`Framebuffer::ack_epoch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    pub ptr: *mut u8,
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub len: usize,
    pub epoch: u64,
}

/// What [`Framebuffer::read`] shows a CPU reader: the pixels, borrowed only
/// for the call, and the damage since the last `read` or `lock`.
#[derive(Debug)]
pub struct Frame<'a> {
    pub width: u32,
    pub height: u32,
    /// Bytes per row; at least `width * 4`.
    pub stride: usize,
    pub epoch: u64,
    /// `stride * height` bytes (or more) of BGRA8.
    pub pixels: &'a [u8],
    pub damage: Vec<Rect>,
}

/// Who holds the lock flag.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Holder {
    Free,
    /// A `write` batch or a `resize`; released only by that call itself.
    Writer,
    /// The UI, between `lock` and `unlock`.
    Ui,
}

struct State {
    holder: Holder,
    damage: Vec<Rect>,
    current: Buffer,
    /// Buffers replaced by a resize while the UI may still hold their
    /// pointer, kept until the UI acknowledges a newer epoch.
    retired: Vec<Buffer>,
    /// The newest epoch `lock` has handed out (0: none yet).
    handed_out: u64,
    /// The newest epoch the UI has acknowledged (0: none yet).
    acked: u64,
}

fn storage_fits(sizes: impl IntoIterator<Item = usize>) -> bool {
    sizes
        .into_iter()
        .try_fold(0usize, |total, len| total.checked_add(len))
        .is_some_and(|total| total <= crate::MAX_STORAGE_BYTES)
}

/// A BGRA8 framebuffer written by a protocol decoder and read zero-copy by the GPU.
///
/// The lock is a flag guarded by a mutex and a condition variable, not a
/// `MutexGuard`, so [`Framebuffer::unlock`] may run on any thread (Metal's
/// completion handler).
pub struct Framebuffer {
    state: Mutex<State>,
    cond: Condvar,
}

/// Frees a writer's hold when dropped (including during a panic).
struct WriterHold<'a>(&'a Framebuffer);

impl Drop for WriterHold<'_> {
    fn drop(&mut self) {
        self.0.state().holder = Holder::Free;
        self.0.cond.notify_all();
    }
}

/// Write access to the pixels during [`Framebuffer::write`]. Every change is
/// recorded as damage.
pub struct PixelsMut<'a> {
    bytes: &'a mut [u8],
    width: u32,
    height: u32,
    stride: usize,
    damage: Vec<Rect>,
}

impl PixelsMut<'_> {
    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Copies tightly packed BGRX rows (`rect.w * 4` bytes each) into `rect`,
    /// forcing alpha opaque. Parts outside the frame are skipped.
    pub fn put_bgrx(&mut self, rect: Rect, src: &[u8]) {
        let clip = rect.clipped(self.width, self.height);
        if clip.is_empty() {
            return;
        }
        let src_stride = rect.w as usize * 4;
        for row in 0..clip.h as usize {
            let sy = (clip.y - rect.y) as usize + row;
            let sx = (clip.x - rect.x) as usize * 4;
            let Some(src_row) =
                src.get(sy * src_stride + sx..sy * src_stride + sx + clip.w as usize * 4)
            else {
                break;
            };
            let dst_start = (clip.y as usize + row) * self.stride + clip.x as usize * 4;
            let dst = &mut self.bytes[dst_start..dst_start + clip.w as usize * 4];
            for (d, s) in dst
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src_row.as_chunks::<4>().0)
            {
                *d = [s[0], s[1], s[2], 255];
            }
        }
        self.damage.push(clip);
    }

    /// Copies `rect` from a BGRX image laid out like this frame (same
    /// coordinates; rows `stride` bytes apart), forcing alpha opaque. Parts
    /// outside either one are skipped.
    pub fn put_bgrx_from(&mut self, rect: Rect, image: &[u8], stride: usize) {
        let clip = rect.clipped(self.width, self.height);
        if clip.is_empty() {
            return;
        }
        let row_bytes = clip.w as usize * 4;
        for row in clip.y..clip.bottom() {
            let src_start = row as usize * stride + clip.x as usize * 4;
            let Some(src_row) = image.get(src_start..src_start + row_bytes) else {
                break;
            };
            let dst_start = row as usize * self.stride + clip.x as usize * 4;
            let dst = &mut self.bytes[dst_start..dst_start + row_bytes];
            for (d, s) in dst
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src_row.as_chunks::<4>().0)
            {
                *d = [s[0], s[1], s[2], 255];
            }
        }
        self.damage.push(clip);
    }

    /// Fills `rect` with one BGRA colour.
    pub fn fill(&mut self, rect: Rect, bgra: [u8; 4]) {
        let clip = rect.clipped(self.width, self.height);
        if clip.is_empty() {
            return;
        }
        for row in clip.y..clip.bottom() {
            let start = row as usize * self.stride + clip.x as usize * 4;
            for px in self.bytes[start..start + clip.w as usize * 4]
                .as_chunks_mut::<4>()
                .0
            {
                *px = bgra;
            }
        }
        self.damage.push(clip);
    }

    /// RFB CopyRect: copies the `dst.w` × `dst.h` area at `(src_x, src_y)` to
    /// `dst`. Overlapping areas copy correctly.
    pub fn copy_rect(&mut self, src_x: u32, src_y: u32, dst: Rect) {
        let src = Rect::new(src_x, src_y, dst.w, dst.h).clipped(self.width, self.height);
        let dst = Rect::new(dst.x, dst.y, src.w, src.h).clipped(self.width, self.height);
        let (w, h) = (dst.w.min(src.w) as usize, dst.h.min(src.h) as usize);
        if w == 0 || h == 0 {
            return;
        }
        let rows: Box<dyn Iterator<Item = usize>> = if dst.y > src.y {
            Box::new((0..h).rev())
        } else {
            Box::new(0..h)
        };
        for row in rows {
            let from = (src.y as usize + row) * self.stride + src.x as usize * 4;
            let to = (dst.y as usize + row) * self.stride + dst.x as usize * 4;
            self.bytes.copy_within(from..from + w * 4, to);
        }
        self.damage
            .push(Rect::new(dst.x, dst.y, w as u32, h as u32));
    }

    /// The BGRA bytes of one pixel (for tests and cursor sampling).
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = y as usize * self.stride + x as usize * 4;
        [
            self.bytes[i],
            self.bytes[i + 1],
            self.bytes[i + 2],
            self.bytes[i + 3],
        ]
    }
}

fn add_damage(damage: &mut Vec<Rect>, rect: Rect) {
    if rect.is_empty() {
        return;
    }
    let mut merged = rect;
    let mut i = 0;
    while i < damage.len() {
        if damage[i].touches(&merged) {
            merged = merged.union(&damage.swap_remove(i));
            i = 0;
        } else {
            i += 1;
        }
    }
    damage.push(merged);
    if damage.len() > MAX_DAMAGE {
        let bounds = damage.iter().skip(1).fold(damage[0], |a, r| a.union(r));
        damage.clear();
        damage.push(bounds);
    }
}

impl Framebuffer {
    /// Opaque black, all damaged.
    ///
    /// # Panics
    /// Panics if the dimensions cannot form a valid allocation layout.
    /// Allocation failure may abort the process instead of unwinding.
    pub fn new(width: u32, height: u32) -> Self {
        let current = Buffer::new(width, height, 1);
        let damage = vec![Rect::new(0, 0, current.width, current.height)];
        Self {
            state: Mutex::new(State {
                holder: Holder::Free,
                damage,
                current,
                retired: Vec::new(),
                handed_out: 0,
                acked: 0,
            }),
            cond: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits for the lock flag and takes it for `holder`.
    fn acquire(&self, holder: Holder) -> MutexGuard<'_, State> {
        let mut state = self.state();
        while state.holder != Holder::Free {
            state = self.cond.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.holder = holder;
        state
    }

    /// Takes the lock for a writer; the returned guard frees it, even on unwind.
    fn writer_hold(&self) -> WriterHold<'_> {
        drop(self.acquire(Holder::Writer));
        WriterHold(self)
    }

    pub fn size(&self) -> (u32, u32) {
        let s = self.state();
        (s.current.width, s.current.height)
    }

    pub fn epoch(&self) -> u64 {
        self.state().current.epoch
    }

    /// Runs `f` with write access to the pixels, then records its damage.
    /// Decoders call this briefly per batch, never across network reads.
    pub fn write<R>(&self, f: impl FnOnce(&mut PixelsMut<'_>) -> R) -> R {
        let _hold = self.writer_hold();
        let state = self.state();
        let b = &state.current;
        let (width, height, stride, ptr, len) = (b.width, b.height, b.stride, b.ptr(), b.len());
        drop(state);
        // SAFETY: `_hold` makes us the Writer holder. `unlock` releases only a Ui
        // hold, and `lock`, `resize` and other writers wait for Free, so until
        // `_hold` drops no one touches these pixels or replaces/frees `current`.
        let bytes = unsafe { std::slice::from_raw_parts_mut(ptr, len) };
        let mut px = PixelsMut {
            bytes,
            width,
            height,
            stride,
            damage: Vec::new(),
        };
        let result = f(&mut px);
        let mut state = self.state();
        for rect in px.damage {
            add_damage(&mut state.damage, rect);
        }
        drop(state);
        result
    }

    /// A new size: new memory, a new epoch, everything damaged. If `lock` handed
    /// the old memory to the UI and the UI hasn't acknowledged a newer epoch,
    /// it stays valid until it does; otherwise it is freed now. Invalid or over-budget
    /// requests leave the buffer unchanged; use [`Self::try_resize`] to observe rejection.
    pub fn resize(&self, width: u32, height: u32) {
        let _ = self.try_resize(width, height);
    }

    /// Resizes only when aligned current, retained, and replacement storage fits
    /// the 288 MiB CPU budget. Existing snapshots remain valid on rejection.
    pub fn try_resize(&self, width: u32, height: u32) -> bool {
        if !crate::desktop_fits(width, height) {
            return false;
        }
        let _hold = self.writer_hold();
        {
            let state = self.state();
            // Reserve a full frame before allocation; the UI may still own old epochs.
            if !storage_fits(
                state
                    .retired
                    .iter()
                    .map(Buffer::len)
                    .chain([state.current.len(), crate::MAX_FRAME_BYTES]),
            ) {
                return false;
            }
        }
        // As the Writer holder no one else can resize, so the epoch can't
        // change while the new buffer is allocated outside the mutex.
        let epoch = self.state().current.epoch + 1;
        let Some(new) = Buffer::try_new(width, height, epoch) else {
            return false;
        };
        let mut state = self.state();
        let old = std::mem::replace(&mut state.current, new);
        state.damage = vec![Rect::new(0, 0, state.current.width, state.current.height)];
        let in_use = old.epoch <= state.handed_out && old.epoch >= state.acked;
        let freed = if in_use {
            state.retired.push(old);
            None
        } else {
            Some(old)
        };
        drop(state);
        drop(freed);
        true
    }

    /// The UI's lock: waits for any writer, then returns the pixels and the
    /// damage since the last call (at most `max` rects; more become one
    /// bounding box). Call [`Framebuffer::unlock`] when the GPU has copied them.
    pub fn lock(&self, max: usize) -> (Snapshot, Vec<Rect>) {
        let mut state = self.acquire(Holder::Ui);
        let mut damage = std::mem::take(&mut state.damage);
        if damage.len() > max.max(1) {
            let bounds = damage.iter().skip(1).fold(damage[0], |a, r| a.union(r));
            damage = vec![bounds];
        }
        state.handed_out = state.current.epoch;
        let b = &state.current;
        let snapshot = Snapshot {
            ptr: b.ptr(),
            width: b.width,
            height: b.height,
            stride: b.stride,
            len: b.len(),
            epoch: b.epoch,
        };
        (snapshot, damage)
    }

    /// The safe counterpart of [`lock`](Self::lock) and [`unlock`](Self::unlock)
    /// for a reader that copies the pixels before it returns (an upload that
    /// finishes inside `f`). Takes the UI's lock for the call and the damage
    /// as `lock` does; the pixels can't outlive `f`, so there is no epoch to
    /// acknowledge. Don't call it from inside `f` or between `lock` and `unlock`.
    pub fn read<R>(&self, max: usize, f: impl FnOnce(Frame<'_>) -> R) -> R {
        struct UiHold<'a>(&'a Framebuffer);
        impl Drop for UiHold<'_> {
            fn drop(&mut self) {
                self.0.unlock();
            }
        }
        let mut state = self.acquire(Holder::Ui);
        let hold = UiHold(self);
        let mut damage = std::mem::take(&mut state.damage);
        if damage.len() > max.max(1) {
            let bounds = damage.iter().skip(1).fold(damage[0], |a, r| a.union(r));
            damage = vec![bounds];
        }
        let b = &state.current;
        let (width, height, stride, epoch, ptr, len) =
            (b.width, b.height, b.stride, b.epoch, b.ptr(), b.len());
        drop(state);
        // SAFETY: `hold` keeps us the Ui holder until this function returns.
        // Writers and `resize` wait for Free, so `current` is neither written,
        // replaced nor freed while `pixels` is borrowed, and the borrow can't
        // escape `f`.
        let pixels = unsafe { std::slice::from_raw_parts(ptr.cast_const(), len) };
        let result = f(Frame {
            width,
            height,
            stride,
            epoch,
            pixels,
            damage,
        });
        drop(hold);
        result
    }

    /// Ends the UI's lock. Callable from any thread. Does nothing unless the UI
    /// holds the lock, so a stray call cannot release a writer's hold.
    pub fn unlock(&self) {
        let mut state = self.state();
        if state.holder == Holder::Ui {
            state.holder = Holder::Free;
            drop(state);
            self.cond.notify_all();
        }
    }

    /// The UI now uses `epoch`: memory from older epochs can go.
    pub fn ack_epoch(&self, epoch: u64) {
        let mut state = self.state();
        state.acked = state.acked.max(epoch);
        state.retired.retain(|b| b.epoch >= epoch);
    }

    /// Buffers kept for an unacknowledged epoch (for tests).
    pub fn retired_count(&self) -> usize {
        self.state().retired.len()
    }

    /// Marks everything damaged, e.g. after a reconnect's full update.
    pub fn damage_all(&self) {
        let mut state = self.state();
        state.damage = vec![Rect::new(0, 0, state.current.width, state.current.height)];
        drop(state);
        self.cond.notify_all();
    }

    /// Waits until there is damage no reader has taken yet, or `timeout`
    /// passes; returns whether there is. Lets a UI sleep until a frame arrives
    /// instead of redrawing on a timer.
    pub fn wait_for_damage(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.state();
        loop {
            if !state.damage.is_empty() {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            state = self
                .cond
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;

    #[test]
    fn read_shows_the_pixels_and_damage_then_lets_writers_in() {
        let fb = Arc::new(Framebuffer::new(4, 2));
        let first = fb.read(MAX_DAMAGE, |f| {
            assert_eq!((f.width, f.height, f.epoch), (4, 2, 1));
            assert!(f.pixels.len() >= f.stride * 2);
            f.damage
        });
        assert_eq!(first, vec![Rect::new(0, 0, 4, 2)]);

        fb.write(|p| p.fill(Rect::new(1, 1, 1, 1), [1, 2, 3, 255]));
        let (pixel, damage) = fb.read(MAX_DAMAGE, |f| {
            let at = f.stride + 4;
            (f.pixels[at..at + 4].to_vec(), f.damage)
        });
        assert_eq!(pixel, vec![1, 2, 3, 255]);
        assert_eq!(damage, vec![Rect::new(1, 1, 1, 1)]);
        assert!(
            fb.read(MAX_DAMAGE, |f| f.damage.is_empty()),
            "damage is taken once"
        );

        // The lock is free again: a writer on another thread gets through.
        let writer = fb.clone();
        std::thread::spawn(move || writer.write(|_| ()))
            .join()
            .unwrap();
    }

    #[test]
    fn waiting_for_damage_wakes_when_a_writer_finishes() {
        let fb = Arc::new(Framebuffer::new(4, 4));
        assert!(
            fb.wait_for_damage(Duration::ZERO),
            "a new framebuffer is damaged"
        );
        fb.read(MAX_DAMAGE, |_| ());
        assert!(
            !fb.wait_for_damage(Duration::from_millis(20)),
            "nothing new yet"
        );

        let writer = fb.clone();
        let started = std::time::Instant::now();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            writer.write(|p| p.fill(Rect::new(0, 0, 1, 1), [1, 1, 1, 255]));
        });
        assert!(fb.wait_for_damage(Duration::from_secs(5)));
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "woken by the write, not the timeout"
        );
        handle.join().unwrap();
    }

    #[test]
    fn a_panicking_reader_still_frees_the_lock() {
        let fb = Arc::new(Framebuffer::new(2, 2));
        let reader = fb.clone();
        let panicked = std::thread::spawn(move || reader.read(1, |_| panic!("boom"))).join();
        assert!(panicked.is_err());
        fb.write(|_| ());
    }

    fn bgrx(w: u32, h: u32, v: u8) -> Vec<u8> {
        vec![v; (w * h * 4) as usize]
    }

    #[test]
    fn writes_record_merged_damage() {
        let fb = Framebuffer::new(100, 100);
        let _ = fb.lock(32);
        fb.unlock();
        fb.write(|px| {
            px.put_bgrx(Rect::new(0, 0, 10, 10), &bgrx(10, 10, 7));
            px.put_bgrx(Rect::new(10, 0, 10, 10), &bgrx(10, 10, 7));
            px.fill(Rect::new(50, 50, 5, 5), [1, 2, 3, 255]);
        });
        let (snap, damage) = fb.lock(32);
        fb.unlock();
        assert_eq!(damage.len(), 2);
        assert!(damage.contains(&Rect::new(0, 0, 20, 10)), "{damage:?}");
        assert!(damage.contains(&Rect::new(50, 50, 5, 5)));
        assert_eq!((snap.width, snap.height, snap.epoch), (100, 100, 1));
        fb.write(|px| {
            assert_eq!(px.pixel(5, 5), [7, 7, 7, 255], "alpha forced opaque");
            assert_eq!(px.pixel(52, 52), [1, 2, 3, 255]);
        });
    }

    #[test]
    fn put_bgrx_from_copies_a_rect_of_a_strided_image() {
        let fb = Framebuffer::new(4, 3);
        // A 4×3 image with 2 bytes of padding per row; pixel (x, y) = [x, y, 9, 0].
        let stride = 4 * 4 + 2;
        let mut image = vec![0u8; stride * 3];
        for y in 0..3 {
            for x in 0..4 {
                image[y * stride + x * 4..][..4].copy_from_slice(&[x as u8, y as u8, 9, 0]);
            }
        }
        let _ = fb.lock(32);
        fb.unlock();
        fb.write(|px| px.put_bgrx_from(Rect::new(1, 1, 2, 2), &image, stride));
        let (_, damage) = fb.lock(32);
        fb.unlock();
        assert_eq!(damage, vec![Rect::new(1, 1, 2, 2)]);
        fb.write(|px| {
            assert_eq!(px.pixel(2, 2), [2, 2, 9, 255]);
            assert_eq!(
                px.pixel(0, 0),
                [0, 0, 0, 255],
                "outside the rect: still black"
            );
        });
        // A rect past the image's end stops at its last full row.
        fb.write(|px| px.put_bgrx_from(Rect::new(0, 0, 4, 3), &image[..stride * 2], stride));
        fb.write(|px| assert_eq!(px.pixel(3, 2), [0, 0, 0, 255]));
    }

    #[test]
    fn too_much_damage_collapses_to_a_bounding_box() {
        let fb = Framebuffer::new(1000, 1000);
        let _ = fb.lock(32);
        fb.unlock();
        fb.write(|px| {
            for i in 0..40 {
                px.fill(Rect::new(i * 20, i * 20, 5, 5), [0, 0, 0, 255]);
            }
        });
        let (_, damage) = fb.lock(32);
        fb.unlock();
        assert!(damage.len() <= MAX_DAMAGE, "{}", damage.len());
        assert_eq!(
            damage[0],
            Rect::new(0, 0, 645, 645),
            "the first 33 collapsed"
        );
        let bounds = damage.iter().skip(1).fold(damage[0], |a, r| a.union(r));
        assert_eq!(bounds, Rect::new(0, 0, 785, 785), "nothing lost");

        fb.write(|px| {
            for i in 0..5 {
                px.fill(Rect::new(i * 20, 0, 5, 5), [0, 0, 0, 255]);
            }
        });
        let (_, damage) = fb.lock(2);
        fb.unlock();
        assert_eq!(damage, vec![Rect::new(0, 0, 85, 5)], "the UI's own limit");
    }

    #[test]
    fn copy_rect_handles_overlap_both_ways() {
        let fb = Framebuffer::new(8, 8);
        fb.write(|px| {
            for y in 0..8 {
                px.fill(Rect::new(0, y, 8, 1), [y as u8, 0, 0, 255]);
            }
            // Down by 2, overlapping: rows 0..5 → 2..7.
            px.copy_rect(0, 0, Rect::new(0, 2, 8, 5));
            assert_eq!(px.pixel(0, 2)[0], 0);
            assert_eq!(px.pixel(0, 6)[0], 4);
            // Back up by 2: rows 2..7 → 0..5.
            px.copy_rect(0, 2, Rect::new(0, 0, 8, 5));
            assert_eq!(px.pixel(0, 0)[0], 0);
            assert_eq!(px.pixel(0, 4)[0], 4);
        });
    }

    #[test]
    fn writes_outside_the_frame_are_clipped() {
        let fb = Framebuffer::new(10, 10);
        let _ = fb.lock(32);
        fb.unlock();
        fb.write(|px| px.put_bgrx(Rect::new(8, 8, 4, 4), &bgrx(4, 4, 9)));
        let (_, damage) = fb.lock(32);
        fb.unlock();
        assert_eq!(damage, vec![Rect::new(8, 8, 2, 2)]);
        fb.write(|px| assert_eq!(px.pixel(9, 9), [9, 9, 9, 255]));
    }

    #[test]
    fn epoch_admission_is_bounded_without_large_allocations() {
        let frame = 6016usize * 4 * 3384;
        assert!(storage_fits([frame, frame, crate::MAX_FRAME_BYTES]));
        assert!(!storage_fits([frame, frame, frame, crate::MAX_FRAME_BYTES]));
        assert!(storage_fits([crate::MAX_FRAME_BYTES; 3]));
        assert!(!storage_fits([crate::MAX_STORAGE_BYTES, 1]));
        assert!(!storage_fits([usize::MAX, 1]));
        let fb = Framebuffer::new(2, 2);
        let (old, _) = fb.lock(1);
        fb.unlock();
        assert!(fb.try_resize(3, 3));
        assert!(!fb.try_resize(16384, 16384));
        assert_eq!(fb.retired_count(), 1);
        // SAFETY: old remains retained until a newer epoch is acknowledged.
        assert_eq!(unsafe { *old.ptr.add(3) }, 255);
        let (new, _) = fb.lock(1);
        fb.unlock();
        fb.ack_epoch(new.epoch);
        assert_eq!(fb.retired_count(), 0);
    }

    #[test]
    fn resize_bumps_the_epoch_and_keeps_old_memory_until_acknowledged() {
        let fb = Framebuffer::new(10, 10);
        let (old, _) = fb.lock(32);
        fb.unlock();
        fb.resize(20, 30);
        let (new, damage) = fb.lock(32);
        fb.unlock();
        assert_eq!((new.width, new.height, new.epoch), (20, 30, 2));
        assert_ne!(new.ptr, old.ptr);
        assert_eq!(damage, vec![Rect::new(0, 0, 20, 30)]);
        assert_eq!(fb.retired_count(), 1);
        fb.ack_epoch(1);
        assert_eq!(fb.retired_count(), 1, "an old ack frees nothing");
        fb.ack_epoch(2);
        assert_eq!(fb.retired_count(), 0);
    }

    #[test]
    fn only_buffers_the_ui_was_given_are_kept_after_a_resize() {
        let fb = Framebuffer::new(10, 10);
        for i in 0..5 {
            fb.resize(20 + i, 20);
        }
        assert_eq!(fb.retired_count(), 0, "nothing was handed out");

        let (given, _) = fb.lock(32);
        fb.unlock();
        assert_eq!(given.epoch, 6);
        fb.resize(40, 40);
        fb.resize(50, 50);
        assert_eq!(fb.retired_count(), 1, "only the handed-out buffer");
        fb.ack_epoch(8);
        assert_eq!(fb.retired_count(), 0);

        // The acknowledged, current buffer is still in use: kept.
        let (given, _) = fb.lock(32);
        fb.unlock();
        fb.ack_epoch(given.epoch);
        fb.resize(60, 60);
        fb.resize(70, 70);
        assert_eq!(fb.retired_count(), 1);
    }

    #[test]
    fn a_stray_unlock_does_not_release_a_writer() {
        let fb = Arc::new(Framebuffer::new(10, 10));
        let (in_tx, in_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let writer = std::thread::spawn({
            let fb = fb.clone();
            move || {
                fb.write(|px| {
                    in_tx.send(()).unwrap();
                    go_rx.recv().unwrap();
                    px.fill(Rect::new(0, 0, 1, 1), [1, 1, 1, 255]);
                })
            }
        });
        in_rx.recv().unwrap();
        fb.unlock();
        let locker = std::thread::spawn({
            let fb = fb.clone();
            move || {
                let _ = fb.lock(32);
                fb.unlock();
            }
        });
        std::thread::sleep(Duration::from_millis(50));
        assert!(!locker.is_finished(), "lock waits for the writer");
        go_tx.send(()).unwrap();
        writer.join().unwrap();
        locker.join().unwrap();
    }

    #[test]
    fn a_panicking_writer_releases_the_lock() {
        let fb = Framebuffer::new(10, 10);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            fb.write(|_| panic!("decoder bug"))
        }));
        assert!(r.is_err());
        let _ = fb.lock(32);
        fb.unlock();
        fb.resize(5, 5);
        assert_eq!(fb.size(), (5, 5));
    }

    #[test]
    fn writers_wait_for_the_ui_and_unlock_works_from_another_thread() {
        let fb = Arc::new(Framebuffer::new(10, 10));
        let _ = fb.lock(32);
        let writer = std::thread::spawn({
            let fb = fb.clone();
            move || fb.write(|px| px.fill(Rect::new(0, 0, 1, 1), [5, 5, 5, 255]))
        });
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !writer.is_finished(),
            "the writer waits while the UI holds the lock"
        );
        let unlocker = std::thread::spawn({
            let fb = fb.clone();
            move || fb.unlock()
        });
        unlocker.join().unwrap();
        writer.join().unwrap();
        let (_, damage) = fb.lock(32);
        fb.unlock();
        assert_eq!(damage, vec![Rect::new(0, 0, 1, 1)]);
    }
}

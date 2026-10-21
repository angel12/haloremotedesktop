//! Throwaway spike: a Rust-owned, page-aligned BGRA8 framebuffer with damage
//! tracking and a tiny C interface, fed by a synthetic "decoder" thread.

use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HaloRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl HaloRect {
    fn right(&self) -> u32 {
        self.x + self.w
    }
    fn bottom(&self) -> u32 {
        self.y + self.h
    }
    fn overlaps(&self, o: &HaloRect) -> bool {
        // Touching counts, so adjacent strips coalesce.
        self.x <= o.right() && o.x <= self.right() && self.y <= o.bottom() && o.y <= self.bottom()
    }
    fn union(&self, o: &HaloRect) -> HaloRect {
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        HaloRect { x, y, w: self.right().max(o.right()) - x, h: self.bottom().max(o.bottom()) - y }
    }
    fn area(&self) -> u64 {
        self.w as u64 * self.h as u64
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HaloFb {
    pub ptr: *mut u8,
    pub width: u32,
    pub height: u32,
    /// Bytes per row.
    pub stride: u32,
    /// Allocation length, a whole number of VM pages (what bytesNoCopy needs).
    pub len: u64,
    /// Bumped whenever ptr/size change, so Swift knows to re-wrap the MTLBuffer.
    pub epoch: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct HaloStats {
    pub writer_cpu_ns: u64,
    pub writer_updates: u64,
    pub writer_lock_wait_ns: u64,
    pub writer_lock_wait_max_ns: u64,
    pub damage_px_total: u64,
}

const MAX_DAMAGE: usize = 32;

/// A lock that can be released from a different thread than the one that took
/// it (Swift unlocks from a Metal completion handler).
struct FbLock {
    locked: Mutex<bool>,
    cv: Condvar,
}

impl FbLock {
    fn lock(&self) {
        let mut g = self.locked.lock().unwrap();
        while *g {
            g = self.cv.wait(g).unwrap();
        }
        *g = true;
    }
    fn unlock(&self) {
        *self.locked.lock().unwrap() = false;
        self.cv.notify_all();
    }
}

struct Shared {
    fb: HaloFb,
    layout: Layout,
    lock: FbLock,
    damage: Mutex<Vec<HaloRect>>,
    scenario: AtomicU32,
    rate_hz: AtomicU32,
    stop: AtomicBool,
    writer_cpu_ns: AtomicU64,
    writer_updates: AtomicU64,
    writer_lock_wait_ns: AtomicU64,
    writer_lock_wait_max_ns: AtomicU64,
    damage_px_total: AtomicU64,
}

unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

pub struct Session {
    shared: Arc<Shared>,
    writer: Option<JoinHandle<()>>,
}

fn page_size() -> usize {
    extern "C" {
        fn getpagesize() -> i32;
    }
    unsafe { getpagesize() as usize }
}

fn thread_cpu_ns() -> u64 {
    #[repr(C)]
    struct Timespec {
        sec: i64,
        nsec: i64,
    }
    extern "C" {
        fn clock_gettime(clk: u32, ts: *mut Timespec) -> i32;
    }
    const CLOCK_THREAD_CPUTIME_ID: u32 = 16;
    let mut ts = Timespec { sec: 0, nsec: 0 };
    unsafe { clock_gettime(CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    ts.sec as u64 * 1_000_000_000 + ts.nsec as u64
}

fn add_damage(list: &mut Vec<HaloRect>, mut r: HaloRect) {
    loop {
        match list.iter().position(|d| d.overlaps(&r)) {
            Some(i) => r = r.union(&list.swap_remove(i)),
            None => break,
        }
    }
    list.push(r);
    if list.len() > MAX_DAMAGE {
        let bb = list.iter().skip(1).fold(list[0], |a, b| a.union(b));
        list.clear();
        list.push(bb);
    }
}

/// The synthetic decoder. It only touches pixels while holding the fb lock.
struct Painter {
    shared: Arc<Shared>,
    frame: u64,
    scroll_row: u64,
}

impl Painter {
    fn w(&self) -> u32 {
        self.shared.fb.width
    }
    fn h(&self) -> u32 {
        self.shared.fb.height
    }

    fn row(&self, y: u32) -> &mut [u32] {
        let fb = &self.shared.fb;
        unsafe {
            std::slice::from_raw_parts_mut(
                fb.ptr.add(y as usize * fb.stride as usize) as *mut u32,
                fb.width as usize,
            )
        }
    }

    fn background(x: u32, y: u32) -> u32 {
        let c = if ((x / 64) + (y / 64)) % 2 == 0 { 0x30 } else { 0x40 };
        0xFF00_0000 | (c << 16) | (c << 8) | (c + 0x10)
    }

    fn fill(&self, r: HaloRect, f: impl Fn(u32, u32) -> u32) {
        for y in r.y..r.bottom() {
            let row = self.row(y);
            for x in r.x..r.right() {
                row[x as usize] = f(x, y);
            }
        }
    }

    fn clip(&self, x: i64, y: i64, w: u32, h: u32) -> HaloRect {
        let x0 = x.clamp(0, self.w() as i64) as u32;
        let y0 = y.clamp(0, self.h() as i64) as u32;
        let x1 = (x + w as i64).clamp(0, self.w() as i64) as u32;
        let y1 = (y + h as i64).clamp(0, self.h() as i64) as u32;
        HaloRect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
    }

    /// Returns the rectangles this update changed.
    fn step(&mut self, scenario: u32, out: &mut Vec<HaloRect>) {
        let (w, h) = (self.w(), self.h());
        let f = self.frame as i64;
        match scenario {
            // (a) a few small moving rectangles: a cursor and some "typing".
            0 => {
                let objs: [(i64, i64, i64, i64, u32, u32); 5] = [
                    (100, 100, 7, 3, 24, 0xFFFF_FFFF), // cursor-ish
                    (300, 400, -5, 4, 16, 0xFFFF_4040),
                    (900, 200, 3, -6, 20, 0xFF40_FF40),
                    (600, 700, 6, 5, 12, 0xFF40_80FF),
                    (1500, 500, -4, -3, 32, 0xFFFF_FF40),
                ];
                for &(x0, y0, dx, dy, size, color) in &objs {
                    let pos = |f: i64| {
                        let span_x = (w - size) as i64;
                        let span_y = (h - size) as i64;
                        let px = (x0 + dx * f).rem_euclid(2 * span_x);
                        let py = (y0 + dy * f).rem_euclid(2 * span_y);
                        (if px > span_x { 2 * span_x - px } else { px }, if py > span_y { 2 * span_y - py } else { py })
                    };
                    let (ox, oy) = pos(f - 1);
                    let (nx, ny) = pos(f);
                    let old = self.clip(ox, oy, size, size);
                    let new = self.clip(nx, ny, size, size);
                    self.fill(old, Self::background);
                    self.fill(new, |_, _| color);
                    out.push(old);
                    out.push(new);
                }
                // A "text cursor" appending a glyph cell per update.
                let col = (self.frame % 120) as u32;
                let glyph = self.clip(40 + col as i64 * 10, 40, 10, 18);
                let shade = 0xFF00_0000 | ((self.frame as u32 * 37) & 0xFF) << 8 | 0xA0;
                self.fill(glyph, |_, _| shade);
                out.push(glyph);
            }
            // (b) one large region changing: a window being dragged.
            1 => {
                let (ww, wh) = (w / 2, h / 2);
                let pos = |f: i64| {
                    let t = f as f64 * 0.03;
                    (
                        ((w - ww) as f64 * (0.5 + 0.5 * t.sin())) as i64,
                        ((h - wh) as f64 * (0.5 + 0.5 * (t * 0.7).cos())) as i64,
                    )
                };
                let (ox, oy) = pos(f - 1);
                let (nx, ny) = pos(f);
                let old = self.clip(ox, oy, ww, wh);
                let new = self.clip(nx, ny, ww, wh);
                self.fill(old, Self::background);
                let gen = self.frame as u32;
                self.fill(new, |x, y| {
                    let lx = x as i64 - nx;
                    let ly = y as i64 - ny;
                    if ly < 28 {
                        0xFF50_6070
                    } else {
                        // Content shade varies with the generation, so a torn
                        // read shows as a visible seam.
                        let v = ((lx / 8 + ly / 8) as u32 + gen) & 0xFF;
                        0xFF00_0000 | (v << 16) | 0xE0E0
                    }
                });
                out.push(old);
                out.push(new);
            }
            // (c) full-screen scroll every frame: memmove up and paint new rows.
            _ => {
                const DY: u32 = 8;
                let stride = self.shared.fb.stride as usize;
                unsafe {
                    let p = self.shared.fb.ptr;
                    std::ptr::copy(p.add(DY as usize * stride), p, (h - DY) as usize * stride);
                }
                for y in h - DY..h {
                    let line = self.scroll_row;
                    self.scroll_row += 1;
                    let row = self.row(y);
                    for x in 0..w {
                        // Diagonal stripes: a torn frame shows as a shear.
                        let v = if ((x as u64 + line) / 16) % 2 == 0 { 0xE0 } else { 0x20 };
                        let tint = ((line / 64) % 3) as u32;
                        row[x as usize] = 0xFF00_0000 | (v << (8 * tint)) | 0x202020;
                    }
                }
                out.push(HaloRect { x: 0, y: 0, w, h });
            }
        }
        self.frame += 1;
    }
}

fn writer_main(shared: Arc<Shared>) {
    let mut painter = Painter { shared: shared.clone(), frame: 1, scroll_row: 0 };
    let mut rects = Vec::new();
    let mut last_scenario = u32::MAX;
    let mut next = Instant::now();
    while !shared.stop.load(Ordering::Relaxed) {
        let scenario = shared.scenario.load(Ordering::Relaxed);

        let t0 = Instant::now();
        shared.lock.lock();
        let waited = t0.elapsed().as_nanos() as u64;
        shared.writer_lock_wait_ns.fetch_add(waited, Ordering::Relaxed);
        shared.writer_lock_wait_max_ns.fetch_max(waited, Ordering::Relaxed);

        rects.clear();
        if scenario != last_scenario {
            let all = HaloRect { x: 0, y: 0, w: painter.w(), h: painter.h() };
            painter.fill(all, Painter::background);
            rects.push(all);
            last_scenario = scenario;
        }
        painter.step(scenario, &mut rects);
        {
            let mut d = shared.damage.lock().unwrap();
            for r in rects.iter().filter(|r| r.w > 0 && r.h > 0) {
                shared.damage_px_total.fetch_add(r.area(), Ordering::Relaxed);
                add_damage(&mut d, *r);
            }
        }
        shared.lock.unlock();

        shared.writer_updates.fetch_add(1, Ordering::Relaxed);
        shared.writer_cpu_ns.store(thread_cpu_ns(), Ordering::Relaxed);

        let hz = shared.rate_hz.load(Ordering::Relaxed);
        if hz > 0 {
            next += Duration::from_nanos(1_000_000_000 / hz as u64);
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            } else {
                next = now;
            }
        }
    }
}

/// Start a session with a `width`x`height` framebuffer. `row_align` is the
/// stride alignment in bytes (Swift passes what Metal wants). `rate_hz` = 0
/// means the writer never sleeps.
#[no_mangle]
pub extern "C" fn halo_spike_start(width: u32, height: u32, row_align: u32, scenario: u32, rate_hz: u32) -> *mut Session {
    let align = row_align.max(4) as usize;
    let stride = (width as usize * 4).div_ceil(align) * align;
    let page = page_size();
    let len = (stride * height as usize).div_ceil(page) * page;
    let layout = Layout::from_size_align(len, page).unwrap();
    let ptr = unsafe { alloc_zeroed(layout) };
    assert!(!ptr.is_null());
    let shared = Arc::new(Shared {
        fb: HaloFb { ptr, width, height, stride: stride as u32, len: len as u64, epoch: 1 },
        layout,
        lock: FbLock { locked: Mutex::new(false), cv: Condvar::new() },
        damage: Mutex::new(Vec::new()),
        scenario: AtomicU32::new(scenario),
        rate_hz: AtomicU32::new(rate_hz),
        stop: AtomicBool::new(false),
        writer_cpu_ns: AtomicU64::new(0),
        writer_updates: AtomicU64::new(0),
        writer_lock_wait_ns: AtomicU64::new(0),
        writer_lock_wait_max_ns: AtomicU64::new(0),
        damage_px_total: AtomicU64::new(0),
    });
    let s2 = shared.clone();
    let writer = std::thread::Builder::new().name("fake-decoder".into()).spawn(move || writer_main(s2)).unwrap();
    Box::into_raw(Box::new(Session { shared, writer: Some(writer) }))
}

#[no_mangle]
pub extern "C" fn halo_spike_stop(s: *mut Session) {
    let mut s = unsafe { Box::from_raw(s) };
    s.shared.stop.store(true, Ordering::Relaxed);
    if let Some(h) = s.writer.take() {
        h.join().unwrap();
    }
    unsafe { dealloc(s.shared.fb.ptr, s.shared.layout) };
}

#[no_mangle]
pub extern "C" fn halo_spike_set_scenario(s: *const Session, scenario: u32, rate_hz: u32) {
    let s = unsafe { &*s };
    s.shared.rate_hz.store(rate_hz, Ordering::Relaxed);
    s.shared.scenario.store(scenario, Ordering::Relaxed);
}

#[no_mangle]
pub extern "C" fn halo_spike_stats(s: *const Session) -> HaloStats {
    let sh = &unsafe { &*s }.shared;
    HaloStats {
        writer_cpu_ns: sh.writer_cpu_ns.load(Ordering::Relaxed),
        writer_updates: sh.writer_updates.load(Ordering::Relaxed),
        writer_lock_wait_ns: sh.writer_lock_wait_ns.load(Ordering::Relaxed),
        writer_lock_wait_max_ns: sh.writer_lock_wait_max_ns.swap(0, Ordering::Relaxed),
        damage_px_total: sh.damage_px_total.load(Ordering::Relaxed),
    }
}

/// Blocks until the writer is out of the framebuffer. Pair with `halo_fb_unlock`,
/// which may be called from any thread.
#[no_mangle]
pub extern "C" fn halo_fb_lock(s: *const Session) -> HaloFb {
    let s = unsafe { &*s };
    s.shared.lock.lock();
    s.shared.fb
}

#[no_mangle]
pub extern "C" fn halo_fb_unlock(s: *const Session) {
    unsafe { &*s }.shared.lock.unlock();
}

/// Moves up to `max` merged damage rects into `out`. If more are pending, they
/// are collapsed into one bounding box so nothing is lost.
#[no_mangle]
pub extern "C" fn halo_fb_take_damage(s: *const Session, out: *mut HaloRect, max: usize) -> usize {
    let s = unsafe { &*s };
    let mut d = s.shared.damage.lock().unwrap();
    if d.is_empty() || max == 0 {
        return 0;
    }
    if d.len() > max {
        let bb = d.iter().skip(1).fold(d[0], |a, b| a.union(b));
        d.clear();
        d.push(bb);
    }
    let n = d.len();
    unsafe { std::ptr::copy_nonoverlapping(d.as_ptr(), out, n) };
    d.clear();
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_overlapping() {
        let mut l = vec![];
        add_damage(&mut l, HaloRect { x: 0, y: 0, w: 10, h: 10 });
        add_damage(&mut l, HaloRect { x: 100, y: 100, w: 10, h: 10 });
        add_damage(&mut l, HaloRect { x: 5, y: 5, w: 10, h: 10 });
        assert_eq!(l.len(), 2);
        assert!(l.iter().any(|r| r.x == 0 && r.y == 0 && r.w == 15 && r.h == 15));
    }
}

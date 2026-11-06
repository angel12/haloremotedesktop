// Zero-copy access to a graphical session's framebuffer, for the Metal view.
// Implemented in crates/ffi/src/fb.rs. Pixels are BGRA8, rows `stride` bytes
// apart, at a page-aligned `ptr`. The memory stays allocated until a newer
// epoch is acknowledged; read pixels only between lock and unlock.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct HaloFbHandle HaloFbHandle;

typedef struct {
    uint8_t *ptr;
    uint32_t width, height, stride;
    size_t len;
    uint64_t epoch;
} HaloFb;

typedef struct {
    uint32_t x, y, w, h;
} HaloRect;

// Locks the pixels and takes the damage since the last call (at most `max`
// rects; more become one bounding box). Blocks while a previous lock is
// outstanding: pair every successful lock with exactly one unlock before the
// next lock (skip a frame while a GPU upload is in flight). False, locking
// nothing, if an argument is null or `max` is 0.
bool halo_fb_lock(HaloFbHandle *h, HaloFb *out, HaloRect *rects, uint32_t max, uint32_t *n);
// Ends a lock; callable from any thread.
void halo_fb_unlock(HaloFbHandle *h);
// The UI now draws from `epoch`; all GPU reads of older epochs must be finished.
void halo_fb_ack_epoch(HaloFbHandle *h, uint64_t epoch);
// Frees the handle from framebuffer_handle(); call exactly once, after the final
// unlock and epoch acknowledgment and after ALL GPU reads of its pointers finish.
// Serialize release with every callback: no later call may use this handle.
void halo_fb_release(HaloFbHandle *h);

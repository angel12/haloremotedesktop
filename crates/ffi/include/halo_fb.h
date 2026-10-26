// Zero-copy access to a graphical session's framebuffer, for the Metal view.
// Implemented in crates/ffi/src/fb.rs. Pixels are BGRA8, rows `stride` bytes
// apart, at a page-aligned `ptr` valid until the epoch after it is
// acknowledged.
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
// rects; more become one bounding box). False if an argument is null.
bool halo_fb_lock(HaloFbHandle *h, HaloFb *out, HaloRect *rects, uint32_t max, uint32_t *n);
// Ends a lock; callable from any thread.
void halo_fb_unlock(HaloFbHandle *h);
// The UI now draws from `epoch`; older memory can go.
void halo_fb_ack_epoch(HaloFbHandle *h, uint64_t epoch);
// Frees the handle from framebuffer_handle(); call exactly once.
void halo_fb_release(HaloFbHandle *h);

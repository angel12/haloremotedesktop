#pragma once
#include <stdint.h>
#include <stddef.h>

typedef struct HaloSession HaloSession;

typedef struct { uint32_t x, y, w, h; } HaloRect;

typedef struct {
    uint8_t *ptr;
    uint32_t width, height, stride;
    uint64_t len;   // page-rounded allocation length
    uint64_t epoch; // changes when ptr/size change
} HaloFb;

typedef struct {
    uint64_t writer_cpu_ns, writer_updates, writer_lock_wait_ns, writer_lock_wait_max_ns, damage_px_total;
} HaloStats;

HaloSession *halo_spike_start(uint32_t width, uint32_t height, uint32_t row_align, uint32_t scenario, uint32_t rate_hz);
void halo_spike_stop(HaloSession *s);
void halo_spike_set_scenario(const HaloSession *s, uint32_t scenario, uint32_t rate_hz);
HaloStats halo_spike_stats(const HaloSession *s);

HaloFb halo_fb_lock(const HaloSession *s);
void halo_fb_unlock(const HaloSession *s);
size_t halo_fb_take_damage(const HaloSession *s, HaloRect *out, size_t max);

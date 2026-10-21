// Hand-written C header for the throwaway IronRDP spike library.
#pragma once
#include <stdint.h>

typedef struct HaloSpikeHandle HaloSpikeHandle;
typedef void (*halo_log_cb)(void *ctx, const char *line);
typedef void (*halo_frame_cb)(void *ctx, const uint8_t *rgba, uint32_t width, uint32_t height, uint32_t stride);

// Starts a session on a background thread. Callbacks fire on that thread.
HaloSpikeHandle *halo_spike_connect(const char *host, uint16_t port, const char *user, const char *domain,
                                    const char *password, uint16_t width, uint16_t height, const char *codecs,
                                    const char *scenario, uint32_t scenario_secs,
                                    void *ctx, halo_log_cb log, halo_frame_cb frame);
// buttons: bit0 = left down, 0x80 = left up.
void halo_spike_mouse(HaloSpikeHandle *h, uint16_t x, uint16_t y, uint8_t buttons);
// Requests a graceful shutdown and frees the handle.
void halo_spike_disconnect(HaloSpikeHandle *h);

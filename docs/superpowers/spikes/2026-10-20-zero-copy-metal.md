# Spike 4: zero-copy Metal display of a Rust framebuffer

Date: 2026-10-20/21. Spec: §6 "Graphical fast path", §10 item 4.
Throwaway code: `spikes/metal/` on branch `claude/spike-metal-cda1e1` (not merged).

## Verdict: PASS

The planned path works. Rust owns a page-aligned BGRA8 buffer. Swift wraps it once with `MTLBuffer(bytesNoCopy:)`. Each display tick blits only the damaged rects into a private texture.

- **Frame rate:** 60 fps on every scenario we ran: 1080p and 4K on the Mac, 1080p on the iPhone. That includes the full-screen scroll worst case.
- **CPU:** the UI thread spends 0.7–1.3% on the damage path, against 5.5–18% for a whole-frame `replace(region:)`. At 4K, the full-frame copy costs about 13–18% of a core; the damage path costs under 1%.
- **Tearing:** zero torn frames, as long as the framebuffer lock is held until the upload command buffer completes. Releasing it right after `commit()` tears 17–60% of frames under load. Holding it costs about 0.5–0.9 ms per frame, which the decoder thread may wait, with no visible effect on frame rate.
- **Double buffering:** not needed (see "Locking").

The planned C interface needs four small changes (see "Changes to the planned C interface").

## Setup

- **Mac:** MacBook Pro, Apple M4 Max, macOS 26. The window ran on a Gigabyte M32U, 3840×2160 at 98 Hz.
- **iPhone:** iPhone 17 Pro Max (A19 Pro), iOS 26.6.2, 120 Hz.
- **Rust (`spikes/metal/rust`):** a staticlib with a "fake decoder" thread that paints at 60 updates/s. Damage rects are merged when they overlap or touch, and collapse to a bounding box above 32 rects. There are three scenarios:
  - **a — small:** 5 moving squares of 12–32 px plus a "typing" glyph cell.
  - **b — window drag:** a quarter-screen window moving every update, so the damage is old ∪ new, about 0.53 Mpx at 1080p and 2.1 Mpx at 4K.
  - **c — scroll:** a full-screen `memmove` up 8 rows plus new rows every update, so the damage is the whole frame.
- **Swift (`spikes/metal/app/Spike.swift`):** an `MTKView` with `isPaused`, driven by a display link: `NSView.displayLink` on macOS and `CADisplayLink` on iOS. Each tick, in this order:
  1. `halo_fb_lock`, then `take_damage`.
  2. A blit encoder copies each rect with `copy(from:buffer …, to:texture …)` into a `.private` texture.
  3. The upload goes in its own command buffer, committed at once.
  4. A second command buffer draws a full-screen triangle into the drawable.
- **Copy modes compared:**
  - `damage`: the plan.
  - `replace`: the baseline. `MTLTexture.replace(region:)` copies the whole frame on the CPU every tick that has damage, into a `.shared` texture.
  - `fullblit`: the whole frame is blitted from the no-copy buffer by the GPU. This isolates "zero-copy" from "damage only".
- **Metrics:** each cell is a 6 s window after 1.5 s of warm-up.
  - **fps:** from `MTLDrawable.presentedTime` deltas.
  - **CPU:** main thread from `CLOCK_THREAD_CPUTIME_ID`; process from `CLOCK_PROCESS_CPUTIME_ID`. "Render-side" is process minus the writer thread, so it includes Metal and CoreAnimation threads.
  - **GPU:** `gpuEndTime − gpuStartTime`.
  - **Memory:** `phys_footprint`.

## Numbers

The writer runs at 60 updates/s. "Main" is the UI-thread CPU. "Render-side" is the whole process except the fake decoder.

| Platform | Scenario | Mode | fps | Main CPU | Render-side CPU | Upload GPU ms | Draw GPU ms | Footprint MB |
|---|---|---|---|---|---|---|---|---|
| Mac 1080p | a small | **damage** | 60.0 | **1.2%** | 6.5% | 0.056 | 0.22 | 521 |
| | | replace | 60.0 | 10.1% | 15.1% | – | 0.22 | 369 |
| | | fullblit | 59.9 | 1.2% | 6.2% | 0.067 | 0.23 | 529 |
| | b window | **damage** | 60.0 | **1.3%** | 6.5% | 0.028 | 0.20 | 529 |
| | | replace | 60.0 | 7.9% | 12.1% | – | 0.24 | 369 |
| | | fullblit | 59.1 | 0.9% | 5.2% | 0.066 | 0.23 | 529 |
| | c scroll | **damage** | 60.0 | **0.8%** | 3.9% | 0.066 | 0.22 | 529 |
| | | replace | 60.0 | 5.5% | 9.4% | – | 0.20 | 369 |
| | | fullblit | 59.3 | 0.9% | 4.9% | 0.068 | 0.22 | 529 |
| Mac 4K | a small | **damage** | 60.0 | **1.0%** | 5.5% | 0.056 | 0.23 | 569 |
| | | replace | 60.0 | 18.3% | 21.9% | – | 0.28 | 441 |
| | | fullblit | 59.9 | 0.7% | 3.9% | 0.190 | 0.36 | 601 |
| | b window | **damage** | 59.9 | **0.7%** | 3.7% | 0.068 | 0.24 | 601 |
| | | replace | 60.0 | 13.4% | 16.0% | – | 0.26 | 441 |
| | | fullblit | 60.0 | 0.6% | 3.0% | 0.199 | 0.37 | 601 |
| | c scroll | **damage** | 60.0 | **0.8%** | 4.1% | 0.195 | 0.36 | 601 |
| | | replace | 59.9 | 12.8% | 15.6% | – | 0.27 | 441 |
| | | fullblit | 60.0 | 1.1% | 5.4% | 0.199 | 0.37 | 601 |
| iPhone 1080p | a small | **damage** | 59.7 | **0.8%** | 3.3% | 0.041 | 1.05 | 179 |
| | | replace | 59.8 | 8.1% | 10.7% | – | 1.03 | 166 |
| | | fullblit | 60.0 | 0.7% | 3.1% | 0.290 | 1.09 | 186 |
| | b window | **damage** | 60.0 | **0.7%** | 3.1% | 0.083 | 1.03 | 186 |
| | | replace | 60.0 | 8.0% | 10.3% | – | 2.05 | 166 |
| | | fullblit | 60.0 | 0.7% | 3.0% | 0.294 | 1.09 | 186 |
| | c scroll | **damage** | 60.0 | **0.8%** | 3.2% | 0.283 | 1.07 | 186 |
| | | replace | 60.0 | 7.4% | 10.0% | – | 1.04 | 166 |
| | | fullblit | 60.0 | 0.8% | 3.4% | 0.302 | 1.10 | 186 |

How to read it:

- **Zero-copy is where the CPU win comes from.** `fullblit` costs about the same CPU as `damage`, because the GPU does the copy. Damage tracking then cuts GPU upload time 3–7× for small updates (0.29 → 0.04 ms on the iPhone, 0.19 → 0.056 ms at 4K). That saves memory bandwidth and power, not frame time. Damage tracking is still worth keeping, but `fullblit` is a safe fallback, for example after a resize or when damage overflows.
- **Frame pacing at 1080p on the Mac:** p99 frame intervals are 20–30 ms. That is 60 updates/s landing on a 98 Hz display (whole multiples of 10.2 ms), not dropped work. On the iPhone, p99 = 16.67 ms everywhere.
- **Memory:**
  - The Mac has a fixed graphics baseline of about 390 MB ("Owned physical footprint (graphics)"). It is the same at 1080p and 4K, stays flat over time, and is not a leak.
  - After the first blit the process adds about 160 MB on the Mac and about 20 MB on the iPhone. This is the same at 1080p and 4K, so it is not per-pixel; we did not investigate it.
  - What each session really costs is the framebuffer plus one private texture: 16 MB at 1080p, 66 MB at 4K. The no-copy buffer is not double-counted: `footprint` shows the Rust allocation once, as an 8 MB MALLOC_LARGE at 1080p.
- **Writer CPU** (the fake decoder): up to 13% at 4K in scenario b, because it paints about 2 Mpx a frame naively. It is the same work in every mode and is not part of the display cost.

## Tearing and races

**Method.** Swift holds the lock when it takes the damage. While holding it, Swift copies the damaged rects from the framebuffer on the CPU as a snapshot. After the upload completes, a separate blit copies the same rects out of the texture, and the two are compared byte by byte. For the race tests the writer runs at 240 updates/s, so it is often waiting to write while the GPU is reading.

| Platform | Lock released… | b window: torn / verified | c scroll: torn / verified |
|---|---|---|---|
| Mac 1080p (20 s) | right after `commit()` | 259 / 1521 (17%) | 450 / 1960 (23%) |
| Mac 1080p (20 s) | on upload completion | 0* | 0 / 1945 |
| Mac 4K (6 s) | right after `commit()` | 159 / 588 (27%) | 318 / 588 (54%) |
| Mac 4K (6 s) | on upload completion | 0 / 588 | 0 / 588 |
| iPhone (20 s) | right after `commit()` | 68 / 1198 (6%) | 731 / 1194 (61%) |
| iPhone (2×20 s) | on upload completion | 0 / 2400 | 0 / 2400 |

\* No mismatch in that window came from a lock-until-completion frame; every logged mismatch was tagged with its frame's lock mode. The window's own counter also picked up late results from the previous unlock-after-commit step, because the slow first-version checker backed up Metal's completion thread. That backlog also caused the multi-second stalls in the first runs. It was a harness artifact, fixed by a cheaper per-row compare.

Torn frames look like a band of rows from the next update inside the rect. That is what you would expect: the blit runs about 0.1–0.5 ms after `commit()`, while the decoder is already writing.

**Visual check:** not done separately by eye. The byte-exact check covers more. Scenarios b and c use content that changes with each generation, so a tear would show as a seam or shear. To look by eye, run `spikes/metal/app/build/spike-mac` and press `3`, then `l` to switch to unlocking right after commit.

### Locking: keep the lock until the upload completes (recommended)

- **Scheme:**
  1. On the display-link tick, call `lock`, then `take_damage`.
  2. Encode the blits in their own command buffer and commit it.
  3. Call `unlock` from that command buffer's `addCompletedHandler`.
  4. Acquire the drawable, then encode and present the draw in a second command buffer.
- **Measured cost at 60 updates/s:**
  - Lock hold, from lock to completion handler: mean 0.5–0.7 ms on the Mac and 0.7–0.9 ms on the iPhone; max about 1.1 ms on the Mac and 1.4 ms on the iPhone.
  - The decoder's worst wait for the lock: ≤ 0.6 ms on the Mac and ≤ 0.02 ms on the iPhone.
  - At 240 updates/s the worst wait is 1.4–4.7 ms. That is fine for a decoder, but it is why the lock must never be held while waiting for a drawable.
- **Double buffering is not needed, and it costs more:**
  - It doubles the framebuffer memory: +8 MB at 1080p, +33 MB at 4K per session.
  - The decoder must copy the last frame's damage into the new back buffer on the CPU after every swap. For a window drag at 4K that is about 8 MB a frame, the very copy we are trying to avoid.
  - It still needs a "GPU done with front" fence before a buffer can be reused.

  Keep it as the fallback only if a real decoder can't tolerate about 1 ms waits.
- **The decoder should not take the lock per pixel run, nor hold it while it decodes.** Decode into its own scratch, then take the lock to write a batch. An unfair lock plus a decoder that never sleeps starved the UI tick for hundreds of milliseconds in a first run with an unthrottled writer. A real decoder that lands one update at a time is fine. If needed, add a "UI waiting" flag that makes the decoder yield.

## `bytesNoCopy`, alignment, stride and storage rules found

| | Mac (M4 Max) | iPhone (A19 Pro) |
|---|---|---|
| VM page size (`getpagesize()`) | **16384** | **16384** |
| `minimumLinearTextureAlignment(.bgra8Unorm)` | 16 | 64 |
| Unaligned pointer (+64, +4096) or length not a page multiple | accepted, aliases correctly | accepted, aliases correctly |
| `.storageModeShared` no-copy buffer | works | works |
| `.storageModeManaged` no-copy buffer | works; same as shared on unified memory | n/a |

- **Allocation:** page-align the base to **16 KB** and round the length up to a page multiple. Use `getpagesize()` in Rust; don't hard-code 4096. This is the documented contract for `bytesNoCopy`. **Surprise:** Metal on macOS 26 and iOS 26 accepted unaligned pointers and lengths and aliased the memory correctly, but that behavior isn't documented. Don't rely on it.
- **Stride:** for buffer→texture blits, `sourceBytesPerRow` and `sourceOffset` only need to be multiples of 4 bytes (the pixel size). To keep the option of wrapping the buffer as a linear texture (`buffer.makeTexture(descriptor:offset:bytesPerRow:)`, which removes even the blit), align the stride to `minimumLinearTextureAlignment`: 16 on this Mac, 64 on the iPhone. **Recommend that Rust round the stride up to 256 bytes**, which covers every Apple GPU and wastes nothing at common widths (1920 and 3840 × 4 are already multiples of 256). If Swift passes the alignment in at session creation, the 256 guess isn't needed.
- **Storage:**
  - Wrap the no-copy buffer as `.storageModeShared` on both platforms. `.managed` has no benefit on Apple Silicon, and on Intel Macs it would require `didModifyRange` calls.
  - Make the destination texture `.private`, with usage `.shaderRead` only; the blit doesn't need a separate usage flag.
  - Only the `replace(region:)` baseline needs a CPU-accessible texture: `.shared` on Apple GPUs, `.managed` on Intel.
- **Lifetime:** pass `deallocator: nil` and make Rust keep the allocation alive until Swift has dropped the `MTLBuffer` and every command buffer that uses it has completed. That ordering needs a rule at session close: Swift releases first, then calls `halo_session_close`.
- **Coherence:** CPU writes made by another thread before the lock handoff are visible to the GPU after `commit()`. A raw buffer→buffer GPU copy matched the CPU snapshot every time.
- **Surprise (only in the checker, not the display path):** on the iPhone, a buffer→texture blit and a texture→buffer readback in **two blit encoders of the same command buffer** sometimes disagreed in tile-sized bands of 1–16 rows, about 3 in 1200 frames. Moving the readback into its own command buffer made it 0 / 4800. The real display path is unaffected, because the draw already runs in a separate command buffer. **Rule:** keep the upload in its own command buffer (or add an explicit `MTLFence` or event) before anything reads the texture.

## Changes to the planned C interface

Planned: `halo_fb_lock(session) -> {ptr, width, height, stride}`, `halo_fb_unlock`, `halo_fb_take_damage(session, out_rects, max) -> n`.

1. **Return `len` and `epoch` from `halo_fb_lock`:** `{ptr, width, height, stride, len, epoch}`.
   - `len` is the page-rounded allocation length, which is what `bytesNoCopy` needs; `stride*height` is not enough.
   - `epoch` changes whenever `ptr` or size changes, for example on an RDP resize. Swift re-wraps the `MTLBuffer` only then, not every frame.
   - On resize, Rust must keep the old allocation until Swift acknowledges the new epoch, because in-flight blits may still read it.
2. **`halo_fb_take_damage` is only valid while the lock is held.** Make that explicit, or fold it in as `halo_fb_lock(session, out_rects, max, &n)`, so the damage and the pixels are always one snapshot.
3. **Overflow:** when more than `max` rects are pending, return one bounding box rather than dropping rects. Rust should also cap its own list (32 worked well) and collapse to a bounding box beyond that.
4. **`halo_fb_unlock` must work from any thread,** because it is called from a Metal completion handler. A `std::sync::MutexGuard` cannot cross the FFI boundary that way. Use a raw lock: the spike used a `Mutex<bool>` plus a `Condvar`. Optionally add a "UI waiting" flag to stop decoder starvation.

Optional: let Swift pass the row alignment at session creation (the spike did: `halo_spike_start(w, h, row_align, …)`) rather than Rust guessing 256.

## Not covered

- RDP and VNC decoding cost: we used synthetic content only. Real codec cost belongs to spike 1.
- Intel Macs: unified memory was assumed. On Intel, the shared no-copy buffer plus private texture should still work, but it is unmeasured.
- Window resize or epoch change while blits are in flight: only designed, not tested.
- iPad: not run; expected to match the iPhone.

## Reproducing

```bash
export PATH=/opt/homebrew/opt/rustup/bin:$PATH
spikes/metal/app/build-mac.sh
HALO_SIZE=4k spikes/metal/app/build/spike-mac sweep   # or 1080; `race` = tearing checks only; `probe` = bytesNoCopy rules
```

For iOS: `cd spikes/metal/app && xcodegen generate`, then build the `HaloMetalSpike` scheme. It runs the sweep at launch; pass the `race` or `racegpu` launch argument for the tearing checks. Raw logs are in `spikes/metal/app/results/`.

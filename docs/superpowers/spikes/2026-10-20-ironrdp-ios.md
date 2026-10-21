# Spike 1: IronRDP on iOS — findings

Date: 2026-10-21 · Branch: `claude/spike-ironrdp-7cdc3e` (throwaway code in `spikes/ironrdp/`, not merged, not pushed)

## Verdict: PASS

- NLA/CredSSP works against the host from macOS, the iOS simulator and a physical iPhone 17 Pro Max (iOS 26.6.2).
- On the iPhone, 1080p stays at 53–61 presented fps while a full-screen 1080p video plays on the host. Scripted desktop use runs at 24–33 fps, which tracks the input rate. Both are above the 30 fps bar for typical use.
- No FreeRDP fallback is needed. A short assessment is at the end, for the record.

**Caveat:** the host is Windows Server 2019 and forces a 16 bpp session. So only the classic bitmap path (interleaved RLE) was exercised. RemoteFX, the GFX pipeline, AVC, Windows 11 and Server 2022 were not tested. See "Blockers / gaps".

## Setup

| | |
|---|---|
| IronRDP crates | `ironrdp-connector` 0.10.0, `ironrdp-session` 0.11.0, `ironrdp-tokio` 0.10.0, `ironrdp-tls` 0.2.2 (`rustls-ring`), `ironrdp-pdu` 0.9.0, `ironrdp-graphics` 0.9.0, `ironrdp-dvc` 0.8, `ironrdp-displaycontrol` 0.8 (meta crate `ironrdp` is 0.17.0). MSRV 1.89. |
| Toolchain | rustup stable 1.99.1, Xcode 27.0, targets `aarch64-apple-ios` and `aarch64-apple-ios-sim`. |
| Host | Windows Server 2019 Desktop Experience. It is a domain controller (AD DS, DNS, DHCP). The account is local, with no domain, so CredSSP used NTLM. |
| Device | iPhone 17 Pro Max on Wi‑Fi. Release build, signed with team Z4JCFHY88D. The simulator was an iPhone 17 Pro (iOS 26.5). |
| Requested size | 1920×1080 at 32 bpp, with codecs RemoteFX plus bitmap. |

## Handshake (iPhone, one representative run)

| Phase | t (ms) |
|---|---|
| TCP connect | 8 |
| X.224 negotiation (server selects `HYBRID_EX`) | 17 |
| TLS upgrade: rustls + ring, TLS 1.2, `ECDHE_RSA_WITH_AES_256_GCM_SHA384` | 33 |
| CredSSP/NLA (NTLM) | 56 |
| Basic settings → channel connection → secure settings → auto-detect → multitransport → capabilities exchange | 57–86 |
| Connection finalization | 120 |
| Connected, desktop 1920×1080 | 125 |

macOS: Connected in 50–104 ms. Simulator: about the same as macOS.

## Negotiated features

- **Security:** HYBRID_EX (NLA with Early User Authorization Result). TLS via `ironrdp-tls` with rustls and the ring provider. It works on iOS unchanged: no OpenSSL, no aws-lc, no Security.framework. TLS 1.3 wasn't offered by the server, so 1.2 was used.
- **Server capabilities (Demand Active):** `Bitmap.pref_bits_per_pix = 16`. Bitmap codecs offered: NSCodec, RemoteFX and ImageRemoteFX. Surface commands: SetSurfaceBits, StreamSurfaceBits, FrameMarker. Large pointer up to 96×96. Multifragment max 38055.
- **What the server actually sent:** only fast-path bitmap updates. About 90% were interleaved RLE at 16 bpp, the rest raw bitmaps. There were **no surface bits at all, so no RemoteFX**, because the server pins the session to 16 bpp and RemoteFX needs 32 bpp. Most likely a "Limit maximum color depth" policy, or the server default, on this host. We asked for 32 bpp: `WANT_32_BPP_SESSION`, confirm-active bpp 32.
- **Planar:** not seen, since it is used only at 32 bpp. **AVC/GFX:** not possible. `ironrdp-session` has no RDPEGFX path (see below).
- Compression: MPPC 64K bulk compression on fast path.

## Numbers

"Presented fps" counts 16 ms display ticks where the framebuffer changed and a `CGImage` was handed to SwiftUI. The cap is 60. "ui_fps" counts images SwiftUI actually received. CPU is `getrusage` user+sys for the whole process, divided by wall time, where 100% = one core. It includes the naive per-frame copy into `CFData`/`CGImage` (8 MB per frame) that spike 4 replaces.

| Scenario | Client | Presented / UI fps | CPU (process) | Rust decode time | Throughput |
|---|---|---|---|---|---|
| Idle desktop | iPhone | 0 (nothing changes) | 1% | 0 | ~0 |
| Desktop: Explorer, Win+←/→ snaps every ~0.7 s, mouse moving at ~28 Hz | iPhone | 24–33 / 24–33 | 16–23% | 12–52 ms/s | 0.14–0.8 MB/s |
| Full-screen 1080p video (Firefox kiosk, VP9 Big Buck Bunny) | **iPhone** | **47–61 / 47–61 (typically 55–59)** | **52–66%** | 230–340 ms/s | 9–14 MB/s |
| same | Simulator (Mac network) | 49–59 / 47–60 | 36–50% | 160–240 ms/s | 13–23 MB/s |
| same | macOS CLI | 47–61 | ~32% (9.6 s user / 30 s) | 220–390 ms/s | 15–42 MB/s |
| Initial full-screen paint | iPhone | — | 31% | ~100 ms for ~3.5k rects | 1.2 MB in ~1 s |

The network, not the client, is what limits the iPhone during video. The Rust session thread is busy about 30% of the time decoding, and the rest of the CPU goes to the naive `CGImage` copy. The Mac on its faster link received 2–3× the bytes at the same presented rate.

**Binary size** (from the linker map of the release app): the linked Rust code is about **6.9 MB**.

- The largest crates are `sspi` 1.6 MB (NTLM, Kerberos, CredSSP), rustls 0.6 MB, `ironrdp-pdu` 0.4 MB, `ironrdp-connector` 0.4 MB and `picky` 0.3 MB.
- `regex` costs 0.4 MB. It comes only from the spike's `tracing-subscriber` EnvFilter and can be removed.
- The app executable is 9.7 MB in total. The static `.a` is 134 MB, but most of that is unlinked bitcode and objects; ignore it.

Peak RSS of the macOS CLI was 41 MB.

## Blockers / gaps (none block the verdict)

1. **Untested graphics paths.** A host that allows 32 bpp would exercise RemoteFX and planar. A Windows 11 or Server 2022 host, which prefers GFX, is the target the spec actually names. Neither was available. Re-check against such a host before committing to the codec list in `proto-rdp`. Expect bandwidth to drop sharply with RemoteFX/AVC. The 9–14 MB/s seen here is too much for cellular.
2. **No GFX/AVC in `ironrdp-session`.** `ironrdp-egfx` 0.3 exists as a DVC (`GraphicsPipelineClient`).
   - It decodes AVC420 through a pluggable `H264Decoder` trait (an openh264 feature is available), plus uncompressed data.
   - It forwards SolidFill, SurfaceToSurface and the cache commands to the handler.
   - It does **not** decode Planar, ClearCodec, Progressive RFX or AVC444.
   - Using GFX in Halo means writing a VideoToolbox `H264Decoder`, the surface/cache handling, and probably ClearCodec. That is real work and belongs in its own task.
3. **TLS certificate verification is disabled in `ironrdp-tls`.** It uses a "no verification" verifier and also honours `SSLKEYLOGFILE`. `proto-rdp` must do its own TLS upgrade: about 60 lines with tokio-rustls plus a custom verifier that feeds the spec's `TrustPrompt`, and no key log. `ironrdp_tls::extract_tls_server_public_key` can still be used for CredSSP.
4. **No frame boundaries in the bitmap path.** Updates arrive as rectangles with no begin/end frame markers, so mid-update tearing is visible in snapshots. Spike 4's "merge damage between display ticks" approach fits. Accept tearing on this path, or batch until the socket drains.
5. **The software pointer costs a full update per mouse move** (`pointer_software_rendering = true`). With Metal, use server pointer bitmaps (`PointerBitmap` / `PointerPosition`) drawn as an overlay.
6. **Kerberos not exercised.** Only NTLM ran (local account). With Kerberos, `CredsspSequence` suspends for KDC I/O, which needs a `NetworkClient`. The spike returns an error there.
7. **Deactivation–reactivation is not handled in the spike.** IronRDP supports it (`ironrdp-client` shows the loop). `proto-rdp` needs it for resize and reconnect.

## Surprises

- The host is Server 2019, not Windows 11 or Server 2022, and it caps sessions at 16 bpp, so RemoteFX never ran (above).
- ring's C/asm objects default to the SDK's minimum OS (27.0) and the linker warns when the app targets iOS 18. Build the Rust side with `IPHONEOS_DEPLOYMENT_TARGET` set to match the app.
- A fast-path input PDU holds at most 15 events (the count field). A longer batch fails with a decode error ("invalid `nEvents`") and takes the session down. `proto-rdp` input batching must split.
- `aws-lc-sys` was pulled in only through `ironrdp-tokio`'s reqwest feature. Without it the build is pure ring and builds cleanly for iOS.
- Process notes:
  - The phone auto-locked mid-run once and suspended the app. The harness now sets `isIdleTimerDisabled`.
  - Relaunching Firefox right after closing it sometimes stalled on the host. That was a test artefact, not RDP.
  - "0 PDUs/s" just means the remote screen is static. Don't mistake it for a network stall.
- Launching on a device with secrets: `devicectl device process launch --environment-variables '<json>'` (simulator: `SIMCTL_CHILD_*`) keeps credentials out of the bundle and the UI.

## Recommendation for `proto-rdp`

- Build on `ironrdp-connector` + `ironrdp-session` + `ironrdp-tokio` + `ironrdp-pdu`/`-graphics`/`-dvc`/`-displaycontrol` at the versions above. Do **not** depend on `ironrdp-client`: it is an app crate and drags in tungstenite, cpal and other unneeded dependencies.
- Bump the workspace `rust-version` from 1.80 to at least 1.89 (IronRDP's MSRV).
- Use your own TLS upgrade (rustls + ring, with a custom verifier for TrustPrompt). Drive CredSSP yourself, as the spike does, so the session state machine can report `Connecting → Authenticating → Connected` phase by phase. Add a `NetworkClient` only when Kerberos is in scope.
- Advertise RemoteFX + 32 bpp, and keep the interleaved/planar fallback (already in `ironrdp-session`).
- Treat GFX/AVC as a separate milestone: `ironrdp-egfx` plus a VideoToolbox `H264Decoder`. Re-run this benchmark against a Windows 11 host when it lands.
- Decode into a BGRA framebuffer (`PixelFormat::BgrA32`) that matches spike 4's Metal path. Hand it over with damage rectangles (`GraphicsUpdate(rect)`), not whole frames.
- Use server-side pointer updates, not software pointer rendering.
- Split input batches at 15 events.

## Harness code worth reusing (in `spikes/ironrdp/`)

- `rdpspike/src/lib.rs`, function `connect`: a phase-by-phase connect with readable logging. Steps: TCP, `connect_begin`, TLS upgrade, a hand-rolled `credssp` loop with no `NetworkClient` (NTLM only), then `single_sequence_step` until `Connected`, logging every connector state change. This is close to what `SessionManager` needs for `on_state`.
- `connector_config`: a complete `ironrdp_connector::Config` for 0.10 with sensible defaults (iOS platform, no audio, K64 compression).
- `run`: an active-session loop with a 16 ms coalescing tick, so frames go out once per display tick, not once per update. It also has a per-second stats line (presented fps, updates, PDUs, kB/s, decode ms).
- `CodecLayer`: a `tracing` layer that counts which decoder handled each update (surface/RemoteFX, planar, interleaved, raw) without patching IronRDP. Handy for diagnostics in the real app.
- `scenario`: scripted input workloads (scancodes, Unicode text, mouse) for repeatable benchmarks.
- `include/rdpspike.h` + `harness/`: a minimal C API (`connect`/`mouse`/`disconnect` with log and frame callbacks) and an xcodegen-built SwiftUI app.
- The CLI (`rdpspike-cli [secs] [snapshot.ppm]`, with the `RDPSPIKE_SCENARIO` env var) is the fastest loop for protocol work on macOS.

## FreeRDP fallback (not needed; for the record)

- FreeRDP 3 is Apache-2.0, which is compatible with an App Store app.
- It builds for iOS through CMake: the old iFreeRDP client and several commercial iOS clients ship it. It needs OpenSSL (or a mbedTLS port) built for iOS, plus optional FFmpeg or OpenH264 for AVC.
- It already has full GFX, AVC444 and ClearCodec support, which is its main advantage over IronRDP today.
- Costs:
  - a C build chain and an XCFramework of C dependencies;
  - a bigger attack surface in C;
  - callback-heavy integration that fits the Tokio/Rust core poorly.
- Revisit only if the GFX/AVC milestone on IronRDP turns out much larger than expected.

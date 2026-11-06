# Halo GL.iNet / PiKVM — Design

**Status:** Design approved, 2026-11-05
**Parent spec:** `docs/superpowers/specs/2026-10-20-halo-remote-desktop-design.md`. This adds a sixth connection type.
**Builds on:**
- the VNC and Screen Sharing milestone (`2026-10-23-halo-vnc-screen-sharing-design.md`): the framebuffer, `MetalSessionView`, the input model, graphical tabs and the session toolbar;
- the RDP milestone (`2026-10-27-halo-rdp-design.md`): `PinnedCert` and the certificate prompt;
- the Proxmox milestone (`2026-11-03-halo-proxmox-console-design.md`): `halo-tls`, HTTP sign-in plus WebSockets over our own TLS connection, the `capture` example, and the read-only handling of records from a newer schema.

## 1. Goal and scope

The goal is to open a **GL.iNet KVM (Comet GL-RM1 / RM10 and relatives) or any PiKVM that streams H.264** in a Halo graphical tab: see the target computer's screen, drive its keyboard and mouse, and type Halo's clipboard into it.

### 1.1 What the device actually offers (probed 2026-11-05)

Probed read-only over SSH on the user's unit at `10.99.1.149`:

- Firmware `rm4pe-1.10.1-release3`, Buildroot 2024.02, **kvmd 4.82** (GL.iNet's derivative of PiKVM, compiled `.pyc` only).
- **No VNC server.** `kvmd/apps/` has no `vnc` module, there is no `kvmd-vnc` binary or init script, and port 5900 is closed. The `vnc:` block in `main.yaml` and `/etc/kvmd/vncpasswd` are unused leftovers. VNC is therefore not an option.
- **No JPEG.** The encoder is the SoC's hardware `RV1126-H264` (Baseline, `profile_level_id` `42E01F`, 1920×1080 @ 60, about 2 Mbps). The JPEG memsink exists but is never fed, and even `/streamer/stream` answers `Content-Type: video/h264`.
- **`kvmd-media` runs** and serves `/api/media/ws`. Verified on the device's `media.sock`: a JSON `media` event, then, after a `start` event, binary frames of `[0x01][key flag][Annex-B H.264]`, the first one carrying SPS (`67…`) and PPS.
- Services: `kvmd`, `kvmd-media`, `kvmd-janus` + `janus`, `nginx`, OTG HID (keyboard, two mice, touch). ATX is GL.iNet's `glatx` plugin.
- Sign-in: `auth.yaml` is `{}` (kvmd's defaults). The web login posts `user=…&passwd=<password + 2FA code>&expire=…` to `api/auth/login`. No TOTP secret is configured on this unit. `/api/auth/check` answers 401 without credentials, so the API is enabled.
- The web UI's HID events over `/api/ws`: `key`, `mouse_button {button, state}`, `mouse_move {to: {x, y}}` with x and y remapped to −32768…32767, `mouse_relative`, `mouse_wheel {delta}`, `touch`.

### 1.2 Scope

**In scope**
- A new `h264` crate: an `H264Decoder` trait, a VideoToolbox implementation on Apple targets, and a test stand-in elsewhere (§4).
- A new `proto-pikvm` crate: TLS, sign-in, the input WebSocket, the media WebSocket, and paste (§3).
- `Protocol::PiKvm` and its settings in `core-model` (§5).
- `PiKvmDriver` in `session`, and the FFI (§6).
- App: the inspector, tab adjustments, **Type clipboard**, the no-signal overlay, and setup help (§7).
- `pikvm-testserver` with a `test-kvmd` binary, tests, and a manual checklist (§9).

**Out of scope**
- ATX power control, virtual media (ISO mounting), PiKVM Switch ports, audio.
- Clipboard from the target to Halo (kvmd has no such channel).
- The Janus / WebRTC video path, and GL.iNet's `pion` WebRTC socket.
- JPEG-only PiKVMs (USB-capture builds). They get a clear error (§8).
- A separate 2FA field. A code can be appended to the password, as in PiKVM's own login form.
- Re-enabling or installing `kvmd-vnc` on the device.

### 1.3 Decisions

| Topic | Decision |
|---|---|
| Name | `Protocol::PiKvm`; shown as "GL.iNet / PiKVM". Default port 443. |
| Architecture | `proto-pikvm` talks kvmd's HTTP API and two WebSockets over our own TLS connections, like `proto-proxmox`. No web view, no WebRTC. |
| Video | `/api/media/ws`, H.264 only. |
| Decoding | Approach A: VideoToolbox called from Rust with BGRA output, copied into the existing `Framebuffer`. The display pipeline is unchanged. |
| Trust | TLS throughout via `halo-tls`. An OS-trusted certificate is accepted silently; otherwise `PinnedCert` and the certificate prompt. |
| Sign-in | An ordinary user name and password credential. `POST /api/auth/login` gives an `auth_token` cookie, used on both WebSockets and `POST /api/auth/logout`'d on close. |
| Input | `/api/ws` binary messages (§12). Absolute pointer only. Halo's own cursor overlay is hidden, because the target's cursor is in the video. |
| Size | Fixed by the target's HDMI output. No "Resize remote to window". |
| Paste | A toolbar action, **Type clipboard** → `POST /api/hid/print`. Only on demand, never automatically. |
| Tests | A fake kvmd over TLS replaying a synthetic clip; VideoToolbox decode tests on the macOS runner; a recording from the user's Comet is checked in by the `capture` example (§12). |
| Delivery | Plans **H1** (Rust) and **H2** (Swift). See §10. |

## 2. Repository layout

```
crates/h264/                 NEW halo-h264
  src/lib.rs                 H264Decoder trait, DecodedFrame, DecodeError
  src/annexb.rs              Annex-B NAL splitting, SPS/PPS tracking, length-prefix conversion
  src/sps.rs                 just enough SPS parsing for width/height and change detection
  src/vt.rs                  VideoToolbox decoder (cfg(target_vendor = "apple"))
  src/stub.rs                test stand-in: solid frames at the SPS size (cfg(test) or non-Apple)
crates/proto-pikvm/          NEW halo-proto-pikvm
  src/tls.rs                 a thin wrapper over halo-tls's open (first open yields CertInfo; later opens must match)
  src/api.rs                 login, logout, keymaps, hid/print
  src/input.rs               HID usage → kvmd key names; pointer remap; event JSON
  src/control.rs             /api/ws: send input, ping, read streamer state
  src/media.rs               /api/media/ws: media event, start, frames, ping, keyframe requests
  src/error.rs
  examples/capture.rs        records a fixture (feature "capture"; never in the app)
crates/pikvm-testserver/     NEW halo-pikvm-testserver: in-process fake kvmd + `test-kvmd` binary
crates/core-model            Protocol::PiKvm, PiKvmSettings, defaults
crates/session               PiKvmDriver
crates/ffi                   open a PiKVM tab; paste; streamer state
app/Halo                     inspector, tab, toolbar, overlay, help
```

## 3. `proto-pikvm`

### 3.1 TLS
As `proto-proxmox::tls`: the first connection records the presented certificate for the trust decision. Every later connection (the two WebSockets, paste, logout) must present the fingerprint already accepted, or it fails as a changed certificate.

### 3.2 API (`hyper` HTTP/1.1 over our TLS stream)
- `login(user, password) -> AuthToken`: `POST /api/auth/login`, form body `user`, `passwd`, `expire=0`. 200 sets the `auth_token` cookie. 401/403 → `Error::BadCredentials`. `AuthToken` zeroizes on drop and never appears in `Debug`.
- `logout(&AuthToken)`: `POST /api/auth/logout`, best effort on close.
- `keymaps(&AuthToken)`: `GET /api/hid/keymaps` → the default keymap name.
- `print(&AuthToken, text)`: `POST /api/hid/print?limit=0`, raw UTF-8 body.
- Every request sends `Cookie: auth_token=…`.

### 3.3 Control WebSocket (`/api/ws?stream=1`; see §13)
- **Outgoing:** `{"event_type": …, "event": …}` text frames:
  - `key` `{key, state}`;
  - `mouse_button` `{button: "left"|"middle"|"right", state}`;
  - `mouse_move` `{to: {x, y}}`;
  - `mouse_wheel` `{delta: {x, y}}`;
  - `ping` `{}` every 5 s.
- **Incoming:** `pong`, and the `streamer` state event. Only `source.online` and the resolution are read. Everything else is ignored.

### 3.4 Media WebSocket (`/api/media/ws`)
1. Read the first text frame, the `media` event. If `video.h264` is absent → `Error::NoH264`.
2. Send `{"event_type":"start","event":{"type":"video","format":"h264"}}`, then the binary keyframe request `[0x01]`.
3. Binary frames: byte 0 = `0x01` (video), byte 1 = key flag, rest = Annex-B access unit. `0xFF` is the ping reply. Other types are ignored.
4. Binary ping `[0x00]` every 5 s.

`media.rs` yields `VideoFrame { key: bool, data: Bytes }` and offers `request_keyframe()`.

### 3.5 Input mapping (`input.rs`)
- **Keys:** HID usage → kvmd key names, which follow the browser's `KeyboardEvent.code`: `KeyA`…`KeyZ`, `Digit0`…`Digit9`, `Enter`, `Escape`, `Backspace`, `Tab`, `Space`, punctuation (`Minus`, `Equal`, `BracketLeft`, …), `F1`…`F24`, navigation, `Numpad*`, and the modifiers (`ControlLeft`, `ShiftLeft`, `AltLeft`, `MetaLeft` and their Right forms). Unknown usages are dropped and logged once.
- **Modifiers:** ⌘ → `MetaLeft`, ⌥ → `AltLeft`, ⌃ → `ControlLeft`, ⇧ → `ShiftLeft`.
- **Pointer:** a framebuffer pixel (x, y) → `remap(x, 0, w−1, −32768, 32767)` and the same for y, as the web UI does. Moves are coalesced to at most 120 per second.
- **Scroll:** one `mouse_wheel` step per 10 points, with the remainder carried, as for VNC.

## 4. `h264`

```rust
pub struct DecodedFrame<'a> { pub width: u32, pub height: u32, pub stride: usize, pub bgra: &'a [u8] }
pub trait H264Decoder: Send {
    /// Decodes one Annex-B access unit, calling `f` with the picture if there is one.
    /// Returns whether a picture was produced.
    fn decode(&mut self, au: &[u8], f: &mut dyn FnMut(DecodedFrame<'_>)) -> Result<bool, DecodeError>;
    fn reset(&mut self);
}
pub fn platform_decoder() -> Box<dyn H264Decoder>;
```

- **`annexb.rs`:** split on `00 00 01` / `00 00 00 01`. Remember the latest SPS and PPS. Convert slices to 4-byte length-prefixed form.
- **`sps.rs`:** parse width and height, with cropping, from the SPS, enough to detect a resolution change before decoding.
- **`vt.rs`:**
  - On a new or changed SPS/PPS, build a `CMVideoFormatDescription` with `CMVideoFormatDescriptionCreateFromH264ParameterSets` and create a `VTDecompressionSession` requesting `kCVPixelFormatType_32BGRA`.
  - Decode each access unit synchronously (`VTDecompressionSessionDecodeFrame` without async flags, then `WaitForAsynchronousFrames`), lock the `CVPixelBuffer`, call `f`, and unlock.
  - Bindings come from `objc2-video-toolbox`, `objc2-core-media` and `objc2-core-video`. Each `unsafe` block carries a `SAFETY` comment.
  - `kVTInvalidSessionErr` (for example after iOS backgrounding) → `DecodeError::SessionLost`. The caller resets and requests a keyframe.
- **`stub.rs`:** the decoder used on Linux and in portable tests. It emits a solid frame at the SPS size for every access unit.

## 5. Model

```rust
pub enum Protocol { Rdp, Ssh, Vnc, ScreenSharing, Proxmox, PiKvm }   // PiKvm default port 443

pub struct PiKvmSettings {
    pub view_only: Inheritable<bool>,
    pub scaling: Inheritable<Scaling>,
}
// Defaults gains (with #[serde(default)], since older records lack it):
pub pikvm: ProtocolDefaults<PiKvmSettings>,
```

- Folders hand down the credential, port, `view_only` and `scaling`. `resolve.rs` gains `resolve_pikvm`, and `EffectiveSettings::PiKvm` carries the result.
- `PinnedCert.protocol` is `Protocol::PiKvm` for these pins.
- **Sync:** an older Halo can't decode a `PiKvm` endpoint. Records holding one (a computer with a PiKVM endpoint, or a folder with non-default PiKVM defaults) are stamped with schema **5** (`SCHEMA_VERSION` becomes 5). Older apps keep them untouched and read-only, as for Proxmox records. Everything else keeps its current stamp.

## 6. Session and FFI

### 6.1 Connecting (`PiKvmDriver::connect`)
1. TLS to host:port; trust decision (OS trust, pinned fingerprint, or the certificate prompt).
2. `login`. `BadCredentials` → the existing credential prompt, then retry.
3. Open the control WebSocket, then the media WebSocket (§3.3, §3.4).
4. Start three tasks:
   - **media reader** → a `bounded-queue` of 4 frames. When it's full: drop until the next key frame and call `request_keyframe()`.
   - **decoder thread:** `platform_decoder()`. On a size change → `Framebuffer::resize`. Each picture → `Framebuffer::write` with one full-frame rect.
   - **control loop:** input from the tab, pings, and streamer state → `SessionEvent::VideoSignal(bool)`.
5. **Decode errors:** skip to the next key frame and request one. Three in a row, or `SessionLost`, → `reset()`.

### 6.2 Loss and reconnect
- No traffic for 15 s on either WebSocket, or either one closing → the existing reconnect loop.
- A reconnect reuses the token. A 401/403 then means log in again with the saved credential, without a prompt unless that also fails.

### 6.3 Paste
`GraphicalSession::type_text(text)`:
1. Fetch the default keymap once per session.
2. Report characters that keymap can't type, so the app can confirm.
3. Call `print`.

Text over 1,024 characters asks first, in the app.

### 6.4 FFI
- Opening a PiKVM tab returns the same `GraphicalSession` as VNC and Proxmox, with a capability set: no cursor overlay, no remote resize, no clipboard sync, `type_text` available.
- `SessionEvent::VideoSignal(bool)` reaches Swift through the existing event stream.

## 7. App

- **Inspector:** "GL.iNet / PiKVM" in the protocol list. Fields: credential, port, view-only, scaling. No resize or clipboard toggles.
- **Tab:** a normal graphical tab. The cursor overlay and "Resize remote to window" are hidden when their capability is absent. Send keys, scaling and view-only work as for VNC.
- **Toolbar:** **Type clipboard** reads the pasteboard and confirms above 1,024 characters or when characters will be skipped (listing them), then calls `type_text`. On iOS the pasteboard is read only on that tap.
- **No signal:** "No video from the computer" over the last frame while `VideoSignal(false)`.
- **Setup help:** a short sheet saying to use the KVM's web login user name and password, append a 2FA code to the password if one is set, and accept the KVM's self-signed certificate on first connect.

## 8. Errors

| Case | Behaviour |
|---|---|
| 401/403 at login | The existing credential prompt |
| Untrusted or changed certificate | The existing certificate prompt or changed-certificate error |
| `media` event without H.264 | "This KVM doesn't offer H.264 video." No retry. |
| WebSocket closed or silent 15 s | The existing reconnect flow |
| `VTDecompressionSessionCreate` fails | "This device can't decode the KVM's video." Logs the OSStatus. No retry. |
| Untypable paste characters | Confirmation listing them |
| Unexpected API response | A protocol error naming the endpoint, the status, and the kvmd version if known |

## 9. Testing

- **`proto-pikvm` unit tests:** frame parsing (key flag, ping reply, unknown types), the `media` event with and without H.264, the login form encoding, the key table, pointer remap at the edges, wheel remainders, and `AuthToken` redaction.
- **`h264`:**
  - `annexb` and `sps` unit tests on the fixture.
  - On the macOS runner: decode the fixture and check frame count, size (1920×1080), and a few pixel samples against values recorded at capture; recover after a dropped key frame and after `reset()`.
- **`pikvm-testserver`:**
  - an in-process fake kvmd over TLS: login (with a wrong-password case), `/api/ws` (records input events, sends `streamer` state), `/api/media/ws` (replays the fixture in a loop, honours keyframe requests), `/api/hid/print` (records text);
  - the `test-kvmd` binary on 127.0.0.1 for UI tests.
- **`session` tests** against the fake, using the stub decoder: connect, bad password, NoH264, input round trip, paste, signal loss and return, reconnect after the server closes, resolution change.
- **Manual checklist** against the user's Comet (10.99.1.149), on Mac and iPhone:
  - first connect with the certificate prompt;
  - typing, ⌘ and ⌥ combinations, Send keys;
  - scroll;
  - paste with ASCII and with non-ASCII characters;
  - HDMI unplug and replug;
  - a resolution change on the target;
  - a network drop and reconnect;
  - iOS background and return.

## 10. Delivery

- **H1 (Rust):**
  1. First, with the user present, record the fixture (a few seconds of `/api/media/ws`, the `media` event, a `streamer` event and the kvmd version) with the `capture` example. The credential comes from `~/.config/halo-spikes/.env` and is never typed into chat or printed.
  2. `h264`.
  3. `proto-pikvm`.
  4. `pikvm-testserver` and `test-kvmd`.
  5. The model, `SCHEMA_VERSION` 5 and storage.
  6. `PiKvmDriver`.
  7. The FFI and the Swift API record.
  8. CI: `h264` decode tests in the macOS job, and `test-kvmd` built and started for UI tests.
- **H2 (Swift):** the inspector, tab capabilities, Type clipboard, the no-signal overlay, setup help, UI tests and the manual checklist.

## 11. Risks

- **Firmware drift.** GL.iNet ships its own kvmd builds. The capture records the kvmd version, and errors name it. The protocol used here (login, `/api/ws`, `/api/media/ws`) is upstream PiKVM API, not GL.iNet-specific.
- **iOS backgrounding** invalidates VideoToolbox sessions. Handled by `SessionLost` → reset + keyframe request (§4).
- **Full-frame copy** of about 8 MB per frame at 1080p60. Expected to be fine on Apple Silicon. If profiling disagrees, the fallback is a zero-copy path that hands `CVPixelBuffer`s to Metal (a second display path in `MetalSessionView`).
- **Key-frame latency.** Connect time includes waiting for the first IDR (the GOP is 30 frames, about 0.5 s at 60 fps). The keyframe request should shorten it, and the fixture capture checks that kvmd honours it on GL.iNet firmware.
- **H.264 profile.** This unit sends Baseline 3.1. VideoToolbox also handles Main and High if another PiKVM sends them.

## 12. Changes made while planning H1

- **Input is binary.** HID input goes to `/api/ws` as the binary messages of kvmd 4.82 (key `[1, state, name]`, button `[2, state, name]`, move `[3, x i16 BE, y i16 BE]`, wheel `[5, 0, dx i8, dy i8]`), and pings are binary `[0]` answered by `[255]`. That is what the Comet's own web UI sends, not the JSON events §3.3 describes (Tasks 3, 5).
- **One wheel message per scroll.** Scrolling sends one wheel message per input with the summed steps. Down is negative, as in kvmd's web UI (Task 3).
- **Paste reuses `InputEvent::Text`.** It goes to `/api/hid/print`; there is no `type_text` writer method. The untypable-character check is local, from kvmd's default en-us keymap (printable ASCII, newline and tab), through `pikvm_untypable_characters`, not a `/api/hid/keymaps` fetch (Tasks 3, 7, 8).
- **Pasted text has a backlog of 8.** Beyond that the notice is "Halo is still typing the previous text." (Task 7).
- **The video queue is the driver's own.** It drops until the next key frame, because `bounded-queue` ends a session on overflow (Task 7).
- **Pointer moves are throttled in the writer.** The PiKVM writer sends at most 120 a second and keeps the last one (Task 7).
- **Key-frame requests are spaced by waiting.** They go out 500 ms apart; a request is delayed, never dropped (Task 7).
- **A picture too large ends the session.** One beyond the framebuffer budget closes it with "This KVM's picture is too large for this device." (Task 7).
- **Certificate trust is shared with Proxmox** in `session/src/trust.rs` (Task 7).
- **`PiKvmCredential` is `VncCredential`,** and `EffectivePiKvm` holds `Resolved` values (Tasks 6, 7).
- **The serde key is `pikvm`.** The schema stamp is per record: a computer with a PiKVM endpoint or a folder with non-default PiKVM defaults is stamped 5, and `node_schema` takes the highest a node needs (Task 6).
- **`GraphicalSession::capabilities()`** tells the app which features a tab has: cursor overlay, remote resize, clipboard sync, type text (Task 8).
- **The decoder tests use synthetic clips,** made with ffmpeg (Baseline 3.1; libx264 writes `42C01F`), not a recording of the user's screen. Task 10 records from the real device (Tasks 1, 9).
- **The test server forces a key frame when video resumes** and reports one resolution per clip (Task 4).
- **The macOS CI job runs the Apple-only Rust tests** (`halo-h264`, `halo-session`, `halo-ffi`, `halo-proto-pikvm`), and builds and starts `test-kvmd` on 127.0.0.1:8443 (Task 9).
- **Fixtures come from a `capture` feature** on `proto-pikvm` (as on `proto-proxmox`): `Kvm::get_raw`, a raw WebSocket reader, `redact_info` and the video recording helper. The example is a thin wrapper over `capture::record`, which `tests/capture.rs` runs against the test server (which answers `GET /api/info` with made-up identifying values). CI builds and tests it. `tests/fixtures.rs` checks whatever the example has recorded and passes when nothing is (Task 9).
- **The TLS open moved into `halo-tls`.** DNS, connect, keepalive, handshake and the fingerprint check are one function shared by `proto-proxmox` and `proto-pikvm`; `proto-pikvm/src/tls.rs` is a thin wrapper. Made during execution (Task 5 review).
- **Captured JSON is redacted by an allowlist.** `info.json`, `media-event.json` and `streamer-event.json` keep only the values at listed paths (versions, the H.264 profile, the picture size, encoder numbers); every other string, number and object key becomes `<redacted>`, so a field nobody listed can't leak. The user still reads all three files before committing (Task 9 review).
- **Pins and insecure acknowledgements are stamped by protocol.** A `PinnedCert` or `InsecureAck` for `Protocol::PiKvm` is stamped with schema 5 and one for `Protocol::Proxmox` with schema 3, so an app that doesn't know the protocol leaves the row alone instead of quarantining it; the other protocols keep the base stamp (2). Unlike §5's "everything else keeps its current stamp" (final review).
- **Liveness is per socket.** Each WebSocket has its own last-heard time and either one silent for 15 s loses the connection, as §6.2 says; the media socket's pongs keep it alive while there is no video. A connect that fails for any reason but a refused token keeps the token for the next attempt (final review).
- **No log and no kvmd version in errors.** `session` has no logging, so §8's "Logs the OSStatus" becomes: the OSStatus stays in `DecodeError::Unsupported`'s text and the user sees only "This device can't decode the KVM's video." The driver doesn't fetch `/api/info`, so protocol errors name the endpoint (and, for HTTP, the status) but not the kvmd version; the `capture` example records the version instead (final review).

## 13. Changes made while recording from the Comet (Task 10)

- **The control socket asks for the stream.** kvmd runs the streamer only while a control socket opened with `stream=1` (its default) is connected, and stops it 10 s after the last one leaves. With `stream=0` the media socket stayed silent unless the KVM's web page was open somewhere, so a Halo session would have shown no picture. `open_control` now opens `/api/ws?stream=1` and the driver keeps it open for the whole session; the capture tool keeps its control socket open until the recording ends. The test server sends video only while such a socket is open, so the old behaviour fails its tests.
- **The key-frame request `[0x01]` has no visible effect on this unit.** kvmd-media neither answers it nor sends an early key frame, and it doesn't harm the stream. The encoder sends a key frame about once a second anyway, and kvmd asks for one when the streamer starts, so the driver's requests only shorten the wait on a PiKVM that honours them.
- **The video is High profile.** The media event advertises `profile_level_id` `42E01F` (Baseline 3.1), but the SPS in the stream says High (`profile_idc` 100). VideoToolbox decodes it; nothing should trust the advertised profile.


## 14. Changes made while planning and building H2

- **The Mac keeps its own pointer** over a KVM tab, and iOS draws none: Halo's overlay is off, because the target's pointer is in the video (Task 2).
- **Tabs follow `capabilities()`.** A tab starts with its protocol's expected set and takes the session's when one opens; without clipboard sync there's no Paste to Remote and the pasteboard is never sent, and without remote resize the view's size is never asked for (Task 2).
- **"Unsupported" closes show the KVM's sentence alone,** such as "This KVM doesn't offer H.264 video." or "This device can't decode the KVM's video.", through `CloseReason.message(…, explainsUnsupported:)` (Task 2).
- **The certificate prompt says "KVM":** "Trust This KVM?", with port 443 left out and its own renewal and name hints (Task 2).
- **Type Clipboard refuses text over 1 MiB** with Paste to Remote's notice. On iOS it's a system paste button, so the pasteboard is read only on that tap and iOS shows no paste prompt; on the Mac it reads the pasteboard when clicked. Long text and skipped characters ask in one alert, whose title names the length when both apply (Task 4).
- **The sign-in help lives in the credential prompt** for KVM tabs, as Proxmox's does, and both use one `SetupHelpView` (Task 5).
- **`test-kvmd` has a log port (8444) and a signal port (8445)** for the iPhone UI test; CI waits for the log port (Tasks 1, 6).
- **The manual checklist** is `docs/superpowers/2026-11-06-pikvm-manual-checklist.md` (Task 7).

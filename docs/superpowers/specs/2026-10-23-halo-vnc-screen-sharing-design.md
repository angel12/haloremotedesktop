# Halo VNC and Screen Sharing — Design

**Status:** Design approved, 2026-10-23
**Parent spec:** `docs/superpowers/specs/2026-10-20-halo-remote-desktop-design.md`. This is the first half of build step 5 ("VNC and Screen Sharing, then RDP, using the Metal pipeline"), and it refines parent §2, §3, §6 and §7.
**Builds on:**
- the SSH milestone (`2026-10-21-halo-ssh-tabs-design.md`, merged at `d4c5e11`): the session layer, the pulled event stream, prompts, reconnects and tabs;
- spikes 2 (ARD sign-in) and 4 (zero-copy Metal) in `docs/superpowers/spikes/`, whose code is archived as tags `archive/spike-ard` and `archive/spike-metal`.

## 1. Goal and scope

The goal is to view and control remote desktops over **VNC** and **Apple Screen Sharing**, in the same tabs as SSH. This milestone also builds the graphical groundwork RDP will reuse:
- a zero-copy framebuffer shared with Metal;
- display modes and local zoom;
- one cross-platform input model;
- clipboard sync.

**In scope**
- The `framebuffer` crate and its C interface (§3).
- The `proto-vnc` crate (§4):
  - RFB 3.8, including Apple's `003.889`;
  - security types 30 (ARD), 2 (VNC password) and 1 (none, after approval);
  - Raw, CopyRect and ZRLE;
  - the Cursor, DesktopSize and ExtendedDesktopSize pseudo-encodings;
  - cut text both ways.
- Session and FFI additions for graphical sessions (§5).
- The `InsecureAck` trust record (§6).
- `MetalSessionView`, display modes, pinch and pan, and live resize (§7).
- The input model:
  - Mac keyboard capture with an escape shortcut;
  - trackpad and direct touch on iOS;
  - extra keys;
  - clipboard (§8).
- Graphical tabs and the session toolbar (§9).
- The `vnc-testserver` crate with its `test-vncd` binary, the tests, and a manual checklist (§11).

**Out of scope:**
- Hextile and Tight/JPEG encodings, so the `quality` setting has no effect until Tight arrives;
- Apple security types 33, 35 and 36 (type 36 would give encrypted Screen Sharing);
- UTF-8 extended clipboard;
- RDP;
- file transfer, audio, and multiple monitors;
- tearing graphical tabs off into their own windows;
- syncing `InsecureAck` records, which are stored ready for `core-sync` as `KnownHost` records are.

**Decisions**

| Topic | Decision |
|---|---|
| Pixel path | Approach A: a Rust-owned, page-aligned BGRA framebuffer, read zero-copy by Metal through a small C interface (`lock` / `unlock` / `ack_epoch` / `release`). Everything else — state, prompts, resize, cursor, clipboard — goes on the existing pulled event stream. |
| Encodings | ZRLE, CopyRect, Raw, plus the Cursor, DesktopSize and ExtendedDesktopSize pseudo-encodings. |
| Screen Sharing sign-in | The connection's "Sign in with" setting picks type 30 (Mac user name and password) or type 2 (VNC password). Halo doesn't guess. |
| Plain VNC sign-in | Type 2. Type 1 (no password) only after a one-time approval per host. |
| Encryption | RFB is cleartext after sign-in. A one-time "isn't encrypted" acknowledgement per server, stored as `InsecureAck`, replaces the host-key check. |
| Touch | Trackpad mode by default (relative cursor); a toolbar toggle switches to direct touch. |
| Live resize | ExtendedDesktopSize when the server supports it and the scaling is Smart sizing; controlled by a new connection setting, **Resize remote to window** (on by default). |
| Clipboard | Text only, Latin-1 per RFB. On iOS, sending to the remote only on an explicit "Paste to remote" or ⌘V. |
| Mac keyboard | All keys go to the remote while the view is focused; pressing ⌃⌥⌘ together releases the keyboard. |
| Tests | An in-process `vnc-testserver` for Rust tests, `test-vncd` on 127.0.0.1:5959 for UI tests, and an offscreen Metal pixel-hash test. |
| Delivery | Plans **D1** (Rust), **D2** (Swift display) and **D3** (Swift input, UI tests, CI). See §12. |

## 2. Repository layout

```
crates/framebuffer/            halo-framebuffer: Framebuffer, damage, raw lock, C interface (#[no_mangle])
crates/proto-vnc/              halo-proto-vnc
  src/handshake.rs             version, security negotiation, ClientInit/ServerInit, SetPixelFormat, SetEncodings
  src/auth.rs                  type 30 (DH + MD5 + AES-128-ECB, num-bigint), type 2 (DES), type 1
  src/decode/{zrle,raw,copyrect}.rs
  src/messages.rs              client and server messages (big-endian)
  src/input.rs                 HID usage → keysym table, text → keysyms, pointer mask, scroll accumulation
  src/client.rs                connection, update loop, writer task, timeouts
crates/vnc-testserver/         in-process RFB server for tests; bin `test-vncd`
crates/core-model, core-store  InsecureAck record; `resize_to_window` setting on VNC and Screen Sharing
crates/session                 GraphicalDriver, new events and commands
crates/ffi                     GraphicalSession object, open_graphical, framebuffer_handle, InputEvent
app/Halo/Graphics/             MetalSessionView, renderer, transforms, gestures, cursor overlay, toolbar
```

## 3. Framebuffer (`framebuffer` crate)

Everything below follows parent §6 "Graphical fast path" and spike 4.

- **Buffer:** one BGRA8 buffer per session.
  - Its base is aligned to `getpagesize()` (16 KB on Apple Silicon).
  - Its length is rounded up to whole pages.
  - The row stride is rounded up to 256 bytes.
- **`Framebuffer`:**
  - `new(w, h)`;
  - `resize(w, h)`, which allocates a new buffer and bumps `epoch`;
  - `write(batch: &[(Rect, &[u8])])` under a brief lock;
  - `copy_rect(src, dst)` for CopyRect;
  - `take_damage(max) -> Vec<Rect>`. Damage merges between ticks, and more than 32 rects collapse to one bounding box.
- **Lock:** a raw lock (a mutex flag plus a condition variable), so it can be unlocked from any thread. A "UI waiting" flag makes writers yield.
- **Epochs:** after a resize, the old allocation stays alive until the UI acknowledges the new epoch.
- **C interface** (`halo_ffi` exports it with `#[no_mangle]`; the header is generated next to the UniFFI header):

```c
typedef struct { uint8_t *ptr; uint32_t width, height, stride; size_t len; uint64_t epoch; } HaloFb;
typedef struct { uint32_t x, y, w, h; } HaloRect;
bool halo_fb_lock(HaloFbHandle *h, HaloFb *out, HaloRect *rects, uint32_t max, uint32_t *n);
void halo_fb_unlock(HaloFbHandle *h);              // any thread
void halo_fb_ack_epoch(HaloFbHandle *h, uint64_t epoch);
void halo_fb_release(HaloFbHandle *h);             // exactly once
```

`GraphicalSession.framebuffer_handle() -> u64` returns an owned pointer, which Swift converts with `OpaquePointer(bitPattern:)` and passes back to `halo_fb_release` exactly once.

## 4. `proto-vnc`

- **Connect:** TCP with a 15 s timeout, then 15 s read/write timeouts during the handshake.
- **Version:** read the server's version and reply `RFB 003.008`, including to Apple's `003.889`.
- **Security, by protocol:**
  - **Screen Sharing:** type 30 or type 2, as the connection's setting says. If the server doesn't offer it, close as `Unsupported("security type")`.
  - **VNC:** type 2 if offered; otherwise type 1 when the host's "no password" approval exists, or after asking for it.
- **Type 30:**
  1. Read the generator (u16), key length (u16), prime and server key. **Read the key length from the wire;** current macOS uses 512 bytes.
  2. Pick a random private key; compute `clientPub = g^a mod p` and `secret = serverPub^a mod p`.
  3. The AES key is `MD5(secret)`, with the secret left-padded to exactly the key length.
  4. Build the credentials block: `user[64] ‖ pass[64]`, each NUL-terminated with random bytes after it.
  5. Send that block encrypted with AES-128-ECB, then `clientPub` left-padded to the key length.
  6. Read SecurityResult; RFB 3.8 adds a reason string on failure.
- **Type 2:** the 16-byte challenge, encrypted with DES using the bit-reversed 8-byte key. Passwords are truncated to 8 bytes; the prompt says so.
- **Setup:**
  - ClientInit with `shared = 1`;
  - ServerInit gives the size and name;
  - SetPixelFormat to 32 bpp BGRX, little-endian;
  - SetEncodings: ZRLE, CopyRect, Raw, Cursor, DesktopSize and ExtendedDesktopSize.
- **Update loop:**
  - Exactly one FramebufferUpdateRequest is outstanding at a time. The first asks for a full update, the rest are incremental.
  - Decoders write into scratch space, then `Framebuffer::write` in batches.
  - ZRLE uses one zlib inflater for the whole session and handles 3-byte CPIXEL.
  - Bell, ServerCutText and SetColourMapEntries are handled. The colour map is ignored, since the client always uses true colour.
- **Writer:** input, cut text and SetDesktopSize go through a writer task, so reading never waits on writing (the same lesson as C1's paste fix).
- **Keepalive:** none needed. A dropped connection shows up as a read error, or after 30 s with no server message while a request is outstanding.

## 5. Session and FFI

- **`GraphicalDriver`** in `halo-session` is the same lifecycle as `Driver`, plus `framebuffer() -> Arc<Framebuffer>`. Reconnects keep the same `Framebuffer`, so its last image stays under the overlay, and ask for a full update afterwards.
- **New events:**
  - `DesktopResized { width, height }`;
  - `Cursor { width, height, hotspot_x, hotspot_y, rgba }`, which is empty to hide the cursor;
  - `Clipboard { text }`.
- **New prompt events:**
  - `InsecurePrompt { prompt_id, host, port, kind: Unencrypted | NoPassword }`, answered with the existing `answer_trust`.
  - `CredentialPrompt` gains `PasswordOnly { max_len: Option<u8> }`, which is `Some(8)` for type 2.
- **New commands:** `input(InputEvent)`, `send_clipboard(text)` and `request_size(w, h)`.
- **`InputEvent`** (UniFFI enum):
  - `Key { usage: u32, down: bool }`, a USB HID usage;
  - `Text { text: String }`;
  - `PointerMove { x: u32, y: u32 }`, in framebuffer pixels;
  - `Button { button: MouseButton, down: bool }`;
  - `Scroll { dx: f32, dy: f32 }`, in points.
- **FFI:**
  - `HaloCore.open_graphical(endpoint_id, width, height) -> GraphicalSession`, for VNC and Screen Sharing endpoints. SSH endpoints are refused with `Invalid`, and `open_ssh` refuses graphical ones.
  - `GraphicalSession` has `next_event()`, `answer_trust`, `answer_credential`, `reconnect`, `close`, `input`, `send_clipboard`, `request_size` and `framebuffer_handle() -> u64`.

## 6. Trust: `InsecureAck`

- **Record:** `InsecureAck { id, host, port, protocol, kind: Unencrypted | NoPassword, added_at_ms }`. It's encrypted and stored like `KnownHost`, with one record per `(host, port, kind)`.
- **Unencrypted:** asked before sign-in the first time Halo connects to a host and port over VNC or Screen Sharing.
  - It reads: "This connection isn't encrypted. Your password is protected (Screen Sharing), but the screen and keyboard aren't. Use it on trusted networks or through a VPN." (For VNC, the second sentence starts "The screen, keyboard and password aren't".)
  - The choices are **Continue** (stored) and **Cancel**.
- **NoPassword:** asked when a VNC server offers only type 1: "This VNC server doesn't ask for a password." The choices are **Connect** (stored) and **Cancel**.
- **Locked vault:** works as for SSH. A reconnect while locked uses the acknowledgement already accepted in this session.

## 7. Display

- **`MetalSessionView`** (an `MTKView` with `isPaused`, driven by a display link) is one long-lived view per graphical tab, owned by the tab like `TerminalController`. Each tick:
  1. `halo_fb_lock` and take the damage.
  2. Blit the damaged rects from the `bytesNoCopy` shared `MTLBuffer` into a `.private` texture, in the upload's own command buffer.
  3. `halo_fb_unlock` in that buffer's completion handler.
  4. In a second command buffer, draw the texture with the current transform, plus the cursor overlay.
- **Epoch change:** re-wrap the buffer, recreate the texture, blit the full frame, then `halo_fb_ack_epoch`.
- **Never** hold the lock while waiting for a drawable.
- **Closing:** stop the display link, wait for in-flight command buffers, `halo_fb_release`, then `close()`.
- **Display modes** use the existing `scaling` setting:
  - **Smart sizing** (default): aspect-fit with letterboxing.
  - **Actual size:** 1:1 in pixels. On Mac, scroll bars and trackpad panning; on iOS, two-finger panning.
  - **Pinch-to-zoom** (iOS) changes only the local transform. A two-finger double-tap resets it.
  - The toolbar switches modes and offers **Save as connection default**.
- **Live resize:**
  - The new boolean setting `resize_to_window` is added to VNC and Screen Sharing, built-in default `true`.
  - With Smart sizing and a server that supports ExtendedDesktopSize, the view's size in pixels is requested 500 ms after the last layout change, and on rotation.
  - A refusal or no support leaves the size as it is, and Smart sizing scales.
- **Cursor:** a server cursor shape is drawn as an overlay at the local pointer position, so it moves with no network round trip.
  - In trackpad mode the overlay is the trackpad cursor.
  - With no server cursor, a default arrow is shown.
- **Memory (iOS):** warn above 6 graphical tabs. On a low-memory warning, background graphical tabs drop their texture; Rust's buffer stays, and the full frame is uploaded again when the tab is shown.

## 8. Input and clipboard

**Mapping in Rust** (`proto-vnc::input`):
- **Keys:** HID usage → X11 keysym. The table covers letters, digits, punctuation, F1–F24, navigation, the keypad and the modifiers.
- **Text:** a character in Latin-1 is its own keysym; others are `0x01000000 | codepoint`. Shift is added only for software-keyboard text that needs it.
- **Modifiers:** ⌘ → Super_L, ⌥ → Alt_L, ⌃ → Control_L, ⇧ → Shift_L. Apple's server maps Super back to Command.
- **Pointer:** move and button events become PointerEvent with a button mask. Moves are coalesced to at most 120 per second.
- **Scroll:** one press-release on button 4/5 (vertical) or 6/7 (horizontal) per 10 points, with the remainder carried forward.

**Mac:**
- While the session view is first responder, every key event, including ⌘Q, ⌘W and ⌘Tab (via an event tap on the view's window), goes to the remote.
- Pressing **⌃⌥⌘ together and releasing them** returns keyboard control to Halo. A hint at the top of the view says so for 3 s whenever capture starts.
- The **Send keys** toolbar menu has ⌘Q, ⌘Tab, ⌃⌥Delete, ⌘Space and F1–F12.

**iOS touch:**
- **Trackpad mode** (default):
  - One-finger drag moves the cursor relatively, with acceleration; the view pans when the cursor nears an edge while zoomed.
  - Tap: left click. Two-finger tap: right click.
  - Long press then drag: left drag.
  - Two-finger drag: scroll. Pinch: zoom.
- **Direct touch:** a tap clicks where you touch; long press then drag drags; two-finger gestures are as in trackpad mode.
- **Hardware keyboard and trackpad:** keys map as on the Mac. The pointer is locked while the session is full screen.
- **Extra keys row:** gains ⌘/Win and ⌥, and sends `Key` events for graphical tabs. The toolbar has a keyboard button.

**Clipboard** (the existing per-connection `clipboard` setting, on by default; sends nothing when off):
- **Remote to local:** ServerCutText goes on the pasteboard. On iOS only while the tab is in front; on the Mac always.
- **Local to remote:**
  - On the Mac, sent when the tab gains focus and whenever the pasteboard changes while it has focus.
  - On iOS, sent only through **Paste to remote** (toolbar) or ⌘V on a hardware keyboard, so the system paste prompt only appears when the user asks.
- **Encoding:** Latin-1; other characters become `?`.

**View-only** (VNC setting): no input or clipboard is sent, and the toolbar shows a lock.

## 9. Tabs and toolbar

- **Tabs:** graphical tabs reuse `SessionStore`, `SessionTab`, the tab bar and iPhone strip, overlays, prompt sheets, persistence, close confirmation and Notice banners from the SSH milestone.
  - A tab holds either a `TerminalController` or a `MetalSessionView`.
  - Titles read "db01 · VNC" or "db01 · Screen Sharing".
  - `SessionStore.canConnect` becomes true for VNC and Screen Sharing.
- **Session toolbar:** a floating, draggable bar on iPhone; on Mac and iPad it's in the window toolbar. It has:
  - display mode;
  - Send keys;
  - Paste to remote;
  - keyboard (iOS);
  - trackpad/touch (iOS);
  - full screen;
  - a view-only indicator.
- **Screen Sharing badge:** Screen Sharing tabs show a small "Not encrypted" badge in the tab tooltip, and in the iPhone chip's context menu header.

## 10. Errors

The `CloseReason` cases are reused:
- **Sign-in failure:** `AuthFailed`, carrying the server's reason (Apple sends text such as "too many viewers"). It's shown when short and printable, as "Sign-in to db01 failed: …".
- **Missing support:** `Unsupported("security type")` and `Unsupported("encoding …")`.
- **Clean server close:** `RemoteClosed`.
- **Malformed data:** `Internal`, not retried.
- **Network errors:** classified and retried as for SSH.

## 11. Testing

**Rust (Linux CI):**
- **`framebuffer`:**
  - alignment and length on 4 KB and 16 KB pages, and stride rounding;
  - damage merging and the collapse past 32 rects;
  - lock and unlock across threads;
  - epochs kept until acknowledged;
  - the C interface, through an FFI-shaped test.
- **`proto-vnc`:**
  - type 30 known-answer vectors from a fixed key, prime and server key, through to the AES key, ciphertext and padded public key, including at 4096 bits;
  - DES for type 2;
  - ZRLE on hand-built streams: raw, solid, packed palette, plain RLE, palette RLE, 3-byte CPIXEL, and the zlib stream across rectangles;
  - CopyRect overlaps, and Raw;
  - the keysym table, text to keysyms, scroll accumulation and move coalescing.
- **`vnc-testserver`** (in-process, scriptable):
  - versions `003.008` and `003.889`;
  - types 30 (fixed test user, real DH), 2 and 1;
  - a fixed test pattern as ZRLE, Raw and CopyRect;
  - ExtendedDesktopSize, server cut text, a cursor shape, and a "drop the connection" switch;
  - a log of keysyms, pointer events and client cut text.

  It ships the `test-vncd` binary on 127.0.0.1:5959 (not 5900, where a Mac's own Screen Sharing listens), with Screen Sharing user `halo` and password `halo-test`, and VNC password `halotest`.
- **End to end:**
  - the handshake per type;
  - the first frame matching by pixel hash;
  - resize bumping the epoch;
  - clipboard both ways;
  - input arriving as the expected keysyms and masks;
  - reconnect after a drop;
  - `InsecureAck` asked once, then stored;
  - one re-prompt after rejected credentials.

**App:**
- **Unit tests:**
  - transforms for Smart sizing, Actual size and zoom;
  - trackpad acceleration and edge panning;
  - sticky modifiers turning into `Key` events;
  - the clipboard rules;
  - graphical tabs in `SessionStore`: open, restore and close.
- **Offscreen Metal test (macOS):** render `MetalSessionView` against a live test session, read the texture back, and compare a pixel hash with the test pattern, including after a resize.
- **UI tests (iPhone and Mac, against `test-vncd`):**
  - Screen Sharing sign-in with Save;
  - the "isn't encrypted" prompt asked once only;
  - switching display mode;
  - Paste to remote showing in the server log;
  - an SSH tab and a graphical tab side by side;
  - tabs restored after relaunch.
- **CI:** the `apple` job starts `test-vncd` next to `test-sshd`.

**Manual checklist** (the user's Mac with Screen Sharing, and Linux VNC):
- both sign-in types;
- 60 fps full-screen video on the Mac, and 1080p on iPhone, with CPU measured in Instruments;
- live resize against a server with ExtendedDesktopSize and one without;
- the ⌃⌥⌘ escape;
- ⌘C and ⌘V on the remote Mac;
- trackpad and direct touch on iPhone and iPad, and an iPad with a hardware keyboard and trackpad;
- clipboard both ways, and view-only;
- Wi-Fi to cellular reconnect;
- low memory with 6 or more tabs.

## 12. Delivery

- **D1 (Rust):**
  - `framebuffer` and its C interface;
  - `proto-vnc`;
  - `vnc-testserver` and `test-vncd`;
  - the `InsecureAck` record and the `resize_to_window` setting;
  - session `GraphicalDriver`, events and commands;
  - the FFI `GraphicalSession`, `open_graphical` and `InputEvent`;
  - building `test-vncd` in CI.
- **D2 (Swift display):**
  - `MetalSessionView` and the renderer;
  - epoch handling and the cursor overlay;
  - display modes, zoom and live resize;
  - graphical tabs in `SessionStore` and the views;
  - the toolbar shell;
  - the Metal pixel test.
- **D3 (Swift input):**
  - Mac keyboard capture and escape;
  - iOS trackpad and direct touch;
  - the extra keys additions and Send keys;
  - clipboard;
  - UI tests, CI starting `test-vncd`, and the manual checklist.

Each plan is written from code that has already been drafted and verified, then replayed task by task, as C1 and C2 were.

## 13. Changes made while planning D1

- **No `GraphicalDriver`.** `VncDriver::new(env, fb)` takes the session's `Arc<Framebuffer>`, and the FFI keeps the same `Arc` for `framebuffer_handle`. The `Driver` trait is unchanged: `Writer` gains default no-op `input`, `send_clipboard` and `request_size`, and `ReadEvent::Event` passes graphical events through to the UI.
- **No initial size.** `open_graphical(endpoint_id)` takes no width or height. The framebuffer starts at 1×1 and takes the server's size at sign-in, and `DesktopResized` is the first event after `Connected`. The app then calls `request_size`. The session asks again after each reconnect, and the client holds a size asked for before the server has shown ExtendedDesktopSize support, sending it once support appears.
- **TCP keepalive instead of a 30 s silence timeout.** An idle desktop legitimately sends nothing while a request is outstanding, so a dead connection is found by TCP keepalive (30 s idle, then 3 probes 10 s apart).
- **Pointer coalescing moves to the app (D2).** Rust sends every `PointerMove` it gets; the app limits moves to 120 per second.
- **Framebuffer API.** `write(|pixels| …)` with `put_bgrx`, `fill` and `copy_rect` replaces `write(batch)` and `copy_rect(src, dst)`. `lock(max)` returns the damage, replacing `take_damage`. There's no "UI waiting" flag, because each write holds the lock for one rectangle only.
- **The C interface lives in `ffi`** (`crates/ffi/src/fb.rs`, header `crates/ffi/include/halo_fb.h`, added to the XCFramework's module map), so the `framebuffer` crate stays free of FFI concerns.
- **`proto-vnc` layout.** The decoders are in one `decode.rs`, the handshake is in `client.rs`, and errors are in `error.rs`.
- **Sign-in retries reconnect.** A VNC server closes the connection after a failed sign-in, so every retry opens a new connection, and no socket is held open while a prompt waits for the user.
- **Declining an insecure prompt** closes with `TrustRejected`, as declining a host key does.
- **View-only is enforced in Rust:** input and clipboard are dropped before they reach the writer. Screen Sharing has no view-only setting in the model, so it's VNC only.
- **A saved VNC password** becomes a password credential named "Password for <address>" with an empty user name.
- **`AuthFailed` doesn't carry the server's reason yet.** It moves to D2, with the UI that shows it.
- **A clean server EOF counts as `Lost`.** RFB can't tell it apart from a dropped connection, so the session reconnects.
- **Shift for software-keyboard text** (§8) isn't added yet; it comes in D3.
- **Hardening limits.** The ARD key is at most 1024 bytes, and its Diffie-Hellman values are checked. The desktop is at most 16384 pixels per side. Cursors over 256 pixels per side are read and ignored. ZRLE inflation is bounded by the rectangle's worst case. Clipboard text from the server over 8 MiB is read and dropped. A type-2 (VNC) password comes only from the endpoint's own credential, never an inherited one. Passwords saved from a graphical session stay on the endpoint. Malformed data mid-session closes the session (`Internal`) instead of reconnecting.

## 14. Changes made while planning D2

- **`AuthFailed` carries the server's message, and so does the re-prompt.** `CloseReason::AuthFailed { message }` and a new `message` on `CredentialPrompt` keep the server's reason when it's one short, printable line (at most 120 characters). A VNC server closes the connection after a failed sign-in, so the reason usually shows on the re-prompt ("The server said …"). A reconnect that fails closes with "Sign-in to db01 failed: …".
- **Approvals and typed passwords belong to one server.** The VNC driver keys them by host and port, so editing a connection's address never carries them to another server. A saved password is read afresh for every attempt; only a typed one is kept for reconnects.
- **View-only never resizes the remote:** `request_size` is dropped like input.
- **`InsecureAck` stays keyed by host, port and kind.** The protocol isn't part of the key: Screen Sharing and VNC on one host and port are the same server.
- **A pixel thread per connection.** ZRLE inflation, framebuffer writes and the resize allocation run on a dedicated thread (`halo-vnc-pixels`), fed through a queue four items deep, instead of on the shared session runtime. The reader checks each rectangle against the size the queued work will leave, and the next update request (and the `Resized` event) waits until the update is drawn. `Authed::start` no longer resizes the framebuffer before it returns.
- **Mac pointer input comes with D2:** moves (at most 120 a second), buttons and scrolling, because the cursor overlay follows the local pointer. Keyboard capture, iOS touch and clipboard stay in D3.
- **Actual size on the Mac pans with ⌥-scroll** (plain scrolling goes to the remote), with no scroll bars. On iOS, two fingers pan and a pinch zooms in both modes; D3 makes a two-finger drag scroll the remote in trackpad mode.
- **The cursor overlay on the Mac** draws the server's shape and hides the system cursor; until the server sends a shape, the system arrow shows. iOS draws a built-in arrow, used from D3's trackpad mode. Hotspots are clamped inside the shape.
- **The Simulator copies frames.** Its Metal can't wrap memory it didn't allocate (`makeBuffer(bytesNoCopy:)` traps there), so in the Simulator the renderer copies damaged rows into a Metal buffer before the blit. Devices and Macs read Rust's memory directly, as §7 says.
- **Shaders compile at run time** (`makeLibrary(source:)`), so neither Xcode nor CI needs the separately downloaded Metal toolchain.
- **Live resize asks for the drawable's size in pixels:** at once after a session's first `DesktopResized`, and 500 ms after the last layout change (rotation included). It never asks for the same size twice in a row, and only with Smart sizing, `resize_to_window` and not view-only.
- **Full screen:** the Mac uses window full screen. On iPhone and iPad the selected remote screen fills the window (the tab strip or tab bar, sidebar, inspector and status bar hide), and full screen ends when a terminal tab is selected.
- **The toolbar shell** has the display mode (with Save as Connection Default), full screen and the view-only lock. Send keys, Paste to remote, the keyboard button and the trackpad/touch toggle arrive with D3.
- **The Metal pixel test** runs offscreen against a Swift framebuffer laid out like Rust's, so it needs no server. An end-to-end test against `test-vncd` (first frame and after a resize) skips when the server isn't running; CI starts `test-vncd` in D3.
- **`test-vncd` listens on 5959, not 5900,** so a Mac with Screen Sharing turned on (a CI runner, say) never answers the live test in its place.
- **Low memory on iOS:** background graphical tabs drop their textures on a memory warning, and opening a seventh graphical tab shows a notice.
- **"Save password"** labels the save toggle of a password-only (VNC) prompt, which saves on the connection, not the computer.
- **The Swift API record** no longer has line numbers, and now includes `authFailed` and `credentialPrompt`.
- **The pixel queue is bounded by bytes as well as items.** The reader takes a share of a 64 MiB budget before it allocates a rectangle's pixels or a ZRLE body, and the pixel thread gives it back once the rectangle is drawn. A rectangle bigger than the budget waits for an empty queue, so a hostile server can't make Halo hold more than about one large rectangle beyond the budget.
- **⌥-scroll pans only when there's something to pan** (Actual size, or zoomed in). Otherwise it goes to the remote as an ordinary scroll.

## 15. Changes made while planning D3

- **⌘Tab stays with macOS.** Halo is sandboxed, and a sandboxed app can't install the event tap that would take ⌘Tab, so it switches apps as usual and Send Keys has it. Every other key, ⌘Q, ⌘W and ⌘H included, reaches the remote through a local event monitor, which sees keys before the menus do.
- **When keys go to the remote:** only while the screen is connected, has the keyboard and isn't view-only, so ⌘W still closes a tab that isn't connected. Losing the keyboard (another window or app, or ⌃⌥⌘) lets go of every key still held on the remote. ⌃⌥⌘ with another key (⌃⌥⌘Q, say) is a shortcut for the remote, not the escape.
- **iOS hardware keyboards** get the keyboard when a connected screen comes to the front; the software keyboard waits for the toolbar's keyboard button. ⌘V on a hardware keyboard sends the pasteboard, then ⌘V.
- **Fingers on iOS:** two fingers scroll the remote in both touch modes, replacing D2's two-finger panning. Trackpad mode pans a zoomed or actual-size desktop when the cursor nears an edge; direct touch pans it with one finger. The trackpad cursor starts in the middle of the screen.
- **iPad trackpads and mice** move the pointer and scroll the remote; their clicks arrive as touches, so they follow the touch mode. Locking the pointer in full screen is left for later: SwiftUI has no way to ask for it.
- **The extra keys row for screens** has Esc, ⌃, ⌥, ⌘, Tab and the arrows, with the terminal row's second page. It leaves out `| ~ / -`, which the software keyboard types, so it fits an iPhone.
- **Paste to Remote is the system paste button**, so iOS reads the pasteboard without asking; its label is the system's. It's hidden when the connection's clipboard setting is off, and that setting also keeps the remote's text off the pasteboard.
- **Control characters in typed text:** Escape and Delete type those keys; other control characters are dropped instead of becoming Unicode keysyms. Shift is held around capitals and the shifted symbols of a US keyboard.
- **`test-vncd` has a log port** (5960, the next one up), which reports the keys, pointer events and clipboard text it received, so UI tests can check what reached the server.
- **UI tests run on iPhone only,** as the SSH ones do: the Mac and iPad layout has no UI tests yet, and CI doesn't run Mac UI tests. The Mac's keyboard capture is covered by unit tests and the manual checklist (`docs/superpowers/2026-10-27-vnc-manual-checklist.md`).
- **Letting go of keys, and ⌘V, while executing D3:** iOS also lets go of every key held on the remote when the app resigns active, and takes the keyboard back when it becomes active again; the Mac does the same when the screen's view leaves its window. ⌘V on a hardware keyboard does nothing unless keys are going to the remote, and reads the pasteboard only when the connection's clipboard setting is on.
- **iPad hardware keyboards and Halo's shortcuts:** Halo's own keyboard shortcuts (⌘W, ⌘N, ⌃Tab, ⌘1–9, ⌘+, ⌘−, ⌘0 and ⌘↩) stay with Halo on iPad even while a screen has the keyboard, because UIKit matches them before the screen sees the keys; every other key goes to the remote. Handing them to the remote while a screen has the keyboard is a follow-up.

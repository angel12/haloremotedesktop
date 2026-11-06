# Halo Screen Sharing Clipboard — Design

**Status:** Design approved, 2026-11-04
**Parent spec:** `docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md`. This refines its §4 (`proto-vnc`), §8 (input and clipboard) and §11 (testing) for Screen Sharing connections that sign in as a Mac user.
**Evidence:** the `clipboard_probe` example (`crates/proto-vnc/examples/clipboard_probe/`, commits `bf64dff`, `b7aa75a`, `3a9c06e`), run against a Mac mini on macOS 26 on 2026-11-04.
**Protocol source:** remotex's measured write-up of Apple's revision (`github.com/andrewtheguy/remotex`, `docs/apple-vnc-889.md`, MIT, © 2026 Andrew Chen). Code drawn from it credits it.

## 1. Problem

Copy and paste between Halo and a Mac over Screen Sharing does nothing in either direction.

Halo answers every server as RFB 3.8 and moves the clipboard with ClientCutText and ServerCutText. A Mac ignores both on 3.8. The probe confirmed this:
- No ServerCutText arrived in plain, Extended Clipboard or Apple-encoding runs.
- Text Halo sent never reached the Mac's pasteboard (Paste stayed greyed out).

A Mac shares its pasteboard only with a viewer that speaks Apple's revision, `RFB 003.889`, and switches it on. With the probe's `--apple889` mode, text went both ways:
- **Halo to the Mac:** the marker and a typed line pasted on the Mac.
- **The Mac to Halo:** text copied on the Mac arrived as `public.utf8-plain-text`.

## 2. Goal and scope

Clipboard sync works both ways for Screen Sharing connections that sign in with a Mac user name and password. Nothing changes in Halo's interface or in the Swift app.

**In scope**
- `proto-vnc` speaks `003.889` for those connections: the handshake, the extended ServerInit, the clipboard switch-on, and the pasteboard messages (§3–§5).
- The input that differs on that revision: mouse buttons, Alt, and scrolling (§6).
- The other server messages the revision sends (§7).
- The shared `apple` module, test-server support, tests, and the manual checklist (§8–§9).

**Out of scope**
- **Screen Sharing signed in with the VNC password** (type 2). It stays on 3.8, without the clipboard; the probe proved only type 30.
- **Apple's encrypted record layer.** The session stays cleartext after sign-in, as it is today, and as Apple's own viewer does by default. Halo's existing approval for an unencrypted connection still applies.
- **Apple's screen encodings and metadata rectangles.** Halo's encoding list is unchanged. On `003.889` the Mac sent only cursor and ZRLE rectangles to that list.
- **AutoFrameBufferUpdate, virtual displays, and High Performance mode.**
- **Clipboard formats other than plain text, and promised formats.**

## 3. When Apple's revision is used

`ConnectParams` gains `apple: bool`. When it is set and the server's greeting is `RFB 003.889`, the client replies `RFB 003.889\n`. In every other case the client replies `RFB 003.008\n`, as it does now:
- the flag is clear;
- or the server announced 3.8, or any version other than 3.889.

The session layer (`crates/session/src/vnc.rs`) sets the flag when the target uses ARD sign-in (`uses_ard()`: Screen Sharing with `VncSignIn::MacUser`). Plain VNC, Screen Sharing with the VNC password, and Proxmox consoles (`connect_stream`) never set it.

The Mac's greeting decides the revision before the security types arrive. Halo picks the reply from the target's sign-in method, so a type-30 target always pairs with `003.889` on a Mac that announces it.

A Mac that announces 3.8 gets a 3.8 session with no clipboard and no error.

## 4. Handshake on 003.889 (`client.rs`)

1. **Version and sign-in.** Type 30 sign-in is unchanged.
2. **SecurityResult.** On 003.889 a refusal is the non-zero result word alone, with no reason string. The client maps it to `VncError::AuthFailed` with an empty reason and reads nothing more. The existing sign-in failure handling applies: a re-prompt, or a closed tab on reconnect. The Mac refuses the same way for a wrong password and for a user without Screen Sharing access.
3. **ClientInit** is `0x81`: shared, plus Apple's extended ServerInit.
4. **ServerInit.** The width, height and pixel format are standard. The name field holds:
   - a `u16` 0 and a `u32` of flags;
   - a 16-byte bitmap of the client message types the Mac accepts (type `t` is bit `7 − t % 8` of byte `t / 8`);
   - then the UTF-8 name.

   `Authed` keeps the name and the accepted-message set.
5. **The clipboard switch-on.** When the Mac accepts all three messages, `Authed::start` sends them first, in this order, ahead of SetPixelFormat, SetEncodings and the first update request:
   - **ViewerInfo** (`0x21`): 66 bytes, as the probe sends them.
   - **SetMode(control)**: `0a 00 00 01`.
   - **AutoPasteboard(start)**: `15 00 00 01 00 00 00 00`.

   If any of the three is not accepted, none is sent and the session runs without the clipboard.

`Authed` exposes whether Apple's revision is active (`apple()`), whether the clipboard is on, and whether the Mac accepts the scroll message `0x17`. Reconnect runs the whole handshake again.

## 5. Clipboard (`apple.rs`, reader and writer)

**Wire format** (from the write-up, confirmed by the probe):
- **MiscStatus** (`0x14`, server to client): `14 00 00 04 00 01` and a `u16` command.
- **Fetch** (`0x0b`): eight bytes. Bytes 4–7 are an id the Mac echoes back.
- **Pasteboard** (`0x1f`, both directions): a 16-byte header, then a zlib stream with one sync flush.
  - The header is `1f 00`, the promises bit, a pad byte, the id, then the `u32` uncompressed size and the `u32` compressed size.
- **Archive**, inside the zlib stream: a run of items.
  - Each item is a `u32` flavor count, then that many flavors.
  - Each flavor is a counted name, a reserved `u32`, a `u32` count of counted key/value tags, then counted data.
  - All counts are big-endian `u32`.

**The Mac to Halo**
1. MiscStatus command 2 (pasteboard changed): the reader asks the writer to send a fetch, with an id from a counter.
2. The Mac's `0x1f` reply.
   - **Too large:** a compressed size over `MAX_BODY` (64 MiB), or an uncompressed size over 100 MiB (Apple's cap), is skipped unread, and the session continues.
   - **Otherwise:** the reader reads the compressed bytes and unpacks them on a blocking thread (`spawn_blocking`). The reader waits for that, so the async runtime never inflates. Inflation stops at the declared uncompressed size.
3. The reader takes the first item's `public.utf8-plain-text` flavor and sends it as the existing `VncEvent::ClipboardText`.
   - Text over `MAX_CUT_TEXT` (8 MiB) is dropped, as today.
   - A pasteboard with no text flavor (an image, for instance) sends nothing.
   - An archive that fails to inflate or parse is dropped, and the session continues. The parent spec closes the session on malformed data mid-session. This departs from it because the message's length is known before its contents are read, so the stream stays in step.

**Halo to the Mac.** On Apple's revision, `VncWriter::cut_text`:
- builds a one-item archive with one `public.utf8-plain-text` flavor;
- compresses it with a sync flush;
- sends it as `0x1f` with the promises bit clear.

Empty text sends an item with no flavors, which clears the Mac's pasteboard. Text over `MAX_CUT_TEXT` is not sent. On 3.8, `cut_text` still sends Latin-1 ClientCutText.

**Text encoding.** UTF-8 both ways on Apple's revision. Non-Latin-1 text, emoji included, survives the trip.

**The echo.** The Mac reports Halo's own paste as a pasteboard change, and the fetch returns the same text. The writer records the last text it sent in state it shares with the reader. When the next fetched text equals it, the reader drops that text and clears the record. A later copy of the same text on the Mac still comes through. (Without this, the Swift side's `remoteChangeCount` would still stop a loop, but Halo would rewrite the local pasteboard needlessly.)

**Not handled**
- **MiscStatus 3** (data needed for a promised flavor). Halo never promises, so it is ignored.
- **Polling during a fetch.** Halo keeps one update request outstanding, so a fetch reply waits behind at most one update. The probe saw replies within 15 ms, so polling is not paused.

**The Swift app is unchanged.** `ClipboardSync` already sends the Mac's pasteboard on change and writes remote text when it arrives.

## 6. Input on Apple's revision (`VncWriter`)

The conversion lives in the writer, so `VncSessionWriter` keeps calling the same methods.

- **Mouse buttons.** On 3.888 and 3.889 the Mac reads the mask as macOS button numbers, so RFB's middle (bit 1) and right (bit 2) arrive swapped. `pointer` swaps those two bits. The Back and Forward bits are passed through unchanged; they are on the manual checklist because the write-up doesn't cover them.
- **Keys.** The Mac maps Alt and Super to Command, and Meta to Option. So `key` sends Alt_L/Alt_R (`0xffe9`/`0xffea`) as Meta_L/Meta_R (`0xffe7`/`0xffe8`). Super (⌘) is unchanged, and so are text keysyms.
- **Scrolling.** A new method, `VncWriter::scroll(buttons, x, y, dx, dy)`, replaces the session's loop over `ScrollAccumulator`. Halo's deltas are in points, with positive `dy` meaning down.
  - **On Apple's revision, when the Mac accepts `0x17`:** the writer sends Apple's 58-byte scroll-wheel event, kind 11.
    - The point deltas are the distance, negated, because up and left are positive on the Mac.
    - The line deltas are a tenth of it, in both the `i16` and the 16.16 fields.
    - The flags are 2 (continuous). Phases and the scroll count are 0.
    - The pointer's position is included.
    - Non-finite deltas are ignored. Each delta is clamped as `ScrollAccumulator` clamps it.
  - **Otherwise:** the writer uses wheel clicks from a `ScrollAccumulator` it now owns, exactly as the session does today, so plain VNC is unchanged.

## 7. Other server messages

- **MiscStatus.** Every command is read in full. Only command 2 is acted on; the rest are ignored. That includes the heartbeat (4), pointer hidden or shown (11, 12), displays asleep or awake (5, 6), and the user session changing (17).
- **Session ended on the Mac.** When the Mac's user ends the session (command 1), the Mac then closes the connection, and Halo handles the close as it does today.
- **Unknown messages.** Server message types the client doesn't know still end the session with a protocol error, as they do now.
- **On 3.8.** MiscStatus and `0x1f` are unknown there, so they stay errors on a 3.8 connection.

## 8. Code layout

- **New `crates/proto-vnc/src/apple.rs`:** the revision's constants, ServerInit name-field parsing, the message builders (ViewerInfo, SetMode, AutoPasteboard, Fetch, scroll-wheel), and the archive codec (build, deflate, inflate, parse). They move out of the probe's `apple.rs`, which keeps only its sign-in and logging helpers.
- **`client.rs`:**
  - `ConnectParams::apple` and the version reply;
  - the 003.889 SecurityResult, ClientInit and ServerInit;
  - the switch-on messages in `start`;
  - MiscStatus and `0x1f` in `read_message`;
  - the fetch and echo state shared between reader and writer;
  - input conversion and `scroll` in `VncWriter`.
- **`crates/session/src/vnc.rs`:** sets `apple` from `uses_ard()`, and calls `scroll` instead of its own accumulator loop.
- **The probe** imports the shared module from the crate and keeps its CLI.

## 9. Testing

- **Unit tests (`apple.rs`):**
  - the probe's existing tests, moved: message shapes, archive round trips, the empty-text clear, multi-item archives with tags and promises, and the ServerInit name field;
  - new tests for the scroll-wheel bytes, including sign and fixed point, the button swap, and Alt to Meta.
- **Client tests:**
  - the version reply for each combination of flag and greeting;
  - a reason-less refusal;
  - an oversized archive is skipped and the session continues;
  - a malformed archive is dropped and the session continues;
  - the echo is dropped once, and the same text later passes.
- **Test server (`crates/vnc-testserver`).** It already announces `003.889` on request. New Apple behaviour:
  - accepts the `003.889` reply;
  - sends the extended ServerInit with an accepted-message set;
  - logs ViewerInfo, SetMode and AutoPasteboard;
  - on `send_clipboard`, sends MiscStatus 2 and answers the fetch with an archive;
  - logs received `0x1f` text and `0x17` scrolls;
  - sends heartbeats.
- **Session tests (`crates/session/tests/vnc.rs`):**
  - **Mac user connections:** a Screen Sharing connection with a Mac user against the Apple test server carries the clipboard both ways, with emoji, drops the echo, swaps right-click, sends Alt as Meta, and scrolls with `0x17`.
  - **VNC-password connections:** a Screen Sharing connection with the VNC password still replies 3.8.
- **Manual checklist (Halo against a real Mac):**
  - copy and paste both ways, including emoji and multi-line text;
  - right-click and middle-click;
  - Back and Forward buttons;
  - Option and Command shortcuts;
  - trackpad scrolling vertically and horizontally;
  - a reconnect keeps the clipboard working;
  - a session of at least 30 minutes that goes through display sleep and wake, a screen lock and unlock, and fast user switching, and stays connected with the clipboard working;
  - a wrong password gives the usual sign-in error.

## 10. Changes made while planning

- **The clipboard needs five accepted messages, not three.** `AppleFeatures::clipboard` is set only when the Mac's ServerInit accepts ViewerInfo, SetMode, AutoPasteboard, the fetch (`0x0b`) and the pasteboard message (`0x1f`). Without all five, nothing pasteboard-related is sent. `cut_text` then sends nothing, because a Mac ignores ClientCutText too.
- **Names.** The revision's features are `AppleFeatures { clipboard, scroll }`, from `Authed::apple()`. The name field is `apple::NameField`. The input helpers are `apple::pointer_mask`, `apple::keysym` and `apple::scroll_wheel`.
- **The probe signs in through the client.** `--apple889` sets `ConnectParams::apple` and uses `Authed::into_stream`, so the probe's own type-30 sign-in and its copy of the codec are gone.
- **Compression.** Halo deflates at zlib's default level, not level 9. The Mac inflates any level.
- **The test server behaves like a Mac.** On Apple's revision, a pasteboard the client sends is reported back with MiscStatus 2, after a heartbeat, as the Mac does. That lets the tests see the echo dropped. `VncLog` gains `versions`, `received`, `fetches` and `scrolls`.
- **The UI tests are unchanged.** `test-vncd --apple` now speaks Apple's revision to a Mac-user connection. The UI tests check only Command, Tab, left clicks and clipboard text, which are the same on both revisions.
- **ViewerInfo advertises only reader-supported types:** 0, 1, 2, 3, 20 and 31, MSB-first. Removed captured Apple viewer bits 21, 30, 32, 35 and 81 have no Halo reader; receiving them remains a protocol error, never a guessed skip. The measured protocol reference is https://github.com/andrewtheguy/remotex/blob/main/docs/apple-vnc-889.md (ViewerInfo and ServerInit sections). Narrowed capabilities still require real Mac validation.

## Pre-merge hardening and stack

This PR layers after #77 at `5bc22df5bdf18382278853d5a098dcd5835492c3` (`t3/bound-graphical-resources`), preserving its queue, framebuffer and Swift clipboard admission changes. Retarget #69 to main only after #77 merges. No other PR dependency.

The predecessor's 24 MiB aggregate clipboard working budget covers compressed input, declared archive plus one overflow byte, and up to 8 MiB extracted text. Both the network reader and standalone inflate helper reject over-budget declarations before allocation. The one pending echo stores exact text (bounded to 8 MiB); it is consumed on the next decoded reply. There is no prefix, length-only, or hash comparison. Session admission is further limited to 1 MiB by #77, leaving encoding headroom; Swift sends no paste chord on rejected admission.

Inflation requires the exact declared output length and complete framing. Finished zlib streams must include a valid checksum and have no trailing bytes. Apple's measured sync-flush format has no checksum on the wire; Halo validates the flush marker and decoder boundary by completing it with an empty final block and a locally computed Adler-32. Truncated headers, bodies, trailers, length mismatches and malformed streams are rejected. A malformed fully framed pasteboard is dropped; a truncated network frame ends the connection, since the next message boundary is unavailable. Unsupported message types remain fatal. No undocumented payload is blindly skipped.

Local automated checks do not establish live Mac interoperability. Real Mac Screen Sharing, sleep/wake, lock/unlock, user switching and live Proxmox validation remain unrun.

# Mac Adaptive Picture Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make Mac Screen Sharing sessions in Halo use Apple's own picture: encoding 1011 ("Adaptive quality") decoded by zdesk's MIT decoder, with updates pushed by the Mac instead of requested one at a time.

**Architecture:** zdesk's decoder is a single std-only Rust file that keeps its own RGBA framebuffer and per-tile state. It is vendored unchanged as `halo_proto_vnc::adaptive::decoder`. A small glue function converts the rectangle it drew to BGRX for Halo's framebuffer. The decoder lives on the connection's existing pixel thread, beside the ZRLE decoder. The client advertises Apple's Adaptive encoding list in 003.889 sessions. When the Mac accepts it, the client arms AutoFrameBufferUpdate (client message 9) and stops sending update requests. It reads Apple's display-layout (1105) and cursor-shape (1104) rectangles that come with that mode.

**Tech Stack:** Rust 2021 (rust-version 1.94), tokio, flate2 (already a dependency), `halo-vnc-testserver` and the `fake_mac` helper for tests.

**Spec:** `docs/superpowers/spikes/2026-11-13-mac-screen-encodings.md`, especially "Prior art: zdesk, and Apple's pushed updates". Upstream sources:
- the decoder, `frontend/wasm/apple-adaptive/src/decoder.rs`, at zdesk commit `73d87ee2f18af51f75ce597c88294688ab413689`;
- zdesk's protocol notes, `docs/apple-vnc-889.md`.

## Global Constraints

- **Licence:** zdesk is MIT, "Copyright (c) 2026 Andrew Chen". The full licence text goes at the top of the vendored file and into both apps' third-party notices.
- **Vendored code stays as upstream wrote it.** Only the header changes. A clippy lint that fires on it is silenced with a module-level `#![allow(...)]` and listed in the header. Upstream's code is never edited to satisfy a lint.
- **No `unsafe`:** the crate is `#![forbid(unsafe_code)]`.
- **Workspace lints apply:** `cargo clippy -p halo-proto-vnc --all-targets` and `cargo fmt --check` are clean.
- **Encoding numbers:** 1011 Adaptive tiles, 1104 cursor shape, 1105 display layout. Client message 9 is AutoFrameBufferUpdate: 16 bytes, `09 00`, u16 version 1, u32 interval in µs (0 means as fast as the Mac captures), then u16 x, y, w, h.
- **Sessions on 3.8, and Mac sessions set to Full quality, behave exactly as today:** ZRLE, early requests, no pushed updates.
- **Screen captures never get committed.** Captures of the user's Mac show their screen. Fixtures are hand-built bytes only.
- **Commit messages end with:** `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`

## File Structure

| File | Responsibility |
|---|---|
| `crates/proto-vnc/src/adaptive/decoder.rs` (new) | zdesk's decoder, verbatim apart from the header |
| `crates/proto-vnc/src/adaptive/mod.rs` (new) | Glue: create a sized decoder; decode one rectangle and return its BGRX pixels |
| `crates/proto-vnc/src/pixels.rs` | `Work::Adaptive`; the pixel thread owns the decoder and resizes it |
| `crates/proto-vnc/src/messages.rs` | Encoding constants and `ADAPTIVE_ENCODINGS` |
| `crates/proto-vnc/src/apple.rs` | `AUTO_FRAMEBUFFER_UPDATE`, its encoder, and the cursor-shape decoder |
| `crates/proto-vnc/src/client.rs` | `AppleQuality`; picks the encodings; reads 1011/1104/1105; arms and re-arms pushed updates |
| `crates/proto-vnc/src/lib.rs` | `mod adaptive;` and re-export `AppleQuality` |
| `crates/proto-vnc/tests/client.rs` | End-to-end tests against `fake_mac` |
| `scripts/licenses/zdesk.txt` (new) | zdesk's MIT text |
| `scripts/third-party-notices.py` | Lists vendored code; regenerates both notices files |
| `docs/superpowers/spikes/2026-11-13-mac-screen-encodings.md` | Results of the final measurement |

---

### Task 1: Vendor zdesk's decoder

**Files:**
- Create: `crates/proto-vnc/src/adaptive/decoder.rs`
- Create: `crates/proto-vnc/src/adaptive/mod.rs`
- Create: `scripts/licenses/zdesk.txt`
- Modify: `crates/proto-vnc/src/lib.rs`
- Modify: `scripts/third-party-notices.py` (the `swift = [...]` list near line 45, and `render()`)
- Regenerate: `app/Halo/Resources/ThirdPartyNotices.txt`, `crates/desktop/ThirdPartyNotices.txt`

**Interfaces:**
- Produces:
  - `crate::adaptive::decoder::{Decoder, Error, ENCODING}` with `Decoder::new()`, `resize(&mut self, width: usize, height: usize)`, `width()`, `height()`, `pixels(&self) -> &[u32]` and `decode(&mut self, x: u16, y: u16, w: u16, h: u16, body: &[u8]) -> Result<bool, Error>`.
  - Each pixel is R, G, B, A in memory, which is the little-endian `u32` `0xAABBGGRR`.
  - `decode` returns `Ok(false)` for the quantisation-tables body, which draws nothing.

- [ ] **Step 1: Download the pinned file into its own empty directory**

```bash
mkdir -p /tmp/zdesk-73d87ee && cd /tmp/zdesk-73d87ee
curl -sfLO https://raw.githubusercontent.com/andrewtheguy/zdesk/73d87ee2f18af51f75ce597c88294688ab413689/frontend/wasm/apple-adaptive/src/decoder.rs
curl -sfLO https://raw.githubusercontent.com/andrewtheguy/zdesk/73d87ee2f18af51f75ce597c88294688ab413689/LICENSE
wc -l decoder.rs LICENSE   # expect 1646 and 21
```

Read the whole file before copying it into the repo. It must depend only on `std` (one `use std::fmt;`) and contain no `unsafe` and no `wasm_bindgen`.

- [ ] **Step 2: Write `crates/proto-vnc/src/adaptive/decoder.rs`**

The file is this header followed by upstream's file, byte for byte:

```rust
// Apple's Adaptive picture (RFB encoding 1011), decoded as Apple's viewer does.
//
// Vendored from zdesk, https://github.com/andrewtheguy/zdesk, commit
// 73d87ee2f18af51f75ce597c88294688ab413689,
// frontend/wasm/apple-adaptive/src/decoder.rs. Upstream's text follows this
// header unchanged; to update, replace everything below the licence.
// Changes from upstream: none. (List any `#![allow]` added for clippy here.)
//
// MIT License
//
// Copyright (c) 2026 Andrew Chen
//
// <the remaining 17 lines of zdesk's LICENSE, each prefixed with "// ">
```

Then copy `LICENSE` to `scripts/licenses/zdesk.txt` unchanged.

- [ ] **Step 3: Write `crates/proto-vnc/src/adaptive/mod.rs` and register the module**

```rust
//! Apple's Adaptive picture (encoding 1011): zdesk's decoder ([`decoder`]),
//! and what the pixel thread needs from it.

pub(crate) mod decoder;
```

In `crates/proto-vnc/src/lib.rs`, add `mod adaptive;` after `pub mod auth;`.

- [ ] **Step 4: Run the vendored tests**

Run: `cargo test -p halo-proto-vnc --lib adaptive`
Expected: 12 tests pass, among them `a_white_tile_fills_the_tile_and_nothing_else`, `a_refined_tile_is_cached_and_drawn_again_by_its_index` and `the_reference_transform_matches_its_known_outputs`. If edition 2021 rejects something, stop and report it rather than editing upstream code. A scan found no let-chains or other syntax that needs edition 2024.

- [ ] **Step 5: Run clippy and silence vendored-only lints**

Run: `cargo clippy -p halo-proto-vnc --all-targets 2>&1 | grep -A3 adaptive/decoder.rs`

For each lint that fires only inside `decoder.rs`, add it to one `#![allow(...)]` line at the top of `decoder.rs`, after the header comment. Then name it on the header's "Changes from upstream" line. Dead-code warnings are expected for items nothing uses yet, such as `ENCODING`, `width` and `height`. Silence those in `mod.rs` with `#[allow(dead_code)]` on the `mod decoder;` line, and remove that attribute in Task 2.

Run again: `cargo clippy -p halo-proto-vnc --all-targets && cargo fmt --check`
Expected: no warnings. If rustfmt wants to reformat upstream's code, add `#[rustfmt::skip]` to the `mod decoder;` line instead of letting it, so later updates stay a plain copy.

- [ ] **Step 6: List the vendored code in the third-party notices**

In `scripts/third-party-notices.py`, under the `swift = [...]` line, add:

```python
# Code vendored into Halo's own crates: the crate it ships in, a label, SPDX id, text.
vendored = [("halo-proto-vnc", "zdesk Apple Adaptive decoder (commit 73d87ee)", "MIT", "zdesk.txt")]
```

In `render()`, replace `for key in sorted(shipped(crate, targets)):` with:

```python
    ids = shipped(crate, targets)
    for key in sorted(ids):
```

Then, right after the Swift loop, add:

```python
    for owner, label, spdx, file in vendored:
        if any(name == owner for name, _ in ids):
            entries.append((f"{label} ({spdx}, vendored in {owner})", [(licenses / file).read_text()]))
```

Run: `python3 scripts/third-party-notices.py && python3 scripts/third-party-notices.py --check && grep -c 'zdesk' app/Halo/Resources/ThirdPartyNotices.txt crates/desktop/ThirdPartyNotices.txt`
Expected: `--check` passes and both files mention zdesk at least once.

- [ ] **Step 7: Commit**

```bash
git add crates/proto-vnc/src/adaptive crates/proto-vnc/src/lib.rs scripts/licenses/zdesk.txt scripts/third-party-notices.py app/Halo/Resources/ThirdPartyNotices.txt crates/desktop/ThirdPartyNotices.txt
git commit -m "feat(vnc): vendor zdesk's decoder for Apple's Adaptive picture

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 2: Draw Adaptive rectangles on the pixel thread

**Files:**
- Modify: `crates/proto-vnc/src/adaptive/mod.rs`
- Modify: `crates/proto-vnc/src/pixels.rs` (the `Work` enum, the `spawn` closure, `Pixels`, `Pixels::apply` and the tests)

**Interfaces:**
- Consumes: the `Decoder` API from Task 1.
- Produces:
  - `crate::adaptive::new_decoder(width: u32, height: u32) -> Box<Decoder>`.
  - `crate::adaptive::draw(decoder: &mut Decoder, rect: Rect, body: &[u8]) -> Result<Option<Vec<u8>>, decoder::Error>`, returning the drawn rectangle as tightly packed BGRX, or `None` when nothing was drawn.
  - `Work::Adaptive { rect: Rect, body: Vec<u8>, _permit: OwnedSemaphorePermit }`.

- [ ] **Step 1: Write the failing tests** (in `pixels.rs`'s `mod tests`)

```rust
    /// The quantisation tables, all ones (zdesk's `tables()` fixture).
    fn adaptive_tables() -> Vec<u8> {
        let mut body = vec![2];
        body.extend([1; 128]);
        body
    }

    /// A full update coding one white 8×8 tile: header (kind 0, precisions 3
    /// and 5, data at byte 8), the command stream `0 000 0` then the mark 0x6d,
    /// and the data stream's mark alone. zdesk's `full(&mut one(0), ...)`.
    const WHITE_TILE: [u8; 9] = [0, 3, 5, 0, 0, 8, 0x03, 0x68, 0x6d];

    #[test]
    fn adaptive_tiles_are_drawn_into_the_framebuffer() {
        let fb = Arc::new(Framebuffer::new(16, 8));
        let (tx, budget) = spawn(fb.clone());
        let before = fb.write(|p| p.pixel(8, 0));
        for (rect, body) in [
            (Rect::new(0, 0, 0, 0), adaptive_tables()),
            (Rect::new(0, 0, 8, 8), WHITE_TILE.to_vec()),
        ] {
            let _permit = permit(&budget, body.len());
            tx.blocking_send(Work::Adaptive { rect, body, _permit }).unwrap();
        }
        assert_eq!(flush(&tx), Ok(()));
        assert_eq!(fb.write(|p| p.pixel(0, 0)), [255, 255, 255, 255]);
        assert_eq!(fb.write(|p| p.pixel(7, 7)), [255, 255, 255, 255]);
        // Outside the rectangle, nothing changed.
        assert_eq!(fb.write(|p| p.pixel(8, 0)), before);
    }

    #[test]
    fn an_adaptive_rectangle_that_does_not_decode_is_reported() {
        let fb = Arc::new(Framebuffer::new(16, 8));
        let (tx, budget) = spawn(fb.clone());
        // Tables first, then a full update whose data stream starts past its end.
        for (rect, body) in [
            (Rect::new(0, 0, 0, 0), adaptive_tables()),
            (Rect::new(0, 0, 8, 8), vec![0, 3, 5, 0, 0, 200]),
        ] {
            let _permit = permit(&budget, body.len());
            tx.blocking_send(Work::Adaptive { rect, body, _permit }).unwrap();
        }
        assert!(matches!(flush(&tx), Err(VncError::Protocol(_))));
    }
```

The `permit` helper takes the permit before the `Work` value is built. Bind it to `_permit`, matching the field name, so the shorthand field syntax works.

- [ ] **Step 2: Run them to make sure they fail**

Run: `cargo test -p halo-proto-vnc --lib pixels::tests::adaptive`
Expected: compile error, no variant `Work::Adaptive`.

- [ ] **Step 3: Write the glue in `adaptive/mod.rs`**

Replace the file with:

```rust
//! Apple's Adaptive picture (encoding 1011): zdesk's decoder ([`decoder`]),
//! and what the pixel thread needs from it.
//!
//! The decoder keeps its own framebuffer: a rectangle draws on what the ones
//! before it left, by copying tiles already there and by refining the last
//! full update's coefficients. So it lives for the whole connection, on the
//! pixel thread. What it drew is copied into Halo's framebuffer as BGRX.
//! It costs about 5.6 bytes per desktop pixel, plus 6.4 MB of tile cache once
//! the Mac first caches a tile.

#[rustfmt::skip]
pub(crate) mod decoder;

use halo_framebuffer::Rect;

pub(crate) use decoder::{Decoder, Error};

/// A decoder for a `width` × `height` desktop. It is boxed because its state
/// is large.
pub(crate) fn new_decoder(width: u32, height: u32) -> Box<Decoder> {
    let mut decoder = Box::new(Decoder::new());
    decoder.resize(width as usize, height as usize);
    decoder
}

/// Decodes one rectangle's body (the bytes after its `u32` length). Returns
/// the rectangle's pixels as tightly packed BGRX, or `None` for a body that
/// draws nothing (the quantisation tables).
pub(crate) fn draw(decoder: &mut Decoder, rect: Rect, body: &[u8]) -> Result<Option<Vec<u8>>, Error> {
    // The reader checked the rectangle against the desktop, whose size is at
    // most 16384, so each part fits in a u16.
    let drew = decoder.decode(rect.x as u16, rect.y as u16, rect.w as u16, rect.h as u16, body)?;
    if !drew || rect.is_empty() {
        return Ok(None);
    }
    let (x, w, width) = (rect.x as usize, rect.w as usize, decoder.width());
    let mut out = Vec::with_capacity(w * rect.h as usize * 4);
    for row in rect.y as usize..rect.bottom() as usize {
        let start = row * width + x;
        for &p in &decoder.pixels()[start..start + w] {
            // The decoder's pixels are R, G, B, A in memory: 0xAABBGGRR.
            out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8, 0xff]);
        }
    }
    Ok(Some(out))
}
```

(`#[rustfmt::skip]` replaces any attribute Task 1 put on the `mod` line; drop the `dead_code` allow if nothing is unused now.)

- [ ] **Step 4: Add the work item and draw it**

In `pixels.rs`, add to `enum Work`, after `Zrle`:

```rust
    /// Apple's Adaptive tiles (encoding 1011): one rectangle's body.
    Adaptive {
        rect: Rect,
        body: Vec<u8>,
        /// Held until the piece is drawn.
        _permit: OwnedSemaphorePermit,
    },
```

Add a field to `struct Pixels`:

```rust
    /// Apple's Adaptive decoder, made at the first Adaptive rectangle. It
    /// keeps its own copy of the desktop for later rectangles to build on.
    adaptive: Option<Box<adaptive::Decoder>>,
```

Initialise it as `adaptive: None` in `spawn`, and add `use crate::adaptive;` at the top. In `apply`:

- In the `Work::Resize` arm, inside the success path (after `try_resize` returns true), add:

  ```rust
                  if let Some(d) = self.adaptive.as_mut() {
                      d.resize(width as usize, height as usize);
                  }
  ```

  Restructure the arm as an `if !... { ... } else if let ... { ... }` so the decoder is resized only when the framebuffer was.

- Add an arm:

  ```rust
              Work::Adaptive { rect, body, .. } => {
                  let (w, h) = self.fb.size();
                  let decoder = self
                      .adaptive
                      .get_or_insert_with(|| adaptive::new_decoder(w, h));
                  match adaptive::draw(decoder, rect, &body) {
                      Ok(Some(px)) => self.fb.write(|p| p.put_bgrx(rect, &px)),
                      Ok(None) => {}
                      Err(e) => {
                          self.failed = Some(VncError::Protocol(format!("Apple's Adaptive picture: {e}")))
                      }
                  }
              }
  ```

Update the module doc's first line to "it inflates ZRLE, decodes Apple's Adaptive tiles and writes into the framebuffer". Then add a sentence to the `QUEUE_BYTES` comment: an Adaptive session also keeps the decoder's copy of the desktop, at most about 140 MiB at `MAX_FRAME_BYTES`.

- [ ] **Step 5: Run the tests**

Run: `cargo test -p halo-proto-vnc --lib`
Expected: everything passes, including the two new tests.

- [ ] **Step 6: Clippy, fmt, commit**

```bash
cargo clippy -p halo-proto-vnc --all-targets && cargo fmt --check
git add crates/proto-vnc/src/adaptive/mod.rs crates/proto-vnc/src/pixels.rs
git commit -m "feat(vnc): draw Apple's Adaptive tiles on the pixel thread

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 3: Ask a Mac for Adaptive tiles

**Files:**
- Modify: `crates/proto-vnc/src/messages.rs` (constants near the top)
- Modify: `crates/proto-vnc/src/client.rs`:
  - `Authed` (line ~83) and `finish()`'s `Ok(Authed { .. })` (line ~365);
  - `start()` (line ~414);
  - `ReadCtx` (line ~624);
  - `read_rect()` (line ~852).
- Modify: `crates/proto-vnc/src/lib.rs` (re-export)
- Test: `crates/proto-vnc/tests/client.rs`

**Interfaces:**
- Consumes: `Work::Adaptive` from Task 2.
- Produces:
  - `m::ENC_APPLE_ADAPTIVE: i32 = 1011` and `m::ADAPTIVE_ENCODINGS: [i32; 6]`.
  - `pub enum AppleQuality { Adaptive (default), Full }`, re-exported from the crate root.
  - `Authed::with_apple_quality(self, AppleQuality) -> Self`.
  - `ReadCtx { adaptive: bool, tiles_seen: bool, .. }`.

- [ ] **Step 1: Write the failing tests** (in `tests/client.rs`, after `fake_mac`)

```rust
/// One FramebufferUpdate of `rects` (each a header and its body).
fn update(rects: &[Vec<u8>]) -> Vec<u8> {
    let mut msg = m::update_header(rects.len() as u16);
    for r in rects {
        msg.extend_from_slice(r);
    }
    msg
}

/// An Adaptive (1011) rectangle: header, u32 length, body.
fn adaptive_rect(x: u16, y: u16, w: u16, h: u16, body: &[u8]) -> Vec<u8> {
    let mut r = m::rect_header(x, y, w, h, m::ENC_APPLE_ADAPTIVE);
    r.extend_from_slice(&(body.len() as u32).to_be_bytes());
    r.extend_from_slice(body);
    r
}

/// The quantisation tables, all ones.
fn adaptive_tables() -> Vec<u8> {
    let mut body = vec![2];
    body.extend([1; 128]);
    body
}

/// A full update coding one white 8×8 tile (see pixels.rs).
const WHITE_TILE: [u8; 9] = [0, 3, 5, 0, 0, 8, 0x03, 0x68, 0x6d];

/// Everything the client sends in the first `ms` milliseconds after sign-in.
async fn read_for(s: &mut tokio::net::TcpStream, ms: u64) -> Vec<u8> {
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    let _ = tokio::time::timeout(Duration::from_millis(ms), async {
        while let Ok(n) = s.read(&mut buf).await {
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
    })
    .await;
    got
}

fn count(haystack: &[u8], needle: &[u8]) -> usize {
    haystack.windows(needle.len()).filter(|w| *w == needle).count()
}

#[tokio::test]
async fn a_mac_is_asked_for_adaptive_tiles_and_they_are_drawn() {
    let (sent_tx, sent_rx) = tokio::sync::oneshot::channel();
    let port = fake_mac(|mut s| async move {
        let mut setup = read_for(&mut s, 200).await;
        s.write_all(&update(&[
            adaptive_rect(0, 0, 0, 0, &adaptive_tables()),
            adaptive_rect(0, 0, 8, 8, &WHITE_TILE),
        ]))
        .await
        .unwrap();
        setup.extend(read_for(&mut s, 200).await);
        let _ = sent_tx.send(setup);
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(8, 8));
    let mut p = ConnectParams::new("127.0.0.1", port);
    p.apple = true;
    let authed = connect(&p).await.unwrap().auth_none().await.unwrap();
    let (_reader, _writer) = authed.start(fb.clone());
    let sent = sent_rx.await.unwrap();
    assert_eq!(count(&sent, &m::set_encodings(&m::ADAPTIVE_ENCODINGS)), 1);
    until("the white tile", || fb.write(|px| px.pixel(0, 0)) == [255, 255, 255, 255]).await;
    assert_eq!(fb.write(|px| px.pixel(7, 7)), [255, 255, 255, 255]);
}

#[tokio::test]
async fn full_quality_keeps_zrle() {
    let (sent_tx, sent_rx) = tokio::sync::oneshot::channel();
    let port = fake_mac(|mut s| async move {
        let _ = sent_tx.send(read_for(&mut s, 200).await);
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(8, 8));
    let mut p = ConnectParams::new("127.0.0.1", port);
    p.apple = true;
    let authed = connect(&p).await.unwrap().auth_none().await.unwrap();
    let (_reader, _writer) = authed.with_apple_quality(AppleQuality::Full).start(fb);
    let sent = sent_rx.await.unwrap();
    assert_eq!(count(&sent, &m::set_encodings(&m::CLIENT_ENCODINGS)), 1);
}

#[tokio::test]
async fn lossless_pixels_after_adaptive_tiles_end_the_session() {
    let port = fake_mac(|mut s| async move {
        let _ = read_for(&mut s, 200).await;
        let mut raw = m::rect_header(0, 0, 1, 1, m::ENC_RAW);
        raw.extend_from_slice(&[0; 4]);
        s.write_all(&update(&[adaptive_rect(0, 0, 0, 0, &adaptive_tables()), raw]))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(8, 8));
    let mut p = ConnectParams::new("127.0.0.1", port);
    p.apple = true;
    let authed = connect(&p).await.unwrap().auth_none().await.unwrap();
    let (mut reader, _writer) = authed.start(fb);
    let lost = next_matching(&mut reader, |e| matches!(e, VncEvent::Lost(_))).await;
    assert!(matches!(lost, VncEvent::Lost(VncError::Protocol(_))), "{lost:?}");
}
```

Add `AppleQuality` and `VncError` to the `use halo_proto_vnc::{...}` list if they're missing.

- [ ] **Step 2: Run them to make sure they fail**

Run: `cargo test -p halo-proto-vnc --test client adaptive full_quality lossless`
Expected: compile errors for `ENC_APPLE_ADAPTIVE`, `ADAPTIVE_ENCODINGS` and `AppleQuality`.

- [ ] **Step 3: Add the constants to `messages.rs`**

After `ENC_EXTENDED_DESKTOP_SIZE`:

```rust
/// Apple's 8×8 tiles, Screen Sharing's "Adaptive quality" (undocumented;
/// decoded by `crate::adaptive`).
pub const ENC_APPLE_ADAPTIVE: i32 = 1011;
```

After `CLIENT_ENCODINGS`:

```rust
/// What a Mac is asked for in Adaptive quality. Like Apple's viewer, this
/// puts the tiles first, then ZRLE (the lossless codec the Mac remembers),
/// and leaves out CopyRect. A Mac sends only the first codec it knows.
pub const ADAPTIVE_ENCODINGS: [i32; 6] = [
    ENC_APPLE_ADAPTIVE,
    ENC_ZRLE,
    ENC_RAW,
    ENC_CURSOR,
    ENC_DESKTOP_SIZE,
    ENC_EXTENDED_DESKTOP_SIZE,
];
```

- [ ] **Step 4: Add `AppleQuality` and carry it on `Authed`**

In `client.rs`, before `pub struct Authed`:

```rust
/// How a Mac sends its picture, as Apple's viewer offers it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AppleQuality {
    /// Apple's 8×8 tiles (encoding 1011). They are lossy at first and
    /// refined as the screen settles, and much smaller than ZRLE.
    #[default]
    Adaptive,
    /// ZRLE: lossless, as on any other server.
    Full,
}
```

Add `quality: AppleQuality,` to `Authed`, and `quality: AppleQuality::default(),` to `finish()`'s `Ok(Authed { .. })`. Then add to `impl Authed`:

```rust
    /// The picture quality a Mac is asked for (Adaptive unless set). Ignored
    /// on anything but Apple's revision.
    pub fn with_apple_quality(mut self, quality: AppleQuality) -> Self {
        self.quality = quality;
        self
    }
```

In `lib.rs`, add `AppleQuality` to the `pub use client::{...}` list.

- [ ] **Step 5: Pick the encodings in `start()` and record the choice**

Replace `setup.extend_from_slice(&m::set_encodings(&m::CLIENT_ENCODINGS));` with:

```rust
        let adaptive = self.apple.is_some() && self.quality == AppleQuality::Adaptive;
        let encodings: &[i32] = if adaptive {
            &m::ADAPTIVE_ENCODINGS
        } else {
            &m::CLIENT_ENCODINGS
        };
        setup.extend_from_slice(&m::set_encodings(encodings));
```

Add to `struct ReadCtx`:

```rust
    /// The Mac was asked for Adaptive tiles.
    adaptive: bool,
    /// An Adaptive rectangle has arrived. Lossless pixels after that would
    /// leave the decoder's copy of the desktop behind Halo's, so they end
    /// the session.
    tiles_seen: bool,
```

Set them in `start()`'s `ReadCtx { .. }` as `adaptive,` and `tiles_seen: false,`.

- [ ] **Step 6: Read Adaptive rectangles in `read_rect()`**

At the top of the `match encoding`, before `m::ENC_RAW =>`, add a guard arm:

```rust
        m::ENC_RAW | m::ENC_COPYRECT | m::ENC_ZRLE if cx.tiles_seen => {
            return Err(VncError::Protocol(format!(
                "encoding {encoding} after Apple's Adaptive tiles"
            )));
        }
```

Add an arm after `m::ENC_ZRLE => { .. }`:

```rust
        m::ENC_APPLE_ADAPTIVE if cx.adaptive => {
            inside()?;
            let len = read_body_len(rd).await?;
            // The body, and the BGRX copy of what it drew.
            let cost = len
                .checked_add(raw_len(w as usize, h as usize))
                .ok_or_else(|| VncError::Protocol("pixel working set too large".into()))?;
            let permit = pixels::acquire(&cx.budget, cost).await?;
            let body = read_body(rd, len).await?;
            cx.tiles_seen = true;
            let work = Work::Adaptive {
                rect,
                body,
                _permit: permit,
            };
            queue(&cx.pixels, work).await?;
        }
```

`rd` borrows `cx` mutably. If the borrow checker objects to `cx.tiles_seen = true` while `rd` is live, set it after the last use of `rd` in that arm, as written above: after `read_body` and before `queue`.

- [ ] **Step 7: Fix the exact-features assertion**

Nothing to change in this task. `AppleFeatures` gains a field in Task 4, which updates `apples_version_is_answered_only_when_asked_for_and_announced`.

- [ ] **Step 8: Run all of the crate's tests**

Run: `cargo test -p halo-proto-vnc`
Expected: all pass, the three new ones included. The existing 003.889 tests against `TestVncServer` still pass. That server never sends 1011, so `tiles_seen` stays false and its ZRLE and CopyRect are drawn as before.

Run: `cargo test -p halo-session --test vnc`
Expected: all pass. Mac sessions now advertise `ADAPTIVE_ENCODINGS`; the test server ignores encodings it doesn't know.

- [ ] **Step 9: Clippy, fmt, commit**

```bash
cargo clippy -p halo-proto-vnc --all-targets && cargo fmt --check
git add crates/proto-vnc/src/messages.rs crates/proto-vnc/src/client.rs crates/proto-vnc/src/lib.rs crates/proto-vnc/tests/client.rs
git commit -m "feat(vnc): ask Macs for Adaptive tiles

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 4: Pushed updates

**Files:**
- Modify: `crates/proto-vnc/src/apple.rs` (constants at the top, a new encoder, a test)
- Modify: `crates/proto-vnc/src/messages.rs` (`ENC_APPLE_LAYOUT`, `ADAPTIVE_ENCODINGS`)
- Modify: `crates/proto-vnc/src/client.rs`:
  - `AppleFeatures` and `from_field`;
  - `start()`, `ReadCtx`, `read_loop()`;
  - `read_message()`'s `S_UPDATE` arm;
  - `read_rect()`.
- Test: `crates/proto-vnc/tests/client.rs`

**Interfaces:**
- Consumes: `ReadCtx.adaptive` from Task 3, and the test helpers `update`, `read_for` and `count`.
- Produces:
  - `apple::AUTO_FRAMEBUFFER_UPDATE: u8 = 0x09`;
  - `apple::auto_framebuffer_update(interval_us: u32, w: u16, h: u16) -> [u8; 16]`;
  - `AppleFeatures { clipboard, scroll, pushed }`;
  - `m::ENC_APPLE_LAYOUT: i32 = 1105`;
  - `ADAPTIVE_ENCODINGS` becomes `[i32; 7]`;
  - `ReadCtx.pushed: bool`.

- [ ] **Step 1: Write the failing tests**

In `apple.rs`'s `mod tests`:

```rust
    #[test]
    fn pushed_updates_are_armed_with_sixteen_bytes() {
        assert_eq!(
            auto_framebuffer_update(0, 1920, 1080),
            [9, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0x07, 0x80, 0x04, 0x38]
        );
    }
```

In `tests/client.rs`:

```rust
/// A display-layout (1105) rectangle with an empty body.
fn layout_rect() -> Vec<u8> {
    let mut r = m::rect_header(0, 0, 0, 0, m::ENC_APPLE_LAYOUT);
    r.extend_from_slice(&0u16.to_be_bytes());
    r
}

#[tokio::test]
async fn adaptive_sessions_arm_pushed_updates_and_stop_asking() {
    let (sent_tx, sent_rx) = tokio::sync::oneshot::channel();
    let port = fake_mac(|mut s| async move {
        let mut sent = read_for(&mut s, 200).await;
        let tables = adaptive_rect(0, 0, 0, 0, &adaptive_tables());
        let mut pushed = Vec::new();
        for _ in 0..3 {
            pushed.extend(update(&[tables.clone()]));
        }
        // A layout clears the arming, so the client arms again.
        pushed.extend(update(&[layout_rect()]));
        s.write_all(&pushed).await.unwrap();
        sent.extend(read_for(&mut s, 300).await);
        let _ = sent_tx.send(sent);
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(8, 8));
    let mut p = ConnectParams::new("127.0.0.1", port);
    p.apple = true;
    let authed = connect(&p).await.unwrap().auth_none().await.unwrap();
    assert!(authed.apple().is_some_and(|a| a.pushed));
    let (_reader, _writer) = authed.start(fb);
    let sent = sent_rx.await.unwrap();
    let arm = apple::auto_framebuffer_update(0, 8, 8);
    assert_eq!(count(&sent, &arm), 2, "armed at the start and after the layout");
    assert_eq!(count(&sent, &m::update_request(false, 0, 0, 8, 8)), 1);
    assert_eq!(count(&sent, &m::update_request(true, 0, 0, 8, 8)), 0);
}

#[tokio::test]
async fn a_mac_that_does_not_take_pushed_updates_is_asked_as_before() {
    // TestVncServer's Mac doesn't list message 9 as accepted.
    let mac = TestVncServer::start(apple_server_config()).await;
    let fb = Arc::new(Framebuffer::new(1, 1));
    let (_reader, _writer) = open_apple(&mac, &fb).await;
    until("the first frame", || shows(&fb, &mac)).await;
    mac.fill(0, 0, 10, 10, [1, 2, 3]);
    until("the change", || shows(&fb, &mac)).await;
    assert!(!mac.log().received.contains(&apple::AUTO_FRAMEBUFFER_UPDATE));
}
```

In `apples_version_is_answered_only_when_asked_for_and_announced`, change the expected `AppleFeatures { clipboard: true, scroll: true }` to `AppleFeatures { clipboard: true, scroll: true, pushed: false }`.

- [ ] **Step 2: Run them to make sure they fail**

Run: `cargo test -p halo-proto-vnc pushed`
Expected: compile errors for `auto_framebuffer_update`, `AUTO_FRAMEBUFFER_UPDATE`, `pushed` and `ENC_APPLE_LAYOUT`.

- [ ] **Step 3: Add the message to `apple.rs`**

After `VIEWER_INFO`:

```rust
/// AutoFrameBufferUpdate: the Mac pushes updates without being asked.
pub const AUTO_FRAMEBUFFER_UPDATE: u8 = 0x09;
```

After `set_mode_control()`:

```rust
/// Arms pushed updates for `w` × `h` at most every `interval_us` (0: as fast
/// as the Mac captures). Version 1, as Apple's viewer sends it. A display
/// layout (1105) clears the arming, so it is sent again after each.
pub fn auto_framebuffer_update(interval_us: u32, w: u16, h: u16) -> [u8; 16] {
    let mut m = [0u8; 16];
    m[0] = AUTO_FRAMEBUFFER_UPDATE;
    m[2..4].copy_from_slice(&1u16.to_be_bytes());
    m[4..8].copy_from_slice(&interval_us.to_be_bytes());
    m[12..14].copy_from_slice(&w.to_be_bytes());
    m[14..16].copy_from_slice(&h.to_be_bytes());
    m
}
```

- [ ] **Step 4: Add the layout encoding to `messages.rs`**

```rust
/// Apple's display layout: a u16 length and that many bytes. It clears
/// pushed updates' arming.
pub const ENC_APPLE_LAYOUT: i32 = 1105;
```

Change `ADAPTIVE_ENCODINGS` to `[i32; 7]`, with `ENC_APPLE_LAYOUT` appended.

- [ ] **Step 5: Read the feature, arm, stop asking, re-arm**

In `AppleFeatures`, add:

```rust
    /// It accepts AutoFrameBufferUpdate: it can push updates.
    pub pushed: bool,
```

Set it in `from_field` as `pushed: takes(apple::AUTO_FRAMEBUFFER_UPDATE),`.

In `start()`, after `setup.extend_from_slice(&m::update_request(false, 0, 0, w, h));`:

```rust
        // Like Apple's viewer: arm pushed updates once, ask no more.
        let pushed = adaptive && self.apple.is_some_and(|a| a.pushed);
        if pushed {
            setup.extend_from_slice(&apple::auto_framebuffer_update(0, w, h));
        }
```

Add `pushed: bool,` to `ReadCtx`, with the comment `/// Updates are pushed: no requests go out.`, and set it in `start()`.

In `read_message()`'s `S_UPDATE` arm, wrap the early request:

```rust
            if !cx.pushed {
                let (w, h) = cx.size;
                let _ = cx
                    .out
                    .send(m::update_request(true, 0, 0, w as u16, h as u16));
            }
```

Keep the existing comment above it, and add: "Pushed updates need no request."

In `read_loop()`'s `Ok(Some(true))` arm, after the non-incremental request:

```rust
                if cx.pushed {
                    let _ = cx
                        .out
                        .send(apple::auto_framebuffer_update(0, w as u16, h as u16).to_vec());
                }
```

In `read_rect()`, add an arm:

```rust
        m::ENC_APPLE_LAYOUT if cx.adaptive => {
            let len = rd.read_u16().await?;
            skip(rd, u64::from(len)).await?;
            if cx.pushed {
                let (w, h) = cx.size;
                let _ = cx
                    .out
                    .send(apple::auto_framebuffer_update(0, w as u16, h as u16).to_vec());
            }
        }
```

- [ ] **Step 6: Run the tests**

Run: `cargo test -p halo-proto-vnc && cargo test -p halo-session --test vnc`
Expected: all pass.

- [ ] **Step 7: Clippy, fmt, commit**

```bash
cargo clippy -p halo-proto-vnc --all-targets && cargo fmt --check
git add crates/proto-vnc/src crates/proto-vnc/tests/client.rs
git commit -m "feat(vnc): let Macs push Adaptive updates

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 5: Apple's cursor shapes

Once pushed updates are armed, the Mac sends its cursor as 1104 rectangles:
- The rectangle header's x and y are the hotspot; w and h are the size.
- Then a u32 cache id and a u32 length.
- Then that many bytes of zlib, inflating to `w*h` BGRX pixels followed by a separate `w*h` alpha plane.
- A length of 0 selects a shape stored earlier under that id.

**Files:**
- Modify: `crates/proto-vnc/src/apple.rs` (new function and test)
- Modify: `crates/proto-vnc/src/messages.rs` (`ENC_APPLE_CURSOR`, `ADAPTIVE_ENCODINGS`)
- Modify: `crates/proto-vnc/src/client.rs` (`ReadCtx`, `start()`, `read_rect()`)
- Test: `crates/proto-vnc/tests/client.rs`

**Interfaces:**
- Consumes: `apple::inflate(compressed: &[u8], size: usize) -> Result<Vec<u8>, String>`, which already exists. It takes full or sync-flushed zlib and refuses anything but exactly `size` bytes.
- Produces:
  - `apple::cursor_rgba(w: usize, h: usize, deflated: &[u8]) -> Result<Vec<u8>, String>`;
  - `m::ENC_APPLE_CURSOR: i32 = 1104`;
  - `ADAPTIVE_ENCODINGS` becomes `[i32; 8]`;
  - `ReadCtx.cursors: HashMap<u32, VncEvent>`.

- [ ] **Step 1: Write the failing tests**

In `apple.rs`'s `mod tests`:

```rust
    #[test]
    fn a_cursor_shape_is_bgrx_then_an_alpha_plane() {
        use std::io::Write;
        // 2×1: a red pixel (B, G, R, X) fully opaque, a blue one at half alpha.
        let raw = [0, 0, 255, 0, 255, 0, 0, 0, 255, 128];
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&raw).unwrap();
        let deflated = z.finish().unwrap();
        assert_eq!(
            cursor_rgba(2, 1, &deflated).unwrap(),
            vec![255, 0, 0, 255, 0, 0, 255, 128]
        );
        assert!(cursor_rgba(3, 1, &deflated).is_err(), "the wrong size is refused");
    }
```

In `tests/client.rs`:

```rust
/// A cursor-shape (1104) rectangle: hotspot, size, cache id, zlib bytes.
fn cursor_rect(hotspot: (u16, u16), size: (u16, u16), id: u32, deflated: &[u8]) -> Vec<u8> {
    let mut r = m::rect_header(hotspot.0, hotspot.1, size.0, size.1, m::ENC_APPLE_CURSOR);
    r.extend_from_slice(&id.to_be_bytes());
    r.extend_from_slice(&(deflated.len() as u32).to_be_bytes());
    r.extend_from_slice(deflated);
    r
}

#[tokio::test]
async fn apple_cursor_shapes_are_shown_and_selected_again_by_id() {
    use std::io::Write;
    let port = fake_mac(|mut s| async move {
        let _ = read_for(&mut s, 200).await;
        // 1×1 white, opaque.
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&[255, 255, 255, 0, 255]).unwrap();
        let shape = z.finish().unwrap();
        s.write_all(&update(&[
            cursor_rect((0, 0), (1, 1), 7, &shape),
            cursor_rect((0, 0), (0, 0), 7, &[]),
            cursor_rect((0, 0), (0, 0), 99, &[]),
        ]))
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    })
    .await;
    let fb = Arc::new(Framebuffer::new(8, 8));
    let mut p = ConnectParams::new("127.0.0.1", port);
    p.apple = true;
    let authed = connect(&p).await.unwrap().auth_none().await.unwrap();
    let (mut reader, _writer) = authed.start(fb);
    let want = VncEvent::Cursor {
        width: 1,
        height: 1,
        hotspot_x: 0,
        hotspot_y: 0,
        rgba: vec![255, 255, 255, 255],
    };
    let is_cursor = |e: &VncEvent| matches!(e, VncEvent::Cursor { .. });
    assert_eq!(next_matching(&mut reader, is_cursor).await, want);
    assert_eq!(next_matching(&mut reader, is_cursor).await, want);
    // An unknown id leaves the pointer alone, and the session goes on.
    let rest = stays_up(&mut reader).await;
    assert!(!rest.iter().any(is_cursor), "{rest:?}");
}
```

(`stays_up` already exists in this file: it collects events for a while and fails if the session is lost.)

- [ ] **Step 2: Run them to make sure they fail**

Run: `cargo test -p halo-proto-vnc cursor`
Expected: compile errors for `cursor_rgba` and `ENC_APPLE_CURSOR`.

- [ ] **Step 3: Add `cursor_rgba` to `apple.rs`**

```rust
/// Apple's cursor shape (1104) as straight RGBA. `deflated` holds one zlib
/// stream of `w*h` BGRX pixels, then a separate plane of `w*h` alpha bytes.
/// Each shape is its own stream.
pub fn cursor_rgba(w: usize, h: usize, deflated: &[u8]) -> Result<Vec<u8>, String> {
    let n = w * h;
    let raw = inflate(deflated, n * 5)?;
    let (bgrx, alpha) = raw.split_at(n * 4);
    Ok(bgrx
        .chunks_exact(4)
        .zip(alpha)
        .flat_map(|(p, &a)| [p[2], p[1], p[0], a])
        .collect())
}
```

The caller bounds `w` and `h` by `MAX_CURSOR` (256), so `n * 5` is at most 327,680 bytes. That is inside `inflate`'s clipboard budget.

- [ ] **Step 4: Add the encoding to `messages.rs`**

```rust
/// Apple's cursor shapes: a u32 cache id, a u32 length and that many bytes
/// of zlib, or a length of 0 to show a shape stored earlier.
pub const ENC_APPLE_CURSOR: i32 = 1104;
```

Change `ADAPTIVE_ENCODINGS` to `[i32; 8]`, with `ENC_APPLE_CURSOR` before `ENC_APPLE_LAYOUT`.

- [ ] **Step 5: Read cursor shapes in `read_rect()`**

Add `use std::collections::HashMap;` to `client.rs`, and this field to `ReadCtx`:

```rust
    /// Apple's cursor shapes by cache id, as Cursor events to send again.
    cursors: HashMap<u32, VncEvent>,
```

Set it in `start()` as `cursors: HashMap::new(),`. Then add an arm to `read_rect()`:

```rust
        m::ENC_APPLE_CURSOR if cx.adaptive => {
            let id = rd.read_u32().await?;
            let len = rd.read_u32().await?;
            if len == 0 {
                // A shape stored earlier. An unknown id leaves the pointer
                // as it is, which is closer to the truth than hiding it.
                if let Some(event) = cx.cursors.get(&id) {
                    let _ = cx.events.send(event.clone());
                }
                return Ok(None);
            }
            if w == 0 || h == 0 || w > MAX_CURSOR || h > MAX_CURSOR || len as usize > MAX_CUT_TEXT {
                skip(rd, u64::from(len)).await?;
                return Ok(None);
            }
            let deflated = read_body(rd, len as usize).await?;
            // A shape that doesn't inflate is dropped: nothing later depends on it.
            if let Ok(rgba) = apple::cursor_rgba(w as usize, h as usize, &deflated) {
                let event = VncEvent::Cursor {
                    width: w,
                    height: h,
                    hotspot_x: x,
                    hotspot_y: y,
                    rgba,
                };
                // A Mac reuses a handful of ids; bound the map all the same.
                if cx.cursors.len() >= 64 {
                    cx.cursors.clear();
                }
                cx.cursors.insert(id, event.clone());
                let _ = cx.events.send(event);
            }
        }
```

- [ ] **Step 6: Run the tests**

Run: `cargo test -p halo-proto-vnc && cargo test -p halo-session --test vnc`
Expected: all pass.

- [ ] **Step 7: Clippy, fmt, commit**

```bash
cargo clippy -p halo-proto-vnc --all-targets && cargo fmt --check
git add crates/proto-vnc/src crates/proto-vnc/tests/client.rs
git commit -m "feat(vnc): show Apple's cursor shapes

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 6: Measure against the real Mac

This task needs the user: someone has to keep something moving on the Mac while the measurements run.

**Files:**
- Modify: `docs/superpowers/spikes/2026-11-13-mac-screen-encodings.md` (results, and next steps)

- [ ] **Step 1: Run the probe's sweep, on the LAN and then over the VPN**

```bash
cargo run --release -p halo-proto-vnc --example screen_probe -- --sweep --apple889 <the Mac's usual screen_probe arguments>
```

Expected: the sweep includes "Apple 1011, pushed" and "ZRLE, pushed". Record updates/s and MB/s for each next to the existing table rows, "Apple 1011" and "ZRLE".

- [ ] **Step 2: Use Halo itself against the Mac**

Open a Screen Sharing session in Halo with a busy screen (a scrolling page, a video), then check:
- colour detail is right once the screen settles (partial updates are drawn);
- cursor shapes change over text fields and links, and their size looks right;
- Halo recovers after resizing the Mac's display or switching users (layout re-arming);
- nothing ends with "Apple's Adaptive picture: …" in the log.

zdesk treats cursor shapes as point-sized. On a Retina Mac they may look half-size; if so, note it as a follow-up rather than fixing it here.

- [ ] **Step 3: Record the results and commit**

Add a "Halo with the Adaptive picture" section to the spike note, covering:
- the numbers from both runs;
- what Step 2 found;
- whether pushed updates should also be used in Full quality (ZRLE). That is not done in this plan.

```bash
git add docs/superpowers/spikes/2026-11-13-mac-screen-encodings.md
git commit -m "spike(vnc): measure Halo's Adaptive picture against the Mac

Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

## Not in this plan

- A user setting for Adaptive vs Full quality. `Authed::with_apple_quality` is ready for one, and Mac sessions default to Adaptive.
- Pushed updates for Full quality (ZRLE). Decide after Task 6's numbers.
- Retina cursor scaling.
- Removing the spike's Python decoders (`tools/decode1011.py`, `tools/reconstruct1011.py`). They stay as research tools.

# Halo Screen Sharing Clipboard Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Copy and paste work both ways between Halo and a Mac over Screen Sharing. Connections that sign in with a Mac user name speak Apple's RFB 003.889, which carries the Mac's pasteboard, with that revision's input differences handled.

**Architecture:**
- **The revision (Task 1):** a new `halo_proto_vnc::apple` module holds Apple's revision. It has the extended ServerInit name field, the pasteboard switch-on (`prelude`), the fetch, the pasteboard archive codec, and the input conversions. The `clipboard_probe` example uses it instead of its own copy.
- **The handshake (Task 2):** `ConnectParams::apple` makes the client answer `RFB 003.889` to a Mac that announces it. The client then reads the extended ServerInit (`Authed::apple() -> Option<AppleFeatures>`) and sends the switch-on before its usual set-up.
- **The clipboard (Task 3):** the reader fetches on MiscStatus 2 and turns the Mac's `0x1f` archive into the existing `VncEvent::ClipboardText`. `VncWriter::cut_text` sends a `0x1f` archive. A `Pasteboard` state shared by the reader and writer drops the Mac's echo of Halo's own paste.
- **Input (Task 4):** `VncWriter` swaps middle and right, sends Alt as Meta, and gains `scroll`, which sends Apple's scroll-wheel event where the Mac takes it and wheel clicks elsewhere. The session's scroll loop moves into it.
- **The session (Task 5):** the session sets `apple` from `uses_ard()` (Screen Sharing with a Mac user).
- **Test server:** `crates/vnc-testserver` grows alongside each task to act as a Mac on Apple's revision.
- **No Swift or FFI changes.**

**Tech Stack:** Rust (tokio, flate2), the `halo-vnc-testserver` crate.

**Spec:** `docs/superpowers/specs/2026-11-04-halo-screen-sharing-clipboard-design.md` (§3–§9). Task 5 adds §10, this plan's changes. The parent spec is `docs/superpowers/specs/2026-10-23-halo-vnc-screen-sharing-design.md`.

**Builds on:** branch `claude/macos-screen-sharing-clipboard-5ca859` at `badea6c` (the probe commits and the spec).

**Provenance:** every diff in this plan was written and run before the plan, in a throwaway checkout of `badea6c`, one task at a time, with the Rust gate after each task. Two extra checks were made:
- **Echo check:** disabling it on purpose made `the_clipboard_goes_both_ways_on_apples_version_without_echoes` fail.
- **Repeat runs:** the client tests passed five runs in a row.

The diffs were then replayed from this document onto a fresh checkout of `badea6c`. Each applied cleanly and gave the test totals stated in its task.

Copy code exactly. If something doesn't compile or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** for cargo, run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first.
- **Rust gate** (every task, from the repository root):

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p halo-proto-vnc -p halo-vnc-testserver -p halo-session
```

  All three must pass with no warnings. Each task gives the totals to expect from the test binaries it touches.
- **Applying diffs:** each task's Step 1 is a unified diff against the previous task's result. Save it to a file outside the repository and run `git apply <file>`. If a diff doesn't apply cleanly, stop and report.
- **Scope rules from the spec:**
  - Apple's revision only for Screen Sharing with a Mac user (`uses_ard()`), and only when the Mac announces `RFB 003.889`. Everything else replies `RFB 003.008` exactly as before.
  - No encryption, no Apple screen encodings, plain text only.
- **Limits:**
  - Clipboard text over `MAX_CUT_TEXT` (8 MiB) is neither sent nor passed on.
  - A pasteboard whose compressed size is over `MAX_BODY` (64 MiB), or whose declared size is over `apple::MAX_ARCHIVE` (100 MiB), is skipped unread.
- **Licence credit:** `crates/proto-vnc/src/apple.rs` keeps its module doc crediting remotex (MIT, © 2026 Andrew Chen).
- **Secrets:** the probe reads `~/.config/halo-spikes/.env`. Never print, commit or paste its values. The `probe-*.log` files in the worktree root are untracked on purpose; never commit them.
- **Agents:**
  - never use MCP or connector tools;
  - never push, merge or open a PR;
  - never run the probe against a real Mac (the user does that).

## Deviations from the spec

Recorded in spec §10 by Task 5:
- **The clipboard needs five accepted messages.** It turns on only when the Mac accepts the fetch and the pasteboard message as well as the three switch-on messages.
- **The probe's sign-in.** The probe signs in through the client.
- **Compression level.** Deflate uses zlib's default level.
- **The test server echoes like a Mac.** It reports a client's paste back, as a Mac does.

## Files

| File | Tasks | Responsibility |
|---|---|---|
| `crates/proto-vnc/src/apple.rs` (new) | 1 | Apple's revision: constants, `NameField`, message builders, the archive codec, the input conversions |
| `crates/proto-vnc/src/lib.rs` | 1, 2 | exports `apple` and `AppleFeatures` |
| `crates/proto-vnc/examples/clipboard_probe/apple.rs` | 1 (slimmed), 2 (deleted) | the probe's sign-in, until the client does it |
| `crates/proto-vnc/examples/clipboard_probe/main.rs` | 1, 2 | uses the crate module; signs in through the client |
| `crates/proto-vnc/src/client.rs` | 2, 3, 4 | the handshake, the pasteboard in the reader and writer, input conversion and `scroll` |
| `crates/proto-vnc/tests/client.rs` | 2, 3, 4 | client tests against the test server and fake Macs |
| `crates/vnc-testserver/src/lib.rs` | 2, 3, 4 | the test server answering as a Mac on 003.889 |
| `crates/session/src/vnc.rs` | 4, 5 | scrolls through the writer; turns on Apple's revision |
| `crates/session/tests/vnc.rs` | 5 | end-to-end session tests |
| `docs/superpowers/specs/2026-11-04-halo-screen-sharing-clipboard-design.md` | 5 | §10, changes made while planning |

### Task 1: The `apple` module

**Files:**
- Create: `crates/proto-vnc/src/apple.rs`
- Modify: `crates/proto-vnc/src/lib.rs` (`pub mod apple;`)
- Modify: `crates/proto-vnc/examples/clipboard_probe/apple.rs` (keeps only its sign-in), `crates/proto-vnc/examples/clipboard_probe/main.rs`
- Test: unit tests in `crates/proto-vnc/src/apple.rs`

**Interfaces:**
- Consumes: `crate::input::MAX_SCROLL_DELTA`.
- Produces (all in `halo_proto_vnc::apple`):
  - **Constants:**
    - `VERSION: &[u8; 12]` and `CLIENT_INIT: u8 = 0x81`
    - message types `SET_MODE`, `FETCH`, `AUTO_PASTEBOARD`, `SCROLL_WHEEL` (0x17), `VIEWER_INFO`, `PASTEBOARD` (0x1f), `MISC_STATUS` (0x14)
    - `PASTEBOARD_CHANGED: u16 = 2`, `HEARTBEAT: u16 = 4`
    - `MAX_ARCHIVE: u32`, `UTF8_TEXT: &str`, `PASTEBOARD_HEADER: usize = 16`
  - **Name field:**
    - `struct NameField { flags: Option<u32>, accepted: Option<[u8; 16]>, name: String }`
    - `NameField::parse(&[u8]) -> NameField`
    - `NameField::accepts(&self, u8) -> Option<bool>`
    - `name_field(flags: u32, accepted: &[u8], name: &str) -> Vec<u8>`
  - **Message builders:** `viewer_info() -> [u8; 66]`, `set_mode_control() -> [u8; 4]`, `auto_pasteboard_start() -> [u8; 8]`, `prelude() -> Vec<u8>`, `misc_status(u16) -> [u8; 8]`, `fetch(u32) -> [u8; 8]`, `pasteboard(id: u32, text: &str) -> Vec<u8>`
  - **Archive codec:**
    - `archive_text(&str) -> Vec<u8>` and `deflate_sync(&[u8]) -> Vec<u8>`
    - `inflate(&[u8], size: usize) -> Result<Vec<u8>, String>`: an error past `size`
    - `struct Flavor { name, tags, data }` with `text()`
    - `parse_archive(&[u8]) -> Result<Vec<Vec<Flavor>>, String>`
    - `first_text(&[Vec<Flavor>]) -> Option<String>`
  - **Input conversions:** `pointer_mask(u8) -> u8`, `keysym(u32) -> u32`, `scroll_wheel(dx: f32, dy: f32, x: u16, y: u16) -> Option<[u8; 58]>`

The archive codec and its tests move here from the probe. The probe's `apple.rs` keeps only `sign_in`, now returning `ServerInit { width, height, field: NameField }`, and re-exports the crate module. `send_text` is renamed `pasteboard`. The deflate level drops from best to default.

- [ ] **Step 1: Apply the diff**

Save this to a file outside the repository and run `git apply <file>`, then delete the file:

```diff
diff --git a/crates/proto-vnc/examples/clipboard_probe/apple.rs b/crates/proto-vnc/examples/clipboard_probe/apple.rs
index 58d3b8c..db38e38 100644
--- a/crates/proto-vnc/examples/clipboard_probe/apple.rs
+++ b/crates/proto-vnc/examples/clipboard_probe/apple.rs
@@ -1,84 +1,20 @@
-//! Apple's own RFB revision, 003.889: its sign-in, the three messages that
-//! start the Mac watching its pasteboard, and the pasteboard messages
-//! themselves. A Mac carries its pasteboard only on this revision; to an RFB
-//! 3.8 viewer it never sends one and ignores ClientCutText.
-//!
-//! The formats follow the measurements in remotex's `docs/apple-vnc-889.md`
-//! and `src/vnc_apple_clipboard.rs` (<https://github.com/andrewtheguy/remotex>,
-//! MIT licence, copyright 2026 Andrew Chen), taken against macOS 26. Nothing
-//! here is documented by Apple.
+//! Signing in on Apple's revision, 003.889, for the probe. The revision's
+//! messages and pasteboard codec live in `halo_proto_vnc::apple`.
 
 use std::time::Duration;
 
-use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress};
+pub use halo_proto_vnc::apple::*;
 use halo_proto_vnc::auth::{ard_response, ArdChallenge, MAX_ARD_KEY_LEN};
 use halo_proto_vnc::messages as m;
 use halo_proto_vnc::VncStream;
 use tokio::io::{AsyncReadExt, AsyncWriteExt};
 use tokio::net::TcpStream;
 
-pub const VERSION: &[u8; 12] = b"RFB 003.889\n";
-/// Shared, plus `0x80`: send Apple's extended ServerInit.
-pub const CLIENT_INIT: u8 = 0x81;
-
-// Client → server.
-pub const SET_MODE: u8 = 0x0a;
-pub const FETCH: u8 = 0x0b;
-pub const AUTO_PASTEBOARD: u8 = 0x15;
-pub const VIEWER_INFO: u8 = 0x21;
-// Both ways: a pasteboard archive.
-pub const PASTEBOARD: u8 = 0x1f;
-// Server → client.
-pub const MISC_STATUS: u8 = 0x14;
-
-/// MiscStatus command: the Mac's pasteboard changed.
-pub const PASTEBOARD_CHANGED: u16 = 2;
-/// Neither end takes a larger archive, compressed or not.
-pub const MAX_ARCHIVE: u32 = 100 * 1024 * 1024;
-const UTF8_TEXT: &str = "public.utf8-plain-text";
-
-/// ServerInit, with the name field's extended structure taken apart.
-#[derive(Debug, Clone, PartialEq, Eq)]
+/// The Mac's desktop size and its extended name field.
 pub struct ServerInit {
     pub width: u16,
     pub height: u16,
-    /// Session flags: 0x01 observe only, 0x02 may control, 0x08 no capture.
-    pub flags: Option<u32>,
-    /// The client message types the Mac accepts, one bit each, most
-    /// significant first.
-    pub commands: Option<[u8; 16]>,
-    pub name: String,
-}
-
-impl ServerInit {
-    /// The extended form is a u16 zero, u32 flags, a 16-byte bitmap, then the
-    /// UTF-8 name. Anything else is a plain name.
-    pub fn from_name_field(width: u16, height: u16, field: &[u8]) -> Self {
-        if field.len() >= 22 && field[0] == 0 && field[1] == 0 {
-            Self {
-                width,
-                height,
-                flags: Some(u32::from_be_bytes([field[2], field[3], field[4], field[5]])),
-                commands: field[6..22].try_into().ok(),
-                name: String::from_utf8_lossy(&field[22..]).into_owned(),
-            }
-        } else {
-            Self {
-                width,
-                height,
-                flags: None,
-                commands: None,
-                name: String::from_utf8_lossy(field).into_owned(),
-            }
-        }
-    }
-
-    /// Whether the Mac says it accepts client message `kind`.
-    pub fn accepts(&self, kind: u8) -> Option<bool> {
-        let bits = self.commands?;
-        let byte = bits.get(usize::from(kind / 8))?;
-        Some(byte >> (7 - kind % 8) & 1 == 1)
-    }
+    pub field: NameField,
 }
 
 /// Connects, answers as 003.889 and signs in with type 30. No reason comes
@@ -155,262 +91,13 @@ pub async fn sign_in(
     }
     let mut field = vec![0u8; len];
     s.read_exact(&mut field).await.map_err(io)?;
-    Ok((s, ServerInit::from_name_field(w, h, &field), banner))
-}
-
-/// `ViewerInfo`: 62 bytes of numbers after its header — viewer class 1,
-/// application 2 (Screen Sharing) version 6.1.0, macOS 26.6.2, and a 32-byte
-/// bitmap of the server messages the viewer handles. Bit 20 (MiscStatus) is
-/// what lets the Mac send pasteboard notifications.
-pub fn viewer_info() -> [u8; 66] {
-    let mut msg = [0u8; 66];
-    msg[0] = VIEWER_INFO;
-    msg[2..4].copy_from_slice(&62u16.to_be_bytes());
-    msg[4..6].copy_from_slice(&1u16.to_be_bytes());
-    let numbers: [u32; 7] = [2, 6, 1, 0, 26, 6, 2];
-    for (i, n) in numbers.iter().enumerate() {
-        let at = 6 + i * 4;
-        msg[at..at + 4].copy_from_slice(&n.to_be_bytes());
-    }
-    // The bitmap Apple's viewer sends.
-    for (at, byte) in [(0, 0xb0), (2, 0x0c), (3, 0x03), (4, 0x90), (10, 0x40)] {
-        msg[34 + at] = byte;
-    }
-    msg
-}
-
-/// `SetMode(control)`.
-pub fn set_mode_control() -> [u8; 4] {
-    [SET_MODE, 0, 0, 1]
-}
-
-/// `AutoPasteboard(start)`: the Mac watches its pasteboard and says when it
-/// changes. Must come after ViewerInfo and SetMode.
-pub fn auto_pasteboard_start() -> [u8; 8] {
-    [AUTO_PASTEBOARD, 0, 0, 1, 0, 0, 0, 0]
-}
-
-/// Asks for the whole pasteboard; the Mac echoes `id` in its reply.
-pub fn fetch(id: u32) -> [u8; 8] {
-    let mut msg = [FETCH, 0, 0, 0, 0, 0, 0, 0];
-    msg[4..].copy_from_slice(&id.to_be_bytes());
-    msg
-}
-
-/// Puts `text` on the Mac's pasteboard: a header, then the archive deflated
-/// with one sync flush.
-pub fn send_text(id: u32, text: &str) -> Vec<u8> {
-    let archive = archive_text(text);
-    let compressed = deflate_sync(&archive);
-    let mut msg = vec![PASTEBOARD, 0, 0, 0];
-    msg.extend_from_slice(&id.to_be_bytes());
-    msg.extend_from_slice(&(archive.len() as u32).to_be_bytes());
-    msg.extend_from_slice(&(compressed.len() as u32).to_be_bytes());
-    msg.extend_from_slice(&compressed);
-    msg
-}
-
-/// One item with one UTF-8 text flavor; empty text is an item with no
-/// flavors, which clears the pasteboard.
-pub fn archive_text(text: &str) -> Vec<u8> {
-    let mut out = Vec::new();
-    if text.is_empty() {
-        out.extend_from_slice(&0u32.to_be_bytes());
-        return out;
-    }
-    let counted = |out: &mut Vec<u8>, bytes: &[u8]| {
-        out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
-        out.extend_from_slice(bytes);
-    };
-    out.extend_from_slice(&1u32.to_be_bytes());
-    counted(&mut out, UTF8_TEXT.as_bytes());
-    out.extend_from_slice(&0u32.to_be_bytes()); // reserved
-    out.extend_from_slice(&0u32.to_be_bytes()); // no tags
-    counted(&mut out, text.as_bytes());
-    out
-}
-
-pub fn deflate_sync(input: &[u8]) -> Vec<u8> {
-    let mut z = Compress::new(Compression::best(), true);
-    let mut out = Vec::with_capacity(input.len() + input.len() / 8 + 64);
-    loop {
-        if out.capacity() - out.len() < 64 {
-            out.reserve(out.capacity().max(64));
-        }
-        let read = z.total_in() as usize;
-        let before = out.len();
-        z.compress_vec(&input[read..], &mut out, FlushCompress::Sync)
-            .expect("deflate");
-        // Done once everything is in and the flush fit with room to spare.
-        if z.total_in() as usize == input.len() && out.capacity() > out.len() {
-            break;
-        }
-        assert!(
-            out.len() > before || (z.total_in() as usize) > read,
-            "deflate made no progress"
-        );
-    }
-    out
-}
-
-/// Inflates a pasteboard archive that should come to `size` bytes.
-pub fn inflate(compressed: &[u8], size: usize) -> Result<Vec<u8>, String> {
-    let mut z = Decompress::new(true);
-    let mut out = Vec::with_capacity(size.max(64));
-    loop {
-        let read = z.total_in() as usize;
-        let before = out.len();
-        if out.len() == out.capacity() {
-            out.reserve(64 * 1024);
-        }
-        z.decompress_vec(&compressed[read..], &mut out, FlushDecompress::Sync)
-            .map_err(|e| format!("inflate: {e}"))?;
-        if z.total_in() as usize == compressed.len() && out.len() < out.capacity() {
-            break;
-        }
-        if out.len() == before && z.total_in() as usize == read {
-            break;
-        }
-        if out.len() > MAX_ARCHIVE as usize {
-            return Err("archive inflates past 100 MiB".into());
-        }
-    }
-    Ok(out)
-}
-
-/// One flavor of one pasteboard item.
-#[derive(Debug, Clone, PartialEq, Eq)]
-pub struct Flavor {
-    pub name: String,
-    pub tags: Vec<(Vec<u8>, Vec<u8>)>,
-    /// Empty: a promise, whose data the Mac sends only on request.
-    pub data: Vec<u8>,
-}
-
-impl Flavor {
-    pub fn text(&self) -> Option<String> {
-        (self.name == UTF8_TEXT).then(|| String::from_utf8_lossy(&self.data).into_owned())
-    }
-}
-
-/// The archive: items, each a u32 flavor count, then per flavor a counted
-/// name, a reserved u32, a u32 count of counted key/value tags, and counted
-/// data. Every count is a big-endian u32.
-pub fn parse_archive(bytes: &[u8]) -> Result<Vec<Vec<Flavor>>, String> {
-    let mut at = 0usize;
-    let u32_at = |at: &mut usize| -> Result<u32, String> {
-        let b = bytes
-            .get(*at..*at + 4)
-            .ok_or_else(|| format!("archive cut short at byte {at}"))?;
-        *at += 4;
-        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
-    };
-    let counted = |at: &mut usize| -> Result<Vec<u8>, String> {
-        let n = u32_at(at)? as usize;
-        let b = bytes
-            .get(*at..*at + n)
-            .ok_or_else(|| format!("a {n}-byte field runs past the archive at byte {at}"))?;
-        *at += n;
-        Ok(b.to_vec())
-    };
-    let mut items = Vec::new();
-    while at < bytes.len() {
-        let flavors = u32_at(&mut at)?;
-        let mut item = Vec::new();
-        for _ in 0..flavors {
-            let name = String::from_utf8_lossy(&counted(&mut at)?).into_owned();
-            u32_at(&mut at)?; // reserved
-            let mut tags = Vec::new();
-            for _ in 0..u32_at(&mut at)? {
-                tags.push((counted(&mut at)?, counted(&mut at)?));
-            }
-            let data = counted(&mut at)?;
-            item.push(Flavor { name, tags, data });
-        }
-        items.push(item);
-    }
-    Ok(items)
-}
-
-#[cfg(test)]
-mod tests {
-    use super::*;
-
-    #[test]
-    fn control_messages_have_their_measured_shapes() {
-        let info = viewer_info();
-        assert_eq!(info[..10], [0x21, 0, 0, 62, 0, 1, 0, 0, 0, 2]);
-        assert_eq!(info[10..22], [0, 0, 0, 6, 0, 0, 0, 1, 0, 0, 0, 0]);
-        assert_eq!(info[22..34], [0, 0, 0, 26, 0, 0, 0, 6, 0, 0, 0, 2]);
-        assert_eq!(info[34..40], [0xb0, 0, 0x0c, 0x03, 0x90, 0]);
-        assert_eq!(info[44], 0x40);
-        assert_eq!(set_mode_control(), [0x0a, 0, 0, 1]);
-        assert_eq!(auto_pasteboard_start(), [0x15, 0, 0, 1, 0, 0, 0, 0]);
-        assert_eq!(fetch(0x1234_5678), [0x0b, 0, 0, 0, 0x12, 0x34, 0x56, 0x78]);
-    }
-
-    #[test]
-    fn sent_text_inflates_to_one_text_flavor() {
-        let msg = send_text(7, "copied ☕");
-        assert_eq!(msg[..8], [0x1f, 0, 0, 0, 0, 0, 0, 7]);
-        let size = u32::from_be_bytes(msg[8..12].try_into().unwrap()) as usize;
-        let clen = u32::from_be_bytes(msg[12..16].try_into().unwrap()) as usize;
-        assert_eq!(msg.len(), 16 + clen);
-        // One sync flush: the stream ends on the empty stored block's marker.
-        assert_eq!(msg[msg.len() - 4..], [0, 0, 0xff, 0xff]);
-        let archive = inflate(&msg[16..], size).unwrap();
-        assert_eq!(archive.len(), size);
-        let items = parse_archive(&archive).unwrap();
-        assert_eq!(items.len(), 1);
-        assert_eq!(items[0][0].text().as_deref(), Some("copied ☕"));
-    }
-
-    #[test]
-    fn empty_text_clears_with_an_item_of_no_flavors() {
-        assert_eq!(archive_text(""), [0, 0, 0, 0]);
-        assert_eq!(parse_archive(&[0, 0, 0, 0]).unwrap(), vec![vec![]]);
-    }
-
-    #[test]
-    fn archive_reads_tags_promises_and_later_items() {
-        let mut a = Vec::new();
-        let counted = |a: &mut Vec<u8>, b: &[u8]| {
-            a.extend((b.len() as u32).to_be_bytes());
-            a.extend(b);
-        };
-        a.extend(2u32.to_be_bytes());
-        counted(&mut a, b"public.rtf");
-        a.extend(0u32.to_be_bytes());
-        a.extend(1u32.to_be_bytes());
-        counted(&mut a, b"k");
-        counted(&mut a, b"v");
-        counted(&mut a, b"{\\rtf1}");
-        counted(&mut a, b"public.html");
-        a.extend([0; 8]);
-        counted(&mut a, b""); // a promise
-        a.extend(archive_text("second"));
-        let items = parse_archive(&a).unwrap();
-        assert_eq!(items.len(), 2);
-        assert_eq!(items[0][0].tags, vec![(b"k".to_vec(), b"v".to_vec())]);
-        assert!(items[0][1].data.is_empty());
-        assert_eq!(items[1][0].text().as_deref(), Some("second"));
-        assert!(parse_archive(&a[..a.len() - 1]).is_err());
-    }
-
-    #[test]
-    fn server_init_name_field_comes_apart() {
-        let mut field = vec![0, 0, 0, 0, 0, 0x52];
-        let mut bits = [0u8; 16];
-        bits[2] = 0x04; // 0x15, AutoPasteboard
-        field.extend(bits);
-        field.extend("Mac mini".as_bytes());
-        let init = ServerInit::from_name_field(1920, 1080, &field);
-        assert_eq!(init.flags, Some(0x52));
-        assert_eq!(init.name, "Mac mini");
-        assert_eq!(init.accepts(AUTO_PASTEBOARD), Some(true));
-        assert_eq!(init.accepts(FETCH), Some(false));
-        let plain = ServerInit::from_name_field(1, 1, b"Halo test");
-        assert_eq!((plain.flags, plain.accepts(0x15)), (None, None));
-        assert_eq!(plain.name, "Halo test");
-    }
+    Ok((
+        s,
+        ServerInit {
+            width: w,
+            height: h,
+            field: NameField::parse(&field),
+        },
+        banner,
+    ))
 }
diff --git a/crates/proto-vnc/examples/clipboard_probe/main.rs b/crates/proto-vnc/examples/clipboard_probe/main.rs
index f431ea0..bca6e5a 100644
--- a/crates/proto-vnc/examples/clipboard_probe/main.rs
+++ b/crates/proto-vnc/examples/clipboard_probe/main.rs
@@ -171,9 +171,9 @@ async fn main() {
         ));
         log(format!(
             "ServerInit: {}x{} {:?}, flags {:?}",
-            init.width, init.height, init.name, init.flags
+            init.width, init.height, init.field.name, init.field.flags
         ));
-        let takes = |kind: u8| match init.accepts(kind) {
+        let takes = |kind: u8| match init.field.accepts(kind) {
             Some(true) => "yes",
             Some(false) => "no",
             None => "unknown (no extended ServerInit)",
@@ -289,9 +289,7 @@ async fn write_loop(
 ) -> std::io::Result<()> {
     if opts.apple889 {
         // In this order, before anything else (Apple's viewer's prelude).
-        let mut prelude = apple::viewer_info().to_vec();
-        prelude.extend(apple::set_mode_control());
-        prelude.extend(apple::auto_pasteboard_start());
+        let prelude = apple::prelude();
         wr.write_all(&prelude).await?;
         log("sent ViewerInfo, SetMode(control) and AutoPasteboard(start)".into());
     }
@@ -344,7 +342,7 @@ async fn send_cut_text(
         log(format!(
             "sent Apple pasteboard (0x1f) {text:?}: paste on the remote to check"
         ));
-        return wr.write_all(&apple::send_text(1, text)).await;
+        return wr.write_all(&apple::pasteboard(1, text)).await;
     }
     let utf8 = opts.utf8;
     let msg = if utf8 {
@@ -721,7 +719,7 @@ mod tests {
     #[tokio::test]
     async fn a_pasteboard_change_is_fetched_and_its_text_printed() {
         let mut wire = vec![apple::MISC_STATUS, 0, 0, 4, 0, 1, 0, 2];
-        wire.extend(apple::send_text(1, "from the Mac"));
+        wire.extend(apple::pasteboard(1, "from the Mac"));
         let (ours, mut theirs) = tokio::io::duplex(4096);
         theirs.write_all(&wire).await.unwrap();
         drop(theirs);
diff --git a/crates/proto-vnc/src/apple.rs b/crates/proto-vnc/src/apple.rs
new file mode 100644
index 0000000..ac7ed18
--- /dev/null
+++ b/crates/proto-vnc/src/apple.rs
@@ -0,0 +1,477 @@
+//! Apple's own RFB revision, 003.889: the extended ServerInit, the three
+//! messages that start the Mac watching its pasteboard, the pasteboard
+//! messages, and the input that differs from RFB 3.8. A Mac carries its
+//! pasteboard only on this revision; to an RFB 3.8 viewer it never sends one
+//! and ignores ClientCutText.
+//!
+//! The formats follow the measurements in remotex's `docs/apple-vnc-889.md`
+//! and `src/vnc_apple_clipboard.rs` (<https://github.com/andrewtheguy/remotex>,
+//! MIT licence, copyright 2026 Andrew Chen), taken against macOS 26, and
+//! Halo's `clipboard_probe` run against a Mac mini. Nothing here is
+//! documented by Apple.
+
+use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress};
+
+use crate::input::MAX_SCROLL_DELTA;
+
+pub const VERSION: &[u8; 12] = b"RFB 003.889\n";
+/// Shared, plus `0x80`: send Apple's extended ServerInit.
+pub const CLIENT_INIT: u8 = 0x81;
+
+// Client → server.
+pub const SET_MODE: u8 = 0x0a;
+pub const FETCH: u8 = 0x0b;
+pub const AUTO_PASTEBOARD: u8 = 0x15;
+pub const SCROLL_WHEEL: u8 = 0x17;
+pub const VIEWER_INFO: u8 = 0x21;
+// Both ways: a pasteboard archive.
+pub const PASTEBOARD: u8 = 0x1f;
+// Server → client.
+pub const MISC_STATUS: u8 = 0x14;
+
+/// MiscStatus command: the Mac's pasteboard changed.
+pub const PASTEBOARD_CHANGED: u16 = 2;
+/// MiscStatus command: nothing was sent for 2 s.
+pub const HEARTBEAT: u16 = 4;
+/// Neither end takes a larger archive, compressed or not.
+pub const MAX_ARCHIVE: u32 = 100 * 1024 * 1024;
+/// The pasteboard flavor Halo reads and writes.
+pub const UTF8_TEXT: &str = "public.utf8-plain-text";
+/// Bytes in a pasteboard message's header, the type byte included.
+pub const PASTEBOARD_HEADER: usize = 16;
+
+/// ServerInit's name field on this revision: a u16 zero, u32 flags, a
+/// 16-byte bitmap of the client messages the Mac accepts, then the UTF-8
+/// name. A field in any other shape is a plain name.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct NameField {
+    /// Session flags: 0x01 observe only, 0x02 may control, 0x08 no capture.
+    pub flags: Option<u32>,
+    /// One bit per client message type, most significant bit first.
+    pub accepted: Option<[u8; 16]>,
+    pub name: String,
+}
+
+impl NameField {
+    pub fn parse(field: &[u8]) -> Self {
+        if field.len() >= 22 && field[0] == 0 && field[1] == 0 {
+            Self {
+                flags: Some(u32::from_be_bytes([field[2], field[3], field[4], field[5]])),
+                accepted: field[6..22].try_into().ok(),
+                name: String::from_utf8_lossy(&field[22..]).into_owned(),
+            }
+        } else {
+            Self {
+                flags: None,
+                accepted: None,
+                name: String::from_utf8_lossy(field).into_owned(),
+            }
+        }
+    }
+
+    /// Whether the Mac says it accepts client message `kind`; `None` without
+    /// the extended field.
+    pub fn accepts(&self, kind: u8) -> Option<bool> {
+        let bits = self.accepted?;
+        let byte = bits.get(usize::from(kind / 8))?;
+        Some(byte >> (7 - kind % 8) & 1 == 1)
+    }
+}
+
+/// The name field a Mac sends: flags, then `accepted` as a bitmap, then the
+/// name. For test servers.
+pub fn name_field(flags: u32, accepted: &[u8], name: &str) -> Vec<u8> {
+    let mut bits = [0u8; 16];
+    for &kind in accepted {
+        bits[usize::from(kind / 8)] |= 0x80 >> (kind % 8);
+    }
+    let mut out = vec![0, 0];
+    out.extend_from_slice(&flags.to_be_bytes());
+    out.extend_from_slice(&bits);
+    out.extend_from_slice(name.as_bytes());
+    out
+}
+
+/// `ViewerInfo`: 62 bytes of numbers after its header — viewer class 1,
+/// application 2 (Screen Sharing) version 6.1.0, macOS 26.6.2, and a 32-byte
+/// bitmap of the server messages the viewer handles. Bit 20 (MiscStatus) is
+/// what lets the Mac send pasteboard notifications.
+pub fn viewer_info() -> [u8; 66] {
+    let mut msg = [0u8; 66];
+    msg[0] = VIEWER_INFO;
+    msg[2..4].copy_from_slice(&62u16.to_be_bytes());
+    msg[4..6].copy_from_slice(&1u16.to_be_bytes());
+    let numbers: [u32; 7] = [2, 6, 1, 0, 26, 6, 2];
+    for (i, n) in numbers.iter().enumerate() {
+        let at = 6 + i * 4;
+        msg[at..at + 4].copy_from_slice(&n.to_be_bytes());
+    }
+    // The bitmap Apple's viewer sends.
+    for (at, byte) in [(0, 0xb0), (2, 0x0c), (3, 0x03), (4, 0x90), (10, 0x40)] {
+        msg[34 + at] = byte;
+    }
+    msg
+}
+
+/// `SetMode(control)`.
+pub fn set_mode_control() -> [u8; 4] {
+    [SET_MODE, 0, 0, 1]
+}
+
+/// `AutoPasteboard(start)`: the Mac watches its pasteboard and says when it
+/// changes. Must come after ViewerInfo and SetMode.
+pub fn auto_pasteboard_start() -> [u8; 8] {
+    [AUTO_PASTEBOARD, 0, 0, 1, 0, 0, 0, 0]
+}
+
+/// ViewerInfo, SetMode(control) and AutoPasteboard(start), in that order:
+/// what switches the Mac's pasteboard notifications on.
+pub fn prelude() -> Vec<u8> {
+    let mut out = viewer_info().to_vec();
+    out.extend_from_slice(&set_mode_control());
+    out.extend_from_slice(&auto_pasteboard_start());
+    out
+}
+
+/// A MiscStatus message carrying `command`. For test servers.
+pub fn misc_status(command: u16) -> [u8; 8] {
+    let c = command.to_be_bytes();
+    [MISC_STATUS, 0, 0, 4, 0, 1, c[0], c[1]]
+}
+
+/// Asks for the whole pasteboard; the Mac echoes `id` in its reply.
+pub fn fetch(id: u32) -> [u8; 8] {
+    let mut msg = [FETCH, 0, 0, 0, 0, 0, 0, 0];
+    msg[4..].copy_from_slice(&id.to_be_bytes());
+    msg
+}
+
+/// A pasteboard message holding `text`: the header, then the archive
+/// deflated with one sync flush. The Mac ignores `id` in what it receives
+/// and echoes a fetch's id in what it sends.
+pub fn pasteboard(id: u32, text: &str) -> Vec<u8> {
+    let archive = archive_text(text);
+    let compressed = deflate_sync(&archive);
+    let mut msg = vec![PASTEBOARD, 0, 0, 0];
+    msg.extend_from_slice(&id.to_be_bytes());
+    msg.extend_from_slice(&(archive.len() as u32).to_be_bytes());
+    msg.extend_from_slice(&(compressed.len() as u32).to_be_bytes());
+    msg.extend_from_slice(&compressed);
+    msg
+}
+
+/// One item with one UTF-8 text flavor; empty text is an item with no
+/// flavors, which clears the pasteboard.
+pub fn archive_text(text: &str) -> Vec<u8> {
+    let mut out = Vec::new();
+    if text.is_empty() {
+        out.extend_from_slice(&0u32.to_be_bytes());
+        return out;
+    }
+    let counted = |out: &mut Vec<u8>, bytes: &[u8]| {
+        out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
+        out.extend_from_slice(bytes);
+    };
+    out.extend_from_slice(&1u32.to_be_bytes());
+    counted(&mut out, UTF8_TEXT.as_bytes());
+    out.extend_from_slice(&0u32.to_be_bytes()); // reserved
+    out.extend_from_slice(&0u32.to_be_bytes()); // no tags
+    counted(&mut out, text.as_bytes());
+    out
+}
+
+/// zlib with one sync flush, as the Mac sends and expects.
+pub fn deflate_sync(input: &[u8]) -> Vec<u8> {
+    let mut z = Compress::new(Compression::default(), true);
+    let mut out = Vec::with_capacity(input.len() + input.len() / 8 + 64);
+    loop {
+        if out.capacity() - out.len() < 64 {
+            out.reserve(out.capacity().max(64));
+        }
+        let read = z.total_in() as usize;
+        let before = out.len();
+        z.compress_vec(&input[read..], &mut out, FlushCompress::Sync)
+            .expect("deflate into a growing buffer");
+        // Done once everything is in and the flush fit with room to spare.
+        if z.total_in() as usize == input.len() && out.capacity() > out.len() {
+            break;
+        }
+        assert!(
+            out.len() > before || (z.total_in() as usize) > read,
+            "deflate made no progress"
+        );
+    }
+    out
+}
+
+/// Inflates a pasteboard archive declared to be `size` bytes. More than
+/// `size` (or [`MAX_ARCHIVE`]) is an error, so a lying header can't make it
+/// allocate without bound.
+pub fn inflate(compressed: &[u8], size: usize) -> Result<Vec<u8>, String> {
+    let limit = size.min(MAX_ARCHIVE as usize);
+    let mut z = Decompress::new(true);
+    // One spare byte shows whether the stream runs past `limit`.
+    let mut out = Vec::with_capacity(limit + 1);
+    loop {
+        let read = z.total_in() as usize;
+        let before = out.len();
+        z.decompress_vec(&compressed[read..], &mut out, FlushDecompress::Sync)
+            .map_err(|e| format!("inflate: {e}"))?;
+        if out.len() > limit {
+            return Err(format!("archive inflates past its {limit} bytes"));
+        }
+        if z.total_in() as usize == compressed.len() || out.len() == before {
+            break;
+        }
+    }
+    Ok(out)
+}
+
+/// One flavor of one pasteboard item.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct Flavor {
+    pub name: String,
+    pub tags: Vec<(Vec<u8>, Vec<u8>)>,
+    /// Empty: a promise, whose data the Mac sends only on request.
+    pub data: Vec<u8>,
+}
+
+impl Flavor {
+    pub fn text(&self) -> Option<String> {
+        (self.name == UTF8_TEXT).then(|| String::from_utf8_lossy(&self.data).into_owned())
+    }
+}
+
+/// The archive: items, each a u32 flavor count, then per flavor a counted
+/// name, a reserved u32, a u32 count of counted key/value tags, and counted
+/// data. Every count is a big-endian u32.
+pub fn parse_archive(bytes: &[u8]) -> Result<Vec<Vec<Flavor>>, String> {
+    let mut at = 0usize;
+    let u32_at = |at: &mut usize| -> Result<u32, String> {
+        let b = bytes
+            .get(*at..*at + 4)
+            .ok_or_else(|| format!("archive cut short at byte {at}"))?;
+        *at += 4;
+        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
+    };
+    let counted = |at: &mut usize| -> Result<Vec<u8>, String> {
+        let n = u32_at(at)? as usize;
+        let end = at.checked_add(n).ok_or("field length overflows")?;
+        let b = bytes
+            .get(*at..end)
+            .ok_or_else(|| format!("a {n}-byte field runs past the archive at byte {at}"))?;
+        *at = end;
+        Ok(b.to_vec())
+    };
+    let mut items = Vec::new();
+    while at < bytes.len() {
+        let flavors = u32_at(&mut at)?;
+        let mut item = Vec::new();
+        for _ in 0..flavors {
+            let name = String::from_utf8_lossy(&counted(&mut at)?).into_owned();
+            u32_at(&mut at)?; // reserved
+            let mut tags = Vec::new();
+            for _ in 0..u32_at(&mut at)? {
+                tags.push((counted(&mut at)?, counted(&mut at)?));
+            }
+            let data = counted(&mut at)?;
+            item.push(Flavor { name, tags, data });
+        }
+        items.push(item);
+    }
+    Ok(items)
+}
+
+/// The first item's UTF-8 text, if it has any.
+pub fn first_text(items: &[Vec<Flavor>]) -> Option<String> {
+    items.first()?.iter().find_map(Flavor::text)
+}
+
+/// The pointer mask as this revision reads it: macOS button numbers, so
+/// RFB's middle (bit 1) and right (bit 2) trade places.
+pub fn pointer_mask(mask: u8) -> u8 {
+    (mask & !0b110) | (mask & 0b010) << 1 | (mask & 0b100) >> 1
+}
+
+/// The keysym to send on this revision. The Mac maps Alt (and Super) to
+/// Command and Meta to Option, so Alt keys go as Meta.
+pub fn keysym(sym: u32) -> u32 {
+    match sym {
+        0xffe9 => 0xffe7, // Alt_L → Meta_L
+        0xffea => 0xffe8, // Alt_R → Meta_R
+        other => other,
+    }
+}
+
+/// Apple's scroll-wheel event (message `0x17`, kind 11) for a scroll of
+/// `dx`, `dy` points at `x`, `y`. Halo's positive `dy` is down and `dx`
+/// right; the Mac's positive is up and left. The distance goes as points,
+/// a tenth of it as lines, marked continuous. `None` for non-finite deltas.
+pub fn scroll_wheel(dx: f32, dy: f32, x: u16, y: u16) -> Option<[u8; 58]> {
+    if !dx.is_finite() || !dy.is_finite() {
+        return None;
+    }
+    let points = [
+        -dx.clamp(-MAX_SCROLL_DELTA, MAX_SCROLL_DELTA),
+        -dy.clamp(-MAX_SCROLL_DELTA, MAX_SCROLL_DELTA),
+        0.0,
+    ];
+    let mut msg = [0u8; 58];
+    msg[0] = SCROLL_WHEEL;
+    msg[2..4].copy_from_slice(&54u16.to_be_bytes());
+    msg[4..6].copy_from_slice(&1u16.to_be_bytes());
+    msg[6..8].copy_from_slice(&11u16.to_be_bytes());
+    for (i, p) in points.iter().enumerate() {
+        let lines = p / 10.0;
+        let at = 8 + i * 2;
+        msg[at..at + 2].copy_from_slice(&(lines.round() as i16).to_be_bytes());
+        let at = 14 + i * 4;
+        msg[at..at + 4].copy_from_slice(&((lines * 65536.0).round() as i32).to_be_bytes());
+        let at = 26 + i * 4;
+        msg[at..at + 4].copy_from_slice(&(p.round() as i32).to_be_bytes());
+    }
+    // Phase, momentum phase and scroll count stay 0; flags: continuous.
+    msg[50..54].copy_from_slice(&2u32.to_be_bytes());
+    msg[54..56].copy_from_slice(&x.to_be_bytes());
+    msg[56..58].copy_from_slice(&y.to_be_bytes());
+    Some(msg)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn control_messages_have_their_measured_shapes() {
+        let info = viewer_info();
+        assert_eq!(info[..10], [0x21, 0, 0, 62, 0, 1, 0, 0, 0, 2]);
+        assert_eq!(info[10..22], [0, 0, 0, 6, 0, 0, 0, 1, 0, 0, 0, 0]);
+        assert_eq!(info[22..34], [0, 0, 0, 26, 0, 0, 0, 6, 0, 0, 0, 2]);
+        assert_eq!(info[34..40], [0xb0, 0, 0x0c, 0x03, 0x90, 0]);
+        assert_eq!(info[44], 0x40);
+        assert_eq!(set_mode_control(), [0x0a, 0, 0, 1]);
+        assert_eq!(auto_pasteboard_start(), [0x15, 0, 0, 1, 0, 0, 0, 0]);
+        assert_eq!(prelude().len(), 66 + 4 + 8);
+        assert_eq!(prelude()[66..70], set_mode_control());
+        assert_eq!(fetch(0x1234_5678), [0x0b, 0, 0, 0, 0x12, 0x34, 0x56, 0x78]);
+        assert_eq!(misc_status(2), [0x14, 0, 0, 4, 0, 1, 0, 2]);
+    }
+
+    #[test]
+    fn sent_text_inflates_to_one_text_flavor() {
+        let msg = pasteboard(7, "copied ☕");
+        assert_eq!(msg[..8], [0x1f, 0, 0, 0, 0, 0, 0, 7]);
+        let size = u32::from_be_bytes(msg[8..12].try_into().unwrap()) as usize;
+        let clen = u32::from_be_bytes(msg[12..16].try_into().unwrap()) as usize;
+        assert_eq!(msg.len(), PASTEBOARD_HEADER + clen);
+        // One sync flush: the stream ends on the empty stored block's marker.
+        assert_eq!(msg[msg.len() - 4..], [0, 0, 0xff, 0xff]);
+        let archive = inflate(&msg[16..], size).unwrap();
+        assert_eq!(archive.len(), size);
+        let items = parse_archive(&archive).unwrap();
+        assert_eq!(items.len(), 1);
+        assert_eq!(first_text(&items).as_deref(), Some("copied ☕"));
+    }
+
+    #[test]
+    fn inflate_refuses_more_than_the_declared_size() {
+        let msg = pasteboard(1, "a longer piece of text");
+        let size = u32::from_be_bytes(msg[8..12].try_into().unwrap()) as usize;
+        assert!(inflate(&msg[16..], size).is_ok());
+        assert!(inflate(&msg[16..], size - 1).is_err());
+        assert!(inflate(b"not zlib", 100).is_err());
+    }
+
+    #[test]
+    fn empty_text_clears_with_an_item_of_no_flavors() {
+        assert_eq!(archive_text(""), [0, 0, 0, 0]);
+        let items = parse_archive(&[0, 0, 0, 0]).unwrap();
+        assert_eq!(items, vec![vec![]]);
+        assert_eq!(first_text(&items), None);
+    }
+
+    #[test]
+    fn archive_reads_tags_promises_and_later_items() {
+        let mut a = Vec::new();
+        let counted = |a: &mut Vec<u8>, b: &[u8]| {
+            a.extend((b.len() as u32).to_be_bytes());
+            a.extend(b);
+        };
+        a.extend(2u32.to_be_bytes());
+        counted(&mut a, b"public.rtf");
+        a.extend(0u32.to_be_bytes());
+        a.extend(1u32.to_be_bytes());
+        counted(&mut a, b"k");
+        counted(&mut a, b"v");
+        counted(&mut a, b"{\\rtf1}");
+        counted(&mut a, b"public.html");
+        a.extend([0; 8]);
+        counted(&mut a, b""); // a promise
+        a.extend(archive_text("second"));
+        let items = parse_archive(&a).unwrap();
+        assert_eq!(items.len(), 2);
+        assert_eq!(items[0][0].tags, vec![(b"k".to_vec(), b"v".to_vec())]);
+        assert!(items[0][1].data.is_empty());
+        // Only the first item counts, and it has no text.
+        assert_eq!(first_text(&items), None);
+        assert_eq!(items[1][0].text().as_deref(), Some("second"));
+        assert!(parse_archive(&a[..a.len() - 1]).is_err());
+        assert!(parse_archive(&[0, 0, 0, 1, 0xff, 0xff, 0xff, 0xff]).is_err());
+    }
+
+    #[test]
+    fn the_name_field_comes_apart_and_back_together() {
+        let field = name_field(0x52, &[AUTO_PASTEBOARD, VIEWER_INFO], "Mac mini");
+        let parsed = NameField::parse(&field);
+        assert_eq!(parsed.flags, Some(0x52));
+        assert_eq!(parsed.name, "Mac mini");
+        assert_eq!(parsed.accepted.unwrap()[2], 0x04); // 0x15
+        assert_eq!(parsed.accepts(AUTO_PASTEBOARD), Some(true));
+        assert_eq!(parsed.accepts(VIEWER_INFO), Some(true));
+        assert_eq!(parsed.accepts(FETCH), Some(false));
+        let plain = NameField::parse(b"Halo test");
+        assert_eq!((plain.flags, plain.accepts(0x15)), (None, None));
+        assert_eq!(plain.name, "Halo test");
+    }
+
+    #[test]
+    fn right_and_middle_trade_places() {
+        assert_eq!(pointer_mask(0b001), 0b001);
+        assert_eq!(pointer_mask(0b010), 0b100);
+        assert_eq!(pointer_mask(0b100), 0b010);
+        assert_eq!(pointer_mask(0b111), 0b111);
+        assert_eq!(pointer_mask(0b1000_0101), 0b1000_0011);
+    }
+
+    #[test]
+    fn alt_goes_as_meta() {
+        assert_eq!(keysym(0xffe9), 0xffe7);
+        assert_eq!(keysym(0xffea), 0xffe8);
+        assert_eq!(keysym(0xffeb), 0xffeb); // Super stays Command
+        assert_eq!(keysym(0x61), 0x61);
+    }
+
+    #[test]
+    fn scroll_goes_as_points_and_tenths_of_lines() {
+        // 40 points right and 25 down, at (300, 200).
+        let msg = scroll_wheel(40.0, 25.0, 300, 200).unwrap();
+        assert_eq!(msg[..8], [0x17, 0, 0, 54, 0, 1, 0, 11]);
+        let i16_at = |at: usize| i16::from_be_bytes([msg[at], msg[at + 1]]);
+        let i32_at = |at: usize| i32::from_be_bytes(msg[at..at + 4].try_into().unwrap());
+        // Horizontal, vertical, third; left and up are positive.
+        assert_eq!((i16_at(8), i16_at(10), i16_at(12)), (-4, -3, 0));
+        assert_eq!((i32_at(14), i32_at(18)), (-4 * 65536, -163_840));
+        assert_eq!((i32_at(26), i32_at(30), i32_at(34)), (-40, -25, 0));
+        assert_eq!((i32_at(38), i32_at(42), i32_at(46)), (0, 0, 0));
+        assert_eq!(i32_at(50), 2);
+        assert_eq!(msg[54..], [1, 44, 0, 200]);
+        // Clamped, and nothing for non-finite deltas.
+        let big = scroll_wheel(0.0, -1.0e9, 0, 0).unwrap();
+        assert_eq!(i32_at_of(&big, 30), MAX_SCROLL_DELTA as i32);
+        assert!(scroll_wheel(f32::NAN, 0.0, 0, 0).is_none());
+    }
+
+    fn i32_at_of(msg: &[u8], at: usize) -> i32 {
+        i32::from_be_bytes(msg[at..at + 4].try_into().unwrap())
+    }
+}
diff --git a/crates/proto-vnc/src/lib.rs b/crates/proto-vnc/src/lib.rs
index 2017b4e..696e904 100644
--- a/crates/proto-vnc/src/lib.rs
+++ b/crates/proto-vnc/src/lib.rs
@@ -1,6 +1,7 @@
 //! RFB (VNC) client for Halo, including Apple Screen Sharing's ARD sign-in.
 #![forbid(unsafe_code)]
 
+pub mod apple;
 pub mod auth;
 pub mod client;
 pub mod decode;
```

- [ ] **Step 2: Run the task's tests**

Run: `cargo test -p halo-proto-vnc`
Expected: the library's unit tests `39 passed` (9 new in `apple::tests`), `tests/client.rs` `19 passed`, and the probe's `6 passed` (its 5 codec tests moved to the library).

- [ ] **Step 3: Run the Rust gate**

Run the three commands under Global Constraints. All must pass with no warnings.

- [ ] **Step 4: Commit**

```bash
git add -A
git commit -m "feat(vnc): an apple module for Apple's RFB 003.889" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

Check first that `git status` shows no `probe-*.log` staged; they must stay untracked.

### Task 2: Answering a Mac in Apple's revision

**Files:**
- Modify: `crates/proto-vnc/src/client.rs`:
  - `ConnectParams::apple`
  - `greet` replies 003.889
  - `finish` handles a reason-less refusal, ClientInit `0x81` and the extended name field
  - `AppleFeatures` and `Authed::apple()`
  - `start` sends `apple::prelude()` first
- Modify: `crates/proto-vnc/src/lib.rs` (exports `AppleFeatures`)
- Modify: `crates/vnc-testserver/src/lib.rs`:
  - `TestVncConfig::apple_accepts` and `APPLE_ACCEPTS`
  - `VncLog::versions` and `VncLog::received`
  - accepts a 003.889 reply, refuses without a reason on it, sends the extended ServerInit, reads ViewerInfo, SetMode and AutoPasteboard
- Modify: `crates/proto-vnc/examples/clipboard_probe/main.rs` (signs in through the client); delete `crates/proto-vnc/examples/clipboard_probe/apple.rs`
- Test: `crates/proto-vnc/tests/client.rs`

**Interfaces:**
- Consumes: Task 1's `apple` module.
- Produces:
  - **Client options and features:**
    - `ConnectParams { apple: bool, .. }`, false by default; `connect_stream` never sets it
    - `pub struct AppleFeatures { pub clipboard: bool, pub scroll: bool }` (Copy, Default, Eq)
    - `Authed::apple(&self) -> Option<AppleFeatures>`: `Some` only on 003.889. `clipboard` is set when the Mac accepts `VIEWER_INFO`, `SET_MODE`, `AUTO_PASTEBOARD`, `FETCH` and `PASTEBOARD`; `scroll` when it accepts `SCROLL_WHEEL`.
    - A refusal on 003.889 is `VncError::AuthFailed(String::new())`.
  - **Test server:**
    - `TestVncConfig::apple_accepts: Vec<u8>`, defaulting to `TestVncConfig::APPLE_ACCEPTS`
    - `VncLog::versions: Vec<String>`, such as `"RFB 003.889"`
    - `VncLog::received: Vec<u8>`, every client message type in order
  - **Test helpers in `tests/client.rs`:** `apple_server_config()`, `apple_params(&TestVncServer)`, `open_apple(&TestVncServer, &Arc<Framebuffer>)`

- [ ] **Step 1: Apply the diff**

Save this to a file outside the repository and run `git apply <file>`, then delete the file:

```diff
diff --git a/crates/proto-vnc/examples/clipboard_probe/apple.rs b/crates/proto-vnc/examples/clipboard_probe/apple.rs
deleted file mode 100644
index db38e38..0000000
--- a/crates/proto-vnc/examples/clipboard_probe/apple.rs
+++ /dev/null
@@ -1,103 +0,0 @@
-//! Signing in on Apple's revision, 003.889, for the probe. The revision's
-//! messages and pasteboard codec live in `halo_proto_vnc::apple`.
-
-use std::time::Duration;
-
-pub use halo_proto_vnc::apple::*;
-use halo_proto_vnc::auth::{ard_response, ArdChallenge, MAX_ARD_KEY_LEN};
-use halo_proto_vnc::messages as m;
-use halo_proto_vnc::VncStream;
-use tokio::io::{AsyncReadExt, AsyncWriteExt};
-use tokio::net::TcpStream;
-
-/// The Mac's desktop size and its extended name field.
-pub struct ServerInit {
-    pub width: u16,
-    pub height: u16,
-    pub field: NameField,
-}
-
-/// Connects, answers as 003.889 and signs in with type 30. No reason comes
-/// with a refusal on this revision.
-pub async fn sign_in(
-    host: &str,
-    port: u16,
-    user: &str,
-    password: &str,
-) -> Result<(Box<dyn VncStream>, ServerInit, String), String> {
-    let step = Duration::from_secs(15);
-    let tcp = tokio::time::timeout(step, TcpStream::connect((host, port)))
-        .await
-        .map_err(|_| "connect timed out".to_owned())?
-        .map_err(|e| format!("connect: {e}"))?;
-    let _ = tcp.set_nodelay(true);
-    let mut s: Box<dyn VncStream> = Box::new(tcp);
-    let io = |e: std::io::Error| format!("sign-in: {e}");
-
-    let mut version = [0u8; 12];
-    s.read_exact(&mut version).await.map_err(io)?;
-    let banner = String::from_utf8_lossy(&version).trim_end().to_owned();
-    if &version[..8] != b"RFB 003." {
-        return Err(format!("not RFB: {banner:?}"));
-    }
-    s.write_all(VERSION).await.map_err(io)?;
-    let n = s.read_u8().await.map_err(io)?;
-    let mut offered = vec![0u8; usize::from(n)];
-    s.read_exact(&mut offered).await.map_err(io)?;
-    if !offered.contains(&m::SEC_ARD) {
-        return Err(format!(
-            "the Mac didn't offer type 30 to 003.889 (offered {offered:?})"
-        ));
-    }
-    s.write_all(&[m::SEC_ARD]).await.map_err(io)?;
-    let generator = s.read_u16().await.map_err(io)?;
-    let key_len = usize::from(s.read_u16().await.map_err(io)?);
-    if key_len == 0 || key_len > MAX_ARD_KEY_LEN {
-        return Err(format!("bad type-30 key length {key_len}"));
-    }
-    let mut prime = vec![0u8; key_len];
-    let mut server_pub = vec![0u8; key_len];
-    s.read_exact(&mut prime).await.map_err(io)?;
-    s.read_exact(&mut server_pub).await.map_err(io)?;
-    let ch = ArdChallenge {
-        generator,
-        key_len,
-        prime,
-        server_pub,
-    };
-    let (user, password) = (user.to_owned(), password.to_owned());
-    let reply = tokio::task::spawn_blocking(move || ard_response(&ch, &user, &password))
-        .await
-        .map_err(|e| e.to_string())?
-        .map_err(|e| e.to_string())?;
-    s.write_all(&reply).await.map_err(io)?;
-    let result = s.read_u32().await.map_err(io)?;
-    if result != 0 {
-        return Err(format!(
-            "the Mac refused the sign-in (result {result}): a wrong password, or the user lacks Screen Sharing access"
-        ));
-    }
-
-    s.write_all(&[CLIENT_INIT]).await.map_err(io)?;
-    let (w, h) = (
-        s.read_u16().await.map_err(io)?,
-        s.read_u16().await.map_err(io)?,
-    );
-    let mut pf = [0u8; 16];
-    s.read_exact(&mut pf).await.map_err(io)?;
-    let len = s.read_u32().await.map_err(io)? as usize;
-    if len > 4096 {
-        return Err(format!("ServerInit name of {len} bytes"));
-    }
-    let mut field = vec![0u8; len];
-    s.read_exact(&mut field).await.map_err(io)?;
-    Ok((
-        s,
-        ServerInit {
-            width: w,
-            height: h,
-            field: NameField::parse(&field),
-        },
-        banner,
-    ))
-}
diff --git a/crates/proto-vnc/examples/clipboard_probe/main.rs b/crates/proto-vnc/examples/clipboard_probe/main.rs
index bca6e5a..7b75469 100644
--- a/crates/proto-vnc/examples/clipboard_probe/main.rs
+++ b/crates/proto-vnc/examples/clipboard_probe/main.rs
@@ -15,7 +15,7 @@
 //!
 //! Options:
 //! - `--apple889`: speak Apple's own revision, RFB 003.889, as Apple's viewer
-//!   does, and start the Mac watching its pasteboard (see `apple.rs`). The Mac
+//!   does, and start the Mac watching its pasteboard (`halo_proto_vnc::apple`). The Mac
 //!   then says when its pasteboard changes, the probe fetches it and prints its
 //!   flavors, and the marker and typed lines go to the Mac's pasteboard in
 //!   Apple's format. Needs `HALO_VNC_USER`.
@@ -39,8 +39,7 @@ use std::path::PathBuf;
 use std::sync::Arc;
 use std::time::{Duration, Instant};
 
-mod apple;
-
+use halo_proto_vnc::apple;
 use halo_proto_vnc::messages as m;
 use halo_proto_vnc::{connect, ConnectParams, VncStream};
 use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
@@ -161,49 +160,26 @@ async fn main() {
         println!("{:>8.3}  {line}", start.elapsed().as_secs_f64());
     });
 
-    let (stream, size) = if opts.apple889 {
-        let user = user.expect("--apple889 needs HALO_VNC_USER");
-        let (stream, init, banner) = apple::sign_in(host, port, user, password)
-            .await
-            .unwrap_or_else(|e| panic!("{e}"));
-        log(format!(
-            "connected to {host}:{port} ({banner}), answered RFB 003.889, signed in with type 30"
-        ));
-        log(format!(
-            "ServerInit: {}x{} {:?}, flags {:?}",
-            init.width, init.height, init.field.name, init.field.flags
-        ));
-        let takes = |kind: u8| match init.field.accepts(kind) {
-            Some(true) => "yes",
-            Some(false) => "no",
-            None => "unknown (no extended ServerInit)",
-        };
-        log(format!(
-            "the Mac accepts ViewerInfo: {}, SetMode: {}, AutoPasteboard: {}, fetch: {}, pasteboard: {}",
-            takes(apple::VIEWER_INFO),
-            takes(apple::SET_MODE),
-            takes(apple::AUTO_PASTEBOARD),
-            takes(apple::FETCH),
-            takes(apple::PASTEBOARD),
-        ));
-        (stream, (init.width, init.height))
-    } else {
-        sign_in_38(host, port, user, password, &log).await
-    };
+    if opts.apple889 && user.is_none() {
+        panic!("--apple889 needs HALO_VNC_USER");
+    }
+    let (stream, size) = sign_in(host, port, user, password, opts.apple889, &log).await;
     listen(stream, size, &opts, log).await;
 }
 
-/// Standard RFB 3.8, as Halo speaks it today.
-async fn sign_in_38(
+/// Signs in as Halo does: RFB 3.8, or with `apple`, Apple's 003.889 where
+/// the Mac announces it.
+async fn sign_in(
     host: &str,
     port: u16,
     user: Option<&String>,
     password: &str,
+    apple: bool,
     log: &Log,
 ) -> (Box<dyn VncStream>, (u16, u16)) {
-    let hs = connect(&ConnectParams::new(host.to_owned(), port))
-        .await
-        .expect("connect");
+    let mut params = ConnectParams::new(host.to_owned(), port);
+    params.apple = apple;
+    let hs = connect(&params).await.expect("connect");
     let offered = hs.offered().to_vec();
     log(format!(
         "connected to {host}:{port}; security types offered {offered:?}"
@@ -223,6 +199,11 @@ async fn sign_in_38(
         "signed in: {}x{} \"{}\"",
         authed.width, authed.height, authed.name
     ));
+    match (apple, authed.apple()) {
+        (false, _) => {}
+        (true, Some(features)) => log(format!("speaking RFB 003.889; the Mac takes {features:?}")),
+        (true, None) => panic!("the server didn't announce RFB 003.889"),
+    }
     let size = (authed.width, authed.height);
     (authed.into_stream(), size)
 }
diff --git a/crates/proto-vnc/src/client.rs b/crates/proto-vnc/src/client.rs
index cc81694..0920272 100644
--- a/crates/proto-vnc/src/client.rs
+++ b/crates/proto-vnc/src/client.rs
@@ -16,6 +16,7 @@ use tokio::task::AbortHandle;
 use tokio::time::{timeout, timeout_at, Instant};
 use zeroize::Zeroizing;
 
+use crate::apple::{self, NameField};
 use crate::auth::{ard_response, vnc_response, ArdChallenge, AuthError, MAX_ARD_KEY_LEN};
 use crate::decode::{cursor_len, cursor_rgba, raw_len};
 use crate::messages as m;
@@ -41,6 +42,10 @@ pub struct ConnectParams {
     pub port: u16,
     /// Covers name lookup, TCP connect, and each sign-in step.
     pub timeout: Duration,
+    /// Answer a Mac that announces `RFB 003.889` in its own revision, which
+    /// carries the pasteboard. Only for type-30 sign-in; other servers and
+    /// versions still get 3.8.
+    pub apple: bool,
 }
 
 impl ConnectParams {
@@ -51,6 +56,7 @@ impl ConnectParams {
             host: host.into(),
             port,
             timeout: Self::DEFAULT_TIMEOUT,
+            apple: false,
         }
     }
 }
@@ -66,6 +72,8 @@ pub struct Handshake {
     stream: Box<dyn VncStream>,
     offered: Vec<u8>,
     step: Duration,
+    /// Speaking Apple's 003.889.
+    apple: bool,
 }
 
 /// Signed in and initialised: the server's desktop size and name.
@@ -74,6 +82,35 @@ pub struct Authed {
     pub width: u16,
     pub height: u16,
     pub name: String,
+    apple: Option<AppleFeatures>,
+}
+
+/// What a Mac on Apple's revision takes, from its extended ServerInit.
+#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
+pub struct AppleFeatures {
+    /// It accepts ViewerInfo, SetMode, AutoPasteboard, the fetch and the
+    /// pasteboard message: the pasteboard is synced.
+    pub clipboard: bool,
+    /// It accepts Apple's scroll-wheel event.
+    pub scroll: bool,
+}
+
+impl AppleFeatures {
+    fn from_field(field: &NameField) -> Self {
+        let takes = |kind| field.accepts(kind) == Some(true);
+        Self {
+            clipboard: [
+                apple::VIEWER_INFO,
+                apple::SET_MODE,
+                apple::AUTO_PASTEBOARD,
+                apple::FETCH,
+                apple::PASTEBOARD,
+            ]
+            .into_iter()
+            .all(takes),
+            scroll: takes(apple::SCROLL_WHEEL),
+        }
+    }
 }
 
 /// Something the reader task saw, besides pixels.
@@ -134,7 +171,7 @@ pub async fn connect(params: &ConnectParams) -> Result<Handshake, VncError> {
         .with_interval(Duration::from_secs(10))
         .with_retries(3);
     let _ = SockRef::from(&stream).set_tcp_keepalive(&keepalive);
-    greet_by(Box::new(stream), deadline, params.timeout).await
+    greet_by(Box::new(stream), deadline, params.timeout, params.apple).await
 }
 
 /// Agrees on RFB 3.8 over a stream the caller opened and reads the offered
@@ -143,15 +180,16 @@ pub async fn connect_stream(
     stream: impl VncStream,
     timeout: Duration,
 ) -> Result<Handshake, VncError> {
-    greet_by(Box::new(stream), Instant::now() + timeout, timeout).await
+    greet_by(Box::new(stream), Instant::now() + timeout, timeout, false).await
 }
 
 async fn greet_by(
     mut stream: Box<dyn VncStream>,
     deadline: Instant,
     step: Duration,
+    apple: bool,
 ) -> Result<Handshake, VncError> {
-    let offered = match timeout_at(deadline, greet(&mut stream)).await {
+    let (offered, apple) = match timeout_at(deadline, greet(&mut stream, apple)).await {
         Err(_) => return Err(VncError::Timeout),
         Ok(r) => r?,
     };
@@ -159,10 +197,15 @@ async fn greet_by(
         stream,
         offered,
         step,
+        apple,
     })
 }
 
-async fn greet(s: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> Result<Vec<u8>, VncError> {
+/// The offered security types, and whether the reply was Apple's 003.889.
+async fn greet(
+    s: &mut (impl AsyncRead + AsyncWrite + Unpin),
+    apple: bool,
+) -> Result<(Vec<u8>, bool), VncError> {
     let mut version = [0u8; 12];
     s.read_exact(&mut version).await?;
     let major_minor = std::str::from_utf8(&version[4..11])
@@ -170,29 +213,40 @@ async fn greet(s: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> Result<Vec<u8>,
         .and_then(|v| v.split_once('.'))
         .and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?)));
     match (&version[..4], major_minor) {
-        // 3.8 and Apple's 3.889 both get a 3.8 reply.
         (b"RFB ", Some((3, minor))) if minor >= 8 => {}
         _ => return Err(VncError::Unsupported("RFB version".into())),
     }
-    s.write_all(b"RFB 003.008\n").await?;
+    // Apple's revision only when asked for and announced; 3.8 otherwise.
+    let apple = apple && &version == apple::VERSION;
+    s.write_all(if apple {
+        apple::VERSION
+    } else {
+        b"RFB 003.008\n"
+    })
+    .await?;
     let n = s.read_u8().await?;
     if n == 0 {
         return Err(VncError::Protocol(read_reason(s).await?));
     }
     let mut offered = vec![0u8; usize::from(n)];
     s.read_exact(&mut offered).await?;
-    Ok(offered)
+    Ok((offered, apple))
 }
 
 /// A u32-length string (a failure reason, or the desktop name).
 async fn read_reason(s: &mut (impl AsyncRead + Unpin)) -> Result<String, VncError> {
+    Ok(String::from_utf8_lossy(&read_counted(s).await?).into_owned())
+}
+
+/// A u32-length field of at most 4096 bytes.
+async fn read_counted(s: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>, VncError> {
     let len = s.read_u32().await? as usize;
     if len > 4096 {
         return Err(VncError::Protocol("reason too long".into()));
     }
-    let mut reason = vec![0u8; len];
-    s.read_exact(&mut reason).await?;
-    Ok(String::from_utf8_lossy(&reason).into_owned())
+    let mut bytes = vec![0u8; len];
+    s.read_exact(&mut bytes).await?;
+    Ok(bytes)
 }
 
 impl Handshake {
@@ -272,26 +326,42 @@ impl Handshake {
     /// Reads SecurityResult, then ClientInit / ServerInit.
     async fn finish(mut self) -> Result<Authed, VncError> {
         let s = &mut self.stream;
-        let (w, h, name) = within(self.step, async {
+        let apple = self.apple;
+        let (w, h, field) = within(self.step, async {
             if s.read_u32().await? != 0 {
-                let reason = read_reason(s).await.unwrap_or_default();
+                // Apple's revision sends the result word alone.
+                let reason = if apple {
+                    String::new()
+                } else {
+                    read_reason(s).await.unwrap_or_default()
+                };
                 return Err(VncError::AuthFailed(reason));
             }
-            s.write_all(&[1]).await?; // shared
+            // Shared; on Apple's revision, with its extended ServerInit.
+            s.write_all(&[if apple { apple::CLIENT_INIT } else { 1 }])
+                .await?;
             let (w, h) = (s.read_u16().await?, s.read_u16().await?);
             if u32::from(w) > MAX_DIMENSION || u32::from(h) > MAX_DIMENSION {
                 return Err(VncError::Protocol("desktop too large".into()));
             }
             let mut pf = [0u8; 16];
             s.read_exact(&mut pf).await?;
-            Ok((w, h, read_reason(s).await?))
+            Ok((w, h, read_counted(s).await?))
         })
         .await??;
+        let (name, apple) = if apple {
+            let field = NameField::parse(&field);
+            let features = AppleFeatures::from_field(&field);
+            (field.name, Some(features))
+        } else {
+            (String::from_utf8_lossy(&field).into_owned(), None)
+        };
         Ok(Authed {
             stream: self.stream,
             width: w,
             height: h,
             name,
+            apple,
         })
     }
 }
@@ -316,6 +386,11 @@ impl Authed {
         self.stream
     }
 
+    /// What the Mac takes, when the session speaks Apple's 003.889.
+    pub fn apple(&self) -> Option<AppleFeatures> {
+        self.apple
+    }
+
     /// Sets the pixel format and encodings, asks for the first full update,
     /// and starts the reader, writer and pixel thread. The pixel thread
     /// resizes `fb` to the server's size first if it differs (a reconnect
@@ -333,7 +408,12 @@ impl Authed {
         }
         let (rd, wr) = tokio::io::split(self.stream);
         let (out_tx, out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
-        let mut setup = m::set_pixel_format(&m::PixelFormat::BGRX);
+        // The pasteboard switch-on goes first, as Apple's viewer sends it.
+        let mut setup = match self.apple {
+            Some(a) if a.clipboard => apple::prelude(),
+            _ => Vec::new(),
+        };
+        setup.extend_from_slice(&m::set_pixel_format(&m::PixelFormat::BGRX));
         setup.extend_from_slice(&m::set_encodings(&m::CLIENT_ENCODINGS));
         setup.extend_from_slice(&m::update_request(false, 0, 0, w, h));
         let _ = out_tx.send(setup);
diff --git a/crates/proto-vnc/src/lib.rs b/crates/proto-vnc/src/lib.rs
index 696e904..41396e7 100644
--- a/crates/proto-vnc/src/lib.rs
+++ b/crates/proto-vnc/src/lib.rs
@@ -11,7 +11,7 @@ pub mod messages;
 mod pixels;
 
 pub use client::{
-    connect, connect_stream, Authed, ConnectParams, Handshake, VncEvent, VncReader, VncStream,
-    VncWriter,
+    connect, connect_stream, AppleFeatures, Authed, ConnectParams, Handshake, VncEvent, VncReader,
+    VncStream, VncWriter,
 };
 pub use error::VncError;
diff --git a/crates/proto-vnc/tests/client.rs b/crates/proto-vnc/tests/client.rs
index dc8d2ba..1e48617 100644
--- a/crates/proto-vnc/tests/client.rs
+++ b/crates/proto-vnc/tests/client.rs
@@ -10,9 +10,12 @@ use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
 use tokio::net::TcpListener;
 
 use halo_framebuffer::Framebuffer;
+use halo_proto_vnc::apple;
 use halo_proto_vnc::client::{MAX_BODY, MAX_CUT_TEXT};
 use halo_proto_vnc::messages::{self as m, PixelFormat};
-use halo_proto_vnc::{connect, ConnectParams, VncError, VncEvent, VncReader, VncWriter};
+use halo_proto_vnc::{
+    connect, AppleFeatures, ConnectParams, VncError, VncEvent, VncReader, VncWriter,
+};
 use halo_vnc_testserver::{TestVncConfig, TestVncServer};
 
 fn params(server: &TestVncServer) -> ConnectParams {
@@ -112,6 +115,120 @@ async fn screen_sharing_signs_in_with_type_30_after_apples_version() {
     assert_eq!(server.log().chosen_security, vec![m::SEC_ARD]);
 }
 
+fn apple_server_config() -> TestVncConfig {
+    TestVncConfig {
+        apple_version: true,
+        ..TestVncConfig::default()
+    }
+}
+
+fn apple_params(server: &TestVncServer) -> ConnectParams {
+    let mut p = params(server);
+    p.apple = true;
+    p
+}
+
+/// Signs in with type 30, as Halo signs in to a Mac.
+async fn open_apple(server: &TestVncServer, fb: &Arc<Framebuffer>) -> (VncReader, VncWriter) {
+    let hs = connect(&apple_params(server)).await.unwrap();
+    let authed = hs.auth_ard("halo", "halo-test").await.unwrap();
+    assert!(authed.apple().is_some());
+    authed.start(fb.clone())
+}
+
+#[tokio::test]
+async fn apples_version_is_answered_only_when_asked_for_and_announced() {
+    let mac = TestVncServer::start(apple_server_config()).await;
+    let authed = connect(&apple_params(&mac))
+        .await
+        .unwrap()
+        .auth_ard("halo", "halo-test")
+        .await
+        .unwrap();
+    assert_eq!(
+        authed.apple(),
+        Some(AppleFeatures {
+            clipboard: true,
+            scroll: true
+        })
+    );
+    // The name comes out of Apple's extended name field.
+    assert_eq!(authed.name, "Halo test");
+    assert_eq!((authed.width, authed.height), (320, 200));
+
+    // Not asked for: 3.8, as before.
+    let authed = connect(&params(&mac))
+        .await
+        .unwrap()
+        .auth_ard("halo", "halo-test")
+        .await
+        .unwrap();
+    assert_eq!((authed.apple(), authed.name.as_str()), (None, "Halo test"));
+    assert_eq!(mac.log().versions, vec!["RFB 003.889", "RFB 003.008"]);
+
+    // Asked for, but the server announces 3.8.
+    let plain = TestVncServer::start(TestVncConfig::default()).await;
+    let authed = connect(&apple_params(&plain))
+        .await
+        .unwrap()
+        .auth_ard("halo", "halo-test")
+        .await
+        .unwrap();
+    assert_eq!(authed.apple(), None);
+    assert_eq!(plain.log().versions, vec!["RFB 003.008"]);
+}
+
+#[tokio::test]
+async fn a_refusal_on_apples_version_has_no_reason() {
+    let mac = TestVncServer::start(apple_server_config()).await;
+    let hs = connect(&apple_params(&mac)).await.unwrap();
+    assert_eq!(
+        hs.auth_ard("halo", "nope").await.err(),
+        Some(VncError::AuthFailed(String::new()))
+    );
+}
+
+#[tokio::test]
+async fn the_pasteboard_switch_on_goes_first_on_apples_version() {
+    let mac = TestVncServer::start(apple_server_config()).await;
+    let fb = Arc::new(Framebuffer::new(1, 1));
+    let (_reader, _writer) = open_apple(&mac, &fb).await;
+    until("the first frame", || shows(&fb, &mac)).await;
+    let received = mac.log().received;
+    assert_eq!(
+        received[..6],
+        [
+            apple::VIEWER_INFO,
+            apple::SET_MODE,
+            apple::AUTO_PASTEBOARD,
+            m::C_SET_PIXEL_FORMAT,
+            m::C_SET_ENCODINGS,
+            m::C_UPDATE_REQUEST
+        ]
+    );
+
+    // A Mac that doesn't take them gets none, and the session still runs.
+    let quiet = TestVncServer::start(TestVncConfig {
+        apple_accepts: vec![m::C_SET_PIXEL_FORMAT, m::C_SET_ENCODINGS],
+        ..apple_server_config()
+    })
+    .await;
+    let hs = connect(&apple_params(&quiet)).await.unwrap();
+    let authed = hs.auth_ard("halo", "halo-test").await.unwrap();
+    assert_eq!(authed.apple(), Some(AppleFeatures::default()));
+    let fb = Arc::new(Framebuffer::new(1, 1));
+    let (_reader, _writer) = authed.start(fb.clone());
+    until("the first frame", || shows(&fb, &quiet)).await;
+    assert_eq!(
+        quiet.log().received[..3],
+        [
+            m::C_SET_PIXEL_FORMAT,
+            m::C_SET_ENCODINGS,
+            m::C_UPDATE_REQUEST
+        ]
+    );
+}
+
 #[tokio::test]
 async fn wrong_credentials_and_missing_types_are_reported() {
     let server = TestVncServer::start(TestVncConfig::default()).await;
diff --git a/crates/vnc-testserver/src/lib.rs b/crates/vnc-testserver/src/lib.rs
index c1adc56..17aa1fe 100644
--- a/crates/vnc-testserver/src/lib.rs
+++ b/crates/vnc-testserver/src/lib.rs
@@ -5,6 +5,7 @@
 use std::sync::atomic::{AtomicBool, Ordering};
 use std::sync::{Arc, Mutex, MutexGuard};
 
+use halo_proto_vnc::apple;
 use halo_proto_vnc::auth::{ard_server_open, vnc_response, ArdChallenge};
 use halo_proto_vnc::decode::ZrleEncoder;
 use halo_proto_vnc::messages::{self as m, PixelFormat};
@@ -17,8 +18,12 @@ use tokio::task::AbortHandle;
 
 #[derive(Debug, Clone)]
 pub struct TestVncConfig {
-    /// Announce Apple's `RFB 003.889` instead of `RFB 003.008`.
+    /// Announce Apple's `RFB 003.889` instead of `RFB 003.008`. A client may
+    /// answer either; one answering 003.889 gets Apple's revision.
     pub apple_version: bool,
+    /// On Apple's revision, the client messages the extended ServerInit says
+    /// are accepted.
+    pub apple_accepts: Vec<u8>,
     /// Offered security types, in order.
     pub security: Vec<u8>,
     pub ard_user: String,
@@ -36,6 +41,7 @@ impl Default for TestVncConfig {
     fn default() -> Self {
         Self {
             apple_version: false,
+            apple_accepts: TestVncConfig::APPLE_ACCEPTS.to_vec(),
             security: vec![m::SEC_ARD, m::SEC_VNC],
             ard_user: "halo".into(),
             ard_password: "halo-test".into(),
@@ -49,11 +55,32 @@ impl Default for TestVncConfig {
     }
 }
 
+impl TestVncConfig {
+    /// What a Mac on macOS 26 accepts, of the messages Halo uses.
+    pub const APPLE_ACCEPTS: [u8; 11] = [
+        m::C_SET_PIXEL_FORMAT,
+        m::C_SET_ENCODINGS,
+        m::C_UPDATE_REQUEST,
+        m::C_KEY,
+        m::C_POINTER,
+        apple::SET_MODE,
+        apple::FETCH,
+        apple::AUTO_PASTEBOARD,
+        apple::SCROLL_WHEEL,
+        apple::PASTEBOARD,
+        apple::VIEWER_INFO,
+    ];
+}
+
 /// What clients sent, for assertions.
 #[derive(Debug, Clone, Default, PartialEq, Eq)]
 pub struct VncLog {
     pub connections: u32,
+    /// Each client's version reply, such as `RFB 003.008`.
+    pub versions: Vec<String>,
     pub chosen_security: Vec<u8>,
+    /// Every client message type, in the order received.
+    pub received: Vec<u8>,
     pub signed_in: u32,
     pub pixel_format: Option<PixelFormat>,
     pub encodings: Vec<i32>,
@@ -283,9 +310,14 @@ async fn handshake(
     wr.write_all(version).await?;
     let mut client_version = [0u8; 12];
     rd.read_exact(&mut client_version).await?;
-    if &client_version != b"RFB 003.008\n" {
-        return Err(std::io::ErrorKind::InvalidData.into());
-    }
+    let apple = match &client_version {
+        b"RFB 003.008\n" => false,
+        v if config.apple_version && v == apple::VERSION => true,
+        _ => return Err(std::io::ErrorKind::InvalidData.into()),
+    };
+    lock(&state.log)
+        .versions
+        .push(String::from_utf8_lossy(&client_version[..11]).into_owned());
     let mut offer = vec![config.security.len() as u8];
     offer.extend_from_slice(&config.security);
     wr.write_all(&offer).await?;
@@ -328,22 +360,37 @@ async fn handshake(
         _ => return Err(std::io::ErrorKind::InvalidData.into()),
     };
     if !ok {
-        let reason = b"Authentication failed";
         let mut msg = 1u32.to_be_bytes().to_vec();
-        msg.extend_from_slice(&(reason.len() as u32).to_be_bytes());
-        msg.extend_from_slice(reason);
+        // Apple's revision sends the result word alone.
+        if !apple {
+            let reason = b"Authentication failed";
+            msg.extend_from_slice(&(reason.len() as u32).to_be_bytes());
+            msg.extend_from_slice(reason);
+        }
         wr.write_all(&msg).await?;
         return Err(std::io::ErrorKind::PermissionDenied.into());
     }
     wr.write_all(&0u32.to_be_bytes()).await?;
     lock(&state.log).signed_in += 1;
-    let _shared = rd.read_u8().await?;
+    let client_init = rd.read_u8().await?;
     let (w, h) = {
         let f = lock(&state.frame);
         (f.w, f.h)
     };
-    wr.write_all(&m::server_init(w, h, &PixelFormat::BGRX, &config.name))
-        .await?;
+    if apple && client_init & 0x80 != 0 {
+        // The extended ServerInit: flags (may control), the accepted
+        // messages, then the name.
+        let field = apple::name_field(0x02, &config.apple_accepts, &config.name);
+        let mut init = w.to_be_bytes().to_vec();
+        init.extend_from_slice(&h.to_be_bytes());
+        init.extend_from_slice(&PixelFormat::BGRX.to_bytes());
+        init.extend_from_slice(&(field.len() as u32).to_be_bytes());
+        init.extend_from_slice(&field);
+        wr.write_all(&init).await?;
+    } else {
+        wr.write_all(&m::server_init(w, h, &PixelFormat::BGRX, &config.name))
+            .await?;
+    }
     Ok(())
 }
 
@@ -354,7 +401,9 @@ async fn reader(
     encodings: &Mutex<Vec<i32>>,
 ) -> std::io::Result<()> {
     loop {
-        match rd.read_u8().await? {
+        let ty = rd.read_u8().await?;
+        lock(&state.log).received.push(ty);
+        match ty {
             m::C_SET_PIXEL_FORMAT => {
                 let mut b = [0u8; 19];
                 rd.read_exact(&mut b).await?;
@@ -417,6 +466,18 @@ async fn reader(
                 }
                 let _ = tx.send(Push::Resized(if ok { 0 } else { 1 }));
             }
+            apple::VIEWER_INFO => {
+                let mut b = [0u8; 65];
+                rd.read_exact(&mut b).await?;
+            }
+            apple::SET_MODE => {
+                let mut b = [0u8; 3];
+                rd.read_exact(&mut b).await?;
+            }
+            apple::AUTO_PASTEBOARD => {
+                let mut b = [0u8; 7];
+                rd.read_exact(&mut b).await?;
+            }
             _ => return Err(std::io::ErrorKind::InvalidData.into()),
         }
     }
```

- [ ] **Step 2: Run the task's tests**

Run: `cargo test -p halo-proto-vnc -p halo-vnc-testserver`
Expected: `tests/client.rs` `22 passed` (3 new: `apples_version_is_answered_only_when_asked_for_and_announced`, `a_refusal_on_apples_version_has_no_reason`, `the_pasteboard_switch_on_goes_first_on_apples_version`). The library has `39 passed` and the probe `6 passed`. The test server has `1 passed`, and its `tests/smoke.rs` `5 passed`.

- [ ] **Step 3: Run the Rust gate**

Run the three commands under Global Constraints. All must pass with no warnings.

- [ ] **Step 4: Commit**

```bash
git add -A
git commit -m "feat(vnc): answer a Mac in RFB 003.889 and switch its pasteboard on" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

Check first that `git status` shows no `probe-*.log` staged; they must stay untracked.

### Task 3: The clipboard both ways

**Files:**
- Modify: `crates/proto-vnc/src/client.rs`:
  - `Pasteboard` state shared by the reader and writer
  - `VncWriter::cut_text` on Apple's revision
  - MiscStatus and `0x1f` in `read_message`
  - `read_pasteboard`
- Modify: `crates/vnc-testserver/src/lib.rs`:
  - `VncLog::fetches`
  - a Mac's pasteboard: MiscStatus 2 after a heartbeat, fetch replies, logging a client's `0x1f` text and reporting it back
- Test: `crates/proto-vnc/tests/client.rs`

**Interfaces:**
- Consumes: Task 2's `AppleFeatures`, `Authed::apple()` and test helpers; Task 1's `apple::{pasteboard, fetch, inflate, parse_archive, first_text, misc_status, name_field}`.
- Produces:
  - **`VncWriter::cut_text(&self, &str)`, by revision:**
    - **Apple's revision with the clipboard:** sends `apple::pasteboard(0, text)` and remembers the text. Text over `MAX_CUT_TEXT` is not sent.
    - **Apple's revision without it:** sends nothing.
    - **3.8:** unchanged.
  - **The reader:**
    - On 003.889 it reads MiscStatus. On command 2, when the clipboard is on, it sends a fetch.
    - It reads `0x1f` and passes its first item's UTF-8 text as `VncEvent::ClipboardText`, unless that text equals the last text sent.
    - Either way, it forgets the last text sent.
  - **On 3.8:** both message types are still `Protocol("message type N")`.
  - **Test server:** `VncLog::fetches: u32`.

- [ ] **Step 1: Apply the diff**

Save this to a file outside the repository and run `git apply <file>`, then delete the file:

```diff
diff --git a/crates/proto-vnc/src/client.rs b/crates/proto-vnc/src/client.rs
index 0920272..8f13f60 100644
--- a/crates/proto-vnc/src/client.rs
+++ b/crates/proto-vnc/src/client.rs
@@ -370,6 +370,16 @@ async fn within<F: std::future::Future>(limit: Duration, f: F) -> Result<F::Outp
     timeout(limit, f).await.map_err(|_| VncError::Timeout)
 }
 
+/// The pasteboard on Apple's revision, shared by the reader and writer.
+#[derive(Debug, Default)]
+struct Pasteboard {
+    /// The last text sent to the Mac, until the next text fetched from it:
+    /// the Mac reports Halo's own paste as a change, and that echo is dropped.
+    sent: Option<String>,
+    /// The next fetch's id.
+    next_fetch: u32,
+}
+
 /// What the reader learned about SetDesktopSize support.
 #[derive(Debug, Default)]
 struct Layout {
@@ -420,6 +430,7 @@ impl Authed {
         let writer = tokio::spawn(write_loop(wr, out_rx)).abort_handle();
         let (ev_tx, ev_rx) = mpsc::unbounded_channel();
         let layout = Arc::new(Mutex::new(Layout::default()));
+        let pasteboard = Arc::new(Mutex::new(Pasteboard::default()));
         let cx = ReadCtx {
             rd,
             out: out_tx.clone(),
@@ -429,6 +440,8 @@ impl Authed {
             events: ev_tx,
             layout: layout.clone(),
             drawing: None,
+            apple: self.apple,
+            pasteboard: pasteboard.clone(),
         };
         let reader = tokio::spawn(read_loop(cx)).abort_handle();
         (
@@ -437,6 +450,8 @@ impl Authed {
                 out: out_tx,
                 layout,
                 tasks: [reader, writer],
+                apple: self.apple,
+                pasteboard,
             },
         )
     }
@@ -477,6 +492,8 @@ pub struct VncWriter {
     out: mpsc::UnboundedSender<Vec<u8>>,
     layout: Arc<Mutex<Layout>>,
     tasks: [AbortHandle; 2],
+    apple: Option<AppleFeatures>,
+    pasteboard: Arc<Mutex<Pasteboard>>,
 }
 
 impl Drop for VncWriter {
@@ -498,8 +515,22 @@ impl VncWriter {
         self.send(m::pointer_event(mask, x, y));
     }
 
+    /// Sends clipboard text: on Apple's revision as the Mac's pasteboard
+    /// (UTF-8; empty text clears it; over [`MAX_CUT_TEXT`] bytes isn't sent),
+    /// otherwise as Latin-1 ClientCutText.
     pub fn cut_text(&self, text: &str) {
-        self.send(m::client_cut_text(text));
+        match self.apple {
+            Some(a) if a.clipboard => {
+                if text.len() > MAX_CUT_TEXT {
+                    return;
+                }
+                lock(&self.pasteboard).sent = Some(text.to_owned());
+                self.send(apple::pasteboard(0, text));
+            }
+            // A Mac without the pasteboard ignores ClientCutText too.
+            Some(_) => {}
+            None => self.send(m::client_cut_text(text)),
+        }
     }
 
     /// Asks the server for a new desktop size. Until the server has shown
@@ -538,6 +569,13 @@ struct ReadCtx {
     layout: Arc<Mutex<Layout>>,
     /// The last update, still being drawn: its result, an error ending the session.
     drawing: Option<Drawn>,
+    /// Speaking Apple's 003.889, and what the Mac takes.
+    apple: Option<AppleFeatures>,
+    pasteboard: Arc<Mutex<Pasteboard>>,
+}
+
+fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
+    m.lock().unwrap_or_else(|e| e.into_inner())
 }
 
 type Drawn = oneshot::Receiver<Result<(), VncError>>;
@@ -638,10 +676,61 @@ async fn read_message(cx: &mut ReadCtx, ty: u8) -> Result<Option<bool>, VncError
                 .send(VncEvent::ClipboardText(m::from_latin1(&text)));
             Ok(None)
         }
+        apple::MISC_STATUS if cx.apple.is_some() => {
+            rd.read_u8().await?;
+            let len = usize::from(rd.read_u16().await?);
+            let body = read_body(rd, len).await?;
+            let command = body.get(2..4).map(|c| u16::from_be_bytes([c[0], c[1]]));
+            let clipboard = cx.apple.is_some_and(|a| a.clipboard);
+            if clipboard && command == Some(apple::PASTEBOARD_CHANGED) {
+                let id = {
+                    let mut p = lock(&cx.pasteboard);
+                    p.next_fetch = p.next_fetch.wrapping_add(1);
+                    p.next_fetch
+                };
+                let _ = cx.out.send(apple::fetch(id).to_vec());
+            }
+            Ok(None)
+        }
+        apple::PASTEBOARD if cx.apple.is_some() => {
+            read_pasteboard(cx).await?;
+            Ok(None)
+        }
         other => Err(VncError::Protocol(format!("message type {other}"))),
     }
 }
 
+/// Reads the Mac's pasteboard (`0x1f`) and passes on its text. Too large
+/// is skipped and unreadable is dropped: either way the session goes on.
+async fn read_pasteboard(cx: &mut ReadCtx) -> Result<(), VncError> {
+    let rd = &mut cx.rd;
+    let mut head = [0u8; apple::PASTEBOARD_HEADER - 1];
+    rd.read_exact(&mut head).await?;
+    let size = u32::from_be_bytes([head[7], head[8], head[9], head[10]]);
+    let clen = u32::from_be_bytes([head[11], head[12], head[13], head[14]]);
+    if clen as usize > MAX_BODY || size > apple::MAX_ARCHIVE {
+        return skip(rd, u64::from(clen)).await;
+    }
+    let compressed = read_body(rd, clen as usize).await?;
+    // Inflating can take a while: off the async runtime.
+    let text = tokio::task::spawn_blocking(move || {
+        let archive = apple::inflate(&compressed, size as usize).ok()?;
+        apple::first_text(&apple::parse_archive(&archive).ok()?)
+    })
+    .await
+    .ok()
+    .flatten();
+    // The echo of Halo's own paste is dropped; anything else is new.
+    let sent = lock(&cx.pasteboard).sent.take();
+    match text {
+        Some(text) if text.len() <= MAX_CUT_TEXT && sent.as_ref() != Some(&text) => {
+            let _ = cx.events.send(VncEvent::ClipboardText(text));
+        }
+        _ => {}
+    }
+    Ok(())
+}
+
 async fn drawn(done: Drawn) -> Result<(), VncError> {
     done.await.map_err(|_| pixels::stopped())?
 }
diff --git a/crates/proto-vnc/tests/client.rs b/crates/proto-vnc/tests/client.rs
index 1e48617..feb65dd 100644
--- a/crates/proto-vnc/tests/client.rs
+++ b/crates/proto-vnc/tests/client.rs
@@ -229,6 +229,138 @@ async fn the_pasteboard_switch_on_goes_first_on_apples_version() {
     );
 }
 
+#[tokio::test]
+async fn the_clipboard_goes_both_ways_on_apples_version_without_echoes() {
+    let mac = TestVncServer::start(apple_server_config()).await;
+    let fb = Arc::new(Framebuffer::new(1, 1));
+    let (mut reader, writer) = open_apple(&mac, &fb).await;
+    writer.cut_text("from Halo ☕");
+    until("the paste", || mac.log().cut_text.len() == 1).await;
+    assert_eq!(mac.log().cut_text, vec!["from Halo ☕".to_owned()]);
+    // The Mac reports Halo's paste as a change; that echo is fetched and dropped.
+    until("the echo's fetch", || mac.log().fetches == 1).await;
+
+    mac.send_clipboard("from the Mac 🍎");
+    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::ClipboardText(_))).await;
+    assert_eq!(e, VncEvent::ClipboardText("from the Mac 🍎".into()));
+
+    // The same text copied on the Mac later still comes through.
+    writer.cut_text("again");
+    until("the second echo's fetch", || mac.log().fetches == 3).await;
+    mac.send_clipboard("again");
+    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::ClipboardText(_))).await;
+    assert_eq!(e, VncEvent::ClipboardText("again".into()));
+
+    // Empty text clears the Mac's pasteboard.
+    writer.cut_text("");
+    until("the clear", || mac.log().cut_text.len() == 3).await;
+    assert_eq!(mac.log().cut_text[2], "");
+}
+
+/// A fake Mac: Apple's 003.889 with security type 1, an extended ServerInit
+/// that takes everything, then `after` on the socket.
+async fn fake_mac<F, Fut>(after: F) -> u16
+where
+    F: FnOnce(tokio::net::TcpStream) -> Fut + Send + 'static,
+    Fut: std::future::Future<Output = ()> + Send,
+{
+    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
+    let port = listener.local_addr().unwrap().port();
+    tokio::spawn(async move {
+        let (mut s, _) = listener.accept().await.unwrap();
+        s.write_all(apple::VERSION).await.unwrap();
+        let mut buf = [0u8; 12];
+        s.read_exact(&mut buf).await.unwrap();
+        assert_eq!(&buf, apple::VERSION);
+        s.write_all(&[1, m::SEC_NONE]).await.unwrap();
+        let mut ty = [0u8; 1];
+        s.read_exact(&mut ty).await.unwrap();
+        s.write_all(&0u32.to_be_bytes()).await.unwrap();
+        let mut init = [0u8; 1];
+        s.read_exact(&mut init).await.unwrap();
+        assert_eq!(init[0], apple::CLIENT_INIT);
+        let all: Vec<u8> = (0..=127).collect();
+        let field = apple::name_field(2, &all, "fake Mac");
+        let mut msg = Vec::new();
+        msg.extend_from_slice(&8u16.to_be_bytes());
+        msg.extend_from_slice(&8u16.to_be_bytes());
+        msg.extend_from_slice(&PixelFormat::BGRX.to_bytes());
+        msg.extend_from_slice(&(field.len() as u32).to_be_bytes());
+        msg.extend_from_slice(&field);
+        s.write_all(&msg).await.unwrap();
+        after(s).await;
+    });
+    port
+}
+
+/// A pasteboard message with a hand-made header and body.
+fn raw_pasteboard(size: u32, body: &[u8]) -> Vec<u8> {
+    let mut msg = vec![apple::PASTEBOARD, 0, 0, 0, 0, 0, 0, 1];
+    msg.extend_from_slice(&size.to_be_bytes());
+    msg.extend_from_slice(&(body.len() as u32).to_be_bytes());
+    msg.extend_from_slice(body);
+    msg
+}
+
+#[tokio::test]
+async fn unreadable_or_oversized_pasteboards_are_dropped_without_closing() {
+    let port = fake_mac(|mut s| async move {
+        let mut buf = [0u8; 256];
+        let _ = s.read(&mut buf).await;
+        let mut u = apple::misc_status(apple::HEARTBEAT).to_vec();
+        // Declared past 100 MiB: skipped unread.
+        u.extend(raw_pasteboard(apple::MAX_ARCHIVE + 1, b"0123456789"));
+        // Not zlib.
+        u.extend(raw_pasteboard(64, b"garbage!"));
+        // Inflates past its declared size.
+        let good = apple::pasteboard(1, "a longer text than declared");
+        let clen = good.len() - apple::PASTEBOARD_HEADER;
+        u.extend(raw_pasteboard(4, &good[apple::PASTEBOARD_HEADER..][..clen]));
+        // No text: an item with no flavors.
+        u.extend(apple::pasteboard(1, ""));
+        u.extend(apple::pasteboard(2, "short"));
+        u.push(m::S_BELL);
+        s.write_all(&u).await.unwrap();
+        tokio::time::sleep(Duration::from_secs(5)).await;
+    })
+    .await;
+    let fb = Arc::new(Framebuffer::new(1, 1));
+    let mut p = ConnectParams::new("127.0.0.1", port);
+    p.apple = true;
+    let authed = connect(&p).await.unwrap().auth_none().await.unwrap();
+    assert_eq!(authed.name, "fake Mac");
+    let (mut reader, _writer) = authed.start(fb);
+    let clips: Vec<_> = stays_up(&mut reader)
+        .await
+        .into_iter()
+        .filter(|e| matches!(e, VncEvent::ClipboardText(_)))
+        .collect();
+    assert_eq!(clips, vec![VncEvent::ClipboardText("short".into())]);
+}
+
+#[tokio::test]
+async fn apples_messages_are_errors_on_3_8() {
+    let port = fake_server(8, 8, |mut s| async move {
+        let mut buf = [0u8; 256];
+        let _ = s.read(&mut buf).await;
+        s.write_all(&apple::misc_status(apple::HEARTBEAT))
+            .await
+            .unwrap();
+        tokio::time::sleep(Duration::from_secs(5)).await;
+    })
+    .await;
+    let fb = Arc::new(Framebuffer::new(1, 1));
+    let hs = connect(&ConnectParams::new("127.0.0.1", port))
+        .await
+        .unwrap();
+    let (mut reader, _writer) = hs.auth_none().await.unwrap().start(fb);
+    let e = next_matching(&mut reader, |e| matches!(e, VncEvent::Lost(_))).await;
+    assert_eq!(
+        e,
+        VncEvent::Lost(VncError::Protocol("message type 20".into()))
+    );
+}
+
 #[tokio::test]
 async fn wrong_credentials_and_missing_types_are_reported() {
     let server = TestVncServer::start(TestVncConfig::default()).await;
diff --git a/crates/vnc-testserver/src/lib.rs b/crates/vnc-testserver/src/lib.rs
index 17aa1fe..736a6f6 100644
--- a/crates/vnc-testserver/src/lib.rs
+++ b/crates/vnc-testserver/src/lib.rs
@@ -89,6 +89,8 @@ pub struct VncLog {
     pub cut_text: Vec<String>,
     pub size_requests: Vec<(u16, u16)>,
     pub updates_sent: u32,
+    /// Pasteboard fetches (Apple's revision).
+    pub fetches: u32,
 }
 
 impl VncLog {
@@ -131,7 +133,11 @@ struct Frame {
 enum Push {
     Request(bool),
     Changed,
+    /// New text on the server's clipboard: from the test, or (on Apple's
+    /// revision) pasted by the client, which the Mac reports back too.
     Clipboard(String),
+    /// A pasteboard fetch, with its id.
+    Fetched(u32),
     /// ExtendedDesktopSize reply to a SetDesktopSize: reason 1, `status`.
     Resized(u32),
     /// A CopyRect: source x, y and the destination rectangle.
@@ -288,19 +294,27 @@ async fn serve(
     rx: mpsc::UnboundedReceiver<Push>,
 ) {
     let (mut rd, mut wr) = tokio::io::split(stream);
-    if handshake(&state, &mut rd, &mut wr).await.is_err() {
+    let Ok(apple) = handshake(&state, &mut rd, &mut wr).await else {
         return;
-    }
+    };
     let encodings = Arc::new(Mutex::new(Vec::new()));
-    tokio::spawn(writer(state.clone(), wr, rx, encodings.clone()));
-    let _ = reader(&state, &mut rd, &tx, &encodings).await;
+    let watching = Arc::new(AtomicBool::new(false));
+    tokio::spawn(writer(
+        state.clone(),
+        wr,
+        rx,
+        encodings.clone(),
+        apple.then(|| watching.clone()),
+    ));
+    let _ = reader(&state, &mut rd, &tx, &encodings, &watching).await;
 }
 
+/// Runs the handshake; true when the client answered Apple's revision.
 async fn handshake(
     state: &State,
     rd: &mut ReadHalf<DuplexStream>,
     wr: &mut WriteHalf<DuplexStream>,
-) -> std::io::Result<()> {
+) -> std::io::Result<bool> {
     let config = &state.config;
     let version: &[u8] = if config.apple_version {
         b"RFB 003.889\n"
@@ -391,7 +405,7 @@ async fn handshake(
         wr.write_all(&m::server_init(w, h, &PixelFormat::BGRX, &config.name))
             .await?;
     }
-    Ok(())
+    Ok(apple)
 }
 
 async fn reader(
@@ -399,6 +413,7 @@ async fn reader(
     rd: &mut ReadHalf<DuplexStream>,
     tx: &mpsc::UnboundedSender<Push>,
     encodings: &Mutex<Vec<i32>>,
+    watching: &AtomicBool,
 ) -> std::io::Result<()> {
     loop {
         let ty = rd.read_u8().await?;
@@ -477,6 +492,33 @@ async fn reader(
             apple::AUTO_PASTEBOARD => {
                 let mut b = [0u8; 7];
                 rd.read_exact(&mut b).await?;
+                watching.store(b[2] == 1, Ordering::SeqCst);
+            }
+            apple::FETCH => {
+                let mut b = [0u8; 7];
+                rd.read_exact(&mut b).await?;
+                let id = u32::from_be_bytes([b[3], b[4], b[5], b[6]]);
+                let _ = tx.send(Push::Fetched(id));
+                // Counted once queued, so a test that waits for it runs after.
+                lock(&state.log).fetches += 1;
+            }
+            apple::PASTEBOARD => {
+                let mut head = [0u8; apple::PASTEBOARD_HEADER - 1];
+                rd.read_exact(&mut head).await?;
+                let size = u32::from_be_bytes([head[7], head[8], head[9], head[10]]);
+                let clen = u32::from_be_bytes([head[11], head[12], head[13], head[14]]);
+                if size > apple::MAX_ARCHIVE || clen > apple::MAX_ARCHIVE {
+                    return Err(std::io::ErrorKind::InvalidData.into());
+                }
+                let mut compressed = vec![0u8; clen as usize];
+                rd.read_exact(&mut compressed).await?;
+                let text = apple::inflate(&compressed, size as usize)
+                    .and_then(|a| apple::parse_archive(&a))
+                    .map(|items| apple::first_text(&items).unwrap_or_default())
+                    .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidData))?;
+                lock(&state.log).cut_text.push(text.clone());
+                // Like a Mac, report the change, the client's own paste included.
+                let _ = tx.send(Push::Clipboard(text));
             }
             _ => return Err(std::io::ErrorKind::InvalidData.into()),
         }
@@ -488,8 +530,11 @@ async fn writer(
     mut wr: WriteHalf<DuplexStream>,
     mut rx: mpsc::UnboundedReceiver<Push>,
     encodings: Arc<Mutex<Vec<i32>>>,
+    // On Apple's revision: whether the client started AutoPasteboard.
+    watching: Option<Arc<AtomicBool>>,
 ) -> std::io::Result<()> {
     let mut zrle = ZrleEncoder::default();
+    let mut pasteboard = String::new();
     let mut pending: Option<bool> = None;
     let mut dirty = false;
     let mut first = true;
@@ -502,7 +547,22 @@ async fn writer(
             Push::Resized(status) => ext_status = Some(status),
             Push::Copied(c) => copies.push(c),
             Push::Clipboard(text) => {
-                wr.write_all(&m::server_cut_text(&text)).await?;
+                match &watching {
+                    // A Mac says its pasteboard changed, after a heartbeat.
+                    Some(w) if w.load(Ordering::SeqCst) => {
+                        pasteboard = text;
+                        let mut msg = apple::misc_status(apple::HEARTBEAT).to_vec();
+                        msg.extend_from_slice(&apple::misc_status(apple::PASTEBOARD_CHANGED));
+                        wr.write_all(&msg).await?;
+                    }
+                    // A Mac without AutoPasteboard says nothing.
+                    Some(_) => {}
+                    None => wr.write_all(&m::server_cut_text(&text)).await?,
+                }
+                continue;
+            }
+            Push::Fetched(id) => {
+                wr.write_all(&apple::pasteboard(id, &pasteboard)).await?;
                 continue;
             }
         }
```

- [ ] **Step 2: Run the task's tests**

Run: `cargo test -p halo-proto-vnc -p halo-vnc-testserver`
Expected: `tests/client.rs` `25 passed` (3 new: `the_clipboard_goes_both_ways_on_apples_version_without_echoes`, `unreadable_or_oversized_pasteboards_are_dropped_without_closing`, `apples_messages_are_errors_on_3_8`). Run `cargo test -p halo-proto-vnc --test client` three times; it must pass each time.

- [ ] **Step 3: Run the Rust gate**

Run the three commands under Global Constraints. All must pass with no warnings.

- [ ] **Step 4: Commit**

```bash
git add -A
git commit -m "feat(vnc): sync the Mac's pasteboard over RFB 003.889" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

Check first that `git status` shows no `probe-*.log` staged; they must stay untracked.

### Task 4: Input on Apple's revision

**Files:**
- Modify: `crates/proto-vnc/src/client.rs`:
  - `VncWriter::key` sends Alt as Meta
  - `VncWriter::pointer` swaps middle and right
  - new `VncWriter::scroll` and its `scroll: Mutex<ScrollAccumulator>` field
- Modify: `crates/vnc-testserver/src/lib.rs` (`VncLog::scrolls`; reads `0x17`)
- Modify: `crates/session/src/vnc.rs` (the session scrolls through `VncWriter::scroll`; its `ScrollAccumulator` field goes)
- Test: `crates/proto-vnc/tests/client.rs`

**Interfaces:**
- Consumes: Task 1's `apple::{keysym, pointer_mask, scroll_wheel}`; Task 2's `AppleFeatures::scroll`.
- Produces:
  - **`VncWriter::scroll(&self, buttons: u8, x: u16, y: u16, dx: f32, dy: f32)`:**
    - Apple's scroll-wheel event when `AppleFeatures::scroll` is set.
    - Otherwise, wheel clicks as the session sent them before: `buttons | wheel`, then `buttons`.
  - **Test server:** `VncLog::scrolls: Vec<(i32, i32, u16, u16)>`, holding the horizontal and vertical point deltas (left and up positive), then x and y.

- [ ] **Step 1: Apply the diff**

Save this to a file outside the repository and run `git apply <file>`, then delete the file:

```diff
diff --git a/crates/proto-vnc/src/client.rs b/crates/proto-vnc/src/client.rs
index 8f13f60..ee6282e 100644
--- a/crates/proto-vnc/src/client.rs
+++ b/crates/proto-vnc/src/client.rs
@@ -19,6 +19,7 @@ use zeroize::Zeroizing;
 use crate::apple::{self, NameField};
 use crate::auth::{ard_response, vnc_response, ArdChallenge, AuthError, MAX_ARD_KEY_LEN};
 use crate::decode::{cursor_len, cursor_rgba, raw_len};
+use crate::input::ScrollAccumulator;
 use crate::messages as m;
 use crate::pixels::{self, Work};
 use crate::VncError;
@@ -452,6 +453,7 @@ impl Authed {
                 tasks: [reader, writer],
                 apple: self.apple,
                 pasteboard,
+                scroll: Mutex::new(ScrollAccumulator::default()),
             },
         )
     }
@@ -494,6 +496,8 @@ pub struct VncWriter {
     tasks: [AbortHandle; 2],
     apple: Option<AppleFeatures>,
     pasteboard: Arc<Mutex<Pasteboard>>,
+    /// Scroll travel not yet sent as wheel clicks.
+    scroll: Mutex<ScrollAccumulator>,
 }
 
 impl Drop for VncWriter {
@@ -507,14 +511,42 @@ impl VncWriter {
         let _ = self.out.send(bytes);
     }
 
+    /// A key; on Apple's revision, Alt goes as Meta (the Mac's Option).
     pub fn key(&self, down: bool, keysym: u32) {
+        let keysym = match self.apple {
+            Some(_) => apple::keysym(keysym),
+            None => keysym,
+        };
         self.send(m::key_event(down, keysym));
     }
 
+    /// The pointer with RFB's button mask; on Apple's revision, middle and
+    /// right are swapped to the Mac's button numbers.
     pub fn pointer(&self, mask: u8, x: u16, y: u16) {
+        let mask = match self.apple {
+            Some(_) => apple::pointer_mask(mask),
+            None => mask,
+        };
         self.send(m::pointer_event(mask, x, y));
     }
 
+    /// Scrolls by `dx`, `dy` points (positive: right, down) at `x`, `y` with
+    /// `buttons` held: Apple's scroll-wheel event where the Mac takes it,
+    /// otherwise wheel clicks, carrying the remainder to the next call.
+    pub fn scroll(&self, buttons: u8, x: u16, y: u16, dx: f32, dy: f32) {
+        if self.apple.is_some_and(|a| a.scroll) {
+            if let Some(msg) = apple::scroll_wheel(dx, dy, x, y) {
+                self.send(msg.to_vec());
+            }
+            return;
+        }
+        let clicks = lock(&self.scroll).add(dx, dy);
+        for wheel in clicks {
+            self.pointer(buttons | wheel, x, y);
+            self.pointer(buttons, x, y);
+        }
+    }
+
     /// Sends clipboard text: on Apple's revision as the Mac's pasteboard
     /// (UTF-8; empty text clears it; over [`MAX_CUT_TEXT`] bytes isn't sent),
     /// otherwise as Latin-1 ClientCutText.
diff --git a/crates/proto-vnc/tests/client.rs b/crates/proto-vnc/tests/client.rs
index feb65dd..bf5683e 100644
--- a/crates/proto-vnc/tests/client.rs
+++ b/crates/proto-vnc/tests/client.rs
@@ -361,6 +361,53 @@ async fn apples_messages_are_errors_on_3_8() {
     );
 }
 
+#[tokio::test]
+async fn input_is_converted_on_apples_version() {
+    let mac = TestVncServer::start(apple_server_config()).await;
+    let fb = Arc::new(Framebuffer::new(1, 1));
+    let (_reader, writer) = open_apple(&mac, &fb).await;
+    writer.key(true, 0xffe9); // Alt_L
+    writer.key(true, 0xffeb); // Super_L
+    writer.pointer(0b100, 5, 6); // right
+    writer.pointer(0b010, 5, 6); // middle
+    writer.scroll(0, 7, 8, 40.0, 25.0);
+    until("the scroll", || mac.log().scrolls.len() == 1).await;
+    let log = mac.log();
+    assert_eq!(log.keys, vec![(true, 0xffe7), (true, 0xffeb)]);
+    assert_eq!(log.pointer, vec![(0b010, 5, 6), (0b100, 5, 6)]);
+    assert_eq!(log.scrolls, vec![(-40, -25, 7, 8)]);
+
+    // A Mac without Apple's scroll event gets wheel clicks.
+    let old = TestVncServer::start(TestVncConfig {
+        apple_accepts: vec![m::C_POINTER],
+        ..apple_server_config()
+    })
+    .await;
+    let (_reader, writer) = open_apple(&old, &fb).await;
+    writer.scroll(0, 7, 8, 0.0, 25.0);
+    until("the clicks", || old.log().pointer.len() == 4).await;
+    assert_eq!(
+        old.log().pointer,
+        vec![(16, 7, 8), (0, 7, 8), (16, 7, 8), (0, 7, 8)]
+    );
+}
+
+#[tokio::test]
+async fn scrolling_on_3_8_is_wheel_clicks_with_the_buttons_held() {
+    let server = TestVncServer::start(TestVncConfig::default()).await;
+    let fb = Arc::new(Framebuffer::new(1, 1));
+    let (_reader, writer) = open(&server, &fb).await;
+    writer.scroll(1, 7, 8, 0.0, 6.0);
+    writer.scroll(1, 7, 8, -12.0, 6.0);
+    until("the clicks", || server.log().pointer.len() == 4).await;
+    // 12 points down make one click; 12 left, another.
+    assert_eq!(
+        server.log().pointer,
+        vec![(17, 7, 8), (1, 7, 8), (33, 7, 8), (1, 7, 8)]
+    );
+    assert!(server.log().scrolls.is_empty());
+}
+
 #[tokio::test]
 async fn wrong_credentials_and_missing_types_are_reported() {
     let server = TestVncServer::start(TestVncConfig::default()).await;
diff --git a/crates/session/src/vnc.rs b/crates/session/src/vnc.rs
index 49f9eda..0abbddf 100644
--- a/crates/session/src/vnc.rs
+++ b/crates/session/src/vnc.rs
@@ -4,7 +4,7 @@ use std::sync::Arc;
 
 use halo_framebuffer::Framebuffer;
 use halo_proto_vnc::client::MAX_DIMENSION;
-use halo_proto_vnc::input::{text_keys, usage_to_keysym, ScrollAccumulator};
+use halo_proto_vnc::input::{text_keys, usage_to_keysym};
 use halo_proto_vnc::messages::{SEC_ARD, SEC_NONE, SEC_VNC};
 use halo_proto_vnc::{connect, Authed, ConnectParams, Handshake, VncError, VncEvent};
 use zeroize::Zeroizing;
@@ -384,7 +384,6 @@ pub(crate) fn start_session(
             view_only,
             buttons: 0,
             at: (0, 0),
-            scroll: ScrollAccumulator::default(),
         },
     )
 }
@@ -437,7 +436,6 @@ pub struct VncSessionWriter {
     view_only: bool,
     buttons: u8,
     at: (u16, u16),
-    scroll: ScrollAccumulator,
 }
 
 fn button_mask(b: MouseButton) -> u8 {
@@ -491,10 +489,7 @@ impl Writer for VncSessionWriter {
                 w.pointer(self.buttons, self.at.0, self.at.1);
             }
             InputEvent::Scroll { dx, dy } => {
-                for wheel in self.scroll.add(dx, dy) {
-                    w.pointer(self.buttons | wheel, self.at.0, self.at.1);
-                    w.pointer(self.buttons, self.at.0, self.at.1);
-                }
+                w.scroll(self.buttons, self.at.0, self.at.1, dx, dy);
             }
         }
     }
diff --git a/crates/vnc-testserver/src/lib.rs b/crates/vnc-testserver/src/lib.rs
index 736a6f6..e568cfe 100644
--- a/crates/vnc-testserver/src/lib.rs
+++ b/crates/vnc-testserver/src/lib.rs
@@ -91,6 +91,9 @@ pub struct VncLog {
     pub updates_sent: u32,
     /// Pasteboard fetches (Apple's revision).
     pub fetches: u32,
+    /// Apple's scroll-wheel events: the horizontal and vertical point deltas
+    /// (left and up positive) and the pointer's position.
+    pub scrolls: Vec<(i32, i32, u16, u16)>,
 }
 
 impl VncLog {
@@ -494,6 +497,17 @@ async fn reader(
                 rd.read_exact(&mut b).await?;
                 watching.store(b[2] == 1, Ordering::SeqCst);
             }
+            apple::SCROLL_WHEEL => {
+                let mut b = [0u8; 57];
+                rd.read_exact(&mut b).await?;
+                // b is the message after its type byte.
+                let i32_at =
+                    |at: usize| i32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
+                let u16_at = |at: usize| u16::from_be_bytes([b[at], b[at + 1]]);
+                lock(&state.log)
+                    .scrolls
+                    .push((i32_at(25), i32_at(29), u16_at(53), u16_at(55)));
+            }
             apple::FETCH => {
                 let mut b = [0u8; 7];
                 rd.read_exact(&mut b).await?;
```

- [ ] **Step 2: Run the task's tests**

Run: `cargo test -p halo-proto-vnc -p halo-vnc-testserver -p halo-session`
Expected:
- **`tests/client.rs`:** `27 passed`. Two are new: `input_is_converted_on_apples_version` and `scrolling_on_3_8_is_wheel_clicks_with_the_buttons_held`.
- **`halo-session`'s `tests/vnc.rs`:** `10 passed`, unchanged. Its scroll assertions on 3.8 still hold.

- [ ] **Step 3: Run the Rust gate**

Run the three commands under Global Constraints. All must pass with no warnings.

- [ ] **Step 4: Commit**

```bash
git add -A
git commit -m "feat(vnc): Apple's buttons, Option key and scroll event on RFB 003.889" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

Check first that `git status` shows no `probe-*.log` staged; they must stay untracked.

### Task 5: Mac user sessions use Apple's revision

**Files:**
- Modify: `crates/session/src/vnc.rs` (`params.apple = target.uses_ard()`)
- Modify: `docs/superpowers/specs/2026-11-04-halo-screen-sharing-clipboard-design.md` (§10)
- Test: `crates/session/tests/vnc.rs`

**Interfaces:**
- Consumes: Tasks 2–4.
- Produces:
  - Screen Sharing connections with `VncSignIn::MacUser` ask for Apple's revision. `fresh()` reconnects reuse the same `params`.
  - New session-test helpers: `connected_mac(&TestVncServer, VncSignIn, VncCredential)` and `apple_server()`.

- [ ] **Step 1: Apply the diff**

Save this to a file outside the repository and run `git apply <file>`, then delete the file:

```diff
diff --git a/crates/session/src/vnc.rs b/crates/session/src/vnc.rs
index 0abbddf..fe71b47 100644
--- a/crates/session/src/vnc.rs
+++ b/crates/session/src/vnc.rs
@@ -263,7 +263,10 @@ impl<E: VncEnvironment> Driver for VncDriver<E> {
         self.approve(&ctx, &target, InsecureKind::Unencrypted)
             .await?;
 
-        let params = ConnectParams::new(target.host.clone(), target.port);
+        let mut params = ConnectParams::new(target.host.clone(), target.port);
+        // A Mac signed in as a user speaks Apple's revision, which carries
+        // the pasteboard; anything else stays on RFB 3.8.
+        params.apple = target.uses_ard();
         let mut hs = connect(&params).await.map_err(from_vnc)?;
         let ty = choose(&target, hs.offered())?;
         if !ctx.reconnect {
diff --git a/crates/session/tests/vnc.rs b/crates/session/tests/vnc.rs
index 41fb6b6..8c6dd34 100644
--- a/crates/session/tests/vnc.rs
+++ b/crates/session/tests/vnc.rs
@@ -396,6 +396,88 @@ async fn input_becomes_keysyms_and_pointer_events() {
     );
 }
 
+/// A connected Screen Sharing session with saved credentials, against a
+/// server announcing Apple's revision.
+async fn connected_mac(
+    server: &TestVncServer,
+    sign_in: VncSignIn,
+    credential: VncCredential,
+) -> (SessionManager, Arc<Env>, SessionHandle) {
+    let mut t = target(server.port(), VncKind::ScreenSharing, sign_in);
+    t.credential = Some(credential);
+    let env = Env::new(t);
+    env.ack(server.port(), InsecureKind::Unencrypted);
+    let m = manager();
+    let h = open(&m, &env, &Arc::new(Framebuffer::new(1, 1)));
+    assert_eq!(
+        next_interesting(&h).await,
+        SessionEvent::State(SessionState::Connected)
+    );
+    assert_eq!(
+        next_interesting(&h).await,
+        SessionEvent::DesktopResized {
+            width: 320,
+            height: 200
+        }
+    );
+    (m, env, h)
+}
+
+fn apple_server() -> TestVncConfig {
+    TestVncConfig {
+        apple_version: true,
+        ..TestVncConfig::default()
+    }
+}
+
+#[tokio::test]
+async fn a_mac_user_session_speaks_apples_revision_and_syncs_the_clipboard() {
+    let server = TestVncServer::start(apple_server()).await;
+    let (_m, _env, h) = connected_mac(&server, VncSignIn::MacUser, cred("halo", "halo-test")).await;
+    assert_eq!(server.log().versions, vec!["RFB 003.889"]);
+
+    h.input(InputEvent::Key {
+        usage: 0xE2,
+        down: true,
+    }); // ⌥ → Meta_L, the Mac's Option
+    h.input(InputEvent::PointerMove { x: 30, y: 40 });
+    h.input(InputEvent::Button {
+        button: MouseButton::Right,
+        down: true,
+    });
+    h.input(InputEvent::Scroll { dx: 0.0, dy: 25.0 });
+    h.send_clipboard("from Halo ☕".into());
+    until("the paste", || server.log().cut_text.len() == 1).await;
+    until("the scroll", || server.log().scrolls.len() == 1).await;
+    let log = server.log();
+    assert_eq!(log.keys, vec![(true, 0xffe7)]);
+    assert_eq!(log.pointer, vec![(0, 30, 40), (0b010, 30, 40)]);
+    assert_eq!(log.scrolls, vec![(0, -25, 30, 40)]);
+    assert_eq!(log.cut_text, vec!["from Halo ☕".to_owned()]);
+    // The Mac's report of Halo's own paste is fetched and dropped.
+    until("the echo's fetch", || server.log().fetches == 1).await;
+
+    server.send_clipboard("from the Mac 🍎");
+    assert_eq!(
+        next_interesting(&h).await,
+        SessionEvent::Clipboard {
+            text: "from the Mac 🍎".into()
+        }
+    );
+}
+
+#[tokio::test]
+async fn a_screen_sharing_vnc_password_stays_on_3_8() {
+    let server = TestVncServer::start(apple_server()).await;
+    let (_m, _env, h) = connected_mac(&server, VncSignIn::VncPassword, cred("", "halotest")).await;
+    h.send_clipboard("from Halo".into());
+    until("the clipboard", || server.log().cut_text.len() == 1).await;
+    let log = server.log();
+    assert_eq!(log.versions, vec!["RFB 003.008"]);
+    assert_eq!(log.chosen_security, vec![SEC_VNC]);
+    assert_eq!(log.fetches, 0);
+}
+
 #[tokio::test]
 async fn view_only_sends_nothing() {
     let server = TestVncServer::start(TestVncConfig::default()).await;
diff --git a/docs/superpowers/specs/2026-11-04-halo-screen-sharing-clipboard-design.md b/docs/superpowers/specs/2026-11-04-halo-screen-sharing-clipboard-design.md
index cf0ab3c..553e563 100644
--- a/docs/superpowers/specs/2026-11-04-halo-screen-sharing-clipboard-design.md
+++ b/docs/superpowers/specs/2026-11-04-halo-screen-sharing-clipboard-design.md
@@ -169,3 +169,12 @@ The conversion lives in the writer, so `VncSessionWriter` keeps calling the same
   - trackpad scrolling vertically and horizontally;
   - a reconnect keeps the clipboard working;
   - a wrong password gives the usual sign-in error.
+
+## 10. Changes made while planning
+
+- **The clipboard needs five accepted messages, not three.** `AppleFeatures::clipboard` is set only when the Mac's ServerInit accepts ViewerInfo, SetMode, AutoPasteboard, the fetch (`0x0b`) and the pasteboard message (`0x1f`). Without all five, nothing pasteboard-related is sent. `cut_text` then sends nothing, because a Mac ignores ClientCutText too.
+- **Names.** The revision's features are `AppleFeatures { clipboard, scroll }`, from `Authed::apple()`. The name field is `apple::NameField`. The input helpers are `apple::pointer_mask`, `apple::keysym` and `apple::scroll_wheel`.
+- **The probe signs in through the client.** `--apple889` sets `ConnectParams::apple` and uses `Authed::into_stream`, so the probe's own type-30 sign-in and its copy of the codec are gone.
+- **Compression.** Halo deflates at zlib's default level, not level 9. The Mac inflates any level.
+- **The test server behaves like a Mac.** On Apple's revision, a pasteboard the client sends is reported back with MiscStatus 2, after a heartbeat, as the Mac does. That lets the tests see the echo dropped. `VncLog` gains `versions`, `received`, `fetches` and `scrolls`.
+- **The UI tests are unchanged.** `test-vncd --apple` now speaks Apple's revision to a Mac-user connection. The UI tests check only Command, Tab, left clicks and clipboard text, which are the same on both revisions.
```

- [ ] **Step 2: Run the task's tests**

Run: `cargo test -p halo-session --test vnc`
Expected: `12 passed`, with 2 new: `a_mac_user_session_speaks_apples_revision_and_syncs_the_clipboard` and `a_screen_sharing_vnc_password_stays_on_3_8`. Then run the whole workspace once: `cargo test --workspace` must show no failures.

- [ ] **Step 3: Run the Rust gate**

Run the three commands under Global Constraints. All must pass with no warnings.

- [ ] **Step 4: Commit**

```bash
git add -A
git commit -m "feat(session): Screen Sharing with a Mac user speaks RFB 003.889" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

Check first that `git status` shows no `probe-*.log` staged; they must stay untracked.

### Task 6: Check against the Mac (the user)

Not for an agent: this needs the user's Mac and Halo built with these changes (`scripts/build-xcframework.sh`, then the app).

- [ ] **Step 1: The probe still works.** With the `.env` filled in, run the probe and check that it still signs in and shows clipboard changes:

```bash
cargo run -p halo-proto-vnc --example clipboard_probe -- --apple889 | tee probe-889.log
```

- [ ] **Step 2: The manual checklist (spec §9)**, in Halo against the Mac with a Screen Sharing connection signed in as a Mac user:
  - **Clipboard:**
    - Copy text on the Mac, then paste in Halo. Copy in Halo, then paste on the Mac.
    - Repeat with emoji and with several lines.
  - **Mouse buttons:**
    - Right-click opens the Mac's context menu.
    - Middle-click does what a middle-click does locally.
    - Back and Forward go back and forward in Safari. This is unverified; if it's wrong, note what happens.
  - **Shortcuts:** an Option shortcut (Option-click, or Option-letter for a special character) and a Command shortcut (⌘C/⌘V, ⌘Tab).
  - **Scrolling:** trackpad scrolling vertically and horizontally. Direction and speed should match local scrolling. If the axes are swapped or inverted, note it: the scroll message's layout comes from remotex's measurements.
  - **Reconnect:** drop the network briefly; after the reconnect, the clipboard still works.
  - **Long session:** stay connected for at least 30 minutes through display sleep and wake, a screen lock and unlock, and fast user switching; the clipboard still works afterwards.
  - **Wrong password:** gives the usual sign-in failure and a re-prompt.

## Spec coverage

| Spec | Task |
|---|---|
| §3 When Apple's revision is used | 2 (`ConnectParams::apple`, the version reply), 5 (`uses_ard()`) |
| §4 Handshake: SecurityResult, ClientInit `0x81`, the extended ServerInit, the switch-on | 2 |
| §5 Clipboard: fetch, archive limits, inflating off the runtime, first item's text, the empty clear, UTF-8, the echo | 1 (codec), 3 |
| §6 Input: buttons, Alt as Meta, `scroll` | 1 (conversions), 4 |
| §7 Other messages: MiscStatus read in full, unknown types stay errors, still errors on 3.8 | 3 |
| §8 Code layout, the probe on the shared module | 1, 2 |
| §9 Testing: unit, client, test server, session, manual | 1–5, 6 |
| §10 Changes made while planning | 5 |

## Follow-ups

None planned. The manual checklist may turn up corrections: Back/Forward bits, scroll axes. Those would be fixed in this branch before merging.

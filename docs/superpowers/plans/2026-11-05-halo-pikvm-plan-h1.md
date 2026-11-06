# Halo GL.iNet / PiKVM — Plan H1: Rust core

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Everything in Rust for GL.iNet / PiKVM sessions:
- an `h264` crate that finds frame sizes in H.264 and decodes it with VideoToolbox on Apple devices;
- a `proto-pikvm` crate: kvmd's sign-in, paste, and its two WebSockets (keyboard and mouse; H.264 video);
- a fake kvmd with its `test-kvmd` binary;
- the `PiKvm` endpoint in the model, store, sync and inspector (schema 5);
- a `PiKvmDriver` that decodes video into the session's framebuffer and sends input and pasted text;
- the FFI for opening PiKVM tabs, the tab capabilities the app reads, and the Swift API record;
- CI, the `capture` example, and the capture of real fixtures from the user's Comet.

Plan H2 builds the SwiftUI side: offering the protocol, hiding the cursor overlay and remote resize, **Type clipboard**, the no-signal overlay and setup help.

**Architecture:**
- **`h264`:** Annex-B splitting and SPS parsing are portable. `VtDecoder` (Apple only, the crate's only `unsafe`) decodes one access unit at a time with VideoToolbox into BGRA; `StubDecoder` stands in on Linux and in portable tests.
- **`proto-pikvm`:** every HTTP call is one HTTP/1.1 request over a fresh TLS connection that must present the accepted fingerprint, as in `proto-proxmox`. `open_control` and `open_media` upgrade `/api/ws` and `/api/media/ws` and split each into a sender and a cancel-safe receiver.
- **`session`:** `PiKvmDriver` reuses the certificate decision Proxmox makes (moved to `trust.rs`) and VNC's credential loop. A media task fills a drop-until-key-frame queue; a decoder thread writes pictures into the framebuffer the existing Metal view already draws. The writer turns input into kvmd's binary HID frames and text into `/api/hid/print`.
- **`ffi`:** `open_graphical` routes PiKVM endpoints to the driver; `GraphicalSession::capabilities()` tells the app which features a tab has.

**Tech Stack:** Rust 1.94+ (1.99 locally); tokio; tokio-rustls 0.26 with ring via `halo-tls`; hyper 1 (http1) with hyper-util and http-body-util; tokio-tungstenite 0.29 (`handshake` only); serde_json; objc2-video-toolbox, objc2-core-media, objc2-core-video and objc2-core-foundation 0.3.2 (Apple only); rcgen 0.13 for test certificates; UniFFI 0.32; ffmpeg with libx264 to regenerate the synthetic fixtures.

**Spec:** `docs/superpowers/specs/2026-11-05-halo-pikvm-design.md` (§1.1, §3–§6, §8–§11), with the Proxmox spec's §5 for the TLS pattern it reuses.

**Builds on:** branch `claude/kvm-vnc-connection-research-243466` at `d058088` (`main` at `1c809c0` plus the PiKVM spec).

**Provenance:** Every diff in this plan was written and run before the plan, in a throwaway checkout, one task at a time, with the gate after each task:
- 961 Rust tests at the end (806 before), with the gate passing after every task: 829, 834, 867, 897, 912, 925, 953, 959 and 961;
- the `capture` feature's 56 tests and clippy, and the `capture` example run end to end against `test-kvmd`;
- after Task 8, the XCFramework, the macOS app with its 207 unit tests (4 skipped), and the iOS Simulator build for testing, with no warnings in Halo's own sources;
- `test-kvmd` started and its ready line printed;
- the diffs then extracted from this document and applied onto a fresh checkout of `d058088`, one commit per task, giving a tree byte-identical to the draft (`2ae2426`); the full gate passed on it again (961 tests, the `capture` feature's 56, no aws-lc). The Swift builds ran on the draft only; the replayed tree is the same.

Not run while planning: Task 10, which records fixtures from the user's GL.iNet Comet with the user present.

The wire formats come from the Comet itself (kvmd 4.82, firmware `rm4pe-1.10.1-release3`), read over SSH on 2026-11-05: its web UI's JavaScript for `/api/ws` and `/api/media/ws`, and its `media.sock` for the video framing. Task 10 confirms them through the real sign-in.

Apply the diffs exactly. If one doesn't apply, something doesn't compile, or a test fails, stop and report the difference.

## Global Constraints

- **Toolchain:** run `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` first. `rust-version` stays `1.94`; `scripts/check-rust-policy.py` must pass.
- **Per-task gate (Rust):** after every task, these must pass:
  - `cargo build --workspace` (this also updates `Cargo.lock` when a task adds dependencies; commit the lock file with the task)
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
  - `python3 scripts/check-rust-policy.py`
- **Applying diffs:** each task's Step 1 is a unified diff against the previous task's result. Save it to a file and run `git apply <file>`. Delete the file before committing. Tasks 1 and 2 contain binary patches for the two `.h264` fixtures; `git apply` handles them.
- **Network:** Tasks 2, 4 and 5 add crates from crates.io; the first build fetches them.
- **TLS:** every rustls config names the ring provider. No OpenSSL; no aws-lc in shipping code (`cargo tree -p halo-ffi -e normal -i aws-lc-sys` finds nothing).
- **Unsafe code:** only `crates/h264/src/vt.rs` may use `unsafe`, and every block there has a `// SAFETY:` comment. `h264` denies it elsewhere; `proto-pikvm`, `pikvm-testserver` and `session` start with `#![forbid(unsafe_code)]`.
- **Secrets:** never print or log a KVM password or `auth_token`. `AuthToken`, `VncCredential` (`PiKvmCredential`) and `Kvm` have `Debug` impls that hide them; keep it that way. `Zeroizing` holds them in memory.
- **Test servers are test-only:** `pikvm-testserver` is never a dependency of shipping code (only `[dev-dependencies]` and its own binary), and `test-kvmd` binds 127.0.0.1 only.
- **Test credentials:** `admin` / `halo-test-password` (`halo_pikvm_testserver::USER` and `PASSWORD`). The user's real KVM login lives in `~/.config/halo-spikes/.env` and is only read by the `capture` example (Task 10); never type, print or paste it, and never contact the user's device outside Task 10.
- **Agents** never use MCP or connector tools, and never push.

## Deviations from the spec

Task 9 records each of these in spec §12 ("Changes made while planning H1"):
- **HID input is kvmd 4.82's binary frames** on `/api/ws` (key `[1, state, name]`, button `[2, state, name]`, move `[3, x i16 BE, y i16 BE]`, wheel `[5, 0, dx i8, dy i8]`), with binary pings `[0]` → `[255]`: what the Comet's own web UI sends, not the JSON events of spec §3.3 (Tasks 3, 5).
- **Scrolling** sends one wheel message per input with the summed steps; down is negative, as in kvmd's web UI (Task 3).
- **Paste is the existing `InputEvent::Text`**, sent to `/api/hid/print`; there is no new writer method. The untypable-character check is local (kvmd's default en-us keymap) through `pikvm_untypable_characters`, not a `/api/hid/keymaps` fetch (Tasks 3, 7, 8).
- **Pasted text queues** behind a backlog of 8, then the notice "Halo is still typing the previous text." (Task 7).
- **The video queue is the driver's own** drop-until-key-frame queue, not `bounded-queue`, which ends a session on overflow (Task 7).
- **Pointer moves are throttled** to 120 per second in the PiKVM writer, keeping the last one (Task 7).
- **Key-frame requests are spaced** 500 ms apart by waiting, never dropped (Task 7).
- **A picture too large** for the framebuffer budget ends the session: "This KVM's picture is too large for this device." (Task 7).
- **Certificate trust is shared** with Proxmox in `session/src/trust.rs` (Task 7).
- **`PiKvmCredential` is `VncCredential`**, and `EffectivePiKvm` holds `Resolved` values (Tasks 6, 7).
- **The serde key is `pikvm`**; the schema stamp is per record, and `node_schema` takes the highest a node needs (Task 6).
- **`GraphicalSession::capabilities()`** tells the app what a tab supports (Task 8).
- **The decoder tests use synthetic clips** made with ffmpeg (libx264 writes Baseline as `42C01F`), not a recording of the user's screen (Tasks 1, 2).
- **The test server forces a key frame** when video resumes and reports one resolution per clip (Task 4).
- **The macOS CI job runs the Apple-only Rust tests** (Task 9).

---

### Task 1: `h264` — Annex-B, SPS sizes and a stand-in decoder


**Files:**
- Create: `crates/h264/Cargo.toml`, `crates/h264/src/{lib.rs,annexb.rs,sps.rs,stub.rs}`, `crates/h264/tests/common/mod.rs`, `crates/h264/tests/fixtures.rs`, `crates/h264/tests/fixtures/solid-320x240.h264`, `crates/h264/tests/fixtures/resize-160x120-to-168x100.h264`, `scripts/make-h264-fixtures.sh`
- Modify: `Cargo.toml` (member and workspace dependency), `Cargo.lock`

**Interfaces:**
- **Produces** (`halo-h264`, portable):
  - `DecodedFrame<'a> { width: u32, height: u32, stride: usize, bgra: &'a [u8] }`.
  - `DecodeError { Corrupt(&'static str), NeedKeyframe, SessionLost, Unsupported(String) }`.
  - `trait H264Decoder: Send { fn decode(&mut self, au: &[u8], f: &mut dyn FnMut(DecodedFrame<'_>)) -> Result<bool, DecodeError>; fn reset(&mut self); }`. `Ok(false)` means the access unit had no slice (parameter sets only); a slice that can't be decoded yet (no SPS, or no IDR since the start or the last `reset`) is `Err(NeedKeyframe)`.
  - `platform_decoder() -> Box<dyn H264Decoder>` (the stub until Task 2).
  - `nal_units(&[u8]) -> Vec<&[u8]>` (start codes removed, header byte kept), `nal_type(&[u8]) -> u8`, `to_length_prefixed(&[&[u8]]) -> Vec<u8>`, `ParameterSets { new, update(&[&[u8]]) -> bool, sps, pps, clear }`.
  - `parse_sps(nal) -> Result<SpsInfo { width, height }, DecodeError>` (cropping, interlace and High-profile scaling lists handled).
  - `StubDecoder`: every slice after an IDR yields a solid frame of `[0x40, 0x80, 0xC0, 0xFF]` at the SPS size.
- **Produces** (fixtures): two Baseline 3.1 clips, under 2 KB each. `solid-320x240.h264` has 12 frames, red then blue, with an IDR at frames 0 and 6. `resize-…h264` has 4 green frames at 160x120, then 4 white frames at 168x100 (a cropped height). `tests/common/mod.rs` splits a clip into access units the way the device sends them.

Spec §4, the portable half. `scripts/make-h264-fixtures.sh` regenerates the clips with ffmpeg and libx264 (ffmpeg 9.0.2). Two things to know: libx264 writes the Baseline SPS as `42 C0 1F`, not the Comet's `42 E0 1F`, so the tests check profile 66 and level 31 only; and the script writes `${2}:s=${3}` because zsh reads `$2:s` as a history modifier.

- [ ] **Step 1: Apply the change.** Save this diff to `task-1.diff` and run `git apply task-1.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 231f18b..3a2bcfe 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1556,6 +1556,13 @@ dependencies = [
  "libc",
 ]
 
+[[package]]
+name = "halo-h264"
+version = "0.1.0"
+dependencies = [
+ "thiserror 2.0.21",
+]
+
 [[package]]
 name = "halo-proto-proxmox"
 version = "0.1.0"
diff --git a/Cargo.toml b/Cargo.toml
index ad15184..e77a2d6 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -7,6 +7,7 @@ members = [
     "crates/core-store",
     "crates/core-sync",
     "crates/framebuffer",
+    "crates/h264",
     "crates/tls",
     "crates/proto-ssh",
     "crates/proto-vnc",
@@ -33,6 +34,7 @@ halo-core-vault = { path = "crates/core-vault" }
 halo-core-store = { path = "crates/core-store" }
 halo-core-sync = { path = "crates/core-sync" }
 halo-framebuffer = { path = "crates/framebuffer" }
+halo-h264 = { path = "crates/h264" }
 halo-tls = { path = "crates/tls" }
 halo-proto-ssh = { path = "crates/proto-ssh" }
 halo-proto-vnc = { path = "crates/proto-vnc" }
diff --git a/crates/h264/Cargo.toml b/crates/h264/Cargo.toml
new file mode 100644
index 0000000..d1aef10
--- /dev/null
+++ b/crates/h264/Cargo.toml
@@ -0,0 +1,12 @@
+[package]
+name = "halo-h264"
+version.workspace = true
+edition.workspace = true
+rust-version.workspace = true
+publish.workspace = true
+
+[dependencies]
+thiserror.workspace = true
+
+[lints]
+workspace = true
diff --git a/crates/h264/src/annexb.rs b/crates/h264/src/annexb.rs
new file mode 100644
index 0000000..3c60aeb
--- /dev/null
+++ b/crates/h264/src/annexb.rs
@@ -0,0 +1,171 @@
+//! Annex-B byte streams: splitting access units into NAL units, tracking the parameter
+//! sets, and converting slices to the length-prefixed form hardware decoders take.
+
+/// NAL unit type of a coded slice of a non-IDR picture.
+pub const NAL_SLICE: u8 = 1;
+/// NAL unit type of a coded slice of an IDR picture.
+pub const NAL_IDR: u8 = 5;
+/// NAL unit type of a sequence parameter set.
+pub const NAL_SPS: u8 = 7;
+/// NAL unit type of a picture parameter set.
+pub const NAL_PPS: u8 = 8;
+
+/// Splits an Annex-B access unit into NAL units, header byte included, start codes removed.
+///
+/// Both `00 00 01` and `00 00 00 01` start codes are accepted. Zero bytes that precede a
+/// start code belong to it, not to the NAL unit before it. Bytes before the first start
+/// code, and empty NAL units, are dropped, so data without any start code yields nothing.
+pub fn nal_units(data: &[u8]) -> Vec<&[u8]> {
+    // Each entry is (offset of the start code, offset just past it).
+    let mut codes = Vec::new();
+    let mut i = 0;
+    while i + 3 <= data.len() {
+        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
+            codes.push((i, i + 3));
+            i += 3;
+        } else {
+            i += 1;
+        }
+    }
+    let mut nals = Vec::with_capacity(codes.len());
+    for (n, &(_, start)) in codes.iter().enumerate() {
+        let end = codes.get(n + 1).map_or(data.len(), |&(code, _)| code);
+        let mut nal = &data[start..end];
+        // A NAL unit never ends in a zero byte, so these are the next start code's prefix.
+        while let [rest @ .., 0] = nal {
+            nal = rest;
+        }
+        if !nal.is_empty() {
+            nals.push(nal);
+        }
+    }
+    nals
+}
+
+/// The `nal_unit_type` in a NAL unit's header byte; 0 (unspecified) for an empty slice.
+pub fn nal_type(nal: &[u8]) -> u8 {
+    nal.first().map_or(0, |b| b & 0x1F)
+}
+
+/// Joins NAL units, each behind a 4-byte big-endian length.
+pub fn to_length_prefixed(nals: &[&[u8]]) -> Vec<u8> {
+    let mut out = Vec::with_capacity(nals.iter().map(|n| n.len() + 4).sum());
+    for nal in nals {
+        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
+        out.extend_from_slice(nal);
+    }
+    out
+}
+
+/// The latest SPS and PPS seen in the stream.
+#[derive(Debug, Default, Clone)]
+pub struct ParameterSets {
+    sps: Option<Vec<u8>>,
+    pps: Option<Vec<u8>>,
+}
+
+impl ParameterSets {
+    pub fn new() -> Self {
+        Self::default()
+    }
+
+    /// Remembers any SPS or PPS among `nals`. Returns whether either now differs from
+    /// what was remembered, which is also true for the first of each.
+    pub fn update(&mut self, nals: &[&[u8]]) -> bool {
+        let mut changed = false;
+        for nal in nals {
+            let slot = match nal_type(nal) {
+                NAL_SPS => &mut self.sps,
+                NAL_PPS => &mut self.pps,
+                _ => continue,
+            };
+            if slot.as_deref() != Some(*nal) {
+                *slot = Some(nal.to_vec());
+                changed = true;
+            }
+        }
+        changed
+    }
+
+    /// The latest SPS NAL unit, header byte included.
+    pub fn sps(&self) -> Option<&[u8]> {
+        self.sps.as_deref()
+    }
+
+    /// The latest PPS NAL unit, header byte included.
+    pub fn pps(&self) -> Option<&[u8]> {
+        self.pps.as_deref()
+    }
+
+    /// Forgets both.
+    pub fn clear(&mut self) {
+        *self = Self::default();
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn splits_three_and_four_byte_start_codes() {
+        let data = [
+            0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3, 0, 0, 1, 0x65, 4, 5,
+        ];
+        let nals = nal_units(&data);
+        assert_eq!(nals, [&[0x67, 1, 2][..], &[0x68, 3], &[0x65, 4, 5]]);
+    }
+
+    #[test]
+    fn tolerates_a_leading_extra_zero() {
+        let data = [0, 0, 0, 0, 1, 0x67, 9, 0, 0, 0, 1, 0x68, 8];
+        assert_eq!(nal_units(&data), [&[0x67, 9][..], &[0x68, 8]]);
+    }
+
+    #[test]
+    fn empty_and_garbage_input_have_no_nal_units() {
+        assert!(nal_units(&[]).is_empty());
+        assert!(nal_units(&[1, 2, 3, 4, 5]).is_empty());
+        assert!(nal_units(&[0, 0]).is_empty());
+        // Back-to-back start codes leave an empty unit, which is dropped.
+        assert_eq!(nal_units(&[0, 0, 1, 0, 0, 1, 0x65, 1]), [&[0x65, 1][..]]);
+    }
+
+    #[test]
+    fn bytes_before_the_first_start_code_are_ignored() {
+        assert_eq!(nal_units(&[7, 7, 0, 0, 1, 0x65, 1]), [&[0x65, 1][..]]);
+    }
+
+    #[test]
+    fn nal_type_is_the_low_five_bits() {
+        assert_eq!(nal_type(&[0x67]), NAL_SPS);
+        assert_eq!(nal_type(&[0x68]), NAL_PPS);
+        assert_eq!(nal_type(&[0x65]), NAL_IDR);
+        assert_eq!(nal_type(&[0x41]), NAL_SLICE);
+        assert_eq!(nal_type(&[]), 0);
+    }
+
+    #[test]
+    fn length_prefix_uses_four_big_endian_bytes() {
+        let out = to_length_prefixed(&[&[0x65, 1, 2], &[0x41]]);
+        assert_eq!(out, [0, 0, 0, 3, 0x65, 1, 2, 0, 0, 0, 1, 0x41]);
+        assert!(to_length_prefixed(&[]).is_empty());
+    }
+
+    #[test]
+    fn parameter_sets_report_changes() {
+        let mut sets = ParameterSets::new();
+        let (sps, pps, idr) = (&[0x67, 1][..], &[0x68, 2][..], &[0x65, 3][..]);
+        assert!(!sets.update(&[idr]));
+        assert!(sets.update(&[sps, pps, idr]));
+        assert_eq!(sets.sps(), Some(sps));
+        assert_eq!(sets.pps(), Some(pps));
+        assert!(!sets.update(&[sps, pps, idr]));
+        assert!(sets.update(&[&[0x68, 9]]));
+        assert_eq!(sets.pps(), Some(&[0x68, 9][..]));
+        assert_eq!(sets.sps(), Some(sps));
+        sets.clear();
+        assert_eq!(sets.sps(), None);
+        assert!(sets.update(&[sps]));
+    }
+}
diff --git a/crates/h264/src/lib.rs b/crates/h264/src/lib.rs
new file mode 100644
index 0000000..854d4f4
--- /dev/null
+++ b/crates/h264/src/lib.rs
@@ -0,0 +1,55 @@
+//! H.264 decoding for Halo's KVM connections: Annex-B parsing, the picture size an SPS
+//! announces, and the decoder interface a session drives one access unit at a time.
+#![forbid(unsafe_code)]
+
+mod annexb;
+mod sps;
+mod stub;
+
+pub use annexb::{nal_type, nal_units, to_length_prefixed, ParameterSets};
+pub use sps::{parse_sps, SpsInfo};
+pub use stub::StubDecoder;
+
+/// One decoded picture, borrowed from the decoder for the duration of the callback.
+pub struct DecodedFrame<'a> {
+    pub width: u32,
+    pub height: u32,
+    /// Bytes per row; at least `width * 4`.
+    pub stride: usize,
+    /// `stride * height` bytes of BGRA pixels.
+    pub bgra: &'a [u8],
+}
+
+/// Why an access unit produced no picture.
+#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
+pub enum DecodeError {
+    #[error("the H.264 data is malformed: {0}")]
+    Corrupt(&'static str),
+    /// A slice arrived that depends on pictures the decoder never saw: no parameter sets
+    /// yet, or no IDR since the start or the last reset. The caller should request a key frame.
+    #[error("no picture can be decoded until a key frame arrives")]
+    NeedKeyframe,
+    #[error("the decoder's session was lost")]
+    SessionLost,
+    #[error("this device can't decode the video: {0}")]
+    Unsupported(String),
+}
+
+/// A decoder that turns Annex-B access units into BGRA pictures.
+pub trait H264Decoder: Send {
+    /// Decodes one Annex-B access unit, calling `f` with the picture if there is one.
+    /// Returns whether a picture was produced. An access unit that carries only
+    /// parameter sets produces none and is not an error.
+    fn decode(
+        &mut self,
+        au: &[u8],
+        f: &mut dyn FnMut(DecodedFrame<'_>),
+    ) -> Result<bool, DecodeError>;
+    /// Forgets parameter sets and state; the next picture must follow a key frame.
+    fn reset(&mut self);
+}
+
+/// The best decoder this build has. For now that is the stand-in on every platform.
+pub fn platform_decoder() -> Box<dyn H264Decoder> {
+    Box::new(StubDecoder::new())
+}
diff --git a/crates/h264/src/sps.rs b/crates/h264/src/sps.rs
new file mode 100644
index 0000000..b3ae875
--- /dev/null
+++ b/crates/h264/src/sps.rs
@@ -0,0 +1,338 @@
+//! Just enough of the sequence parameter set to know the picture size.
+use crate::annexb::{nal_type, NAL_SPS};
+use crate::DecodeError;
+
+/// What a decoder user needs from an SPS.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct SpsInfo {
+    /// Displayed width in pixels, after frame cropping.
+    pub width: u32,
+    /// Displayed height in pixels, after frame cropping.
+    pub height: u32,
+}
+
+/// Largest picture dimension, in macroblocks, we accept (16384 pixels).
+const MAX_MBS: u64 = 1024;
+
+/// Reads the picture size from an SPS NAL unit, header byte included.
+pub fn parse_sps(nal: &[u8]) -> Result<SpsInfo, DecodeError> {
+    if nal_type(nal) != NAL_SPS {
+        return Err(DecodeError::Corrupt("not a sequence parameter set"));
+    }
+    let rbsp = unescape(&nal[1..]);
+    let mut r = Bits {
+        data: &rbsp,
+        pos: 0,
+    };
+
+    let profile_idc = r.u(8)?;
+    r.u(16)?; // constraint flags, reserved bits, level_idc
+    r.ue()?; // seq_parameter_set_id
+    let mut chroma_format_idc = 1;
+    let mut separate_colour_plane = false;
+    if matches!(
+        profile_idc,
+        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
+    ) {
+        chroma_format_idc = r.ue()?;
+        if chroma_format_idc > 3 {
+            return Err(DecodeError::Corrupt("unknown chroma format"));
+        }
+        if chroma_format_idc == 3 {
+            separate_colour_plane = r.flag()?;
+        }
+        r.ue()?; // bit_depth_luma_minus8
+        r.ue()?; // bit_depth_chroma_minus8
+        r.flag()?; // qpprime_y_zero_transform_bypass_flag
+        if r.flag()? {
+            let lists = if chroma_format_idc == 3 { 12 } else { 8 };
+            for i in 0..lists {
+                if r.flag()? {
+                    r.skip_scaling_list(if i < 6 { 16 } else { 64 })?;
+                }
+            }
+        }
+    }
+    r.ue()?; // log2_max_frame_num_minus4
+    match r.ue()? {
+        0 => {
+            r.ue()?; // log2_max_pic_order_cnt_lsb_minus4
+        }
+        1 => {
+            r.flag()?; // delta_pic_order_always_zero_flag
+            r.se()?;
+            r.se()?;
+            for _ in 0..r.ue()? {
+                r.se()?;
+            }
+        }
+        _ => {}
+    }
+    r.ue()?; // max_num_ref_frames
+    r.flag()?; // gaps_in_frame_num_value_allowed_flag
+    let width_mbs = u64::from(r.ue()?) + 1;
+    let height_map_units = u64::from(r.ue()?) + 1;
+    let frame_mbs_only = r.flag()?;
+    if !frame_mbs_only {
+        r.flag()?; // mb_adaptive_frame_field_flag
+    }
+    r.flag()?; // direct_8x8_inference_flag
+    let mut crop = [0u64; 4]; // left, right, top, bottom
+    if r.flag()? {
+        for c in &mut crop {
+            *c = u64::from(r.ue()?);
+        }
+    }
+
+    let height_mbs = height_map_units * if frame_mbs_only { 1 } else { 2 };
+    if width_mbs > MAX_MBS || height_mbs > MAX_MBS {
+        return Err(DecodeError::Corrupt("picture size out of range"));
+    }
+    // Crop offsets count in chroma sample units (H.264 section 7.4.2.1.1).
+    let chroma_array_type = if separate_colour_plane {
+        0
+    } else {
+        chroma_format_idc
+    };
+    let (unit_x, unit_y) = match chroma_array_type {
+        0 | 3 => (1, 1),
+        2 => (2, 1),
+        _ => (2, 2),
+    };
+    let unit_y = unit_y * if frame_mbs_only { 1 } else { 2 };
+    let width = (width_mbs * 16).checked_sub(unit_x * (crop[0] + crop[1]));
+    let height = (height_mbs * 16).checked_sub(unit_y * (crop[2] + crop[3]));
+    match (width, height) {
+        (Some(w @ 1..), Some(h @ 1..)) => Ok(SpsInfo {
+            width: w as u32,
+            height: h as u32,
+        }),
+        _ => Err(DecodeError::Corrupt("cropping leaves no picture")),
+    }
+}
+
+/// Drops the emulation-prevention byte from each `00 00 03` run.
+fn unescape(data: &[u8]) -> Vec<u8> {
+    let mut out = Vec::with_capacity(data.len());
+    let mut zeros = 0;
+    for &b in data {
+        if zeros >= 2 && b == 3 {
+            zeros = 0;
+            continue;
+        }
+        zeros = if b == 0 { zeros + 1 } else { 0 };
+        out.push(b);
+    }
+    out
+}
+
+/// An MSB-first bit reader with Exp-Golomb codes.
+struct Bits<'a> {
+    data: &'a [u8],
+    pos: usize,
+}
+
+impl Bits<'_> {
+    fn bit(&mut self) -> Result<u32, DecodeError> {
+        let byte = self
+            .data
+            .get(self.pos / 8)
+            .ok_or(DecodeError::Corrupt("SPS is truncated"))?;
+        let bit = (byte >> (7 - self.pos % 8)) & 1;
+        self.pos += 1;
+        Ok(u32::from(bit))
+    }
+
+    fn flag(&mut self) -> Result<bool, DecodeError> {
+        Ok(self.bit()? == 1)
+    }
+
+    /// Reads `n <= 32` bits.
+    fn u(&mut self, n: u32) -> Result<u32, DecodeError> {
+        let mut v = 0u64;
+        for _ in 0..n {
+            v = v << 1 | u64::from(self.bit()?);
+        }
+        Ok(v as u32)
+    }
+
+    /// Unsigned Exp-Golomb.
+    fn ue(&mut self) -> Result<u32, DecodeError> {
+        let mut zeros = 0;
+        while self.bit()? == 0 {
+            zeros += 1;
+            if zeros > 32 {
+                return Err(DecodeError::Corrupt("Exp-Golomb code is too long"));
+            }
+        }
+        let suffix = u64::from(self.u(zeros)?);
+        u32::try_from((1u64 << zeros) - 1 + suffix)
+            .map_err(|_| DecodeError::Corrupt("Exp-Golomb code is out of range"))
+    }
+
+    /// Signed Exp-Golomb.
+    fn se(&mut self) -> Result<i64, DecodeError> {
+        let k = i64::from(self.ue()?);
+        Ok(if k % 2 == 1 { (k + 1) / 2 } else { -(k / 2) })
+    }
+
+    /// Reads past a scaling list of `size` entries; only its length matters here.
+    fn skip_scaling_list(&mut self, size: usize) -> Result<(), DecodeError> {
+        let (mut last, mut next) = (8i64, 8i64);
+        for _ in 0..size {
+            if next != 0 {
+                next = (last + self.se()? + 256).rem_euclid(256);
+            }
+            if next != 0 {
+                last = next;
+            }
+        }
+        Ok(())
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    /// Builds an SPS NAL unit from bit fields, padding the last byte with a stop bit.
+    struct BitWriter(Vec<bool>);
+
+    impl BitWriter {
+        fn bits(&mut self, v: u32, n: u32) -> &mut Self {
+            self.0.extend((0..n).rev().map(|i| v >> i & 1 == 1));
+            self
+        }
+        fn ue(&mut self, v: u32) -> &mut Self {
+            let x = u64::from(v) + 1;
+            let len = 64 - x.leading_zeros();
+            self.0.extend((1..len).map(|_| false));
+            self.0.extend((0..len).rev().map(|i| x >> i & 1 == 1));
+            self
+        }
+        fn nal(&self) -> Vec<u8> {
+            let mut bits = self.0.clone();
+            bits.push(true);
+            while !bits.len().is_multiple_of(8) {
+                bits.push(false);
+            }
+            let mut out = vec![0x67];
+            let mut zeros = 0;
+            for byte in bits
+                .chunks(8)
+                .map(|c| c.iter().fold(0u8, |a, &b| a << 1 | b as u8))
+            {
+                if zeros >= 2 && byte <= 3 {
+                    out.push(3);
+                    zeros = 0;
+                }
+                zeros = if byte == 0 { zeros + 1 } else { 0 };
+                out.push(byte);
+            }
+            out
+        }
+    }
+
+    /// A Baseline SPS for `w x h` macroblocks with the given bottom crop.
+    fn baseline(w: u32, h: u32, crop_bottom: u32) -> Vec<u8> {
+        let mut b = BitWriter(vec![]);
+        b.bits(66, 8).bits(0xC0, 8).bits(31, 8).ue(0); // profile, constraints, level, id
+        b.ue(0).ue(2).ue(0).bits(0, 1); // frame num, poc type 2, refs, gaps
+        b.ue(w - 1).ue(h - 1).bits(1, 1).bits(1, 1); // size, frame_mbs_only, direct_8x8
+        if crop_bottom > 0 {
+            b.bits(1, 1).ue(0).ue(0).ue(0).ue(crop_bottom);
+        } else {
+            b.bits(0, 1);
+        }
+        b.nal()
+    }
+
+    #[test]
+    fn baseline_size_and_cropping() {
+        let info = parse_sps(&baseline(20, 15, 0)).unwrap();
+        assert_eq!(
+            info,
+            SpsInfo {
+                width: 320,
+                height: 240
+            }
+        );
+        // Bottom crop counts in 2-line units for 4:2:0: 7 units trims 14 lines.
+        let info = parse_sps(&baseline(11, 7, 6)).unwrap();
+        assert_eq!(
+            info,
+            SpsInfo {
+                width: 176,
+                height: 100
+            }
+        );
+    }
+
+    #[test]
+    fn high_profile_with_scaling_lists() {
+        // profile 100, 4:2:0, 8-bit, scaling matrix: list 0 explicit (flat deltas that end
+        // early via next_scale == 0), list 1 explicit and full, the other six absent.
+        let mut b = BitWriter(vec![]);
+        b.bits(100, 8).bits(0, 8).bits(40, 8).ue(0);
+        b.ue(1).ue(0).ue(0).bits(0, 1).bits(1, 1);
+        b.bits(1, 1); // list 0 present
+        b.ue(0); // se = 0: next_scale = 8, then 15 more se(0) codes
+        for _ in 0..15 {
+            b.ue(0);
+        }
+        b.bits(1, 1); // list 1 present
+        b.ue(16); // se = -8: next_scale = 0, rest of the list is inherited
+        b.bits(0, 6);
+        b.ue(0).ue(0).ue(0).ue(0).bits(0, 1); // frame num, poc type 0 + lsb, refs, gaps
+        b.ue(119).ue(67).bits(1, 1).bits(1, 1); // 1920 x 1088
+        b.bits(1, 1).ue(0).ue(0).ue(0).ue(4); // crop 8 lines
+        let info = parse_sps(&b.nal()).unwrap();
+        assert_eq!(
+            info,
+            SpsInfo {
+                width: 1920,
+                height: 1080
+            }
+        );
+    }
+
+    #[test]
+    fn interlaced_crop_units_double() {
+        let mut b = BitWriter(vec![]);
+        b.bits(66, 8).bits(0, 8).bits(30, 8).ue(0);
+        b.ue(0).ue(2).ue(0).bits(0, 1);
+        b.ue(9).ue(4).bits(0, 1).bits(0, 1).bits(1, 1); // 160 x (5 map units x 2 x 16)
+        b.bits(1, 1).ue(0).ue(0).ue(0).ue(1);
+        // One bottom crop unit is 4 lines when frame_mbs_only_flag is 0.
+        assert_eq!(
+            parse_sps(&b.nal()).unwrap(),
+            SpsInfo {
+                width: 160,
+                height: 156
+            }
+        );
+    }
+
+    #[test]
+    fn emulation_prevention_bytes_are_removed() {
+        assert_eq!(
+            unescape(&[0, 0, 3, 1, 0, 0, 3, 0, 0, 3]),
+            [0, 0, 1, 0, 0, 0, 0]
+        );
+        assert_eq!(unescape(&[0, 3, 0, 0, 3]), [0, 3, 0, 0]);
+    }
+
+    #[test]
+    fn malformed_sps_is_corrupt() {
+        let corrupt = |nal: &[u8]| matches!(parse_sps(nal), Err(DecodeError::Corrupt(_)));
+        assert!(corrupt(&[]));
+        assert!(corrupt(&[0x68, 1, 2, 3]));
+        assert!(corrupt(&[0x67]));
+        let good = baseline(20, 15, 0);
+        assert!(corrupt(&good[..5]));
+        // An endless run of zero bits is not an Exp-Golomb code.
+        assert!(corrupt(&[0x67, 66, 0, 31, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
+        // Cropping away the whole picture.
+        assert!(corrupt(&baseline(1, 1, 8)));
+    }
+}
diff --git a/crates/h264/src/stub.rs b/crates/h264/src/stub.rs
new file mode 100644
index 0000000..402fb0d
--- /dev/null
+++ b/crates/h264/src/stub.rs
@@ -0,0 +1,75 @@
+//! A decoder that paints solid frames at the SPS size, for platforms without a hardware
+//! decoder and for tests that need pictures without decoding anything.
+use crate::annexb::{nal_type, nal_units, ParameterSets, NAL_IDR, NAL_SLICE};
+use crate::sps::parse_sps;
+use crate::{DecodeError, DecodedFrame, H264Decoder};
+
+/// The BGRA pixel every stand-in frame is filled with.
+pub const STUB_PIXEL: [u8; 4] = [0x40, 0x80, 0xC0, 0xFF];
+
+/// Emits one solid [`STUB_PIXEL`] frame, at the latest SPS's size, per slice NAL unit.
+///
+/// A slice that arrives before an SPS, or before the first IDR since the start or the last
+/// [`reset`](H264Decoder::reset), fails with [`DecodeError::NeedKeyframe`]. An access unit
+/// with no slices produces no picture and no error.
+#[derive(Default)]
+pub struct StubDecoder {
+    params: ParameterSets,
+    size: Option<(u32, u32)>,
+    seen_idr: bool,
+    pixels: Vec<u8>,
+}
+
+impl StubDecoder {
+    pub fn new() -> Self {
+        Self::default()
+    }
+}
+
+impl H264Decoder for StubDecoder {
+    fn decode(
+        &mut self,
+        au: &[u8],
+        f: &mut dyn FnMut(DecodedFrame<'_>),
+    ) -> Result<bool, DecodeError> {
+        let nals = nal_units(au);
+        if self.params.update(&nals) {
+            self.size = None;
+            if let Some(sps) = self.params.sps() {
+                let info = parse_sps(sps)?;
+                self.size = Some((info.width, info.height));
+            }
+        }
+        let mut produced = false;
+        for nal in &nals {
+            match nal_type(nal) {
+                NAL_IDR => self.seen_idr = true,
+                NAL_SLICE if !self.seen_idr => return Err(DecodeError::NeedKeyframe),
+                NAL_SLICE => {}
+                _ => continue,
+            }
+            let Some((width, height)) = self.size else {
+                return Err(DecodeError::NeedKeyframe);
+            };
+            let stride = width as usize * 4;
+            self.pixels.clear();
+            for _ in 0..width as usize * height as usize {
+                self.pixels.extend_from_slice(&STUB_PIXEL);
+            }
+            f(DecodedFrame {
+                width,
+                height,
+                stride,
+                bgra: &self.pixels,
+            });
+            produced = true;
+        }
+        Ok(produced)
+    }
+
+    fn reset(&mut self) {
+        self.params.clear();
+        self.size = None;
+        self.seen_idr = false;
+    }
+}
diff --git a/crates/h264/tests/common/mod.rs b/crates/h264/tests/common/mod.rs
new file mode 100644
index 0000000..15996a3
--- /dev/null
+++ b/crates/h264/tests/common/mod.rs
@@ -0,0 +1,26 @@
+//! Test-only helpers. Real frames arrive one access unit per WebSocket message.
+use halo_h264::{nal_type, nal_units};
+
+/// Reads a file from `tests/fixtures`.
+pub fn fixture(name: &str) -> Vec<u8> {
+    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
+    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
+}
+
+/// Splits an Annex-B stream into access units, each re-encoded with 4-byte start codes.
+///
+/// The fixtures carry one slice per picture (`slices=1`), so an access unit ends with its
+/// slice NAL unit and everything before it (SPS, PPS, SEI) belongs to that picture.
+pub fn access_units(stream: &[u8]) -> Vec<Vec<u8>> {
+    let mut units = Vec::new();
+    let mut current = Vec::new();
+    for nal in nal_units(stream) {
+        current.extend_from_slice(&[0, 0, 0, 1]);
+        current.extend_from_slice(nal);
+        if matches!(nal_type(nal), 1 | 5) {
+            units.push(std::mem::take(&mut current));
+        }
+    }
+    assert!(current.is_empty(), "the stream ends without a slice");
+    units
+}
diff --git a/crates/h264/tests/fixtures.rs b/crates/h264/tests/fixtures.rs
new file mode 100644
index 0000000..9706dc8
--- /dev/null
+++ b/crates/h264/tests/fixtures.rs
@@ -0,0 +1,169 @@
+//! The stand-in decoder and the SPS parser against real x264 streams
+//! (regenerate them with `scripts/make-h264-fixtures.sh`).
+mod common;
+
+use common::{access_units, fixture};
+use halo_h264::{
+    nal_type, nal_units, parse_sps, platform_decoder, DecodeError, DecodedFrame, H264Decoder,
+    ParameterSets, SpsInfo, StubDecoder,
+};
+
+const STUB_PIXEL: [u8; 4] = [0x40, 0x80, 0xC0, 0xFF];
+
+/// Decodes every access unit, returning each picture's size or the error it hit.
+fn run(
+    decoder: &mut dyn H264Decoder,
+    units: &[Vec<u8>],
+) -> Vec<Result<Option<(u32, u32)>, DecodeError>> {
+    units
+        .iter()
+        .map(|au| {
+            let mut size = None;
+            let produced = decoder.decode(au, &mut |frame: DecodedFrame<'_>| {
+                assert_eq!(frame.stride, frame.width as usize * 4);
+                assert_eq!(frame.bgra.len(), frame.stride * frame.height as usize);
+                assert!(frame.bgra.chunks(4).all(|px| px == STUB_PIXEL));
+                size = Some((frame.width, frame.height));
+            })?;
+            assert_eq!(produced, size.is_some());
+            Ok(size)
+        })
+        .collect()
+}
+
+fn sps_sizes(stream: &[u8]) -> Vec<SpsInfo> {
+    nal_units(stream)
+        .into_iter()
+        .filter(|n| nal_type(n) == 7)
+        .map(|n| parse_sps(n).unwrap())
+        .collect()
+}
+
+#[test]
+fn fixtures_split_into_one_access_unit_per_frame() {
+    assert_eq!(access_units(&fixture("solid-320x240.h264")).len(), 12);
+    assert_eq!(
+        access_units(&fixture("resize-160x120-to-168x100.h264")).len(),
+        8
+    );
+}
+
+#[test]
+fn every_sps_in_the_fixtures_parses() {
+    let size = |width, height| SpsInfo { width, height };
+    // Two IDRs, so two parameter set repeats.
+    assert_eq!(
+        sps_sizes(&fixture("solid-320x240.h264")),
+        [size(320, 240), size(320, 240)]
+    );
+    assert_eq!(
+        sps_sizes(&fixture("resize-160x120-to-168x100.h264")),
+        [size(160, 120), size(168, 100)]
+    );
+}
+
+#[test]
+fn fixtures_are_baseline_level_3_1() {
+    for name in ["solid-320x240.h264", "resize-160x120-to-168x100.h264"] {
+        let stream = fixture(name);
+        let sps = nal_units(&stream)
+            .into_iter()
+            .find(|n| nal_type(n) == 7)
+            .unwrap();
+        assert_eq!((sps[1], sps[3]), (66, 31), "{name}");
+    }
+}
+
+#[test]
+fn stub_emits_a_frame_per_picture() {
+    let units = access_units(&fixture("solid-320x240.h264"));
+    let results = run(&mut StubDecoder::new(), &units);
+    assert_eq!(results.len(), 12);
+    assert!(results.iter().all(|r| *r == Ok(Some((320, 240)))));
+}
+
+#[test]
+fn stub_follows_a_resolution_change() {
+    let units = access_units(&fixture("resize-160x120-to-168x100.h264"));
+    let results = run(&mut StubDecoder::new(), &units);
+    let sizes: Vec<_> = results.into_iter().map(|r| r.unwrap().unwrap()).collect();
+    assert_eq!(&sizes[..4], &[(160, 120); 4]);
+    assert_eq!(&sizes[4..], &[(168, 100); 4]);
+}
+
+#[test]
+fn stub_needs_a_key_frame_first() {
+    let units = access_units(&fixture("solid-320x240.h264"));
+    let mut decoder = StubDecoder::new();
+    // A delta frame, with no SPS and no IDR before it.
+    let results = run(&mut decoder, &units[1..3]);
+    assert_eq!(
+        results,
+        [
+            Err(DecodeError::NeedKeyframe),
+            Err(DecodeError::NeedKeyframe)
+        ]
+    );
+    // The IDR (it carries the parameter sets) starts the stream, and deltas follow.
+    let results = run(&mut decoder, &units[..2]);
+    assert_eq!(results, [Ok(Some((320, 240))), Ok(Some((320, 240)))]);
+}
+
+#[test]
+fn stub_needs_a_key_frame_after_reset() {
+    let units = access_units(&fixture("solid-320x240.h264"));
+    let mut decoder = StubDecoder::new();
+    assert_eq!(run(&mut decoder, &units[..2]).len(), 2);
+    decoder.reset();
+    assert_eq!(
+        run(&mut decoder, &units[1..2]),
+        [Err(DecodeError::NeedKeyframe)]
+    );
+    // The second IDR (index 6) restores decoding.
+    let results = run(&mut decoder, &units[6..8]);
+    assert_eq!(results, [Ok(Some((320, 240))), Ok(Some((320, 240)))]);
+}
+
+#[test]
+fn parameter_sets_alone_produce_no_picture() {
+    let stream = fixture("solid-320x240.h264");
+    let sets: Vec<&[u8]> = nal_units(&stream)
+        .into_iter()
+        .filter(|n| matches!(nal_type(n), 7 | 8))
+        .take(2)
+        .collect();
+    let mut au = Vec::new();
+    for nal in &sets {
+        au.extend_from_slice(&[0, 0, 0, 1]);
+        au.extend_from_slice(nal);
+    }
+    assert_eq!(run(&mut StubDecoder::new(), &[au]), [Ok(None)]);
+}
+
+#[test]
+fn a_corrupt_sps_is_reported() {
+    let mut decoder = StubDecoder::new();
+    let results = run(&mut decoder, &[vec![0, 0, 0, 1, 0x67, 66, 0]]);
+    assert!(matches!(results[0], Err(DecodeError::Corrupt(_))));
+}
+
+#[test]
+fn parameter_sets_notice_the_resize() {
+    let stream = fixture("resize-160x120-to-168x100.h264");
+    let mut sets = ParameterSets::new();
+    let changes: Vec<bool> = access_units(&stream)
+        .iter()
+        .map(|au| sets.update(&nal_units(au)))
+        .collect();
+    assert_eq!(
+        changes,
+        [true, false, false, false, true, false, false, false]
+    );
+}
+
+#[test]
+fn platform_decoder_decodes_the_fixture() {
+    let units = access_units(&fixture("solid-320x240.h264"));
+    let results = run(&mut *platform_decoder(), &units);
+    assert!(results.iter().all(|r| r.is_ok()));
+}
diff --git a/crates/h264/tests/fixtures/resize-160x120-to-168x100.h264 b/crates/h264/tests/fixtures/resize-160x120-to-168x100.h264
new file mode 100644
index 0000000000000000000000000000000000000000..8b6affb6a5b4128c13b76bbb933b52d4c694f865
GIT binary patch
literal 1559
zcmeHGziSjh6yBJ`MnOSAi-02vHo3jsy}LCY3>ZT&jiMk{%4T+U_IA15o!yx^Z_h#w
zl0vYvNFfOZto#eCgcM?v!cqekX%uXf_z%Q4dv~^y!Y<45=9~AMdG9j}W2$p&=hEJZ
z^=FS}ZW_k40piT`$I~wjFh#p-y9mycvxkSp*X1AYzwfQQ+nE1?_OAT=RXT1H)ez-^
zA=_;s(Qq6G`HhxqwFnqiOmL{*xwm|~)<laBm%uY%6bwr|A0#YP$g!+O&9R&oC?lov
zcD>&3_su79z<5G3lZ#GWS1}`%Cg8(!74uBC5hXsM*g}GZxPb!ZC!BV%-L~2mA{j{r
zl3}ZaduiJ?N*Rt=iDb_QbRFe#fNd>35n$W2AP59X<B|oQ&Zr|iL9!0Rwu@*acuG77
zwUH7mNn#0Tp<D>4f);3zf(#f5p7M-g$DW6ZA(6_<WjD^jb)2BcJsyUVDO_`qiUdSR
z+(ZfIT@t~?o9JvLlbAv;6NNQW=(3rpiqSYFN;ec|iiw1PH|YJOC&<8~Jk3ef8oZSf
zB+eigI0~YDLP1g{0rgqjiBt}#%LZV^?ihG!oIzufvW(H5PE-Z!rx8p>a2M43+cty=
zim3=u>cjKsrr?5|hH0Tfw}LIx1(@rs)k#Y1-T;MEEQdOA4sQ)}g;6wNdIgM855*Y5
z-m&NFrw%S|8<&eYW99`N8XL*x_}l7zethJAUoZ9ItAz{u_aVK84`$2rt0TC2ZRd?f
zBR+ik_Im29=7Sc~I|pl5huV0|i2uxp#xW!Q#fabj(0Kb{LWIquGhttEaz%r?)lye9
MIJZ600u8qQ0CcY!Q2+n{

literal 0
HcmV?d00001

diff --git a/crates/h264/tests/fixtures/solid-320x240.h264 b/crates/h264/tests/fixtures/solid-320x240.h264
new file mode 100644
index 0000000000000000000000000000000000000000..dc79446524d292b5ed5eeff7ec0d0467cb35c038
GIT binary patch
literal 1950
zcmeHGKZ_GV6yI=nHa23Th2VfE3SKt5n`AErrikJ28o@&Bbe+u3W|!>lOlBr#V-<*n
zpTOcc;lM9orInEWTG0zwSP3@Db%MqDCdplMUqB?w^7i-sKi=D)Wm%=}z3KH?sr9FH
z$+FfgBi5$Jlg+UOzW8u*h~Rr+<K(3Ob?3*&@3Y+xueXlS?8eVuh3D5$8Bs17a{W4z
zRnPNKr&{-&IswP74FQ!04|ndDYpC_O4Ur+E;AnF(N?D|l=Q!1}=XiB6##)PJr7|22
z?dM6zcuI1c%WlPVv16U35W|H|c&?g=k`AHRL6SwdibB>&IqhM$=`<Zga*~b|!%hKu
z;kqu$7>-$i)Sv@s8woYSu91NZv1>b!1OjDA!NR~)G#P;;d6!|=M>Li^BLSqkNK2Nc
zi2~Fp8X?s%0_|rYLq@_EJZIQ*x1eK0ln#XIB?3a11^Oc3QKXp0We@3CLWY8AQqFrM
z1|>MPxk#l6g;`Dw&ca~Y=5pSQCK=IYpd{B!rUatF-bn|Ni~`CtLFS{uuCydc4z(aq
z5)%_ik}(Bn$dYcX1)v@qfgAfv5M)V?Ye-R+GdeJZ=E-I?lBpPUNrSVoAx%<DWrVU0
ztj7!m3ihhDgZgF^?ASg)VXDr*q`>}NFeuFg^hpHl8tw|GsKNF6a7J?!3x2>7d-d|-
z@zn!sQ(d#x+jMO0ecC_wycv9X@_)Tg4fk4mjVs?SA1&acjo<6<7w}nSdh^`^j_;ho
igIi0uqVtN*|2my-8#;e}JGLh2IX3UF=nT}K)A=t^qveSJ

literal 0
HcmV?d00001

diff --git a/scripts/make-h264-fixtures.sh b/scripts/make-h264-fixtures.sh
new file mode 100755
index 0000000..c1d97fa
--- /dev/null
+++ b/scripts/make-h264-fixtures.sh
@@ -0,0 +1,31 @@
+#!/bin/zsh
+# Regenerates the Annex-B fixtures in crates/h264/tests/fixtures with ffmpeg and libx264.
+# Written against: ffmpeg version 9.0.2 (Homebrew), libx264 enabled.
+#
+# The streams match what the GL.iNet Comet sends: Baseline profile, level 3.1
+# (profile_level_id 42E01F), no B-frames, one slice per picture, and SPS/PPS in front of
+# every IDR. Every clip is a run of solid frames, so decoded pixels are easy to check.
+set -euo pipefail
+[[ -d /opt/homebrew/bin ]] && export PATH=/opt/homebrew/bin:$PATH
+root=${0:A:h:h}
+out=$root/crates/h264/tests/fixtures
+tmp=$(mktemp -d)
+trap 'rm -rf $tmp' EXIT
+
+# clip <file> <color> <size> <frames>: one closed GOP per clip, so each clip starts with an IDR.
+clip() {
+  ffmpeg -v error -y -f lavfi -i "color=c=${2}:s=${3}:r=30:d=10" -frames:v $4 \
+    -c:v libx264 -profile:v baseline -level 3.1 -pix_fmt yuv420p -bf 0 \
+    -x264-params "keyint=6:min-keyint=6:scenecut=0:slices=1:repeat-headers=1:info=0" \
+    -f h264 $1
+}
+
+# solid-320x240: two IDRs, red then blue.
+clip $tmp/red.h264 0xFF0000 320x240 6
+clip $tmp/blue.h264 0x0000FF 320x240 6
+cat $tmp/red.h264 $tmp/blue.h264 > $out/solid-320x240.h264
+
+# resize: the second clip brings a new SPS. 100 is not a multiple of 16, so it is cropped.
+clip $tmp/green.h264 0x00FF00 160x120 4
+clip $tmp/white.h264 0xFFFFFF 168x100 4
+cat $tmp/green.h264 $tmp/white.h264 > $out/resize-160x120-to-168x100.h264
````

- [ ] **Step 2: Run the gate.** Run the per-task gate (Global Constraints).

Expected: everything passes; `cargo test --workspace --locked` reports 829 passing tests in total and none failing.

- [ ] **Step 3: Commit.** Delete `task-1.diff`, then:

```bash
git add Cargo.lock Cargo.toml crates/h264/Cargo.toml crates/h264/src/annexb.rs crates/h264/src/lib.rs crates/h264/src/sps.rs crates/h264/src/stub.rs crates/h264/tests/common/mod.rs crates/h264/tests/fixtures.rs crates/h264/tests/fixtures/resize-160x120-to-168x100.h264 crates/h264/tests/fixtures/solid-320x240.h264 scripts/make-h264-fixtures.sh
git commit -m "feat(h264): Annex-B parsing, SPS sizes and a stand-in decoder" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 2: `h264` — decode with VideoToolbox


**Files:**
- Create: `crates/h264/src/vt.rs`, `crates/h264/tests/vt.rs`
- Modify: `crates/h264/Cargo.toml`, `crates/h264/src/lib.rs`, `crates/h264/tests/fixtures.rs`, `Cargo.lock`

**Interfaces:**
- **Consumes:** Task 1's trait, `ParameterSets`, `nal_units`, `to_length_prefixed` and fixtures.
- **Produces:** `VtDecoder` (Apple only; `new()`, `Default`), returned by `platform_decoder()` on Apple targets. Same keyframe rules as `StubDecoder`. `kVTInvalidSessionErr` anywhere → `SessionLost` (the caller resets); other decode failures → `Corrupt`; a session that can't be created → `Unsupported("VTDecompressionSessionCreate failed (N)")`.

Spec §4. A new session is made when the SPS or PPS change; each access unit's slices go in as one sample, decoded synchronously, with BGRA output; the record callback stores the picture in a `Mutex` the decoder owns. Hardware decoding is VideoToolbox's default and software fallback is allowed. The crate becomes `#![deny(unsafe_code)]` with `#[allow(unsafe_code)]` on `mod vt` only. Task 1's `platform_decoder_decodes_the_fixture` checks the stub's colour, so it now runs on non-Apple targets only; `tests/vt.rs` covers Apple. Decoding took about 0.7 ms per 320x240 frame in a release build.

- [ ] **Step 1: Apply the change.** Save this diff to `task-2.diff` and run `git apply task-2.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 3a2bcfe..787a54a 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1560,6 +1560,10 @@ dependencies = [
 name = "halo-h264"
 version = "0.1.0"
 dependencies = [
+ "objc2-core-foundation",
+ "objc2-core-media",
+ "objc2-core-video",
+ "objc2-video-toolbox",
  "thiserror 2.0.21",
 ]
 
@@ -3016,6 +3020,44 @@ dependencies = [
  "autocfg",
 ]
 
+[[package]]
+name = "objc2-core-foundation"
+version = "0.3.2"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "2a180dd8642fa45cdb7dd721cd4c11b1cadd4929ce112ebd8b9f5803cc79d536"
+
+[[package]]
+name = "objc2-core-media"
+version = "0.3.2"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "05ec576860167a15dd9fce7fbee7512beb4e31f532159d3482d1f9c6caedf31d"
+dependencies = [
+ "bitflags 2.13.2",
+ "objc2-core-foundation",
+]
+
+[[package]]
+name = "objc2-core-video"
+version = "0.3.2"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "d425caf1df73233f29fd8a5c3e5edbc30d2d4307870f802d18f00d83dc5141a6"
+dependencies = [
+ "bitflags 2.13.2",
+ "objc2-core-foundation",
+]
+
+[[package]]
+name = "objc2-video-toolbox"
+version = "0.3.2"
+source = "registry+https://github.com/rust-lang/crates.io-index"
+checksum = "05bf9a3c14831a7d9641b0d81d87dd913ee238a012b2fde27db5a84b56f5df3e"
+dependencies = [
+ "bitflags 2.13.2",
+ "objc2-core-foundation",
+ "objc2-core-media",
+ "objc2-core-video",
+]
+
 [[package]]
 name = "oid"
 version = "0.2.1"
diff --git a/crates/h264/Cargo.toml b/crates/h264/Cargo.toml
index d1aef10..4cceb86 100644
--- a/crates/h264/Cargo.toml
+++ b/crates/h264/Cargo.toml
@@ -8,5 +8,11 @@ publish.workspace = true
 [dependencies]
 thiserror.workspace = true
 
+[target.'cfg(target_vendor = "apple")'.dependencies]
+objc2-core-foundation = { version = "0.3", default-features = false, features = ["std", "CFBase", "CFDictionary", "CFNumber"] }
+objc2-core-media = { version = "0.3", default-features = false, features = ["std", "CMBase", "CMBlockBuffer", "CMFormatDescription", "CMSampleBuffer", "CMTime"] }
+objc2-core-video = { version = "0.3", default-features = false, features = ["std", "CVBase", "CVBuffer", "CVImageBuffer", "CVPixelBuffer", "CVPixelBufferPool", "CVReturn"] }
+objc2-video-toolbox = { version = "0.3", default-features = false, features = ["std", "objc2-core-media", "objc2-core-video", "VTDecompressionSession", "VTErrors"] }
+
 [lints]
 workspace = true
diff --git a/crates/h264/src/lib.rs b/crates/h264/src/lib.rs
index 854d4f4..bfa9d90 100644
--- a/crates/h264/src/lib.rs
+++ b/crates/h264/src/lib.rs
@@ -1,14 +1,19 @@
 //! H.264 decoding for Halo's KVM connections: Annex-B parsing, the picture size an SPS
 //! announces, and the decoder interface a session drives one access unit at a time.
-#![forbid(unsafe_code)]
+#![deny(unsafe_code)]
 
 mod annexb;
 mod sps;
 mod stub;
+#[cfg(target_vendor = "apple")]
+#[allow(unsafe_code)]
+mod vt;
 
 pub use annexb::{nal_type, nal_units, to_length_prefixed, ParameterSets};
 pub use sps::{parse_sps, SpsInfo};
 pub use stub::StubDecoder;
+#[cfg(target_vendor = "apple")]
+pub use vt::VtDecoder;
 
 /// One decoded picture, borrowed from the decoder for the duration of the callback.
 pub struct DecodedFrame<'a> {
@@ -49,7 +54,10 @@ pub trait H264Decoder: Send {
     fn reset(&mut self);
 }
 
-/// The best decoder this build has. For now that is the stand-in on every platform.
+/// The best decoder this build has: VideoToolbox on Apple devices, the stand-in elsewhere.
 pub fn platform_decoder() -> Box<dyn H264Decoder> {
+    #[cfg(target_vendor = "apple")]
+    return Box::new(VtDecoder::new());
+    #[cfg(not(target_vendor = "apple"))]
     Box::new(StubDecoder::new())
 }
diff --git a/crates/h264/src/vt.rs b/crates/h264/src/vt.rs
new file mode 100644
index 0000000..fad9372
--- /dev/null
+++ b/crates/h264/src/vt.rs
@@ -0,0 +1,342 @@
+//! Hardware H.264 decoding through VideoToolbox, on macOS and iOS.
+use std::ffi::c_void;
+use std::ptr::NonNull;
+use std::sync::Mutex;
+
+use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFType};
+use objc2_core_media::{
+    kCMBlockBufferAssureMemoryNowFlag, CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMTime,
+    CMVideoFormatDescriptionCreateFromH264ParameterSets,
+};
+use objc2_core_video::{
+    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA, kCVReturnSuccess, CVImageBuffer,
+    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
+    CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
+    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
+};
+use objc2_video_toolbox::{
+    kVTInvalidSessionErr, VTDecodeFrameFlags, VTDecodeInfoFlags,
+    VTDecompressionOutputCallbackRecord, VTDecompressionSession,
+};
+
+use crate::annexb::{nal_type, nal_units, ParameterSets, NAL_IDR, NAL_SLICE};
+use crate::{to_length_prefixed, DecodeError, DecodedFrame, H264Decoder};
+
+type OSStatus = i32;
+
+/// What the output callback leaves behind for the decode call that triggered it.
+#[derive(Default)]
+struct Output {
+    status: OSStatus,
+    picture: Option<CFRetained<CVPixelBuffer>>,
+}
+
+/// The output callback: keeps the picture VideoToolbox hands over.
+///
+/// # Safety
+///
+/// `refcon` must point to a live `Mutex<Output>`; the decoder guarantees that by owning
+/// the mutex for longer than the session.
+unsafe extern "C-unwind" fn on_picture(
+    refcon: *mut c_void,
+    _source_frame_refcon: *mut c_void,
+    status: OSStatus,
+    _info: VTDecodeInfoFlags,
+    image: *mut CVImageBuffer,
+    _presentation_time: CMTime,
+    _duration: CMTime,
+) {
+    // SAFETY: `refcon` is the `Mutex<Output>` registered at session creation (see above).
+    let output = unsafe { &*refcon.cast::<Mutex<Output>>() };
+    let mut output = output.lock().unwrap_or_else(|e| e.into_inner());
+    output.status = status;
+    output.picture = NonNull::new(image).map(|image| {
+        // SAFETY: VideoToolbox passes a valid image buffer; retaining it keeps it alive
+        // after the callback returns.
+        unsafe { CFRetained::retain(image) }
+    });
+}
+
+/// Decodes with a `VTDecompressionSession`, rebuilt whenever the SPS or PPS changes.
+///
+/// A slice that arrives before the parameter sets, or before the first IDR since the start
+/// or the last [`reset`](H264Decoder::reset), fails with [`DecodeError::NeedKeyframe`].
+/// A session the system invalidated (iOS does this when the app is backgrounded) fails with
+/// [`DecodeError::SessionLost`] and is dropped; the caller resets and asks for a key frame.
+pub struct VtDecoder {
+    params: ParameterSets,
+    session: Option<CFRetained<VTDecompressionSession>>,
+    format: Option<CFRetained<CMFormatDescription>>,
+    seen_idr: bool,
+    /// Boxed so the session's callback can hold its address across moves of the decoder.
+    output: Box<Mutex<Output>>,
+}
+
+// SAFETY: A VTDecompressionSession may be used from any thread as long as only one thread
+// uses it at a time, and `&mut self` guarantees that. The format description and the
+// retained pixel buffer are immutable CoreFoundation objects, which are thread-safe.
+unsafe impl Send for VtDecoder {}
+
+impl Default for VtDecoder {
+    fn default() -> Self {
+        Self::new()
+    }
+}
+
+impl VtDecoder {
+    pub fn new() -> Self {
+        Self {
+            params: ParameterSets::new(),
+            session: None,
+            format: None,
+            seen_idr: false,
+            output: Box::default(),
+        }
+    }
+
+    /// Tears the session down and forgets its format.
+    fn drop_session(&mut self) {
+        if let Some(session) = self.session.take() {
+            // SAFETY: The session is valid and nothing else uses it; after this it is only
+            // released.
+            unsafe { session.invalidate() };
+        }
+        self.format = None;
+    }
+
+    /// Builds a format description and session from the remembered SPS and PPS.
+    fn create_session(&mut self) -> Result<(), DecodeError> {
+        self.drop_session();
+        let (Some(sps), Some(pps)) = (self.params.sps(), self.params.pps()) else {
+            return Ok(());
+        };
+        let pointers = [NonNull::from(&sps[0]), NonNull::from(&pps[0])];
+        let sizes = [sps.len(), pps.len()];
+        let mut format = std::ptr::null();
+        // SAFETY: The pointer and size arrays both hold two entries that outlive the call,
+        // and `format` is a valid out-pointer. The function copies the parameter sets.
+        let status = unsafe {
+            CMVideoFormatDescriptionCreateFromH264ParameterSets(
+                None,
+                2,
+                NonNull::from(&pointers[0]),
+                NonNull::from(&sizes[0]),
+                4,
+                NonNull::from(&mut format),
+            )
+        };
+        let format = NonNull::new(format.cast_mut()).filter(|_| status == 0);
+        let Some(format) = format else {
+            return Err(DecodeError::Corrupt("the parameter sets are not valid"));
+        };
+        // SAFETY: The create function returned a +1 reference, which this takes over.
+        let format = unsafe { CFRetained::from_raw(format) };
+
+        // Ask for BGRA; everything else (hardware or software, the size) is up to VideoToolbox.
+        // SAFETY: CoreVideo defines this constant string for the life of the process.
+        let format_key: &CFType = unsafe { kCVPixelBufferPixelFormatTypeKey }.as_ref();
+        let bgra = CFNumber::new_i32(kCVPixelFormatType_32BGRA as i32);
+        let bgra: &CFType = bgra.as_ref();
+        let attributes = CFDictionary::from_slices(&[format_key], &[bgra]);
+
+        let callback = VTDecompressionOutputCallbackRecord {
+            decompressionOutputCallback: Some(on_picture),
+            decompressionOutputRefCon: (&*self.output as *const Mutex<Output>).cast_mut().cast(),
+        };
+        let mut session = std::ptr::null_mut();
+        // SAFETY: `format` and `attributes` are valid; `callback` is copied by the call and
+        // its refcon outlives the session (`self.output` is only dropped after
+        // `drop_session`); `session` is a valid out-pointer.
+        let status = unsafe {
+            VTDecompressionSession::create(
+                None,
+                &format,
+                None,
+                Some(attributes.as_opaque()),
+                &callback,
+                NonNull::from(&mut session),
+            )
+        };
+        let Some(session) = NonNull::new(session).filter(|_| status == 0) else {
+            return Err(DecodeError::Unsupported(format!(
+                "VTDecompressionSessionCreate failed ({status})"
+            )));
+        };
+        // SAFETY: The create function returned a +1 reference, which this takes over.
+        self.session = Some(unsafe { CFRetained::from_raw(session) });
+        self.format = Some(format);
+        self.seen_idr = false;
+        Ok(())
+    }
+
+    /// Decodes length-prefixed slice data as one sample, returning the picture, if any.
+    fn decode_sample(
+        &mut self,
+        data: &[u8],
+    ) -> Result<Option<CFRetained<CVPixelBuffer>>, DecodeError> {
+        let (Some(session), Some(format)) = (&self.session, &self.format) else {
+            return Err(DecodeError::NeedKeyframe);
+        };
+        let corrupt = DecodeError::Corrupt("VideoToolbox could not decode the frame");
+
+        let mut block = std::ptr::null_mut();
+        // SAFETY: With a null memory block CoreMedia allocates `data.len()` bytes itself;
+        // `block` is a valid out-pointer.
+        let status = unsafe {
+            CMBlockBuffer::create_with_memory_block(
+                None,
+                std::ptr::null_mut(),
+                data.len(),
+                None,
+                std::ptr::null(),
+                0,
+                data.len(),
+                kCMBlockBufferAssureMemoryNowFlag,
+                NonNull::from(&mut block),
+            )
+        };
+        let Some(block) = NonNull::new(block).filter(|_| status == 0) else {
+            return Err(corrupt);
+        };
+        // SAFETY: The create function returned a +1 reference, which this takes over.
+        let block = unsafe { CFRetained::from_raw(block) };
+        // SAFETY: `data` is valid for `data.len()` bytes and the block was allocated with
+        // exactly that length.
+        let status = unsafe {
+            CMBlockBuffer::replace_data_bytes(NonNull::from(data).cast(), &block, 0, data.len())
+        };
+        if status != 0 {
+            return Err(corrupt);
+        }
+
+        let sizes = [data.len()];
+        let mut sample = std::ptr::null_mut();
+        // SAFETY: `block` and `format` are valid, one sample of `sizes[0]` bytes fills the
+        // block, there are no timing entries, and `sample` is a valid out-pointer.
+        let status = unsafe {
+            CMSampleBuffer::create_ready(
+                None,
+                Some(&block),
+                Some(format),
+                1,
+                0,
+                std::ptr::null(),
+                1,
+                sizes.as_ptr(),
+                NonNull::from(&mut sample),
+            )
+        };
+        let Some(sample) = NonNull::new(sample).filter(|_| status == 0) else {
+            return Err(corrupt);
+        };
+        // SAFETY: The create function returned a +1 reference, which this takes over.
+        let sample = unsafe { CFRetained::from_raw(sample) };
+
+        *self.output.lock().unwrap_or_else(|e| e.into_inner()) = Output::default();
+        // SAFETY: The session and sample are valid; there is no per-frame refcon and the
+        // info flags out-pointer may be null.
+        let status = unsafe {
+            session.decode_frame(
+                &sample,
+                VTDecodeFrameFlags(0),
+                std::ptr::null_mut(),
+                std::ptr::null_mut(),
+            )
+        };
+        // The callback may run on another thread; wait so its result is in place.
+        // SAFETY: The session is valid.
+        let waited = unsafe { session.wait_for_asynchronous_frames() };
+        let output = std::mem::take(&mut *self.output.lock().unwrap_or_else(|e| e.into_inner()));
+        if [status, waited, output.status].contains(&kVTInvalidSessionErr) {
+            self.drop_session();
+            return Err(DecodeError::SessionLost);
+        }
+        if status != 0 || waited != 0 || output.status != 0 {
+            return Err(corrupt);
+        }
+        Ok(output.picture)
+    }
+}
+
+/// Lends the pixels of a BGRA pixel buffer to `f`.
+fn with_pixels(
+    picture: &CVPixelBuffer,
+    f: &mut dyn FnMut(DecodedFrame<'_>),
+) -> Result<(), DecodeError> {
+    let corrupt = DecodeError::Corrupt("VideoToolbox could not decode the frame");
+    // SAFETY: `picture` is a valid pixel buffer; the lock is paired with the unlock below.
+    if unsafe { CVPixelBufferLockBaseAddress(picture, CVPixelBufferLockFlags::ReadOnly) }
+        != kCVReturnSuccess
+    {
+        return Err(corrupt);
+    }
+    let width = CVPixelBufferGetWidth(picture);
+    let height = CVPixelBufferGetHeight(picture);
+    let stride = CVPixelBufferGetBytesPerRow(picture);
+    let base = CVPixelBufferGetBaseAddress(picture).cast::<u8>();
+    let result = if base.is_null() || stride < width * 4 {
+        Err(corrupt)
+    } else {
+        // SAFETY: While the base address is locked it points to `stride * height` readable
+        // bytes of BGRA pixels, valid until the unlock below.
+        let bgra = unsafe { std::slice::from_raw_parts(base, stride * height) };
+        f(DecodedFrame {
+            width: width as u32,
+            height: height as u32,
+            stride,
+            bgra,
+        });
+        Ok(())
+    };
+    // SAFETY: Balances the successful lock above.
+    unsafe { CVPixelBufferUnlockBaseAddress(picture, CVPixelBufferLockFlags::ReadOnly) };
+    result
+}
+
+impl H264Decoder for VtDecoder {
+    fn decode(
+        &mut self,
+        au: &[u8],
+        f: &mut dyn FnMut(DecodedFrame<'_>),
+    ) -> Result<bool, DecodeError> {
+        let nals = nal_units(au);
+        if self.params.update(&nals) {
+            self.create_session()?;
+        }
+        // The same rules as the stand-in decoder: no slice decodes before an IDR.
+        let mut slices = Vec::new();
+        for nal in &nals {
+            match nal_type(nal) {
+                NAL_IDR => self.seen_idr = true,
+                NAL_SLICE if !self.seen_idr => return Err(DecodeError::NeedKeyframe),
+                NAL_SLICE => {}
+                _ => continue,
+            }
+            slices.push(*nal);
+        }
+        if slices.is_empty() {
+            return Ok(false);
+        }
+        if self.session.is_none() {
+            return Err(DecodeError::NeedKeyframe);
+        }
+        // One access unit is one picture, so its slices go in as one sample.
+        let Some(picture) = self.decode_sample(&to_length_prefixed(&slices))? else {
+            return Ok(false);
+        };
+        with_pixels(&picture, f)?;
+        Ok(true)
+    }
+
+    fn reset(&mut self) {
+        self.drop_session();
+        self.params.clear();
+        self.seen_idr = false;
+    }
+}
+
+impl Drop for VtDecoder {
+    fn drop(&mut self) {
+        self.drop_session();
+    }
+}
diff --git a/crates/h264/tests/fixtures.rs b/crates/h264/tests/fixtures.rs
index 9706dc8..a87bd54 100644
--- a/crates/h264/tests/fixtures.rs
+++ b/crates/h264/tests/fixtures.rs
@@ -4,8 +4,8 @@ mod common;
 
 use common::{access_units, fixture};
 use halo_h264::{
-    nal_type, nal_units, parse_sps, platform_decoder, DecodeError, DecodedFrame, H264Decoder,
-    ParameterSets, SpsInfo, StubDecoder,
+    nal_type, nal_units, parse_sps, DecodeError, DecodedFrame, H264Decoder, ParameterSets, SpsInfo,
+    StubDecoder,
 };
 
 const STUB_PIXEL: [u8; 4] = [0x40, 0x80, 0xC0, 0xFF];
@@ -161,8 +161,11 @@ fn parameter_sets_notice_the_resize() {
     );
 }
 
+/// Where the platform decoder is the stand-in; Apple's real decoder is in `tests/vt.rs`.
+#[cfg(not(target_vendor = "apple"))]
 #[test]
 fn platform_decoder_decodes_the_fixture() {
+    use halo_h264::platform_decoder;
     let units = access_units(&fixture("solid-320x240.h264"));
     let results = run(&mut *platform_decoder(), &units);
     assert!(results.iter().all(|r| r.is_ok()));
diff --git a/crates/h264/tests/vt.rs b/crates/h264/tests/vt.rs
new file mode 100644
index 0000000..7af55fb
--- /dev/null
+++ b/crates/h264/tests/vt.rs
@@ -0,0 +1,126 @@
+//! The VideoToolbox decoder against real x264 streams (Apple targets only).
+#![cfg(target_vendor = "apple")]
+mod common;
+
+use common::{access_units, fixture};
+use halo_h264::{platform_decoder, DecodeError, DecodedFrame, H264Decoder, VtDecoder};
+
+/// What the test keeps of a picture: its size and the BGRA pixel at its centre.
+#[derive(Debug, Clone, Copy, PartialEq)]
+struct Shot {
+    width: u32,
+    height: u32,
+    centre: [u8; 4],
+}
+
+fn shoot(frame: &DecodedFrame<'_>) -> Shot {
+    assert!(frame.stride >= frame.width as usize * 4);
+    assert_eq!(frame.bgra.len(), frame.stride * frame.height as usize);
+    let at = (frame.height as usize / 2) * frame.stride + (frame.width as usize / 2) * 4;
+    Shot {
+        width: frame.width,
+        height: frame.height,
+        centre: frame.bgra[at..at + 4].try_into().unwrap(),
+    }
+}
+
+fn decode_one(decoder: &mut dyn H264Decoder, au: &[u8]) -> Result<Option<Shot>, DecodeError> {
+    let mut shot = None;
+    let produced = decoder.decode(au, &mut |frame| shot = Some(shoot(&frame)))?;
+    assert_eq!(produced, shot.is_some());
+    Ok(shot)
+}
+
+fn near(actual: [u8; 4], bgr: [u8; 3]) -> bool {
+    actual[3] == 255
+        && actual[..3]
+            .iter()
+            .zip(bgr)
+            .all(|(a, e)| a.abs_diff(e) <= 12)
+}
+
+const RED: [u8; 3] = [0, 0, 255];
+const BLUE: [u8; 3] = [255, 0, 0];
+const GREEN: [u8; 3] = [0, 255, 0];
+const WHITE: [u8; 3] = [255, 255, 255];
+
+fn decode_all(decoder: &mut dyn H264Decoder, units: &[Vec<u8>]) -> Vec<Shot> {
+    units
+        .iter()
+        .map(|au| decode_one(decoder, au).unwrap().expect("a picture"))
+        .collect()
+}
+
+#[test]
+fn decodes_the_solid_fixture_in_colour() {
+    let units = access_units(&fixture("solid-320x240.h264"));
+    let shots = decode_all(&mut VtDecoder::new(), &units);
+    assert_eq!(shots.len(), 12);
+    assert!(shots.iter().all(|s| (s.width, s.height) == (320, 240)));
+    assert!(near(shots[0].centre, RED), "{:?}", shots[0]);
+    assert!(near(shots[11].centre, BLUE), "{:?}", shots[11]);
+}
+
+#[test]
+fn follows_a_resolution_change() {
+    let units = access_units(&fixture("resize-160x120-to-168x100.h264"));
+    let shots = decode_all(&mut VtDecoder::new(), &units);
+    assert_eq!(shots.len(), 8);
+    assert!(shots[..4].iter().all(|s| (s.width, s.height) == (160, 120)));
+    assert!(shots[4..].iter().all(|s| (s.width, s.height) == (168, 100)));
+    assert!(near(shots[3].centre, GREEN), "{:?}", shots[3]);
+    assert!(near(shots[7].centre, WHITE), "{:?}", shots[7]);
+}
+
+#[test]
+fn a_p_frame_needs_a_key_frame_first() {
+    let units = access_units(&fixture("solid-320x240.h264"));
+    let mut decoder = VtDecoder::new();
+    assert_eq!(
+        decode_one(&mut decoder, &units[1]),
+        Err(DecodeError::NeedKeyframe)
+    );
+    assert!(decode_one(&mut decoder, &units[0]).unwrap().is_some());
+}
+
+#[test]
+fn reset_waits_for_the_next_key_frame() {
+    let units = access_units(&fixture("solid-320x240.h264"));
+    let mut decoder = VtDecoder::new();
+    decode_all(&mut decoder, &units[..3]);
+    decoder.reset();
+    assert_eq!(
+        decode_one(&mut decoder, &units[3]),
+        Err(DecodeError::NeedKeyframe)
+    );
+    assert!(decode_one(&mut decoder, &units[0]).unwrap().is_some());
+}
+
+#[test]
+fn survives_a_garbage_slice_and_recovers() {
+    let units = access_units(&fixture("solid-320x240.h264"));
+    let mut decoder = VtDecoder::new();
+    assert!(decode_one(&mut decoder, &units[0]).unwrap().is_some());
+    let mut garbage = vec![0, 0, 0, 1, 0x41];
+    garbage.extend((0..200u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8 | 1));
+    // Corrupt data may fail or be concealed; it must not panic or wedge the decoder.
+    let _ = decode_one(&mut decoder, &garbage);
+    let again = decode_one(&mut decoder, &units[0])
+        .or_else(|_| decode_one(&mut decoder, &units[0]))
+        .unwrap();
+    assert!(near(again.expect("a picture").centre, RED));
+}
+
+#[test]
+fn the_platform_decoder_decodes_real_colours() {
+    let units = access_units(&fixture("solid-320x240.h264"));
+    let shot = decode_one(platform_decoder().as_mut(), &units[0])
+        .unwrap()
+        .unwrap();
+    assert_ne!(
+        shot.centre,
+        [0x40, 0x80, 0xC0, 0xFF],
+        "that is the stand-in"
+    );
+    assert!(near(shot.centre, RED), "{shot:?}");
+}
````

- [ ] **Step 2: Run the gate.** Run the per-task gate (Global Constraints), then `cargo build -p halo-h264 --target aarch64-apple-ios` and `--target aarch64-apple-ios-sim`.

Expected: everything passes; `cargo test --workspace --locked` reports 834 passing tests in total and none failing.

- [ ] **Step 3: Commit.** Delete `task-2.diff`, then:

```bash
git add Cargo.lock crates/h264/Cargo.toml crates/h264/src/lib.rs crates/h264/src/vt.rs crates/h264/tests/fixtures.rs crates/h264/tests/vt.rs
git commit -m "feat(h264): decode with VideoToolbox on Apple devices" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 3: `proto-pikvm` — errors, the sign-in token and kvmd's wire formats


**Files:**
- Create: `crates/proto-pikvm/Cargo.toml`, `crates/proto-pikvm/src/{lib.rs,error.rs,token.rs,input.rs,control.rs,media.rs}`
- Modify: `Cargo.toml`, `Cargo.lock`

**Interfaces:**
- **Produces** (`halo-proto-pikvm`, no networking yet):
  - `PiKvmError { Dns, Refused, Unreachable, Timeout, Io(ErrorKind), CertChanged, BadCredentials, NoH264, Protocol(String), Http { endpoint: &'static str, status: u16 }, Closed }` and `From<io::Error>`.
  - `AuthToken` (`new`, `as_str`; `Debug` prints `AuthToken(***)`) and `from_set_cookie(&str) -> Option<AuthToken>`.
  - `input`: `key_name(usage) -> Option<&'static str>` (117 `KeyboardEvent.code` names), `remap(pos, size) -> i16` (the web UI's formula), `Wheel { add(dx, dy) -> Option<(i8, i8)>, reset }` with `STEP = 10.0` and `MAX_DELTA = 1000.0`, `normalize_newlines`, `untypable`.
  - `control`: `PING`, `Button { Left, Middle, Right }`, `key`, `mouse_button`, `mouse_move`, `wheel` (each returns the binary frame), `ControlIn { Pong, Streamer { online: Option<bool> }, Other }`, `parse_text`, `parse_binary`.
  - `media`: `START_H264`, `PING`, `KEYFRAME`, `MediaInfo { h264, profile_level_id }`, `parse_media_info`, `MediaIn { Video { key, data }, Pong, Other }`, `parse_binary`.

Spec §3.4 and §3.5, with the binary HID frames the Comet's web UI actually sends (see Deviations). The Comet's first video bytes, `01 01 00 00 00 01 67 64`, are a test case.

- [ ] **Step 1: Apply the change.** Save this diff to `task-3.diff` and run `git apply task-3.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index 787a54a..ea0e18b 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1567,6 +1567,16 @@ dependencies = [
  "thiserror 2.0.21",
 ]
 
+[[package]]
+name = "halo-proto-pikvm"
+version = "0.1.0"
+dependencies = [
+ "serde",
+ "serde_json",
+ "thiserror 2.0.21",
+ "zeroize",
+]
+
 [[package]]
 name = "halo-proto-proxmox"
 version = "0.1.0"
diff --git a/Cargo.toml b/Cargo.toml
index e77a2d6..66bc762 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -13,6 +13,7 @@ members = [
     "crates/proto-vnc",
     "crates/proto-rdp",
     "crates/proto-proxmox",
+    "crates/proto-pikvm",
     "crates/ssh-testserver",
     "crates/vnc-testserver",
     "crates/rdp-testserver",
@@ -40,6 +41,7 @@ halo-proto-ssh = { path = "crates/proto-ssh" }
 halo-proto-vnc = { path = "crates/proto-vnc" }
 halo-proto-rdp = { path = "crates/proto-rdp" }
 halo-proto-proxmox = { path = "crates/proto-proxmox" }
+halo-proto-pikvm = { path = "crates/proto-pikvm" }
 halo-ssh-testserver = { path = "crates/ssh-testserver" }
 halo-vnc-testserver = { path = "crates/vnc-testserver" }
 halo-rdp-testserver = { path = "crates/rdp-testserver" }
diff --git a/crates/proto-pikvm/Cargo.toml b/crates/proto-pikvm/Cargo.toml
new file mode 100644
index 0000000..71a589c
--- /dev/null
+++ b/crates/proto-pikvm/Cargo.toml
@@ -0,0 +1,15 @@
+[package]
+name = "halo-proto-pikvm"
+version.workspace = true
+edition.workspace = true
+rust-version.workspace = true
+publish.workspace = true
+
+[dependencies]
+serde.workspace = true
+serde_json.workspace = true
+thiserror.workspace = true
+zeroize.workspace = true
+
+[lints]
+workspace = true
diff --git a/crates/proto-pikvm/src/control.rs b/crates/proto-pikvm/src/control.rs
new file mode 100644
index 0000000..ea32d91
--- /dev/null
+++ b/crates/proto-pikvm/src/control.rs
@@ -0,0 +1,236 @@
+//! The control WebSocket (`/api/ws`): binary messages to the KVM for keys, the
+//! mouse and the wheel, and the few things Halo reads back.
+
+use serde::Deserialize;
+
+/// A keep-alive ping; the server answers with the single byte `0xFF`.
+pub const PING: [u8; 1] = [0];
+
+const PONG: u8 = 0xff;
+const KEY: u8 = 1;
+const MOUSE_BUTTON: u8 = 2;
+const MOUSE_MOVE: u8 = 3;
+const MOUSE_WHEEL: u8 = 5;
+
+/// A mouse button kvmd takes by name.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum Button {
+    Left,
+    Middle,
+    Right,
+}
+
+impl Button {
+    fn name(self) -> &'static str {
+        match self {
+            Button::Left => "left",
+            Button::Middle => "middle",
+            Button::Right => "right",
+        }
+    }
+}
+
+/// A key press or release: `[1, state, name...]`. `name` is a browser
+/// `KeyboardEvent.code` (see `input::key_name`). The second flag bit kvmd
+/// calls `finish` is never set.
+pub fn key(name: &str, down: bool) -> Vec<u8> {
+    let mut msg = Vec::with_capacity(2 + name.len());
+    msg.push(KEY);
+    msg.push(u8::from(down));
+    msg.extend_from_slice(name.as_bytes());
+    msg
+}
+
+/// A mouse button press or release: `[2, state, name...]`.
+pub fn mouse_button(button: Button, down: bool) -> Vec<u8> {
+    let mut msg = vec![MOUSE_BUTTON, u8::from(down)];
+    msg.extend_from_slice(button.name().as_bytes());
+    msg
+}
+
+/// An absolute pointer move: `[3, x_hi, x_lo, y_hi, y_lo]`, both big-endian
+/// `i16` (see `input::remap`).
+pub fn mouse_move(x: i16, y: i16) -> Vec<u8> {
+    let [xh, xl] = x.to_be_bytes();
+    let [yh, yl] = y.to_be_bytes();
+    vec![MOUSE_MOVE, xh, xl, yh, yl]
+}
+
+/// A wheel move in steps: `[5, 0, dx, dy]` (the zero is kvmd's "squash" flag).
+/// The signs are kvmd's: positive `dy` scrolls up (see `input::Wheel`).
+pub fn wheel(dx: i8, dy: i8) -> Vec<u8> {
+    vec![MOUSE_WHEEL, 0, dx.to_be_bytes()[0], dy.to_be_bytes()[0]]
+}
+
+/// What Halo takes from a message of the control socket.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum ControlIn {
+    Pong,
+    /// The video source's state. `None` when the message doesn't say.
+    Streamer {
+        online: Option<bool>,
+    },
+    Other,
+}
+
+#[derive(Deserialize)]
+struct Envelope {
+    event_type: String,
+    event: Option<StreamerEvent>,
+}
+
+#[derive(Deserialize)]
+struct StreamerEvent {
+    // `Some(None)` is an explicit `null`: the streamer isn't running.
+    #[serde(default, deserialize_with = "present")]
+    streamer: Option<Option<Streamer>>,
+}
+
+#[derive(Deserialize)]
+struct Streamer {
+    source: Option<Source>,
+}
+
+#[derive(Deserialize)]
+struct Source {
+    online: Option<bool>,
+}
+
+fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
+where
+    D: serde::Deserializer<'de>,
+    T: Deserialize<'de>,
+{
+    Option::<T>::deserialize(d).map(Some)
+}
+
+/// Reads a text message. Only `streamer` events matter: `"streamer": null`
+/// means offline, a `source.online` flag says so itself, and anything absent
+/// stays `None`. Everything else, malformed JSON included, is `Other`.
+pub fn parse_text(text: &str) -> ControlIn {
+    let Ok(envelope) = serde_json::from_str::<Envelope>(text) else {
+        return ControlIn::Other;
+    };
+    if envelope.event_type != "streamer" {
+        return ControlIn::Other;
+    }
+    let online = match envelope.event.and_then(|e| e.streamer) {
+        None => None,
+        Some(None) => Some(false),
+        Some(Some(streamer)) => streamer.source.and_then(|s| s.online),
+    };
+    ControlIn::Streamer { online }
+}
+
+/// Reads a binary message: `[0xFF]` is the pong.
+pub fn parse_binary(data: &[u8]) -> ControlIn {
+    match data {
+        [PONG] => ControlIn::Pong,
+        _ => ControlIn::Other,
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn keys_are_a_state_byte_and_the_name() {
+        assert_eq!(key("KeyA", true), b"\x01\x01KeyA");
+        assert_eq!(key("KeyA", false), b"\x01\x00KeyA");
+        assert_eq!(key("ControlLeft", true), b"\x01\x01ControlLeft");
+    }
+
+    #[test]
+    fn mouse_buttons_are_a_state_byte_and_the_name() {
+        assert_eq!(mouse_button(Button::Left, true), b"\x02\x01left");
+        assert_eq!(mouse_button(Button::Left, false), b"\x02\x00left");
+        assert_eq!(mouse_button(Button::Middle, true), b"\x02\x01middle");
+        assert_eq!(mouse_button(Button::Right, false), b"\x02\x00right");
+    }
+
+    #[test]
+    fn moves_are_big_endian_i16() {
+        assert_eq!(mouse_move(0, 0), [3, 0, 0, 0, 0]);
+        assert_eq!(mouse_move(1, 2), [3, 0, 1, 0, 2]);
+        assert_eq!(mouse_move(0x1234, 0x5678), [3, 0x12, 0x34, 0x56, 0x78]);
+        assert_eq!(mouse_move(-1, -32768), [3, 0xff, 0xff, 0x80, 0x00]);
+        assert_eq!(mouse_move(32767, -2), [3, 0x7f, 0xff, 0xff, 0xfe]);
+    }
+
+    #[test]
+    fn the_wheel_is_two_signed_bytes() {
+        assert_eq!(wheel(0, 0), [5, 0, 0, 0]);
+        assert_eq!(wheel(1, 2), [5, 0, 1, 2]);
+        assert_eq!(wheel(-1, -128), [5, 0, 0xff, 0x80]);
+        assert_eq!(wheel(127, -3), [5, 0, 0x7f, 0xfd]);
+    }
+
+    #[test]
+    fn the_ping_is_one_zero_byte() {
+        assert_eq!(PING, [0]);
+        assert_eq!(parse_binary(&[0xff]), ControlIn::Pong);
+        assert_eq!(parse_binary(&[0x00]), ControlIn::Other);
+        assert_eq!(parse_binary(&[0xff, 0xff]), ControlIn::Other);
+        assert_eq!(parse_binary(&[]), ControlIn::Other);
+    }
+
+    #[test]
+    fn a_streamer_event_says_whether_the_source_is_online() {
+        let online = r#"{"event_type":"streamer","event":{"streamer":{"source":{"online":true,"resolution":{"width":1920,"height":1080}}},"features":{"h264":true}}}"#;
+        assert_eq!(
+            parse_text(online),
+            ControlIn::Streamer { online: Some(true) }
+        );
+        let offline = r#"{"event_type":"streamer","event":{"streamer":{"source":{"online":false,"resolution":{"width":640,"height":480}}}}}"#;
+        assert_eq!(
+            parse_text(offline),
+            ControlIn::Streamer {
+                online: Some(false)
+            }
+        );
+    }
+
+    #[test]
+    fn a_null_streamer_is_offline() {
+        assert_eq!(
+            parse_text(r#"{"event_type":"streamer","event":{"streamer":null}}"#),
+            ControlIn::Streamer {
+                online: Some(false)
+            }
+        );
+    }
+
+    #[test]
+    fn a_partial_streamer_event_leaves_online_unknown() {
+        for text in [
+            r#"{"event_type":"streamer","event":{"features":{"h264":true}}}"#,
+            r#"{"event_type":"streamer","event":{"streamer":{}}}"#,
+            r#"{"event_type":"streamer","event":{"streamer":{"source":{}}}}"#,
+            r#"{"event_type":"streamer","event":{"streamer":{"source":{"resolution":{"width":1,"height":2}}}}}"#,
+            r#"{"event_type":"streamer","event":{}}"#,
+            r#"{"event_type":"streamer"}"#,
+        ] {
+            assert_eq!(
+                parse_text(text),
+                ControlIn::Streamer { online: None },
+                "{text}"
+            );
+        }
+    }
+
+    #[test]
+    fn other_events_and_garbage_are_other() {
+        for text in [
+            r#"{"event_type":"hid","event":{"online":true}}"#,
+            r#"{"event_type":"info","event":{}}"#,
+            r#"{"event":{"streamer":null}}"#,
+            r#"{"event_type":"streamer","event":"nope"}"#,
+            "not json",
+            "",
+            "[]",
+        ] {
+            assert_eq!(parse_text(text), ControlIn::Other, "{text}");
+        }
+    }
+}
diff --git a/crates/proto-pikvm/src/error.rs b/crates/proto-pikvm/src/error.rs
new file mode 100644
index 0000000..3d5fa58
--- /dev/null
+++ b/crates/proto-pikvm/src/error.rs
@@ -0,0 +1,94 @@
+use std::io;
+
+/// Why a KVM call failed or a connection ended. Messages contain no secrets
+/// or addresses.
+#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
+pub enum PiKvmError {
+    #[error("couldn't find the host")]
+    Dns,
+    #[error("connection refused")]
+    Refused,
+    #[error("network unreachable")]
+    Unreachable,
+    #[error("timed out")]
+    Timeout,
+    #[error("network error ({0})")]
+    Io(io::ErrorKind),
+    /// The server's certificate isn't the one accepted earlier.
+    #[error("the server's certificate changed")]
+    CertChanged,
+    /// The user name or password was refused (401 or 403 at login).
+    #[error("the user name or password was refused")]
+    BadCredentials,
+    /// The KVM offers no H.264 video (a JPEG-only PiKVM).
+    #[error("This KVM doesn't offer H.264 video.")]
+    NoH264,
+    /// A reply Halo can't use: the endpoint and what was wrong.
+    #[error("KVM protocol error: {0}")]
+    Protocol(String),
+    /// An HTTP status Halo doesn't expect.
+    #[error("the KVM answered {endpoint} with HTTP {status}")]
+    Http { endpoint: &'static str, status: u16 },
+    /// The WebSocket closed.
+    #[error("connection closed")]
+    Closed,
+}
+
+impl From<io::Error> for PiKvmError {
+    fn from(e: io::Error) -> Self {
+        match e.kind() {
+            io::ErrorKind::ConnectionRefused => PiKvmError::Refused,
+            io::ErrorKind::TimedOut => PiKvmError::Timeout,
+            io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable => {
+                PiKvmError::Unreachable
+            }
+            kind => PiKvmError::Io(kind),
+        }
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn io_errors_are_classified() {
+        let cases = [
+            (io::ErrorKind::ConnectionRefused, PiKvmError::Refused),
+            (io::ErrorKind::TimedOut, PiKvmError::Timeout),
+            (io::ErrorKind::NetworkUnreachable, PiKvmError::Unreachable),
+            (io::ErrorKind::HostUnreachable, PiKvmError::Unreachable),
+            (
+                io::ErrorKind::UnexpectedEof,
+                PiKvmError::Io(io::ErrorKind::UnexpectedEof),
+            ),
+            (
+                io::ErrorKind::ConnectionReset,
+                PiKvmError::Io(io::ErrorKind::ConnectionReset),
+            ),
+        ];
+        for (kind, expected) in cases {
+            assert_eq!(
+                PiKvmError::from(io::Error::from(kind)),
+                expected,
+                "{kind:?}"
+            );
+        }
+    }
+
+    #[test]
+    fn messages_are_for_the_user() {
+        assert_eq!(
+            PiKvmError::NoH264.to_string(),
+            "This KVM doesn't offer H.264 video."
+        );
+        assert_eq!(
+            PiKvmError::Http {
+                endpoint: "/api/auth/login",
+                status: 500
+            }
+            .to_string(),
+            "the KVM answered /api/auth/login with HTTP 500"
+        );
+    }
+}
diff --git a/crates/proto-pikvm/src/input.rs b/crates/proto-pikvm/src/input.rs
new file mode 100644
index 0000000..ef224c5
--- /dev/null
+++ b/crates/proto-pikvm/src/input.rs
@@ -0,0 +1,324 @@
+//! Keyboard, pointer and paste input for kvmd: USB HID usages → key names,
+//! pixels → its signed 16-bit axis, scroll deltas → wheel steps, and what its
+//! paste endpoint can type.
+
+/// The browser `KeyboardEvent.code` name kvmd's keymap knows for a USB HID
+/// keyboard usage (page 7). Accepts a bare usage (`0x04` for A) or one with
+/// the page in the high half (`0x0007_0004`).
+///
+/// The table holds only names the keymap is known to have. Power (`0x66`) and
+/// NumpadEqual (`0x67`) are left out: neither could be checked.
+pub fn key_name(usage: u32) -> Option<&'static str> {
+    const LETTERS: [&str; 26] = [
+        "KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI", "KeyJ", "KeyK",
+        "KeyL", "KeyM", "KeyN", "KeyO", "KeyP", "KeyQ", "KeyR", "KeyS", "KeyT", "KeyU", "KeyV",
+        "KeyW", "KeyX", "KeyY", "KeyZ",
+    ];
+    const DIGITS: [&str; 10] = [
+        "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8", "Digit9",
+        "Digit0",
+    ];
+    const FUNCTION: [&str; 24] = [
+        "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14",
+        "F15", "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
+    ];
+    const KEYPAD: [&str; 10] = [
+        "Numpad1", "Numpad2", "Numpad3", "Numpad4", "Numpad5", "Numpad6", "Numpad7", "Numpad8",
+        "Numpad9", "Numpad0",
+    ];
+    let page = usage >> 16;
+    if page != 0 && page != 7 {
+        return None;
+    }
+    let u = (usage & 0xffff) as usize;
+    let name = match u {
+        0x04..=0x1d => LETTERS[u - 0x04],
+        0x1e..=0x27 => DIGITS[u - 0x1e],
+        0x28 => "Enter",
+        0x29 => "Escape",
+        0x2a => "Backspace",
+        0x2b => "Tab",
+        0x2c => "Space",
+        0x2d => "Minus",
+        0x2e => "Equal",
+        0x2f => "BracketLeft",
+        0x30 => "BracketRight",
+        0x31 => "Backslash",
+        0x33 => "Semicolon",
+        0x34 => "Quote",
+        0x35 => "Backquote",
+        0x36 => "Comma",
+        0x37 => "Period",
+        0x38 => "Slash",
+        0x39 => "CapsLock",
+        0x3a..=0x45 => FUNCTION[u - 0x3a],
+        0x46 => "PrintScreen",
+        0x47 => "ScrollLock",
+        0x48 => "Pause",
+        0x49 => "Insert",
+        0x4a => "Home",
+        0x4b => "PageUp",
+        0x4c => "Delete",
+        0x4d => "End",
+        0x4e => "PageDown",
+        0x4f => "ArrowRight",
+        0x50 => "ArrowLeft",
+        0x51 => "ArrowDown",
+        0x52 => "ArrowUp",
+        0x53 => "NumLock",
+        0x54 => "NumpadDivide",
+        0x55 => "NumpadMultiply",
+        0x56 => "NumpadSubtract",
+        0x57 => "NumpadAdd",
+        0x58 => "NumpadEnter",
+        0x59..=0x62 => KEYPAD[u - 0x59],
+        0x63 => "NumpadDecimal",
+        0x64 => "IntlBackslash",
+        0x65 => "ContextMenu",
+        0x68..=0x73 => FUNCTION[u - 0x68 + 12],
+        0xe0 => "ControlLeft",
+        0xe1 => "ShiftLeft",
+        0xe2 => "AltLeft",
+        0xe3 => "MetaLeft",
+        0xe4 => "ControlRight",
+        0xe5 => "ShiftRight",
+        0xe6 => "AltRight",
+        0xe7 => "MetaRight",
+        _ => return None,
+    };
+    Some(name)
+}
+
+/// A pixel position on one axis as kvmd's signed 16-bit coordinate, as its
+/// web UI computes it: `remap(pos, 0, size - 1, -32768, 32767)`. A `size` of
+/// 0 or 1 has no span and gives 0; a `pos` past the edge is held there.
+pub fn remap(pos: u32, size: u32) -> i16 {
+    if size <= 1 {
+        return 0;
+    }
+    let pos = pos.min(size - 1);
+    let scaled = ((pos as f64) / ((size - 1) as f64) * 65535.0).round() as i32 - 32768;
+    scaled.clamp(i16::MIN as i32, i16::MAX as i32) as i16
+}
+
+/// Points of trackpad travel per wheel step, as in `halo-proto-vnc`.
+pub const STEP: f32 = 10.0;
+
+/// The most scroll travel, in points per axis, one `add` call accepts, as in
+/// `halo-proto-vnc`: at most 100 steps, which fits kvmd's signed byte.
+pub const MAX_DELTA: f32 = 1000.0;
+
+/// Turns scroll deltas into kvmd wheel steps, carrying the remainder forward.
+///
+/// Halo's `dy` is positive when the content scrolls down; kvmd's web UI sends
+/// the opposite sign (its `delta.y` is `-sign(deltaY)` times the step), so
+/// the `dy` steps come out negated. `dx` keeps its sign: positive scrolls
+/// right in both.
+///
+/// Unlike the RFB accumulator, which sends one click per step, kvmd's wheel
+/// message carries a count, so one `add` gives one message with the steps
+/// of both axes summed.
+#[derive(Debug, Default, Clone)]
+pub struct Wheel {
+    x: f32,
+    y: f32,
+}
+
+impl Wheel {
+    /// The `(dx, dy)` steps to send once a whole step has built up on either
+    /// axis, else `None`. Non-finite deltas are ignored; each delta is clamped
+    /// to ±`MAX_DELTA`.
+    pub fn add(&mut self, dx: f32, dy: f32) -> Option<(i8, i8)> {
+        if !dx.is_finite() || !dy.is_finite() {
+            return None;
+        }
+        self.x += dx.clamp(-MAX_DELTA, MAX_DELTA);
+        self.y += dy.clamp(-MAX_DELTA, MAX_DELTA);
+        let sx = Self::take(&mut self.x);
+        let sy = Self::take(&mut self.y);
+        if sx == 0 && sy == 0 {
+            return None;
+        }
+        Some((sx, -sy))
+    }
+
+    /// Whole steps in `axis` (toward zero), leaving the remainder.
+    fn take(axis: &mut f32) -> i8 {
+        let steps = (*axis / STEP).trunc();
+        *axis -= steps * STEP;
+        steps.clamp(-127.0, 127.0) as i8
+    }
+
+    /// Forgets the carried remainder.
+    pub fn reset(&mut self) {
+        *self = Self::default();
+    }
+}
+
+/// Turns `\r\n` and a lone `\r` into `\n`, the one line break kvmd's paste
+/// types (as Enter).
+pub fn normalize_newlines(text: &str) -> String {
+    text.replace("\r\n", "\n").replace('\r', "\n")
+}
+
+/// The characters of `text` that kvmd's default US keymap can't type through
+/// `/api/hid/print`: anything but printable ASCII, `\n` and `\t`. Each appears
+/// once, in order of first appearance. Normalize line breaks first
+/// (`normalize_newlines`), or a `\r` is reported.
+pub fn untypable(text: &str) -> Vec<char> {
+    let mut found = Vec::new();
+    for c in text.chars() {
+        let typable = matches!(c, ' '..='~' | '\n' | '\t');
+        if !typable && !found.contains(&c) {
+            found.push(c);
+        }
+    }
+    found
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn hid_usages_map_to_key_names() {
+        let cases = [
+            (0x04, "KeyA"),
+            (0x1d, "KeyZ"),
+            (0x1e, "Digit1"),
+            (0x27, "Digit0"),
+            (0x28, "Enter"),
+            (0x2c, "Space"),
+            (0x3a, "F1"),
+            (0x45, "F12"),
+            (0x68, "F13"),
+            (0x73, "F24"),
+            (0x4c, "Delete"),
+            (0x52, "ArrowUp"),
+            (0x59, "Numpad1"),
+            (0x62, "Numpad0"),
+            (0x64, "IntlBackslash"),
+            (0x65, "ContextMenu"),
+            (0xe0, "ControlLeft"),
+            (0xe3, "MetaLeft"),
+            (0x0007_00e2, "AltLeft"),
+        ];
+        for (usage, name) in cases {
+            assert_eq!(key_name(usage), Some(name), "{usage:#x}");
+        }
+        for usage in [0x00, 0x01, 0x32, 0x66, 0x67, 0x74, 0xe8, 0x000c_00e9] {
+            assert_eq!(key_name(usage), None, "{usage:#x}");
+        }
+    }
+
+    #[test]
+    fn key_names_are_ascii_and_unique() {
+        let mut seen = std::collections::HashSet::new();
+        for usage in 0..=0xffff {
+            if let Some(name) = key_name(usage) {
+                assert!(name.is_ascii() && !name.is_empty(), "{usage:#x}");
+                assert!(seen.insert(name), "{name} appears twice");
+            }
+        }
+        // 26 letters, 10 digits, 24 F keys, 10 keypad digits, 8 modifiers and the rest.
+        assert_eq!(seen.len(), 117);
+    }
+
+    #[test]
+    fn remap_follows_the_web_ui_formula() {
+        assert_eq!(remap(0, 1920), -32768);
+        assert_eq!(remap(1919, 1920), 32767);
+        // 960 / 1919 * 65535 = 32784.58 → 32785 - 32768
+        assert_eq!(remap(960, 1920), 17);
+        assert_eq!(remap(959, 1920), -18);
+        assert_eq!(remap(0, 2), -32768);
+        assert_eq!(remap(1, 2), 32767);
+    }
+
+    #[test]
+    fn remap_of_a_one_pixel_or_empty_axis_is_zero() {
+        assert_eq!(remap(0, 1), 0);
+        assert_eq!(remap(5, 1), 0);
+        assert_eq!(remap(0, 0), 0);
+        assert_eq!(remap(7, 0), 0);
+    }
+
+    #[test]
+    fn remap_holds_positions_past_the_edge() {
+        assert_eq!(remap(5000, 1920), 32767);
+        assert_eq!(remap(u32::MAX, 1920), 32767);
+    }
+
+    #[test]
+    fn the_wheel_gives_steps_and_carries_the_remainder() {
+        let mut w = Wheel::default();
+        assert_eq!(w.add(0.0, 4.0), None);
+        assert_eq!(w.add(0.0, 4.0), None);
+        assert_eq!(w.add(0.0, 4.0), Some((0, -1)), "12 points is one step");
+        assert_eq!(w.add(0.0, 8.0), Some((0, -1)), "2 left over, plus 8");
+        assert_eq!(w.add(0.0, 0.0), None);
+        assert_eq!(w.add(25.0, 0.0), Some((2, 0)));
+        assert_eq!(w.add(5.0, 0.0), Some((1, 0)), "5 left over, plus 5");
+    }
+
+    #[test]
+    fn scrolling_down_sends_negative_dy_and_right_sends_positive_dx() {
+        let mut w = Wheel::default();
+        assert_eq!(w.add(0.0, 10.0), Some((0, -1)));
+        assert_eq!(w.add(0.0, -10.0), Some((0, 1)));
+        assert_eq!(w.add(10.0, 0.0), Some((1, 0)));
+        assert_eq!(w.add(-10.0, 0.0), Some((-1, 0)));
+        assert_eq!(w.add(-30.0, 20.0), Some((-3, -2)), "both axes, one message");
+    }
+
+    #[test]
+    fn the_wheel_carries_negative_remainders_toward_zero() {
+        let mut w = Wheel::default();
+        assert_eq!(w.add(0.0, -15.0), Some((0, 1)));
+        assert_eq!(w.add(0.0, -5.0), Some((0, 1)), "-5 left over, plus -5");
+        assert_eq!(w.add(0.0, 0.0), None);
+    }
+
+    #[test]
+    fn the_wheel_clamps_and_ignores_non_finite_deltas() {
+        let mut w = Wheel::default();
+        // 1000 points is 100 steps, inside a signed byte.
+        assert_eq!(w.add(1.0e9, 1.0e9), Some((100, -100)));
+        assert_eq!(w.add(-1.0e9, -1.0e9), Some((-100, 100)));
+        assert_eq!(w.add(f32::NAN, 50.0), None);
+        assert_eq!(w.add(10.0, f32::INFINITY), None);
+        assert_eq!(
+            w.add(0.0, 10.0),
+            Some((0, -1)),
+            "ignored deltas left no trace"
+        );
+    }
+
+    #[test]
+    fn the_wheel_can_be_reset() {
+        let mut w = Wheel::default();
+        assert_eq!(w.add(0.0, 9.0), None);
+        w.reset();
+        assert_eq!(w.add(0.0, 9.0), None, "the 9 points were forgotten");
+    }
+
+    #[test]
+    fn line_breaks_become_newlines() {
+        assert_eq!(normalize_newlines("a\r\nb\rc\nd"), "a\nb\nc\nd");
+        assert_eq!(normalize_newlines("\r\n\r\n"), "\n\n");
+        assert_eq!(normalize_newlines("plain"), "plain");
+    }
+
+    #[test]
+    fn untypable_lists_each_character_once_in_order() {
+        assert_eq!(untypable("hello, world\n\tok ~"), Vec::<char>::new());
+        assert_eq!(untypable("é a ü é €"), vec!['é', 'ü', '€']);
+        assert_eq!(untypable("a\u{7f}b\u{0}"), vec!['\u{7f}', '\u{0}']);
+        assert_eq!(untypable("\r"), vec!['\r']);
+        assert_eq!(
+            untypable(&normalize_newlines("a\r\nb\rc")),
+            Vec::<char>::new()
+        );
+        assert_eq!(untypable("日本"), vec!['日', '本']);
+    }
+}
diff --git a/crates/proto-pikvm/src/lib.rs b/crates/proto-pikvm/src/lib.rs
new file mode 100644
index 0000000..a859065
--- /dev/null
+++ b/crates/proto-pikvm/src/lib.rs
@@ -0,0 +1,16 @@
+//! GL.iNet / PiKVM client pieces for Halo: the sign-in token and the binary
+//! and JSON messages kvmd's control and media WebSockets carry.
+//!
+//! The formats here are the ones the GL.iNet Comet's kvmd 4.82 web UI uses on
+//! the wire. No networking happens in this crate yet: every function turns
+//! bytes or text into values, or the reverse.
+#![forbid(unsafe_code)]
+
+pub mod control;
+mod error;
+pub mod input;
+pub mod media;
+mod token;
+
+pub use error::PiKvmError;
+pub use token::{from_set_cookie, AuthToken};
diff --git a/crates/proto-pikvm/src/media.rs b/crates/proto-pikvm/src/media.rs
new file mode 100644
index 0000000..763143f
--- /dev/null
+++ b/crates/proto-pikvm/src/media.rs
@@ -0,0 +1,200 @@
+//! The media WebSocket (`/api/media/ws`): what the KVM offers, the request to
+//! start H.264, and the video frames that follow.
+
+use serde::Deserialize;
+
+use crate::PiKvmError;
+
+/// The request for H.264 video, sent as a text message after the offer.
+pub const START_H264: &str = r#"{"event_type":"start","event":{"type":"video","format":"h264"}}"#;
+
+/// A keep-alive ping; the server answers with the single byte `0xFF`.
+pub const PING: [u8; 1] = [0];
+
+/// Asks for a key frame, as a binary message.
+pub const KEYFRAME: [u8; 1] = [1];
+
+const VIDEO: u8 = 1;
+const PONG: u8 = 0xff;
+
+/// The video the KVM offers in its first message.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct MediaInfo {
+    pub h264: bool,
+    pub profile_level_id: Option<String>,
+}
+
+#[derive(Deserialize)]
+struct Offer {
+    event_type: String,
+    event: OfferEvent,
+}
+
+#[derive(Deserialize)]
+struct OfferEvent {
+    video: Option<Video>,
+}
+
+#[derive(Deserialize)]
+struct Video {
+    h264: Option<H264>,
+}
+
+#[derive(Deserialize)]
+struct H264 {
+    profile_level_id: Option<String>,
+}
+
+/// Reads the first text message. A message that isn't a `media` event, or
+/// isn't JSON, is a protocol error. A JPEG-only offer is `Ok` with `h264`
+/// false; the caller turns that into `NoH264`.
+pub fn parse_media_info(text: &str) -> Result<MediaInfo, PiKvmError> {
+    let offer: Offer = serde_json::from_str(text)
+        .map_err(|e| PiKvmError::Protocol(format!("/api/media/ws: unreadable offer ({e})")))?;
+    if offer.event_type != "media" {
+        return Err(PiKvmError::Protocol(format!(
+            "/api/media/ws: expected a media event, got {}",
+            offer.event_type
+        )));
+    }
+    let h264 = offer.event.video.and_then(|v| v.h264);
+    Ok(MediaInfo {
+        h264: h264.is_some(),
+        profile_level_id: h264.and_then(|h| h.profile_level_id),
+    })
+}
+
+/// A binary message from the media socket.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub enum MediaIn<'a> {
+    /// An Annex-B access unit; `key` marks a key frame.
+    Video {
+        key: bool,
+        data: &'a [u8],
+    },
+    Pong,
+    Other,
+}
+
+/// Reads a binary message: `[1, key, access unit...]` is video, `[0xFF]` the
+/// pong. A video message too short to hold its flag is `Other`.
+pub fn parse_binary(data: &[u8]) -> MediaIn<'_> {
+    match data {
+        [VIDEO, key, rest @ ..] => MediaIn::Video {
+            key: *key != 0,
+            data: rest,
+        },
+        [PONG] => MediaIn::Pong,
+        _ => MediaIn::Other,
+    }
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn the_offer_names_h264_and_its_profile() {
+        let info = parse_media_info(
+            r#"{"event_type":"media","event":{"video":{"h264":{"profile_level_id":"42E01F"}}}}"#,
+        )
+        .unwrap();
+        assert_eq!(
+            info,
+            MediaInfo {
+                h264: true,
+                profile_level_id: Some("42E01F".into())
+            }
+        );
+    }
+
+    #[test]
+    fn an_h264_offer_without_a_profile_is_still_h264() {
+        let info =
+            parse_media_info(r#"{"event_type":"media","event":{"video":{"h264":{}}}}"#).unwrap();
+        assert_eq!(
+            info,
+            MediaInfo {
+                h264: true,
+                profile_level_id: None
+            }
+        );
+    }
+
+    #[test]
+    fn a_jpeg_only_offer_has_no_h264() {
+        let info =
+            parse_media_info(r#"{"event_type":"media","event":{"video":{"jpeg":{}}}}"#).unwrap();
+        assert_eq!(
+            info,
+            MediaInfo {
+                h264: false,
+                profile_level_id: None
+            }
+        );
+        let info = parse_media_info(r#"{"event_type":"media","event":{}}"#).unwrap();
+        assert!(!info.h264);
+    }
+
+    #[test]
+    fn anything_else_is_a_protocol_error() {
+        for text in [
+            "garbage",
+            "",
+            r#"{"event_type":"start","event":{}}"#,
+            r#"{"event_type":"media"}"#,
+            r#"{"event":{"video":{"h264":{}}}}"#,
+        ] {
+            assert!(
+                matches!(parse_media_info(text), Err(PiKvmError::Protocol(_))),
+                "{text}"
+            );
+        }
+    }
+
+    #[test]
+    fn the_start_request_is_valid_json_for_h264() {
+        let value: serde_json::Value = serde_json::from_str(START_H264).unwrap();
+        assert_eq!(value["event_type"], "start");
+        assert_eq!(value["event"]["type"], "video");
+        assert_eq!(value["event"]["format"], "h264");
+        assert_eq!(PING, [0]);
+        assert_eq!(KEYFRAME, [1]);
+    }
+
+    #[test]
+    fn video_frames_carry_a_key_flag_and_the_access_unit() {
+        // The first bytes of the real device's first frame.
+        let frame = [0x01, 0x01, 0x00, 0x00, 0x00, 0x01, 0x67, 0x64];
+        match parse_binary(&frame) {
+            MediaIn::Video { key, data } => {
+                assert!(key);
+                assert_eq!(data, [0x00, 0x00, 0x00, 0x01, 0x67, 0x64]);
+            }
+            other => panic!("{other:?}"),
+        }
+        assert_eq!(
+            parse_binary(&[0x01, 0x00, 0xaa]),
+            MediaIn::Video {
+                key: false,
+                data: &[0xaa]
+            }
+        );
+        assert_eq!(
+            parse_binary(&[0x01, 0x01]),
+            MediaIn::Video {
+                key: true,
+                data: &[]
+            }
+        );
+    }
+
+    #[test]
+    fn pongs_and_short_or_unknown_frames() {
+        assert_eq!(parse_binary(&[0xff]), MediaIn::Pong);
+        assert_eq!(parse_binary(&[0x01]), MediaIn::Other);
+        assert_eq!(parse_binary(&[]), MediaIn::Other);
+        assert_eq!(parse_binary(&[0x02, 0x00, 0x00]), MediaIn::Other);
+        assert_eq!(parse_binary(&[0xff, 0x00]), MediaIn::Other);
+    }
+}
diff --git a/crates/proto-pikvm/src/token.rs b/crates/proto-pikvm/src/token.rs
new file mode 100644
index 0000000..244f1ce
--- /dev/null
+++ b/crates/proto-pikvm/src/token.rs
@@ -0,0 +1,68 @@
+use std::fmt;
+
+use zeroize::Zeroizing;
+
+/// The `auth_token` cookie kvmd hands out at sign-in. It is wiped on drop and
+/// never shown by `Debug`.
+#[derive(Clone)]
+pub struct AuthToken(Zeroizing<String>);
+
+impl AuthToken {
+    pub fn new(value: impl Into<String>) -> Self {
+        Self(Zeroizing::new(value.into()))
+    }
+
+    pub fn as_str(&self) -> &str {
+        &self.0
+    }
+}
+
+impl fmt::Debug for AuthToken {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.write_str("AuthToken(***)")
+    }
+}
+
+/// The token in a `Set-Cookie` header value: `auth_token=<value>`, up to the
+/// first `;`. `None` when the cookie is another one or its value is empty.
+pub fn from_set_cookie(header: &str) -> Option<AuthToken> {
+    let value = header.trim().strip_prefix("auth_token=")?;
+    let value = value.split(';').next().unwrap_or("").trim();
+    (!value.is_empty()).then(|| AuthToken::new(value))
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    #[test]
+    fn debug_hides_the_value() {
+        let token = AuthToken::new("0123abcd");
+        let shown = format!("{token:?}");
+        assert_eq!(shown, "AuthToken(***)");
+        assert!(!shown.contains("0123abcd"));
+        assert_eq!(token.as_str(), "0123abcd");
+    }
+
+    #[test]
+    fn the_token_is_read_from_a_set_cookie_header() {
+        let token =
+            from_set_cookie("auth_token=abc123def; Path=/; HttpOnly; SameSite=Strict").unwrap();
+        assert_eq!(token.as_str(), "abc123def");
+        assert_eq!(from_set_cookie("auth_token=xyz").unwrap().as_str(), "xyz");
+        assert_eq!(
+            from_set_cookie("  auth_token=xyz ; Path=/")
+                .unwrap()
+                .as_str(),
+            "xyz"
+        );
+    }
+
+    #[test]
+    fn an_empty_or_other_cookie_gives_none() {
+        assert!(from_set_cookie("auth_token=").is_none());
+        assert!(from_set_cookie("auth_token=; Path=/").is_none());
+        assert!(from_set_cookie("session=abc; Path=/").is_none());
+        assert!(from_set_cookie("").is_none());
+    }
+}
````

- [ ] **Step 2: Run the gate.** Run the per-task gate (Global Constraints).

Expected: everything passes; `cargo test --workspace --locked` reports 867 passing tests in total and none failing.

- [ ] **Step 3: Commit.** Delete `task-3.diff`, then:

```bash
git add Cargo.lock Cargo.toml crates/proto-pikvm/Cargo.toml crates/proto-pikvm/src/control.rs crates/proto-pikvm/src/error.rs crates/proto-pikvm/src/input.rs crates/proto-pikvm/src/lib.rs crates/proto-pikvm/src/media.rs crates/proto-pikvm/src/token.rs
git commit -m "feat(pikvm): errors, sign-in token and kvmd's wire formats" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 4: `pikvm-testserver` and `test-kvmd`


**Files:**
- Create: `crates/pikvm-testserver/Cargo.toml`, `crates/pikvm-testserver/src/lib.rs`, `crates/pikvm-testserver/src/bin/test-kvmd.rs`, `crates/pikvm-testserver/tests/server.rs`
- Modify: `Cargo.toml`, `Cargo.lock`

**Interfaces:**
- **Consumes:** Task 1's fixtures (through `include_bytes!`); Task 3's encoders, in its tests only.
- **Produces** (`halo-pikvm-testserver`, test-only):
  - `USER`, `PASSWORD`; `Clip { Solid320x240, Resize, Custom(Vec<Vec<u8>>) }`; `access_units(&[u8]) -> Vec<Vec<u8>>`; `Script { user, password, h264, clip, fps }` (`Default`: admin, halo-test-password, H.264, `Solid320x240`, 30 fps).
  - `HidEvent { Key { name, down }, Button { name, down }, Move { x, y }, Wheel { dx, dy }, Unknown(Vec<u8>) }` with its own decoder, so tests catch encoder bugs; `LoginRecord { user, ok }`.
  - `TestKvmd::{start, start_on, port, certificate, certificate_fingerprint, rotate_cert, update_script, hid_events, printed, logins, logouts, keyframe_requests, media_sockets, control_sockets, set_signal, set_silent, expire_tokens, drop_connections}`.
  - `test-kvmd`: 127.0.0.1 only, `--port` (default 8443), one ready line `test-kvmd listening on 127.0.0.1:<port>, certificate sha256 <AB:CD:…>`.

Spec §9. It fakes kvmd 4.82 as the Comet behaves: `/api/auth/{login,logout,check}`, `/api/hid/print`, `/api/ws` (binary HID, `streamer` events) and `/api/media/ws` (the `media` event, `start`, `[0x01, key, AU]` frames, key-frame requests that skip to the next IDR). Error bodies use kvmd's `{"ok":false,"result":{…}}` shape.

- [ ] **Step 1: Apply the change.** Save this diff to `task-4.diff` and run `git apply task-4.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index ea0e18b..d140c76 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1567,6 +1567,25 @@ dependencies = [
  "thiserror 2.0.21",
 ]
 
+[[package]]
+name = "halo-pikvm-testserver"
+version = "0.1.0"
+dependencies = [
+ "form_urlencoded",
+ "futures-util",
+ "halo-proto-pikvm",
+ "http-body-util",
+ "hyper",
+ "hyper-util",
+ "rand 0.8.8",
+ "rcgen",
+ "serde_json",
+ "sha2 0.10.9",
+ "tokio",
+ "tokio-rustls",
+ "tokio-tungstenite",
+]
+
 [[package]]
 name = "halo-proto-pikvm"
 version = "0.1.0"
diff --git a/Cargo.toml b/Cargo.toml
index 66bc762..396cb66 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -18,6 +18,7 @@ members = [
     "crates/vnc-testserver",
     "crates/rdp-testserver",
     "crates/proxmox-testserver",
+    "crates/pikvm-testserver",
     "crates/session",
     "crates/ffi",
 ]
@@ -46,6 +47,7 @@ halo-ssh-testserver = { path = "crates/ssh-testserver" }
 halo-vnc-testserver = { path = "crates/vnc-testserver" }
 halo-rdp-testserver = { path = "crates/rdp-testserver" }
 halo-proxmox-testserver = { path = "crates/proxmox-testserver" }
+halo-pikvm-testserver = { path = "crates/pikvm-testserver" }
 halo-session = { path = "crates/session" }
 uniffi = { version = "0.32", features = ["cli"] }
 serde = { version = "1", features = ["derive"] }
diff --git a/crates/pikvm-testserver/Cargo.toml b/crates/pikvm-testserver/Cargo.toml
new file mode 100644
index 0000000..c5623b6
--- /dev/null
+++ b/crates/pikvm-testserver/Cargo.toml
@@ -0,0 +1,34 @@
+[package]
+name = "halo-pikvm-testserver"
+version.workspace = true
+edition.workspace = true
+rust-version.workspace = true
+publish.workspace = true
+description = "In-process fake kvmd (GL.iNet Comet) for Halo's tests, and the test-kvmd binary for UI tests. Never shipped."
+
+[dependencies]
+tokio.workspace = true
+rand.workspace = true
+sha2.workspace = true
+serde_json.workspace = true
+hyper = { version = "1", features = ["server", "http1"] }
+hyper-util = { version = "0.1", features = ["tokio"] }
+http-body-util = "0.1"
+form_urlencoded = "1"
+futures-util = { version = "0.3", default-features = false, features = ["sink"] }
+# No TLS features: the TLS is tokio-rustls below (ring only).
+tokio-tungstenite = { version = "0.29", default-features = false, features = ["handshake"] }
+tokio-rustls = { version = "0.26", default-features = false, features = ["ring", "tls12"] }
+rcgen = { version = "0.13", default-features = false, features = ["ring", "pem"] }
+
+[dev-dependencies]
+# The client side of the tests: hyper over rustls, and Halo's own encoders for one round trip.
+halo-proto-pikvm.workspace = true
+hyper = { version = "1", features = ["client", "http1"] }
+
+[[bin]]
+name = "test-kvmd"
+path = "src/bin/test-kvmd.rs"
+
+[lints]
+workspace = true
diff --git a/crates/pikvm-testserver/src/bin/test-kvmd.rs b/crates/pikvm-testserver/src/bin/test-kvmd.rs
new file mode 100644
index 0000000..98275f0
--- /dev/null
+++ b/crates/pikvm-testserver/src/bin/test-kvmd.rs
@@ -0,0 +1,50 @@
+//! TEST-ONLY fake kvmd for Halo's UI tests: `test-kvmd [--port N]` (default
+//! 8443). Listens on 127.0.0.1 only, over HTTPS with a self-signed
+//! certificate. Sign in as `admin` with the password `halo-test-password`
+//! (test-only values). The video is the 320x240 test clip from `halo-h264`'s
+//! fixtures, at 30 frames a second; typed text, key and pointer events are
+//! accepted and dropped.
+//!
+//! Once it is listening it prints one line:
+//! `test-kvmd listening on 127.0.0.1:<port>, certificate sha256 <AB:CD:…>`.
+
+use halo_pikvm_testserver::{Script, TestKvmd};
+
+const HELP: &str = "\
+test-kvmd: a fake GL.iNet / PiKVM (kvmd 4.82) for Halo's UI tests.
+
+Usage: test-kvmd [--port N]
+
+  --port N   listen on 127.0.0.1:N (default 8443)
+
+Sign in as user `admin` with password `halo-test-password` (test-only values).";
+
+#[tokio::main]
+async fn main() {
+    let mut port: u16 = 8443;
+    let mut args = std::env::args().skip(1);
+    while let Some(arg) = args.next() {
+        match arg.as_str() {
+            "--port" => {
+                port = args
+                    .next()
+                    .and_then(|p| p.parse().ok())
+                    .expect("--port needs a number");
+            }
+            "--help" | "-h" => {
+                println!("{HELP}");
+                return;
+            }
+            other => panic!("unknown argument {other}"),
+        }
+    }
+    let server = TestKvmd::start_on(&format!("127.0.0.1:{port}"), Script::default())
+        .await
+        .expect("bind the test port");
+    println!(
+        "test-kvmd listening on 127.0.0.1:{}, certificate sha256 {}",
+        server.port(),
+        server.certificate_fingerprint()
+    );
+    std::future::pending::<()>().await;
+}
diff --git a/crates/pikvm-testserver/src/lib.rs b/crates/pikvm-testserver/src/lib.rs
new file mode 100644
index 0000000..42be0e2
--- /dev/null
+++ b/crates/pikvm-testserver/src/lib.rs
@@ -0,0 +1,833 @@
+//! A scriptable fake kvmd for tests. TEST-ONLY: one fixed account, a video
+//! clip instead of a capture card, and a log of everything a client did.
+//!
+//! It behaves like kvmd 4.82 on a GL.iNet Comet, over HTTPS (a self-signed
+//! certificate, ring): `POST /api/auth/login` hands out an `auth_token`
+//! cookie, which every other call needs; `/api/ws` is the control WebSocket
+//! (binary HID frames in, `streamer` events out); `/api/media/ws` streams the
+//! clip as `[0x01, key, annex-b]` messages; `POST /api/hid/print` records the
+//! text it is given. It does not depend on Halo's client: it is the other
+//! side of that wire, and decodes the HID frames with its own reader.
+//!
+//! The test account is `admin` with the password `halo-test-password`
+//! (`Script::default()`). Those values are for tests only.
+#![forbid(unsafe_code)]
+
+use std::collections::HashSet;
+use std::convert::Infallible;
+use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
+use std::sync::{Arc, Mutex, MutexGuard};
+use std::time::Duration;
+
+use futures_util::{SinkExt, StreamExt};
+use http_body_util::{BodyExt, Full, Limited};
+use hyper::body::{Bytes, Incoming};
+use hyper::header::{HeaderValue, CONNECTION, CONTENT_TYPE, COOKIE, SET_COOKIE, UPGRADE};
+use hyper::service::service_fn;
+use hyper::upgrade::Upgraded;
+use hyper::{Method, Request, Response, StatusCode};
+use hyper_util::rt::TokioIo;
+use rcgen::{CertificateParams, DnType, KeyPair, SanType};
+use serde_json::{json, Value};
+use sha2::{Digest, Sha256};
+use tokio::net::{TcpListener, TcpStream};
+use tokio::sync::broadcast;
+use tokio::task::AbortHandle;
+use tokio::time::MissedTickBehavior;
+use tokio_rustls::rustls::crypto::ring;
+use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
+use tokio_rustls::rustls::ServerConfig;
+use tokio_rustls::TlsAcceptor;
+use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
+use tokio_tungstenite::tungstenite::protocol::Role;
+use tokio_tungstenite::tungstenite::Message;
+use tokio_tungstenite::WebSocketStream;
+
+/// The test account's name.
+pub const USER: &str = "admin";
+/// The test account's password.
+pub const PASSWORD: &str = "halo-test-password";
+
+const SOLID_320X240: &[u8] = include_bytes!("../../h264/tests/fixtures/solid-320x240.h264");
+const RESIZE: &[u8] = include_bytes!("../../h264/tests/fixtures/resize-160x120-to-168x100.h264");
+
+/// What the fake streams as video.
+#[derive(Debug, Clone)]
+pub enum Clip {
+    /// The `solid-320x240.h264` fixture of `halo-h264`.
+    Solid320x240,
+    /// The `resize-160x120-to-168x100.h264` fixture: the picture size changes
+    /// part way through (the `streamer` event still says 160x120).
+    Resize,
+    /// Access units of the test's own, each one a whole Annex-B picture.
+    /// The `streamer` event for it says 640x480.
+    Custom(Vec<Vec<u8>>),
+}
+
+impl Clip {
+    /// The clip's access units, in order.
+    pub fn access_units(&self) -> Vec<Vec<u8>> {
+        match self {
+            Clip::Solid320x240 => access_units(SOLID_320X240),
+            Clip::Resize => access_units(RESIZE),
+            Clip::Custom(units) => units.clone(),
+        }
+    }
+
+    /// The size the `streamer` event reports.
+    fn resolution(&self) -> (u16, u16) {
+        match self {
+            Clip::Solid320x240 => (320, 240),
+            Clip::Resize => (160, 120),
+            Clip::Custom(_) => (640, 480),
+        }
+    }
+}
+
+/// The NAL units of an Annex-B stream, without their start codes.
+fn nal_units(stream: &[u8]) -> Vec<&[u8]> {
+    let mut starts = Vec::new();
+    let mut i = 0;
+    while i + 3 <= stream.len() {
+        if stream[i..i + 3] == [0, 0, 1] {
+            starts.push((i, i + 3));
+            i += 3;
+        } else {
+            i += 1;
+        }
+    }
+    let mut units = Vec::new();
+    for (k, &(_, begin)) in starts.iter().enumerate() {
+        let end = starts.get(k + 1).map_or(stream.len(), |next| next.0);
+        // The zero before a 4-byte start code, and any trailing zero bytes, aren't the NAL's.
+        let nal = &stream[begin..end];
+        let len = nal.iter().rposition(|&b| b != 0).map_or(0, |p| p + 1);
+        if len > 0 {
+            units.push(&nal[..len]);
+        }
+    }
+    units
+}
+
+/// Splits an Annex-B stream into access units, each re-encoded with 4-byte
+/// start codes. Test tooling: it assumes one slice per picture, so an access
+/// unit ends with its slice NAL unit (type 1 or 5) and everything before it
+/// (SPS, PPS, SEI) belongs to that picture. It panics on a stream that ends
+/// without a slice. (`halo-h264`'s tests have a copy of this; a little
+/// duplication between test-only crates keeps this one free of that
+/// dependency.)
+pub fn access_units(stream: &[u8]) -> Vec<Vec<u8>> {
+    let mut units = Vec::new();
+    let mut current = Vec::new();
+    for nal in nal_units(stream) {
+        current.extend_from_slice(&[0, 0, 0, 1]);
+        current.extend_from_slice(nal);
+        if matches!(nal[0] & 0x1f, 1 | 5) {
+            units.push(std::mem::take(&mut current));
+        }
+    }
+    assert!(current.is_empty(), "the stream ends without a slice");
+    units
+}
+
+/// Whether an access unit holds an IDR slice (NAL type 5).
+fn has_idr(unit: &[u8]) -> bool {
+    nal_units(unit).iter().any(|nal| nal[0] & 0x1f == 5)
+}
+
+/// How the fake behaves.
+#[derive(Debug, Clone)]
+pub struct Script {
+    /// The account that can sign in.
+    pub user: String,
+    pub password: String,
+    /// Whether the media socket offers H.264. Without it, it offers JPEG only.
+    pub h264: bool,
+    pub clip: Clip,
+    /// Access units per second, for the next media socket to start streaming.
+    pub fps: u32,
+}
+
+impl Default for Script {
+    fn default() -> Script {
+        Script {
+            user: USER.into(),
+            password: PASSWORD.into(),
+            h264: true,
+            clip: Clip::Solid320x240,
+            fps: 30,
+        }
+    }
+}
+
+/// One input event, as the control socket's binary frame decodes.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum HidEvent {
+    /// `[1, state, name...]`
+    Key { name: String, down: bool },
+    /// `[2, state, name...]`
+    Button { name: String, down: bool },
+    /// `[3, x_hi, x_lo, y_hi, y_lo]`, big-endian `i16`.
+    Move { x: i16, y: i16 },
+    /// `[5, squash, dx, dy]`, signed bytes.
+    Wheel { dx: i8, dy: i8 },
+    /// Anything else, kept whole.
+    Unknown(Vec<u8>),
+}
+
+impl HidEvent {
+    /// Reads one binary frame. Written from kvmd's format, not from Halo's
+    /// encoders, so a test sees an encoder's mistake.
+    pub fn decode(frame: &[u8]) -> HidEvent {
+        let unknown = || HidEvent::Unknown(frame.to_vec());
+        let named = |rest: &[u8]| String::from_utf8(rest.to_vec()).ok();
+        match frame {
+            [1, state, rest @ ..] => match named(rest) {
+                Some(name) if *state <= 1 => HidEvent::Key {
+                    name,
+                    down: *state == 1,
+                },
+                _ => unknown(),
+            },
+            [2, state, rest @ ..] => match named(rest) {
+                Some(name) if *state <= 1 => HidEvent::Button {
+                    name,
+                    down: *state == 1,
+                },
+                _ => unknown(),
+            },
+            [3, xh, xl, yh, yl] => HidEvent::Move {
+                x: i16::from_be_bytes([*xh, *xl]),
+                y: i16::from_be_bytes([*yh, *yl]),
+            },
+            [5, _, dx, dy] => HidEvent::Wheel {
+                dx: i8::from_be_bytes([*dx]),
+                dy: i8::from_be_bytes([*dy]),
+            },
+            _ => unknown(),
+        }
+    }
+}
+
+/// One sign-in attempt. The password is never kept.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct LoginRecord {
+    pub user: String,
+    /// Whether the credentials were right.
+    pub ok: bool,
+}
+
+struct Identity {
+    der: Vec<u8>,
+    acceptor: TlsAcceptor,
+}
+
+fn new_identity() -> Identity {
+    let key = KeyPair::generate().expect("generate a key");
+    let mut params = CertificateParams::new(Vec::<String>::new()).expect("certificate params");
+    params
+        .distinguished_name
+        .push(DnType::CommonName, "test-kvmd");
+    params.subject_alt_names = vec![
+        SanType::DnsName("localhost".try_into().expect("a DNS name")),
+        SanType::IpAddress([127, 0, 0, 1].into()),
+    ];
+    let cert = params.self_signed(&key).expect("self-sign");
+    let der = cert.der().to_vec();
+    // Name ring: other crates in the workspace link aws-lc, so rustls can't pick a default.
+    let mut tls = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
+        .with_safe_default_protocol_versions()
+        .expect("TLS versions")
+        .with_no_client_auth()
+        .with_single_cert(
+            vec![CertificateDer::from(der.clone())],
+            PrivateKeyDer::try_from(key.serialize_der()).expect("a private key"),
+        )
+        .expect("a certificate and key");
+    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
+    Identity {
+        der,
+        acceptor: TlsAcceptor::from(Arc::new(tls)),
+    }
+}
+
+#[derive(Default)]
+struct Record {
+    hid: Vec<HidEvent>,
+    printed: Vec<String>,
+    logins: Vec<LoginRecord>,
+    logouts: usize,
+    keyframe_requests: usize,
+}
+
+struct State {
+    script: Mutex<Script>,
+    identity: Mutex<Identity>,
+    tokens: Mutex<HashSet<String>>,
+    record: Mutex<Record>,
+    /// Whether the video source has a signal.
+    online: AtomicBool,
+    silent: AtomicBool,
+    /// Signal changes, for the control sockets to announce.
+    signal: broadcast::Sender<bool>,
+    controls: AtomicUsize,
+    medias: AtomicUsize,
+    connections: Mutex<Vec<AbortHandle>>,
+    sockets: Mutex<Vec<AbortHandle>>,
+}
+
+fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
+    m.lock().unwrap_or_else(|e| e.into_inner())
+}
+
+/// Counts an open WebSocket for as long as its task lives, aborted or not.
+struct Open(Arc<State>, fn(&State) -> &AtomicUsize);
+
+impl Open {
+    fn new(state: &Arc<State>, counter: fn(&State) -> &AtomicUsize) -> Open {
+        counter(state).fetch_add(1, Ordering::SeqCst);
+        Open(state.clone(), counter)
+    }
+}
+
+impl Drop for Open {
+    fn drop(&mut self) {
+        (self.1)(&self.0).fetch_sub(1, Ordering::SeqCst);
+    }
+}
+
+/// The running fake. Dropping it stops the server and cuts every connection.
+pub struct TestKvmd {
+    port: u16,
+    state: Arc<State>,
+    accept_loop: AbortHandle,
+}
+
+impl Drop for TestKvmd {
+    fn drop(&mut self) {
+        self.accept_loop.abort();
+        self.drop_connections();
+    }
+}
+
+impl TestKvmd {
+    /// Starts on 127.0.0.1 with any free port.
+    pub async fn start(script: Script) -> TestKvmd {
+        Self::start_on("127.0.0.1:0", script)
+            .await
+            .expect("bind a test port")
+    }
+
+    pub async fn start_on(addr: &str, script: Script) -> std::io::Result<TestKvmd> {
+        let listener = TcpListener::bind(addr).await?;
+        let port = listener.local_addr()?.port();
+        let state = Arc::new(State {
+            script: Mutex::new(script),
+            identity: Mutex::new(new_identity()),
+            tokens: Mutex::new(HashSet::new()),
+            record: Mutex::new(Record::default()),
+            online: AtomicBool::new(true),
+            silent: AtomicBool::new(false),
+            signal: broadcast::channel(16).0,
+            controls: AtomicUsize::new(0),
+            medias: AtomicUsize::new(0),
+            connections: Mutex::new(Vec::new()),
+            sockets: Mutex::new(Vec::new()),
+        });
+        let accept_state = state.clone();
+        let accept_loop = tokio::spawn(async move {
+            while let Ok((tcp, _)) = listener.accept().await {
+                let _ = tcp.set_nodelay(true);
+                let conn = tokio::spawn(serve_connection(accept_state.clone(), tcp));
+                let mut conns = lock(&accept_state.connections);
+                conns.retain(|c| !c.is_finished());
+                conns.push(conn.abort_handle());
+            }
+        })
+        .abort_handle();
+        Ok(TestKvmd {
+            port,
+            state,
+            accept_loop,
+        })
+    }
+
+    pub fn port(&self) -> u16 {
+        self.port
+    }
+
+    /// The DER of the certificate later connections get.
+    pub fn certificate(&self) -> Vec<u8> {
+        lock(&self.state.identity).der.clone()
+    }
+
+    /// Its SHA-256 as `AB:CD:…`, the form Halo pins.
+    pub fn certificate_fingerprint(&self) -> String {
+        Sha256::digest(self.certificate())
+            .iter()
+            .map(|b| format!("{b:02X}"))
+            .collect::<Vec<_>>()
+            .join(":")
+    }
+
+    /// Gives later connections a new certificate and key.
+    pub fn rotate_cert(&self) {
+        *lock(&self.state.identity) = new_identity();
+    }
+
+    /// Edits the script in place. Sign-in and the offer take it at once; a
+    /// media socket takes the clip and the rate when it starts streaming.
+    pub fn update_script(&self, edit: impl FnOnce(&mut Script)) {
+        edit(&mut lock(&self.state.script));
+    }
+
+    /// Every input frame the control sockets got, decoded, oldest first.
+    pub fn hid_events(&self) -> Vec<HidEvent> {
+        lock(&self.state.record).hid.clone()
+    }
+
+    /// Every text `POST /api/hid/print` took, oldest first.
+    pub fn printed(&self) -> Vec<String> {
+        lock(&self.state.record).printed.clone()
+    }
+
+    /// Every sign-in attempt, oldest first.
+    pub fn logins(&self) -> Vec<LoginRecord> {
+        lock(&self.state.record).logins.clone()
+    }
+
+    /// How many sessions were signed out.
+    pub fn logouts(&self) -> usize {
+        lock(&self.state.record).logouts
+    }
+
+    /// How many binary `[0x01]` messages the media sockets got.
+    pub fn keyframe_requests(&self) -> usize {
+        lock(&self.state.record).keyframe_requests
+    }
+
+    /// Media WebSockets open now.
+    pub fn media_sockets(&self) -> usize {
+        self.state.medias.load(Ordering::SeqCst)
+    }
+
+    /// Control WebSockets open now.
+    pub fn control_sockets(&self) -> usize {
+        self.state.controls.load(Ordering::SeqCst)
+    }
+
+    /// Loses or restores the video signal: every control socket gets a
+    /// `streamer` event, and the media sockets send no frames while it is
+    /// off (the first one after it returns is a key frame).
+    pub fn set_signal(&self, online: bool) {
+        self.state.online.store(online, Ordering::SeqCst);
+        let _ = self.state.signal.send(online);
+    }
+
+    /// While silent, neither socket sends anything, pongs included.
+    pub fn set_silent(&self, silent: bool) {
+        self.state.silent.store(silent, Ordering::SeqCst);
+    }
+
+    /// Makes every token stale: the next request with one gets 401. Open
+    /// WebSockets stay open.
+    pub fn expire_tokens(&self) {
+        lock(&self.state.tokens).clear();
+    }
+
+    /// Cuts every live connection and WebSocket, like a network drop.
+    pub fn drop_connections(&self) {
+        for conn in lock(&self.state.connections).drain(..) {
+            conn.abort();
+        }
+        for socket in lock(&self.state.sockets).drain(..) {
+            socket.abort();
+        }
+    }
+}
+
+async fn serve_connection(state: Arc<State>, tcp: TcpStream) {
+    let acceptor = lock(&state.identity).acceptor.clone();
+    let Ok(tls) = acceptor.accept(tcp).await else {
+        return;
+    };
+    let service = service_fn(move |req| {
+        let state = state.clone();
+        async move { Ok::<_, Infallible>(handle(state, req).await) }
+    });
+    let _ = hyper::server::conn::http1::Builder::new()
+        .serve_connection(TokioIo::new(tls), service)
+        .with_upgrades()
+        .await;
+}
+
+type Reply = Response<Full<Bytes>>;
+
+fn json_reply(status: u16, body: &Value) -> Reply {
+    let mut reply = Response::new(Full::new(Bytes::from(body.to_string())));
+    *reply.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
+    reply
+        .headers_mut()
+        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
+    reply
+}
+
+fn ok() -> Reply {
+    json_reply(200, &json!({ "ok": true, "result": {} }))
+}
+
+/// kvmd's error body: `{"ok":false,"result":{"error":…,"error_msg":…}}`.
+fn failure(status: u16, error: &str, message: &str) -> Reply {
+    json_reply(
+        status,
+        &json!({ "ok": false, "result": { "error": error, "error_msg": message } }),
+    )
+}
+
+fn forbidden() -> Reply {
+    failure(403, "ForbiddenError", "Forbidden")
+}
+
+fn unauthorized() -> Reply {
+    failure(401, "UnauthorizedError", "Unauthorized")
+}
+
+/// The `auth_token` cookie of a request, when it is one still valid.
+fn session_token(state: &State, req: &Request<Incoming>) -> Option<String> {
+    let token = req
+        .headers()
+        .get_all(COOKIE)
+        .iter()
+        .filter_map(|v| v.to_str().ok())
+        .flat_map(|v| v.split(';'))
+        .find_map(|c| c.trim().strip_prefix("auth_token="))?;
+    lock(&state.tokens)
+        .contains(token)
+        .then(|| token.to_owned())
+}
+
+async fn handle(state: Arc<State>, mut req: Request<Incoming>) -> Reply {
+    let path = req.uri().path().to_owned();
+    let signing_in = req.method() == Method::POST && path == "/api/auth/login";
+    let known = matches!(
+        (req.method(), path.as_str()),
+        (&Method::POST, "/api/auth/logout")
+            | (&Method::GET, "/api/auth/check")
+            | (&Method::POST, "/api/hid/print")
+            | (&Method::GET, "/api/ws")
+            | (&Method::GET, "/api/media/ws")
+    );
+    if signing_in {
+        return login(&state, req.into_body()).await;
+    }
+    if !known {
+        return failure(404, "NotFoundError", "Not Found");
+    }
+    let Some(token) = session_token(&state, &req) else {
+        return unauthorized();
+    };
+    match path.as_str() {
+        "/api/auth/logout" => {
+            lock(&state.tokens).remove(&token);
+            lock(&state.record).logouts += 1;
+            ok()
+        }
+        "/api/auth/check" => ok(),
+        "/api/hid/print" => print(&state, req.into_body()).await,
+        "/api/ws" => websocket(&state, &mut req, Kind::Control),
+        _ => websocket(&state, &mut req, Kind::Media),
+    }
+}
+
+/// The most a request body may be: more than any test sends.
+const BODY_LIMIT: usize = 1 << 20;
+
+async fn login(state: &Arc<State>, body: Incoming) -> Reply {
+    let Ok(body) = Limited::new(body, BODY_LIMIT).collect().await else {
+        return failure(400, "ValidationError", "Bad body");
+    };
+    let (mut user, mut passwd) = (String::new(), String::new());
+    for (key, value) in form_urlencoded::parse(&body.to_bytes()) {
+        match key.as_ref() {
+            "user" => user = value.into_owned(),
+            "passwd" => passwd = value.into_owned(),
+            _ => {}
+        }
+    }
+    let valid = {
+        let script = lock(&state.script);
+        user == script.user && passwd == script.password
+    };
+    lock(&state.record).logins.push(LoginRecord {
+        user: user.clone(),
+        ok: valid,
+    });
+    if !valid {
+        return forbidden();
+    }
+    let token: String = rand::random::<[u8; 16]>()
+        .iter()
+        .map(|b| format!("{b:02x}"))
+        .collect();
+    lock(&state.tokens).insert(token.clone());
+    let mut reply = ok();
+    reply.headers_mut().insert(
+        SET_COOKIE,
+        HeaderValue::from_str(&format!("auth_token={token}; Path=/; HttpOnly"))
+            .expect("a header value"),
+    );
+    reply
+}
+
+async fn print(state: &Arc<State>, body: Incoming) -> Reply {
+    // The `limit` query parameter is accepted and ignored.
+    let Ok(body) = Limited::new(body, BODY_LIMIT).collect().await else {
+        return failure(400, "ValidationError", "Bad body");
+    };
+    let Ok(text) = String::from_utf8(body.to_bytes().to_vec()) else {
+        return failure(400, "ValidationError", "The text is not UTF-8");
+    };
+    lock(&state.record).printed.push(text);
+    ok()
+}
+
+#[derive(Clone, Copy)]
+enum Kind {
+    Control,
+    Media,
+}
+
+fn header_has(
+    req: &Request<Incoming>,
+    name: impl hyper::header::AsHeaderName,
+    token: &str,
+) -> bool {
+    req.headers()
+        .get_all(name)
+        .iter()
+        .filter_map(|v| v.to_str().ok())
+        .flat_map(|v| v.split(','))
+        .any(|t| t.trim().eq_ignore_ascii_case(token))
+}
+
+/// Accepts the upgrade and serves the socket on its own task.
+fn websocket(state: &Arc<State>, req: &mut Request<Incoming>, kind: Kind) -> Reply {
+    let key = req
+        .headers()
+        .get("sec-websocket-key")
+        .map(|k| k.as_bytes().to_vec());
+    let upgrade = header_has(req, UPGRADE, "websocket") && header_has(req, CONNECTION, "upgrade");
+    let (true, Some(key)) = (upgrade, key) else {
+        return failure(400, "ValidationError", "Not a WebSocket upgrade");
+    };
+    if req
+        .headers()
+        .get("sec-websocket-version")
+        .is_none_or(|v| v != "13")
+    {
+        return failure(400, "ValidationError", "Unsupported WebSocket version");
+    }
+    let open = match kind {
+        Kind::Control => Open::new(state, |s| &s.controls),
+        Kind::Media => Open::new(state, |s| &s.medias),
+    };
+    let upgraded = hyper::upgrade::on(req);
+    let socket_state = state.clone();
+    let task = tokio::spawn(async move {
+        let _open = open;
+        let Ok(upgraded) = upgraded.await else {
+            return;
+        };
+        let ws = WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, None).await;
+        match kind {
+            Kind::Control => control_socket(socket_state, ws).await,
+            Kind::Media => media_socket(socket_state, ws).await,
+        }
+    });
+    {
+        let mut sockets = lock(&state.sockets);
+        sockets.retain(|s| !s.is_finished());
+        sockets.push(task.abort_handle());
+    }
+    let mut reply = Response::new(Full::new(Bytes::new()));
+    *reply.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
+    let headers = reply.headers_mut();
+    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
+    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
+    headers.insert(
+        "sec-websocket-accept",
+        HeaderValue::from_str(&derive_accept_key(&key)).expect("a header value"),
+    );
+    reply
+}
+
+type Ws = WebSocketStream<TokioIo<Upgraded>>;
+
+/// Sends unless the fake is silent. `Err` means the socket is gone.
+async fn say(state: &State, ws: &mut Ws, message: Message) -> Result<(), ()> {
+    if state.silent.load(Ordering::SeqCst) {
+        return Ok(());
+    }
+    ws.send(message).await.map_err(|_| ())
+}
+
+fn streamer_event(state: &State, online: bool) -> Message {
+    let (width, height) = lock(&state.script).clip.resolution();
+    let event = json!({
+        "event_type": "streamer",
+        "event": { "streamer": { "source": {
+            "online": online,
+            "resolution": { "width": width, "height": height },
+        } } },
+    });
+    Message::text(event.to_string())
+}
+
+async fn control_socket(state: Arc<State>, mut ws: Ws) {
+    let mut signal = state.signal.subscribe();
+    let online = state.online.load(Ordering::SeqCst);
+    if say(&state, &mut ws, streamer_event(&state, online))
+        .await
+        .is_err()
+    {
+        return;
+    }
+    loop {
+        tokio::select! {
+            incoming = ws.next() => {
+                let Some(Ok(message)) = incoming else { return };
+                match message {
+                    Message::Binary(data) if data[..] == [0] => {
+                        if say(&state, &mut ws, Message::binary(vec![0xff])).await.is_err() {
+                            return;
+                        }
+                    }
+                    Message::Binary(data) => {
+                        lock(&state.record).hid.push(HidEvent::decode(&data));
+                    }
+                    Message::Close(_) => return,
+                    _ => {}
+                }
+            }
+            changed = signal.recv() => match changed {
+                Ok(online) => {
+                    if say(&state, &mut ws, streamer_event(&state, online)).await.is_err() {
+                        return;
+                    }
+                }
+                Err(broadcast::error::RecvError::Lagged(_)) => {}
+                Err(broadcast::error::RecvError::Closed) => return,
+            },
+        }
+    }
+}
+
+/// The clip being played to one media socket.
+struct Playback {
+    /// Each access unit with whether it holds an IDR slice.
+    units: Vec<(bool, Vec<u8>)>,
+    next: usize,
+    /// The next frame sent must be a key frame.
+    want_key: bool,
+    /// Frames were held back for lack of a signal.
+    paused: bool,
+}
+
+impl Playback {
+    /// The next message to send: `[0x01, key, access unit...]`.
+    fn frame(&mut self) -> Option<Message> {
+        if self.units.is_empty() {
+            return None;
+        }
+        if self.want_key {
+            // Skip ahead to the next IDR unit, wrapping round the clip.
+            let len = self.units.len();
+            if let Some(skip) = (0..len).find(|i| self.units[(self.next + i) % len].0) {
+                self.next = (self.next + skip) % len;
+            }
+            self.want_key = false;
+        }
+        let (key, unit) = &self.units[self.next];
+        self.next = (self.next + 1) % self.units.len();
+        let mut message = Vec::with_capacity(2 + unit.len());
+        message.extend_from_slice(&[0x01, u8::from(*key)]);
+        message.extend_from_slice(unit);
+        Some(Message::binary(message))
+    }
+}
+
+async fn media_socket(state: Arc<State>, mut ws: Ws) {
+    let (h264, fps) = {
+        let script = lock(&state.script);
+        (script.h264, script.fps.max(1))
+    };
+    let offer = if h264 {
+        json!({ "event_type": "media", "event": { "video": { "h264": { "profile_level_id": "42E01F" } } } })
+    } else {
+        json!({ "event_type": "media", "event": { "video": { "jpeg": {} } } })
+    };
+    if say(&state, &mut ws, Message::text(offer.to_string()))
+        .await
+        .is_err()
+    {
+        return;
+    }
+    let mut ticker = tokio::time::interval(Duration::from_secs_f64(1.0 / f64::from(fps)));
+    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
+    let mut playback: Option<Playback> = None;
+    loop {
+        tokio::select! {
+            incoming = ws.next() => {
+                let Some(Ok(message)) = incoming else { return };
+                match message {
+                    Message::Text(text) => {
+                        let start = serde_json::from_str::<Value>(&text)
+                            .is_ok_and(|v| v["event_type"] == "start");
+                        if start && h264 {
+                            let units = lock(&state.script)
+                                .clip
+                                .access_units()
+                                .into_iter()
+                                .map(|unit| (has_idr(&unit), unit))
+                                .collect();
+                            playback = Some(Playback {
+                                units,
+                                next: 0,
+                                want_key: true,
+                                paused: false,
+                            });
+                        }
+                    }
+                    Message::Binary(data) if data[..] == [0] => {
+                        if say(&state, &mut ws, Message::binary(vec![0xff])).await.is_err() {
+                            return;
+                        }
+                    }
+                    Message::Binary(data) if data[..] == [1] => {
+                        lock(&state.record).keyframe_requests += 1;
+                        if let Some(playback) = playback.as_mut() {
+                            playback.want_key = true;
+                        }
+                    }
+                    Message::Close(_) => return,
+                    _ => {}
+                }
+            }
+            _ = ticker.tick() => {
+                let Some(playing) = playback.as_mut() else { continue };
+                if !state.online.load(Ordering::SeqCst) || state.silent.load(Ordering::SeqCst) {
+                    playing.paused = true;
+                    continue;
+                }
+                if std::mem::take(&mut playing.paused) {
+                    playing.want_key = true;
+                }
+                if let Some(frame) = playing.frame() {
+                    if say(&state, &mut ws, frame).await.is_err() {
+                        return;
+                    }
+                }
+            }
+        }
+    }
+}
diff --git a/crates/pikvm-testserver/tests/server.rs b/crates/pikvm-testserver/tests/server.rs
new file mode 100644
index 0000000..8330f0d
--- /dev/null
+++ b/crates/pikvm-testserver/tests/server.rs
@@ -0,0 +1,822 @@
+//! The fake kvmd, driven from the outside over HTTPS and WebSocket, the way
+//! Halo's client will. The client side here is hand-written (hyper over rustls,
+//! tungstenite) so the server is checked against the wire, not against Halo.
+
+use std::sync::Arc;
+use std::time::Duration;
+
+use futures_util::{SinkExt, StreamExt};
+use halo_pikvm_testserver::{
+    access_units, Clip, HidEvent, LoginRecord, Script, TestKvmd, PASSWORD, USER,
+};
+use http_body_util::{BodyExt, Full};
+use hyper::body::Bytes;
+use hyper::Request;
+use hyper_util::rt::TokioIo;
+use serde_json::Value;
+use tokio::net::TcpStream;
+use tokio_rustls::rustls::crypto::ring;
+use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
+use tokio_rustls::rustls::{ClientConfig, RootCertStore};
+use tokio_rustls::{client::TlsStream, TlsConnector};
+use tokio_tungstenite::tungstenite::client::IntoClientRequest;
+use tokio_tungstenite::tungstenite::Message;
+use tokio_tungstenite::WebSocketStream;
+
+/// Quick enough that a test never waits long for a frame.
+const FAST: u32 = 500;
+const WAIT: Duration = Duration::from_secs(5);
+/// Long enough to be sure nothing more is coming, at `FAST`.
+const QUIET: Duration = Duration::from_millis(150);
+
+/// A token the server never issued.
+const STALE: &str = "0123456789abcdef0123456789abcdef";
+
+/// Trusts exactly the certificate the server holds now.
+fn connector(der: Vec<u8>) -> TlsConnector {
+    let mut roots = RootCertStore::empty();
+    roots.add(CertificateDer::from(der)).expect("a root");
+    let config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
+        .with_safe_default_protocol_versions()
+        .expect("TLS versions")
+        .with_root_certificates(roots)
+        .with_no_client_auth();
+    TlsConnector::from(Arc::new(config))
+}
+
+async fn tls(server: &TestKvmd) -> TlsStream<TcpStream> {
+    let tcp = TcpStream::connect(("127.0.0.1", server.port()))
+        .await
+        .unwrap();
+    connector(server.certificate())
+        .connect(ServerName::try_from("localhost").unwrap(), tcp)
+        .await
+        .expect("TLS handshake")
+}
+
+struct Answer {
+    status: u16,
+    set_cookie: Option<String>,
+    body: Value,
+}
+
+/// One request on a fresh connection.
+async fn call(
+    server: &TestKvmd,
+    method: &str,
+    path: &str,
+    cookie: Option<&str>,
+    body: &str,
+) -> Answer {
+    let io = TokioIo::new(tls(server).await);
+    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.unwrap();
+    tokio::spawn(conn);
+    let mut req = Request::builder()
+        .method(method)
+        .uri(path)
+        .header("host", "localhost");
+    if let Some(cookie) = cookie {
+        req = req.header("cookie", format!("auth_token={cookie}"));
+    }
+    let reply = sender
+        .send_request(req.body(Full::new(Bytes::from(body.to_owned()))).unwrap())
+        .await
+        .unwrap();
+    let status = reply.status().as_u16();
+    let set_cookie = reply
+        .headers()
+        .get("set-cookie")
+        .map(|v| v.to_str().unwrap().to_owned());
+    let bytes = reply.into_body().collect().await.unwrap().to_bytes();
+    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
+    Answer {
+        status,
+        set_cookie,
+        body,
+    }
+}
+
+fn form(user: &str, passwd: &str) -> String {
+    form_urlencoded::Serializer::new(String::new())
+        .append_pair("user", user)
+        .append_pair("passwd", passwd)
+        .append_pair("expire", "0")
+        .finish()
+}
+
+async fn sign_in(server: &TestKvmd, user: &str, passwd: &str) -> Answer {
+    call(server, "POST", "/api/auth/login", None, &form(user, passwd)).await
+}
+
+/// The token in a `Set-Cookie` value.
+fn token_of(set_cookie: &str) -> &str {
+    set_cookie
+        .strip_prefix("auth_token=")
+        .and_then(|c| c.split(';').next())
+        .expect("an auth_token cookie")
+}
+
+/// Signs in as the test account and returns the token.
+async fn login(server: &TestKvmd) -> String {
+    let answer = sign_in(server, USER, PASSWORD).await;
+    assert_eq!(answer.status, 200);
+    token_of(&answer.set_cookie.expect("a Set-Cookie header")).to_owned()
+}
+
+async fn check(server: &TestKvmd, cookie: &str) -> u16 {
+    call(server, "GET", "/api/auth/check", Some(cookie), "")
+        .await
+        .status
+}
+
+type Ws = WebSocketStream<TlsStream<TcpStream>>;
+
+async fn upgrade(server: &TestKvmd, path: &str, cookie: Option<&str>) -> Result<Ws, u16> {
+    let url = format!("wss://127.0.0.1:{}{path}", server.port());
+    let mut req = url.into_client_request().unwrap();
+    if let Some(cookie) = cookie {
+        req.headers_mut()
+            .insert("cookie", format!("auth_token={cookie}").parse().unwrap());
+    }
+    match tokio_tungstenite::client_async(req, tls(server).await).await {
+        Ok((ws, _)) => Ok(ws),
+        Err(tokio_tungstenite::tungstenite::Error::Http(reply)) => Err(reply.status().as_u16()),
+        Err(other) => panic!("{other}"),
+    }
+}
+
+async fn control(server: &TestKvmd) -> Ws {
+    let cookie = login(server).await;
+    upgrade(server, "/api/ws?stream=0", Some(&cookie))
+        .await
+        .expect("the control socket")
+}
+
+async fn media(server: &TestKvmd) -> Ws {
+    let cookie = login(server).await;
+    upgrade(server, "/api/media/ws", Some(&cookie))
+        .await
+        .expect("the media socket")
+}
+
+/// A script that streams quickly.
+fn fast() -> Script {
+    Script {
+        fps: FAST,
+        ..Script::default()
+    }
+}
+
+async fn next(ws: &mut Ws) -> Message {
+    tokio::time::timeout(WAIT, ws.next())
+        .await
+        .expect("a message in time")
+        .expect("the socket is open")
+        .expect("a message")
+}
+
+async fn next_json(ws: &mut Ws) -> Value {
+    match next(ws).await {
+        Message::Text(text) => serde_json::from_str(&text).unwrap(),
+        other => panic!("{other:?}"),
+    }
+}
+
+async fn next_binary(ws: &mut Ws) -> Vec<u8> {
+    match next(ws).await {
+        Message::Binary(data) => data.to_vec(),
+        other => panic!("{other:?}"),
+    }
+}
+
+/// Whether nothing arrives for `QUIET`.
+async fn quiet(ws: &mut Ws) -> bool {
+    tokio::time::timeout(QUIET, ws.next()).await.is_err()
+}
+
+/// Reads until nothing arrives for `QUIET`: frames already on their way have landed.
+async fn drain(ws: &mut Ws) {
+    while !quiet(ws).await {}
+}
+
+/// Whether the socket has ended (closed or cut).
+async fn ends(ws: &mut Ws) -> bool {
+    loop {
+        match tokio::time::timeout(WAIT, ws.next()).await {
+            Err(_) => return false,
+            Ok(None) | Ok(Some(Err(_))) | Ok(Some(Ok(Message::Close(_)))) => return true,
+            Ok(Some(Ok(_))) => {}
+        }
+    }
+}
+
+async fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
+    for _ in 0..500 {
+        if condition() {
+            return;
+        }
+        tokio::time::sleep(Duration::from_millis(10)).await;
+    }
+    panic!("never: {what}");
+}
+
+/// Reads the offer and asks for H.264.
+async fn start_video(ws: &mut Ws) {
+    let offer = next_json(ws).await;
+    assert_eq!(offer["event_type"], "media");
+    ws.send(Message::text(
+        r#"{"event_type":"start","event":{"type":"video","format":"h264"}}"#,
+    ))
+    .await
+    .unwrap();
+}
+
+/// The type of the first NAL unit of an Annex-B access unit.
+fn first_nal_type(unit: &[u8]) -> u8 {
+    assert_eq!(unit[..4], [0, 0, 0, 1]);
+    unit[4] & 0x1f
+}
+
+/// Whether an access unit holds an IDR slice, found the plain way.
+fn holds_idr(unit: &[u8]) -> bool {
+    unit.windows(5)
+        .any(|w| w[..4] == [0, 0, 0, 1] && w[4] & 0x1f == 5)
+}
+
+/// Two groups of pictures built by hand, so a test can tell the pictures
+/// apart by their last byte: an SPS and IDR, two P pictures, and again.
+fn custom_clip() -> Vec<Vec<u8>> {
+    let idr = |tag: u8| vec![0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x65, tag];
+    let p = |tag: u8| vec![0, 0, 0, 1, 0x41, tag];
+    vec![idr(0), p(1), p(2), idr(3), p(4), p(5)]
+}
+
+fn custom(fps: u32) -> Script {
+    Script {
+        clip: Clip::Custom(custom_clip()),
+        fps,
+        ..Script::default()
+    }
+}
+
+#[tokio::test]
+async fn the_splitter_gives_whole_pictures_with_four_byte_start_codes() {
+    let stream = [
+        &[0u8, 0, 1, 0x67, 1][..],
+        &[0, 0, 1, 0x65, 2],
+        &[0, 0, 0, 1, 0x41, 3],
+    ]
+    .concat();
+    assert_eq!(
+        access_units(&stream),
+        vec![
+            vec![0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x65, 2],
+            vec![0, 0, 0, 1, 0x41, 3],
+        ]
+    );
+    let units = Clip::Solid320x240.access_units();
+    assert!(units.len() > 1);
+    assert_eq!(first_nal_type(&units[0]), 7, "it starts with an SPS");
+    assert!(holds_idr(&units[0]));
+    let resize = Clip::Resize.access_units();
+    assert!(resize.iter().filter(|u| holds_idr(u)).count() >= 2);
+}
+
+#[tokio::test]
+async fn the_right_password_signs_in_with_a_cookie() {
+    let server = TestKvmd::start(Script::default()).await;
+    let answer = sign_in(&server, USER, PASSWORD).await;
+    assert_eq!(answer.status, 200);
+    assert_eq!(answer.body, serde_json::json!({ "ok": true, "result": {} }));
+    let cookie = answer.set_cookie.unwrap();
+    assert!(cookie.starts_with("auth_token="), "{cookie}");
+    assert!(cookie.ends_with("; Path=/; HttpOnly"), "{cookie}");
+    let token = token_of(&cookie);
+    assert_eq!(token.len(), 32);
+    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
+    assert_ne!(
+        login(&server).await,
+        token,
+        "each sign-in gets its own token"
+    );
+}
+
+#[tokio::test]
+async fn a_wrong_password_is_forbidden_and_logged_without_it() {
+    let server = TestKvmd::start(Script::default()).await;
+    let answer = sign_in(&server, USER, "not-the-password").await;
+    assert_eq!(answer.status, 403);
+    assert_eq!(answer.body["ok"], false);
+    assert!(answer.set_cookie.is_none());
+    assert_eq!(sign_in(&server, "root", PASSWORD).await.status, 403);
+    login(&server).await;
+    let record = |user: &str, ok| LoginRecord {
+        user: user.into(),
+        ok,
+    };
+    assert_eq!(
+        server.logins(),
+        vec![
+            record(USER, false),
+            record("root", false),
+            record(USER, true)
+        ]
+    );
+}
+
+#[tokio::test]
+async fn the_script_sets_the_account() {
+    let server = TestKvmd::start(Script::default()).await;
+    server.update_script(|s| {
+        s.user = "ops".into();
+        s.password = "other".into();
+    });
+    assert_eq!(sign_in(&server, USER, PASSWORD).await.status, 403);
+    assert_eq!(sign_in(&server, "ops", "other").await.status, 200);
+}
+
+#[tokio::test]
+async fn every_endpoint_but_login_needs_the_cookie() {
+    let server = TestKvmd::start(Script::default()).await;
+    for (method, path) in [
+        ("POST", "/api/auth/logout"),
+        ("GET", "/api/auth/check"),
+        ("POST", "/api/hid/print?limit=0"),
+    ] {
+        for cookie in [None, Some(STALE)] {
+            let answer = call(&server, method, path, cookie, "text").await;
+            assert_eq!(answer.status, 401, "{method} {path} {cookie:?}");
+            assert_eq!(answer.body["ok"], false);
+        }
+    }
+    for path in ["/api/ws?stream=0", "/api/media/ws"] {
+        // 401 comes before the upgrade, so no socket opens.
+        for cookie in [None, Some(STALE)] {
+            assert_eq!(
+                upgrade(&server, path, cookie).await.err(),
+                Some(401),
+                "{path}"
+            );
+        }
+    }
+    assert!(server.printed().is_empty());
+    assert_eq!(server.logouts(), 0);
+    assert_eq!(server.control_sockets() + server.media_sockets(), 0);
+    assert_eq!(check(&server, &login(&server).await).await, 200);
+}
+
+#[tokio::test]
+async fn logout_invalidates_only_that_token() {
+    let server = TestKvmd::start(Script::default()).await;
+    let (first, second) = (login(&server).await, login(&server).await);
+    let answer = call(&server, "POST", "/api/auth/logout", Some(&first), "").await;
+    assert_eq!(answer.status, 200);
+    assert_eq!(server.logouts(), 1);
+    assert_eq!(check(&server, &first).await, 401);
+    assert_eq!(check(&server, &second).await, 200);
+}
+
+#[tokio::test]
+async fn expired_tokens_are_refused_until_the_next_sign_in() {
+    let server = TestKvmd::start(Script::default()).await;
+    let cookie = login(&server).await;
+    server.expire_tokens();
+    assert_eq!(check(&server, &cookie).await, 401);
+    assert_eq!(
+        upgrade(&server, "/api/ws", Some(&cookie)).await.err(),
+        Some(401)
+    );
+    assert_eq!(check(&server, &login(&server).await).await, 200);
+}
+
+#[tokio::test]
+async fn unknown_paths_are_not_found() {
+    let server = TestKvmd::start(Script::default()).await;
+    let cookie = login(&server).await;
+    for (method, path) in [
+        ("GET", "/"),
+        ("GET", "/api/hid/keymaps"),
+        ("GET", "/api/info"),
+        ("GET", "/api/auth/login"),
+    ] {
+        let answer = call(&server, method, path, Some(&cookie), "").await;
+        assert_eq!(answer.status, 404, "{path}");
+    }
+}
+
+#[tokio::test]
+async fn print_records_the_text() {
+    let server = TestKvmd::start(Script::default()).await;
+    let cookie = login(&server).await;
+    let answer = call(
+        &server,
+        "POST",
+        "/api/hid/print?limit=0",
+        Some(&cookie),
+        "hello\nwörld ✓",
+    )
+    .await;
+    assert_eq!(answer.status, 200);
+    assert_eq!(answer.body, serde_json::json!({ "ok": true, "result": {} }));
+    call(&server, "POST", "/api/hid/print", Some(&cookie), "second").await;
+    assert_eq!(server.printed(), ["hello\nwörld ✓", "second"]);
+}
+
+#[tokio::test]
+async fn the_control_socket_starts_with_the_streamer_state() {
+    let server = TestKvmd::start(Script::default()).await;
+    let mut ws = control(&server).await;
+    assert_eq!(
+        next_json(&mut ws).await,
+        serde_json::json!({ "event_type": "streamer", "event": { "streamer": { "source": {
+            "online": true, "resolution": { "width": 320, "height": 240 } } } } })
+    );
+    assert_eq!(server.control_sockets(), 1);
+    server.update_script(|s| s.clip = Clip::Resize);
+    let mut again = control(&server).await;
+    let source = next_json(&mut again).await["event"]["streamer"]["source"].clone();
+    assert_eq!(source["resolution"]["width"], 160);
+    assert_eq!(source["resolution"]["height"], 120);
+    assert_eq!(server.control_sockets(), 2);
+}
+
+#[tokio::test]
+async fn the_control_socket_answers_a_ping_with_a_pong() {
+    let server = TestKvmd::start(Script::default()).await;
+    let mut ws = control(&server).await;
+    next(&mut ws).await;
+    ws.send(Message::binary(vec![0])).await.unwrap();
+    assert_eq!(next_binary(&mut ws).await, [0xff]);
+    assert!(server.hid_events().is_empty(), "a ping is not input");
+}
+
+#[tokio::test]
+async fn each_kind_of_hid_frame_is_decoded() {
+    let server = TestKvmd::start(Script::default()).await;
+    let mut ws = control(&server).await;
+    next(&mut ws).await;
+    let frames: [&[u8]; 9] = [
+        b"\x01\x01KeyA",
+        b"\x01\x00KeyA",
+        b"\x02\x01left",
+        b"\x02\x00right",
+        &[3, 0x80, 0x00, 0x7f, 0xff],
+        &[3, 0x00, 0x0a, 0xff, 0xf6],
+        &[5, 0, 0xfe, 0x03],
+        &[9, 1, 2],
+        &[1, 7, b'x'],
+    ];
+    for frame in frames {
+        ws.send(Message::binary(frame.to_vec())).await.unwrap();
+    }
+    eventually("every frame is recorded", || {
+        server.hid_events().len() == frames.len()
+    })
+    .await;
+    let key = |name: &str, down| HidEvent::Key {
+        name: name.into(),
+        down,
+    };
+    let button = |name: &str, down| HidEvent::Button {
+        name: name.into(),
+        down,
+    };
+    assert_eq!(
+        server.hid_events(),
+        vec![
+            key("KeyA", true),
+            key("KeyA", false),
+            button("left", true),
+            button("right", false),
+            HidEvent::Move {
+                x: -32768,
+                y: 32767
+            },
+            HidEvent::Move { x: 10, y: -10 },
+            HidEvent::Wheel { dx: -2, dy: 3 },
+            HidEvent::Unknown(vec![9, 1, 2]),
+            HidEvent::Unknown(vec![1, 7, b'x']),
+        ]
+    );
+}
+
+#[tokio::test]
+async fn halos_encoders_round_trip_through_the_decoder() {
+    use halo_proto_pikvm::control::{key, mouse_button, mouse_move, wheel, Button};
+    let server = TestKvmd::start(Script::default()).await;
+    let mut ws = control(&server).await;
+    next(&mut ws).await;
+    let frames = [
+        key("ShiftLeft", true),
+        key("Digit1", false),
+        mouse_button(Button::Middle, true),
+        mouse_button(Button::Left, false),
+        mouse_move(-1, 300),
+        wheel(-1, 2),
+    ];
+    for frame in &frames {
+        ws.send(Message::binary(frame.clone())).await.unwrap();
+    }
+    eventually("every frame is recorded", || {
+        server.hid_events().len() == frames.len()
+    })
+    .await;
+    let key = |name: &str, down| HidEvent::Key {
+        name: name.into(),
+        down,
+    };
+    let button = |name: &str, down| HidEvent::Button {
+        name: name.into(),
+        down,
+    };
+    assert_eq!(
+        server.hid_events(),
+        vec![
+            key("ShiftLeft", true),
+            key("Digit1", false),
+            button("middle", true),
+            button("left", false),
+            HidEvent::Move { x: -1, y: 300 },
+            HidEvent::Wheel { dx: -1, dy: 2 },
+        ]
+    );
+}
+
+#[tokio::test]
+async fn set_signal_tells_every_control_socket() {
+    let server = TestKvmd::start(Script::default()).await;
+    let mut first = control(&server).await;
+    let mut second = control(&server).await;
+    next(&mut first).await;
+    next(&mut second).await;
+    for online in [false, true] {
+        server.set_signal(online);
+        for ws in [&mut first, &mut second] {
+            let event = next_json(ws).await;
+            assert_eq!(event["event_type"], "streamer");
+            assert_eq!(event["event"]["streamer"]["source"]["online"], online);
+        }
+    }
+    // A socket opened while the signal is off hears that at once.
+    server.set_signal(false);
+    let mut late = control(&server).await;
+    let event = next_json(&mut late).await;
+    assert_eq!(event["event"]["streamer"]["source"]["online"], false);
+}
+
+#[tokio::test]
+async fn the_media_socket_offers_h264() {
+    let server = TestKvmd::start(Script::default()).await;
+    let mut ws = media(&server).await;
+    assert_eq!(
+        next_json(&mut ws).await,
+        serde_json::json!({ "event_type": "media", "event": {
+            "video": { "h264": { "profile_level_id": "42E01F" } } } })
+    );
+    assert_eq!(server.media_sockets(), 1);
+}
+
+#[tokio::test]
+async fn without_h264_the_media_socket_offers_jpeg_and_streams_nothing() {
+    let server = TestKvmd::start(Script {
+        h264: false,
+        ..fast()
+    })
+    .await;
+    let mut ws = media(&server).await;
+    assert_eq!(
+        next_json(&mut ws).await,
+        serde_json::json!({ "event_type": "media", "event": { "video": { "jpeg": {} } } })
+    );
+    ws.send(Message::text(
+        r#"{"event_type":"start","event":{"type":"video","format":"h264"}}"#,
+    ))
+    .await
+    .unwrap();
+    assert!(quiet(&mut ws).await);
+}
+
+#[tokio::test]
+async fn no_frames_come_before_start() {
+    let server = TestKvmd::start(fast()).await;
+    let mut ws = media(&server).await;
+    next(&mut ws).await;
+    assert!(quiet(&mut ws).await);
+    // A keyframe request alone doesn't start the video either, but it is counted.
+    ws.send(Message::binary(vec![1])).await.unwrap();
+    assert!(quiet(&mut ws).await);
+    assert_eq!(server.keyframe_requests(), 1);
+}
+
+#[tokio::test]
+async fn the_first_frame_is_a_key_frame_that_starts_with_an_sps() {
+    let server = TestKvmd::start(fast()).await;
+    let mut ws = media(&server).await;
+    start_video(&mut ws).await;
+    let frame = next_binary(&mut ws).await;
+    assert_eq!(frame[..2], [0x01, 0x01]);
+    assert_eq!(first_nal_type(&frame[2..]), 7);
+    assert_eq!(frame[2..], Clip::Solid320x240.access_units()[0][..]);
+}
+
+#[tokio::test]
+async fn frames_arrive_in_order_and_the_clip_loops() {
+    let server = TestKvmd::start(fast()).await;
+    let units = Clip::Solid320x240.access_units();
+    let mut ws = media(&server).await;
+    start_video(&mut ws).await;
+    for i in 0..units.len() * 2 + 1 {
+        let frame = next_binary(&mut ws).await;
+        let unit = &units[i % units.len()];
+        assert_eq!(frame[0], 0x01);
+        assert_eq!(frame[1], u8::from(holds_idr(unit)), "frame {i}");
+        assert_eq!(frame[2..], unit[..], "frame {i}");
+    }
+}
+
+#[tokio::test]
+async fn the_rate_is_the_scripts() {
+    let server = TestKvmd::start(Script {
+        fps: 20,
+        ..Script::default()
+    })
+    .await;
+    let mut ws = media(&server).await;
+    start_video(&mut ws).await;
+    next_binary(&mut ws).await;
+    let began = std::time::Instant::now();
+    for _ in 0..4 {
+        next_binary(&mut ws).await;
+    }
+    // Four intervals of 50 ms.
+    let took = began.elapsed();
+    assert!(took >= Duration::from_millis(190), "{took:?}");
+}
+
+#[tokio::test]
+async fn a_keyframe_request_skips_to_the_next_idr_and_is_counted() {
+    // Slow enough to place the request between two frames.
+    let server = TestKvmd::start(custom(10)).await;
+    let mut ws = media(&server).await;
+    start_video(&mut ws).await;
+    let first = next_binary(&mut ws).await;
+    assert_eq!(first[..2], [1, 1]);
+    assert_eq!(*first.last().unwrap(), 0);
+    assert_eq!(*next_binary(&mut ws).await.last().unwrap(), 1);
+    ws.send(Message::binary(vec![1])).await.unwrap();
+    // Unit 2 was due next, but the request makes it unit 3, the next IDR.
+    let frame = next_binary(&mut ws).await;
+    assert_eq!(frame[..2], [1, 1]);
+    assert_eq!(*frame.last().unwrap(), 3);
+    assert_eq!(server.keyframe_requests(), 1);
+    assert_eq!(*next_binary(&mut ws).await.last().unwrap(), 4);
+}
+
+#[tokio::test]
+async fn a_keyframe_request_after_the_last_idr_wraps_round() {
+    let server = TestKvmd::start(custom(10)).await;
+    let mut ws = media(&server).await;
+    start_video(&mut ws).await;
+    for tag in 0..5 {
+        assert_eq!(*next_binary(&mut ws).await.last().unwrap(), tag);
+    }
+    ws.send(Message::binary(vec![1])).await.unwrap();
+    // Unit 5 was due, but the next IDR from there is unit 0 of the next loop.
+    let frame = next_binary(&mut ws).await;
+    assert_eq!(frame[..2], [1, 1]);
+    assert_eq!(*frame.last().unwrap(), 0);
+    ws.send(Message::binary(vec![1])).await.unwrap();
+    ws.send(Message::binary(vec![1])).await.unwrap();
+    eventually("all are counted", || server.keyframe_requests() == 3).await;
+}
+
+#[tokio::test]
+async fn the_media_socket_answers_a_ping_with_a_pong() {
+    let server = TestKvmd::start(Script::default()).await;
+    let mut ws = media(&server).await;
+    next(&mut ws).await;
+    ws.send(Message::binary(vec![0])).await.unwrap();
+    assert_eq!(next_binary(&mut ws).await, [0xff]);
+}
+
+#[tokio::test]
+async fn frames_pause_without_a_signal_and_resume_with_a_key_frame() {
+    let server = TestKvmd::start(custom(FAST)).await;
+    let mut ws = media(&server).await;
+    start_video(&mut ws).await;
+    next_binary(&mut ws).await;
+    server.set_signal(false);
+    drain(&mut ws).await;
+    ws.send(Message::binary(vec![0])).await.unwrap();
+    assert_eq!(
+        next_binary(&mut ws).await,
+        [0xff],
+        "pings are still answered"
+    );
+    assert!(quiet(&mut ws).await);
+    server.set_signal(true);
+    let frame = next_binary(&mut ws).await;
+    assert_eq!(frame[1], 1, "the first frame back is a key frame");
+}
+
+#[tokio::test]
+async fn silent_sockets_send_nothing_at_all() {
+    let server = TestKvmd::start(fast()).await;
+    let mut media = media(&server).await;
+    let mut control = control(&server).await;
+    start_video(&mut media).await;
+    next(&mut control).await;
+    next_binary(&mut media).await;
+    server.set_silent(true);
+    drain(&mut media).await;
+    media.send(Message::binary(vec![0])).await.unwrap();
+    control.send(Message::binary(vec![0])).await.unwrap();
+    server.set_signal(false);
+    assert!(quiet(&mut media).await);
+    assert!(quiet(&mut control).await, "no pong, no event");
+    // The sockets stay open and still listen.
+    control
+        .send(Message::binary(b"\x01\x01KeyB".to_vec()))
+        .await
+        .unwrap();
+    eventually("input is still recorded", || {
+        !server.hid_events().is_empty()
+    })
+    .await;
+    assert_eq!(server.control_sockets(), 1);
+    assert_eq!(server.media_sockets(), 1);
+    server.set_silent(false);
+    media.send(Message::binary(vec![0])).await.unwrap();
+    while next(&mut media).await != Message::binary(vec![0xff]) {}
+}
+
+#[tokio::test]
+async fn drop_connections_closes_every_socket() {
+    let server = TestKvmd::start(fast()).await;
+    let mut media = media(&server).await;
+    let mut control = control(&server).await;
+    start_video(&mut media).await;
+    next(&mut control).await;
+    assert_eq!((server.control_sockets(), server.media_sockets()), (1, 1));
+    server.drop_connections();
+    assert!(ends(&mut media).await);
+    assert!(ends(&mut control).await);
+    eventually("the sockets are counted closed", || {
+        server.control_sockets() == 0 && server.media_sockets() == 0
+    })
+    .await;
+    // The server still takes new connections.
+    let cookie = login(&server).await;
+    assert!(upgrade(&server, "/api/ws", Some(&cookie)).await.is_ok());
+}
+
+#[tokio::test]
+async fn closing_a_socket_is_counted() {
+    let server = TestKvmd::start(Script::default()).await;
+    let mut ws = control(&server).await;
+    next(&mut ws).await;
+    assert_eq!(server.control_sockets(), 1);
+    ws.close(None).await.unwrap();
+    drop(ws);
+    eventually("the socket is counted closed", || {
+        server.control_sockets() == 0
+    })
+    .await;
+}
+
+#[tokio::test]
+async fn rotate_cert_changes_the_fingerprint() {
+    let server = TestKvmd::start(Script::default()).await;
+    let before = server.certificate_fingerprint();
+    // `AB:CD:…`, 32 bytes.
+    assert_eq!(before.len(), 32 * 3 - 1);
+    assert!(before
+        .split(':')
+        .all(|b| b.len() == 2 && b.bytes().all(|c| matches!(c, b'0'..=b'9' | b'A'..=b'F'))));
+    assert_eq!(server.certificate_fingerprint(), before);
+    server.rotate_cert();
+    assert_ne!(server.certificate_fingerprint(), before);
+    // Later connections present the new certificate.
+    login(&server).await;
+}
+
+#[tokio::test]
+async fn start_on_reports_a_port_in_use() {
+    let server = TestKvmd::start(Script::default()).await;
+    let busy = format!("127.0.0.1:{}", server.port());
+    assert!(TestKvmd::start_on(&busy, Script::default()).await.is_err());
+}
+
+#[tokio::test]
+async fn dropping_the_server_stops_it() {
+    let server = TestKvmd::start(Script::default()).await;
+    let port = server.port();
+    let mut ws = control(&server).await;
+    next(&mut ws).await;
+    drop(server);
+    assert!(ends(&mut ws).await);
+    eventually("the port refuses connections", || {
+        std::net::TcpStream::connect(("127.0.0.1", port)).is_err()
+    })
+    .await;
+}
````

- [ ] **Step 2: Run the gate.** Run the per-task gate (Global Constraints), then `cargo run -p halo-pikvm-testserver --bin test-kvmd -- --port 18443` and stop it once it prints `test-kvmd listening on 127.0.0.1:18443, certificate sha256 …`.

Expected: everything passes; `cargo test --workspace --locked` reports 897 passing tests in total and none failing.

- [ ] **Step 3: Commit.** Delete `task-4.diff`, then:

```bash
git add Cargo.lock Cargo.toml crates/pikvm-testserver/Cargo.toml crates/pikvm-testserver/src/bin/test-kvmd.rs crates/pikvm-testserver/src/lib.rs crates/pikvm-testserver/tests/server.rs
git commit -m "test(pikvm): a fake kvmd and the test-kvmd binary" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 5: `proto-pikvm` — TLS, sign-in, paste and the two WebSockets


**Files:**
- Create: `crates/proto-pikvm/src/{tls.rs,api.rs,socket.rs}`, `crates/proto-pikvm/tests/client.rs`
- Modify: `crates/proto-pikvm/Cargo.toml`, `crates/proto-pikvm/src/lib.rs`, `Cargo.lock`

**Interfaces:**
- **Consumes:** Task 3's codecs and `AuthToken`; Task 4's `TestKvmd` in tests.
- **Produces:**
  - `tls::{open, open_presented, check_system_trust, TlsStream}`, the same shape as `proto-proxmox::tls`.
  - `Kvm::new(host, port, accepted_sha256)`, `with_timeout`, `login(user, password) -> Result<AuthToken, _>` (401 or 403 → `BadCredentials`), `logout(&token)`, `print(&token, text)` (normalised newlines, `?limit=0`).
  - `socket::open_control(&kvm, &token) -> (ControlSender, ControlReceiver)` (`/api/ws?stream=0`); `ControlSender::{send, close}`; `ControlReceiver::next() -> Result<ControlIn, _>` (cancel-safe).
  - `socket::open_media(&kvm, &token) -> (MediaInfo, MediaSender, MediaReceiver)`: reads the `media` event, fails `NoH264` without an H.264 offer, then sends `start` and a key-frame request. `MediaSender::{ping, request_keyframe, close}`; `MediaReceiver::next() -> Result<MediaEvent { Video(VideoFrame { key, data }), Pong }, _>` (cancel-safe).

Spec §3.1–§3.4. As in `proto-proxmox`, each HTTP call is one request on a fresh TLS connection that must present the accepted fingerprint, and a WebSocket reset without a close frame is `Closed`. The TLS code is a copy of Proxmox's (about 100 lines) rather than an extraction.

- [ ] **Step 1: Apply the change.** Save this diff to `task-5.diff` and run `git apply task-5.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index d140c76..a1a4262 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1590,9 +1590,19 @@ dependencies = [
 name = "halo-proto-pikvm"
 version = "0.1.0"
 dependencies = [
+ "form_urlencoded",
+ "futures-util",
+ "halo-pikvm-testserver",
+ "halo-tls",
+ "http-body-util",
+ "hyper",
+ "hyper-util",
  "serde",
  "serde_json",
+ "socket2",
  "thiserror 2.0.21",
+ "tokio",
+ "tokio-tungstenite",
  "zeroize",
 ]
 
diff --git a/crates/proto-pikvm/Cargo.toml b/crates/proto-pikvm/Cargo.toml
index 71a589c..76e7ff6 100644
--- a/crates/proto-pikvm/Cargo.toml
+++ b/crates/proto-pikvm/Cargo.toml
@@ -6,10 +6,23 @@ rust-version.workspace = true
 publish.workspace = true
 
 [dependencies]
+tokio.workspace = true
 serde.workspace = true
 serde_json.workspace = true
 thiserror.workspace = true
 zeroize.workspace = true
+# No TLS features: the TLS connection is ours (halo-tls, ring only).
+tokio-tungstenite = { version = "0.29", default-features = false, features = ["handshake"] }
+futures-util = { version = "0.3", default-features = false, features = ["sink"] }
+halo-tls.workspace = true
+socket2.workspace = true
+hyper = { version = "1", features = ["client", "http1"] }
+hyper-util = { version = "0.1", features = ["tokio"] }
+http-body-util = "0.1"
+form_urlencoded = "1"
+
+[dev-dependencies]
+halo-pikvm-testserver.workspace = true
 
 [lints]
 workspace = true
diff --git a/crates/proto-pikvm/src/api.rs b/crates/proto-pikvm/src/api.rs
new file mode 100644
index 0000000..d9d0ec9
--- /dev/null
+++ b/crates/proto-pikvm/src/api.rs
@@ -0,0 +1,269 @@
+//! The kvmd HTTP calls Halo makes: one HTTP/1.1 request per fresh TLS
+//! connection, each one checked against the certificate accepted earlier.
+
+use std::fmt;
+use std::time::Duration;
+
+use http_body_util::{BodyExt, Full, Limited};
+use hyper::body::Bytes;
+use hyper::header::{HeaderMap, HeaderValue, CONNECTION, CONTENT_TYPE, COOKIE, HOST, SET_COOKIE};
+use hyper::{Method, Request};
+use hyper_util::rt::TokioIo;
+use tokio::time::Instant;
+use zeroize::Zeroizing;
+
+use crate::input::normalize_newlines;
+use crate::tls::{self, TlsStream};
+use crate::{from_set_cookie, AuthToken, PiKvmError};
+
+/// The largest reply body read (kvmd's replies here are small; this only
+/// stops a broken or hostile server filling memory).
+pub const MAX_BODY: usize = 1024 * 1024;
+
+/// How long each call (connect, send and read) may take by default.
+const CALL_TIMEOUT: Duration = Duration::from_secs(15);
+
+const LOGIN: &str = "/api/auth/login";
+const LOGOUT: &str = "/api/auth/logout";
+const PRINT: &str = "/api/hid/print";
+
+/// A KVM's kvmd, reached by name and port. Cheap to clone; holds no
+/// connection and no credentials.
+#[derive(Clone)]
+pub struct Kvm {
+    host: String,
+    port: u16,
+    /// The certificate fingerprint the user accepted; every connection must present it.
+    accepted_sha256: String,
+    timeout: Duration,
+}
+
+impl fmt::Debug for Kvm {
+    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
+        f.debug_struct("Kvm")
+            .field("host", &self.host)
+            .field("port", &self.port)
+            .field("accepted_sha256", &self.accepted_sha256)
+            .finish()
+    }
+}
+
+/// What a call needs of its reply.
+struct Reply {
+    status: u16,
+    headers: HeaderMap,
+}
+
+impl Kvm {
+    pub fn new(host: impl Into<String>, port: u16, accepted_sha256: String) -> Self {
+        Self {
+            host: host.into(),
+            port,
+            accepted_sha256,
+            timeout: CALL_TIMEOUT,
+        }
+    }
+
+    /// Limits each call (and each WebSocket upgrade) to `timeout`.
+    pub fn with_timeout(mut self, timeout: Duration) -> Self {
+        self.timeout = timeout;
+        self
+    }
+
+    pub(crate) fn port(&self) -> u16 {
+        self.port
+    }
+
+    pub(crate) fn timeout(&self) -> Duration {
+        self.timeout
+    }
+
+    /// A fresh TLS connection that must present the accepted certificate.
+    pub(crate) async fn connect(&self) -> Result<TlsStream, PiKvmError> {
+        let (tls, _) = tls::open(
+            &self.host,
+            self.port,
+            self.timeout,
+            Some(&self.accepted_sha256),
+        )
+        .await?;
+        Ok(tls)
+    }
+
+    /// The `Host` header value: the name, with brackets round an IPv6 address.
+    fn host_header(&self) -> String {
+        format!("{}:{}", self.bracketed_host(), self.port)
+    }
+
+    /// The host as it appears in a URL authority.
+    pub(crate) fn bracketed_host(&self) -> String {
+        if self.host.contains(':') && !self.host.starts_with('[') {
+            format!("[{}]", self.host)
+        } else {
+            self.host.clone()
+        }
+    }
+
+    /// Signs in with `POST /api/auth/login` and returns the `auth_token`
+    /// cookie. A refused user name or password is `BadCredentials`.
+    pub async fn login(&self, user: &str, password: &str) -> Result<AuthToken, PiKvmError> {
+        // Built before any await: the serializer isn't `Send`. It holds the password.
+        let form = Zeroizing::new({
+            let mut form = form_urlencoded::Serializer::new(String::new());
+            form.append_pair("user", user);
+            form.append_pair("passwd", password);
+            form.append_pair("expire", "0");
+            form.finish()
+        });
+        let reply = self
+            .call(
+                Method::POST,
+                LOGIN,
+                None,
+                Some((
+                    "application/x-www-form-urlencoded",
+                    Bytes::from(form.as_bytes().to_vec()),
+                )),
+            )
+            .await?;
+        match reply.status {
+            200 => reply
+                .headers
+                .get_all(SET_COOKIE)
+                .iter()
+                .filter_map(|value| value.to_str().ok())
+                .find_map(from_set_cookie)
+                .ok_or_else(|| PiKvmError::Protocol(format!("{LOGIN}: no auth_token cookie"))),
+            401 | 403 => Err(PiKvmError::BadCredentials),
+            status => Err(PiKvmError::Http {
+                endpoint: LOGIN,
+                status,
+            }),
+        }
+    }
+
+    /// Ends the session with `POST /api/auth/logout`, so the token stops
+    /// working on the KVM.
+    pub async fn logout(&self, token: &AuthToken) -> Result<(), PiKvmError> {
+        let reply = self.call(Method::POST, LOGOUT, Some(token), None).await?;
+        expect_ok(&reply, LOGOUT)
+    }
+
+    /// Types `text` on the target with `POST /api/hid/print?limit=0`, line
+    /// ends as `\n`. `BadCredentials` means the token has expired.
+    pub async fn print(&self, token: &AuthToken, text: &str) -> Result<(), PiKvmError> {
+        let body = Bytes::from(normalize_newlines(text).into_bytes());
+        let reply = self
+            .call(
+                Method::POST,
+                &format!("{PRINT}?limit=0"),
+                Some(token),
+                Some(("text/plain; charset=utf-8", body)),
+            )
+            .await?;
+        expect_ok(&reply, PRINT)
+    }
+
+    /// Sends one request on a new connection and returns the reply's status
+    /// and headers; the body is read (bounded) and dropped.
+    async fn call(
+        &self,
+        method: Method,
+        path_and_query: &str,
+        token: Option<&AuthToken>,
+        body: Option<(&'static str, Bytes)>,
+    ) -> Result<Reply, PiKvmError> {
+        let deadline = Instant::now() + self.timeout;
+        let tls = self.connect().await?;
+        tokio::time::timeout_at(
+            deadline,
+            self.exchange(tls, method, path_and_query, token, body),
+        )
+        .await
+        .map_err(|_| PiKvmError::Timeout)?
+    }
+
+    async fn exchange<S>(
+        &self,
+        stream: S,
+        method: Method,
+        path_and_query: &str,
+        token: Option<&AuthToken>,
+        body: Option<(&'static str, Bytes)>,
+    ) -> Result<Reply, PiKvmError>
+    where
+        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
+    {
+        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
+            .await
+            .map_err(protocol)?;
+        // Dropping a request (timeout or cancellation) must also close its socket.
+        let _connection = AbortOnDrop(tokio::spawn(async move {
+            let _ = conn.await;
+        }));
+
+        let mut request = Request::builder()
+            .method(method)
+            .uri(path_and_query)
+            .header(HOST, self.host_header())
+            .header(CONNECTION, "close");
+        if let Some(token) = token {
+            request = request.header(COOKIE, cookie_header(token)?);
+        }
+        let body = match body {
+            Some((content_type, bytes)) => {
+                request = request.header(CONTENT_TYPE, content_type);
+                bytes
+            }
+            None => Bytes::new(),
+        };
+        let request = request
+            .body(Full::new(body))
+            .map_err(|_| PiKvmError::Protocol("bad request".into()))?;
+
+        let reply = sender.send_request(request).await.map_err(protocol)?;
+        let (parts, body) = reply.into_parts();
+        Limited::new(body, MAX_BODY)
+            .collect()
+            .await
+            .map_err(|_| PiKvmError::Protocol("the reply was too large or cut short".into()))?;
+        Ok(Reply {
+            status: parts.status.as_u16(),
+            headers: parts.headers,
+        })
+    }
+}
+
+/// The `Cookie` header for a signed-in call, marked so it isn't logged.
+pub(crate) fn cookie_header(token: &AuthToken) -> Result<HeaderValue, PiKvmError> {
+    let mut value = HeaderValue::from_str(&format!("auth_token={}", token.as_str()))
+        .map_err(|_| PiKvmError::Protocol("the token isn't valid in a header".into()))?;
+    value.set_sensitive(true);
+    Ok(value)
+}
+
+/// 2xx is success; 401 and 403 mean the token no longer works.
+fn expect_ok(reply: &Reply, endpoint: &'static str) -> Result<(), PiKvmError> {
+    match reply.status {
+        200..=299 => Ok(()),
+        401 | 403 => Err(PiKvmError::BadCredentials),
+        status => Err(PiKvmError::Http { endpoint, status }),
+    }
+}
+
+/// A failed HTTP exchange; the cause is the connection, not kvmd's answer.
+fn protocol(e: hyper::Error) -> PiKvmError {
+    if e.is_incomplete_message() || e.is_closed() || e.is_canceled() {
+        PiKvmError::Closed
+    } else {
+        PiKvmError::Protocol("unexpected HTTP reply".into())
+    }
+}
+
+struct AbortOnDrop(tokio::task::JoinHandle<()>);
+
+impl Drop for AbortOnDrop {
+    fn drop(&mut self) {
+        self.0.abort();
+    }
+}
diff --git a/crates/proto-pikvm/src/lib.rs b/crates/proto-pikvm/src/lib.rs
index a859065..52dbfe8 100644
--- a/crates/proto-pikvm/src/lib.rs
+++ b/crates/proto-pikvm/src/lib.rs
@@ -2,15 +2,19 @@
 //! and JSON messages kvmd's control and media WebSockets carry.
 //!
 //! The formats here are the ones the GL.iNet Comet's kvmd 4.82 web UI uses on
-//! the wire. No networking happens in this crate yet: every function turns
-//! bytes or text into values, or the reverse.
+//! the wire. The codec modules turn bytes or text into values, or the reverse;
+//! [`api`], [`socket`] and [`tls`] carry them over our own TLS connection.
 #![forbid(unsafe_code)]
 
+pub mod api;
 pub mod control;
 mod error;
 pub mod input;
 pub mod media;
+pub mod socket;
+pub mod tls;
 mod token;
 
+pub use api::Kvm;
 pub use error::PiKvmError;
 pub use token::{from_set_cookie, AuthToken};
diff --git a/crates/proto-pikvm/src/socket.rs b/crates/proto-pikvm/src/socket.rs
new file mode 100644
index 0000000..a76397f
--- /dev/null
+++ b/crates/proto-pikvm/src/socket.rs
@@ -0,0 +1,284 @@
+//! kvmd's two WebSockets: `/api/ws` for input and the video source's state,
+//! and `/api/media/ws` for H.264. Each is split so one task can send while
+//! another reads.
+
+use std::io;
+use std::time::Duration;
+
+use futures_util::stream::{SplitSink, SplitStream};
+use futures_util::{SinkExt, StreamExt};
+use tokio::time::{timeout, timeout_at, Instant};
+use tokio_tungstenite::tungstenite::client::IntoClientRequest;
+use tokio_tungstenite::tungstenite::error::ProtocolError;
+use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
+use tokio_tungstenite::tungstenite::{Bytes, Error as WsError, Message};
+use tokio_tungstenite::{client_async_with_config, WebSocketStream};
+
+use crate::api::{cookie_header, Kvm};
+use crate::control::{self, ControlIn};
+use crate::media::{self, MediaIn, MediaInfo};
+use crate::tls::TlsStream;
+use crate::{AuthToken, PiKvmError};
+
+/// Largest WebSocket message or frame accepted. A 4K key frame is well under it.
+pub const MAX_MESSAGE: usize = 16 * 1024 * 1024;
+
+/// How long a close may take before the socket is dropped instead.
+const CLOSE_LIMIT: Duration = Duration::from_secs(2);
+
+/// The WebSocket limits for both sockets.
+pub fn config() -> WebSocketConfig {
+    WebSocketConfig::default()
+        .max_message_size(Some(MAX_MESSAGE))
+        .max_frame_size(Some(MAX_MESSAGE))
+}
+
+type Ws = WebSocketStream<TlsStream>;
+
+/// A WebSocket error as ours; an orderly end is `Closed`.
+fn to_error(e: WsError) -> PiKvmError {
+    match e {
+        WsError::ConnectionClosed | WsError::AlreadyClosed => PiKvmError::Closed,
+        // kvmd drops the socket without a close frame when it restarts.
+        WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake) => PiKvmError::Closed,
+        // The connection vanished mid-stream: a reset, or EOF without TLS's close_notify.
+        WsError::Io(e)
+            if matches!(
+                e.kind(),
+                io::ErrorKind::UnexpectedEof
+                    | io::ErrorKind::ConnectionReset
+                    | io::ErrorKind::ConnectionAborted
+                    | io::ErrorKind::BrokenPipe
+            ) =>
+        {
+            PiKvmError::Closed
+        }
+        WsError::Io(e) => e.into(),
+        _ => PiKvmError::Protocol("the WebSocket failed".into()),
+    }
+}
+
+/// A failed upgrade: kvmd's HTTP answer if it gave one, else the connection.
+fn upgrade_error(e: WsError, endpoint: &'static str) -> PiKvmError {
+    match e {
+        WsError::Http(reply) => match reply.status().as_u16() {
+            401 | 403 => PiKvmError::BadCredentials,
+            status => PiKvmError::Http { endpoint, status },
+        },
+        WsError::Io(e) => e.into(),
+        WsError::ConnectionClosed | WsError::AlreadyClosed => PiKvmError::Closed,
+        _ => PiKvmError::Protocol(format!("{endpoint}: the upgrade failed")),
+    }
+}
+
+/// A new TLS connection (it must present the accepted certificate) upgraded
+/// to a WebSocket at `path`, signed in with `token`. The token goes in a
+/// header, never the URL, so the URL is safe to show.
+async fn upgrade(
+    kvm: &Kvm,
+    token: &AuthToken,
+    path: &'static str,
+    deadline: Instant,
+) -> Result<Ws, PiKvmError> {
+    let tls = timeout_at(deadline, kvm.connect())
+        .await
+        .map_err(|_| PiKvmError::Timeout)??;
+    let uri = format!("wss://{}:{}{path}", kvm.bracketed_host(), kvm.port());
+    let mut request = uri
+        .into_client_request()
+        .map_err(|_| PiKvmError::Protocol("bad KVM address".into()))?;
+    request
+        .headers_mut()
+        .insert("cookie", cookie_header(token)?);
+    let (ws, _) = timeout_at(
+        deadline,
+        client_async_with_config(request, tls, Some(config())),
+    )
+    .await
+    .map_err(|_| PiKvmError::Timeout)?
+    .map_err(|e| upgrade_error(e, path))?;
+    Ok(ws)
+}
+
+/// Sends a close frame, waiting briefly for it to go out.
+async fn close_sink(sink: &mut SplitSink<Ws, Message>) {
+    let _ = timeout(CLOSE_LIMIT, sink.close()).await;
+}
+
+/// The sending half of the control socket.
+pub struct ControlSender {
+    sink: SplitSink<Ws, Message>,
+}
+
+impl ControlSender {
+    /// Sends one binary frame built with [`control`](crate::control) and
+    /// flushes it.
+    pub async fn send(&mut self, frame: Vec<u8>) -> Result<(), PiKvmError> {
+        self.sink
+            .send(Message::Binary(Bytes::from(frame)))
+            .await
+            .map_err(to_error)
+    }
+
+    /// Closes the socket; errors don't matter any more.
+    pub async fn close(&mut self) {
+        close_sink(&mut self.sink).await;
+    }
+}
+
+/// The receiving half of the control socket.
+pub struct ControlReceiver {
+    stream: SplitStream<Ws>,
+}
+
+impl ControlReceiver {
+    /// The next message that means something: the pong or a `streamer` event.
+    /// Other messages are skipped. `Closed` when the socket ends. Cancel-safe.
+    pub async fn next(&mut self) -> Result<ControlIn, PiKvmError> {
+        loop {
+            let message = self
+                .stream
+                .next()
+                .await
+                .ok_or(PiKvmError::Closed)?
+                .map_err(to_error)?;
+            let event = match message {
+                Message::Text(text) => control::parse_text(text.as_str()),
+                Message::Binary(data) => control::parse_binary(&data),
+                Message::Close(_) => return Err(PiKvmError::Closed),
+                // Pings are answered by tungstenite as it reads.
+                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
+            };
+            if event != ControlIn::Other {
+                return Ok(event);
+            }
+        }
+    }
+}
+
+/// Opens `/api/ws?stream=0`. `BadCredentials` when the token is refused.
+pub async fn open_control(
+    kvm: &Kvm,
+    token: &AuthToken,
+) -> Result<(ControlSender, ControlReceiver), PiKvmError> {
+    let deadline = Instant::now() + kvm.timeout();
+    let ws = upgrade(kvm, token, "/api/ws?stream=0", deadline).await?;
+    let (sink, stream) = ws.split();
+    Ok((ControlSender { sink }, ControlReceiver { stream }))
+}
+
+/// One H.264 access unit.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct VideoFrame {
+    pub key: bool,
+    /// Annex-B bytes.
+    pub data: Vec<u8>,
+}
+
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum MediaEvent {
+    Video(VideoFrame),
+    Pong,
+}
+
+/// The sending half of the media socket.
+pub struct MediaSender {
+    sink: SplitSink<Ws, Message>,
+}
+
+impl MediaSender {
+    /// Keep-alive; the answer arrives as [`MediaEvent::Pong`].
+    pub async fn ping(&mut self) -> Result<(), PiKvmError> {
+        self.send(&media::PING).await
+    }
+
+    /// Asks for a key frame, after a decoder error or a lost frame.
+    pub async fn request_keyframe(&mut self) -> Result<(), PiKvmError> {
+        self.send(&media::KEYFRAME).await
+    }
+
+    async fn send(&mut self, data: &'static [u8]) -> Result<(), PiKvmError> {
+        self.sink
+            .send(Message::Binary(Bytes::from_static(data)))
+            .await
+            .map_err(to_error)
+    }
+
+    /// Closes the socket; errors don't matter any more.
+    pub async fn close(&mut self) {
+        close_sink(&mut self.sink).await;
+    }
+}
+
+/// The receiving half of the media socket.
+pub struct MediaReceiver {
+    stream: SplitStream<Ws>,
+}
+
+impl MediaReceiver {
+    /// The next video frame or pong. Text and unknown messages are skipped.
+    /// `Closed` when the socket ends. Cancel-safe.
+    pub async fn next(&mut self) -> Result<MediaEvent, PiKvmError> {
+        loop {
+            let message = self
+                .stream
+                .next()
+                .await
+                .ok_or(PiKvmError::Closed)?
+                .map_err(to_error)?;
+            match message {
+                Message::Binary(data) => match media::parse_binary(&data) {
+                    MediaIn::Video { key, data } => {
+                        return Ok(MediaEvent::Video(VideoFrame {
+                            key,
+                            data: data.to_vec(),
+                        }))
+                    }
+                    MediaIn::Pong => return Ok(MediaEvent::Pong),
+                    MediaIn::Other => {}
+                },
+                Message::Close(_) => return Err(PiKvmError::Closed),
+                Message::Text(_) | Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
+            }
+        }
+    }
+}
+
+/// Opens `/api/media/ws`, reads the KVM's offer and asks for H.264 and a key
+/// frame. A KVM that offers no H.264 is `NoH264` and the socket is closed.
+/// The upgrade and the offer must arrive within the [`Kvm`]'s timeout.
+pub async fn open_media(
+    kvm: &Kvm,
+    token: &AuthToken,
+) -> Result<(MediaInfo, MediaSender, MediaReceiver), PiKvmError> {
+    let deadline = Instant::now() + kvm.timeout();
+    let mut ws = upgrade(kvm, token, "/api/media/ws", deadline).await?;
+    let info = timeout_at(deadline, async {
+        loop {
+            match ws
+                .next()
+                .await
+                .ok_or(PiKvmError::Closed)?
+                .map_err(to_error)?
+            {
+                Message::Text(text) => return media::parse_media_info(text.as_str()),
+                Message::Close(_) => return Err(PiKvmError::Closed),
+                _ => {}
+            }
+        }
+    })
+    .await
+    .map_err(|_| PiKvmError::Timeout)??;
+    if !info.h264 {
+        let _ = timeout(CLOSE_LIMIT, ws.close(None)).await;
+        return Err(PiKvmError::NoH264);
+    }
+    let (mut sink, stream) = ws.split();
+    sink.send(Message::Text(media::START_H264.into()))
+        .await
+        .map_err(to_error)?;
+    sink.send(Message::Binary(Bytes::from_static(&media::KEYFRAME)))
+        .await
+        .map_err(to_error)?;
+    Ok((info, MediaSender { sink }, MediaReceiver { stream }))
+}
diff --git a/crates/proto-pikvm/src/tls.rs b/crates/proto-pikvm/src/tls.rs
new file mode 100644
index 0000000..cdd2ae0
--- /dev/null
+++ b/crates/proto-pikvm/src/tls.rs
@@ -0,0 +1,102 @@
+//! The TLS connection to a KVM: our own handshake (`halo-tls`), so the
+//! certificate is known before anything is sent.
+
+use std::net::SocketAddr;
+use std::time::Duration;
+
+use socket2::{SockRef, TcpKeepalive};
+use tokio::net::TcpStream;
+use tokio::time::{timeout_at, Instant};
+
+use halo_tls::{system_trust_for_host, within, CertInfo, Presented, SYSTEM_TRUST_LIMIT};
+
+use crate::PiKvmError;
+
+pub use halo_tls::TlsStream;
+
+impl From<halo_tls::Error> for PiKvmError {
+    fn from(e: halo_tls::Error) -> Self {
+        match e {
+            halo_tls::Error::Protocol(text) => PiKvmError::Protocol(text),
+            halo_tls::Error::Io(kind) => std::io::Error::from(kind).into(),
+        }
+    }
+}
+
+/// Connects to `host:port` and runs the TLS handshake, offering `http/1.1`.
+/// Nothing is sent. With `expect` (a fingerprint accepted earlier, in
+/// [`CertInfo::sha256`]'s form) a different certificate fails with
+/// `CertChanged`. `trusted_by_system` in the result is false; ask
+/// [`check_system_trust`] if it matters.
+pub async fn open(
+    host: &str,
+    port: u16,
+    timeout: Duration,
+    expect: Option<&str>,
+) -> Result<(TlsStream, CertInfo), PiKvmError> {
+    let (tls, info, _) = open_presented(host, port, timeout, expect).await?;
+    Ok((tls, info))
+}
+
+/// [`open`], also returning what the server sent, for [`check_system_trust`].
+pub async fn open_presented(
+    host: &str,
+    port: u16,
+    timeout: Duration,
+    expect: Option<&str>,
+) -> Result<(TlsStream, CertInfo, Presented), PiKvmError> {
+    let deadline = Instant::now() + timeout;
+    let addrs: Vec<SocketAddr> =
+        match timeout_at(deadline, tokio::net::lookup_host((host, port))).await {
+            Err(_) => return Err(PiKvmError::Timeout),
+            Ok(Err(_)) => return Err(PiKvmError::Dns),
+            Ok(Ok(addrs)) => addrs.collect(),
+        };
+    if addrs.is_empty() {
+        return Err(PiKvmError::Dns);
+    }
+    let mut last = PiKvmError::Unreachable;
+    let mut tcp = None;
+    for addr in addrs {
+        match timeout_at(deadline, TcpStream::connect(addr)).await {
+            Err(_) => return Err(PiKvmError::Timeout),
+            Ok(Err(e)) => last = e.into(),
+            Ok(Ok(s)) => {
+                tcp = Some(s);
+                break;
+            }
+        }
+    }
+    let tcp = tcp.ok_or(last)?;
+    let _ = tcp.set_nodelay(true);
+    // A dead peer shows up within about a minute even while nothing is sent.
+    let keepalive = TcpKeepalive::new()
+        .with_time(Duration::from_secs(30))
+        .with_interval(Duration::from_secs(10))
+        .with_retries(3);
+    let _ = SockRef::from(&tcp).set_tcp_keepalive(&keepalive);
+
+    let (tls, presented) = timeout_at(deadline, halo_tls::connect(tcp, host, &[b"http/1.1"]))
+        .await
+        .map_err(|_| PiKvmError::Timeout)??;
+    let info = CertInfo::parse(presented.leaf.as_ref(), host)?;
+    if expect.is_some_and(|accepted| accepted != info.sha256) {
+        return Err(PiKvmError::CertChanged);
+    }
+    Ok((tls, info, presented))
+}
+
+/// Whether this device authorizes the server for `host`: SAN identity and
+/// successful platform verification. The OS gets `SYSTEM_TRUST_LIMIT`; no answer
+/// is false. A CA-authorized renewal may supersede a previous manual pin.
+pub fn check_system_trust(
+    presented: &Presented,
+    host: &str,
+) -> impl std::future::Future<Output = bool> + Send + 'static {
+    let leaf = presented.leaf.clone();
+    let chain = presented.chain.clone();
+    let host = host.to_owned();
+    within(SYSTEM_TRUST_LIMIT, move || {
+        system_trust_for_host(&leaf, &chain, &host, Vec::new())
+    })
+}
diff --git a/crates/proto-pikvm/tests/client.rs b/crates/proto-pikvm/tests/client.rs
new file mode 100644
index 0000000..456df39
--- /dev/null
+++ b/crates/proto-pikvm/tests/client.rs
@@ -0,0 +1,297 @@
+//! The API client and both WebSockets against the in-process fake kvmd.
+
+use std::time::Duration;
+
+use halo_pikvm_testserver::{Clip, HidEvent, Script, TestKvmd, PASSWORD, USER};
+use halo_proto_pikvm::control::{self, Button, ControlIn};
+use halo_proto_pikvm::socket::{open_control, open_media, MediaEvent};
+use halo_proto_pikvm::{tls, AuthToken, Kvm, PiKvmError};
+use tokio::time::timeout;
+
+const WAIT: Duration = Duration::from_secs(5);
+
+fn kvm(server: &TestKvmd) -> Kvm {
+    Kvm::new("127.0.0.1", server.port(), server.certificate_fingerprint()).with_timeout(WAIT)
+}
+
+async fn signed_in(server: &TestKvmd) -> (Kvm, AuthToken) {
+    let kvm = kvm(server);
+    let token = kvm.login(USER, PASSWORD).await.unwrap();
+    (kvm, token)
+}
+
+/// An Annex-B SPS NAL unit (type 7) starts a key frame's data.
+fn has_sps(data: &[u8]) -> bool {
+    data.windows(5)
+        .any(|w| w[..4] == [0, 0, 0, 1] && w[4] & 0x1f == 7)
+        || data
+            .windows(4)
+            .any(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == 7)
+}
+
+#[tokio::test]
+async fn open_reports_the_certificate_and_checks_the_expected_one() {
+    let server = TestKvmd::start(Script::default()).await;
+    let (_tls, info) = tls::open("127.0.0.1", server.port(), WAIT, None)
+        .await
+        .unwrap();
+    assert_eq!(info.sha256, server.certificate_fingerprint());
+    // The handshake never asks the OS.
+    assert!(!info.trusted_by_system);
+    let other = "00:11:22";
+    let err = tls::open("127.0.0.1", server.port(), WAIT, Some(other))
+        .await
+        .err();
+    assert_eq!(err, Some(PiKvmError::CertChanged));
+    let accepted = server.certificate_fingerprint();
+    assert!(tls::open("127.0.0.1", server.port(), WAIT, Some(&accepted))
+        .await
+        .is_ok());
+}
+
+#[tokio::test]
+async fn a_rotated_certificate_is_refused() {
+    let server = TestKvmd::start(Script::default()).await;
+    let kvm = kvm(&server);
+    assert!(kvm.login(USER, PASSWORD).await.is_ok());
+    server.rotate_cert();
+    assert_eq!(
+        kvm.login(USER, PASSWORD).await.err(),
+        Some(PiKvmError::CertChanged)
+    );
+}
+
+#[tokio::test]
+async fn login_gives_a_token_and_is_recorded() {
+    let server = TestKvmd::start(Script::default()).await;
+    let kvm = kvm(&server);
+    let token = kvm.login(USER, PASSWORD).await.unwrap();
+    assert!(!token.as_str().is_empty());
+    assert_eq!(
+        kvm.login(USER, "wrong").await.err(),
+        Some(PiKvmError::BadCredentials)
+    );
+    let logins = server.logins();
+    assert_eq!(logins.len(), 2);
+    assert!(logins[0].ok && logins[0].user == USER);
+    assert!(!logins[1].ok);
+}
+
+#[tokio::test]
+async fn logout_ends_the_session() {
+    let server = TestKvmd::start(Script::default()).await;
+    let (kvm, token) = signed_in(&server).await;
+    kvm.print(&token, "x").await.unwrap();
+    kvm.logout(&token).await.unwrap();
+    assert_eq!(server.logouts(), 1);
+    assert_eq!(
+        kvm.print(&token, "y").await.err(),
+        Some(PiKvmError::BadCredentials)
+    );
+}
+
+#[tokio::test]
+async fn print_sends_normalized_text() {
+    let server = TestKvmd::start(Script::default()).await;
+    let (kvm, token) = signed_in(&server).await;
+    kvm.print(&token, "a\r\nb").await.unwrap();
+    assert_eq!(server.printed(), vec!["a\nb".to_string()]);
+}
+
+#[tokio::test]
+async fn an_expired_token_is_refused_everywhere() {
+    let server = TestKvmd::start(Script::default()).await;
+    let (kvm, token) = signed_in(&server).await;
+    server.expire_tokens();
+    assert_eq!(
+        kvm.print(&token, "x").await.err(),
+        Some(PiKvmError::BadCredentials)
+    );
+    assert_eq!(
+        open_control(&kvm, &token).await.err(),
+        Some(PiKvmError::BadCredentials)
+    );
+    assert_eq!(
+        open_media(&kvm, &token).await.err(),
+        Some(PiKvmError::BadCredentials)
+    );
+}
+
+#[tokio::test]
+async fn debug_never_shows_the_token() {
+    let server = TestKvmd::start(Script::default()).await;
+    let (kvm, token) = signed_in(&server).await;
+    assert!(!format!("{kvm:?}").contains(token.as_str()));
+    assert!(!format!("{token:?}").contains(token.as_str()));
+}
+
+#[tokio::test]
+async fn control_reports_the_signal_and_answers_pings() {
+    let server = TestKvmd::start(Script::default()).await;
+    let (kvm, token) = signed_in(&server).await;
+    let (mut tx, mut rx) = open_control(&kvm, &token).await.unwrap();
+    assert_eq!(
+        timeout(WAIT, rx.next()).await.unwrap().unwrap(),
+        ControlIn::Streamer { online: Some(true) }
+    );
+    tx.send(control::PING.to_vec()).await.unwrap();
+    assert_eq!(
+        timeout(WAIT, rx.next()).await.unwrap().unwrap(),
+        ControlIn::Pong
+    );
+    server.set_signal(false);
+    assert_eq!(
+        timeout(WAIT, rx.next()).await.unwrap().unwrap(),
+        ControlIn::Streamer {
+            online: Some(false)
+        }
+    );
+    tx.close().await;
+}
+
+#[tokio::test]
+async fn control_input_reaches_the_target_unchanged() {
+    let server = TestKvmd::start(Script::default()).await;
+    let (kvm, token) = signed_in(&server).await;
+    let (mut tx, mut rx) = open_control(&kvm, &token).await.unwrap();
+    tx.send(control::key("KeyA", true)).await.unwrap();
+    tx.send(control::key("KeyA", false)).await.unwrap();
+    tx.send(control::mouse_button(Button::Left, true))
+        .await
+        .unwrap();
+    tx.send(control::mouse_move(-100, 20000)).await.unwrap();
+    tx.send(control::wheel(-3, 4)).await.unwrap();
+    // A pong shows the server has read everything sent before the ping.
+    tx.send(control::PING.to_vec()).await.unwrap();
+    while rx.next().await.unwrap() != ControlIn::Pong {}
+    assert_eq!(
+        server.hid_events(),
+        vec![
+            HidEvent::Key {
+                name: "KeyA".into(),
+                down: true
+            },
+            HidEvent::Key {
+                name: "KeyA".into(),
+                down: false
+            },
+            HidEvent::Button {
+                name: "left".into(),
+                down: true
+            },
+            HidEvent::Move { x: -100, y: 20000 },
+            HidEvent::Wheel { dx: -3, dy: 4 },
+        ]
+    );
+}
+
+#[tokio::test]
+async fn dropped_connections_end_the_control_socket() {
+    let server = TestKvmd::start(Script::default()).await;
+    let (kvm, token) = signed_in(&server).await;
+    let (_tx, mut rx) = open_control(&kvm, &token).await.unwrap();
+    rx.next().await.unwrap();
+    server.drop_connections();
+    assert_eq!(
+        timeout(WAIT, rx.next()).await.unwrap().err(),
+        Some(PiKvmError::Closed)
+    );
+}
+
+#[tokio::test]
+async fn media_offers_h264_and_starts_with_a_key_frame() {
+    let server = TestKvmd::start(Script::default()).await;
+    let (kvm, token) = signed_in(&server).await;
+    let (info, mut tx, mut rx) = open_media(&kvm, &token).await.unwrap();
+    assert!(info.h264);
+    assert_eq!(info.profile_level_id.as_deref(), Some("42E01F"));
+    let MediaEvent::Video(first) = timeout(WAIT, rx.next()).await.unwrap().unwrap() else {
+        panic!("expected video");
+    };
+    assert!(first.key);
+    assert!(has_sps(&first.data));
+    for _ in 0..5 {
+        let event = timeout(WAIT, rx.next()).await.unwrap().unwrap();
+        assert!(matches!(event, MediaEvent::Video(_)));
+    }
+    tx.close().await;
+}
+
+#[tokio::test]
+async fn media_keyframe_requests_and_pings_are_answered() {
+    let server = TestKvmd::start(Script::default()).await;
+    let (kvm, token) = signed_in(&server).await;
+    let (_info, mut tx, mut rx) = open_media(&kvm, &token).await.unwrap();
+    tx.request_keyframe().await.unwrap();
+    tx.ping().await.unwrap();
+    loop {
+        if timeout(WAIT, rx.next()).await.unwrap().unwrap() == MediaEvent::Pong {
+            break;
+        }
+    }
+    // The pong comes after both requests; opening asked for the first.
+    assert_eq!(server.keyframe_requests(), 2);
+}
+
+#[tokio::test]
+async fn a_jpeg_only_kvm_is_no_h264() {
+    let server = TestKvmd::start(Script {
+        h264: false,
+        ..Script::default()
+    })
+    .await;
+    let (kvm, token) = signed_in(&server).await;
+    assert_eq!(
+        open_media(&kvm, &token).await.err(),
+        Some(PiKvmError::NoH264)
+    );
+}
+
+#[tokio::test]
+async fn dropped_connections_end_the_media_socket() {
+    let server = TestKvmd::start(Script::default()).await;
+    let (kvm, token) = signed_in(&server).await;
+    let (_info, _tx, mut rx) = open_media(&kvm, &token).await.unwrap();
+    rx.next().await.unwrap();
+    server.drop_connections();
+    let end = loop {
+        match timeout(WAIT, rx.next()).await.unwrap() {
+            Ok(_) => continue,
+            Err(e) => break e,
+        }
+    };
+    assert_eq!(end, PiKvmError::Closed);
+}
+
+#[tokio::test]
+async fn next_is_cancel_safe() {
+    let unit = |n: u8| {
+        let mut au = vec![0, 0, 0, 1, 0x65];
+        au.extend(std::iter::repeat_n(n, 200_000));
+        au
+    };
+    let server = TestKvmd::start(Script {
+        clip: Clip::Custom((0..8).map(unit).collect()),
+        fps: 20,
+        ..Script::default()
+    })
+    .await;
+    let (kvm, token) = signed_in(&server).await;
+    let (_info, _tx, mut rx) = open_media(&kvm, &token).await.unwrap();
+    let mut frames = 0;
+    let mut cancelled = 0;
+    while frames < 6 {
+        match timeout(Duration::from_millis(1), rx.next()).await {
+            Err(_) => cancelled += 1,
+            Ok(Ok(MediaEvent::Video(frame))) => {
+                // Whole, never a torn or repeated piece.
+                assert_eq!(frame.data.len(), 5 + 200_000);
+                assert!(frame.data[5..].iter().all(|b| *b == frame.data[5]));
+                frames += 1;
+            }
+            Ok(other) => panic!("unexpected {other:?}"),
+        }
+        assert!(cancelled < 5_000, "no frame arrived");
+    }
+    assert!(cancelled > 0, "the test never cancelled a read");
+}
````

- [ ] **Step 2: Run the gate.** Run the per-task gate (Global Constraints), and check `cargo tree -p halo-proto-pikvm -e normal -i aws-lc-sys` finds nothing.

Expected: everything passes; `cargo test --workspace --locked` reports 912 passing tests in total and none failing.

- [ ] **Step 3: Commit.** Delete `task-5.diff`, then:

```bash
git add Cargo.lock crates/proto-pikvm/Cargo.toml crates/proto-pikvm/src/api.rs crates/proto-pikvm/src/lib.rs crates/proto-pikvm/src/socket.rs crates/proto-pikvm/src/tls.rs crates/proto-pikvm/tests/client.rs
git commit -m "feat(pikvm): sign in, paste and kvmd's two WebSockets" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 6: Model, store, sync and inspector — the GL.iNet / PiKVM endpoint


**Files:**
- Modify: `crates/core-model/src/{lib.rs,node.rs,protocol.rs,resolve.rs}`, `crates/core-store/src/{apply.rs,repository.rs}`, `crates/core-sync/src/clocks.rs`, `crates/core-sync/tests/model_rules.rs`, `crates/ffi/src/{graphical.rs,inspector.rs,tree.rs}`

**Interfaces:**
- **Produces** (`core-model`): `Protocol::PiKvm` (serde `pikvm`, port 443); `PiKvmSettings { view_only: Inheritable<bool>, scaling: Inheritable<Scaling> }`; `ProtocolSettings::PiKvm` (tag `pikvm`); `Defaults.pikvm` (`#[serde(default)]`); `EffectiveSettings::PiKvm(EffectivePiKvm { view_only: Resolved<bool>, scaling: Resolved<Scaling> })`; `PIKVM_SCHEMA_VERSION = 5`, `SCHEMA_VERSION = 5`; `node_schema` returns the highest schema a node needs.
- **Produces** (`ffi`): `ProtocolTag::PiKvm` (Swift `.piKvm`); inspector title "GL.iNet / PiKVM" with `pikvm.view_only` and `pikvm.scaling`, and a sixth folder link, "GL.iNet / PiKVM defaults". `open_graphical` refuses PiKVM with `HaloError::invalid("GL.iNet / PiKVM sessions aren't available yet.")` until Task 8.

Spec §5. A computer with a PiKVM endpoint, or a folder with non-default PiKVM defaults, is stamped 5, so apps that read up to 4 keep it untouched. The PiKVM fields merge one by one, like VNC's. The Swift app doesn't compile against this FFI until Task 8 (a new `ProtocolTag` case); the Rust workspace does.

- [ ] **Step 1: Apply the change.** Save this diff to `task-6.diff` and run `git apply task-6.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/crates/core-model/src/lib.rs b/crates/core-model/src/lib.rs
index 1c3b2f9..20fca6b 100644
--- a/crates/core-model/src/lib.rs
+++ b/crates/core-model/src/lib.rs
@@ -12,9 +12,11 @@ pub mod trust;
 
 /// The highest record schema this build reads. 1: the bare record JSON.
 /// 2: `{"r": record, "c": clocks}` (iCloud sync). 3: a computer holding a
-/// Proxmox endpoint, which older apps can't decode. 4: an API token credential. All four are read.
+/// Proxmox endpoint, which older apps can't decode. 4: an API token credential.
+/// 5: a computer holding a GL.iNet / PiKVM endpoint, or a folder with non-default
+/// PiKVM defaults. All five are read.
 /// Rows above this are kept untouched, never opened.
-pub const SCHEMA_VERSION: u32 = 4;
+pub const SCHEMA_VERSION: u32 = 5;
 
 /// The schema of every row that needs nothing newer than the sync format.
 pub const BASE_SCHEMA_VERSION: u32 = 2;
@@ -26,6 +28,10 @@ pub const PROXMOX_SCHEMA_VERSION: u32 = 3;
 /// API token credentials must be skipped by readers that only know passwords and keys.
 pub const API_TOKEN_SCHEMA_VERSION: u32 = 4;
 
+/// The schema of a computer with a GL.iNet / PiKVM endpoint, and of a folder
+/// whose PiKVM defaults are set.
+pub const PIKVM_SCHEMA_VERSION: u32 = 5;
+
 pub use credential::{Credential, CredentialSecret};
 pub use inherit::{CredRef, Inheritable, Origin, Resolved};
 pub use node::{node_schema, Endpoint, Folder, Host, Node, NodeKind};
diff --git a/crates/core-model/src/node.rs b/crates/core-model/src/node.rs
index 483c94b..eb4fc8e 100644
--- a/crates/core-model/src/node.rs
+++ b/crates/core-model/src/node.rs
@@ -26,8 +26,9 @@ pub struct Node {
     pub kind: NodeKind,
 }
 
-/// The record schema a node needs. 3 for a computer with a Proxmox endpoint,
-/// and for a folder whose Proxmox defaults are set; otherwise 2.
+/// The record schema a node needs. 5 for a computer with a GL.iNet / PiKVM
+/// endpoint, and for a folder whose PiKVM defaults are set; 3 likewise for
+/// Proxmox; otherwise 2. A node needing several takes the highest.
 ///
 /// A folder with Proxmox defaults needs 3 because an older app doesn't know
 /// the `proxmox` key in `Defaults`: it drops the key when it re-saves the
@@ -36,19 +37,28 @@ pub struct Node {
 /// also show an unreadable folder's children at the top level, so the
 /// folder is kept out of their reach rather than read without its defaults.
 /// A folder whose Proxmox defaults are empty stays at 2, as it always was.
+/// The same reasoning gives PiKVM defaults, and the `pikvm` key, schema 5.
 pub fn node_schema(node: &Node) -> u32 {
     match &node.kind {
-        NodeKind::Host(h)
-            if h.endpoints
-                .values()
-                .any(|e| matches!(e.settings, ProtocolSettings::Proxmox(_))) =>
-        {
-            crate::PROXMOX_SCHEMA_VERSION
+        NodeKind::Host(h) => h
+            .endpoints
+            .values()
+            .map(|e| match e.settings {
+                ProtocolSettings::PiKvm(_) => crate::PIKVM_SCHEMA_VERSION,
+                ProtocolSettings::Proxmox(_) => crate::PROXMOX_SCHEMA_VERSION,
+                _ => crate::BASE_SCHEMA_VERSION,
+            })
+            .fold(crate::BASE_SCHEMA_VERSION, u32::max),
+        NodeKind::Folder(f) => {
+            let mut schema = crate::BASE_SCHEMA_VERSION;
+            if f.defaults.proxmox != ProtocolDefaults::default() {
+                schema = schema.max(crate::PROXMOX_SCHEMA_VERSION);
+            }
+            if f.defaults.pikvm != ProtocolDefaults::default() {
+                schema = schema.max(crate::PIKVM_SCHEMA_VERSION);
+            }
+            schema
         }
-        NodeKind::Folder(f) if f.defaults.proxmox != ProtocolDefaults::default() => {
-            crate::PROXMOX_SCHEMA_VERSION
-        }
-        _ => crate::BASE_SCHEMA_VERSION,
     }
 }
 
@@ -276,4 +286,35 @@ mod tests {
             )));
         assert_eq!(super::node_schema(&host), PROXMOX_SCHEMA_VERSION);
     }
+
+    #[test]
+    fn node_schema_follows_pikvm_endpoints_and_folder_pikvm_defaults() {
+        use crate::{BASE_SCHEMA_VERSION, PIKVM_SCHEMA_VERSION, PROXMOX_SCHEMA_VERSION};
+        let mut folder = Node::new_folder("Prod", None, "V");
+        folder.as_folder_mut().unwrap().defaults.pikvm.port = crate::Inheritable::Value(8443);
+        assert_eq!(super::node_schema(&folder), PIKVM_SCHEMA_VERSION);
+        // A folder with both takes the higher.
+        folder.as_folder_mut().unwrap().defaults.proxmox.port = crate::Inheritable::Value(8007);
+        assert_eq!(super::node_schema(&folder), PIKVM_SCHEMA_VERSION);
+        folder.as_folder_mut().unwrap().defaults.pikvm = ProtocolDefaults::default();
+        assert_eq!(super::node_schema(&folder), PROXMOX_SCHEMA_VERSION);
+
+        let mut host = Node::new_host("kvm", None, "V", "10.0.0.6");
+        host.as_host_mut()
+            .unwrap()
+            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Vnc)));
+        assert_eq!(super::node_schema(&host), BASE_SCHEMA_VERSION);
+        host.as_host_mut()
+            .unwrap()
+            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
+                Protocol::Proxmox,
+            )));
+        assert_eq!(super::node_schema(&host), PROXMOX_SCHEMA_VERSION);
+        host.as_host_mut()
+            .unwrap()
+            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
+                Protocol::PiKvm,
+            )));
+        assert_eq!(super::node_schema(&host), PIKVM_SCHEMA_VERSION);
+    }
 }
diff --git a/crates/core-model/src/protocol.rs b/crates/core-model/src/protocol.rs
index 7ceea51..232c414 100644
--- a/crates/core-model/src/protocol.rs
+++ b/crates/core-model/src/protocol.rs
@@ -10,6 +10,9 @@ pub enum Protocol {
     Vnc,
     ScreenSharing,
     Proxmox,
+    /// A GL.iNet or PiKVM KVM. Stored as `pikvm`: `snake_case` alone would give `pi_kvm`.
+    #[serde(rename = "pikvm")]
+    PiKvm,
 }
 
 impl Protocol {
@@ -19,6 +22,7 @@ impl Protocol {
             Protocol::Ssh => 22,
             Protocol::Vnc | Protocol::ScreenSharing => 5900,
             Protocol::Proxmox => 8006,
+            Protocol::PiKvm => 443,
         }
     }
 }
@@ -184,6 +188,14 @@ pub struct ProxmoxSettings {
     pub console: VncSettings,
 }
 
+/// A GL.iNet / PiKVM endpoint's display settings. kvmd has no quality, clipboard
+/// or resize controls, so only these two are kept, inherited as VNC's are.
+#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
+pub struct PiKvmSettings {
+    pub view_only: Inheritable<bool>,
+    pub scaling: Inheritable<Scaling>,
+}
+
 /// An endpoint's own settings. The variant decides the endpoint's protocol.
 #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
 #[serde(tag = "protocol", rename_all = "snake_case")]
@@ -193,6 +205,8 @@ pub enum ProtocolSettings {
     Vnc(VncSettings),
     ScreenSharing(ScreenSharingSettings),
     Proxmox(ProxmoxSettings),
+    #[serde(rename = "pikvm")]
+    PiKvm(PiKvmSettings),
 }
 
 impl ProtocolSettings {
@@ -205,6 +219,7 @@ impl ProtocolSettings {
                 ProtocolSettings::ScreenSharing(ScreenSharingSettings::default())
             }
             Protocol::Proxmox => ProtocolSettings::Proxmox(ProxmoxSettings::default()),
+            Protocol::PiKvm => ProtocolSettings::PiKvm(PiKvmSettings::default()),
         }
     }
 
@@ -215,6 +230,7 @@ impl ProtocolSettings {
             ProtocolSettings::Vnc(_) => Protocol::Vnc,
             ProtocolSettings::ScreenSharing(_) => Protocol::ScreenSharing,
             ProtocolSettings::Proxmox(_) => Protocol::Proxmox,
+            ProtocolSettings::PiKvm(_) => Protocol::PiKvm,
         }
     }
 }
@@ -239,6 +255,9 @@ pub struct Defaults {
     /// Added after v1 records were written, so it defaults when missing.
     #[serde(default)]
     pub proxmox: ProtocolDefaults<VncSettings>,
+    /// Added with schema 5, so it defaults when missing.
+    #[serde(default)]
+    pub pikvm: ProtocolDefaults<PiKvmSettings>,
 }
 
 impl Defaults {
@@ -249,6 +268,7 @@ impl Defaults {
             Protocol::Vnc => self.vnc.credential,
             Protocol::ScreenSharing => self.screen_sharing.credential,
             Protocol::Proxmox => self.proxmox.credential,
+            Protocol::PiKvm => self.pikvm.credential,
         }
     }
 
@@ -259,6 +279,7 @@ impl Defaults {
             Protocol::Vnc => &self.vnc.port,
             Protocol::ScreenSharing => &self.screen_sharing.port,
             Protocol::Proxmox => &self.proxmox.port,
+            Protocol::PiKvm => &self.pikvm.port,
         }
     }
 }
@@ -325,6 +346,33 @@ mod tests {
         }
     }
 
+    #[test]
+    fn a_pikvm_endpoint_round_trips_under_the_pikvm_key() {
+        let s = ProtocolSettings::PiKvm(PiKvmSettings {
+            view_only: Inheritable::Value(true),
+            scaling: Inheritable::Value(Scaling::ActualSize),
+        });
+        let json = serde_json::to_string(&s).unwrap();
+        assert!(json.contains(r#""protocol":"pikvm""#));
+        assert_eq!(serde_json::from_str::<ProtocolSettings>(&json).unwrap(), s);
+        assert_eq!(
+            serde_json::to_string(&Protocol::PiKvm).unwrap(),
+            r#""pikvm""#
+        );
+        assert_eq!(
+            serde_json::from_str::<Protocol>(r#""pikvm""#).unwrap(),
+            Protocol::PiKvm
+        );
+    }
+
+    #[test]
+    fn defaults_written_before_pikvm_still_load() {
+        let mut v = serde_json::to_value(Defaults::default()).unwrap();
+        v.as_object_mut().unwrap().remove("pikvm").unwrap();
+        let d = serde_json::from_value::<Defaults>(v).unwrap();
+        assert_eq!(d.pikvm, ProtocolDefaults::default());
+    }
+
     #[test]
     fn default_ports() {
         assert_eq!(Protocol::Rdp.default_port(), 3389);
@@ -332,6 +380,7 @@ mod tests {
         assert_eq!(Protocol::Vnc.default_port(), 5900);
         assert_eq!(Protocol::ScreenSharing.default_port(), 5900);
         assert_eq!(Protocol::Proxmox.default_port(), 8006);
+        assert_eq!(Protocol::PiKvm.default_port(), 443);
     }
 
     #[test]
@@ -342,6 +391,7 @@ mod tests {
             Protocol::Vnc,
             Protocol::ScreenSharing,
             Protocol::Proxmox,
+            Protocol::PiKvm,
         ] {
             assert_eq!(ProtocolSettings::new_default(p).protocol(), p);
         }
diff --git a/crates/core-model/src/resolve.rs b/crates/core-model/src/resolve.rs
index d90ab4b..5b8b582 100644
--- a/crates/core-model/src/resolve.rs
+++ b/crates/core-model/src/resolve.rs
@@ -3,8 +3,8 @@ use uuid::Uuid;
 use crate::inherit::{CredRef, Inheritable, Origin, Resolved};
 use crate::node::{Endpoint, Host};
 use crate::protocol::{
-    ArdAuthMode, AudioMode, ColorDepth, Defaults, DpiScale, PhoneResolution, Protocol,
-    ProtocolSettings, ProxmoxGuest, ProxmoxSettings, RdpSettings, Resolution, Scaling,
+    ArdAuthMode, AudioMode, ColorDepth, Defaults, DpiScale, PhoneResolution, PiKvmSettings,
+    Protocol, ProtocolSettings, ProxmoxGuest, ProxmoxSettings, RdpSettings, Resolution, Scaling,
     ScreenSharingSettings, SshSettings, VncQuality, VncSettings,
 };
 use crate::tree::{Tree, TreeError};
@@ -28,6 +28,7 @@ pub enum EffectiveSettings {
     Vnc(EffectiveVnc),
     ScreenSharing(EffectiveScreenSharing),
     Proxmox(EffectiveProxmox),
+    PiKvm(EffectivePiKvm),
 }
 
 #[derive(Debug, Clone, PartialEq, Eq)]
@@ -69,6 +70,12 @@ pub struct EffectiveProxmox {
     pub console: EffectiveVnc,
 }
 
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct EffectivePiKvm {
+    pub view_only: Resolved<bool>,
+    pub scaling: Resolved<Scaling>,
+}
+
 #[derive(Debug, Clone, PartialEq, Eq)]
 pub struct EffectiveScreenSharing {
     pub auth_mode: Resolved<ArdAuthMode>,
@@ -257,6 +264,19 @@ fn resolve_proxmox(own: &ProxmoxSettings, folders: &[(Origin, &Defaults)]) -> Ef
     }
 }
 
+fn resolve_pikvm(own: &PiKvmSettings, folders: &[(Origin, &Defaults)]) -> EffectivePiKvm {
+    let layers: Vec<(Origin, &PiKvmSettings)> = std::iter::once((Origin::Own, own))
+        .chain(folders.iter().map(|(o, d)| (*o, &d.pikvm.settings)))
+        .collect();
+    EffectivePiKvm {
+        view_only: first_set(layers.iter().map(|(o, s)| (*o, &s.view_only)), false),
+        scaling: first_set(
+            layers.iter().map(|(o, s)| (*o, &s.scaling)),
+            Scaling::SmartSizing,
+        ),
+    }
+}
+
 fn resolve_vnc_layers<'a>(
     own: &'a VncSettings,
     folders: impl Iterator<Item = (Origin, &'a VncSettings)>,
@@ -341,6 +361,7 @@ impl Tree {
             ProtocolSettings::Proxmox(s) => {
                 EffectiveSettings::Proxmox(resolve_proxmox(s, &folders))
             }
+            ProtocolSettings::PiKvm(s) => EffectiveSettings::PiKvm(resolve_pikvm(s, &folders)),
         }
     }
 
@@ -946,6 +967,80 @@ mod tests {
         );
     }
 
+    #[test]
+    fn pikvm_inherits_view_only_scaling_credential_and_port() {
+        let mut fx = fixture();
+        let token = Uuid::new_v4();
+        let d = &mut fx
+            .tree
+            .get_mut(fx.prod)
+            .unwrap()
+            .as_folder_mut()
+            .unwrap()
+            .defaults;
+        d.pikvm.credential = CredRef::Saved(token);
+        d.pikvm.port = Inheritable::Value(8443);
+        d.pikvm.settings.view_only = Inheritable::Value(true);
+        d.pikvm.settings.scaling = Inheritable::Value(Scaling::ActualSize);
+        // VNC defaults on the same folder must not leak into PiKVM.
+        d.vnc.settings.view_only = Inheritable::Value(false);
+
+        let mut host = Node::new_host("kvm", Some(fx.prod), "k", "10.0.0.6");
+        let ep =
+            host.as_host_mut()
+                .unwrap()
+                .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
+                    Protocol::PiKvm,
+                )));
+        let host_id = host.id;
+        fx.tree.upsert(host);
+
+        let e = fx.tree.resolve(host_id, ep).unwrap();
+        assert_eq!(e.protocol, Protocol::PiKvm);
+        assert_eq!(e.port.value, 8443);
+        assert_eq!(e.credential.value, CredRef::Saved(token));
+        let EffectiveSettings::PiKvm(p) = e.settings else {
+            panic!("not pikvm")
+        };
+        assert!(p.view_only.value);
+        assert_eq!(p.view_only.origin, Origin::Folder(fx.prod));
+        assert_eq!(p.scaling.value, Scaling::ActualSize);
+
+        // The endpoint's own value beats the folder's.
+        let host = fx.tree.get_mut(host_id).unwrap().as_host_mut().unwrap();
+        let ProtocolSettings::PiKvm(s) = &mut host.endpoints.get_mut(&ep).unwrap().settings else {
+            panic!("not pikvm")
+        };
+        s.view_only = Inheritable::Value(false);
+        let e = fx.tree.resolve(host_id, ep).unwrap();
+        let EffectiveSettings::PiKvm(p) = e.settings else {
+            panic!("not pikvm")
+        };
+        assert!(!p.view_only.value);
+        assert_eq!(p.view_only.origin, Origin::Own);
+    }
+
+    #[test]
+    fn pikvm_falls_back_to_the_built_in_defaults() {
+        let mut fx = fixture();
+        let mut host = Node::new_host("kvm", Some(fx.prod), "k", "10.0.0.6");
+        let ep =
+            host.as_host_mut()
+                .unwrap()
+                .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
+                    Protocol::PiKvm,
+                )));
+        let host_id = host.id;
+        fx.tree.upsert(host);
+        let e = fx.tree.resolve(host_id, ep).unwrap();
+        assert_eq!(e.port.value, 443);
+        let EffectiveSettings::PiKvm(p) = e.settings else {
+            panic!("not pikvm")
+        };
+        assert!(!p.view_only.value);
+        assert_eq!(p.scaling.value, Scaling::SmartSizing);
+    }
+
     #[test]
     fn proxmox_inherits_console_settings_credential_and_port_but_not_the_guest() {
         use crate::protocol::{GuestKind, ProxmoxGuest, ProxmoxSettings};
diff --git a/crates/core-store/src/apply.rs b/crates/core-store/src/apply.rs
index 45c2021..593bf80 100644
--- a/crates/core-store/src/apply.rs
+++ b/crates/core-store/src/apply.rs
@@ -1004,6 +1004,58 @@ mod tests {
         );
     }
 
+    #[test]
+    fn a_schema_5_pikvm_host_syncs_between_devices_and_merges() {
+        use halo_core_model::{Endpoint, ProtocolSettings};
+        let key = VaultKey::generate();
+        let (mut mac, mut phone) = (device(&key), device(&key));
+        let mut host = Node::new_host("kvm", None, "V", "10.0.0.6");
+        host.as_host_mut()
+            .unwrap()
+            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
+                Protocol::PiKvm,
+            )));
+        mac.save_node(&host, 1_000).unwrap();
+        assert_eq!(mac.store().get(host.id).unwrap().unwrap().schema, 5);
+        assert_eq!(
+            phone
+                .merge_remote(&sent(&mac, host.id, b"t1"), 2_000)
+                .unwrap(),
+            Merged::Changed
+        );
+        assert_eq!(node(&mut phone, host.id), host);
+
+        // Both edit: one sets view-only, the other the name; both survive.
+        let mut a = host.clone();
+        for ep in a.as_host_mut().unwrap().endpoints.values_mut() {
+            if let ProtocolSettings::PiKvm(s) = &mut ep.settings {
+                s.view_only = halo_core_model::Inheritable::Value(true);
+            }
+        }
+        mac.save_node(&a, 3_000).unwrap();
+        let mut b = host.clone();
+        b.name = "kvm-b".into();
+        phone.save_node(&b, 3_500).unwrap();
+        phone
+            .merge_remote(&sent(&mac, host.id, b"t2"), 4_000)
+            .unwrap();
+        assert_eq!(phone.store().get(host.id).unwrap().unwrap().schema, 5);
+        let merged = node(&mut phone, host.id);
+        assert_eq!(merged.name, "kvm-b");
+        let ProtocolSettings::PiKvm(s) = &merged
+            .as_host()
+            .unwrap()
+            .endpoints
+            .values()
+            .next()
+            .unwrap()
+            .settings
+        else {
+            panic!("not pikvm")
+        };
+        assert_eq!(s.view_only, halo_core_model::Inheritable::Value(true));
+    }
+
     #[test]
     fn a_newer_schema_copy_keeps_an_unpushed_local_edit_in_quarantine() {
         let key = VaultKey::generate();
diff --git a/crates/core-store/src/repository.rs b/crates/core-store/src/repository.rs
index faeaef2..6df685d 100644
--- a/crates/core-store/src/repository.rs
+++ b/crates/core-store/src/repository.rs
@@ -767,6 +767,70 @@ mod tests {
         assert_eq!(schema(&r, pve.id), halo_core_model::PROXMOX_SCHEMA_VERSION);
     }
 
+    #[test]
+    fn a_pikvm_host_and_a_folder_with_pikvm_defaults_are_stamped_schema_5() {
+        let mut r = repo();
+        let vnc = host_with(Protocol::Vnc);
+        let pve = host_with(Protocol::Proxmox);
+        let kvm = host_with(Protocol::PiKvm);
+        let mut both = host_with(Protocol::Proxmox);
+        both.as_host_mut()
+            .unwrap()
+            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
+                Protocol::PiKvm,
+            )));
+        let mut folder = Node::new_folder("Prod", None, "V");
+        folder.as_folder_mut().unwrap().defaults.pikvm.port =
+            halo_core_model::Inheritable::Value(8443);
+        for n in [&vnc, &pve, &kvm, &both, &folder] {
+            r.save_node(n, 1).unwrap();
+        }
+        let schema = |r: &Repository, id| r.store().get(id).unwrap().unwrap().schema;
+        assert_eq!(schema(&r, vnc.id), 2);
+        assert_eq!(schema(&r, pve.id), 3, "Proxmox is unchanged");
+        assert_eq!(schema(&r, kvm.id), halo_core_model::PIKVM_SCHEMA_VERSION);
+        assert_eq!(schema(&r, kvm.id), 5);
+        assert_eq!(schema(&r, both.id), 5, "the highest an endpoint needs");
+        assert_eq!(schema(&r, folder.id), 5);
+    }
+
+    #[test]
+    fn a_pikvm_row_round_trips_and_is_above_what_an_app_reading_4_opens() {
+        let mut r = repo();
+        let host = host_with(Protocol::PiKvm);
+        r.save_node(&host, 1).unwrap();
+        let loaded = r.load_tree(2).unwrap();
+        assert_eq!(loaded.newer_schema, 0);
+        assert_eq!(loaded.tree.get(host.id), Some(&host));
+        let row = r.store().get(host.id).unwrap().unwrap();
+        // An app whose SCHEMA_VERSION is 4 takes the `row.schema > SCHEMA_VERSION`
+        // branch: the row is kept untouched and never opened.
+        assert!(row.schema > halo_core_model::API_TOKEN_SCHEMA_VERSION);
+        // The schema is in the AAD.
+        let mut forged = row;
+        forged.schema = 4;
+        assert!(matches!(
+            r.payload(&forged),
+            Err(RepoError::Vault(VaultError::Decrypt))
+        ));
+    }
+
+    #[test]
+    fn an_api_token_credential_stays_at_schema_4() {
+        let mut r = repo();
+        let c = Credential {
+            id: Uuid::new_v4(),
+            name: "t".into(),
+            username: "root@pam!halo".into(),
+            domain: None,
+            secret: halo_core_model::CredentialSecret::ApiToken {
+                secret: halo_core_model::SecretText::new("s"),
+            },
+        };
+        r.save_credential(&c, 1).unwrap();
+        assert_eq!(r.store().get(c.id).unwrap().unwrap().schema, 4);
+    }
+
     #[test]
     fn a_folder_with_only_vnc_defaults_stays_at_schema_2() {
         let mut r = repo();
diff --git a/crates/core-sync/src/clocks.rs b/crates/core-sync/src/clocks.rs
index 64583db..f99e587 100644
--- a/crates/core-sync/src/clocks.rs
+++ b/crates/core-sync/src/clocks.rs
@@ -295,6 +295,35 @@ mod tests {
         assert_eq!(c["/kind/endpoints/e1/settings/guest"], at(2));
     }
 
+    #[test]
+    fn pikvm_settings_merge_field_by_field() {
+        let ep = |view_only: &str, scaling: &str| {
+            json!({"kind": {"type": "host", "endpoints": {"e1": {"settings": {
+                "protocol": "pikvm",
+                "view_only": {"mode": view_only},
+                "scaling": {"mode": scaling}
+            }}}}})
+        };
+        let mut c = Clocks::new();
+        let old = ep("inherit", "inherit");
+        stamp(&NODE_RULES, None, &old, &mut c, at(1));
+        assert_eq!(c["/kind/endpoints/e1/settings/view_only"], at(1));
+        assert_eq!(c["/kind/endpoints/e1/settings/scaling"], at(1));
+        stamp(
+            &NODE_RULES,
+            Some(&old),
+            &ep("value", "inherit"),
+            &mut c,
+            at(2),
+        );
+        assert_eq!(c["/kind/endpoints/e1/settings/view_only"], at(2));
+        assert_eq!(
+            c["/kind/endpoints/e1/settings/scaling"],
+            at(1),
+            "the untouched field keeps its clock"
+        );
+    }
+
     #[test]
     fn inheritable_values_and_secrets_are_one_unit() {
         let old = json!({"port": {"mode": "inherit"}});
diff --git a/crates/core-sync/tests/model_rules.rs b/crates/core-sync/tests/model_rules.rs
index 4696adf..126782b 100644
--- a/crates/core-sync/tests/model_rules.rs
+++ b/crates/core-sync/tests/model_rules.rs
@@ -54,6 +54,7 @@ fn hosts_with_every_protocol_and_folders_follow_the_rules() {
         Protocol::Vnc,
         Protocol::ScreenSharing,
         Protocol::Proxmox,
+        Protocol::PiKvm,
     ] {
         host.as_host_mut()
             .unwrap()
diff --git a/crates/ffi/src/graphical.rs b/crates/ffi/src/graphical.rs
index db8232d..9a73d49 100644
--- a/crates/ffi/src/graphical.rs
+++ b/crates/ffi/src/graphical.rs
@@ -373,6 +373,12 @@ impl HaloCore {
                     resolve_proxmox(tree, creds, host, endpoint)?;
                     return Ok((host, Protocol::Proxmox));
                 }
+                // Until the PiKVM driver is wired in.
+                EffectiveSettings::PiKvm(_) => {
+                    return Err(HaloError::invalid(
+                        "GL.iNet / PiKVM sessions aren't available yet.",
+                    ));
+                }
                 _ => {}
             }
             let (_, protocol) = resolve_target(tree, creds, host, endpoint)?;
@@ -505,6 +511,22 @@ mod tests {
         }
     }
 
+    #[test]
+    fn open_graphical_refuses_pikvm_until_its_driver_exists() {
+        let (_d, core) = unlocked_test_core();
+        let (_, kvm) = add_host(&core, 443, Protocol::PiKvm, None);
+        let err = core
+            .clone()
+            .open_graphical(kvm.to_string(), view())
+            .err()
+            .unwrap();
+        assert_eq!(err.kind(), ErrorKind::Invalid);
+        assert_eq!(
+            err.to_string(),
+            "GL.iNet / PiKVM sessions aren't available yet."
+        );
+    }
+
     #[test]
     fn open_graphical_refuses_other_protocols() {
         let (_d, core) = unlocked_test_core();
diff --git a/crates/ffi/src/inspector.rs b/crates/ffi/src/inspector.rs
index 0b40ed4..9007ec4 100644
--- a/crates/ffi/src/inspector.rs
+++ b/crates/ffi/src/inspector.rs
@@ -1,11 +1,11 @@
 use std::collections::BTreeMap;
 
 use halo_core_model::{
-    ArdAuthMode, AudioMode, ColorDepth, CredRef, Credential, Defaults, DpiScale, EffectiveProxmox,
-    EffectiveRdp, EffectiveScreenSharing, EffectiveSettings, EffectiveSsh, EffectiveVnc, GuestKind,
-    Inheritable, Node, NodeKind, Origin, PhoneResolution, Protocol, ProtocolSettings, ProxmoxGuest,
-    ProxmoxSettings, RdpSettings, Resolution, Resolved, Scaling, ScreenSharingSettings,
-    SshSettings, Tree, VncQuality, VncSettings,
+    ArdAuthMode, AudioMode, ColorDepth, CredRef, Credential, Defaults, DpiScale, EffectivePiKvm,
+    EffectiveProxmox, EffectiveRdp, EffectiveScreenSharing, EffectiveSettings, EffectiveSsh,
+    EffectiveVnc, GuestKind, Inheritable, Node, NodeKind, Origin, PhoneResolution, PiKvmSettings,
+    Protocol, ProtocolSettings, ProxmoxGuest, ProxmoxSettings, RdpSettings, Resolution, Resolved,
+    Scaling, ScreenSharingSettings, SshSettings, Tree, VncQuality, VncSettings,
 };
 use uuid::Uuid;
 
@@ -620,6 +620,14 @@ fn proxmox_fields() -> Fields<ProxmoxSettings, EffectiveProxmox> {
     ]
 }
 
+/// A GL.iNet / PiKVM's display settings: the two VNC's kvmd honours.
+fn pikvm_fields() -> Fields<PiKvmSettings, EffectivePiKvm> {
+    vec![
+        field!("pikvm.view_only", "View only", FieldKind::Toggle, any, PiKvmSettings, EffectivePiKvm, view_only; view_only),
+        field!("pikvm.scaling", "Scaling", choice_kind(scaling_options()), any, PiKvmSettings, EffectivePiKvm, scaling; scaling),
+    ]
+}
+
 fn screen_sharing_fields() -> Fields<ScreenSharingSettings, EffectiveScreenSharing> {
     vec![
         field!("screen_sharing.auth_mode", "Sign in with", choice_kind(ard_options()), any, ScreenSharingSettings, EffectiveScreenSharing, auth_mode; auth_mode),
@@ -648,6 +656,9 @@ fn protocol_fields(
         (ProtocolSettings::Proxmox(s), EffectiveSettings::Proxmox(e)) => {
             models(proxmox_fields(), s, e, tree)
         }
+        (ProtocolSettings::PiKvm(s), EffectiveSettings::PiKvm(e)) => {
+            models(pikvm_fields(), s, e, tree)
+        }
         _ => Vec::new(),
     }
 }
@@ -675,6 +686,7 @@ fn set_protocol_field(
         ProtocolSettings::Vnc(s) => set_in(vnc_fields(), s, key, input),
         ProtocolSettings::ScreenSharing(s) => set_in(screen_sharing_fields(), s, key, input),
         ProtocolSettings::Proxmox(s) => set_in(proxmox_fields(), s, key, input),
+        ProtocolSettings::PiKvm(s) => set_in(pikvm_fields(), s, key, input),
     }
 }
 
@@ -685,6 +697,7 @@ fn protocol_title(p: Protocol) -> &'static str {
         Protocol::Vnc => "VNC",
         Protocol::ScreenSharing => "Screen Sharing",
         Protocol::Proxmox => "Proxmox Console",
+        Protocol::PiKvm => "GL.iNet / PiKVM",
     }
 }
 
@@ -701,6 +714,7 @@ fn folder_settings(d: &Defaults, p: Protocol) -> ProtocolSettings {
             guest: None,
             console: d.proxmox.settings.clone(),
         }),
+        Protocol::PiKvm => ProtocolSettings::PiKvm(d.pikvm.settings.clone()),
     }
 }
 
@@ -711,6 +725,7 @@ fn store_folder_settings(d: &mut Defaults, s: ProtocolSettings) {
         ProtocolSettings::Vnc(s) => d.vnc.settings = s,
         ProtocolSettings::ScreenSharing(s) => d.screen_sharing.settings = s,
         ProtocolSettings::Proxmox(s) => d.proxmox.settings = s.console,
+        ProtocolSettings::PiKvm(s) => d.pikvm.settings = s,
     }
 }
 
@@ -721,6 +736,7 @@ fn folder_port_mut(d: &mut Defaults, p: Protocol) -> &mut Inheritable<u16> {
         Protocol::Vnc => &mut d.vnc.port,
         Protocol::ScreenSharing => &mut d.screen_sharing.port,
         Protocol::Proxmox => &mut d.proxmox.port,
+        Protocol::PiKvm => &mut d.pikvm.port,
     }
 }
 
@@ -731,6 +747,7 @@ fn folder_credential_mut(d: &mut Defaults, p: Protocol) -> &mut CredRef {
         Protocol::Vnc => &mut d.vnc.credential,
         Protocol::ScreenSharing => &mut d.screen_sharing.credential,
         Protocol::Proxmox => &mut d.proxmox.credential,
+        Protocol::PiKvm => &mut d.pikvm.credential,
     }
 }
 
@@ -895,6 +912,7 @@ fn node_model(
                 Protocol::Vnc,
                 Protocol::ScreenSharing,
                 Protocol::Proxmox,
+                Protocol::PiKvm,
             ] {
                 links.push(InspectorLink {
                     title: format!("{} defaults", protocol_title(p)),
@@ -1753,7 +1771,7 @@ mod tests {
                 id: f.folder.clone(),
             })
             .unwrap();
-        assert_eq!(folder.links.len(), 5, "one link per protocol's defaults");
+        assert_eq!(folder.links.len(), 6, "one link per protocol's defaults");
     }
 
     fn proxmox_host(f: &Fx) -> (String, Target) {
@@ -1859,6 +1877,105 @@ mod tests {
         assert!(!field(&m, "proxmox.clipboard").overridden);
     }
 
+    fn pikvm_host(f: &Fx) -> Target {
+        let host =
+            f.c.create_host(
+                Some(f.folder.clone()),
+                "kvm".into(),
+                "10.0.0.6".into(),
+                vec![ProtocolTag::PiKvm],
+                Position::End,
+            )
+            .unwrap();
+        let ep =
+            f.c.children(Some(f.folder.clone()))
+                .unwrap()
+                .iter()
+                .find(|r| r.id == host)
+                .unwrap()
+                .endpoints[0]
+                .id
+                .clone();
+        Target::Endpoint { host, endpoint: ep }
+    }
+
+    #[test]
+    fn a_pikvm_endpoint_shows_port_443_and_its_two_settings() {
+        let f = fx();
+        let target = pikvm_host(&f);
+        let m = f.c.inspector(target.clone()).unwrap();
+        assert!(m.title.ends_with("GL.iNet / PiKVM"));
+        assert_eq!(field(&m, "port").value, FieldValue::Integer { value: 443 });
+        assert_eq!(field(&m, "port").origin, OriginModel::BuiltIn);
+        let keys: Vec<&str> = m
+            .sections
+            .iter()
+            .flat_map(|s| &s.fields)
+            .map(|x| x.key.as_str())
+            .filter(|k| k.starts_with("pikvm."))
+            .collect();
+        assert_eq!(keys, ["pikvm.view_only", "pikvm.scaling"]);
+        assert_eq!(
+            field(&m, "pikvm.view_only").value,
+            FieldValue::Bool { value: false }
+        );
+
+        f.c.set_field(
+            target.clone(),
+            "pikvm.view_only".into(),
+            FieldInput::Set {
+                value: FieldValue::Bool { value: true },
+            },
+        )
+        .unwrap();
+        let m = f.c.inspector(target.clone()).unwrap();
+        assert_eq!(
+            field(&m, "pikvm.view_only").value,
+            FieldValue::Bool { value: true }
+        );
+        assert!(field(&m, "pikvm.view_only").overridden);
+        assert_eq!(
+            kind(f.c.set_field(target, "vnc.view_only".into(), FieldInput::Inherit)),
+            ErrorKind::Invalid,
+            "VNC's keys don't apply to a PiKVM endpoint"
+        );
+    }
+
+    #[test]
+    fn folder_defaults_for_pikvm_hand_down_port_and_settings() {
+        let f = fx();
+        let target = pikvm_host(&f);
+        let fp = Target::FolderProtocol {
+            id: f.folder.clone(),
+            protocol: ProtocolTag::PiKvm,
+        };
+        let m = f.c.inspector(fp.clone()).unwrap();
+        assert!(m.title.ends_with("GL.iNet / PiKVM defaults"));
+        f.c.set_field(
+            fp.clone(),
+            "port".into(),
+            FieldInput::Set {
+                value: FieldValue::Integer { value: 8443 },
+            },
+        )
+        .unwrap();
+        f.c.set_field(
+            fp,
+            "pikvm.view_only".into(),
+            FieldInput::Set {
+                value: FieldValue::Bool { value: true },
+            },
+        )
+        .unwrap();
+        let m = f.c.inspector(target).unwrap();
+        assert_eq!(field(&m, "port").value, FieldValue::Integer { value: 8443 });
+        assert_eq!(
+            field(&m, "pikvm.view_only").value,
+            FieldValue::Bool { value: true }
+        );
+        assert!(!field(&m, "pikvm.view_only").overridden);
+    }
+
     #[test]
     fn the_proxmox_guest_is_set_cleared_and_never_inherited() {
         let f = fx();
diff --git a/crates/ffi/src/tree.rs b/crates/ffi/src/tree.rs
index 1d1fec5..d24b1d3 100644
--- a/crates/ffi/src/tree.rs
+++ b/crates/ffi/src/tree.rs
@@ -20,6 +20,7 @@ pub enum ProtocolTag {
     Vnc,
     ScreenSharing,
     Proxmox,
+    PiKvm,
 }
 
 impl From<Protocol> for ProtocolTag {
@@ -30,6 +31,7 @@ impl From<Protocol> for ProtocolTag {
             Protocol::Vnc => Self::Vnc,
             Protocol::ScreenSharing => Self::ScreenSharing,
             Protocol::Proxmox => Self::Proxmox,
+            Protocol::PiKvm => Self::PiKvm,
         }
     }
 }
@@ -42,6 +44,7 @@ impl From<ProtocolTag> for Protocol {
             ProtocolTag::Vnc => Self::Vnc,
             ProtocolTag::ScreenSharing => Self::ScreenSharing,
             ProtocolTag::Proxmox => Self::Proxmox,
+            ProtocolTag::PiKvm => Self::PiKvm,
         }
     }
 }
````

- [ ] **Step 2: Run the gate.** Run the per-task gate (Global Constraints).

Expected: everything passes; `cargo test --workspace --locked` reports 925 passing tests in total and none failing.

- [ ] **Step 3: Commit.** Delete `task-6.diff`, then:

```bash
git add crates/core-model/src/lib.rs crates/core-model/src/node.rs crates/core-model/src/protocol.rs crates/core-model/src/resolve.rs crates/core-store/src/apply.rs crates/core-store/src/repository.rs crates/core-sync/src/clocks.rs crates/core-sync/tests/model_rules.rs crates/ffi/src/graphical.rs crates/ffi/src/inspector.rs crates/ffi/src/tree.rs
git commit -m "feat(model): the GL.iNet / PiKVM endpoint, schema 5 and its inspector" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 7: Session layer — `PiKvmDriver`


**Files:**
- Create: `crates/session/src/pikvm.rs`, `crates/session/src/trust.rs`, `crates/session/tests/pikvm.rs`
- Modify: `crates/session/Cargo.toml`, `crates/session/src/{lib.rs,events.rs,proxmox.rs}`, `crates/ffi/src/session.rs`, `Cargo.lock`

**Interfaces:**
- **Consumes:** Task 2's `platform_decoder`; Task 5's `Kvm`, `open_control`, `open_media`; Task 3's codecs; Task 4's `TestKvmd` in tests.
- **Produces** (`halo-session`):
  - `PiKvmCredential` (= `VncCredential`), `PiKvmTarget { host, port, view_only, credential, save }`, `trait PiKvmEnvironment { resolve, pinned_cert, pin_cert, save_typed }`.
  - `PiKvmLimits { silence: 15 s, ping: 5 s, connect: 15 s, queue: 4 }`, `DecoderFactory = fn() -> Box<dyn H264Decoder>`.
  - `PiKvmDriver::new(env, fb)`, `with_limits`, `with_decoder`; `PiKvmReader`, `PiKvmWriter`.
  - `SessionEvent::VideoSignal { online }`, mirrored in `ffi` as Swift `SessionEvent.videoSignal(online:)`.
  - `trust.rs`: `CertTrust::decide`, the certificate decision moved unchanged out of `ProxmoxDriver`, which now calls it.

Spec §6.1–§6.3.
- **Connecting:** trust, then sign in (saved credential, typed this session, or prompt; never a prompt on a reconnect), then the control socket, then the media socket. A reconnect tries the old token first and signs in again silently if it was refused.
- **Video:** the media task fills a drop-until-key-frame queue. A thread named `halo-pikvm-decoder` decodes into the framebuffer, announces `DesktopResized` for each connection's first picture and every size change, and asks for key frames at most every 500 ms. The thread ends when the queue closes: on `close`, on `Lost` or `Failed`, or when the reader and writer are both dropped.
- **Liveness:** 15 s with nothing on either socket, or either socket closing, is `Lost`.
- **Input:** view-only sends nothing. Pointer moves are throttled to 120 per second, and the last one is always sent. `Text` goes to a sequential print task.

- [ ] **Step 1: Apply the change.** Save this diff to `task-7.diff` and run `git apply task-7.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index a1a4262..fc3d33e 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1731,6 +1731,9 @@ version = "0.1.0"
 dependencies = [
  "halo-bounded-queue",
  "halo-framebuffer",
+ "halo-h264",
+ "halo-pikvm-testserver",
+ "halo-proto-pikvm",
  "halo-proto-proxmox",
  "halo-proto-rdp",
  "halo-proto-ssh",
diff --git a/crates/ffi/src/session.rs b/crates/ffi/src/session.rs
index b2b7cd1..96db997 100644
--- a/crates/ffi/src/session.rs
+++ b/crates/ffi/src/session.rs
@@ -215,6 +215,11 @@ pub enum SessionEvent {
         text: String,
     },
     Bell,
+    /// Whether the computer behind a KVM is sending video; the tab shows
+    /// "No video from the computer" while `online` is false.
+    VideoSignal {
+        online: bool,
+    },
 }
 
 /// The user's answer to a credential prompt. For a key passphrase, `username` is ignored.
@@ -450,6 +455,7 @@ impl From<hs::SessionEvent> for SessionEvent {
             },
             hs::SessionEvent::Clipboard { text } => Self::Clipboard { text },
             hs::SessionEvent::Bell => Self::Bell,
+            hs::SessionEvent::VideoSignal { online } => Self::VideoSignal { online },
         }
     }
 }
diff --git a/crates/session/Cargo.toml b/crates/session/Cargo.toml
index f2d1501..f5c6fa9 100644
--- a/crates/session/Cargo.toml
+++ b/crates/session/Cargo.toml
@@ -11,6 +11,8 @@ halo-proto-ssh.workspace = true
 halo-proto-vnc.workspace = true
 halo-proto-rdp.workspace = true
 halo-proto-proxmox.workspace = true
+halo-proto-pikvm.workspace = true
+halo-h264.workspace = true
 halo-framebuffer.workspace = true
 tokio.workspace = true
 thiserror.workspace = true
@@ -21,6 +23,7 @@ halo-ssh-testserver.workspace = true
 halo-vnc-testserver.workspace = true
 halo-rdp-testserver.workspace = true
 halo-proxmox-testserver.workspace = true
+halo-pikvm-testserver.workspace = true
 tokio = { workspace = true, features = ["test-util"] }
 
 [lints]
diff --git a/crates/session/src/events.rs b/crates/session/src/events.rs
index 868449e..0d676e8 100644
--- a/crates/session/src/events.rs
+++ b/crates/session/src/events.rs
@@ -265,6 +265,12 @@ pub enum SessionEvent {
         text: String,
     },
     Bell,
+    /// Whether the computer behind a KVM is sending video (GL.iNet / PiKVM). The
+    /// app shows "No video from the computer" over the last picture while `online`
+    /// is false.
+    VideoSignal {
+        online: bool,
+    },
     Closed(CloseReason),
     /// A non-fatal message for the user, shown as a banner. Never contains secrets.
     Notice {
diff --git a/crates/session/src/lib.rs b/crates/session/src/lib.rs
index 3cb1b36..56f2088 100644
--- a/crates/session/src/lib.rs
+++ b/crates/session/src/lib.rs
@@ -1,17 +1,19 @@
 //! Halo's session layer: one task per open connection, a pulled event stream
 //! for the UI, prompts, reconnects. Protocol-agnostic behind [`Driver`]; SSH
-//! VNC / Screen Sharing, RDP and Proxmox drivers.
+//! VNC / Screen Sharing, RDP, Proxmox and GL.iNet / PiKVM drivers.
 #![forbid(unsafe_code)]
 
 mod driver;
 mod events;
 mod machine;
 mod manager;
+mod pikvm;
 mod prompts;
 mod proxmox;
 mod queue;
 mod rdp;
 mod ssh;
+mod trust;
 mod vnc;
 
 pub use driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
@@ -22,6 +24,10 @@ pub use events::{
 };
 pub use machine::{BACKOFF_SECS, GIVE_UP_AFTER};
 pub use manager::{SessionHandle, SessionManager};
+pub use pikvm::{
+    DecoderFactory, PiKvmCredential, PiKvmDriver, PiKvmEnvironment, PiKvmLimits, PiKvmReader,
+    PiKvmTarget, PiKvmWriter,
+};
 pub use prompts::{CertificateRequest, CredentialRequest, Prompts, TrustRequest};
 pub use proxmox::{
     ApiToken, GuestKind, GuestRef, ProxmoxDriver, ProxmoxEnvironment, ProxmoxGuestTarget,
diff --git a/crates/session/src/pikvm.rs b/crates/session/src/pikvm.rs
new file mode 100644
index 0000000..ab3b75a
--- /dev/null
+++ b/crates/session/src/pikvm.rs
@@ -0,0 +1,1234 @@
+//! GL.iNet / PiKVM for the session layer (spec §6): the KVM's certificate is
+//! trusted first, then the web login signs in, and kvmd's two WebSockets carry
+//! the session. Input goes out on the control socket; H.264 comes in on the
+//! media socket, is decoded on its own thread and painted into the
+//! framebuffer. Pasted text is typed through the HTTP API.
+//!
+//! One connect starts these pieces, which end together with the session:
+//! a media task (reads frames, pings), a keep-alive task (pings the control
+//! socket), a print task (types text) and the decoder thread. The thread is
+//! never joined: it stops once the frame queue is closed, after at most the
+//! picture it is decoding, and then drops its decoder.
+
+use std::collections::VecDeque;
+use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
+use std::sync::{Arc, Condvar, Mutex, MutexGuard};
+use std::time::{Duration, Instant};
+
+use halo_framebuffer::{Framebuffer, Rect};
+use halo_h264::{DecodeError, DecodedFrame, H264Decoder};
+use halo_proto_pikvm::control::{self, Button, ControlIn};
+use halo_proto_pikvm::input::{key_name, remap, Wheel};
+use halo_proto_pikvm::socket::{
+    open_control, open_media, ControlReceiver, ControlSender, MediaEvent, MediaReceiver,
+    MediaSender, VideoFrame,
+};
+use halo_proto_pikvm::{tls, AuthToken, Kvm, PiKvmError};
+use halo_proto_rdp::CertInfo;
+use tokio::sync::{mpsc, watch};
+use tokio::task::{AbortHandle, JoinHandle};
+use tokio::time::MissedTickBehavior;
+
+use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
+use crate::events::{
+    CredentialPromptKind, InputEvent, MouseButton, NetworkKind, PromptReason, SessionEvent,
+    SessionState, TermSize,
+};
+use crate::prompts::CredentialRequest;
+use crate::rdp::PinnedCertInfo;
+use crate::ssh::{notice_text, EnvError, SaveOffer};
+use crate::trust::CertTrust;
+use crate::vnc::VncCredential;
+
+/// A user name and password for the KVM's web login: the same shape as a VNC
+/// credential, so that type is reused. Its `Debug` hides the password.
+pub type PiKvmCredential = VncCredential;
+
+/// Builds the decoder for one session. Tests pass a stand-in.
+pub type DecoderFactory = fn() -> Box<dyn H264Decoder>;
+
+/// A host and port: typed credentials and tokens belong to one server.
+type Server = (String, u16);
+
+/// At most this many pointer moves a second reach the KVM.
+const MOVE_INTERVAL: Duration = Duration::from_micros(8_334);
+
+/// At most one key frame request this often from the decoder.
+const KEYFRAME_SPACING: Duration = Duration::from_millis(500);
+
+/// Decode errors in a row before the decoder starts over.
+const ERRORS_BEFORE_RESET: u32 = 3;
+
+/// How long closing may take (sockets and sign-out) before the rest is dropped.
+const CLOSE_LIMIT: Duration = Duration::from_millis(1500);
+
+/// Pasted texts waiting to be typed; more are refused with a notice.
+const PRINT_BACKLOG: usize = 8;
+
+/// Everything one connect attempt needs, resolved from the vault.
+#[derive(Debug, Clone)]
+pub struct PiKvmTarget {
+    pub host: String,
+    pub port: u16,
+    /// No input or text is sent.
+    pub view_only: bool,
+    /// The saved web login, if any.
+    pub credential: Option<PiKvmCredential>,
+    pub save: SaveOffer,
+}
+
+/// The vault, as seen by a PiKVM session.
+pub trait PiKvmEnvironment: Send + Sync + 'static {
+    /// Re-read before every attempt, so edits apply on the next reconnect.
+    fn resolve(&self) -> Result<PiKvmTarget, EnvError>;
+    fn pinned_cert(&self, host: &str, port: u16) -> Result<Option<PinnedCertInfo>, EnvError>;
+    /// Pins `cert` for this server, replacing any pin.
+    fn pin_cert(&self, host: &str, port: u16, cert: &CertInfo) -> Result<(), EnvError>;
+    /// Called after a successful sign-in, only when the user chose "Save".
+    fn save_typed(&self, typed: &PiKvmCredential) -> Result<(), EnvError>;
+}
+
+/// How long the driver waits for things. The defaults are the spec's; tests
+/// shorten them.
+#[derive(Debug, Clone, Copy, PartialEq, Eq)]
+pub struct PiKvmLimits {
+    /// Without anything from either socket, the connection counts as lost.
+    pub silence: Duration,
+    /// Between keep-alive pings on each socket.
+    pub ping: Duration,
+    /// For each step of a connect (TLS, sign-in, upgrade) to finish.
+    pub connect: Duration,
+    /// Video frames waiting for the decoder before frames are dropped.
+    pub queue: usize,
+}
+
+impl Default for PiKvmLimits {
+    fn default() -> Self {
+        Self {
+            silence: Duration::from_secs(15),
+            ping: Duration::from_secs(5),
+            connect: Duration::from_secs(15),
+            queue: 4,
+        }
+    }
+}
+
+/// GL.iNet / PiKVM for the session layer. Owns the session's framebuffer,
+/// which reconnects keep, and remembers what the user typed, accepted and
+/// was signed in with so reconnects never ask again.
+pub struct PiKvmDriver<E: PiKvmEnvironment> {
+    env: Arc<E>,
+    fb: Arc<Framebuffer>,
+    limits: PiKvmLimits,
+    decoder: DecoderFactory,
+    /// What the user typed (never a saved credential, which is read afresh
+    /// for every attempt so edits apply).
+    typed: Option<(Server, PiKvmCredential)>,
+    /// The certificate accepted in this session, whatever the vault says.
+    certs: CertTrust,
+    /// The sign-in the last connect ended with; a reconnect tries it first.
+    token: Option<(Server, AuthToken)>,
+    /// Whether the computer was last said to send video, across connections.
+    signal: Arc<AtomicBool>,
+    cached: Option<PiKvmTarget>,
+}
+
+impl<E: PiKvmEnvironment> PiKvmDriver<E> {
+    pub fn new(env: Arc<E>, fb: Arc<Framebuffer>) -> Self {
+        Self {
+            env,
+            fb,
+            limits: PiKvmLimits::default(),
+            decoder: halo_h264::platform_decoder,
+            typed: None,
+            certs: CertTrust::default(),
+            token: None,
+            signal: Arc::new(AtomicBool::new(true)),
+            cached: None,
+        }
+    }
+
+    pub fn with_limits(mut self, limits: PiKvmLimits) -> Self {
+        self.limits = limits;
+        self
+    }
+
+    pub fn with_decoder(mut self, factory: DecoderFactory) -> Self {
+        self.decoder = factory;
+        self
+    }
+
+    /// Looks at the KVM's certificate and makes sure it is trusted, asking if
+    /// needed; returns its fingerprint, which every later call must present.
+    /// Nothing is sent and no connection is held while the user decides.
+    async fn trust(
+        &mut self,
+        ctx: &ConnectCtx<'_>,
+        target: &PiKvmTarget,
+    ) -> Result<String, ConnectError> {
+        let (tls, cert, presented) =
+            tls::open_presented(&target.host, target.port, self.limits.connect, None)
+                .await
+                .map_err(|e| from_kvm(&e))?;
+        drop(tls);
+        let (host, port) = (target.host.as_str(), target.port);
+        self.certs
+            .decide(
+                ctx,
+                (host, port),
+                &cert,
+                || self.env.pinned_cert(host, port),
+                || tls::check_system_trust(&presented, host),
+                |cert| self.env.pin_cert(host, port, cert),
+            )
+            .await?;
+        Ok(cert.sha256)
+    }
+
+    /// Signs in with the credential typed this session or saved, else asks.
+    /// A refused one is asked for again (never on a reconnect, which fails
+    /// instead); a typed one is remembered for the session and saved if the
+    /// user said so.
+    async fn sign_in(
+        &mut self,
+        ctx: &ConnectCtx<'_>,
+        target: &PiKvmTarget,
+        kvm: &Kvm,
+    ) -> Result<AuthToken, ConnectError> {
+        let server = server_of(target);
+        let mut next = self
+            .typed
+            .as_ref()
+            .filter(|(s, _)| *s == server)
+            .map(|(_, cred)| cred.clone())
+            .or_else(|| target.credential.clone());
+        let mut hint = target.credential.as_ref().map(|c| c.username.clone());
+        let mut reason = PromptReason::Missing;
+        let mut rejected = false;
+        loop {
+            let (cred, typed, save) = match next.take() {
+                Some(cred) => (cred, false, false),
+                // A reconnect never prompts.
+                None if ctx.reconnect => {
+                    return Err(ConnectError::AuthFailed(Some(
+                        if rejected {
+                            REFUSED
+                        } else {
+                            "There is no saved sign-in for this KVM."
+                        }
+                        .into(),
+                    )))
+                }
+                None => {
+                    let answer = ctx
+                        .prompts
+                        .credential(CredentialRequest {
+                            kind: CredentialPromptKind::UsernamePassword {
+                                username_hint: hint.take(),
+                            },
+                            reason,
+                            can_save: target.save.can_save,
+                            saving_replaces: target.save.replaces,
+                            message: None,
+                        })
+                        .await
+                        .ok_or(ConnectError::Cancelled)?;
+                    let cred = PiKvmCredential {
+                        username: answer.username,
+                        password: answer.secret,
+                    };
+                    (cred, true, answer.save && target.save.can_save)
+                }
+            };
+            match kvm.login(&cred.username, &cred.password).await {
+                Ok(token) => {
+                    if typed && save {
+                        if let Err(e) = self.env.save_typed(&cred) {
+                            ctx.events.push(SessionEvent::Notice {
+                                message: notice_text("save the password", &e),
+                            });
+                        }
+                    }
+                    if typed {
+                        self.typed = Some((server, cred));
+                    }
+                    return Ok(token);
+                }
+                Err(PiKvmError::BadCredentials) => {
+                    // What failed isn't tried again.
+                    self.typed = None;
+                    hint = Some(cred.username);
+                    reason = PromptReason::Rejected;
+                    rejected = true;
+                }
+                Err(e) => return Err(from_kvm(&e)),
+            }
+        }
+    }
+
+    /// Opens both WebSockets, with the token kept from the last attempt if
+    /// there is one. A token the KVM refuses is replaced by a new sign-in,
+    /// once; a second refusal fails the attempt.
+    async fn open_sockets(
+        &mut self,
+        ctx: &ConnectCtx<'_>,
+        target: &PiKvmTarget,
+        kvm: &Kvm,
+    ) -> Result<(AuthToken, Sockets), ConnectError> {
+        let server = server_of(target);
+        let mut token = self
+            .token
+            .take()
+            .filter(|(s, _)| *s == server)
+            .map(|(_, token)| token);
+        let mut signed_in_again = false;
+        loop {
+            let token_now = match token.take() {
+                Some(token) => token,
+                None => self.sign_in(ctx, target, kvm).await?,
+            };
+            match open_pair(kvm, &token_now).await {
+                Ok(sockets) => {
+                    self.token = Some((server, token_now.clone()));
+                    return Ok((token_now, sockets));
+                }
+                Err(PiKvmError::BadCredentials) if !signed_in_again => signed_in_again = true,
+                Err(PiKvmError::BadCredentials) => {
+                    return Err(ConnectError::AuthFailed(Some(REFUSED.into())))
+                }
+                Err(e) => return Err(from_kvm(&e)),
+            }
+        }
+    }
+}
+
+const REFUSED: &str = "The KVM refused the user name or password.";
+
+struct Sockets {
+    control: (ControlSender, ControlReceiver),
+    media: (MediaSender, MediaReceiver),
+}
+
+/// The control socket, then the media socket (spec §6.1).
+async fn open_pair(kvm: &Kvm, token: &AuthToken) -> Result<Sockets, PiKvmError> {
+    let control = open_control(kvm, token).await?;
+    let (_, media_tx, media_rx) = open_media(kvm, token).await?;
+    Ok(Sockets {
+        control,
+        media: (media_tx, media_rx),
+    })
+}
+
+fn server_of(target: &PiKvmTarget) -> Server {
+    (target.host.clone(), target.port)
+}
+
+fn from_kvm(e: &PiKvmError) -> ConnectError {
+    match e {
+        PiKvmError::Dns => ConnectError::Network(NetworkKind::Dns),
+        PiKvmError::Refused => ConnectError::Network(NetworkKind::Refused),
+        PiKvmError::Timeout => ConnectError::Network(NetworkKind::Timeout),
+        PiKvmError::Unreachable => ConnectError::Network(NetworkKind::Unreachable),
+        PiKvmError::Io(_) | PiKvmError::Closed => ConnectError::Network(NetworkKind::Lost),
+        PiKvmError::CertChanged => ConnectError::HostKeyChanged,
+        PiKvmError::BadCredentials => ConnectError::AuthFailed(Some(REFUSED.into())),
+        PiKvmError::NoH264 => ConnectError::Unsupported(e.to_string()),
+        PiKvmError::Protocol(_) | PiKvmError::Http { .. } => ConnectError::Internal(e.to_string()),
+    }
+}
+
+/// What a failed paste says, for a notice.
+fn print_failed(e: &PiKvmError) -> String {
+    let reason = match e {
+        PiKvmError::BadCredentials => "the KVM's sign-in expired".to_owned(),
+        e => e.to_string(),
+    };
+    format!("Halo couldn't type the text: {reason}.")
+}
+
+impl<E: PiKvmEnvironment> Driver for PiKvmDriver<E> {
+    type Reader = PiKvmReader;
+    type Writer = PiKvmWriter;
+
+    async fn connect(
+        &mut self,
+        ctx: ConnectCtx<'_>,
+    ) -> Result<(PiKvmReader, PiKvmWriter), ConnectError> {
+        let target = match self.env.resolve() {
+            Ok(target) => {
+                self.cached = Some(target.clone());
+                target
+            }
+            Err(e) => match &self.cached {
+                Some(target) => target.clone(),
+                None => return Err(ConnectError::Internal(e.to_string())),
+            },
+        };
+        let sha256 = self.trust(&ctx, &target).await?;
+        if !ctx.reconnect {
+            ctx.events
+                .push(SessionEvent::State(SessionState::Authenticating));
+        }
+        let kvm =
+            Kvm::new(target.host.clone(), target.port, sha256).with_timeout(self.limits.connect);
+        let (token, sockets) = self.open_sockets(&ctx, &target, &kvm).await?;
+        self.start(sockets, kvm, token, target.view_only)
+    }
+}
+
+/// What ended a connection, as the reader reports it.
+#[derive(Debug, Clone)]
+enum End {
+    /// The connection dropped or went quiet: reconnect.
+    Lost,
+    /// A reconnect won't fix it.
+    Failed(ConnectError),
+}
+
+/// The first reason a connection ended wins.
+#[derive(Clone)]
+struct Ends(Arc<watch::Sender<Option<End>>>);
+
+impl Ends {
+    fn set(&self, end: End) {
+        self.0.send_if_modified(|current| {
+            let first = current.is_none();
+            if first {
+                *current = Some(end);
+            }
+            first
+        });
+    }
+
+    /// A socket's error: dropped connections are retried, the rest end the session.
+    fn error(&self, e: &PiKvmError) {
+        let e = from_kvm(e);
+        self.set(if e.is_retryable() {
+            End::Lost
+        } else {
+            End::Failed(e)
+        });
+    }
+}
+
+/// When either socket last delivered anything.
+struct Seen {
+    base: Instant,
+    last_ms: AtomicU64,
+}
+
+impl Seen {
+    fn new() -> Arc<Self> {
+        Arc::new(Self {
+            base: Instant::now(),
+            last_ms: AtomicU64::new(0),
+        })
+    }
+
+    fn touch(&self) {
+        let ms = self.base.elapsed().as_millis() as u64;
+        self.last_ms.fetch_max(ms, Ordering::Relaxed);
+    }
+
+    fn idle(&self) -> Duration {
+        let last = Duration::from_millis(self.last_ms.load(Ordering::Relaxed));
+        self.base.elapsed().saturating_sub(last)
+    }
+}
+
+/// Whether a frame was kept.
+#[derive(Debug, PartialEq, Eq)]
+enum Admit {
+    Queued,
+    /// Dropped: the queue is waiting for a key frame that was already asked for.
+    Dropped,
+    /// Dropped because the queue is full; a key frame must be asked for.
+    NeedKey,
+}
+
+struct FrameQueue {
+    frames: VecDeque<VideoFrame>,
+    /// Frames are dropped until a key frame arrives.
+    waiting_for_key: bool,
+    closed: bool,
+}
+
+/// Video frames from the media task to the decoder thread: a small FIFO that
+/// never blocks its producer. When it fills, frames are dropped until the
+/// next key frame, which replaces whatever was waiting.
+struct Frames {
+    queue: Mutex<FrameQueue>,
+    ready: Condvar,
+    capacity: usize,
+}
+
+impl Frames {
+    fn new(capacity: usize) -> Arc<Self> {
+        Arc::new(Self {
+            queue: Mutex::new(FrameQueue {
+                frames: VecDeque::new(),
+                waiting_for_key: false,
+                closed: false,
+            }),
+            ready: Condvar::new(),
+            capacity: capacity.max(1),
+        })
+    }
+
+    fn lock(&self) -> MutexGuard<'_, FrameQueue> {
+        self.queue.lock().unwrap_or_else(|e| e.into_inner())
+    }
+
+    fn admit(&self, frame: VideoFrame) -> Admit {
+        let mut q = self.lock();
+        if q.closed {
+            return Admit::Dropped;
+        }
+        if q.waiting_for_key {
+            if !frame.key {
+                return Admit::Dropped;
+            }
+            q.frames.clear();
+            q.waiting_for_key = false;
+        } else if q.frames.len() >= self.capacity {
+            if !frame.key {
+                q.waiting_for_key = true;
+                return Admit::NeedKey;
+            }
+            // A key frame makes everything waiting stale.
+            q.frames.clear();
+        }
+        q.frames.push_back(frame);
+        drop(q);
+        self.ready.notify_one();
+        Admit::Queued
+    }
+
+    /// The next frame, waiting for one; `None` once the queue is closed.
+    fn pop(&self) -> Option<VideoFrame> {
+        let mut q = self.lock();
+        loop {
+            if q.closed {
+                return None;
+            }
+            if let Some(frame) = q.frames.pop_front() {
+                return Some(frame);
+            }
+            q = self.ready.wait(q).unwrap_or_else(|e| e.into_inner());
+        }
+    }
+
+    /// After a decode error: forgets frames up to the next key frame, which
+    /// may already be waiting; otherwise drops what arrives until one does.
+    fn skip_to_key(&self) {
+        let mut q = self.lock();
+        while q.frames.front().is_some_and(|f| !f.key) {
+            q.frames.pop_front();
+        }
+        q.waiting_for_key = q.frames.is_empty();
+    }
+
+    /// Waits up to `limit`, or until the queue is closed.
+    fn pause(&self, limit: Duration) {
+        let q = self.lock();
+        let _ = self.ready.wait_timeout_while(q, limit, |q| !q.closed);
+    }
+
+    fn close(&self) {
+        let mut q = self.lock();
+        q.closed = true;
+        q.frames.clear();
+        drop(q);
+        self.ready.notify_all();
+    }
+}
+
+/// What ends together when the connection does. Shared by the reader and the
+/// writer; the last one to go takes everything down.
+struct Link {
+    frames: Arc<Frames>,
+    /// Asks the media task to close its socket politely.
+    stop: watch::Sender<bool>,
+    media: Mutex<Option<JoinHandle<()>>>,
+    tasks: Mutex<Vec<AbortHandle>>,
+}
+
+impl Link {
+    fn track(&self, task: AbortHandle) {
+        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
+        tasks.retain(|t| !t.is_finished());
+        tasks.push(task);
+    }
+
+    /// Ends the decoder thread (it stops once its picture is done) and every
+    /// task, dropping their sockets.
+    fn finish(&self) {
+        self.frames.close();
+        for task in self
+            .tasks
+            .lock()
+            .unwrap_or_else(|e| e.into_inner())
+            .drain(..)
+        {
+            task.abort();
+        }
+        if let Some(media) = self.media.lock().unwrap_or_else(|e| e.into_inner()).take() {
+            media.abort();
+        }
+    }
+}
+
+impl Drop for Link {
+    fn drop(&mut self) {
+        self.finish();
+    }
+}
+
+impl<E: PiKvmEnvironment> PiKvmDriver<E> {
+    /// Starts the tasks and the decoder thread over the open sockets.
+    fn start(
+        &self,
+        sockets: Sockets,
+        kvm: Kvm,
+        token: AuthToken,
+        view_only: bool,
+    ) -> Result<(PiKvmReader, PiKvmWriter), ConnectError> {
+        let limits = self.limits;
+        let (control_tx, control_rx) = sockets.control;
+        let (media_tx, media_rx) = sockets.media;
+        let frames = Frames::new(limits.queue);
+        let (stop, stopped) = watch::channel(false);
+        let (end_tx, end_rx) = watch::channel(None);
+        let ends = Ends(Arc::new(end_tx));
+        let (size_tx, size_rx) = watch::channel(None);
+        let (notes_tx, notes_rx) = mpsc::channel(PRINT_BACKLOG * 2);
+        let (keys_tx, keys_rx) = mpsc::channel(1);
+        let seen = Seen::new();
+        seen.touch();
+        let link = Arc::new(Link {
+            frames: frames.clone(),
+            stop,
+            media: Mutex::new(None),
+            tasks: Mutex::new(Vec::new()),
+        });
+
+        let decoder = DecoderThread {
+            frames: frames.clone(),
+            fb: self.fb.clone(),
+            decoder: self.decoder,
+            sizes: size_tx,
+            keys: keys_tx,
+            ends: ends.clone(),
+        };
+        std::thread::Builder::new()
+            .name("halo-pikvm-decoder".into())
+            .spawn(move || decoder.run())
+            .map_err(|e| ConnectError::Internal(format!("Couldn't start the decoder: {e}")))?;
+
+        let media = tokio::spawn(media_task(MediaTask {
+            tx: media_tx,
+            rx: media_rx,
+            frames,
+            keys: keys_rx,
+            stopped,
+            ping: limits.ping,
+            seen: seen.clone(),
+            ends: ends.clone(),
+        }));
+        *link.media.lock().unwrap_or_else(|e| e.into_inner()) = Some(media);
+
+        let shared = Arc::new(Shared {
+            control: tokio::sync::Mutex::new(control_tx),
+            pointer: Mutex::new(Pointer::default()),
+        });
+        let keepalive = tokio::spawn(keepalive_task(shared.clone(), limits.ping, ends.clone()));
+        link.track(keepalive.abort_handle());
+
+        let (prints, jobs) = mpsc::channel(PRINT_BACKLOG);
+        let print = tokio::spawn(print_task(
+            jobs,
+            kvm.clone(),
+            token.clone(),
+            notes_tx.clone(),
+        ));
+        link.track(print.abort_handle());
+
+        Ok((
+            PiKvmReader {
+                control: control_rx,
+                notes: notes_rx,
+                sizes: size_rx,
+                end: end_rx,
+                seen,
+                silence: limits.silence,
+                signal: self.signal.clone(),
+                link: link.clone(),
+            },
+            PiKvmWriter {
+                shared,
+                kvm,
+                token,
+                prints,
+                notes: notes_tx,
+                fb: self.fb.clone(),
+                wheel: Wheel::default(),
+                view_only,
+                link,
+            },
+        ))
+    }
+}
+
+struct MediaTask {
+    tx: MediaSender,
+    rx: MediaReceiver,
+    frames: Arc<Frames>,
+    keys: mpsc::Receiver<()>,
+    stopped: watch::Receiver<bool>,
+    ping: Duration,
+    seen: Arc<Seen>,
+    ends: Ends,
+}
+
+/// Reads the media socket into the frame queue, pings it, and asks for key
+/// frames: when the queue overflows and when the decoder wants one.
+async fn media_task(mut t: MediaTask) {
+    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + t.ping, t.ping);
+    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
+    loop {
+        let sent = tokio::select! {
+            event = t.rx.next() => match event {
+                Ok(MediaEvent::Video(frame)) => {
+                    t.seen.touch();
+                    match t.frames.admit(frame) {
+                        Admit::NeedKey => t.tx.request_keyframe().await,
+                        Admit::Queued | Admit::Dropped => Ok(()),
+                    }
+                }
+                Ok(MediaEvent::Pong) => {
+                    t.seen.touch();
+                    Ok(())
+                }
+                Err(e) => Err(e),
+            },
+            _ = ticker.tick() => t.tx.ping().await,
+            Some(()) = t.keys.recv() => t.tx.request_keyframe().await,
+            _ = t.stopped.changed() => {
+                t.tx.close().await;
+                return;
+            }
+        };
+        if let Err(e) = sent {
+            t.ends.error(&e);
+            return;
+        }
+    }
+}
+
+/// Pings the control socket, which answers with a pong.
+async fn keepalive_task(shared: Arc<Shared>, every: Duration, ends: Ends) {
+    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
+    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
+    loop {
+        ticker.tick().await;
+        let sent = shared
+            .control
+            .lock()
+            .await
+            .send(control::PING.to_vec())
+            .await;
+        if let Err(e) = sent {
+            ends.error(&e);
+            return;
+        }
+    }
+}
+
+/// Types pasted texts one after the other; a failure becomes a notice.
+async fn print_task(
+    mut jobs: mpsc::Receiver<String>,
+    kvm: Kvm,
+    token: AuthToken,
+    notes: mpsc::Sender<String>,
+) {
+    while let Some(text) = jobs.recv().await {
+        if let Err(e) = kvm.print(&token, &text).await {
+            let _ = notes.try_send(print_failed(&e));
+        }
+    }
+}
+
+/// The decoder thread's inputs.
+struct DecoderThread {
+    frames: Arc<Frames>,
+    fb: Arc<Framebuffer>,
+    decoder: DecoderFactory,
+    /// The newest picture size, announced for the first picture and every change.
+    sizes: watch::Sender<Option<(u32, u32)>>,
+    keys: mpsc::Sender<()>,
+    ends: Ends,
+}
+
+/// Paints a picture into the framebuffer, resizing it first if the size
+/// changed. Returns whether it was resized; `None` when the size doesn't fit.
+fn paint(fb: &Framebuffer, picture: &DecodedFrame<'_>) -> Option<bool> {
+    let size = (picture.width, picture.height);
+    let resized = fb.size() != size;
+    if resized && !fb.try_resize(size.0, size.1) {
+        return None;
+    }
+    let rect = Rect::new(0, 0, picture.width, picture.height);
+    fb.write(|px| px.put_bgrx_from(rect, picture.bgra, picture.stride));
+    Some(resized)
+}
+
+impl DecoderThread {
+    fn run(self) {
+        let mut decoder = (self.decoder)();
+        let mut errors = 0u32;
+        let mut announced = false;
+        let mut last_request: Option<Instant> = None;
+        while let Some(frame) = self.frames.pop() {
+            let mut painted = None;
+            let result = decoder.decode(&frame.data, &mut |picture| {
+                painted = Some((paint(&self.fb, &picture), (picture.width, picture.height)));
+            });
+            match painted {
+                Some((None, _)) => {
+                    self.ends.set(End::Failed(ConnectError::Unsupported(
+                        "This KVM's picture is too large for this device.".into(),
+                    )));
+                    return;
+                }
+                Some((Some(resized), size)) if resized || !announced => {
+                    announced = true;
+                    self.sizes.send_replace(Some(size));
+                }
+                _ => {}
+            }
+            match result {
+                Ok(_) => errors = 0,
+                Err(DecodeError::Unsupported(_)) => {
+                    self.ends.set(End::Failed(ConnectError::Unsupported(
+                        "This device can't decode the KVM's video.".into(),
+                    )));
+                    return;
+                }
+                Err(DecodeError::SessionLost) => {
+                    errors = 0;
+                    decoder.reset();
+                    self.frames.skip_to_key();
+                    self.ask_for_key(&mut last_request);
+                }
+                Err(DecodeError::NeedKeyframe | DecodeError::Corrupt(_)) => {
+                    errors += 1;
+                    if errors >= ERRORS_BEFORE_RESET {
+                        errors = 0;
+                        decoder.reset();
+                    }
+                    self.frames.skip_to_key();
+                    self.ask_for_key(&mut last_request);
+                }
+            }
+        }
+    }
+
+    /// Asks the media task for a key frame, at most once every
+    /// [`KEYFRAME_SPACING`]: a request that comes too soon waits its turn
+    /// (frames are dropped meanwhile) rather than being lost.
+    fn ask_for_key(&self, last: &mut Option<Instant>) {
+        if let Some(at) = last {
+            if let Some(wait) = KEYFRAME_SPACING.checked_sub(at.elapsed()) {
+                self.frames.pause(wait);
+            }
+        }
+        let _ = self.keys.try_send(());
+        *last = Some(Instant::now());
+    }
+}
+
+pub struct PiKvmReader {
+    control: ControlReceiver,
+    /// Pasted text that couldn't be typed.
+    notes: mpsc::Receiver<String>,
+    sizes: watch::Receiver<Option<(u32, u32)>>,
+    end: watch::Receiver<Option<End>>,
+    seen: Arc<Seen>,
+    silence: Duration,
+    signal: Arc<AtomicBool>,
+    link: Arc<Link>,
+}
+
+impl PiKvmReader {
+    /// The connection is over: everything stops now.
+    fn over(&self, event: ReadEvent) -> ReadEvent {
+        self.link.finish();
+        event
+    }
+}
+
+impl Reader for PiKvmReader {
+    async fn next(&mut self) -> ReadEvent {
+        loop {
+            let wait = self.silence.saturating_sub(self.seen.idle());
+            tokio::select! {
+                biased;
+                Ok(()) = self.end.changed() => {
+                    let end = self.end.borrow_and_update().clone();
+                    match end {
+                        Some(End::Lost) => return self.over(ReadEvent::Lost),
+                        Some(End::Failed(e)) => return self.over(ReadEvent::Failed(e)),
+                        None => {}
+                    }
+                }
+                Ok(()) = self.sizes.changed() => {
+                    let size = *self.sizes.borrow_and_update();
+                    if let Some((width, height)) = size {
+                        return ReadEvent::Event(SessionEvent::DesktopResized { width, height });
+                    }
+                }
+                Some(message) = self.notes.recv() => {
+                    return ReadEvent::Event(SessionEvent::Notice { message });
+                }
+                event = self.control.next() => {
+                    self.seen.touch();
+                    match event {
+                        Ok(ControlIn::Streamer { online: Some(online) }) => {
+                            if self.signal.swap(online, Ordering::Relaxed) != online {
+                                return ReadEvent::Event(SessionEvent::VideoSignal { online });
+                            }
+                        }
+                        Ok(_) => {}
+                        Err(e) => {
+                            let e = from_kvm(&e);
+                            return self.over(if e.is_retryable() {
+                                ReadEvent::Lost
+                            } else {
+                                ReadEvent::Failed(e)
+                            });
+                        }
+                    }
+                }
+                _ = tokio::time::sleep(wait) => {
+                    if self.seen.idle() >= self.silence {
+                        return self.over(ReadEvent::Lost);
+                    }
+                }
+            }
+        }
+    }
+}
+
+/// What the writer and its pointer-move timers share.
+struct Shared {
+    control: tokio::sync::Mutex<ControlSender>,
+    pointer: Mutex<Pointer>,
+}
+
+/// Pointer moves held to [`MOVE_INTERVAL`].
+#[derive(Default)]
+struct Pointer {
+    last: Option<Instant>,
+    /// The newest move that arrived too soon, sent when its turn comes.
+    pending: Option<(i16, i16)>,
+    /// A timer is waiting to send `pending`.
+    scheduled: bool,
+}
+
+/// What to do with a pointer move.
+enum Move {
+    Now,
+    Later(Duration),
+    /// Already waiting for a timer.
+    Held,
+}
+
+impl Shared {
+    fn pointer(&self) -> MutexGuard<'_, Pointer> {
+        self.pointer.lock().unwrap_or_else(|e| e.into_inner())
+    }
+
+    async fn send(&self, frame: Vec<u8>) {
+        // A dead connection shows up as the reader's loss.
+        let _ = self.control.lock().await.send(frame).await;
+    }
+
+    /// Sends the move now if the last one is old enough; otherwise it waits
+    /// for its turn, and a newer move replaces it.
+    fn plan_move(&self, to: (i16, i16)) -> Move {
+        let mut p = self.pointer();
+        let now = Instant::now();
+        match p.last.and_then(|at| MOVE_INTERVAL.checked_sub(now - at)) {
+            None => {
+                p.last = Some(now);
+                p.pending = None;
+                Move::Now
+            }
+            Some(wait) => {
+                p.pending = Some(to);
+                if p.scheduled {
+                    Move::Held
+                } else {
+                    p.scheduled = true;
+                    Move::Later(wait)
+                }
+            }
+        }
+    }
+
+    /// Sends the move that was held back, if any.
+    async fn flush_move(&self) {
+        let held = {
+            let mut p = self.pointer();
+            let held = p.pending.take();
+            if held.is_some() {
+                p.last = Some(Instant::now());
+            }
+            held
+        };
+        if let Some((x, y)) = held {
+            self.send(control::mouse_move(x, y)).await;
+        }
+    }
+}
+
+pub struct PiKvmWriter {
+    shared: Arc<Shared>,
+    kvm: Kvm,
+    token: AuthToken,
+    prints: mpsc::Sender<String>,
+    /// Notices for the reader to report.
+    notes: mpsc::Sender<String>,
+    fb: Arc<Framebuffer>,
+    wheel: Wheel,
+    view_only: bool,
+    link: Arc<Link>,
+}
+
+fn button_of(button: MouseButton) -> Option<Button> {
+    match button {
+        MouseButton::Left => Some(Button::Left),
+        MouseButton::Middle => Some(Button::Middle),
+        MouseButton::Right => Some(Button::Right),
+        // kvmd's HID has no back or forward buttons.
+        MouseButton::Back | MouseButton::Forward => None,
+    }
+}
+
+impl Writer for PiKvmWriter {
+    async fn write(&mut self, _data: Vec<u8>) {}
+
+    async fn resize(&mut self, _size: TermSize) {}
+
+    /// Closes both sockets and signs out, within [`CLOSE_LIMIT`]; whatever is
+    /// still running after that is dropped.
+    async fn close(&mut self) {
+        let media = self
+            .link
+            .media
+            .lock()
+            .unwrap_or_else(|e| e.into_inner())
+            .take();
+        let polite = async {
+            self.link.stop.send_replace(true);
+            let control = async { self.shared.control.lock().await.close().await };
+            let media = async {
+                if let Some(media) = media {
+                    let _ = media.await;
+                }
+            };
+            let logout = async {
+                let _ = self.kvm.logout(&self.token).await;
+            };
+            tokio::join!(control, media, logout);
+        };
+        let _ = tokio::time::timeout(CLOSE_LIMIT, polite).await;
+        self.link.finish();
+    }
+
+    async fn input(&mut self, event: InputEvent) {
+        if self.view_only {
+            return;
+        }
+        match event {
+            InputEvent::Key { usage, down } => {
+                // Unknown usages are dropped.
+                if let Some(name) = key_name(usage) {
+                    self.shared.flush_move().await;
+                    self.shared.send(control::key(name, down)).await;
+                }
+            }
+            InputEvent::Text { text } => {
+                if self.prints.try_send(text).is_err() {
+                    let _ = self
+                        .notes
+                        .try_send("Halo is still typing the previous text.".into());
+                }
+            }
+            InputEvent::PointerMove { x, y } => {
+                let (w, h) = self.fb.size();
+                let to = (remap(x, w), remap(y, h));
+                match self.shared.plan_move(to) {
+                    Move::Now => self.shared.send(control::mouse_move(to.0, to.1)).await,
+                    Move::Held => {}
+                    Move::Later(wait) => {
+                        let shared = self.shared.clone();
+                        let timer = tokio::spawn(async move {
+                            tokio::time::sleep(wait).await;
+                            shared.pointer().scheduled = false;
+                            shared.flush_move().await;
+                        });
+                        self.link.track(timer.abort_handle());
+                    }
+                }
+            }
+            InputEvent::Button { button, down } => {
+                if let Some(button) = button_of(button) {
+                    // The click lands where the pointer last went.
+                    self.shared.flush_move().await;
+                    self.shared.send(control::mouse_button(button, down)).await;
+                }
+            }
+            InputEvent::Scroll { dx, dy } => {
+                if let Some((sx, sy)) = self.wheel.add(dx, dy) {
+                    self.shared.flush_move().await;
+                    self.shared.send(control::wheel(sx, sy)).await;
+                }
+            }
+        }
+    }
+
+    // The KVM has no clipboard sync (the app types text instead) and takes
+    // its picture size from the computer, so `send_clipboard` and
+    // `request_size` stay the no-ops of the trait.
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    fn frame(key: bool) -> VideoFrame {
+        VideoFrame {
+            key,
+            data: vec![u8::from(key)],
+        }
+    }
+
+    fn keys(frames: &Frames) -> Vec<bool> {
+        let mut found = Vec::new();
+        while let Some(f) = {
+            let mut q = frames.lock();
+            q.frames.pop_front()
+        } {
+            found.push(f.key);
+        }
+        found
+    }
+
+    #[test]
+    fn a_full_queue_drops_frames_until_the_next_key_frame() {
+        let frames = Frames::new(2);
+        assert_eq!(frames.admit(frame(true)), Admit::Queued);
+        assert_eq!(frames.admit(frame(false)), Admit::Queued);
+        // Full: the first drop asks for a key frame, later ones don't.
+        assert_eq!(frames.admit(frame(false)), Admit::NeedKey);
+        assert_eq!(frames.admit(frame(false)), Admit::Dropped);
+        // The key frame replaces what was waiting.
+        assert_eq!(frames.admit(frame(true)), Admit::Queued);
+        assert_eq!(keys(&frames), vec![true]);
+        assert_eq!(frames.admit(frame(false)), Admit::Queued);
+    }
+
+    #[test]
+    fn a_key_frame_arriving_at_a_full_queue_replaces_it() {
+        let frames = Frames::new(2);
+        frames.admit(frame(false));
+        frames.admit(frame(false));
+        assert_eq!(frames.admit(frame(true)), Admit::Queued);
+        assert_eq!(keys(&frames), vec![true]);
+    }
+
+    #[test]
+    fn skipping_keeps_a_waiting_key_frame_and_otherwise_waits_for_one() {
+        let frames = Frames::new(4);
+        frames.admit(frame(false));
+        frames.admit(frame(true));
+        frames.admit(frame(false));
+        frames.skip_to_key();
+        assert_eq!(keys(&frames), vec![true, false]);
+
+        let frames = Frames::new(4);
+        frames.admit(frame(false));
+        frames.skip_to_key();
+        assert_eq!(frames.admit(frame(false)), Admit::Dropped);
+        assert_eq!(frames.admit(frame(true)), Admit::Queued);
+    }
+
+    #[test]
+    fn closing_wakes_the_decoder_and_refuses_frames() {
+        let frames = Frames::new(2);
+        let waiting = {
+            let frames = frames.clone();
+            std::thread::spawn(move || frames.pop())
+        };
+        std::thread::sleep(Duration::from_millis(20));
+        frames.close();
+        assert!(waiting.join().unwrap().is_none());
+        assert_eq!(frames.admit(frame(true)), Admit::Dropped);
+    }
+
+    #[test]
+    fn a_pause_ends_early_when_the_queue_closes() {
+        let frames = Frames::new(2);
+        let closer = {
+            let frames = frames.clone();
+            std::thread::spawn(move || {
+                std::thread::sleep(Duration::from_millis(20));
+                frames.close();
+            })
+        };
+        let started = Instant::now();
+        frames.pause(Duration::from_secs(10));
+        assert!(started.elapsed() < Duration::from_secs(5));
+        closer.join().unwrap();
+    }
+
+    #[test]
+    fn kvm_errors_map_to_connect_errors() {
+        assert_eq!(
+            from_kvm(&PiKvmError::Refused),
+            ConnectError::Network(NetworkKind::Refused)
+        );
+        assert_eq!(
+            from_kvm(&PiKvmError::Closed),
+            ConnectError::Network(NetworkKind::Lost)
+        );
+        assert_eq!(
+            from_kvm(&PiKvmError::CertChanged),
+            ConnectError::HostKeyChanged
+        );
+        assert_eq!(
+            from_kvm(&PiKvmError::NoH264),
+            ConnectError::Unsupported("This KVM doesn't offer H.264 video.".into())
+        );
+        assert!(!from_kvm(&PiKvmError::Protocol("x".into())).is_retryable());
+        assert!(!from_kvm(&PiKvmError::BadCredentials).is_retryable());
+    }
+
+    #[test]
+    fn the_limits_default_to_the_spec() {
+        let limits = PiKvmLimits::default();
+        assert_eq!(limits.silence, Duration::from_secs(15));
+        assert_eq!(limits.ping, Duration::from_secs(5));
+        assert_eq!(limits.connect, Duration::from_secs(15));
+        assert_eq!(limits.queue, 4);
+    }
+
+    #[test]
+    fn a_failed_paste_reads_as_a_sentence() {
+        assert_eq!(
+            print_failed(&PiKvmError::Timeout),
+            "Halo couldn't type the text: timed out."
+        );
+    }
+}
diff --git a/crates/session/src/proxmox.rs b/crates/session/src/proxmox.rs
index 87a4da1..3f4c811 100644
--- a/crates/session/src/proxmox.rs
+++ b/crates/session/src/proxmox.rs
@@ -21,12 +21,13 @@ pub use halo_proto_proxmox::ApiToken;
 
 use crate::driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
 use crate::events::{
-    CertificateKind, CredentialPromptKind, GuestPower, InputEvent, NetworkKind, PowerAction,
-    PromptReason, RemoteSize, SessionEvent, SessionState, TermSize,
+    CredentialPromptKind, GuestPower, InputEvent, NetworkKind, PowerAction, PromptReason,
+    RemoteSize, SessionEvent, SessionState, TermSize,
 };
-use crate::prompts::{CertificateRequest, CredentialRequest};
+use crate::prompts::CredentialRequest;
 use crate::rdp::PinnedCertInfo;
 use crate::ssh::{notice_text, EnvError, SaveOffer};
+use crate::trust::CertTrust;
 use crate::vnc::{from_vnc, server_message, start_session, VncSessionReader, VncSessionWriter};
 use halo_proto_rdp::CertInfo;
 
@@ -116,7 +117,7 @@ pub struct ProxmoxDriver<E: ProxmoxEnvironment> {
     /// every attempt so edits apply).
     typed: Option<(Server, ApiToken)>,
     /// The certificate accepted in this session, whatever the vault says.
-    accepted: Option<(Server, CertInfo)>,
+    certs: CertTrust,
     cached: Option<ProxmoxTarget>,
     restarting: Restarting,
 }
@@ -130,7 +131,7 @@ impl<E: ProxmoxEnvironment> ProxmoxDriver<E> {
             open,
             limits: ProxmoxLimits::default(),
             typed: None,
-            accepted: None,
+            certs: CertTrust::default(),
             cached: None,
             restarting: Arc::new(Mutex::new(None)),
         }
@@ -141,32 +142,6 @@ impl<E: ProxmoxEnvironment> ProxmoxDriver<E> {
         self
     }
 
-    /// `Ok(())` when the certificate is already trusted; otherwise how to ask.
-    fn known(&mut self, target: &ProxmoxTarget, cert: &CertInfo) -> Result<(), CertificateKind> {
-        let server = server_of(target);
-        let earlier = self.accepted.as_ref().filter(|(s, _)| *s == server);
-        if earlier.is_some_and(|(_, c)| c.sha256 == cert.sha256) {
-            return Ok(());
-        }
-        // A certificate that differs from one accepted earlier in this session
-        // is a change, whatever the vault says (it may be locked).
-        let session_change = earlier.map(|(_, old)| CertificateKind::Changed {
-            old_sha256: old.sha256.clone(),
-            old_not_after_ms: old.not_after_ms,
-        });
-        match self.env.pinned_cert(&target.host, target.port) {
-            Ok(Some(pin)) if pin.sha256 == cert.sha256 => {
-                self.accepted = Some((server, cert.clone()));
-                Ok(())
-            }
-            Ok(Some(pin)) => Err(CertificateKind::Changed {
-                old_sha256: pin.sha256,
-                old_not_after_ms: pin.not_after_ms,
-            }),
-            Ok(None) | Err(_) => Err(session_change.unwrap_or(CertificateKind::New)),
-        }
-    }
-
     /// Looks at the server's certificate and makes sure it is trusted, asking
     /// if needed; returns its fingerprint, which every later call must
     /// present. Nothing is sent and no connection is held while the user decides.
@@ -180,48 +155,17 @@ impl<E: ProxmoxEnvironment> ProxmoxDriver<E> {
                 .await
                 .map_err(|e| from_proxmox(&e))?;
         drop(tls);
-        let kind = match self.known(target, &cert) {
-            Ok(()) => return Ok(cert.sha256),
-            Err(kind) => kind,
-        };
-        // A CA-authorized renewal supersedes an old manual pin for this attempt.
-        // Keep the manual pin unchanged; subsequent requests bind to the new fingerprint.
-        let trusted_by_system = tls::check_system_trust(&presented, &target.host).await;
-        if trusted_by_system && cert.name_matches {
-            self.accepted = Some((server_of(target), cert.clone()));
-            return Ok(cert.sha256);
-        }
-        // A reconnect never asks.
-        if ctx.reconnect {
-            return Err(match kind {
-                CertificateKind::New => ConnectError::TrustRejected,
-                CertificateKind::Changed { .. } => ConnectError::HostKeyChanged,
-            });
-        }
-        let trusted = ctx
-            .prompts
-            .certificate(CertificateRequest {
-                host: target.host.clone(),
-                port: target.port,
-                sha256: cert.sha256.clone(),
-                subject: cert.subject.clone(),
-                issuer: cert.issuer.clone(),
-                not_before_ms: cert.not_before_ms,
-                not_after_ms: cert.not_after_ms,
-                trusted_by_system,
-                name_matches: cert.name_matches,
-                kind,
-            })
-            .await;
-        if !trusted {
-            return Err(ConnectError::TrustRejected);
-        }
-        if let Err(e) = self.env.pin_cert(&target.host, target.port, &cert) {
-            ctx.events.push(SessionEvent::Notice {
-                message: notice_text("remember this certificate", &e),
-            });
-        }
-        self.accepted = Some((server_of(target), cert.clone()));
+        let (host, port) = (target.host.as_str(), target.port);
+        self.certs
+            .decide(
+                ctx,
+                (host, port),
+                &cert,
+                || self.env.pinned_cert(host, port),
+                || tls::check_system_trust(&presented, host),
+                |cert| self.env.pin_cert(host, port, cert),
+            )
+            .await?;
         Ok(cert.sha256)
     }
 
diff --git a/crates/session/src/trust.rs b/crates/session/src/trust.rs
new file mode 100644
index 0000000..eda18e1
--- /dev/null
+++ b/crates/session/src/trust.rs
@@ -0,0 +1,113 @@
+//! The certificate decision shared by the drivers that connect over TLS with
+//! their own handshake (Proxmox, GL.iNet / PiKVM): the OS's trust, a pin, or
+//! the certificate prompt, and what a session has already accepted.
+
+use std::future::Future;
+
+use crate::driver::{ConnectCtx, ConnectError};
+use crate::events::{CertificateKind, SessionEvent};
+use crate::prompts::CertificateRequest;
+use crate::rdp::PinnedCertInfo;
+use crate::ssh::{notice_text, EnvError};
+use halo_proto_rdp::CertInfo;
+
+/// A host and port: accepted certificates belong to one server.
+type Server = (String, u16);
+
+/// What one session has accepted, whatever the vault says (it may be locked).
+#[derive(Default)]
+pub(crate) struct CertTrust {
+    accepted: Option<(Server, CertInfo)>,
+}
+
+impl CertTrust {
+    /// `Ok(())` when the certificate is already trusted; otherwise how to ask.
+    fn known(
+        &mut self,
+        server: &Server,
+        cert: &CertInfo,
+        pinned: impl FnOnce() -> Result<Option<PinnedCertInfo>, EnvError>,
+    ) -> Result<(), CertificateKind> {
+        let earlier = self.accepted.as_ref().filter(|(s, _)| s == server);
+        if earlier.is_some_and(|(_, c)| c.sha256 == cert.sha256) {
+            return Ok(());
+        }
+        // A certificate that differs from one accepted earlier in this session
+        // is a change, whatever the vault says (it may be locked).
+        let session_change = earlier.map(|(_, old)| CertificateKind::Changed {
+            old_sha256: old.sha256.clone(),
+            old_not_after_ms: old.not_after_ms,
+        });
+        match pinned() {
+            Ok(Some(pin)) if pin.sha256 == cert.sha256 => {
+                self.accepted = Some((server.clone(), cert.clone()));
+                Ok(())
+            }
+            Ok(Some(pin)) => Err(CertificateKind::Changed {
+                old_sha256: pin.sha256,
+                old_not_after_ms: pin.not_after_ms,
+            }),
+            Ok(None) | Err(_) => Err(session_change.unwrap_or(CertificateKind::New)),
+        }
+    }
+
+    /// Makes sure `cert` is trusted, asking if needed. `pinned` reads the
+    /// vault's pin (called only when the session hasn't accepted this
+    /// certificate), `system_trust` asks the OS (called only when the pin
+    /// doesn't settle it), and `pin` stores an accepted certificate. Nothing is
+    /// held while the user decides. A reconnect never asks.
+    pub(crate) async fn decide<Fut: Future<Output = bool>>(
+        &mut self,
+        ctx: &ConnectCtx<'_>,
+        (host, port): (&str, u16),
+        cert: &CertInfo,
+        pinned: impl FnOnce() -> Result<Option<PinnedCertInfo>, EnvError>,
+        system_trust: impl FnOnce() -> Fut,
+        pin: impl FnOnce(&CertInfo) -> Result<(), EnvError>,
+    ) -> Result<(), ConnectError> {
+        let server = (host.to_owned(), port);
+        let kind = match self.known(&server, cert, pinned) {
+            Ok(()) => return Ok(()),
+            Err(kind) => kind,
+        };
+        // A CA-authorized renewal supersedes an old manual pin for this attempt.
+        // Keep the manual pin unchanged; subsequent requests bind to the new fingerprint.
+        let trusted_by_system = system_trust().await;
+        if trusted_by_system && cert.name_matches {
+            self.accepted = Some((server, cert.clone()));
+            return Ok(());
+        }
+        // A reconnect never asks.
+        if ctx.reconnect {
+            return Err(match kind {
+                CertificateKind::New => ConnectError::TrustRejected,
+                CertificateKind::Changed { .. } => ConnectError::HostKeyChanged,
+            });
+        }
+        let trusted = ctx
+            .prompts
+            .certificate(CertificateRequest {
+                host: host.to_owned(),
+                port,
+                sha256: cert.sha256.clone(),
+                subject: cert.subject.clone(),
+                issuer: cert.issuer.clone(),
+                not_before_ms: cert.not_before_ms,
+                not_after_ms: cert.not_after_ms,
+                trusted_by_system,
+                name_matches: cert.name_matches,
+                kind,
+            })
+            .await;
+        if !trusted {
+            return Err(ConnectError::TrustRejected);
+        }
+        if let Err(e) = pin(cert) {
+            ctx.events.push(SessionEvent::Notice {
+                message: notice_text("remember this certificate", &e),
+            });
+        }
+        self.accepted = Some((server, cert.clone()));
+        Ok(())
+    }
+}
diff --git a/crates/session/tests/pikvm.rs b/crates/session/tests/pikvm.rs
new file mode 100644
index 0000000..0351fb9
--- /dev/null
+++ b/crates/session/tests/pikvm.rs
@@ -0,0 +1,779 @@
+//! The GL.iNet / PiKVM driver end to end against the in-process fake kvmd.
+
+use std::sync::atomic::{AtomicUsize, Ordering};
+use std::sync::{Arc, Mutex};
+use std::time::Duration;
+
+use halo_framebuffer::Framebuffer;
+use halo_h264::{DecodeError, DecodedFrame, H264Decoder, StubDecoder};
+use halo_pikvm_testserver::{Clip, HidEvent, Script, TestKvmd, PASSWORD, USER};
+use halo_session::{
+    CertInfo, CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, EnvError,
+    InputEvent, MouseButton, PiKvmCredential, PiKvmDriver, PiKvmEnvironment, PiKvmLimits,
+    PiKvmTarget, PinnedCertInfo, PromptReason, SaveOffer, SessionEvent, SessionHandle,
+    SessionManager, SessionState, TermSize,
+};
+use zeroize::Zeroizing;
+
+struct Env {
+    target: Mutex<PiKvmTarget>,
+    pins: Mutex<Vec<(u16, PinnedCertInfo)>>,
+    saved: Mutex<Vec<(String, String)>>,
+}
+
+impl Env {
+    fn new(target: PiKvmTarget) -> Arc<Self> {
+        Arc::new(Self {
+            target: Mutex::new(target),
+            pins: Mutex::new(Vec::new()),
+            saved: Mutex::new(Vec::new()),
+        })
+    }
+
+    fn pin(&self, port: u16, sha256: String) {
+        self.pins.lock().unwrap().push((
+            port,
+            PinnedCertInfo {
+                sha256,
+                not_after_ms: i64::MAX,
+            },
+        ));
+    }
+
+    fn pinned(&self) -> Vec<String> {
+        self.pins
+            .lock()
+            .unwrap()
+            .iter()
+            .map(|(_, p)| p.sha256.clone())
+            .collect()
+    }
+
+    fn set_credential(&self, credential: Option<PiKvmCredential>) {
+        self.target.lock().unwrap().credential = credential;
+    }
+}
+
+impl PiKvmEnvironment for Env {
+    fn resolve(&self) -> Result<PiKvmTarget, EnvError> {
+        Ok(self.target.lock().unwrap().clone())
+    }
+
+    fn pinned_cert(&self, _host: &str, port: u16) -> Result<Option<PinnedCertInfo>, EnvError> {
+        Ok(self
+            .pins
+            .lock()
+            .unwrap()
+            .iter()
+            .find(|(p, _)| *p == port)
+            .map(|(_, c)| c.clone()))
+    }
+
+    fn pin_cert(&self, _host: &str, port: u16, cert: &CertInfo) -> Result<(), EnvError> {
+        let mut pins = self.pins.lock().unwrap();
+        pins.retain(|(p, _)| *p != port);
+        pins.push((
+            port,
+            PinnedCertInfo {
+                sha256: cert.sha256.clone(),
+                not_after_ms: cert.not_after_ms,
+            },
+        ));
+        Ok(())
+    }
+
+    fn save_typed(&self, typed: &PiKvmCredential) -> Result<(), EnvError> {
+        self.saved
+            .lock()
+            .unwrap()
+            .push((typed.username.clone(), typed.password.to_string()));
+        Ok(())
+    }
+}
+
+fn credential(user: &str, password: &str) -> Option<PiKvmCredential> {
+    Some(PiKvmCredential {
+        username: user.into(),
+        password: Zeroizing::new(password.into()),
+    })
+}
+
+fn target(port: u16, credential: Option<PiKvmCredential>) -> PiKvmTarget {
+    PiKvmTarget {
+        host: "127.0.0.1".into(),
+        port,
+        view_only: false,
+        credential,
+        save: SaveOffer {
+            can_save: true,
+            replaces: false,
+        },
+    }
+}
+
+fn answer(user: &str, password: &str, save: bool) -> Option<CredentialAnswer> {
+    Some(CredentialAnswer {
+        username: user.into(),
+        secret: Zeroizing::new(password.into()),
+        save,
+    })
+}
+
+/// Short limits, so a silent KVM is noticed in a moment.
+const QUICK: PiKvmLimits = PiKvmLimits {
+    silence: Duration::from_millis(300),
+    ping: Duration::from_millis(50),
+    connect: Duration::from_secs(2),
+    queue: 4,
+};
+
+fn stub() -> Box<dyn H264Decoder> {
+    Box::new(StubDecoder::new())
+}
+
+/// Decoders that fail like a device without H.264 support.
+struct Refusing;
+
+impl H264Decoder for Refusing {
+    fn decode(
+        &mut self,
+        _au: &[u8],
+        _f: &mut dyn FnMut(DecodedFrame<'_>),
+    ) -> Result<bool, DecodeError> {
+        Err(DecodeError::Unsupported("no hardware decoder".into()))
+    }
+
+    fn reset(&mut self) {}
+}
+
+fn refusing() -> Box<dyn H264Decoder> {
+    Box::new(Refusing)
+}
+
+/// A stand-in that counts the decoders still alive: a decoder is dropped when
+/// its thread ends.
+static ALIVE: AtomicUsize = AtomicUsize::new(0);
+
+struct Counted(StubDecoder);
+
+impl Counted {
+    fn boxed() -> Box<dyn H264Decoder> {
+        ALIVE.fetch_add(1, Ordering::SeqCst);
+        Box::new(Counted(StubDecoder::new()))
+    }
+}
+
+impl Drop for Counted {
+    fn drop(&mut self) {
+        ALIVE.fetch_sub(1, Ordering::SeqCst);
+    }
+}
+
+impl H264Decoder for Counted {
+    fn decode(
+        &mut self,
+        au: &[u8],
+        f: &mut dyn FnMut(DecodedFrame<'_>),
+    ) -> Result<bool, DecodeError> {
+        self.0.decode(au, f)
+    }
+
+    fn reset(&mut self) {
+        self.0.reset();
+    }
+}
+
+struct Open {
+    h: SessionHandle,
+    fb: Arc<Framebuffer>,
+    _m: SessionManager,
+}
+
+fn open_with(env: &Arc<Env>, decoder: fn() -> Box<dyn H264Decoder>) -> Open {
+    let m = SessionManager::with_handle(tokio::runtime::Handle::current());
+    let fb = Arc::new(Framebuffer::new(1, 1));
+    let driver = PiKvmDriver::new(env.clone(), fb.clone())
+        .with_limits(QUICK)
+        .with_decoder(decoder);
+    let h = m.open(driver, TermSize::DEFAULT);
+    Open { h, fb, _m: m }
+}
+
+fn open(env: &Arc<Env>) -> Open {
+    open_with(env, stub)
+}
+
+/// A server, and an environment that already trusts its certificate.
+async fn trusted(script: Script, credential: Option<PiKvmCredential>) -> (TestKvmd, Arc<Env>) {
+    let server = TestKvmd::start(script).await;
+    let env = Env::new(target(server.port(), credential));
+    env.pin(server.port(), server.certificate_fingerprint());
+    (server, env)
+}
+
+async fn signed_in() -> (TestKvmd, Arc<Env>) {
+    trusted(Script::default(), credential(USER, PASSWORD)).await
+}
+
+async fn next(h: &SessionHandle, what: &str) -> SessionEvent {
+    tokio::time::timeout(Duration::from_secs(30), h.next_event())
+        .await
+        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
+}
+
+/// Skips the states that come before a prompt or the connection.
+async fn next_interesting(h: &SessionHandle, what: &str) -> SessionEvent {
+    loop {
+        match next(h, what).await {
+            SessionEvent::State(SessionState::Connecting | SessionState::Authenticating) => {
+                continue
+            }
+            e => return e,
+        }
+    }
+}
+
+/// Waits for the first event `pick` takes; a close in the meantime is a failure.
+async fn wait_for<T>(
+    h: &SessionHandle,
+    what: &str,
+    pick: impl Fn(&SessionEvent) -> Option<T>,
+) -> T {
+    loop {
+        let event = next(h, what).await;
+        if let Some(found) = pick(&event) {
+            return found;
+        }
+        if let SessionEvent::Closed(reason) = event {
+            panic!("closed while waiting for {what}: {reason:?}");
+        }
+    }
+}
+
+async fn wait_for_state(h: &SessionHandle, want: SessionState) {
+    wait_for(h, "a state", |e| {
+        matches!(e, SessionEvent::State(s) if *s == want).then_some(())
+    })
+    .await;
+}
+
+async fn connected_at(h: &SessionHandle, width: u32, height: u32) {
+    assert_eq!(
+        next_interesting(h, "the connected state").await,
+        SessionEvent::State(SessionState::Connected)
+    );
+    assert_eq!(
+        next_interesting(h, "the desktop size").await,
+        SessionEvent::DesktopResized { width, height }
+    );
+}
+
+async fn connected(h: &SessionHandle) {
+    connected_at(h, 320, 240).await;
+}
+
+/// Waits, through reconnect attempts, for the session to close.
+async fn closed(h: &SessionHandle) -> CloseReason {
+    loop {
+        match next_interesting(h, "the close").await {
+            SessionEvent::DesktopResized { .. }
+            | SessionEvent::State(SessionState::Connected | SessionState::Reconnecting { .. }) => {
+                continue
+            }
+            SessionEvent::Closed(reason) => return reason,
+            other => panic!("unexpected {other:?}"),
+        }
+    }
+}
+
+/// Waits for a condition on the fake's side, which fills in on other threads.
+async fn until(what: &str, mut done: impl FnMut() -> bool) {
+    for _ in 0..500 {
+        if done() {
+            return;
+        }
+        tokio::time::sleep(Duration::from_millis(10)).await;
+    }
+    panic!("timed out waiting for {what}");
+}
+
+/// Lets a reconnect go ahead at once instead of after its backoff.
+async fn reconnecting_then_connected(h: &SessionHandle) {
+    wait_for_state(
+        h,
+        SessionState::Reconnecting {
+            attempt: 1,
+            next_retry_secs: 1,
+        },
+    )
+    .await;
+    h.reconnect();
+    wait_for_state(h, SessionState::Connected).await;
+}
+
+/// Whether the framebuffer has been painted since the last look.
+fn painted(fb: &Framebuffer) -> bool {
+    let (_, damage) = fb.lock(8);
+    fb.unlock();
+    !damage.is_empty()
+}
+
+async fn frames_keep_landing(fb: &Framebuffer) {
+    painted(fb);
+    until("more frames", || painted(fb)).await;
+}
+
+#[tokio::test]
+async fn the_certificate_and_login_are_asked_once_then_the_picture_arrives() {
+    let server = TestKvmd::start(Script::default()).await;
+    let env = Env::new(target(server.port(), None));
+    let s = open(&env);
+    let SessionEvent::CertificatePrompt {
+        prompt_id,
+        kind,
+        name_matches,
+        trusted_by_system,
+        sha256,
+        ..
+    } = next_interesting(&s.h, "the certificate prompt").await
+    else {
+        panic!("expected the certificate prompt");
+    };
+    assert_eq!(kind, CertificateKind::New);
+    assert!(name_matches && !trusted_by_system);
+    assert_eq!(sha256, server.certificate_fingerprint());
+    assert!(server.logins().is_empty(), "nothing is sent before trust");
+    s.h.answer_trust(prompt_id, true);
+
+    let SessionEvent::CredentialPrompt {
+        prompt_id,
+        kind,
+        reason,
+        can_save,
+        ..
+    } = next_interesting(&s.h, "the login prompt").await
+    else {
+        panic!("expected the login prompt");
+    };
+    assert_eq!(
+        kind,
+        CredentialPromptKind::UsernamePassword {
+            username_hint: None
+        }
+    );
+    assert_eq!(reason, PromptReason::Missing);
+    assert!(can_save);
+    s.h.answer_credential(prompt_id, answer(USER, PASSWORD, true));
+
+    connected(&s.h).await;
+    assert_eq!(s.fb.size(), (320, 240));
+    assert_eq!(env.pinned(), vec![server.certificate_fingerprint()]);
+    assert_eq!(
+        *env.saved.lock().unwrap(),
+        vec![(USER.to_owned(), PASSWORD.to_owned())]
+    );
+    assert_eq!(server.logins().len(), 1);
+    frames_keep_landing(&s.fb).await;
+}
+
+#[tokio::test]
+async fn a_declined_certificate_closes_without_signing_in() {
+    let server = TestKvmd::start(Script::default()).await;
+    let env = Env::new(target(server.port(), credential(USER, PASSWORD)));
+    let s = open(&env);
+    let SessionEvent::CertificatePrompt { prompt_id, .. } =
+        next_interesting(&s.h, "the certificate prompt").await
+    else {
+        panic!("expected the certificate prompt");
+    };
+    s.h.answer_trust(prompt_id, false);
+    assert_eq!(closed(&s.h).await, CloseReason::TrustRejected);
+    assert!(server.logins().is_empty());
+    assert!(env.pinned().is_empty());
+}
+
+#[tokio::test]
+async fn a_changed_certificate_is_asked_about_as_a_change() {
+    let server = TestKvmd::start(Script::default()).await;
+    let env = Env::new(target(server.port(), credential(USER, PASSWORD)));
+    env.pin(server.port(), "AB:CD".into());
+    let s = open(&env);
+    let SessionEvent::CertificatePrompt {
+        prompt_id, kind, ..
+    } = next_interesting(&s.h, "the certificate prompt").await
+    else {
+        panic!("expected the certificate prompt");
+    };
+    assert!(matches!(
+        kind,
+        CertificateKind::Changed { old_sha256, .. } if old_sha256 == "AB:CD"
+    ));
+    s.h.answer_trust(prompt_id, true);
+    connected(&s.h).await;
+    assert_eq!(env.pinned(), vec![server.certificate_fingerprint()]);
+}
+
+#[tokio::test]
+async fn a_certificate_that_changes_during_a_session_closes_it_on_reconnect() {
+    let (server, env) = signed_in().await;
+    let s = open(&env);
+    connected(&s.h).await;
+    server.rotate_cert();
+    server.drop_connections();
+    wait_for_state(
+        &s.h,
+        SessionState::Reconnecting {
+            attempt: 1,
+            next_retry_secs: 1,
+        },
+    )
+    .await;
+    s.h.reconnect();
+    assert_eq!(closed(&s.h).await, CloseReason::HostKeyChanged);
+}
+
+#[tokio::test]
+async fn a_saved_login_signs_in_without_asking() {
+    let (server, env) = signed_in().await;
+    let s = open(&env);
+    connected(&s.h).await;
+    assert_eq!(server.logins().len(), 1);
+    assert!(server.logins()[0].ok);
+    assert!(
+        env.saved.lock().unwrap().is_empty(),
+        "nothing typed, nothing saved"
+    );
+}
+
+#[tokio::test]
+async fn a_wrong_saved_password_asks_again_with_the_reason() {
+    let (server, env) = trusted(Script::default(), credential(USER, "wrong")).await;
+    let s = open(&env);
+    let SessionEvent::CredentialPrompt {
+        prompt_id,
+        kind,
+        reason,
+        ..
+    } = next_interesting(&s.h, "the login prompt").await
+    else {
+        panic!("expected the login prompt");
+    };
+    assert_eq!(reason, PromptReason::Rejected);
+    assert_eq!(
+        kind,
+        CredentialPromptKind::UsernamePassword {
+            username_hint: Some(USER.into())
+        }
+    );
+    s.h.answer_credential(prompt_id, answer(USER, PASSWORD, false));
+    connected(&s.h).await;
+    let ok: Vec<bool> = server.logins().iter().map(|l| l.ok).collect();
+    assert_eq!(ok, vec![false, true]);
+}
+
+#[tokio::test]
+async fn a_reconnect_never_asks_for_a_login() {
+    let (server, env) = signed_in().await;
+    let s = open(&env);
+    connected(&s.h).await;
+    // The saved login stops working: the reconnect fails instead of asking.
+    env.set_credential(credential(USER, "changed"));
+    server.expire_tokens();
+    server.drop_connections();
+    s.h.reconnect();
+    assert_eq!(
+        closed(&s.h).await,
+        CloseReason::AuthFailed(Some("The KVM refused the user name or password.".into()))
+    );
+}
+
+#[tokio::test]
+async fn a_kvm_without_h264_closes_as_unsupported() {
+    let script = Script {
+        h264: false,
+        ..Script::default()
+    };
+    let (_server, env) = trusted(script, credential(USER, PASSWORD)).await;
+    let s = open(&env);
+    assert_eq!(
+        closed(&s.h).await,
+        CloseReason::Unsupported("This KVM doesn't offer H.264 video.".into())
+    );
+}
+
+#[tokio::test]
+async fn input_reaches_the_kvm_as_the_right_events() {
+    let (server, env) = signed_in().await;
+    let s = open(&env);
+    connected(&s.h).await;
+    let input = |event| s.h.input(event);
+    input(InputEvent::Key {
+        usage: 0x04,
+        down: true,
+    });
+    // Unknown usages and buttons the KVM has no name for are dropped.
+    input(InputEvent::Key {
+        usage: 0xFFFF,
+        down: true,
+    });
+    input(InputEvent::Button {
+        button: MouseButton::Back,
+        down: true,
+    });
+    input(InputEvent::Button {
+        button: MouseButton::Right,
+        down: true,
+    });
+    input(InputEvent::PointerMove { x: 0, y: 0 });
+    input(InputEvent::PointerMove { x: 319, y: 239 });
+    input(InputEvent::Scroll { dx: 0.0, dy: 30.0 });
+    input(InputEvent::Text {
+        text: "echo hi\n".into(),
+    });
+    until("the input", || {
+        server.hid_events().len() >= 5 && !server.printed().is_empty()
+    })
+    .await;
+    assert_eq!(
+        server.hid_events(),
+        vec![
+            HidEvent::Key {
+                name: "KeyA".into(),
+                down: true
+            },
+            HidEvent::Button {
+                name: "right".into(),
+                down: true
+            },
+            HidEvent::Move {
+                x: -32768,
+                y: -32768
+            },
+            HidEvent::Move { x: 32767, y: 32767 },
+            // kvmd's wheel runs the other way: content scrolling down is negative.
+            HidEvent::Wheel { dx: 0, dy: -3 },
+        ]
+    );
+    assert_eq!(server.printed(), vec!["echo hi\n".to_owned()]);
+}
+
+#[tokio::test]
+async fn a_burst_of_moves_is_thinned_and_ends_where_the_pointer_stopped() {
+    let (server, env) = signed_in().await;
+    let s = open(&env);
+    connected(&s.h).await;
+    for x in 0..150 {
+        s.h.input(InputEvent::PointerMove { x, y: 100 });
+    }
+    s.h.input(InputEvent::PointerMove { x: 319, y: 239 });
+    until("the last move", || {
+        server.hid_events().last() == Some(&HidEvent::Move { x: 32767, y: 32767 })
+    })
+    .await;
+    assert!(
+        server.hid_events().len() < 100,
+        "{} moves sent",
+        server.hid_events().len()
+    );
+}
+
+#[tokio::test]
+async fn view_only_sends_nothing() {
+    let (server, env) = signed_in().await;
+    env.target.lock().unwrap().view_only = true;
+    let s = open(&env);
+    connected(&s.h).await;
+    s.h.input(InputEvent::Key {
+        usage: 0x04,
+        down: true,
+    });
+    s.h.input(InputEvent::PointerMove { x: 5, y: 5 });
+    s.h.input(InputEvent::Button {
+        button: MouseButton::Left,
+        down: true,
+    });
+    s.h.input(InputEvent::Scroll { dx: 0.0, dy: 50.0 });
+    s.h.input(InputEvent::Text { text: "x".into() });
+    tokio::time::sleep(Duration::from_millis(300)).await;
+    assert!(server.hid_events().is_empty());
+    assert!(server.printed().is_empty());
+}
+
+#[tokio::test]
+async fn text_that_cant_be_typed_is_a_notice() {
+    let (server, env) = signed_in().await;
+    let s = open(&env);
+    connected(&s.h).await;
+    server.expire_tokens();
+    s.h.input(InputEvent::Text { text: "x".into() });
+    let message = wait_for(&s.h, "a notice", |e| match e {
+        SessionEvent::Notice { message } => Some(message.clone()),
+        _ => None,
+    })
+    .await;
+    assert_eq!(
+        message,
+        "Halo couldn't type the text: the KVM's sign-in expired."
+    );
+    assert!(server.printed().is_empty());
+}
+
+#[tokio::test]
+async fn the_video_signal_is_reported_when_it_changes() {
+    let (server, env) = signed_in().await;
+    let s = open(&env);
+    connected(&s.h).await;
+    server.set_signal(false);
+    wait_for(&s.h, "no signal", |e| {
+        matches!(e, SessionEvent::VideoSignal { online: false }).then_some(())
+    })
+    .await;
+    server.set_signal(true);
+    wait_for(&s.h, "the signal back", |e| {
+        matches!(e, SessionEvent::VideoSignal { online: true }).then_some(())
+    })
+    .await;
+    // Quiet video is not a lost connection: the pings keep it alive.
+    tokio::time::sleep(Duration::from_millis(400)).await;
+    server.set_signal(false);
+    wait_for(&s.h, "no signal again", |e| {
+        matches!(e, SessionEvent::VideoSignal { online: false }).then_some(())
+    })
+    .await;
+}
+
+#[tokio::test]
+async fn a_silent_kvm_is_lost_and_the_session_recovers() {
+    let (server, env) = signed_in().await;
+    let s = open(&env);
+    connected(&s.h).await;
+    server.set_silent(true);
+    wait_for_state(
+        &s.h,
+        SessionState::Reconnecting {
+            attempt: 1,
+            next_retry_secs: 1,
+        },
+    )
+    .await;
+    server.set_silent(false);
+    s.h.reconnect();
+    wait_for_state(&s.h, SessionState::Connected).await;
+    assert_eq!(server.logins().len(), 1, "the token was reused");
+    frames_keep_landing(&s.fb).await;
+}
+
+#[tokio::test]
+async fn dropped_connections_reconnect_with_the_same_token_then_log_in_again_quietly() {
+    let (server, env) = signed_in().await;
+    let s = open(&env);
+    connected(&s.h).await;
+
+    server.drop_connections();
+    reconnecting_then_connected(&s.h).await;
+    assert_eq!(
+        server.logins().len(),
+        1,
+        "no new login while the token works"
+    );
+    frames_keep_landing(&s.fb).await;
+
+    server.expire_tokens();
+    server.drop_connections();
+    reconnecting_then_connected(&s.h).await;
+    assert_eq!(server.logins().len(), 2, "one quiet login");
+    assert!(server.logins().iter().all(|l| l.ok));
+    frames_keep_landing(&s.fb).await;
+}
+
+#[tokio::test]
+async fn a_typed_login_is_remembered_for_reconnects() {
+    let server = TestKvmd::start(Script::default()).await;
+    let env = Env::new(target(server.port(), None));
+    env.pin(server.port(), server.certificate_fingerprint());
+    let s = open(&env);
+    let SessionEvent::CredentialPrompt { prompt_id, .. } =
+        next_interesting(&s.h, "the login prompt").await
+    else {
+        panic!("expected the login prompt");
+    };
+    s.h.answer_credential(prompt_id, answer(USER, PASSWORD, false));
+    connected(&s.h).await;
+    assert!(
+        env.saved.lock().unwrap().is_empty(),
+        "the user said don't save"
+    );
+    server.expire_tokens();
+    server.drop_connections();
+    reconnecting_then_connected(&s.h).await;
+    assert_eq!(server.logins().len(), 2);
+}
+
+#[tokio::test]
+async fn a_changing_picture_size_resizes_the_framebuffer() {
+    let script = Script {
+        clip: Clip::Resize,
+        ..Script::default()
+    };
+    let (_server, env) = trusted(script, credential(USER, PASSWORD)).await;
+    let s = open(&env);
+    connected_at(&s.h, 160, 120).await;
+    wait_for(&s.h, "the second size", |e| {
+        (*e == SessionEvent::DesktopResized {
+            width: 168,
+            height: 100,
+        })
+        .then_some(())
+    })
+    .await;
+}
+
+#[tokio::test]
+async fn a_picture_that_wont_decode_asks_for_a_key_frame() {
+    // A slice with no key frame before it: the decoder needs one.
+    let unit = vec![0, 0, 0, 1, 0x41, 0x9a, 0x00, 0x00];
+    let script = Script {
+        clip: Clip::Custom(vec![unit]),
+        ..Script::default()
+    };
+    let (server, env) = trusted(script, credential(USER, PASSWORD)).await;
+    let s = open(&env);
+    assert_eq!(
+        next_interesting(&s.h, "connected").await,
+        SessionEvent::State(SessionState::Connected)
+    );
+    // The first request is the connect's own.
+    until("a second key frame request", || {
+        server.keyframe_requests() >= 2
+    })
+    .await;
+}
+
+#[tokio::test]
+async fn closing_signs_out_and_ends_the_decoder_thread() {
+    let (server, env) = signed_in().await;
+    let s = open_with(&env, Counted::boxed);
+    connected(&s.h).await;
+    assert_eq!(ALIVE.load(Ordering::SeqCst), 1);
+    s.h.close();
+    assert_eq!(closed(&s.h).await, CloseReason::UserClosed);
+    assert_eq!(server.logouts(), 1);
+    until("both sockets to close", || {
+        server.control_sockets() == 0 && server.media_sockets() == 0
+    })
+    .await;
+    until("the decoder thread to end", || {
+        ALIVE.load(Ordering::SeqCst) == 0
+    })
+    .await;
+}
+
+#[tokio::test]
+async fn a_device_that_cant_decode_closes_the_session() {
+    let (_server, env) = signed_in().await;
+    let s = open_with(&env, refusing);
+    assert_eq!(
+        closed(&s.h).await,
+        CloseReason::Unsupported("This device can't decode the KVM's video.".into())
+    );
+}
````

- [ ] **Step 2: Run the gate.** Run the per-task gate (Global Constraints), and run `cargo test -p halo-session --test pikvm --locked` five times in a row (each run takes about a second; none may fail).

Expected: everything passes; `cargo test --workspace --locked` reports 953 passing tests in total and none failing.

- [ ] **Step 3: Commit.** Delete `task-7.diff`, then:

```bash
git add Cargo.lock crates/ffi/src/session.rs crates/session/Cargo.toml crates/session/src/events.rs crates/session/src/lib.rs crates/session/src/pikvm.rs crates/session/src/proxmox.rs crates/session/src/trust.rs crates/session/tests/pikvm.rs
git commit -m "feat(session): PiKvmDriver — sign in, H.264 into the framebuffer, input and paste" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 8: FFI — open PiKVM tabs, capabilities, and the Swift API record


**Files:**
- Create: `crates/ffi/src/pikvm.rs`, `docs/superpowers/plans/2026-11-05-halo-ffi-pikvm-swift-api.txt`
- Modify: `crates/ffi/Cargo.toml`, `crates/ffi/src/{lib.rs,graphical.rs}`, `app/Halo/Library/Display.swift`, `app/Halo/Graphics/GraphicalSettings.swift`, `app/Halo/Sessions/SessionTab.swift`, `Cargo.lock`

**Interfaces:**
- **Consumes:** Task 7's driver and environment trait; Task 6's model and inspector.
- **Produces** (`ffi`):
  - `PiKvmEnv`: the resolved credential with inheritance, as RDP's and Proxmox's are; pins through the shared `find_pin`/`store_pin` with `Protocol::PiKvm`; typed logins saved as for VNC and RDP.
  - `open_graphical` routes PiKVM endpoints to `PiKvmDriver` with `halo_h264::platform_decoder` (through a private `open_graphical_with`, which the tests call with the stub).
  - `GraphicalSession::capabilities() -> GraphicalCapabilities { cursor_overlay, remote_resize, clipboard_sync, type_text }`: true, true, true, false for RDP, VNC, Screen Sharing and Proxmox (today's behaviour); false, false, false, true for PiKVM.
  - `pikvm_untypable_characters(text) -> Vec<String>`.
  - The Swift API record for Plan H2.
- **Produces** (app): only what keeps it compiling. `.piKvm` gets a title ("GL.iNet / PiKVM"), a symbol ("cpu") and the scaling key `pikvm.scaling`. `GraphicalSettings` reads the `pikvm.` fields. `.videoSignal` is ignored until H2. PiKVM is not offered in the protocol picker.

Spec §6.4. Paste into a PiKVM tab is the app's existing `graphical.input(event: .text(text:))`.

- [ ] **Step 1: Apply the change.** Save this diff to `task-8.diff` and run `git apply task-8.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/Cargo.lock b/Cargo.lock
index fc3d33e..b2e5fe8 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1533,6 +1533,9 @@ dependencies = [
  "halo-core-store",
  "halo-core-vault",
  "halo-framebuffer",
+ "halo-h264",
+ "halo-pikvm-testserver",
+ "halo-proto-pikvm",
  "halo-proto-proxmox",
  "halo-proto-ssh",
  "halo-proxmox-testserver",
diff --git a/app/Halo/Graphics/GraphicalSettings.swift b/app/Halo/Graphics/GraphicalSettings.swift
index 309e129..a053f80 100644
--- a/app/Halo/Graphics/GraphicalSettings.swift
+++ b/app/Halo/Graphics/GraphicalSettings.swift
@@ -40,7 +40,7 @@ struct GraphicalSettings: Equatable {
         var phoneResolution: RdpResolution?
         for field in model.sections.flatMap(\.fields) {
             let key = field.key.split(separator: ".", maxSplits: 1).last.map(String.init) ?? ""
-            guard ["rdp.", "vnc.", "screen_sharing.", "proxmox."].contains(where: field.key.hasPrefix) else { continue }
+            guard ["rdp.", "vnc.", "screen_sharing.", "proxmox.", "pikvm."].contains(where: field.key.hasPrefix) else { continue }
             switch (key, field.value) {
             case ("scaling", .choice(let id)):
                 scaling = DisplayMode(rawValue: id) ?? .smartSizing
@@ -74,6 +74,7 @@ struct GraphicalSettings: Equatable {
         case .screenSharing: "screen_sharing.scaling"
         case .rdp: "rdp.scaling"
         case .proxmox: "proxmox.scaling"
+        case .piKvm: "pikvm.scaling"
         case .ssh: nil
         }
     }
diff --git a/app/Halo/Library/Display.swift b/app/Halo/Library/Display.swift
index 401eba5..f25f65d 100644
--- a/app/Halo/Library/Display.swift
+++ b/app/Halo/Library/Display.swift
@@ -10,6 +10,7 @@ extension ProtocolTag {
         case .vnc: "VNC"
         case .screenSharing: "Screen Sharing"
         case .proxmox: "Proxmox Console"
+        case .piKvm: "GL.iNet / PiKVM"
         }
     }
 
@@ -20,6 +21,7 @@ extension ProtocolTag {
         case .vnc: "display"
         case .screenSharing: "macwindow"
         case .proxmox: "server.rack"
+        case .piKvm: "cpu"
         }
     }
 }
diff --git a/app/Halo/Sessions/SessionTab.swift b/app/Halo/Sessions/SessionTab.swift
index 31bce0c..2a280d2 100644
--- a/app/Halo/Sessions/SessionTab.swift
+++ b/app/Halo/Sessions/SessionTab.swift
@@ -262,6 +262,9 @@ final class SessionTab: Identifiable {
             graphics?.remoteClipboard(text, isFront: isFront())
         case .bell:
             onBell?()
+        case .videoSignal:
+            // Plan H2 shows the no-signal overlay.
+            break
         case .closed(let reason):
             prompt = nil
             session = nil
diff --git a/crates/ffi/Cargo.toml b/crates/ffi/Cargo.toml
index 734baf5..08923e9 100644
--- a/crates/ffi/Cargo.toml
+++ b/crates/ffi/Cargo.toml
@@ -19,6 +19,8 @@ halo-core-vault.workspace = true
 halo-core-store.workspace = true
 halo-proto-ssh.workspace = true
 halo-proto-proxmox.workspace = true
+halo-proto-pikvm.workspace = true
+halo-h264.workspace = true
 halo-session.workspace = true
 halo-framebuffer.workspace = true
 uniffi.workspace = true
@@ -33,6 +35,7 @@ halo-ssh-testserver.workspace = true
 halo-vnc-testserver.workspace = true
 halo-rdp-testserver.workspace = true
 halo-proxmox-testserver.workspace = true
+halo-pikvm-testserver.workspace = true
 tempfile.workspace = true
 tokio.workspace = true
 
diff --git a/crates/ffi/src/graphical.rs b/crates/ffi/src/graphical.rs
index 9a73d49..2d460f2 100644
--- a/crates/ffi/src/graphical.rs
+++ b/crates/ffi/src/graphical.rs
@@ -13,6 +13,7 @@ use zeroize::Zeroizing;
 
 use crate::error::HaloError;
 use crate::halo_core::{ChangeSet, HaloCore};
+use crate::pikvm::{resolve_pikvm, PiKvmEnv};
 use crate::proxmox::{resolve_proxmox, PowerActionRecord, ProxmoxEnv};
 use crate::rdp::{resolve_rdp, RdpEnv};
 use crate::session::{
@@ -100,11 +101,47 @@ pub struct AudioChunk {
     pub pcm: Vec<u8>,
 }
 
-/// One open RDP, VNC, Screen Sharing or Proxmox Console session. Dropping it closes the connection.
+/// What a graphical session's remote end can do, for the app to read once
+/// when the session opens.
+#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
+pub struct GraphicalCapabilities {
+    /// The remote end sends its pointer, so the app draws it over the picture.
+    pub cursor_overlay: bool,
+    /// `request_size` changes the remote desktop's size.
+    pub remote_resize: bool,
+    /// `send_clipboard` and `SessionEvent::Clipboard` share the clipboard.
+    pub clipboard_sync: bool,
+    /// Pasting types the text as key presses, which can skip characters
+    /// (`pikvm_untypable_characters`), so the app confirms it first.
+    pub type_text: bool,
+}
+
+impl GraphicalCapabilities {
+    /// RDP, VNC, Screen Sharing and Proxmox Console.
+    const DESKTOP: Self = Self {
+        cursor_overlay: true,
+        remote_resize: true,
+        clipboard_sync: true,
+        type_text: false,
+    };
+
+    /// GL.iNet / PiKVM: the KVM draws its own pointer into the picture, keeps
+    /// the target's size, and can only type text.
+    const KVM: Self = Self {
+        cursor_overlay: false,
+        remote_resize: false,
+        clipboard_sync: false,
+        type_text: true,
+    };
+}
+
+/// One open RDP, VNC, Screen Sharing, Proxmox Console or GL.iNet / PiKVM
+/// session. Dropping it closes the connection.
 #[derive(uniffi::Object)]
 pub struct GraphicalSession {
     handle: hs::SessionHandle,
     fb: Arc<Framebuffer>,
+    capabilities: GraphicalCapabilities,
     /// RDP only: sound waiting for the app.
     audio: Option<Arc<hs::AudioQueue>>,
 }
@@ -119,6 +156,11 @@ impl Drop for GraphicalSession {
 
 #[uniffi::export]
 impl GraphicalSession {
+    /// What the remote end supports; fixed for the session's life.
+    pub fn capabilities(&self) -> GraphicalCapabilities {
+        self.capabilities
+    }
+
     /// The next event. After `Closed`, returns `Closed` again forever.
     pub async fn next_event(&self) -> SessionEvent {
         let event = self.handle.next_event().await;
@@ -201,7 +243,7 @@ impl GraphicalSession {
     }
 }
 
-fn vnc_credential(c: &Credential) -> Option<VncCredential> {
+pub(crate) fn vnc_credential(c: &Credential) -> Option<VncCredential> {
     match &c.secret {
         CredentialSecret::Password { password } => Some(VncCredential {
             username: c.username.clone(),
@@ -353,13 +395,27 @@ impl VncEnvironment for GraphicalEnv {
 
 #[uniffi::export]
 impl HaloCore {
-    /// Opens an RDP, VNC or Screen Sharing connection by its endpoint id.
-    /// The first event is `State { Connecting }`; `DesktopResized` follows
-    /// sign-in. `view` sets RDP's first desktop size, scale and keyboard.
+    /// Opens an RDP, VNC, Screen Sharing, Proxmox or GL.iNet / PiKVM
+    /// connection by its endpoint id. The first event is
+    /// `State { Connecting }`; `DesktopResized` follows sign-in. `view` sets
+    /// RDP's first desktop size, scale and keyboard.
     pub fn open_graphical(
         self: Arc<Self>,
         endpoint_id: String,
         view: GraphicalOpen,
+    ) -> Result<Arc<GraphicalSession>, HaloError> {
+        self.open_graphical_with(endpoint_id, view, halo_h264::platform_decoder)
+    }
+}
+
+impl HaloCore {
+    /// [`open_graphical`](Self::open_graphical), where a GL.iNet / PiKVM
+    /// session decodes its video with `decoder`. Tests pass a stand-in.
+    fn open_graphical_with(
+        self: Arc<Self>,
+        endpoint_id: String,
+        view: GraphicalOpen,
+        decoder: hs::DecoderFactory,
     ) -> Result<Arc<GraphicalSession>, HaloError> {
         let endpoint = parse_id(&endpoint_id)?;
         let (host, protocol) = self.read(|tree, creds| {
@@ -373,11 +429,9 @@ impl HaloCore {
                     resolve_proxmox(tree, creds, host, endpoint)?;
                     return Ok((host, Protocol::Proxmox));
                 }
-                // Until the PiKVM driver is wired in.
                 EffectiveSettings::PiKvm(_) => {
-                    return Err(HaloError::invalid(
-                        "GL.iNet / PiKVM sessions aren't available yet.",
-                    ));
+                    resolve_pikvm(tree, creds, host, endpoint)?;
+                    return Ok((host, Protocol::PiKvm));
                 }
                 _ => {}
             }
@@ -408,6 +462,7 @@ impl HaloCore {
             return Ok(Arc::new(GraphicalSession {
                 handle,
                 fb,
+                capabilities: GraphicalCapabilities::DESKTOP,
                 audio: Some(audio),
             }));
         }
@@ -428,6 +483,22 @@ impl HaloCore {
             return Ok(Arc::new(GraphicalSession {
                 handle,
                 fb,
+                capabilities: GraphicalCapabilities::DESKTOP,
+                audio: None,
+            }));
+        }
+        if protocol == Protocol::PiKvm {
+            let env = Arc::new(PiKvmEnv {
+                core: Arc::downgrade(&self),
+                host,
+                endpoint,
+            });
+            let driver = hs::PiKvmDriver::new(env, fb.clone()).with_decoder(decoder);
+            let handle = manager.open(driver, hs::TermSize::DEFAULT);
+            return Ok(Arc::new(GraphicalSession {
+                handle,
+                fb,
+                capabilities: GraphicalCapabilities::KVM,
                 audio: None,
             }));
         }
@@ -441,6 +512,7 @@ impl HaloCore {
         Ok(Arc::new(GraphicalSession {
             handle,
             fb,
+            capabilities: GraphicalCapabilities::DESKTOP,
             audio: None,
         }))
     }
@@ -511,20 +583,166 @@ mod tests {
         }
     }
 
+    fn stub_decoder() -> Box<dyn halo_h264::H264Decoder> {
+        Box::new(halo_h264::StubDecoder::new())
+    }
+
     #[test]
-    fn open_graphical_refuses_pikvm_until_its_driver_exists() {
+    fn each_protocol_reports_its_capabilities() {
+        assert_eq!(
+            GraphicalCapabilities::DESKTOP,
+            GraphicalCapabilities {
+                cursor_overlay: true,
+                remote_resize: true,
+                clipboard_sync: true,
+                type_text: false,
+            }
+        );
+        assert_eq!(
+            GraphicalCapabilities::KVM,
+            GraphicalCapabilities {
+                cursor_overlay: false,
+                remote_resize: false,
+                clipboard_sync: false,
+                type_text: true,
+            }
+        );
+    }
+
+    #[tokio::test(flavor = "multi_thread")]
+    async fn pikvm_end_to_end_pins_the_certificate_and_shows_the_picture() {
+        use halo_pikvm_testserver::{HidEvent, Script, TestKvmd, PASSWORD, USER};
+        let server = TestKvmd::start(Script::default()).await;
         let (_d, core) = unlocked_test_core();
-        let (_, kvm) = add_host(&core, 443, Protocol::PiKvm, None);
-        let err = core
+        let saved = Credential {
+            id: Uuid::new_v4(),
+            name: "kvm".into(),
+            username: USER.into(),
+            domain: None,
+            secret: CredentialSecret::Password {
+                password: SecretText::new(PASSWORD),
+            },
+        };
+        let (_, endpoint) = add_host(&core, server.port(), Protocol::PiKvm, Some(saved));
+        let s = core
             .clone()
-            .open_graphical(kvm.to_string(), view())
-            .err()
+            .open_graphical_with(endpoint.to_string(), view(), stub_decoder)
             .unwrap();
-        assert_eq!(err.kind(), ErrorKind::Invalid);
+        assert_eq!(s.capabilities(), GraphicalCapabilities::KVM);
+
+        let SessionEvent::CertificatePrompt {
+            prompt_id, kind, ..
+        } = next(&s).await
+        else {
+            panic!("expected the certificate prompt");
+        };
+        assert_eq!(kind, crate::session::CertificateKind::New);
+        s.answer_trust(prompt_id, true);
+        assert_eq!(
+            next(&s).await,
+            SessionEvent::State {
+                state: SessionState::Connected
+            }
+        );
+        loop {
+            if let SessionEvent::DesktopResized { width, height } = next(&s).await {
+                assert_eq!((width, height), (320, 240));
+                break;
+            }
+        }
+        let pin = core
+            .with_repo(|repo, now| {
+                repo.find_pinned_cert("127.0.0.1", server.port(), Protocol::PiKvm, now)
+                    .map_err(HaloError::from_repo)
+            })
+            .unwrap()
+            .expect("the certificate is pinned");
+        assert_eq!(pin.protocol, Protocol::PiKvm);
+        assert_eq!(pin.sha256, server.certificate_fingerprint());
+
+        // Paste types the text through the KVM's print endpoint.
+        s.input(InputEvent::Text {
+            text: "hello\r\n".into(),
+        });
+        for _ in 0..200 {
+            if !server.printed().is_empty() {
+                break;
+            }
+            tokio::time::sleep(Duration::from_millis(10)).await;
+        }
+        assert_eq!(server.printed(), ["hello\n"]);
+        s.input(InputEvent::Key {
+            usage: 0x04,
+            down: true,
+        });
+        for _ in 0..200 {
+            if !server.hid_events().is_empty() {
+                break;
+            }
+            tokio::time::sleep(Duration::from_millis(10)).await;
+        }
+        assert_eq!(
+            server.hid_events(),
+            [HidEvent::Key {
+                name: "KeyA".into(),
+                down: true
+            }]
+        );
+        s.close();
+    }
+
+    #[tokio::test(flavor = "multi_thread")]
+    async fn a_typed_pikvm_login_is_saved_as_a_credential() {
+        use halo_pikvm_testserver::{Script, TestKvmd, PASSWORD, USER};
+        let server = TestKvmd::start(Script::default()).await;
+        let (_d, core) = unlocked_test_core();
+        let (host, endpoint) = add_host(&core, server.port(), Protocol::PiKvm, None);
+        let s = core
+            .clone()
+            .open_graphical_with(endpoint.to_string(), view(), stub_decoder)
+            .unwrap();
+        let SessionEvent::CertificatePrompt { prompt_id, .. } = next(&s).await else {
+            panic!("expected the certificate prompt");
+        };
+        s.answer_trust(prompt_id, true);
+        let SessionEvent::CredentialPrompt { prompt_id, .. } = next(&s).await else {
+            panic!("expected a login prompt");
+        };
+        s.answer_credential(
+            prompt_id,
+            Some(CredentialAnswer {
+                username: USER.into(),
+                secret: PASSWORD.into(),
+                save: true,
+            }),
+        );
         assert_eq!(
-            err.to_string(),
-            "GL.iNet / PiKVM sessions aren't available yet."
+            next(&s).await,
+            SessionEvent::State {
+                state: SessionState::Connected
+            }
         );
+        let (name, user, pw) = core
+            .read(|tree, creds| {
+                let h = tree.get(host).unwrap().as_host().unwrap();
+                assert_eq!(h.credential, CredRef::Inherit);
+                let CredRef::Saved(id) = h.endpoints[&endpoint].credential else {
+                    panic!("no credential set on the connection");
+                };
+                let c = &creds[&id];
+                let CredentialSecret::Password { password } = &c.secret else {
+                    panic!("not a password");
+                };
+                Ok((
+                    c.name.clone(),
+                    c.username.clone(),
+                    password.expose().to_owned(),
+                ))
+            })
+            .unwrap();
+        assert_eq!(name, format!("{USER}@127.0.0.1"));
+        assert_eq!((user.as_str(), pw.as_str()), (USER, PASSWORD));
+        s.close();
     }
 
     #[test]
diff --git a/crates/ffi/src/lib.rs b/crates/ffi/src/lib.rs
index d54ac66..a360060 100644
--- a/crates/ffi/src/lib.rs
+++ b/crates/ffi/src/lib.rs
@@ -13,6 +13,7 @@ mod graphical;
 mod halo_core;
 mod inspector;
 mod keys;
+mod pikvm;
 mod proxmox;
 mod rdp;
 mod session;
@@ -25,7 +26,9 @@ pub use backup::{recover_backup, SnapshotInfo};
 pub use credentials::{CredKindTag, CredentialInput, CredentialRow, CredentialUpdate, SecretInput};
 pub use error::{ErrorKind, HaloError};
 pub use fb::{halo_fb_ack_epoch, halo_fb_lock, halo_fb_release, halo_fb_unlock, HaloFb, HaloRect};
-pub use graphical::{AudioChunk, GraphicalOpen, GraphicalSession, InputEvent, MouseButton};
+pub use graphical::{
+    AudioChunk, GraphicalCapabilities, GraphicalOpen, GraphicalSession, InputEvent, MouseButton,
+};
 pub use halo_core::{
     ChangeSet, CoreListener, CoreStatus, HaloCore, KeyHandoff, NewVaultInfo, VaultState,
 };
@@ -34,6 +37,7 @@ pub use inspector::{
     InspectorModel, InspectorSection, OriginModel, Target,
 };
 pub use keys::SshPublicKeyInfo;
+pub use pikvm::pikvm_untypable_characters;
 pub use proxmox::{GuestSummaryRecord, PowerActionRecord, ProxmoxListError, ServerCertificate};
 pub use session::{
     CertificateKind, CloseReason, CredentialAnswer, CredentialPromptKind, InsecureKind,
diff --git a/crates/ffi/src/pikvm.rs b/crates/ffi/src/pikvm.rs
new file mode 100644
index 0000000..223f043
--- /dev/null
+++ b/crates/ffi/src/pikvm.rs
@@ -0,0 +1,230 @@
+//! The vault as a GL.iNet / PiKVM session sees it: the connection's settings
+//! and web login, pinned certificates, and saving what the user typed, plus
+//! the check the app runs before it types the clipboard.
+
+use std::sync::{Arc, Weak};
+
+use halo_core_model::{CredRef, Credential, EffectiveSettings, Protocol, Tree};
+use halo_proto_pikvm::input::{normalize_newlines, untypable};
+use halo_proto_ssh::Typed;
+use halo_session as hs;
+use halo_session::{EnvError, SaveOffer};
+use uuid::Uuid;
+
+use crate::error::HaloError;
+use crate::graphical::vnc_credential;
+use crate::halo_core::{ChangeSet, HaloCore};
+use crate::rdp::{find_pin, store_pin};
+use crate::session::{env_error, is_password, openable, own_credential, save_typed};
+
+/// Resolves one GL.iNet / PiKVM connection. Runs under the core lock. Like
+/// RDP, the web login is the resolved credential, inherited or not.
+pub(crate) fn resolve_pikvm(
+    tree: &Tree,
+    credentials: &std::collections::BTreeMap<Uuid, Credential>,
+    host: Uuid,
+    endpoint: Uuid,
+) -> Result<hs::PiKvmTarget, HaloError> {
+    let (eff, address) = openable(tree, host, endpoint)?;
+    let EffectiveSettings::PiKvm(p) = &eff.settings else {
+        return Err(HaloError::invalid(
+            "This isn't a GL.iNet / PiKVM connection.",
+        ));
+    };
+    let credential = match eff.credential.value {
+        CredRef::Saved(id) => credentials.get(&id).and_then(vnc_credential),
+        _ => None,
+    };
+    let own = own_credential(eff.credential.origin, eff.credential.value)
+        .and_then(|id| credentials.get(&id));
+    Ok(hs::PiKvmTarget {
+        host: address,
+        port: eff.port.value,
+        view_only: p.view_only.value,
+        credential,
+        save: SaveOffer {
+            can_save: true,
+            replaces: is_password(own),
+        },
+    })
+}
+
+pub(crate) struct PiKvmEnv {
+    pub(crate) core: Weak<HaloCore>,
+    pub(crate) host: Uuid,
+    pub(crate) endpoint: Uuid,
+}
+
+impl PiKvmEnv {
+    fn core(&self) -> Result<Arc<HaloCore>, EnvError> {
+        self.core
+            .upgrade()
+            .ok_or_else(|| EnvError::Other("Halo has closed.".into()))
+    }
+}
+
+impl hs::PiKvmEnvironment for PiKvmEnv {
+    fn resolve(&self) -> Result<hs::PiKvmTarget, EnvError> {
+        self.core()?
+            .read(|tree, creds| resolve_pikvm(tree, creds, self.host, self.endpoint))
+            .map_err(env_error)
+    }
+
+    fn pinned_cert(&self, host: &str, port: u16) -> Result<Option<hs::PinnedCertInfo>, EnvError> {
+        find_pin(&*self.core()?, host, port, Protocol::PiKvm).map_err(env_error)
+    }
+
+    fn pin_cert(&self, host: &str, port: u16, cert: &hs::CertInfo) -> Result<(), EnvError> {
+        store_pin(&*self.core()?, Protocol::PiKvm, host, port, cert).map_err(env_error)
+    }
+
+    fn save_typed(&self, typed: &hs::PiKvmCredential) -> Result<(), EnvError> {
+        let (host, endpoint) = (self.host, self.endpoint);
+        let typed = Typed::Password {
+            username: typed.username.clone(),
+            password: typed.password.clone(),
+        };
+        self.core()?
+            .write(move |repo, tree, credentials, now| {
+                save_typed(repo, tree, credentials, host, endpoint, true, typed, now)?;
+                Ok((
+                    (),
+                    ChangeSet {
+                        nodes: vec![host.to_string()],
+                        credentials: true,
+                        ..ChangeSet::default()
+                    },
+                ))
+            })
+            .map_err(env_error)
+    }
+}
+
+/// The characters of `text` a GL.iNet / PiKVM can't type (anything but
+/// printable ASCII, line breaks and tabs), each once as a one-character
+/// string, in order of first appearance. The app lists them before it types
+/// the clipboard; typing skips them.
+#[uniffi::export]
+pub fn pikvm_untypable_characters(text: String) -> Vec<String> {
+    untypable(&normalize_newlines(&text))
+        .into_iter()
+        .map(String::from)
+        .collect()
+}
+
+#[cfg(test)]
+mod tests {
+    use halo_core_model::{
+        CredentialSecret, Endpoint, Inheritable, Node, ProtocolSettings, SecretText,
+    };
+
+    use super::*;
+    use crate::halo_core::unlocked_test_core;
+
+    fn password(name: &str) -> Credential {
+        Credential {
+            id: Uuid::new_v4(),
+            name: name.into(),
+            username: "admin".into(),
+            domain: None,
+            secret: CredentialSecret::Password {
+                password: SecretText::new(name),
+            },
+        }
+    }
+
+    /// A host with one PiKVM connection; `credential` is set on the host.
+    fn add_kvm(core: &HaloCore, credential: Option<Credential>) -> (Uuid, Uuid) {
+        core.write(move |repo, tree, creds, now| {
+            let mut node = Node::new_host("kvm", None, "a", " 192.168.8.2 ");
+            let host = node.as_host_mut().unwrap();
+            if let Some(c) = credential {
+                repo.save_credential(&c, now).unwrap();
+                host.credential = CredRef::Saved(c.id);
+                creds.insert(c.id, c);
+            }
+            let endpoint = host.add_endpoint(Endpoint::new(ProtocolSettings::new_default(
+                Protocol::PiKvm,
+            )));
+            repo.save_node(&node, now).unwrap();
+            let ids = (node.id, endpoint);
+            tree.upsert(node);
+            Ok((ids, ChangeSet::default()))
+        })
+        .unwrap()
+    }
+
+    #[test]
+    fn a_connection_resolves_with_its_inherited_login() {
+        let (_d, core) = unlocked_test_core();
+        let (host, endpoint) = add_kvm(&core, Some(password("s3cret")));
+        let target = core
+            .read(|tree, creds| resolve_pikvm(tree, creds, host, endpoint))
+            .unwrap();
+        assert_eq!((target.host.as_str(), target.port), ("192.168.8.2", 443));
+        assert!(!target.view_only);
+        let login = target.credential.unwrap();
+        assert_eq!(
+            (login.username.as_str(), login.password.as_str()),
+            ("admin", "s3cret")
+        );
+        assert!(target.save.can_save && target.save.replaces);
+    }
+
+    #[test]
+    fn view_only_and_a_missing_login_resolve_too() {
+        let (_d, core) = unlocked_test_core();
+        let (host, endpoint) = add_kvm(&core, None);
+        core.write(|repo, tree, _creds, now| {
+            let mut node = tree.get(host).unwrap().clone();
+            let h = node.as_host_mut().unwrap();
+            let ProtocolSettings::PiKvm(settings) =
+                &mut h.endpoints.get_mut(&endpoint).unwrap().settings
+            else {
+                panic!("not a PiKVM connection");
+            };
+            settings.view_only = Inheritable::Value(true);
+            repo.save_node(&node, now).unwrap();
+            tree.upsert(node);
+            Ok(((), ChangeSet::default()))
+        })
+        .unwrap();
+        let target = core
+            .read(|tree, creds| resolve_pikvm(tree, creds, host, endpoint))
+            .unwrap();
+        assert!(target.view_only);
+        assert!(target.credential.is_none());
+        assert!(!target.save.replaces);
+    }
+
+    #[test]
+    fn another_protocol_is_not_a_pikvm_connection() {
+        let (_d, core) = unlocked_test_core();
+        let (host, endpoint) = core
+            .write(move |repo, tree, _creds, now| {
+                let mut node = Node::new_host("pc", None, "a", "pc");
+                let endpoint = node
+                    .as_host_mut()
+                    .unwrap()
+                    .add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Rdp)));
+                repo.save_node(&node, now).unwrap();
+                let ids = (node.id, endpoint);
+                tree.upsert(node);
+                Ok((ids, ChangeSet::default()))
+            })
+            .unwrap();
+        let err = core
+            .read(|tree, creds| resolve_pikvm(tree, creds, host, endpoint))
+            .unwrap_err();
+        assert_eq!(err.to_string(), "This isn't a GL.iNet / PiKVM connection.");
+    }
+
+    #[test]
+    fn untypable_characters_come_back_once_each_in_order() {
+        assert_eq!(
+            pikvm_untypable_characters("caf\u{e9}\r\n\u{1f600} \u{e9}\u{4e2d}".into()),
+            ["\u{e9}", "\u{1f600}", "\u{4e2d}"]
+        );
+        assert!(pikvm_untypable_characters("plain\ttext\r\nlines".into()).is_empty());
+    }
+}
diff --git a/docs/superpowers/plans/2026-11-05-halo-ffi-pikvm-swift-api.txt b/docs/superpowers/plans/2026-11-05-halo-ffi-pikvm-swift-api.txt
new file mode 100644
index 0000000..d456ab1
--- /dev/null
+++ b/docs/superpowers/plans/2026-11-05-halo-ffi-pikvm-swift-api.txt
@@ -0,0 +1,19 @@
+881:    func capabilities()  -> GraphicalCapabilities
+1010:open func capabilities() -> GraphicalCapabilities  {
+3986:public struct GraphicalCapabilities: Equatable, Hashable {
+3990:    public var cursorOverlay: Bool
+3994:    public var remoteResize: Bool
+3998:    public var clipboardSync: Bool
+4003:    public var typeText: Bool
+4007:    public init(
+4033:extension GraphicalCapabilities: Sendable {}
+7561:    case piKvm
+7593:        case 6: return .piKvm
+7623:        case .piKvm:
+7959:    case videoSignal(online: Bool
+8152:        case let .videoSignal(online):
+9350:public func pikvmUntypableCharacters(text: String) -> [String]  {
+# Not generated Swift: values the inspector model carries (crates/ffi/src/inspector.rs).
+# Protocol title in the inspector: GL.iNet / PiKVM (the app's ProtocolTag.title says the same).
+# Field ids: pikvm.view_only (Toggle), pikvm.scaling (Choice, as the other protocols' scaling).
+# Credential and port are the endpoint's own fields; the default port is 443.
````

- [ ] **Step 2: Run the gate.** Run the per-task gate (Global Constraints).

Expected: everything passes; `cargo test --workspace --locked` reports 959 passing tests in total and none failing.

- [ ] **Step 3: Commit.** Delete `task-8.diff`, then:

```bash
git add Cargo.lock app/Halo/Graphics/GraphicalSettings.swift app/Halo/Library/Display.swift app/Halo/Sessions/SessionTab.swift crates/ffi/Cargo.toml crates/ffi/src/graphical.rs crates/ffi/src/lib.rs crates/ffi/src/pikvm.rs docs/superpowers/plans/2026-11-05-halo-ffi-pikvm-swift-api.txt
git commit -m "feat(ffi): open GL.iNet / PiKVM tabs; capabilities; the Swift API record" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```


- [ ] **Step 4: Build the app.** Run `scripts/build-xcframework.sh`; expect it to end with `built …/HaloCore.xcframework`. Then, as CI does:

```bash
xcodegen generate --spec app/project.yml
xcodebuild test -project app/Halo.xcodeproj -scheme Halo -destination 'platform=macOS' -only-testing:HaloTests -skipPackagePluginValidation CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual DEVELOPMENT_TEAM= HALO_MAC_ENTITLEMENTS=Halo/Resources/Halo-macOS-adhoc.entitlements
xcodebuild build-for-testing -project app/Halo.xcodeproj -scheme Halo -destination 'platform=iOS Simulator,name=iPhone 17 Pro' -skipPackagePluginValidation CODE_SIGNING_ALLOWED=NO
```

Expected: `TEST SUCCEEDED` with 207 tests (4 skipped), `TEST BUILD SUCCEEDED`, and no `warning:` lines for files under `app/Halo/`. The existing `ActorIsolatedCall` warnings in `app/HaloTests/CredentialFormTests.swift` are not new.

---

### Task 9: CI, the `capture` example, and the spec's record of changes


**Files:**
- Create: `crates/proto-pikvm/src/capture.rs`, `crates/proto-pikvm/examples/capture.rs`, `crates/proto-pikvm/tests/{capture.rs,fixtures.rs,common/mod.rs}`, `crates/proto-pikvm/tests/fixtures/README.md`
- Modify: `.gitea/workflows/ci.yml`, `crates/proto-pikvm/{Cargo.toml,src/lib.rs,src/api.rs,src/socket.rs}`, `crates/pikvm-testserver/{src/lib.rs,tests/server.rs}`, `docs/superpowers/specs/2026-11-05-halo-pikvm-design.md`, `Cargo.lock`

**Interfaces:**
- **Consumes:** Task 5's client; Task 4's test server; Task 1's `parse_sps` and Task 2's decoder (for the fixture checks).
- **Produces:**
  - Feature `capture` in `proto-pikvm` (never in the app): `redact_info`, `RawSocket`, `VideoRecording`, `CaptureConfig { host, port, user, password, fingerprint, seconds }` (no `Debug`), `Summary`, and `record(config, out_dir) -> Result<Summary, String>`, which signs in, writes `info.json` (redacted), `media-event.json`, `streamer-event.json`, `video.h264` and `video-index.json`, and always signs out.
  - `examples/capture.rs`: reads `PIKVM_HOST`, `PIKVM_PORT` (443), `PIKVM_USER`, `PIKVM_PASSWORD`, `PIKVM_FINGERPRINT` and `PIKVM_SECONDS` (3) from `~/.config/halo-spikes/.env`. Without a fingerprint it prints the certificate and sends nothing.
  - `tests/fixtures.rs` checks whatever has been recorded (none yet; it passes with a note), and `tests/capture.rs` runs `record` against `TestKvmd`. The test server gains a kvmd-shaped `GET /api/info` with made-up identity values.
  - CI: the Linux job tests and lints the `capture` feature; the macOS job gains `Test (Rust, Apple-only decoder)` (`cargo test --locked -p halo-h264 -p halo-session -p halo-ffi -p halo-proto-pikvm`, about 23 s warm), and builds and starts `test-kvmd` on 127.0.0.1:8443 for Plan H2's UI tests.
  - Spec §12 "Changes made while planning H1", and §1.3's Input and Tests rows corrected.

Spec §9 and §10. While planning, the example was run end to end against `test-kvmd` with a temporary `HOME` holding a test-only `.env`. It printed kvmd 4.82, `42E01F`, 320x240 and 31 frames (6 key frames), wrote the five files, and `tests/fixtures.rs` decoded all 31 pictures with VideoToolbox. The files were then deleted, because Task 10 records the real ones.

- [ ] **Step 1: Apply the change.** Save this diff to `task-9.diff` and run `git apply task-9.diff`. If it doesn't apply cleanly, stop and report.

````diff
diff --git a/.gitea/workflows/ci.yml b/.gitea/workflows/ci.yml
index b712593..aa8de8d 100644
--- a/.gitea/workflows/ci.yml
+++ b/.gitea/workflows/ci.yml
@@ -47,6 +47,9 @@ jobs:
       # The Proxmox capture feature (raw fixtures, redaction) is off by default.
       - run: cargo test -p halo-proto-proxmox --features capture --locked
       - run: cargo clippy -p halo-proto-proxmox --all-targets --features capture --locked -- -D warnings
+      # The same for the GL.iNet / PiKVM capture feature (raw frames, redaction, recording).
+      - run: cargo test -p halo-proto-pikvm --features capture --locked
+      - run: cargo clippy -p halo-proto-pikvm --all-targets --features capture --locked -- -D warnings
 
   apple:
     # Runs alongside the rust job (a different machine) rather than after it.
@@ -126,33 +129,44 @@ jobs:
           export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
           rustup show active-toolchain || rustup default stable
           rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-darwin
+      - name: Test (Rust, Apple-only decoder)
+        # The VideoToolbox decoder and everything that runs it (the PiKVM driver, the FFI) only
+        # build and test on Apple targets, so the Linux job never sees them.
+        run: |
+          export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
+          cargo test --locked -p halo-h264 -p halo-session -p halo-ffi -p halo-proto-pikvm
       - name: XcodeGen
         run: command -v xcodegen >/dev/null 2>&1 || brew install xcodegen
       - name: Build XCFramework
         run: scripts/build-xcframework.sh
-      - name: Build test-sshd, test-vncd, test-rdpd and test-pved
+      - name: Build test-sshd, test-vncd, test-rdpd, test-pved and test-kvmd
         run: |
           export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
           cargo build --locked -p halo-ssh-testserver --bin test-sshd -p halo-vnc-testserver --bin test-vncd \
-            -p halo-rdp-testserver --bin test-rdpd -p halo-proxmox-testserver --bin test-pved
-      - name: Start test-sshd, test-vncd, test-rdpd and test-pved
+            -p halo-rdp-testserver --bin test-rdpd -p halo-proxmox-testserver --bin test-pved \
+            -p halo-pikvm-testserver --bin test-kvmd
+      - name: Start test-sshd, test-vncd, test-rdpd, test-pved and test-kvmd
         # UI and session tests sign in to them (the simulator shares this network): test-sshd on
         # 127.0.0.1:2222, test-vncd on 127.0.0.1:5959 with the log the UI tests read on 5960, and
         # test-rdpd on 127.0.0.1:3390 with its log on 3391 (3392 rotates its certificate, so don't probe it),
-        # and test-pved on 127.0.0.1:8007 with its log on 8008 (8009 rotates its certificate, so don't probe it).
+        # test-pved on 127.0.0.1:8007 with its log on 8008 (8009 rotates its certificate, so don't probe it),
+        # and test-kvmd on 127.0.0.1:8443 (ready when it prints its "listening" line).
         run: |
           mkdir -p build
           nohup target/debug/test-sshd --port 2222 > build/test-sshd.log 2>&1 &
           nohup target/debug/test-vncd --port 5959 > build/test-vncd.log 2>&1 &
           nohup target/debug/test-rdpd --port 3390 > build/test-rdpd.log 2>&1 &
           nohup target/debug/test-pved --port 8007 > build/test-pved.log 2>&1 &
+          nohup target/debug/test-kvmd --port 8443 > build/test-kvmd.log 2>&1 &
           for i in $(seq 1 40); do
             nc -z 127.0.0.1 2222 && nc -z 127.0.0.1 5959 && nc -z 127.0.0.1 5960 \
               && nc -z 127.0.0.1 3390 && nc -z 127.0.0.1 3391 \
-              && nc -z 127.0.0.1 8007 && nc -z 127.0.0.1 8008 && exit 0
+              && nc -z 127.0.0.1 8007 && nc -z 127.0.0.1 8008 \
+              && grep -q "test-kvmd listening" build/test-kvmd.log && exit 0
             sleep 0.5
           done
-          cat build/test-sshd.log build/test-vncd.log build/test-rdpd.log build/test-pved.log; exit 1
+          cat build/test-sshd.log build/test-vncd.log build/test-rdpd.log build/test-pved.log \
+            build/test-kvmd.log; exit 1
       - name: Metal Toolchain
         # SwiftTerm compiles a Metal shader. Since Xcode 26 the Metal toolchain is a separate
         # download; install it once on this runner if it's missing.
@@ -207,6 +221,7 @@ jobs:
           pkill -f "test-vncd --port 5959" || true
           pkill -f "test-rdpd --port 3390" || true
           pkill -f "test-pved --port 8007" || true
+          pkill -f "test-kvmd --port 8443" || true
       - uses: actions/upload-artifact@v3
         if: failure()
         # Keep v3 pending deployment-specific validation; see docs/rust-ci.md.
diff --git a/Cargo.lock b/Cargo.lock
index b2e5fe8..17f06c5 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1595,6 +1595,7 @@ version = "0.1.0"
 dependencies = [
  "form_urlencoded",
  "futures-util",
+ "halo-h264",
  "halo-pikvm-testserver",
  "halo-tls",
  "http-body-util",
diff --git a/crates/pikvm-testserver/src/lib.rs b/crates/pikvm-testserver/src/lib.rs
index 42be0e2..f942de9 100644
--- a/crates/pikvm-testserver/src/lib.rs
+++ b/crates/pikvm-testserver/src/lib.rs
@@ -513,6 +513,7 @@ async fn handle(state: Arc<State>, mut req: Request<Incoming>) -> Reply {
         (req.method(), path.as_str()),
         (&Method::POST, "/api/auth/logout")
             | (&Method::GET, "/api/auth/check")
+            | (&Method::GET, "/api/info")
             | (&Method::POST, "/api/hid/print")
             | (&Method::GET, "/api/ws")
             | (&Method::GET, "/api/media/ws")
@@ -533,12 +534,40 @@ async fn handle(state: Arc<State>, mut req: Request<Incoming>) -> Reply {
             ok()
         }
         "/api/auth/check" => ok(),
+        "/api/info" => json_reply(200, &info(&state)),
         "/api/hid/print" => print(&state, req.into_body()).await,
         "/api/ws" => websocket(&state, &mut req, Kind::Control),
         _ => websocket(&state, &mut req, Kind::Media),
     }
 }
 
+/// `GET /api/info` in kvmd 4.82's shape. The host name, serial number, MAC and
+/// IP address are made up, so a redaction of the reply has something to do.
+fn info(state: &State) -> Value {
+    let (width, height) = lock(&state.script).clip.resolution();
+    json!({
+        "ok": true,
+        "result": {
+            "meta": { "server": { "host": "test-kvmd.local" } },
+            "hw": {
+                "platform": { "type": "v2-hdmi", "base": "Test KVM", "serial": "TESTSERIAL0001" },
+                "health": { "throttling": null },
+            },
+            "network": { "mac": "02:00:5e:10:00:01", "ipv4": "192.0.2.10" },
+            "system": {
+                "kvmd": { "version": "4.82" },
+                "streamer": {
+                    "app": "ustreamer",
+                    "version": "6.0",
+                    "features": { "h264": true },
+                    "resolution": { "width": width, "height": height },
+                },
+                "kernel": { "system": "Linux", "release": "5.10.160" },
+            },
+        },
+    })
+}
+
 /// The most a request body may be: more than any test sends.
 const BODY_LIMIT: usize = 1 << 20;
 
diff --git a/crates/pikvm-testserver/tests/server.rs b/crates/pikvm-testserver/tests/server.rs
index 8330f0d..6a43884 100644
--- a/crates/pikvm-testserver/tests/server.rs
+++ b/crates/pikvm-testserver/tests/server.rs
@@ -335,12 +335,30 @@ async fn the_script_sets_the_account() {
     assert_eq!(sign_in(&server, "ops", "other").await.status, 200);
 }
 
+#[tokio::test]
+async fn info_has_kvmds_shape_and_the_made_up_identity() {
+    let server = TestKvmd::start(Script::default()).await;
+    let cookie = login(&server).await;
+    let answer = call(&server, "GET", "/api/info", Some(&cookie), "").await;
+    assert_eq!(answer.status, 200);
+    let body = answer.body;
+    assert_eq!(body["ok"], true);
+    assert_eq!(body["result"]["system"]["kvmd"]["version"], "4.82");
+    assert_eq!(body["result"]["meta"]["server"]["host"], "test-kvmd.local");
+    assert_eq!(body["result"]["network"]["mac"], "02:00:5e:10:00:01");
+    assert_eq!(
+        body["result"]["system"]["streamer"]["resolution"]["width"],
+        320
+    );
+}
+
 #[tokio::test]
 async fn every_endpoint_but_login_needs_the_cookie() {
     let server = TestKvmd::start(Script::default()).await;
     for (method, path) in [
         ("POST", "/api/auth/logout"),
         ("GET", "/api/auth/check"),
+        ("GET", "/api/info"),
         ("POST", "/api/hid/print?limit=0"),
     ] {
         for cookie in [None, Some(STALE)] {
@@ -396,7 +414,7 @@ async fn unknown_paths_are_not_found() {
     for (method, path) in [
         ("GET", "/"),
         ("GET", "/api/hid/keymaps"),
-        ("GET", "/api/info"),
+        ("GET", "/api/streamer"),
         ("GET", "/api/auth/login"),
     ] {
         let answer = call(&server, method, path, Some(&cookie), "").await;
diff --git a/crates/proto-pikvm/Cargo.toml b/crates/proto-pikvm/Cargo.toml
index 76e7ff6..1ce6edc 100644
--- a/crates/proto-pikvm/Cargo.toml
+++ b/crates/proto-pikvm/Cargo.toml
@@ -5,6 +5,10 @@ edition.workspace = true
 rust-version.workspace = true
 publish.workspace = true
 
+[features]
+# Raw access, redaction and the recording helpers for the `capture` example. Never in the app.
+capture = ["dep:halo-h264"]
+
 [dependencies]
 tokio.workspace = true
 serde.workspace = true
@@ -15,6 +19,7 @@ zeroize.workspace = true
 tokio-tungstenite = { version = "0.29", default-features = false, features = ["handshake"] }
 futures-util = { version = "0.3", default-features = false, features = ["sink"] }
 halo-tls.workspace = true
+halo-h264 = { workspace = true, optional = true }
 socket2.workspace = true
 hyper = { version = "1", features = ["client", "http1"] }
 hyper-util = { version = "0.1", features = ["tokio"] }
@@ -23,6 +28,11 @@ form_urlencoded = "1"
 
 [dev-dependencies]
 halo-pikvm-testserver.workspace = true
+halo-h264.workspace = true
+
+[[example]]
+name = "capture"
+required-features = ["capture"]
 
 [lints]
 workspace = true
diff --git a/crates/proto-pikvm/examples/capture.rs b/crates/proto-pikvm/examples/capture.rs
new file mode 100644
index 0000000..bb5babb
--- /dev/null
+++ b/crates/proto-pikvm/examples/capture.rs
@@ -0,0 +1,115 @@
+//! Records what a real GL.iNet / PiKVM says, for the fixtures the parsers and
+//! the decoder are tested against. Reads `~/.config/halo-spikes/.env`:
+//!
+//! ```text
+//! PIKVM_HOST=kvm.home.arpa
+//! PIKVM_PORT=443                  (optional)
+//! PIKVM_USER=admin
+//! PIKVM_PASSWORD=...
+//! PIKVM_FINGERPRINT=AB:CD:...     (the KVM certificate's SHA-256)
+//! PIKVM_SECONDS=3                 (optional: how much video to record)
+//! ```
+//!
+//! Without `PIKVM_FINGERPRINT` the tool connects, sends nothing, prints the
+//! certificate's fingerprint and subject and stops: check them, then add the
+//! key. A different certificate stops it before anything is sent, so the
+//! password only ever goes to a KVM whose certificate you confirmed.
+//!
+//! It signs in, then writes to `tests/fixtures/`:
+//!
+//! - `info.json`: `GET /api/info`, with host names, serial numbers, MAC and IP
+//!   addresses and user names replaced;
+//! - `media-event.json`: the first message of `/api/media/ws`;
+//! - `streamer-event.json`: the first `streamer` event of `/api/ws`;
+//! - `video.h264` and `video-index.json`: `PIKVM_SECONDS` of video from the
+//!   first key frame on, and each access unit's offset, length and key flag.
+//!
+//! **The video is a picture of the target's screen.** Put something harmless
+//! on it first. Nothing secret is printed, and the tool signs out at the end.
+//!
+//! Run: `cargo run -p halo-proto-pikvm --features capture --example capture`
+
+use std::collections::HashMap;
+use std::path::PathBuf;
+use std::time::Duration;
+
+use halo_proto_pikvm::capture::{record, CaptureConfig};
+use halo_proto_pikvm::tls;
+
+fn main() -> Result<(), String> {
+    tokio::runtime::Builder::new_current_thread()
+        .enable_all()
+        .build()
+        .map_err(|e| e.to_string())?
+        .block_on(run())
+}
+
+/// `KEY=value` lines; `#` comments, blank lines and surrounding quotes are skipped.
+fn read_env() -> Result<HashMap<String, String>, String> {
+    let home = std::env::var("HOME").map_err(|_| "HOME is not set".to_string())?;
+    let path = PathBuf::from(home).join(".config/halo-spikes/.env");
+    let text = std::fs::read_to_string(&path)
+        .map_err(|e| format!("can't read {}: {e}", path.display()))?;
+    Ok(text
+        .lines()
+        .map(str::trim)
+        .filter(|l| !l.is_empty() && !l.starts_with('#'))
+        .filter_map(|l| l.split_once('='))
+        .map(|(k, v)| {
+            let v = v.trim().trim_matches(['"', '\'']);
+            (k.trim().to_owned(), v.to_owned())
+        })
+        .collect())
+}
+
+async fn run() -> Result<(), String> {
+    let env = read_env()?;
+    let get = |key: &str| {
+        env.get(key)
+            .cloned()
+            .ok_or_else(|| format!("{key} is missing from the .env file"))
+    };
+    let host = get("PIKVM_HOST")?;
+    let port: u16 = match env.get("PIKVM_PORT") {
+        Some(p) => p.parse().map_err(|_| "PIKVM_PORT isn't a port")?,
+        None => 443,
+    };
+    let seconds: u64 = match env.get("PIKVM_SECONDS") {
+        Some(s) => s.parse().map_err(|_| "PIKVM_SECONDS isn't a number")?,
+        None => 3,
+    };
+    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
+
+    // Look at the certificate first; nothing is sent over this connection.
+    let (_tls, cert) = tls::open(&host, port, Duration::from_secs(15), None)
+        .await
+        .map_err(|e| format!("TLS: {e}"))?;
+    println!("certificate sha256 {}", cert.sha256);
+    println!("certificate subject {}", cert.subject);
+    println!("name matches the host: {}", cert.name_matches);
+    let Some(expected) = env.get("PIKVM_FINGERPRINT") else {
+        return Err(
+            "PIKVM_FINGERPRINT is missing. Nothing was sent. Check the fingerprint and \
+             subject above against your KVM, then add PIKVM_FINGERPRINT=<sha256> to \
+             the .env file."
+                .into(),
+        );
+    };
+    let expected = expected.trim().to_uppercase();
+    if expected != cert.sha256.to_uppercase() {
+        return Err(
+            "the KVM's certificate doesn't match PIKVM_FINGERPRINT. Nothing was sent.".into(),
+        );
+    }
+    let config = CaptureConfig {
+        host,
+        port,
+        user: get("PIKVM_USER")?,
+        password: get("PIKVM_PASSWORD")?,
+        fingerprint: expected,
+        seconds,
+    };
+    record(config, &out).await?;
+    println!("wrote {}", out.display());
+    Ok(())
+}
diff --git a/crates/proto-pikvm/src/api.rs b/crates/proto-pikvm/src/api.rs
index d9d0ec9..589176d 100644
--- a/crates/proto-pikvm/src/api.rs
+++ b/crates/proto-pikvm/src/api.rs
@@ -52,6 +52,9 @@ impl fmt::Debug for Kvm {
 struct Reply {
     status: u16,
     headers: HeaderMap,
+    /// Read (bounded) for every call; only the capture feature looks at it.
+    #[cfg_attr(not(feature = "capture"), allow(dead_code))]
+    body: Bytes,
 }
 
 impl Kvm {
@@ -164,8 +167,21 @@ impl Kvm {
         expect_ok(&reply, PRINT)
     }
 
+    /// The status and body of `GET {path}`, whatever the status, for
+    /// recording fixtures.
+    #[cfg(feature = "capture")]
+    pub async fn get_raw(
+        &self,
+        token: &AuthToken,
+        path: &str,
+    ) -> Result<(u16, Vec<u8>), PiKvmError> {
+        let reply = self.call(Method::GET, path, Some(token), None).await?;
+        Ok((reply.status, reply.body.to_vec()))
+    }
+
     /// Sends one request on a new connection and returns the reply's status
-    /// and headers; the body is read (bounded) and dropped.
+    /// and headers (and body, which only the capture feature reads); the body
+    /// is read, bounded.
     async fn call(
         &self,
         method: Method,
@@ -223,13 +239,15 @@ impl Kvm {
 
         let reply = sender.send_request(request).await.map_err(protocol)?;
         let (parts, body) = reply.into_parts();
-        Limited::new(body, MAX_BODY)
+        let body = Limited::new(body, MAX_BODY)
             .collect()
             .await
-            .map_err(|_| PiKvmError::Protocol("the reply was too large or cut short".into()))?;
+            .map_err(|_| PiKvmError::Protocol("the reply was too large or cut short".into()))?
+            .to_bytes();
         Ok(Reply {
             status: parts.status.as_u16(),
             headers: parts.headers,
+            body,
         })
     }
 }
diff --git a/crates/proto-pikvm/src/capture.rs b/crates/proto-pikvm/src/capture.rs
new file mode 100644
index 0000000..a1bd5b2
--- /dev/null
+++ b/crates/proto-pikvm/src/capture.rs
@@ -0,0 +1,460 @@
+//! Recording helpers (feature `capture`): raw WebSocket frames, the redaction
+//! of `/api/info`, and the video file with its index. The fixtures keep kvmd's
+//! keys, types and structure but no host name, serial number, address or user
+//! name.
+
+use std::path::Path;
+use std::time::Duration;
+
+use halo_h264::{nal_type, nal_units, parse_sps};
+use serde_json::Value;
+use tokio::time::{timeout_at, Instant};
+use tokio_tungstenite::tungstenite::{Bytes, Message};
+
+use futures_util::{SinkExt, StreamExt};
+
+use crate::media::{self, parse_media_info, MediaIn};
+use crate::socket::{to_error, upgrade, Ws};
+use crate::{AuthToken, Kvm, PiKvmError};
+
+/// What a secret is replaced with.
+pub const REDACTED: &str = "<redacted>";
+
+/// Words in a key name (split at `_`, `-` and `.`) that make its values secret.
+const SECRET_WORDS: [&str; 12] = [
+    "host", "hostname", "serial", "mac", "ip", "ipv4", "ipv6", "addr", "address", "user", "users",
+    "username",
+];
+
+/// Redacts a `/api/info` reply and pretty-prints it. `None` if the body isn't
+/// JSON. Applying it to its own output changes nothing.
+pub fn redact_info(body: &[u8]) -> Option<String> {
+    let mut value: Value = serde_json::from_slice(body).ok()?;
+    walk(&mut value, false);
+    serde_json::to_string_pretty(&value).ok().map(|t| t + "\n")
+}
+
+fn secret_key(key: &str) -> bool {
+    key.to_ascii_lowercase()
+        .split(['_', '-', '.'])
+        .any(|word| SECRET_WORDS.contains(&word))
+}
+
+fn walk(value: &mut Value, secret: bool) {
+    match value {
+        Value::Object(map) => {
+            for (key, v) in map.iter_mut() {
+                walk(v, secret || secret_key(key));
+            }
+        }
+        Value::Array(items) => items.iter_mut().for_each(|v| walk(v, secret)),
+        Value::String(s) if secret || looks_like_address(s) => *s = REDACTED.into(),
+        _ => {}
+    }
+}
+
+/// Whether any word of `s` is a MAC address or an IPv4 address.
+fn looks_like_address(s: &str) -> bool {
+    s.split_whitespace().any(|word| {
+        let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
+        is_mac(word) || is_ipv4(word)
+    })
+}
+
+fn is_mac(word: &str) -> bool {
+    let groups: Vec<&str> = word.split([':', '-']).collect();
+    groups.len() == 6
+        && groups
+            .iter()
+            .all(|g| g.len() == 2 && g.chars().all(|c| c.is_ascii_hexdigit()))
+}
+
+fn is_ipv4(word: &str) -> bool {
+    let parts: Vec<&str> = word.split('.').collect();
+    parts.len() == 4
+        && parts
+            .iter()
+            .all(|p| (1..=3).contains(&p.len()) && p.chars().all(|c| c.is_ascii_digit()))
+}
+
+/// A message of a raw socket.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub enum RawMessage {
+    Text(String),
+    Binary(Vec<u8>),
+}
+
+/// A WebSocket whose messages are returned exactly as they came.
+pub struct RawSocket {
+    ws: Ws,
+    path: &'static str,
+}
+
+impl RawSocket {
+    /// Opens `path` (for example `/api/ws?stream=0`) with the token.
+    pub async fn open(
+        kvm: &Kvm,
+        token: &AuthToken,
+        path: &'static str,
+    ) -> Result<Self, PiKvmError> {
+        let deadline = Instant::now() + kvm.timeout();
+        let ws = upgrade(kvm, token, path, deadline).await?;
+        Ok(Self { ws, path })
+    }
+
+    /// The next text or binary message, or `None` when `deadline` passes.
+    /// `Closed` when the socket ends.
+    pub async fn next_until(
+        &mut self,
+        deadline: Instant,
+    ) -> Result<Option<RawMessage>, PiKvmError> {
+        loop {
+            let Ok(next) = timeout_at(deadline, self.ws.next()).await else {
+                return Ok(None);
+            };
+            match next.ok_or(PiKvmError::Closed)?.map_err(to_error)? {
+                Message::Text(text) => return Ok(Some(RawMessage::Text(text.as_str().to_owned()))),
+                Message::Binary(data) => return Ok(Some(RawMessage::Binary(data.to_vec()))),
+                Message::Close(_) => return Err(PiKvmError::Closed),
+                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
+            }
+        }
+    }
+
+    pub async fn send_text(&mut self, text: &str) -> Result<(), PiKvmError> {
+        self.ws
+            .send(Message::Text(text.into()))
+            .await
+            .map_err(to_error)
+    }
+
+    pub async fn send_binary(&mut self, data: &[u8]) -> Result<(), PiKvmError> {
+        self.ws
+            .send(Message::Binary(Bytes::copy_from_slice(data)))
+            .await
+            .map_err(to_error)
+    }
+
+    /// The path this socket was opened at, for messages.
+    pub fn path(&self) -> &'static str {
+        self.path
+    }
+
+    pub async fn close(&mut self) {
+        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), self.ws.close(None)).await;
+    }
+}
+
+/// Access units gathered into `video.h264` and `video-index.json`.
+#[derive(Debug, Default)]
+pub struct VideoRecording {
+    data: Vec<u8>,
+    entries: Vec<(usize, usize, bool)>,
+}
+
+impl VideoRecording {
+    pub fn push(&mut self, key: bool, access_unit: &[u8]) {
+        self.entries.push((self.data.len(), access_unit.len(), key));
+        self.data.extend_from_slice(access_unit);
+    }
+
+    pub fn frames(&self) -> usize {
+        self.entries.len()
+    }
+
+    pub fn key_frames(&self) -> usize {
+        self.entries.iter().filter(|e| e.2).count()
+    }
+
+    /// The concatenated access units.
+    pub fn data(&self) -> &[u8] {
+        &self.data
+    }
+
+    /// `[{"offset":…,"len":…,"key":…}, …]`, one entry a line.
+    pub fn index_json(&self) -> String {
+        let lines: Vec<String> = self
+            .entries
+            .iter()
+            .map(|(offset, len, key)| {
+                format!(r#"  {{"offset": {offset}, "len": {len}, "key": {key}}}"#)
+            })
+            .collect();
+        format!("[\n{}\n]\n", lines.join(",\n"))
+    }
+}
+
+/// What the recording needs.
+pub struct CaptureConfig {
+    pub host: String,
+    pub port: u16,
+    pub user: String,
+    pub password: String,
+    /// The certificate's SHA-256 the user confirmed; any other certificate fails.
+    pub fingerprint: String,
+    /// How much video to keep, from the first key frame on.
+    pub seconds: u64,
+}
+
+/// What a recording found, for the example to print and the tests to check.
+#[derive(Debug, Clone, PartialEq, Eq)]
+pub struct Summary {
+    pub kvmd_version: Option<String>,
+    pub profile_level_id: Option<String>,
+    pub frames: usize,
+    pub key_frames: usize,
+    pub resolution: Option<(u32, u32)>,
+    /// From sending the key frame request to the first key frame.
+    pub first_key_frame_ms: u128,
+}
+
+/// Signs in, writes `info.json`, `streamer-event.json`, `media-event.json`,
+/// `video.h264` and `video-index.json` to `out_dir`, and signs out. Prints
+/// what it learns; never the password or the token.
+pub async fn record(config: CaptureConfig, out_dir: &Path) -> Result<Summary, String> {
+    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
+    let kvm = Kvm::new(config.host, config.port, config.fingerprint);
+    let token = kvm
+        .login(&config.user, &config.password)
+        .await
+        .map_err(|e| format!("sign-in: {e}"))?;
+    // Whatever happens next, sign out.
+    let result = record_signed_in(&kvm, &token, out_dir, config.seconds).await;
+    if let Err(e) = kvm.logout(&token).await {
+        println!("sign-out failed: {e}");
+    }
+    result
+}
+
+async fn record_signed_in(
+    kvm: &Kvm,
+    token: &AuthToken,
+    out: &Path,
+    seconds: u64,
+) -> Result<Summary, String> {
+    let write = |name: &str, bytes: &[u8]| -> Result<(), String> {
+        std::fs::write(out.join(name), bytes).map_err(|e| format!("{name}: {e}"))
+    };
+
+    let (status, body) = kvm
+        .get_raw(token, "/api/info")
+        .await
+        .map_err(|e| format!("info: {e}"))?;
+    if status != 200 {
+        return Err(format!("/api/info answered HTTP {status}"));
+    }
+    let version = serde_json::from_slice::<serde_json::Value>(&body)
+        .ok()
+        .and_then(|v| {
+            v.pointer("/result/system/kvmd/version")?
+                .as_str()
+                .map(str::to_owned)
+        });
+    println!("kvmd version: {}", version.as_deref().unwrap_or("unknown"));
+    let info = redact_info(&body).ok_or("/api/info: the reply isn't JSON")?;
+    write("info.json", info.as_bytes())?;
+
+    // The control socket's first `streamer` event.
+    let mut control = RawSocket::open(kvm, token, "/api/ws?stream=0")
+        .await
+        .map_err(|e| format!("control socket: {e}"))?;
+    let deadline = Instant::now() + Duration::from_secs(10);
+    let streamer = loop {
+        match control
+            .next_until(deadline)
+            .await
+            .map_err(|e| format!("{}: {e}", control.path()))?
+        {
+            Some(RawMessage::Text(text)) if is_streamer_event(&text) => break text,
+            Some(_) => {}
+            None => return Err("no streamer event within 10 s".into()),
+        }
+    };
+    write("streamer-event.json", streamer.as_bytes())?;
+    control.close().await;
+
+    // The media socket: the offer, then H.264 from the first key frame.
+    let mut media = RawSocket::open(kvm, token, "/api/media/ws")
+        .await
+        .map_err(|e| format!("media socket: {e}"))?;
+    let deadline = Instant::now() + Duration::from_secs(10);
+    let offer = loop {
+        match media
+            .next_until(deadline)
+            .await
+            .map_err(|e| format!("{}: {e}", media.path()))?
+        {
+            Some(RawMessage::Text(text)) => break text,
+            Some(_) => {}
+            None => return Err("no media event within 10 s".into()),
+        }
+    };
+    let info = parse_media_info(&offer).map_err(|e| e.to_string())?;
+    if !info.h264 {
+        return Err("this KVM offers no H.264".into());
+    }
+    println!(
+        "profile_level_id: {}",
+        info.profile_level_id.as_deref().unwrap_or("none")
+    );
+    write("media-event.json", offer.as_bytes())?;
+
+    media
+        .send_text(media::START_H264)
+        .await
+        .map_err(|e| e.to_string())?;
+    let asked = Instant::now();
+    media
+        .send_binary(&media::KEYFRAME)
+        .await
+        .map_err(|e| e.to_string())?;
+    let mut recording = VideoRecording::default();
+    let mut first_key: Option<(Instant, Vec<u8>)> = None;
+    let mut first_key_frame_ms = 0;
+    let mut last_ping = Instant::now();
+    let give_up = Instant::now() + Duration::from_secs(10);
+    loop {
+        // Recording ends `seconds` after the first key frame; until then, 10 s at most.
+        let deadline = match &first_key {
+            Some((at, _)) => *at + Duration::from_secs(seconds),
+            None => give_up,
+        };
+        if last_ping.elapsed() >= Duration::from_secs(5) {
+            media
+                .send_binary(&media::PING)
+                .await
+                .map_err(|e| e.to_string())?;
+            last_ping = Instant::now();
+        }
+        let message = media
+            .next_until(deadline)
+            .await
+            .map_err(|e| format!("{}: {e}", media.path()))?;
+        let Some(message) = message else { break };
+        let RawMessage::Binary(data) = message else {
+            continue;
+        };
+        if let MediaIn::Video { key, data } = media::parse_binary(&data) {
+            if first_key.is_none() {
+                if !key {
+                    continue;
+                }
+                first_key_frame_ms = asked.elapsed().as_millis();
+                println!("key frame {first_key_frame_ms} ms after the request");
+                first_key = Some((Instant::now(), data.to_vec()));
+            }
+            recording.push(key, data);
+        }
+    }
+    media.close().await;
+    let Some((_, first)) = first_key else {
+        return Err("no key frame within 10 s".into());
+    };
+    let size = nal_units(&first)
+        .into_iter()
+        .find(|n| nal_type(n) == 7)
+        .map(parse_sps);
+    let resolution = match size {
+        Some(Ok(size)) => {
+            println!("resolution: {}x{}", size.width, size.height);
+            Some((size.width, size.height))
+        }
+        _ => {
+            println!("resolution: unknown (no readable SPS in the first key frame)");
+            None
+        }
+    };
+    println!(
+        "{} frames, {} key frames",
+        recording.frames(),
+        recording.key_frames()
+    );
+    write("video.h264", recording.data())?;
+    write("video-index.json", recording.index_json().as_bytes())?;
+    Ok(Summary {
+        kvmd_version: version,
+        profile_level_id: info.profile_level_id,
+        frames: recording.frames(),
+        key_frames: recording.key_frames(),
+        resolution,
+        first_key_frame_ms,
+    })
+}
+
+fn is_streamer_event(text: &str) -> bool {
+    serde_json::from_str::<serde_json::Value>(text)
+        .map(|v| v["event_type"] == "streamer")
+        .unwrap_or(false)
+}
+
+#[cfg(test)]
+mod tests {
+    use super::*;
+
+    fn redacted(json: &str) -> Value {
+        serde_json::from_str(&redact_info(json.as_bytes()).unwrap()).unwrap()
+    }
+
+    #[test]
+    fn names_serials_addresses_and_users_are_replaced() {
+        let out = redacted(
+            r#"{"ok":true,"result":{
+                "meta":{"server":{"host":"glkvm-1234"}},
+                "hw":{"platform":{"serial":"ABC123","type":"v2"}},
+                "network":{"mac_address":"aa:bb:cc:dd:ee:ff","ipv4":["10.99.1.149"],"dns":"gateway 192.168.1.1"},
+                "auth":{"users":["root","me"]},
+                "system":{"kvmd":{"version":"4.82"},"kernel":{"release":"5.10.160"}}}}"#,
+        );
+        let r = &out["result"];
+        assert_eq!(r["meta"]["server"]["host"], REDACTED);
+        assert_eq!(r["hw"]["platform"]["serial"], REDACTED);
+        assert_eq!(r["hw"]["platform"]["type"], "v2");
+        assert_eq!(r["network"]["mac_address"], REDACTED);
+        assert_eq!(r["network"]["ipv4"][0], REDACTED);
+        assert_eq!(r["network"]["dns"], REDACTED);
+        assert_eq!(r["auth"]["users"], serde_json::json!([REDACTED, REDACTED]));
+        // What the fixture is for stays.
+        assert_eq!(r["system"]["kvmd"]["version"], "4.82");
+        assert_eq!(r["system"]["kernel"]["release"], "5.10.160");
+        assert_eq!(out["ok"], true);
+    }
+
+    #[test]
+    fn a_secret_key_keeps_non_strings_and_redaction_repeats_safely() {
+        let once = redact_info(br#"{"host":{"port":443,"name":"x"},"ip":null}"#).unwrap();
+        let value: Value = serde_json::from_str(&once).unwrap();
+        assert_eq!(value["host"]["port"], 443);
+        assert_eq!(value["host"]["name"], REDACTED);
+        assert_eq!(redact_info(once.as_bytes()).unwrap(), once);
+    }
+
+    #[test]
+    fn words_that_only_contain_a_secret_word_are_kept() {
+        let out = redacted(r#"{"description":"x","pipeline":"y","machine":"z"}"#);
+        assert_eq!(out["description"], "x");
+        assert_eq!(out["pipeline"], "y");
+        assert_eq!(out["machine"], "z");
+    }
+
+    #[test]
+    fn a_body_that_isnt_json_is_refused() {
+        assert_eq!(redact_info(b"<html>"), None);
+    }
+
+    #[test]
+    fn the_index_lists_each_access_unit() {
+        let mut recording = VideoRecording::default();
+        recording.push(true, &[1, 2, 3]);
+        recording.push(false, &[4, 5]);
+        assert_eq!(recording.data(), [1, 2, 3, 4, 5]);
+        assert_eq!((recording.frames(), recording.key_frames()), (2, 1));
+        let index: Value = serde_json::from_str(&recording.index_json()).unwrap();
+        assert_eq!(
+            index,
+            serde_json::json!([
+                {"offset": 0, "len": 3, "key": true},
+                {"offset": 3, "len": 2, "key": false}
+            ])
+        );
+    }
+}
diff --git a/crates/proto-pikvm/src/lib.rs b/crates/proto-pikvm/src/lib.rs
index 52dbfe8..9d77c31 100644
--- a/crates/proto-pikvm/src/lib.rs
+++ b/crates/proto-pikvm/src/lib.rs
@@ -7,6 +7,8 @@
 #![forbid(unsafe_code)]
 
 pub mod api;
+#[cfg(feature = "capture")]
+pub mod capture;
 pub mod control;
 mod error;
 pub mod input;
diff --git a/crates/proto-pikvm/src/socket.rs b/crates/proto-pikvm/src/socket.rs
index a76397f..81f8de7 100644
--- a/crates/proto-pikvm/src/socket.rs
+++ b/crates/proto-pikvm/src/socket.rs
@@ -33,10 +33,10 @@ pub fn config() -> WebSocketConfig {
         .max_frame_size(Some(MAX_MESSAGE))
 }
 
-type Ws = WebSocketStream<TlsStream>;
+pub(crate) type Ws = WebSocketStream<TlsStream>;
 
 /// A WebSocket error as ours; an orderly end is `Closed`.
-fn to_error(e: WsError) -> PiKvmError {
+pub(crate) fn to_error(e: WsError) -> PiKvmError {
     match e {
         WsError::ConnectionClosed | WsError::AlreadyClosed => PiKvmError::Closed,
         // kvmd drops the socket without a close frame when it restarts.
@@ -74,7 +74,7 @@ fn upgrade_error(e: WsError, endpoint: &'static str) -> PiKvmError {
 /// A new TLS connection (it must present the accepted certificate) upgraded
 /// to a WebSocket at `path`, signed in with `token`. The token goes in a
 /// header, never the URL, so the URL is safe to show.
-async fn upgrade(
+pub(crate) async fn upgrade(
     kvm: &Kvm,
     token: &AuthToken,
     path: &'static str,
diff --git a/crates/proto-pikvm/tests/capture.rs b/crates/proto-pikvm/tests/capture.rs
new file mode 100644
index 0000000..2d500c0
--- /dev/null
+++ b/crates/proto-pikvm/tests/capture.rs
@@ -0,0 +1,100 @@
+//! The `capture` example's recording, against the test server instead of a real
+//! KVM: it writes all five files, redacts `/api/info`, and the files pass the
+//! checks the committed fixtures must pass.
+#![cfg(feature = "capture")]
+
+mod common;
+
+use std::path::PathBuf;
+use std::sync::atomic::{AtomicUsize, Ordering};
+
+use halo_pikvm_testserver::{Script, TestKvmd, PASSWORD, USER};
+use halo_proto_pikvm::capture::{record, CaptureConfig, REDACTED};
+
+/// A new empty folder under the system's temp dir, removed on drop.
+struct TempDir(PathBuf);
+
+impl TempDir {
+    fn new() -> TempDir {
+        let nanos = std::time::SystemTime::now()
+            .duration_since(std::time::UNIX_EPOCH)
+            .unwrap()
+            .as_nanos();
+        // The counter keeps two tests started in the same instant apart.
+        static NEXT: AtomicUsize = AtomicUsize::new(0);
+        let n = NEXT.fetch_add(1, Ordering::SeqCst);
+        TempDir(std::env::temp_dir().join(format!(
+            "halo-capture-test-{}-{nanos}-{n}",
+            std::process::id()
+        )))
+    }
+}
+
+impl Drop for TempDir {
+    fn drop(&mut self) {
+        let _ = std::fs::remove_dir_all(&self.0);
+    }
+}
+
+fn config(server: &TestKvmd, password: &str) -> CaptureConfig {
+    CaptureConfig {
+        host: "127.0.0.1".into(),
+        port: server.port(),
+        user: USER.into(),
+        password: password.into(),
+        fingerprint: server.certificate_fingerprint(),
+        seconds: 1,
+    }
+}
+
+#[tokio::test]
+async fn a_recording_of_the_test_server_passes_the_fixture_checks() {
+    let server = TestKvmd::start(Script::default()).await;
+    let dir = TempDir::new();
+    let summary = record(config(&server, PASSWORD), &dir.0).await.unwrap();
+
+    assert_eq!(summary.kvmd_version.as_deref(), Some("4.82"));
+    assert_eq!(summary.resolution, Some((320, 240)));
+    assert!(summary.frames > 0 && summary.key_frames > 0);
+    assert_eq!(server.logouts(), 1, "it signs out");
+    assert!(server.keyframe_requests() >= 1);
+
+    for name in [
+        "info.json",
+        "media-event.json",
+        "streamer-event.json",
+        "video.h264",
+        "video-index.json",
+    ] {
+        assert!(dir.0.join(name).is_file(), "{name} wasn't written");
+    }
+    let info = std::fs::read_to_string(dir.0.join("info.json")).unwrap();
+    assert!(info.contains(REDACTED));
+    for secret in [
+        "test-kvmd.local",
+        "TESTSERIAL0001",
+        "02:00:5e:10:00:01",
+        "192.0.2.10",
+    ] {
+        assert!(!info.contains(secret), "{secret} is still in info.json");
+    }
+    assert!(info.contains("\"4.82\""));
+
+    common::check_all(&dir.0);
+}
+
+#[tokio::test]
+async fn a_wrong_password_or_certificate_writes_nothing() {
+    let server = TestKvmd::start(Script::default()).await;
+    let dir = TempDir::new();
+    assert!(record(config(&server, "not-the-password"), &dir.0)
+        .await
+        .is_err());
+    let mut other = config(&server, PASSWORD);
+    other.fingerprint = "00:11".into();
+    assert!(record(other, &dir.0).await.is_err());
+    assert!(!dir.0.join("info.json").exists());
+    // Only the wrong password reached the server; the other certificate stopped at the handshake.
+    assert_eq!(server.logins().len(), 1);
+    assert_eq!(server.logouts(), 0);
+}
diff --git a/crates/proto-pikvm/tests/common/mod.rs b/crates/proto-pikvm/tests/common/mod.rs
new file mode 100644
index 0000000..6548db8
--- /dev/null
+++ b/crates/proto-pikvm/tests/common/mod.rs
@@ -0,0 +1,152 @@
+//! The checks every recorded set of fixtures must pass: the shipping parsers
+//! read them and the video decodes. A file that isn't there is skipped with a
+//! note. Shared by `fixtures.rs` (the committed recording) and `capture.rs`
+//! (a recording of the test server).
+
+use std::fs;
+use std::path::Path;
+
+use halo_h264::{nal_type, nal_units, parse_sps, SpsInfo};
+use halo_proto_pikvm::control::{parse_text, ControlIn};
+use halo_proto_pikvm::media::{self, parse_media_info, MediaIn};
+use serde_json::Value;
+
+fn read(dir: &Path, name: &str) -> Option<Vec<u8>> {
+    match fs::read(dir.join(name)) {
+        Ok(bytes) => Some(bytes),
+        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
+            println!("{name}: not recorded yet");
+            None
+        }
+        Err(e) => panic!("{name}: {e}"),
+    }
+}
+
+fn text(dir: &Path, name: &str) -> Option<String> {
+    read(dir, name).map(|b| String::from_utf8(b).unwrap_or_else(|_| panic!("{name} isn't UTF-8")))
+}
+
+fn info_is_a_kvmd_reply_with_a_version(dir: &Path) {
+    let Some(body) = text(dir, "info.json") else {
+        return;
+    };
+    let info: Value = serde_json::from_str(&body).unwrap();
+    assert_eq!(info["ok"], true);
+    assert!(info
+        .pointer("/result/system/kvmd/version")
+        .is_some_and(Value::is_string));
+}
+
+#[cfg(feature = "capture")]
+fn info_is_already_redacted(dir: &Path) {
+    let Some(body) = text(dir, "info.json") else {
+        return;
+    };
+    assert_eq!(
+        halo_proto_pikvm::capture::redact_info(body.as_bytes()).unwrap(),
+        body
+    );
+}
+
+fn the_media_event_offers_h264(dir: &Path) {
+    let Some(body) = text(dir, "media-event.json") else {
+        return;
+    };
+    let info = parse_media_info(&body).unwrap();
+    assert!(info.h264, "the recorded KVM offers no H.264");
+    println!("profile_level_id {:?}", info.profile_level_id);
+}
+
+fn the_streamer_event_is_read(dir: &Path) {
+    let Some(body) = text(dir, "streamer-event.json") else {
+        return;
+    };
+    assert_ne!(parse_text(&body), ControlIn::Other);
+}
+
+/// The index's entries, each as (offset, len, key).
+fn index(body: &str) -> Vec<(usize, usize, bool)> {
+    let value: Value = serde_json::from_str(body).unwrap();
+    value
+        .as_array()
+        .expect("video-index.json isn't a list")
+        .iter()
+        .map(|e| {
+            (
+                e["offset"].as_u64().unwrap() as usize,
+                e["len"].as_u64().unwrap() as usize,
+                e["key"].as_bool().unwrap(),
+            )
+        })
+        .collect()
+}
+
+fn sps_of(unit: &[u8]) -> Option<SpsInfo> {
+    nal_units(unit)
+        .into_iter()
+        .find(|n| nal_type(n) == 7)
+        .map(|n| parse_sps(n).expect("the SPS doesn't parse"))
+}
+
+fn the_video_matches_its_index_and_decodes(dir: &Path) {
+    let (video, entries) = match (read(dir, "video.h264"), text(dir, "video-index.json")) {
+        (Some(video), Some(entries)) => (video, index(&entries)),
+        (None, None) => return,
+        _ => panic!("video.h264 and video-index.json go together"),
+    };
+    assert!(!entries.is_empty());
+    let mut next = 0;
+    for &(offset, len, _) in &entries {
+        assert_eq!(offset, next, "the access units aren't contiguous");
+        next = offset + len;
+    }
+    assert_eq!(next, video.len(), "the index doesn't cover the video");
+    assert!(entries[0].2, "the video doesn't start at a key frame");
+    let units: Vec<(&[u8], bool)> = entries
+        .iter()
+        .map(|&(offset, len, key)| (&video[offset..offset + len], key))
+        .collect();
+
+    // Each unit round-trips through the media socket's framing, and the
+    // key flag agrees with the stream: key units carry an IDR slice.
+    for &(unit, key) in &units {
+        let mut message = vec![1, u8::from(key)];
+        message.extend_from_slice(unit);
+        assert_eq!(
+            media::parse_binary(&message),
+            MediaIn::Video { key, data: unit }
+        );
+        let has_idr = nal_units(unit).iter().any(|n| nal_type(n) == 5);
+        assert_eq!(has_idr, key, "the key flag disagrees with the slice type");
+    }
+
+    let size = sps_of(units[0].0).expect("the first key frame has no SPS");
+    println!("{}x{}, {} frames", size.width, size.height, units.len());
+    assert!(size.width > 0 && size.height > 0);
+
+    #[cfg(target_vendor = "apple")]
+    {
+        let mut decoder = halo_h264::platform_decoder();
+        let mut pictures = 0;
+        for &(unit, _) in &units {
+            decoder
+                .decode(unit, &mut |frame| {
+                    assert_eq!((frame.width, frame.height), (size.width, size.height));
+                    pictures += 1;
+                })
+                .expect("the recorded video doesn't decode");
+        }
+        println!("{pictures} pictures decoded");
+        assert!(pictures > 0);
+    }
+}
+
+/// Every check, on whatever files `dir` holds.
+pub fn check_all(dir: &Path) {
+    info_is_a_kvmd_reply_with_a_version(dir);
+    #[cfg(feature = "capture")]
+    info_is_already_redacted(dir);
+    the_media_event_offers_h264(dir);
+    the_streamer_event_is_read(dir);
+    the_video_matches_its_index_and_decodes(dir);
+}
diff --git a/crates/proto-pikvm/tests/fixtures.rs b/crates/proto-pikvm/tests/fixtures.rs
new file mode 100644
index 0000000..9f45bfa
--- /dev/null
+++ b/crates/proto-pikvm/tests/fixtures.rs
@@ -0,0 +1,12 @@
+//! What the `capture` example recorded from a real KVM parses with the
+//! shipping parsers, and its video decodes. Passes, with a note, for every
+//! file not recorded yet.
+
+mod common;
+
+use std::path::PathBuf;
+
+#[test]
+fn every_recorded_fixture_checks_out() {
+    common::check_all(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"));
+}
diff --git a/crates/proto-pikvm/tests/fixtures/README.md b/crates/proto-pikvm/tests/fixtures/README.md
new file mode 100644
index 0000000..afe7775
--- /dev/null
+++ b/crates/proto-pikvm/tests/fixtures/README.md
@@ -0,0 +1,25 @@
+# Recorded KVM fixtures
+
+Made by the `capture` example against a real GL.iNet / PiKVM, never by hand:
+
+```sh
+cargo run -p halo-proto-pikvm --features capture --example capture
+```
+
+It reads `~/.config/halo-spikes/.env` (`PIKVM_HOST`, `PIKVM_USER`,
+`PIKVM_PASSWORD`, `PIKVM_FINGERPRINT`; see the example's header). Without the
+fingerprint it only shows the certificate and stops.
+
+| File                  | What it is                                                     |
+| --------------------- | -------------------------------------------------------------- |
+| `info.json`           | `GET /api/info`, host names, serials, addresses and users replaced |
+| `media-event.json`    | the first message of `/api/media/ws`                           |
+| `streamer-event.json` | the first `streamer` event of `/api/ws`                        |
+| `video.h264`          | the first seconds of video, from a key frame, as Annex-B       |
+| `video-index.json`    | each access unit's `offset`, `len` and `key` in `video.h264`   |
+
+**`video.h264` shows the target's screen.** Put something harmless on it (an
+empty desktop or a test pattern) before recording; the file is committed.
+
+`tests/fixtures.rs` checks every file present against the shipping parsers and,
+on Apple, the VideoToolbox decoder. It passes when none has been recorded.
diff --git a/docs/superpowers/specs/2026-11-05-halo-pikvm-design.md b/docs/superpowers/specs/2026-11-05-halo-pikvm-design.md
index df2d3c3..2df2b58 100644
--- a/docs/superpowers/specs/2026-11-05-halo-pikvm-design.md
+++ b/docs/superpowers/specs/2026-11-05-halo-pikvm-design.md
@@ -51,10 +51,10 @@ Probed read-only over SSH on the user's unit at `10.99.1.149`:
 | Decoding | Approach A: VideoToolbox called from Rust with BGRA output, copied into the existing `Framebuffer`. The display pipeline is unchanged. |
 | Trust | TLS throughout via `halo-tls`. An OS-trusted certificate is accepted silently; otherwise `PinnedCert` and the certificate prompt. |
 | Sign-in | An ordinary user name and password credential. `POST /api/auth/login` gives an `auth_token` cookie, used on both WebSockets and `POST /api/auth/logout`'d on close. |
-| Input | `/api/ws` JSON events. Absolute pointer only. Halo's own cursor overlay is hidden, because the target's cursor is in the video. |
+| Input | `/api/ws` binary messages (§12). Absolute pointer only. Halo's own cursor overlay is hidden, because the target's cursor is in the video. |
 | Size | Fixed by the target's HDMI output. No "Resize remote to window". |
 | Paste | A toolbar action, **Type clipboard** → `POST /api/hid/print`. Only on demand, never automatically. |
-| Tests | A fake kvmd over TLS replaying a fixture recorded from the user's Comet; VideoToolbox decode tests on the macOS runner. |
+| Tests | A fake kvmd over TLS replaying a synthetic clip; VideoToolbox decode tests on the macOS runner; a recording from the user's Comet is checked in by the `capture` example (§12). |
 | Delivery | Plans **H1** (Rust) and **H2** (Swift). See §10. |
 
 ## 2. Repository layout
@@ -243,3 +243,22 @@ Text over 1,024 characters asks first, in the app.
 - **Full-frame copy** of about 8 MB per frame at 1080p60. Expected to be fine on Apple Silicon. If profiling disagrees, the fallback is a zero-copy path that hands `CVPixelBuffer`s to Metal (a second display path in `MetalSessionView`).
 - **Key-frame latency.** Connect time includes waiting for the first IDR (the GOP is 30 frames, about 0.5 s at 60 fps). The keyframe request should shorten it, and the fixture capture checks that kvmd honours it on GL.iNet firmware.
 - **H.264 profile.** This unit sends Baseline 3.1. VideoToolbox also handles Main and High if another PiKVM sends them.
+
+## 12. Changes made while planning H1
+
+- **Input is binary.** HID input goes to `/api/ws` as the binary messages of kvmd 4.82 (key `[1, state, name]`, button `[2, state, name]`, move `[3, x i16 BE, y i16 BE]`, wheel `[5, 0, dx i8, dy i8]`), and pings are binary `[0]` answered by `[255]`. That is what the Comet's own web UI sends, not the JSON events §3.3 describes (Tasks 3, 5).
+- **One wheel message per scroll.** Scrolling sends one wheel message per input with the summed steps. Down is negative, as in kvmd's web UI (Task 3).
+- **Paste reuses `InputEvent::Text`.** It goes to `/api/hid/print`; there is no `type_text` writer method. The untypable-character check is local, from kvmd's default en-us keymap (printable ASCII, newline and tab), through `pikvm_untypable_characters`, not a `/api/hid/keymaps` fetch (Tasks 3, 7, 8).
+- **Pasted text has a backlog of 8.** Beyond that the notice is "Halo is still typing the previous text." (Task 7).
+- **The video queue is the driver's own.** It drops until the next key frame, because `bounded-queue` ends a session on overflow (Task 7).
+- **Pointer moves are throttled in the writer.** The PiKVM writer sends at most 120 a second and keeps the last one (Task 7).
+- **Key-frame requests are spaced by waiting.** They go out 500 ms apart; a request is delayed, never dropped (Task 7).
+- **A picture too large ends the session.** One beyond the framebuffer budget closes it with "This KVM's picture is too large for this device." (Task 7).
+- **Certificate trust is shared with Proxmox** in `session/src/trust.rs` (Task 7).
+- **`PiKvmCredential` is `VncCredential`,** and `EffectivePiKvm` holds `Resolved` values (Tasks 6, 7).
+- **The serde key is `pikvm`.** The schema stamp is per record: a computer with a PiKVM endpoint or a folder with non-default PiKVM defaults is stamped 5, and `node_schema` takes the highest a node needs (Task 6).
+- **`GraphicalSession::capabilities()`** tells the app which features a tab has: cursor overlay, remote resize, clipboard sync, type text (Task 8).
+- **The decoder tests use synthetic clips,** made with ffmpeg (Baseline 3.1; libx264 writes `42C01F`), not a recording of the user's screen. Task 10 records from the real device (Tasks 1, 9).
+- **The test server forces a key frame when video resumes** and reports one resolution per clip (Task 4).
+- **The macOS CI job runs the Apple-only Rust tests** (`halo-h264`, `halo-session`, `halo-ffi`, `halo-proto-pikvm`), and builds and starts `test-kvmd` on 127.0.0.1:8443 (Task 9).
+- **Fixtures come from a `capture` feature** on `proto-pikvm` (as on `proto-proxmox`): `Kvm::get_raw`, a raw WebSocket reader, `redact_info` and the video recording helper. The example is a thin wrapper over `capture::record`, which `tests/capture.rs` runs against the test server (which answers `GET /api/info` with made-up identifying values). CI builds and tests it. `tests/fixtures.rs` checks whatever the example has recorded and passes when nothing is (Task 9).
````

- [ ] **Step 2: Run the gate.** Run the per-task gate (Global Constraints), then `cargo clippy -p halo-proto-pikvm --all-targets --features capture --locked -- -D warnings` and `cargo test -p halo-proto-pikvm --features capture --locked`.

Expected: everything passes; `cargo test --workspace --locked` reports 961 passing tests in total and none failing.

- [ ] **Step 3: Commit.** Delete `task-9.diff`, then:

```bash
git add .gitea/workflows/ci.yml Cargo.lock crates/pikvm-testserver/src/lib.rs crates/pikvm-testserver/tests/server.rs crates/proto-pikvm/Cargo.toml crates/proto-pikvm/examples/capture.rs crates/proto-pikvm/src/api.rs crates/proto-pikvm/src/capture.rs crates/proto-pikvm/src/lib.rs crates/proto-pikvm/src/socket.rs crates/proto-pikvm/tests/capture.rs crates/proto-pikvm/tests/common/mod.rs crates/proto-pikvm/tests/fixtures.rs crates/proto-pikvm/tests/fixtures/README.md docs/superpowers/specs/2026-11-05-halo-pikvm-design.md
git commit -m "ci(pikvm): Apple-only Rust tests, test-kvmd, the capture example and the spec's record" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 10: Fixtures from the real Comet (with the user present)


**Files:**
- Create: `crates/proto-pikvm/tests/fixtures/{info.json,media-event.json,streamer-event.json,video.h264,video-index.json}`

**Interfaces:**
- **Consumes:** the `capture` example and `tests/fixtures.rs` (Task 9).
- **Produces:** redacted replies and a few seconds of video from the user's GL.iNet Comet, which `tests/fixtures.rs` then checks on every run. This confirms what the test server can't (spec §11): the real sign-in, kvmd's handling of a key-frame request on GL.iNet firmware, and VideoToolbox decoding the RV1126 encoder's stream.

Run this with the user present.
1. The user turns the target computer to a harmless screen, because the video shows it.
2. The user adds these keys to `~/.config/halo-spikes/.env`. Never type, print or paste the password yourself.

```text
PIKVM_HOST=10.99.1.149
PIKVM_PORT=443
PIKVM_USER=…
PIKVM_PASSWORD=…
PIKVM_FINGERPRINT=…
PIKVM_SECONDS=3
```

- [ ] **Step 1: Capture.** Before `PIKVM_FINGERPRINT` is set, the first run sends nothing: it prints the KVM's certificate fingerprint and subject and stops. Confirm them with the user, add the fingerprint (the `AB:CD:…` form) to the `.env` file, and run again.

Run: `cargo run -p halo-proto-pikvm --features capture --example capture`
Expected: it prints the kvmd version (4.82 on the user's unit), `profile_level_id 42E01F`, the frame and key-frame counts, the resolution, and the time from the key-frame request to the first key frame, then writes the five files.
- If sign-in fails with `BadCredentials`, ask the user to check the password.
- If no key frame arrives within 2 s of the request, record that in spec §12, because the driver's 500 ms spacing then needs a look.

- [ ] **Step 2: Check the redaction.** Read `info.json`. No host name, serial number, MAC address, IP address or user name may remain; each should show `<redacted>`. Show the user the first frame (for example `ffmpeg -i crates/proto-pikvm/tests/fixtures/video.h264 -frames:v 1 /tmp/first.png`) and confirm they're happy to commit it. If anything leaked or they say no, delete the files and stop.

- [ ] **Step 3: Run the fixture tests.**

Run: `cargo test -p halo-proto-pikvm --test fixtures --locked`
Expected: it passes, now with every file parsed and, on a Mac, every key frame decoded at the SPS size. A failure means the real device differs from the test server. Fix the parser, add a matching case to `pikvm-testserver`, and record the difference in spec §12.

- [ ] **Step 4: Gate and commit.** Run the gate, then commit the fixtures as `test(pikvm): record fixtures from a real GL.iNet Comet`.


---

## Spec coverage (H1)

| Spec | Tasks |
|---|---|
| §1.1 What the device offers | 3, 4, 5 (formats), 10 (confirmed on the device) |
| §3.1 TLS | 5 |
| §3.2 API | 3 (token), 5 (client) |
| §3.3 Control WebSocket | 3 (codecs), 5 (socket) |
| §3.4 Media WebSocket | 3 (codecs), 5 (socket) |
| §3.5 Input mapping | 3 |
| §4 `h264` | 1, 2 |
| §5 Model | 6 |
| §6.1 Connecting | 7 |
| §6.2 Loss and reconnect | 7 |
| §6.3 Paste | 3 (untypable), 7 (print task), 8 (FFI check) |
| §6.4 FFI | 6 (protocol tag), 7 (event), 8 |
| §8 Errors | 3, 5, 7 |
| §9 Testing (Rust, CI) | 1, 2, 4 (test server), every task's tests, 9 (CI, fixture tests), 10 (fixtures) |
| §10 H1 | 1–10 |
| §11 Risks | 2 (`SessionLost`), 7 (key-frame requests), 10 (firmware, real stream) |
| §12 Changes | 9 |

§7 (the app) is Plan H2. Task 8 only keeps the app compiling.

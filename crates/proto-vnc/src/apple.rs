//! Apple's own RFB revision, 003.889: the extended ServerInit, the three
//! messages that start the Mac watching its pasteboard, the pasteboard
//! messages, and the input that differs from RFB 3.8. A Mac carries its
//! pasteboard only on this revision; to an RFB 3.8 viewer it never sends one
//! and ignores ClientCutText.
//!
//! The formats follow the measurements in remotex's `docs/apple-vnc-889.md`
//! and `src/vnc_apple_clipboard.rs` (<https://github.com/andrewtheguy/remotex>,
//! MIT licence, copyright 2026 Andrew Chen), taken against macOS 26, and
//! Halo's `clipboard_probe` run against a Mac mini. Nothing here is
//! documented by Apple.

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};

use crate::input::MAX_SCROLL_DELTA;

pub const VERSION: &[u8; 12] = b"RFB 003.889\n";
/// Shared, plus `0x80`: send Apple's extended ServerInit.
pub const CLIENT_INIT: u8 = 0x81;

// Client → server.
pub const SET_MODE: u8 = 0x0a;
pub const FETCH: u8 = 0x0b;
pub const AUTO_PASTEBOARD: u8 = 0x15;
pub const SCROLL_WHEEL: u8 = 0x17;
pub const VIEWER_INFO: u8 = 0x21;
/// AutoFrameBufferUpdate: the Mac pushes updates without being asked.
pub const AUTO_FRAMEBUFFER_UPDATE: u8 = 0x09;
// Both ways: a pasteboard archive.
pub const PASTEBOARD: u8 = 0x1f;
// Server → client.
pub const MISC_STATUS: u8 = 0x14;

/// MiscStatus command: the Mac's pasteboard changed.
pub const PASTEBOARD_CHANGED: u16 = 2;
/// MiscStatus command: nothing was sent for 2 s.
pub const HEARTBEAT: u16 = 4;
/// Measured Apple protocol ceiling; Halo applies a tighter aggregate working budget.
pub const MAX_ARCHIVE: u32 = 100 * 1024 * 1024;
/// The pasteboard flavor Halo reads and writes.
pub const UTF8_TEXT: &str = "public.utf8-plain-text";
/// Bytes in a pasteboard message's header, the type byte included.
pub const PASTEBOARD_HEADER: usize = 16;

/// ServerInit's name field on this revision: a u16 zero, u32 flags, a
/// 16-byte bitmap of the client messages the Mac accepts, then the UTF-8
/// name. A field in any other shape is a plain name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameField {
    /// Session flags: 0x01 observe only, 0x02 may control, 0x08 no capture.
    pub flags: Option<u32>,
    /// One bit per client message type, most significant bit first.
    pub accepted: Option<[u8; 16]>,
    pub name: String,
}

impl NameField {
    pub fn parse(field: &[u8]) -> Self {
        if field.len() >= 22 && field[0] == 0 && field[1] == 0 {
            Self {
                flags: Some(u32::from_be_bytes([field[2], field[3], field[4], field[5]])),
                accepted: field[6..22].try_into().ok(),
                name: String::from_utf8_lossy(&field[22..]).into_owned(),
            }
        } else {
            Self {
                flags: None,
                accepted: None,
                name: String::from_utf8_lossy(field).into_owned(),
            }
        }
    }

    /// Whether the Mac says it accepts client message `kind`; `None` without
    /// the extended field.
    pub fn accepts(&self, kind: u8) -> Option<bool> {
        let bits = self.accepted?;
        let byte = bits.get(usize::from(kind / 8))?;
        Some(byte >> (7 - kind % 8) & 1 == 1)
    }
}

/// The name field a Mac sends: flags, then `accepted` as a bitmap, then the
/// name. For test servers.
pub fn name_field(flags: u32, accepted: &[u8], name: &str) -> Vec<u8> {
    let mut bits = [0u8; 16];
    for &kind in accepted {
        bits[usize::from(kind / 8)] |= 0x80 >> (kind % 8);
    }
    let mut out = vec![0, 0];
    out.extend_from_slice(&flags.to_be_bytes());
    out.extend_from_slice(&bits);
    out.extend_from_slice(name.as_bytes());
    out
}

/// `ViewerInfo`: 62 bytes of numbers after its header — viewer class 1,
/// application 2 (Screen Sharing) version 6.1.0, macOS 26.6.2, and a 32-byte
/// bitmap of the server messages the viewer handles. Bit 20 (MiscStatus) is
/// what lets the Mac send pasteboard notifications.
///
/// Advertises only messages Halo can frame and read. Bits are MSB-first,
/// as in the measured ServerInit bitmap; unknown messages remain fatal.
pub fn viewer_info() -> [u8; 66] {
    let mut msg = [0u8; 66];
    msg[0] = VIEWER_INFO;
    msg[2..4].copy_from_slice(&62u16.to_be_bytes());
    msg[4..6].copy_from_slice(&1u16.to_be_bytes());
    let numbers: [u32; 7] = [2, 6, 1, 0, 26, 6, 2];
    for (i, n) in numbers.iter().enumerate() {
        let at = 6 + i * 4;
        msg[at..at + 4].copy_from_slice(&n.to_be_bytes());
    }
    for kind in [0u8, 1, 2, 3, MISC_STATUS, PASTEBOARD] {
        msg[34 + usize::from(kind / 8)] |= 0x80 >> (kind % 8);
    }
    msg
}

/// `SetMode(control)`.
pub fn set_mode_control() -> [u8; 4] {
    [SET_MODE, 0, 0, 1]
}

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

/// `AutoPasteboard(start)`: the Mac watches its pasteboard and says when it
/// changes. Must come after ViewerInfo and SetMode.
pub fn auto_pasteboard_start() -> [u8; 8] {
    [AUTO_PASTEBOARD, 0, 0, 1, 0, 0, 0, 0]
}

/// ViewerInfo, SetMode(control) and AutoPasteboard(start), in that order:
/// what switches the Mac's pasteboard notifications on.
pub fn prelude() -> Vec<u8> {
    let mut out = viewer_info().to_vec();
    out.extend_from_slice(&set_mode_control());
    out.extend_from_slice(&auto_pasteboard_start());
    out
}

/// A MiscStatus message carrying `command`. For test servers.
pub fn misc_status(command: u16) -> [u8; 8] {
    let c = command.to_be_bytes();
    [MISC_STATUS, 0, 0, 4, 0, 1, c[0], c[1]]
}

/// Asks for the whole pasteboard; the Mac echoes `id` in its reply.
pub fn fetch(id: u32) -> [u8; 8] {
    let mut msg = [FETCH, 0, 0, 0, 0, 0, 0, 0];
    msg[4..].copy_from_slice(&id.to_be_bytes());
    msg
}

/// A pasteboard message holding `text`: the header, then the archive
/// deflated with one sync flush. The Mac ignores `id` in what it receives
/// and echoes a fetch's id in what it sends.
pub fn pasteboard(id: u32, text: &str) -> Vec<u8> {
    let archive = archive_text(text);
    let compressed = deflate_sync(&archive);
    let mut msg = vec![PASTEBOARD, 0, 0, 0];
    msg.extend_from_slice(&id.to_be_bytes());
    msg.extend_from_slice(&(archive.len() as u32).to_be_bytes());
    msg.extend_from_slice(&(compressed.len() as u32).to_be_bytes());
    msg.extend_from_slice(&compressed);
    msg
}

/// One item with one UTF-8 text flavor; empty text is an item with no
/// flavors, which clears the pasteboard.
pub fn archive_text(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    if text.is_empty() {
        out.extend_from_slice(&0u32.to_be_bytes());
        return out;
    }
    let counted = |out: &mut Vec<u8>, bytes: &[u8]| {
        out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        out.extend_from_slice(bytes);
    };
    out.extend_from_slice(&1u32.to_be_bytes());
    counted(&mut out, UTF8_TEXT.as_bytes());
    out.extend_from_slice(&0u32.to_be_bytes()); // reserved
    out.extend_from_slice(&0u32.to_be_bytes()); // no tags
    counted(&mut out, text.as_bytes());
    out
}

/// zlib with one sync flush, as the Mac sends and expects.
pub fn deflate_sync(input: &[u8]) -> Vec<u8> {
    let mut z = Compress::new(Compression::default(), true);
    let mut out = Vec::with_capacity(input.len() + input.len() / 8 + 64);
    loop {
        if out.capacity() - out.len() < 64 {
            out.reserve(out.capacity().max(64));
        }
        let read = z.total_in() as usize;
        let before = out.len();
        z.compress_vec(&input[read..], &mut out, FlushCompress::Sync)
            .expect("deflate into a growing buffer");
        // Done once everything is in and the flush fit with room to spare.
        if z.total_in() as usize == input.len() && out.capacity() > out.len() {
            break;
        }
        assert!(
            out.len() > before || (z.total_in() as usize) > read,
            "deflate made no progress"
        );
    }
    out
}

/// Checks the retained compressed bytes, archive, and decoded text together.
/// This is the same 24 MiB working budget used by the network reader.
pub fn clipboard_work_fits(compressed: usize, size: usize) -> bool {
    compressed
        .checked_add(size)
        .and_then(|n| n.checked_add(crate::client::MAX_CUT_TEXT + 1))
        .is_some_and(|n| n <= 3 * crate::client::MAX_CUT_TEXT)
}

/// Inflates an exact-length archive within the clipboard working budget.
/// Accepts either a complete zlib stream (including its checksum), or Apple's
/// measured sync-flushed stream. No trailing bytes or concatenated streams.
/// Sync flush has no transmitted checksum: a synthetic final empty block and
/// checksum verify that the decoder really ended at the claimed block boundary.
pub fn inflate(compressed: &[u8], size: usize) -> Result<Vec<u8>, String> {
    if !clipboard_work_fits(compressed.len(), size) {
        return Err("clipboard working budget exceeded".into());
    }
    let mut z = Decompress::new(true);
    let mut out = Vec::with_capacity(size + 1);
    let status = z
        .decompress_vec(compressed, &mut out, FlushDecompress::Sync)
        .map_err(|e| format!("inflate: {e}"))?;
    if out.len() > size {
        return Err("archive exceeds declared length".into());
    }
    if z.total_in() as usize != compressed.len() {
        return Err("trailing compressed data or output cap reached".into());
    }
    if out.len() != size {
        return Err("archive shorter than declared length".into());
    }
    if status != Status::StreamEnd {
        if !compressed.ends_with(&[0, 0, 255, 255]) {
            return Err("incomplete sync flush".into());
        }
        // RFC 1950 Adler-32, computed over the bounded decoded archive.
        let (mut a, mut b) = (1u32, 0u32);
        for byte in &out {
            a = (a + u32::from(*byte)) % 65521;
            b = (b + a) % 65521;
        }
        let mut end = vec![1, 0, 0, 255, 255];
        end.extend_from_slice(&((b << 16) | a).to_be_bytes());
        let before = z.total_in();
        let status = z
            .decompress_vec(&end, &mut out, FlushDecompress::Finish)
            .map_err(|e| format!("invalid sync boundary: {e}"))?;
        if status != Status::StreamEnd
            || z.total_in() - before != end.len() as u64
            || out.len() != size
        {
            return Err("incomplete sync-flushed stream".into());
        }
    }
    Ok(out)
}

/// One flavor of one pasteboard item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flavor {
    pub name: String,
    pub tags: Vec<(Vec<u8>, Vec<u8>)>,
    /// Empty: a promise, whose data the Mac sends only on request.
    pub data: Vec<u8>,
}

impl Flavor {
    pub fn text(&self) -> Option<String> {
        (self.name == UTF8_TEXT).then(|| String::from_utf8_lossy(&self.data).into_owned())
    }
}

/// The archive: items, each a u32 flavor count, then per flavor a counted
/// name, a reserved u32, a u32 count of counted key/value tags, and counted
/// data. Every count is a big-endian u32.
pub fn parse_archive(bytes: &[u8]) -> Result<Vec<Vec<Flavor>>, String> {
    let mut at = 0usize;
    let u32_at = |at: &mut usize| -> Result<u32, String> {
        let b = bytes
            .get(*at..*at + 4)
            .ok_or_else(|| format!("archive cut short at byte {at}"))?;
        *at += 4;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    };
    let counted = |at: &mut usize| -> Result<Vec<u8>, String> {
        let n = u32_at(at)? as usize;
        let end = at.checked_add(n).ok_or("field length overflows")?;
        let b = bytes
            .get(*at..end)
            .ok_or_else(|| format!("a {n}-byte field runs past the archive at byte {at}"))?;
        *at = end;
        Ok(b.to_vec())
    };
    let mut items = Vec::new();
    while at < bytes.len() {
        let flavors = u32_at(&mut at)?;
        let mut item = Vec::new();
        for _ in 0..flavors {
            let name = String::from_utf8_lossy(&counted(&mut at)?).into_owned();
            u32_at(&mut at)?; // reserved
            let mut tags = Vec::new();
            for _ in 0..u32_at(&mut at)? {
                tags.push((counted(&mut at)?, counted(&mut at)?));
            }
            let data = counted(&mut at)?;
            item.push(Flavor { name, tags, data });
        }
        items.push(item);
    }
    Ok(items)
}

/// The first item's UTF-8 text, if it has any.
pub fn first_text(items: &[Vec<Flavor>]) -> Option<String> {
    items.first()?.iter().find_map(Flavor::text)
}

/// The first item's UTF-8 text, read straight from the archive's bytes. It
/// walks only the first item, by offsets, and allocates only the text, so an
/// archive of millions of empty flavors or tags costs no memory; each step
/// consumes bytes or ends the scan. `None` for no text, or an archive that is
/// empty, cut short or malformed.
pub fn first_text_in(archive: &[u8]) -> Option<String> {
    first_text_in_limited(archive, usize::MAX)
}

/// Extracts text only when its decoded UTF-8 representation fits `limit`.
/// Invalid UTF-8 is replaced, with expansion counted before allocating.
pub fn first_text_in_limited(archive: &[u8], limit: usize) -> Option<String> {
    let mut at = 0usize;
    let u32_at = |at: &mut usize| -> Option<u32> {
        let end = at.checked_add(4)?;
        let b = archive.get(*at..end)?;
        *at = end;
        Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    };
    let counted = |at: &mut usize| -> Option<&[u8]> {
        let n = u32_at(at)? as usize;
        let end = at.checked_add(n)?;
        let b = archive.get(*at..end)?;
        *at = end;
        Some(b)
    };
    let flavors = u32_at(&mut at)?;
    for _ in 0..flavors {
        let name = counted(&mut at)?;
        u32_at(&mut at)?; // reserved
        for _ in 0..u32_at(&mut at)? {
            counted(&mut at)?;
            counted(&mut at)?;
        }
        let data = counted(&mut at)?;
        if name == UTF8_TEXT.as_bytes() {
            let len = data.utf8_chunks().try_fold(0usize, |len, chunk| {
                len.checked_add(chunk.valid().len())?
                    .checked_add(if chunk.invalid().is_empty() { 0 } else { 3 })
            })?;
            if len > limit {
                return None;
            }
            let mut text = String::with_capacity(len);
            for chunk in data.utf8_chunks() {
                text.push_str(chunk.valid());
                if !chunk.invalid().is_empty() {
                    text.push('�');
                }
            }
            return Some(text);
        }
    }
    None
}

/// The pointer mask as this revision reads it: macOS button numbers, so
/// RFB's middle (bit 1) and right (bit 2) trade places.
pub fn pointer_mask(mask: u8) -> u8 {
    (mask & !0b110) | (mask & 0b010) << 1 | (mask & 0b100) >> 1
}

/// The keysym to send on this revision. The Mac maps Alt (and Super) to
/// Command and Meta to Option, so Alt keys go as Meta.
pub fn keysym(sym: u32) -> u32 {
    match sym {
        0xffe9 => 0xffe7, // Alt_L → Meta_L
        0xffea => 0xffe8, // Alt_R → Meta_R
        other => other,
    }
}

/// Apple's scroll-wheel event (message `0x17`, kind 11) for a scroll of
/// `dx`, `dy` points at `x`, `y`. Halo's positive `dy` is down and `dx`
/// right; the Mac's positive is up and left. The distance goes as points,
/// a tenth of it as lines, marked continuous. `None` for non-finite deltas.
pub fn scroll_wheel(dx: f32, dy: f32, x: u16, y: u16) -> Option<[u8; 58]> {
    if !dx.is_finite() || !dy.is_finite() {
        return None;
    }
    let points = [
        -dx.clamp(-MAX_SCROLL_DELTA, MAX_SCROLL_DELTA),
        -dy.clamp(-MAX_SCROLL_DELTA, MAX_SCROLL_DELTA),
        0.0,
    ];
    let mut msg = [0u8; 58];
    msg[0] = SCROLL_WHEEL;
    msg[2..4].copy_from_slice(&54u16.to_be_bytes());
    msg[4..6].copy_from_slice(&1u16.to_be_bytes());
    msg[6..8].copy_from_slice(&11u16.to_be_bytes());
    for (i, p) in points.iter().enumerate() {
        let lines = p / 10.0;
        let at = 8 + i * 2;
        msg[at..at + 2].copy_from_slice(&(lines.round() as i16).to_be_bytes());
        let at = 14 + i * 4;
        msg[at..at + 4].copy_from_slice(&((lines * 65536.0).round() as i32).to_be_bytes());
        let at = 26 + i * 4;
        msg[at..at + 4].copy_from_slice(&(p.round() as i32).to_be_bytes());
    }
    // Phase, momentum phase and scroll count stay 0; flags: continuous.
    msg[50..54].copy_from_slice(&2u32.to_be_bytes());
    msg[54..56].copy_from_slice(&x.to_be_bytes());
    msg[56..58].copy_from_slice(&y.to_be_bytes());
    Some(msg)
}

/// Apple's cursor shape (1104) as straight RGBA. `deflated` holds one zlib
/// stream of `w*h` BGRX pixels, then a separate plane of `w*h` alpha bytes.
/// Each shape is its own stream.
pub fn cursor_rgba(w: usize, h: usize, deflated: &[u8]) -> Result<Vec<u8>, String> {
    let n = w * h;
    let raw = inflate(deflated, n * 5)?;
    let (bgrx, alpha) = raw.split_at(n * 4);
    Ok(bgrx
        .as_chunks::<4>()
        .0
        .iter()
        .zip(alpha)
        .flat_map(|(p, &a)| [p[2], p[1], p[0], a])
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pushed_updates_are_armed_with_sixteen_bytes() {
        assert_eq!(
            auto_framebuffer_update(0, 1920, 1080),
            [9, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0x07, 0x80, 0x04, 0x38]
        );
    }

    #[test]
    fn a_cursor_shape_is_bgrx_then_an_alpha_plane() {
        use std::io::Write;
        // 2x1: a red pixel (B, G, R, X) fully opaque, a blue one at half alpha.
        let raw = [0, 0, 255, 0, 255, 0, 0, 0, 255, 128];
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&raw).unwrap();
        let deflated = z.finish().unwrap();
        assert_eq!(
            cursor_rgba(2, 1, &deflated).unwrap(),
            vec![255, 0, 0, 255, 0, 0, 255, 128]
        );
        assert!(
            cursor_rgba(3, 1, &deflated).is_err(),
            "the wrong size is refused"
        );
    }

    #[test]
    fn compressed_archives_require_exact_complete_framing() {
        use std::io::Write;
        for text in ["", "Unicode 🍎\n你好"] {
            let archive = archive_text(text);
            let sync = deflate_sync(&archive);
            assert_eq!(inflate(&sync, archive.len()).unwrap(), archive);
            let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(&archive).unwrap();
            let complete = encoder.finish().unwrap();
            assert_eq!(inflate(&complete, archive.len()).unwrap(), archive);
            for encoded in [&sync, &complete] {
                for end in 0..encoded.len() {
                    assert!(
                        inflate(&encoded[..end], archive.len()).is_err(),
                        "prefix {end}"
                    );
                }
                let mut forged_flush = encoded[..encoded.len() / 2].to_vec();
                forged_flush.extend_from_slice(&[0, 0, 255, 255]);
                assert!(inflate(&forged_flush, archive.len()).is_err());
                let mut trailing = encoded.clone();
                trailing.push(0);
                assert!(inflate(&trailing, archive.len()).is_err());
                assert!(inflate(encoded, archive.len() + 1).is_err());
                assert!(inflate(encoded, archive.len() - 1).is_err());
            }
            let mut corrupt = complete;
            *corrupt.last_mut().unwrap() ^= 1;
            assert!(inflate(&corrupt, archive.len()).is_err());
        }
        assert!(inflate(b"tiny", 100 * 1024 * 1024).is_err());
        assert!(inflate(b"tiny", usize::MAX).is_err());
    }

    #[test]
    fn text_limit_counts_invalid_utf8_expansion_before_allocation() {
        let mut archive = archive_text("ab");
        let end = archive.len();
        archive[end - 2..].copy_from_slice(&[0xff, 0xff]);
        assert_eq!(first_text_in_limited(&archive, 5), None);
        assert_eq!(first_text_in_limited(&archive, 6).as_deref(), Some("��"));
        assert_eq!(
            first_text_in_limited(&archive_text("🍎"), 4).as_deref(),
            Some("🍎")
        );
        assert_eq!(first_text_in_limited(&archive_text("🍎"), 3), None);
    }

    #[test]
    fn control_messages_have_their_measured_shapes() {
        let info = viewer_info();
        assert_eq!(info[..10], [0x21, 0, 0, 62, 0, 1, 0, 0, 0, 2]);
        assert_eq!(info[10..22], [0, 0, 0, 6, 0, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(info[22..34], [0, 0, 0, 26, 0, 0, 0, 6, 0, 0, 0, 2]);
        assert_eq!(info[34..40], [0xf0, 0, 0x08, 0x01, 0, 0]);
        assert_eq!(info[44], 0);
        assert_eq!(set_mode_control(), [0x0a, 0, 0, 1]);
        assert_eq!(auto_pasteboard_start(), [0x15, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(prelude().len(), 66 + 4 + 8);
        assert_eq!(prelude()[66..70], set_mode_control());
        assert_eq!(fetch(0x1234_5678), [0x0b, 0, 0, 0, 0x12, 0x34, 0x56, 0x78]);
        assert_eq!(misc_status(2), [0x14, 0, 0, 4, 0, 1, 0, 2]);
    }

    #[test]
    fn sent_text_inflates_to_one_text_flavor() {
        let msg = pasteboard(7, "copied ☕");
        assert_eq!(msg[..8], [0x1f, 0, 0, 0, 0, 0, 0, 7]);
        let size = u32::from_be_bytes(msg[8..12].try_into().unwrap()) as usize;
        let clen = u32::from_be_bytes(msg[12..16].try_into().unwrap()) as usize;
        assert_eq!(msg.len(), PASTEBOARD_HEADER + clen);
        // One sync flush: the stream ends on the empty stored block's marker.
        assert_eq!(msg[msg.len() - 4..], [0, 0, 0xff, 0xff]);
        let archive = inflate(&msg[16..], size).unwrap();
        assert_eq!(archive.len(), size);
        let items = parse_archive(&archive).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(first_text(&items).as_deref(), Some("copied ☕"));
    }

    #[test]
    fn inflate_refuses_more_than_the_declared_size() {
        let msg = pasteboard(1, "a longer piece of text");
        let size = u32::from_be_bytes(msg[8..12].try_into().unwrap()) as usize;
        assert!(inflate(&msg[16..], size).is_ok());
        assert!(inflate(&msg[16..], size - 1).is_err());
        assert!(inflate(b"not zlib", 100).is_err());
    }

    #[test]
    fn empty_text_clears_with_an_item_of_no_flavors() {
        assert_eq!(archive_text(""), [0, 0, 0, 0]);
        let items = parse_archive(&[0, 0, 0, 0]).unwrap();
        assert_eq!(items, vec![vec![]]);
        assert_eq!(first_text(&items), None);
    }

    #[test]
    fn archive_reads_tags_promises_and_later_items() {
        let mut a = Vec::new();
        let counted = |a: &mut Vec<u8>, b: &[u8]| {
            a.extend((b.len() as u32).to_be_bytes());
            a.extend(b);
        };
        a.extend(2u32.to_be_bytes());
        counted(&mut a, b"public.rtf");
        a.extend(0u32.to_be_bytes());
        a.extend(1u32.to_be_bytes());
        counted(&mut a, b"k");
        counted(&mut a, b"v");
        counted(&mut a, b"{\\rtf1}");
        counted(&mut a, b"public.html");
        a.extend([0; 8]);
        counted(&mut a, b""); // a promise
        a.extend(archive_text("second"));
        let items = parse_archive(&a).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0][0].tags, vec![(b"k".to_vec(), b"v".to_vec())]);
        assert!(items[0][1].data.is_empty());
        // Only the first item counts, and it has no text.
        assert_eq!(first_text(&items), None);
        assert_eq!(items[1][0].text().as_deref(), Some("second"));
        assert!(parse_archive(&a[..a.len() - 1]).is_err());
        assert!(parse_archive(&[0, 0, 0, 1, 0xff, 0xff, 0xff, 0xff]).is_err());
    }

    #[test]
    fn first_text_in_agrees_with_the_full_parse() {
        let mut tagged = Vec::new();
        let counted = |a: &mut Vec<u8>, b: &[u8]| {
            a.extend((b.len() as u32).to_be_bytes());
            a.extend(b);
        };
        tagged.extend(2u32.to_be_bytes());
        counted(&mut tagged, b"public.rtf");
        tagged.extend(0u32.to_be_bytes());
        tagged.extend(1u32.to_be_bytes());
        counted(&mut tagged, b"k");
        counted(&mut tagged, b"v");
        counted(&mut tagged, b"{\\rtf1}");
        counted(&mut tagged, b"public.html");
        tagged.extend([0; 8]);
        counted(&mut tagged, b"");
        tagged.extend(archive_text("second"));
        // The same flavors with the text first, after a tagged one.
        let mut texty = Vec::new();
        texty.extend(2u32.to_be_bytes());
        counted(&mut texty, b"public.rtf");
        texty.extend(0u32.to_be_bytes());
        texty.extend(1u32.to_be_bytes());
        counted(&mut texty, b"k");
        counted(&mut texty, b"v");
        counted(&mut texty, b"x");
        counted(&mut texty, UTF8_TEXT.as_bytes());
        texty.extend([0; 8]);
        counted(&mut texty, "héllo".as_bytes());
        for a in [archive_text("copied ☕"), archive_text(""), tagged, texty] {
            let full = first_text(&parse_archive(&a).unwrap());
            assert_eq!(first_text_in(&a), full);
        }
        assert_eq!(first_text_in(&archive_text("hi")).as_deref(), Some("hi"));
    }

    #[test]
    fn first_text_in_survives_truncated_and_hostile_archives() {
        assert_eq!(first_text_in(&[]), None);
        let a = archive_text("some text");
        for n in 0..a.len() {
            assert_eq!(first_text_in(&a[..n]), None, "cut at {n}");
        }
        let start = std::time::Instant::now();
        assert_eq!(first_text_in(&vec![0u8; 1 << 20]), None);
        let mut huge = u32::MAX.to_be_bytes().to_vec();
        huge.extend([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        huge.extend(u32::MAX.to_be_bytes());
        assert_eq!(first_text_in(&huge), None);
        // One flavor declaring u32::MAX tags.
        let mut tags = 1u32.to_be_bytes().to_vec();
        tags.extend([0, 0, 0, 1, b'a', 0, 0, 0, 0]);
        tags.extend(u32::MAX.to_be_bytes());
        tags.extend(vec![0u8; 4096]);
        assert_eq!(first_text_in(&tags), None);
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn the_name_field_comes_apart_and_back_together() {
        let field = name_field(0x52, &[AUTO_PASTEBOARD, VIEWER_INFO], "Mac mini");
        let parsed = NameField::parse(&field);
        assert_eq!(parsed.flags, Some(0x52));
        assert_eq!(parsed.name, "Mac mini");
        assert_eq!(parsed.accepted.unwrap()[2], 0x04); // 0x15
        assert_eq!(parsed.accepts(AUTO_PASTEBOARD), Some(true));
        assert_eq!(parsed.accepts(VIEWER_INFO), Some(true));
        assert_eq!(parsed.accepts(FETCH), Some(false));
        let plain = NameField::parse(b"Halo test");
        assert_eq!((plain.flags, plain.accepts(0x15)), (None, None));
        assert_eq!(plain.name, "Halo test");
    }

    #[test]
    fn right_and_middle_trade_places() {
        assert_eq!(pointer_mask(0b001), 0b001);
        assert_eq!(pointer_mask(0b010), 0b100);
        assert_eq!(pointer_mask(0b100), 0b010);
        assert_eq!(pointer_mask(0b111), 0b111);
        assert_eq!(pointer_mask(0b1000_0101), 0b1000_0011);
    }

    #[test]
    fn alt_goes_as_meta() {
        assert_eq!(keysym(0xffe9), 0xffe7);
        assert_eq!(keysym(0xffea), 0xffe8);
        assert_eq!(keysym(0xffeb), 0xffeb); // Super stays Command
        assert_eq!(keysym(0x61), 0x61);
    }

    #[test]
    fn scroll_goes_as_points_and_tenths_of_lines() {
        // 40 points right and 25 down, at (300, 200).
        let msg = scroll_wheel(40.0, 25.0, 300, 200).unwrap();
        assert_eq!(msg[..8], [0x17, 0, 0, 54, 0, 1, 0, 11]);
        let i16_at = |at: usize| i16::from_be_bytes([msg[at], msg[at + 1]]);
        let i32_at = |at: usize| i32::from_be_bytes(msg[at..at + 4].try_into().unwrap());
        // Horizontal, vertical, third; left and up are positive.
        assert_eq!((i16_at(8), i16_at(10), i16_at(12)), (-4, -3, 0));
        assert_eq!((i32_at(14), i32_at(18)), (-4 * 65536, -163_840));
        assert_eq!((i32_at(26), i32_at(30), i32_at(34)), (-40, -25, 0));
        assert_eq!((i32_at(38), i32_at(42), i32_at(46)), (0, 0, 0));
        assert_eq!(i32_at(50), 2);
        assert_eq!(msg[54..], [1, 44, 0, 200]);
        // Clamped, and nothing for non-finite deltas.
        let big = scroll_wheel(0.0, -1.0e9, 0, 0).unwrap();
        assert_eq!(i32_at_of(&big, 30), MAX_SCROLL_DELTA as i32);
        assert!(scroll_wheel(f32::NAN, 0.0, 0, 0).is_none());
    }

    fn i32_at_of(msg: &[u8], at: usize) -> i32 {
        i32::from_be_bytes(msg[at..at + 4].try_into().unwrap())
    }
}

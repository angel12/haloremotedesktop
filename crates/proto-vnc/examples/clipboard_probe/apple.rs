//! Apple's own RFB revision, 003.889: its sign-in, the three messages that
//! start the Mac watching its pasteboard, and the pasteboard messages
//! themselves. A Mac carries its pasteboard only on this revision; to an RFB
//! 3.8 viewer it never sends one and ignores ClientCutText.
//!
//! The formats follow the measurements in remotex's `docs/apple-vnc-889.md`
//! and `src/vnc_apple_clipboard.rs` (<https://github.com/andrewtheguy/remotex>,
//! MIT licence, copyright 2026 Andrew Chen), taken against macOS 26. Nothing
//! here is documented by Apple.

use std::time::Duration;

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress};
use halo_proto_vnc::auth::{ard_response, ArdChallenge, MAX_ARD_KEY_LEN};
use halo_proto_vnc::messages as m;
use halo_proto_vnc::VncStream;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub const VERSION: &[u8; 12] = b"RFB 003.889\n";
/// Shared, plus `0x80`: send Apple's extended ServerInit.
pub const CLIENT_INIT: u8 = 0x81;

// Client → server.
pub const SET_MODE: u8 = 0x0a;
pub const FETCH: u8 = 0x0b;
pub const AUTO_PASTEBOARD: u8 = 0x15;
pub const VIEWER_INFO: u8 = 0x21;
// Both ways: a pasteboard archive.
pub const PASTEBOARD: u8 = 0x1f;
// Server → client.
pub const MISC_STATUS: u8 = 0x14;

/// MiscStatus command: the Mac's pasteboard changed.
pub const PASTEBOARD_CHANGED: u16 = 2;
/// Neither end takes a larger archive, compressed or not.
pub const MAX_ARCHIVE: u32 = 100 * 1024 * 1024;
const UTF8_TEXT: &str = "public.utf8-plain-text";

/// ServerInit, with the name field's extended structure taken apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInit {
    pub width: u16,
    pub height: u16,
    /// Session flags: 0x01 observe only, 0x02 may control, 0x08 no capture.
    pub flags: Option<u32>,
    /// The client message types the Mac accepts, one bit each, most
    /// significant first.
    pub commands: Option<[u8; 16]>,
    pub name: String,
}

impl ServerInit {
    /// The extended form is a u16 zero, u32 flags, a 16-byte bitmap, then the
    /// UTF-8 name. Anything else is a plain name.
    pub fn from_name_field(width: u16, height: u16, field: &[u8]) -> Self {
        if field.len() >= 22 && field[0] == 0 && field[1] == 0 {
            Self {
                width,
                height,
                flags: Some(u32::from_be_bytes([field[2], field[3], field[4], field[5]])),
                commands: field[6..22].try_into().ok(),
                name: String::from_utf8_lossy(&field[22..]).into_owned(),
            }
        } else {
            Self {
                width,
                height,
                flags: None,
                commands: None,
                name: String::from_utf8_lossy(field).into_owned(),
            }
        }
    }

    /// Whether the Mac says it accepts client message `kind`.
    pub fn accepts(&self, kind: u8) -> Option<bool> {
        let bits = self.commands?;
        let byte = bits.get(usize::from(kind / 8))?;
        Some(byte >> (7 - kind % 8) & 1 == 1)
    }
}

/// Connects, answers as 003.889 and signs in with type 30. No reason comes
/// with a refusal on this revision.
pub async fn sign_in(
    host: &str,
    port: u16,
    user: &str,
    password: &str,
) -> Result<(Box<dyn VncStream>, ServerInit, String), String> {
    let step = Duration::from_secs(15);
    let tcp = tokio::time::timeout(step, TcpStream::connect((host, port)))
        .await
        .map_err(|_| "connect timed out".to_owned())?
        .map_err(|e| format!("connect: {e}"))?;
    let _ = tcp.set_nodelay(true);
    let mut s: Box<dyn VncStream> = Box::new(tcp);
    let io = |e: std::io::Error| format!("sign-in: {e}");

    let mut version = [0u8; 12];
    s.read_exact(&mut version).await.map_err(io)?;
    let banner = String::from_utf8_lossy(&version).trim_end().to_owned();
    if &version[..8] != b"RFB 003." {
        return Err(format!("not RFB: {banner:?}"));
    }
    s.write_all(VERSION).await.map_err(io)?;
    let n = s.read_u8().await.map_err(io)?;
    let mut offered = vec![0u8; usize::from(n)];
    s.read_exact(&mut offered).await.map_err(io)?;
    if !offered.contains(&m::SEC_ARD) {
        return Err(format!(
            "the Mac didn't offer type 30 to 003.889 (offered {offered:?})"
        ));
    }
    s.write_all(&[m::SEC_ARD]).await.map_err(io)?;
    let generator = s.read_u16().await.map_err(io)?;
    let key_len = usize::from(s.read_u16().await.map_err(io)?);
    if key_len == 0 || key_len > MAX_ARD_KEY_LEN {
        return Err(format!("bad type-30 key length {key_len}"));
    }
    let mut prime = vec![0u8; key_len];
    let mut server_pub = vec![0u8; key_len];
    s.read_exact(&mut prime).await.map_err(io)?;
    s.read_exact(&mut server_pub).await.map_err(io)?;
    let ch = ArdChallenge {
        generator,
        key_len,
        prime,
        server_pub,
    };
    let (user, password) = (user.to_owned(), password.to_owned());
    let reply = tokio::task::spawn_blocking(move || ard_response(&ch, &user, &password))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    s.write_all(&reply).await.map_err(io)?;
    let result = s.read_u32().await.map_err(io)?;
    if result != 0 {
        return Err(format!(
            "the Mac refused the sign-in (result {result}): a wrong password, or the user lacks Screen Sharing access"
        ));
    }

    s.write_all(&[CLIENT_INIT]).await.map_err(io)?;
    let (w, h) = (
        s.read_u16().await.map_err(io)?,
        s.read_u16().await.map_err(io)?,
    );
    let mut pf = [0u8; 16];
    s.read_exact(&mut pf).await.map_err(io)?;
    let len = s.read_u32().await.map_err(io)? as usize;
    if len > 4096 {
        return Err(format!("ServerInit name of {len} bytes"));
    }
    let mut field = vec![0u8; len];
    s.read_exact(&mut field).await.map_err(io)?;
    Ok((s, ServerInit::from_name_field(w, h, &field), banner))
}

/// `ViewerInfo`: 62 bytes of numbers after its header — viewer class 1,
/// application 2 (Screen Sharing) version 6.1.0, macOS 26.6.2, and a 32-byte
/// bitmap of the server messages the viewer handles. Bit 20 (MiscStatus) is
/// what lets the Mac send pasteboard notifications.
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
    // The bitmap Apple's viewer sends.
    for (at, byte) in [(0, 0xb0), (2, 0x0c), (3, 0x03), (4, 0x90), (10, 0x40)] {
        msg[34 + at] = byte;
    }
    msg
}

/// `SetMode(control)`.
pub fn set_mode_control() -> [u8; 4] {
    [SET_MODE, 0, 0, 1]
}

/// `AutoPasteboard(start)`: the Mac watches its pasteboard and says when it
/// changes. Must come after ViewerInfo and SetMode.
pub fn auto_pasteboard_start() -> [u8; 8] {
    [AUTO_PASTEBOARD, 0, 0, 1, 0, 0, 0, 0]
}

/// Asks for the whole pasteboard; the Mac echoes `id` in its reply.
pub fn fetch(id: u32) -> [u8; 8] {
    let mut msg = [FETCH, 0, 0, 0, 0, 0, 0, 0];
    msg[4..].copy_from_slice(&id.to_be_bytes());
    msg
}

/// Puts `text` on the Mac's pasteboard: a header, then the archive deflated
/// with one sync flush.
pub fn send_text(id: u32, text: &str) -> Vec<u8> {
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

pub fn deflate_sync(input: &[u8]) -> Vec<u8> {
    let mut z = Compress::new(Compression::best(), true);
    let mut out = Vec::with_capacity(input.len() + input.len() / 8 + 64);
    loop {
        if out.capacity() - out.len() < 64 {
            out.reserve(out.capacity().max(64));
        }
        let read = z.total_in() as usize;
        let before = out.len();
        z.compress_vec(&input[read..], &mut out, FlushCompress::Sync)
            .expect("deflate");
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

/// Inflates a pasteboard archive that should come to `size` bytes.
pub fn inflate(compressed: &[u8], size: usize) -> Result<Vec<u8>, String> {
    let mut z = Decompress::new(true);
    let mut out = Vec::with_capacity(size.max(64));
    loop {
        let read = z.total_in() as usize;
        let before = out.len();
        if out.len() == out.capacity() {
            out.reserve(64 * 1024);
        }
        z.decompress_vec(&compressed[read..], &mut out, FlushDecompress::Sync)
            .map_err(|e| format!("inflate: {e}"))?;
        if z.total_in() as usize == compressed.len() && out.len() < out.capacity() {
            break;
        }
        if out.len() == before && z.total_in() as usize == read {
            break;
        }
        if out.len() > MAX_ARCHIVE as usize {
            return Err("archive inflates past 100 MiB".into());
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
        let b = bytes
            .get(*at..*at + n)
            .ok_or_else(|| format!("a {n}-byte field runs past the archive at byte {at}"))?;
        *at += n;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_messages_have_their_measured_shapes() {
        let info = viewer_info();
        assert_eq!(info[..10], [0x21, 0, 0, 62, 0, 1, 0, 0, 0, 2]);
        assert_eq!(info[10..22], [0, 0, 0, 6, 0, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(info[22..34], [0, 0, 0, 26, 0, 0, 0, 6, 0, 0, 0, 2]);
        assert_eq!(info[34..40], [0xb0, 0, 0x0c, 0x03, 0x90, 0]);
        assert_eq!(info[44], 0x40);
        assert_eq!(set_mode_control(), [0x0a, 0, 0, 1]);
        assert_eq!(auto_pasteboard_start(), [0x15, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(fetch(0x1234_5678), [0x0b, 0, 0, 0, 0x12, 0x34, 0x56, 0x78]);
    }

    #[test]
    fn sent_text_inflates_to_one_text_flavor() {
        let msg = send_text(7, "copied ☕");
        assert_eq!(msg[..8], [0x1f, 0, 0, 0, 0, 0, 0, 7]);
        let size = u32::from_be_bytes(msg[8..12].try_into().unwrap()) as usize;
        let clen = u32::from_be_bytes(msg[12..16].try_into().unwrap()) as usize;
        assert_eq!(msg.len(), 16 + clen);
        // One sync flush: the stream ends on the empty stored block's marker.
        assert_eq!(msg[msg.len() - 4..], [0, 0, 0xff, 0xff]);
        let archive = inflate(&msg[16..], size).unwrap();
        assert_eq!(archive.len(), size);
        let items = parse_archive(&archive).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0][0].text().as_deref(), Some("copied ☕"));
    }

    #[test]
    fn empty_text_clears_with_an_item_of_no_flavors() {
        assert_eq!(archive_text(""), [0, 0, 0, 0]);
        assert_eq!(parse_archive(&[0, 0, 0, 0]).unwrap(), vec![vec![]]);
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
        assert_eq!(items[1][0].text().as_deref(), Some("second"));
        assert!(parse_archive(&a[..a.len() - 1]).is_err());
    }

    #[test]
    fn server_init_name_field_comes_apart() {
        let mut field = vec![0, 0, 0, 0, 0, 0x52];
        let mut bits = [0u8; 16];
        bits[2] = 0x04; // 0x15, AutoPasteboard
        field.extend(bits);
        field.extend("Mac mini".as_bytes());
        let init = ServerInit::from_name_field(1920, 1080, &field);
        assert_eq!(init.flags, Some(0x52));
        assert_eq!(init.name, "Mac mini");
        assert_eq!(init.accepts(AUTO_PASTEBOARD), Some(true));
        assert_eq!(init.accepts(FETCH), Some(false));
        let plain = ServerInit::from_name_field(1, 1, b"Halo test");
        assert_eq!((plain.flags, plain.accepts(0x15)), (None, None));
        assert_eq!(plain.name, "Halo test");
    }
}

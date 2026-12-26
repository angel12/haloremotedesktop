//! Golden-frame recordings (spec §10): the fast-path updates of a session,
//! decrypted and uncompressed, replayed into IronRDP's decoder in tests.
//!
//! Format: `HRDPCAP1`, then u16 LE width, height, io channel, user channel,
//! u32 LE share id, then records of u32 LE length + one fast-path frame.
//! Recordings start after sign-in, so they hold no credentials; what was on
//! the screen is in them, so capture a desktop with nothing private on it.
//!
//! The recorder is only built with the `capture` feature, which the app
//! never enables.

use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_pdu::Action;
use ironrdp_session::image::DecodedImage;
use ironrdp_session::ActiveStageBuilder;
use ironrdp_svc::StaticChannelSet;
use sha2::{Digest, Sha256};

pub const MAGIC: &[u8; 8] = b"HRDPCAP1";

/// What the decoder needs to know about the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub width: u16,
    pub height: u16,
    pub io_channel_id: u16,
    pub user_channel_id: u16,
    pub share_id: u32,
}

impl Header {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        for v in [
            self.width,
            self.height,
            self.io_channel_id,
            self.user_channel_id,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&self.share_id.to_le_bytes());
        out
    }
}

/// One record: a length and a fast-path frame.
pub fn record(frame: &[u8]) -> Vec<u8> {
    let mut out = (frame.len() as u32).to_le_bytes().to_vec();
    out.extend_from_slice(frame);
    out
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// The final image of a recording, as BGRA rows `width * 4` bytes apart.
pub fn replay(bytes: &[u8]) -> Result<(u16, u16, Vec<u8>), String> {
    if bytes.get(..8) != Some(MAGIC.as_slice()) {
        return Err("not a Halo RDP recording".into());
    }
    let header = (|| {
        Some(Header {
            width: u16_at(bytes, 8)?,
            height: u16_at(bytes, 10)?,
            io_channel_id: u16_at(bytes, 12)?,
            user_channel_id: u16_at(bytes, 14)?,
            share_id: u32_at(bytes, 16)?,
        })
    })()
    .ok_or("truncated header")?;
    let mut stage = ActiveStageBuilder {
        static_channels: StaticChannelSet::new(),
        user_channel_id: header.user_channel_id,
        io_channel_id: header.io_channel_id,
        message_channel_id: None,
        share_id: header.share_id,
        compression_type: None,
        enable_server_pointer: true,
        pointer_software_rendering: false,
    }
    .build();
    let mut image = DecodedImage::new(PixelFormat::BgrA32, header.width, header.height);
    let mut i = 20;
    while i < bytes.len() {
        let len = u32_at(bytes, i).ok_or("truncated record")? as usize;
        let frame = bytes.get(i + 4..i + 4 + len).ok_or("truncated record")?;
        stage
            .process(&mut image, Action::FastPath, frame, None)
            .map_err(|e| e.to_string())?;
        i += 4 + len;
    }
    Ok((header.width, header.height, image.data().to_vec()))
}

/// SHA-256 of a replayed image, in lowercase hex.
pub fn image_hash(pixels: &[u8]) -> String {
    Sha256::digest(pixels)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Appends a session's fast-path frames to a file. Errors stop recording.
#[cfg(feature = "capture")]
pub(crate) struct Recorder(Option<std::fs::File>);

#[cfg(feature = "capture")]
impl Recorder {
    /// Where to record, from `HALO_RDP_CAPTURE`; also turns bulk
    /// compression off, so each frame decodes on its own.
    pub(crate) fn path() -> Option<std::path::PathBuf> {
        std::env::var_os("HALO_RDP_CAPTURE").map(Into::into)
    }

    pub(crate) fn start(header: Header) -> Option<Self> {
        use std::io::Write as _;
        let mut file = std::fs::File::create(Self::path()?).ok()?;
        file.write_all(&header.encode()).ok()?;
        Some(Self(Some(file)))
    }

    pub(crate) fn frame(&mut self, frame: &[u8]) {
        use std::io::Write as _;
        if let Some(file) = &mut self.0 {
            if file.write_all(&record(frame)).is_err() {
                self.0 = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_recording_is_a_black_image() {
        let header = Header {
            width: 4,
            height: 2,
            io_channel_id: 1003,
            user_channel_id: 1007,
            share_id: 0x1_03ea,
        };
        let (w, h, px) = replay(&header.encode()).unwrap();
        assert_eq!((w, h, px.len()), (4, 2, 32));
        assert!(px
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[..3] == [0, 0, 0]));
    }

    #[test]
    fn junk_is_refused() {
        assert!(replay(b"nope").is_err());
        let mut truncated = Header {
            width: 1,
            height: 1,
            io_channel_id: 0,
            user_channel_id: 0,
            share_id: 0,
        }
        .encode();
        truncated.extend_from_slice(&record(&[1, 2, 3])[..5]);
        assert!(replay(&truncated).is_err());
    }
}

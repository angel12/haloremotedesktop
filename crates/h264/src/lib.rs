//! H.264 decoding for Halo's KVM connections: Annex-B parsing, the picture size an SPS
//! announces, and the decoder interface a session drives one access unit at a time.
#![deny(unsafe_code)]

mod annexb;
#[cfg(not(target_vendor = "apple"))]
mod openh264;
mod sps;
mod stub;
#[cfg(target_vendor = "apple")]
#[allow(unsafe_code)]
mod vt;

pub use annexb::{nal_type, nal_units, to_length_prefixed, ParameterSets};
#[cfg(not(target_vendor = "apple"))]
pub use openh264::OpenH264Decoder;
pub use sps::{parse_sps, SpsInfo};
pub use stub::StubDecoder;
#[cfg(target_vendor = "apple")]
pub use vt::VtDecoder;

/// One decoded picture, borrowed from the decoder for the duration of the callback.
pub struct DecodedFrame<'a> {
    pub width: u32,
    pub height: u32,
    /// Bytes per row; at least `width * 4`.
    pub stride: usize,
    /// `stride * height` bytes of BGRA pixels.
    pub bgra: &'a [u8],
}

/// Why an access unit produced no picture.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("the H.264 data is malformed: {0}")]
    Corrupt(&'static str),
    /// A slice arrived that depends on pictures the decoder never saw: no parameter sets
    /// yet, or no IDR since the start or the last reset. The caller should request a key frame.
    #[error("no picture can be decoded until a key frame arrives")]
    NeedKeyframe,
    #[error("the decoder's session was lost")]
    SessionLost,
    #[error("this device can't decode the video: {0}")]
    Unsupported(String),
}

/// A decoder that turns Annex-B access units into BGRA pictures.
pub trait H264Decoder: Send {
    /// Decodes one Annex-B access unit, calling `f` with the picture if there is one.
    /// Returns whether a picture was produced. An access unit that carries only
    /// parameter sets produces none and is not an error.
    fn decode(
        &mut self,
        au: &[u8],
        f: &mut dyn FnMut(DecodedFrame<'_>),
    ) -> Result<bool, DecodeError>;
    /// Forgets parameter sets and state; the next picture must follow a key frame.
    fn reset(&mut self);
}

/// The best decoder this build has: VideoToolbox on Apple devices, OpenH264 elsewhere.
pub fn platform_decoder() -> Box<dyn H264Decoder> {
    #[cfg(target_vendor = "apple")]
    return Box::new(VtDecoder::new());
    #[cfg(not(target_vendor = "apple"))]
    match OpenH264Decoder::new() {
        Ok(decoder) => Box::new(decoder),
        // OpenH264 failing to start is not expected; fall back to the stand-in.
        Err(_) => Box::new(StubDecoder::new()),
    }
}

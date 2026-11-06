//! H.264 decoding for Halo's KVM connections: Annex-B parsing, the picture size an SPS
//! announces, and the decoder interface a session drives one access unit at a time.
#![forbid(unsafe_code)]

mod annexb;
mod sps;
mod stub;

pub use annexb::{nal_type, nal_units, to_length_prefixed, ParameterSets};
pub use sps::{parse_sps, SpsInfo};
pub use stub::StubDecoder;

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

/// The best decoder this build has. For now that is the stand-in on every platform.
pub fn platform_decoder() -> Box<dyn H264Decoder> {
    Box::new(StubDecoder::new())
}

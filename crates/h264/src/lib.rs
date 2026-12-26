//! H.264 decoding for Halo's KVM connections: Annex-B parsing, the picture size an SPS
//! announces, and the decoder interface a session drives one access unit at a time.
#![deny(unsafe_code)]

mod annexb;
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod ffmpeg;
#[cfg(not(target_vendor = "apple"))]
mod openh264;
mod sps;
mod stub;
#[cfg(target_vendor = "apple")]
#[allow(unsafe_code)]
mod vt;
#[cfg(not(target_vendor = "apple"))]
mod yuv;

pub use annexb::{nal_type, nal_units, to_length_prefixed, ParameterSets};
#[cfg(target_os = "linux")]
pub use ffmpeg::FfmpegDecoder;
#[cfg(not(target_vendor = "apple"))]
pub use openh264::{Library, OpenH264Decoder};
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

/// The best decoder this build has. On Apple devices, VideoToolbox. Elsewhere, the
/// first of these that works:
/// 1. Cisco's OpenH264 library, if `HALO_OPENH264_LIB` names one;
/// 2. on Linux, the system's FFmpeg, unless `HALO_H264_DECODER=openh264`;
/// 3. the OpenH264 code built into Halo.
pub fn platform_decoder() -> Box<dyn H264Decoder> {
    #[cfg(target_vendor = "apple")]
    return Box::new(VtDecoder::new());
    #[cfg(not(target_vendor = "apple"))]
    {
        let library = Library::from_env();
        if library != Library::Builtin {
            match OpenH264Decoder::with_library(library) {
                Ok(decoder) => return Box::new(decoder),
                Err(e) => eprintln!("halo: {e}; using another decoder"),
            }
        }
        #[cfg(target_os = "linux")]
        if std::env::var("HALO_H264_DECODER").as_deref() != Ok("openh264") {
            // No FFmpeg, or one without H.264, isn't worth a message: OpenH264 is next.
            if let Ok(decoder) = FfmpegDecoder::new() {
                return Box::new(decoder);
            }
        }
        builtin_or_error(OpenH264Decoder::new())
    }
}

#[cfg(not(target_vendor = "apple"))]
fn builtin_or_error(result: Result<OpenH264Decoder, DecodeError>) -> Box<dyn H264Decoder> {
    match result {
        Ok(decoder) => Box::new(decoder),
        Err(DecodeError::Unsupported(reason)) => Box::new(Unavailable(reason)),
        Err(error) => Box::new(Unavailable(error.to_string())),
    }
}

#[cfg(not(target_vendor = "apple"))]
struct Unavailable(String);

#[cfg(not(target_vendor = "apple"))]
impl H264Decoder for Unavailable {
    fn decode(
        &mut self,
        _au: &[u8],
        _f: &mut dyn FnMut(DecodedFrame<'_>),
    ) -> Result<bool, DecodeError> {
        Err(DecodeError::Unsupported(self.0.clone()))
    }

    fn reset(&mut self) {}
}

#[cfg(all(test, not(target_vendor = "apple")))]
#[test]
fn failed_initialization_never_paints_a_stand_in_picture() {
    let error = DecodeError::Unsupported("OpenH264 failed to start".into());
    let mut decoder = builtin_or_error(Err(error.clone()));
    let stream = include_bytes!("../tests/fixtures/solid-320x240.h264");
    for _ in 0..2 {
        assert_eq!(
            decoder.decode(stream, &mut |_| panic!("unexpected picture")),
            Err(error.clone())
        );
        decoder.reset();
    }
}

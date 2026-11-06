//! A decoder that paints solid frames at the SPS size, for platforms without a hardware
//! decoder and for tests that need pictures without decoding anything.
use crate::annexb::{nal_type, nal_units, ParameterSets, NAL_IDR, NAL_SLICE};
use crate::sps::parse_sps;
use crate::{DecodeError, DecodedFrame, H264Decoder};

/// The BGRA pixel every stand-in frame is filled with.
pub const STUB_PIXEL: [u8; 4] = [0x40, 0x80, 0xC0, 0xFF];

/// Emits one solid [`STUB_PIXEL`] frame, at the latest SPS's size, per slice NAL unit.
///
/// A slice that arrives before an SPS, or before the first IDR since the start or the last
/// [`reset`](H264Decoder::reset), fails with [`DecodeError::NeedKeyframe`]. An access unit
/// with no slices produces no picture and no error.
#[derive(Default)]
pub struct StubDecoder {
    params: ParameterSets,
    size: Option<(u32, u32)>,
    seen_idr: bool,
    pixels: Vec<u8>,
}

impl StubDecoder {
    pub fn new() -> Self {
        Self::default()
    }
}

impl H264Decoder for StubDecoder {
    fn decode(
        &mut self,
        au: &[u8],
        f: &mut dyn FnMut(DecodedFrame<'_>),
    ) -> Result<bool, DecodeError> {
        let nals = nal_units(au);
        if self.params.update(&nals) {
            self.size = None;
            if let Some(sps) = self.params.sps() {
                let info = parse_sps(sps)?;
                self.size = Some((info.width, info.height));
            }
        }
        let mut produced = false;
        for nal in &nals {
            match nal_type(nal) {
                NAL_IDR => self.seen_idr = true,
                NAL_SLICE if !self.seen_idr => return Err(DecodeError::NeedKeyframe),
                NAL_SLICE => {}
                _ => continue,
            }
            let Some((width, height)) = self.size else {
                return Err(DecodeError::NeedKeyframe);
            };
            let stride = width as usize * 4;
            self.pixels.clear();
            for _ in 0..width as usize * height as usize {
                self.pixels.extend_from_slice(&STUB_PIXEL);
            }
            f(DecodedFrame {
                width,
                height,
                stride,
                bgra: &self.pixels,
            });
            produced = true;
        }
        Ok(produced)
    }

    fn reset(&mut self) {
        self.params.clear();
        self.size = None;
        self.seen_idr = false;
    }
}

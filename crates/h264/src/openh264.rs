//! A software H.264 decoder for platforms without VideoToolbox, built on Cisco's OpenH264.
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;

use crate::annexb::{nal_type, nal_units, ParameterSets, NAL_IDR, NAL_SLICE};
use crate::sps::parse_sps;
use crate::{DecodeError, DecodedFrame, H264Decoder};

/// Decodes Annex-B access units in software with OpenH264, to BGRA.
///
/// Licence: OpenH264 is BSD-2-Clause, but Cisco's H.264 patent licence covers only
/// Cisco's own prebuilt binaries. This decoder compiles the OpenH264 sources into the
/// application, so that patent grant does not apply to it; whoever ships a build is
/// responsible for any H.264 patent licensing it needs.
///
/// A slice that arrives before an SPS, or before the first IDR since construction or the
/// last [`reset`](H264Decoder::reset), fails with [`DecodeError::NeedKeyframe`]. So does the
/// first slice after OpenH264 reports a corrupt stream. An access unit with no slices
/// produces no picture and no error.
pub struct OpenH264Decoder {
    decoder: Decoder,
    params: ParameterSets,
    seen_idr: bool,
    pixels: Vec<u8>,
}

impl OpenH264Decoder {
    /// Creates a decoder, or fails if OpenH264 can't initialise.
    pub fn new() -> Result<Self, DecodeError> {
        Ok(Self {
            decoder: new_decoder()?,
            params: ParameterSets::new(),
            seen_idr: false,
            pixels: Vec::new(),
        })
    }
}

fn new_decoder() -> Result<Decoder, DecodeError> {
    Decoder::new().map_err(|e| DecodeError::Unsupported(format!("OpenH264 failed to start: {e}")))
}

fn clamp(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// Converts BT.601 limited-range I420 to BGRA with opaque alpha, into `out`.
fn yuv_to_bgra(yuv: &impl YUVSource, out: &mut [u8]) {
    let (width, height) = yuv.dimensions();
    let (ys, us, vs) = yuv.strides();
    let (y_plane, u_plane, v_plane) = (yuv.y(), yuv.u(), yuv.v());
    for row in 0..height {
        let y_row = &y_plane[row * ys..row * ys + width];
        let u_row = &u_plane[(row / 2) * us..];
        let v_row = &v_plane[(row / 2) * vs..];
        let dst = &mut out[row * width * 4..(row + 1) * width * 4];
        for (x, (px, &y)) in dst.as_chunks_mut::<4>().0.iter_mut().zip(y_row).enumerate() {
            let c = (y as i32 - 16) * 298;
            let d = u_row[x / 2] as i32 - 128;
            let e = v_row[x / 2] as i32 - 128;
            px[0] = clamp((c + 516 * d + 128) >> 8);
            px[1] = clamp((c - 100 * d - 208 * e + 128) >> 8);
            px[2] = clamp((c + 409 * e + 128) >> 8);
            px[3] = 255;
        }
    }
}

impl H264Decoder for OpenH264Decoder {
    fn decode(
        &mut self,
        au: &[u8],
        f: &mut dyn FnMut(DecodedFrame<'_>),
    ) -> Result<bool, DecodeError> {
        let nals = nal_units(au);
        if nals.is_empty() {
            return if au.is_empty() {
                Ok(false)
            } else {
                Err(DecodeError::Corrupt("no Annex-B start code"))
            };
        }
        if self.params.update(&nals) {
            if let Some(sps) = self.params.sps() {
                parse_sps(sps)?;
            }
        }
        let mut has_slice = false;
        for nal in &nals {
            match nal_type(nal) {
                NAL_IDR => {
                    self.seen_idr = true;
                    has_slice = true;
                }
                NAL_SLICE if !self.seen_idr || self.params.sps().is_none() => {
                    return Err(DecodeError::NeedKeyframe);
                }
                NAL_SLICE => has_slice = true,
                _ => {}
            }
        }
        if !has_slice {
            // Parameter sets and the like: let OpenH264 learn them, but there's no picture.
            return match self.decoder.decode(au) {
                Ok(_) => Ok(false),
                Err(_) => Err(DecodeError::Corrupt("OpenH264 rejected the parameter sets")),
            };
        }
        let yuv = match self.decoder.decode(au) {
            Ok(Some(yuv)) => yuv,
            Ok(None) => return Ok(false),
            Err(_) => {
                self.seen_idr = false;
                return Err(DecodeError::Corrupt(
                    "OpenH264 could not decode the picture",
                ));
            }
        };
        let (width, height) = yuv.dimensions();
        if width == 0 || height == 0 {
            return Err(DecodeError::Corrupt("the picture is empty"));
        }
        self.pixels.resize(width * height * 4, 0);
        yuv_to_bgra(&yuv, &mut self.pixels);
        f(DecodedFrame {
            width: width as u32,
            height: height as u32,
            stride: width * 4,
            bgra: &self.pixels,
        });
        Ok(true)
    }

    fn reset(&mut self) {
        self.params.clear();
        self.seen_idr = false;
        if let Ok(decoder) = new_decoder() {
            self.decoder = decoder;
        }
    }
}

//! A software H.264 decoder for platforms without VideoToolbox, built on Cisco's OpenH264.
use std::path::PathBuf;

use openh264::decoder::{Decoder, DecoderConfig};
use openh264::formats::YUVSource;
use openh264::OpenH264API;

use crate::annexb::{nal_type, nal_units, ParameterSets, NAL_IDR, NAL_SLICE};
use crate::sps::parse_sps;
use crate::yuv::{self, Planes};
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
    library: Library,
    decoder: Decoder,
    params: ParameterSets,
    seen_idr: bool,
    pixels: Vec<u8>,
}

/// Where the OpenH264 code comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Library {
    /// Compiled into this program from source.
    Builtin,
    /// Cisco's prebuilt shared library at this path (`libopenh264-2.7.0-linux64.8.so`,
    /// `openh264-2.7.0-win64.dll`, …). It loads only if its SHA-256 is one of the
    /// builds Cisco published, as the `openh264` crate lists them (2.6.0 and 2.7.0).
    /// Cisco's patent licence covers this binary when the user's machine downloads
    /// it from Cisco, which the built-in code doesn't get.
    Cisco(PathBuf),
}

impl Library {
    /// Cisco's library if `HALO_OPENH264_LIB` names one, else the built-in code.
    pub fn from_env() -> Self {
        match std::env::var_os("HALO_OPENH264_LIB") {
            Some(path) if !path.is_empty() => Self::Cisco(path.into()),
            _ => Self::Builtin,
        }
    }
}

impl OpenH264Decoder {
    /// Creates a decoder with the built-in OpenH264, or fails if it can't initialise.
    pub fn new() -> Result<Self, DecodeError> {
        Self::with_library(Library::Builtin)
    }

    /// Creates a decoder with `library`; fails if it can't be loaded or initialised.
    pub fn with_library(library: Library) -> Result<Self, DecodeError> {
        Ok(Self {
            decoder: new_decoder(&library)?,
            library,
            params: ParameterSets::new(),
            seen_idr: false,
            pixels: Vec::new(),
        })
    }

    /// The library this decoder runs on.
    pub fn library(&self) -> &Library {
        &self.library
    }
}

fn new_decoder(library: &Library) -> Result<Decoder, DecodeError> {
    let api = match library {
        Library::Builtin => OpenH264API::from_source(),
        Library::Cisco(path) => OpenH264API::from_blob_path(path).map_err(|e| {
            DecodeError::Unsupported(format!(
                "Cisco's OpenH264 library at {} can't be used: {e}",
                path.display()
            ))
        })?,
    };
    Decoder::with_api_config(api, DecoderConfig::new())
        .map_err(|e| DecodeError::Unsupported(format!("OpenH264 failed to start: {e}")))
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
        let (ys, us, vs) = yuv.strides();
        let planes = Planes {
            width,
            height,
            y: yuv.y(),
            u: yuv.u(),
            v: yuv.v(),
            y_stride: ys,
            u_stride: us,
            v_stride: vs,
            full_range: false,
        };
        if !planes.complete() {
            return Err(DecodeError::Corrupt("OpenH264 returned short planes"));
        }
        yuv::to_bgra(&planes, &mut self.pixels);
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
        if let Ok(decoder) = new_decoder(&self.library) {
            self.decoder = decoder;
        }
    }
}

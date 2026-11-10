//! The system FFmpeg decoder against the x264 fixtures (Linux only). Each test skips,
//! saying so, when this machine has no FFmpeg with H.264.
#![cfg(target_os = "linux")]
mod common;

use common::{access_units, fixture};
use halo_h264::{DecodeError, FfmpegDecoder, H264Decoder, OpenH264Decoder};

fn ffmpeg() -> Option<FfmpegDecoder> {
    match FfmpegDecoder::new() {
        Ok(decoder) => Some(decoder),
        Err(e) => {
            eprintln!("skipping: no usable FFmpeg here ({e})");
            None
        }
    }
}

/// Every picture of a fixture, as (width, height, BGRA rows without padding).
fn pictures(decoder: &mut dyn H264Decoder, name: &str) -> Vec<(u32, u32, Vec<u8>)> {
    let mut out = Vec::new();
    for au in access_units(&fixture(name)) {
        decoder
            .decode(&au, &mut |f| {
                let row = f.width as usize * 4;
                let pixels = f
                    .bgra
                    .chunks(f.stride)
                    .flat_map(|r| &r[..row])
                    .copied()
                    .collect();
                out.push((f.width, f.height, pixels));
            })
            .unwrap();
    }
    out
}

fn decode(decoder: &mut FfmpegDecoder, au: &[u8]) -> Result<bool, DecodeError> {
    decoder.decode(au, &mut |_| {})
}

#[test]
fn ffmpeg_decodes_exactly_like_openh264() {
    for name in ["solid-320x240.h264", "resize-160x120-to-168x100.h264"] {
        let Some(mut ours) = ffmpeg() else { return };
        let mut reference = OpenH264Decoder::new().unwrap();
        let (a, b) = (pictures(&mut ours, name), pictures(&mut reference, name));
        assert!(!a.is_empty(), "{name} decoded");
        assert_eq!(a.len(), b.len(), "{name}: one picture per access unit");
        // Conforming decoders agree to the bit on the same stream.
        for (i, (x, y)) in a.iter().zip(&b).enumerate() {
            assert_eq!((x.0, x.1), (y.0, y.1), "{name}: picture {i}'s size");
            assert!(x.2 == y.2, "{name}: picture {i}'s pixels differ");
        }
    }
}

#[test]
fn a_picture_comes_out_for_each_access_unit() {
    let Some(mut decoder) = ffmpeg() else { return };
    let units = access_units(&fixture("solid-320x240.h264"));
    for (i, au) in units.iter().enumerate() {
        let mut sizes = Vec::new();
        let produced = decoder
            .decode(au, &mut |f| sizes.push((f.width, f.height)))
            .unwrap();
        assert!(produced, "access unit {i} gave its picture at once");
        assert_eq!(sizes, [(320, 240)], "access unit {i}");
    }
}

#[test]
fn key_frame_rules_hold() {
    let Some(mut decoder) = ffmpeg() else { return };
    let units = access_units(&fixture("solid-320x240.h264"));
    assert_eq!(
        decode(&mut decoder, &units[1]),
        Err(DecodeError::NeedKeyframe)
    );
    assert_eq!(decode(&mut decoder, &units[0]), Ok(true));
    assert_eq!(decode(&mut decoder, &units[1]), Ok(true));
    decoder.reset();
    assert_eq!(
        decode(&mut decoder, &units[2]),
        Err(DecodeError::NeedKeyframe)
    );
    assert_eq!(decode(&mut decoder, &units[0]), Ok(true));
}

#[test]
fn garbage_is_an_error_not_a_panic() {
    let Some(mut decoder) = ffmpeg() else { return };
    assert!(decode(&mut decoder, b"not h264 at all").is_err());
    assert!(decode(&mut decoder, &[0, 0, 0, 1, 0x65, 0xff, 0xff, 0xff]).is_err());
    assert_eq!(decode(&mut decoder, &[]), Ok(false));
    // Still usable afterwards, from a key frame.
    let units = access_units(&fixture("solid-320x240.h264"));
    assert_eq!(decode(&mut decoder, &units[0]), Ok(true));
}

#[test]
fn the_platform_decoder_agrees_with_ffmpeg() {
    if ffmpeg().is_none() {
        return;
    }
    // The pixels can't tell FFmpeg from OpenH264 (they agree exactly); this checks
    // the platform decoder, FFmpeg here, decodes the fixture the same way.
    let mut platform = halo_h264::platform_decoder();
    let mut ours = ffmpeg().unwrap();
    let name = "solid-320x240.h264";
    assert_eq!(pictures(&mut *platform, name), pictures(&mut ours, name));
}

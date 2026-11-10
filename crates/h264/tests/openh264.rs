//! The OpenH264 decoder against real x264 streams (non-Apple targets only).
#![cfg(not(target_vendor = "apple"))]
mod common;

use common::{access_units, fixture};
use halo_h264::{nal_type, nal_units, DecodeError, H264Decoder, OpenH264Decoder};

fn decode(decoder: &mut OpenH264Decoder, au: &[u8]) -> Result<bool, DecodeError> {
    decoder.decode(au, &mut |_| {})
}

fn solid() -> Vec<Vec<u8>> {
    access_units(&fixture("solid-320x240.h264"))
}

#[test]
fn parameter_sets_alone_give_ok_false() {
    let stream = fixture("solid-320x240.h264");
    let mut au = Vec::new();
    for nal in nal_units(&stream)
        .into_iter()
        .filter(|n| matches!(nal_type(n), 7 | 8))
        .take(2)
    {
        au.extend_from_slice(&[0, 0, 0, 1]);
        au.extend_from_slice(nal);
    }
    let mut decoder = OpenH264Decoder::new().unwrap();
    assert_eq!(decode(&mut decoder, &au), Ok(false));
}

#[test]
fn a_slice_before_the_idr_needs_a_key_frame() {
    let units = solid();
    let mut decoder = OpenH264Decoder::new().unwrap();
    assert_eq!(
        decode(&mut decoder, &units[1]),
        Err(DecodeError::NeedKeyframe)
    );
    assert_eq!(decode(&mut decoder, &units[0]), Ok(true));
    assert_eq!(decode(&mut decoder, &units[1]), Ok(true));
}

#[test]
fn reset_then_a_delta_slice_needs_a_key_frame() {
    let units = solid();
    let mut decoder = OpenH264Decoder::new().unwrap();
    assert_eq!(decode(&mut decoder, &units[0]), Ok(true));
    decoder.reset();
    assert_eq!(
        decode(&mut decoder, &units[1]),
        Err(DecodeError::NeedKeyframe)
    );
    // The second IDR (with its parameter sets) restores decoding.
    assert_eq!(decode(&mut decoder, &units[6]), Ok(true));
    assert_eq!(decode(&mut decoder, &units[7]), Ok(true));
}

#[test]
fn garbage_is_an_error_not_a_panic() {
    let mut decoder = OpenH264Decoder::new().unwrap();
    assert!(matches!(
        decode(&mut decoder, &[1, 2, 3, 4, 5, 6, 7, 8]),
        Err(DecodeError::Corrupt(_))
    ));
    assert!(decode(&mut decoder, &[0, 0, 0, 1, 0x65, 0xFF, 0xFF, 0xFF, 0x12]).is_err());
    assert!(decode(&mut decoder, &[0, 0, 0, 1, 0x41, 0xFF, 0xFF]).is_err());
    // A truncated IDR after valid parameter sets must not panic either.
    let units = solid();
    let cut = &units[0][..units[0].len() - 40];
    let _ = decode(&mut decoder, cut);
    // And the decoder still works from the next key frame.
    assert_eq!(decode(&mut decoder, &units[6]), Ok(true));
}

#[test]
fn follows_a_resolution_change() {
    let units = access_units(&fixture("resize-160x120-to-168x100.h264"));
    let mut decoder = OpenH264Decoder::new().unwrap();
    let mut sizes = Vec::new();
    for au in &units {
        let produced = decoder
            .decode(au, &mut |f| sizes.push((f.width, f.height)))
            .unwrap();
        assert!(produced);
    }
    assert_eq!(&sizes[..4], &[(160, 120); 4]);
    assert_eq!(&sizes[4..], &[(168, 100); 4]);
}

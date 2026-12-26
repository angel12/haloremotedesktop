//! The VideoToolbox decoder against real x264 streams (Apple targets only).
#![cfg(target_vendor = "apple")]
mod common;

use common::{access_units, fixture};
use halo_h264::{platform_decoder, DecodeError, DecodedFrame, H264Decoder, VtDecoder};

/// What the test keeps of a picture: its size and the BGRA pixel at its centre.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shot {
    width: u32,
    height: u32,
    centre: [u8; 4],
}

fn shoot(frame: &DecodedFrame<'_>) -> Shot {
    assert!(frame.stride >= frame.width as usize * 4);
    assert_eq!(frame.bgra.len(), frame.stride * frame.height as usize);
    let at = (frame.height as usize / 2) * frame.stride + (frame.width as usize / 2) * 4;
    Shot {
        width: frame.width,
        height: frame.height,
        centre: frame.bgra[at..at + 4].try_into().unwrap(),
    }
}

fn decode_one(decoder: &mut dyn H264Decoder, au: &[u8]) -> Result<Option<Shot>, DecodeError> {
    let mut shot = None;
    let produced = decoder.decode(au, &mut |frame| shot = Some(shoot(&frame)))?;
    assert_eq!(produced, shot.is_some());
    Ok(shot)
}

fn near(actual: [u8; 4], bgr: [u8; 3]) -> bool {
    actual[3] == 255
        && actual[..3]
            .iter()
            .zip(bgr)
            .all(|(a, e)| a.abs_diff(e) <= 12)
}

const RED: [u8; 3] = [0, 0, 255];
const BLUE: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const WHITE: [u8; 3] = [255, 255, 255];

fn decode_all(decoder: &mut dyn H264Decoder, units: &[Vec<u8>]) -> Vec<Shot> {
    units
        .iter()
        .map(|au| decode_one(decoder, au).unwrap().expect("a picture"))
        .collect()
}

#[test]
fn decodes_the_solid_fixture_in_colour() {
    let units = access_units(&fixture("solid-320x240.h264"));
    let shots = decode_all(&mut VtDecoder::new(), &units);
    assert_eq!(shots.len(), 12);
    assert!(shots.iter().all(|s| (s.width, s.height) == (320, 240)));
    assert!(near(shots[0].centre, RED), "{:?}", shots[0]);
    assert!(near(shots[11].centre, BLUE), "{:?}", shots[11]);
}

#[test]
fn follows_a_resolution_change() {
    let units = access_units(&fixture("resize-160x120-to-168x100.h264"));
    let shots = decode_all(&mut VtDecoder::new(), &units);
    assert_eq!(shots.len(), 8);
    assert!(shots[..4].iter().all(|s| (s.width, s.height) == (160, 120)));
    assert!(shots[4..].iter().all(|s| (s.width, s.height) == (168, 100)));
    assert!(near(shots[3].centre, GREEN), "{:?}", shots[3]);
    assert!(near(shots[7].centre, WHITE), "{:?}", shots[7]);
}

#[test]
fn a_p_frame_needs_a_key_frame_first() {
    let units = access_units(&fixture("solid-320x240.h264"));
    let mut decoder = VtDecoder::new();
    assert_eq!(
        decode_one(&mut decoder, &units[1]),
        Err(DecodeError::NeedKeyframe)
    );
    assert!(decode_one(&mut decoder, &units[0]).unwrap().is_some());
}

#[test]
fn reset_waits_for_the_next_key_frame() {
    let units = access_units(&fixture("solid-320x240.h264"));
    let mut decoder = VtDecoder::new();
    decode_all(&mut decoder, &units[..3]);
    decoder.reset();
    assert_eq!(
        decode_one(&mut decoder, &units[3]),
        Err(DecodeError::NeedKeyframe)
    );
    assert!(decode_one(&mut decoder, &units[0]).unwrap().is_some());
}

#[test]
fn survives_a_garbage_slice_and_recovers() {
    let units = access_units(&fixture("solid-320x240.h264"));
    let mut decoder = VtDecoder::new();
    assert!(decode_one(&mut decoder, &units[0]).unwrap().is_some());
    let mut garbage = vec![0, 0, 0, 1, 0x41];
    garbage.extend((0..200u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8 | 1));
    // Corrupt data may fail or be concealed; it must not panic or wedge the decoder.
    let _ = decode_one(&mut decoder, &garbage);
    let again = decode_one(&mut decoder, &units[0])
        .or_else(|_| decode_one(&mut decoder, &units[0]))
        .unwrap();
    assert!(near(again.expect("a picture").centre, RED));
}

#[test]
fn the_platform_decoder_decodes_real_colours() {
    let units = access_units(&fixture("solid-320x240.h264"));
    let shot = decode_one(platform_decoder().as_mut(), &units[0])
        .unwrap()
        .unwrap();
    assert_ne!(
        shot.centre,
        [0x40, 0x80, 0xC0, 0xFF],
        "that is the stand-in"
    );
    assert!(near(shot.centre, RED), "{shot:?}");
}

#[test]
fn repeated_invalid_parameter_sets_do_not_count_as_a_successful_update() {
    let mut decoder = VtDecoder::new();
    let invalid = [0, 0, 1, 0x67, 0, 0, 1, 0x68];
    for _ in 0..2 {
        assert!(decode_one(&mut decoder, &invalid).is_err());
    }
}

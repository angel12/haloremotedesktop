//! The OpenH264 decoder against real x264 streams (non-Apple targets only).
#![cfg(not(target_vendor = "apple"))]
mod common;

use common::{access_units, fixture};
use halo_h264::{nal_type, nal_units, DecodeError, H264Decoder, Library, OpenH264Decoder};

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

/// Cisco's prebuilt library, when `HALO_OPENH264_LIB` names one. These tests
/// skip without it: CI doesn't download Cisco's binary.
fn cisco() -> Option<Library> {
    match Library::from_env() {
        Library::Builtin => {
            eprintln!("HALO_OPENH264_LIB isn't set: skipping the test with Cisco's library");
            None
        }
        cisco => Some(cisco),
    }
}

/// Every picture of a fixture, as (width, height, BGRA rows without padding).
fn pictures(decoder: &mut OpenH264Decoder, name: &str) -> Vec<(u32, u32, Vec<u8>)> {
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

#[test]
fn a_library_that_isnt_one_of_ciscos_builds_is_refused() {
    let missing = Library::Cisco("/nonexistent/libopenh264.so".into());
    let Err(DecodeError::Unsupported(message)) = OpenH264Decoder::with_library(missing) else {
        panic!("a missing library loaded");
    };
    assert!(message.contains("can't be used"), "{message}");

    // A real file whose SHA-256 isn't one Cisco published: never loaded.
    let stranger = format!(
        "{}/tests/fixtures/solid-320x240.h264",
        env!("CARGO_MANIFEST_DIR")
    );
    let Err(DecodeError::Unsupported(message)) =
        OpenH264Decoder::with_library(Library::Cisco(stranger.into()))
    else {
        panic!("a file with an unknown hash loaded");
    };
    assert!(message.contains("hash"), "{message}");
}

#[test]
fn ciscos_library_decodes_exactly_like_the_built_in_code() {
    let Some(cisco) = cisco() else { return };
    for name in ["solid-320x240.h264", "resize-160x120-to-168x100.h264"] {
        let mut builtin = OpenH264Decoder::new().unwrap();
        let mut theirs = OpenH264Decoder::with_library(cisco.clone()).unwrap();
        assert_eq!(theirs.library(), &cisco);
        let (a, b) = (pictures(&mut builtin, name), pictures(&mut theirs, name));
        assert!(!a.is_empty(), "{name} decoded");
        assert_eq!(a.len(), b.len(), "{name}: the same number of pictures");
        // H.264 decoding is exact: the same stream gives the same pixels.
        for (i, (x, y)) in a.iter().zip(&b).enumerate() {
            assert!(x == y, "{name}: picture {i} differs");
        }
    }
}

#[test]
fn ciscos_library_keeps_the_key_frame_rules() {
    let Some(cisco) = cisco() else { return };
    let units = solid();
    let mut decoder = OpenH264Decoder::with_library(cisco).unwrap();
    assert_eq!(
        decode(&mut decoder, &units[1]),
        Err(DecodeError::NeedKeyframe)
    );
    assert_eq!(decode(&mut decoder, &units[0]), Ok(true));
    assert_eq!(decode(&mut decoder, &units[1]), Ok(true));
    // `reset` reloads the same library and needs a key frame again.
    decoder.reset();
    assert_eq!(
        decode(&mut decoder, &units[2]),
        Err(DecodeError::NeedKeyframe)
    );
    assert_eq!(decode(&mut decoder, &units[0]), Ok(true));
}

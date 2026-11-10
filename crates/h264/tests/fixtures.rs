//! The stand-in decoder and the SPS parser against real x264 streams
//! (regenerate them with `scripts/make-h264-fixtures.sh`).
mod common;

use common::{access_units, fixture};
use halo_h264::{
    nal_type, nal_units, parse_sps, DecodeError, DecodedFrame, H264Decoder, ParameterSets, SpsInfo,
    StubDecoder,
};

const STUB_PIXEL: [u8; 4] = [0x40, 0x80, 0xC0, 0xFF];

/// Decodes every access unit, returning each picture's size or the error it hit.
fn run(
    decoder: &mut dyn H264Decoder,
    units: &[Vec<u8>],
) -> Vec<Result<Option<(u32, u32)>, DecodeError>> {
    units
        .iter()
        .map(|au| {
            let mut size = None;
            let produced = decoder.decode(au, &mut |frame: DecodedFrame<'_>| {
                assert_eq!(frame.stride, frame.width as usize * 4);
                assert_eq!(frame.bgra.len(), frame.stride * frame.height as usize);
                assert!(frame.bgra.chunks(4).all(|px| px == STUB_PIXEL));
                size = Some((frame.width, frame.height));
            })?;
            assert_eq!(produced, size.is_some());
            Ok(size)
        })
        .collect()
}

fn sps_sizes(stream: &[u8]) -> Vec<SpsInfo> {
    nal_units(stream)
        .into_iter()
        .filter(|n| nal_type(n) == 7)
        .map(|n| parse_sps(n).unwrap())
        .collect()
}

#[test]
fn fixtures_split_into_one_access_unit_per_frame() {
    assert_eq!(access_units(&fixture("solid-320x240.h264")).len(), 12);
    assert_eq!(
        access_units(&fixture("resize-160x120-to-168x100.h264")).len(),
        8
    );
}

#[test]
fn every_sps_in_the_fixtures_parses() {
    let size = |width, height| SpsInfo { width, height };
    // Two IDRs, so two parameter set repeats.
    assert_eq!(
        sps_sizes(&fixture("solid-320x240.h264")),
        [size(320, 240), size(320, 240)]
    );
    assert_eq!(
        sps_sizes(&fixture("resize-160x120-to-168x100.h264")),
        [size(160, 120), size(168, 100)]
    );
}

#[test]
fn fixtures_are_baseline_level_3_1() {
    for name in ["solid-320x240.h264", "resize-160x120-to-168x100.h264"] {
        let stream = fixture(name);
        let sps = nal_units(&stream)
            .into_iter()
            .find(|n| nal_type(n) == 7)
            .unwrap();
        assert_eq!((sps[1], sps[3]), (66, 31), "{name}");
    }
}

#[test]
fn stub_emits_a_frame_per_picture() {
    let units = access_units(&fixture("solid-320x240.h264"));
    let results = run(&mut StubDecoder::new(), &units);
    assert_eq!(results.len(), 12);
    assert!(results.iter().all(|r| *r == Ok(Some((320, 240)))));
}

#[test]
fn stub_follows_a_resolution_change() {
    let units = access_units(&fixture("resize-160x120-to-168x100.h264"));
    let results = run(&mut StubDecoder::new(), &units);
    let sizes: Vec<_> = results.into_iter().map(|r| r.unwrap().unwrap()).collect();
    assert_eq!(&sizes[..4], &[(160, 120); 4]);
    assert_eq!(&sizes[4..], &[(168, 100); 4]);
}

#[test]
fn stub_needs_a_key_frame_first() {
    let units = access_units(&fixture("solid-320x240.h264"));
    let mut decoder = StubDecoder::new();
    // A delta frame, with no SPS and no IDR before it.
    let results = run(&mut decoder, &units[1..3]);
    assert_eq!(
        results,
        [
            Err(DecodeError::NeedKeyframe),
            Err(DecodeError::NeedKeyframe)
        ]
    );
    // The IDR (it carries the parameter sets) starts the stream, and deltas follow.
    let results = run(&mut decoder, &units[..2]);
    assert_eq!(results, [Ok(Some((320, 240))), Ok(Some((320, 240)))]);
}

#[test]
fn stub_needs_a_key_frame_after_reset() {
    let units = access_units(&fixture("solid-320x240.h264"));
    let mut decoder = StubDecoder::new();
    assert_eq!(run(&mut decoder, &units[..2]).len(), 2);
    decoder.reset();
    assert_eq!(
        run(&mut decoder, &units[1..2]),
        [Err(DecodeError::NeedKeyframe)]
    );
    // The second IDR (index 6) restores decoding.
    let results = run(&mut decoder, &units[6..8]);
    assert_eq!(results, [Ok(Some((320, 240))), Ok(Some((320, 240)))]);
}

#[test]
fn parameter_sets_alone_produce_no_picture() {
    let stream = fixture("solid-320x240.h264");
    let sets: Vec<&[u8]> = nal_units(&stream)
        .into_iter()
        .filter(|n| matches!(nal_type(n), 7 | 8))
        .take(2)
        .collect();
    let mut au = Vec::new();
    for nal in &sets {
        au.extend_from_slice(&[0, 0, 0, 1]);
        au.extend_from_slice(nal);
    }
    assert_eq!(run(&mut StubDecoder::new(), &[au]), [Ok(None)]);
}

#[test]
fn a_corrupt_sps_is_reported() {
    let mut decoder = StubDecoder::new();
    let results = run(&mut decoder, &[vec![0, 0, 0, 1, 0x67, 66, 0]]);
    assert!(matches!(results[0], Err(DecodeError::Corrupt(_))));
}

#[test]
fn parameter_sets_notice_the_resize() {
    let stream = fixture("resize-160x120-to-168x100.h264");
    let mut sets = ParameterSets::new();
    let changes: Vec<bool> = access_units(&stream)
        .iter()
        .map(|au| sets.update(&nal_units(au)))
        .collect();
    assert_eq!(
        changes,
        [true, false, false, false, true, false, false, false]
    );
}

/// Where the platform decoder is OpenH264; Apple's is in `tests/vt.rs`, and more OpenH264
/// cases are in `tests/openh264.rs`.
#[cfg(not(target_vendor = "apple"))]
#[test]
fn platform_decoder_decodes_the_fixture() {
    use halo_h264::platform_decoder;
    let near = |px: &[u8], bgr: [u8; 3]| {
        px[3] == 255 && px[..3].iter().zip(bgr).all(|(a, e)| a.abs_diff(e) <= 12)
    };
    let units = access_units(&fixture("solid-320x240.h264"));
    let mut decoder = platform_decoder();
    let mut centres = Vec::new();
    for au in &units {
        let produced = decoder
            .decode(au, &mut |frame: DecodedFrame<'_>| {
                assert_eq!((frame.width, frame.height), (320, 240));
                assert!(frame.stride >= frame.width as usize * 4);
                assert_eq!(frame.bgra.len(), frame.stride * frame.height as usize);
                let at = 120 * frame.stride + 160 * 4;
                centres.push(frame.bgra[at..at + 4].to_vec());
            })
            .unwrap();
        assert!(produced);
    }
    assert_eq!(centres.len(), 12);
    // Red for the first GOP, blue for the second.
    assert!(near(&centres[0], [0, 0, 255]), "{:?}", centres[0]);
    assert!(near(&centres[11], [255, 0, 0]), "{:?}", centres[11]);
}

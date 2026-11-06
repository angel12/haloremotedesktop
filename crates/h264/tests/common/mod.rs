//! Test-only helpers. Real frames arrive one access unit per WebSocket message.
use halo_h264::{nal_type, nal_units};

/// Reads a file from `tests/fixtures`.
pub fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Splits an Annex-B stream into access units, each re-encoded with 4-byte start codes.
///
/// The fixtures carry one slice per picture (`slices=1`), so an access unit ends with its
/// slice NAL unit and everything before it (SPS, PPS, SEI) belongs to that picture.
pub fn access_units(stream: &[u8]) -> Vec<Vec<u8>> {
    let mut units = Vec::new();
    let mut current = Vec::new();
    for nal in nal_units(stream) {
        current.extend_from_slice(&[0, 0, 0, 1]);
        current.extend_from_slice(nal);
        if matches!(nal_type(nal), 1 | 5) {
            units.push(std::mem::take(&mut current));
        }
    }
    assert!(current.is_empty(), "the stream ends without a slice");
    units
}

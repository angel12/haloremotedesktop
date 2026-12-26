use crate::common::{access_units, fixture};
use halo_h264::{DecodeError, H264Decoder};

pub fn decode(decoder: &mut dyn H264Decoder, au: &[u8]) -> Result<bool, DecodeError> {
    decoder.decode(au, &mut |_| {})
}

/// Every picture of a fixture, as (width, height, BGRA rows without padding).
pub fn pictures(decoder: &mut dyn H264Decoder, name: &str) -> Vec<(u32, u32, Vec<u8>)> {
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

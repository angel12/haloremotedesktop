//! Just enough of the sequence parameter set to know the picture size.
use crate::annexb::{nal_type, NAL_SPS};
use crate::DecodeError;

/// What a decoder user needs from an SPS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpsInfo {
    /// Displayed width in pixels, after frame cropping.
    pub width: u32,
    /// Displayed height in pixels, after frame cropping.
    pub height: u32,
}

/// Largest picture dimension, in macroblocks, we accept (16384 pixels).
const MAX_MBS: u64 = 1024;

/// Reads the picture size from an SPS NAL unit, header byte included.
pub fn parse_sps(nal: &[u8]) -> Result<SpsInfo, DecodeError> {
    if nal_type(nal) != NAL_SPS {
        return Err(DecodeError::Corrupt("not a sequence parameter set"));
    }
    let rbsp = unescape(&nal[1..]);
    let mut r = Bits {
        data: &rbsp,
        pos: 0,
    };

    let profile_idc = r.u(8)?;
    r.u(16)?; // constraint flags, reserved bits, level_idc
    r.ue()?; // seq_parameter_set_id
    let mut chroma_format_idc = 1;
    let mut separate_colour_plane = false;
    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        chroma_format_idc = r.ue()?;
        if chroma_format_idc > 3 {
            return Err(DecodeError::Corrupt("unknown chroma format"));
        }
        if chroma_format_idc == 3 {
            separate_colour_plane = r.flag()?;
        }
        r.ue()?; // bit_depth_luma_minus8
        r.ue()?; // bit_depth_chroma_minus8
        r.flag()?; // qpprime_y_zero_transform_bypass_flag
        if r.flag()? {
            let lists = if chroma_format_idc == 3 { 12 } else { 8 };
            for i in 0..lists {
                if r.flag()? {
                    r.skip_scaling_list(if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    r.ue()?; // log2_max_frame_num_minus4
    match r.ue()? {
        0 => {
            r.ue()?; // log2_max_pic_order_cnt_lsb_minus4
        }
        1 => {
            r.flag()?; // delta_pic_order_always_zero_flag
            r.se()?;
            r.se()?;
            for _ in 0..r.ue()? {
                r.se()?;
            }
        }
        _ => {}
    }
    r.ue()?; // max_num_ref_frames
    r.flag()?; // gaps_in_frame_num_value_allowed_flag
    let width_mbs = u64::from(r.ue()?) + 1;
    let height_map_units = u64::from(r.ue()?) + 1;
    let frame_mbs_only = r.flag()?;
    if !frame_mbs_only {
        r.flag()?; // mb_adaptive_frame_field_flag
    }
    r.flag()?; // direct_8x8_inference_flag
    let mut crop = [0u64; 4]; // left, right, top, bottom
    if r.flag()? {
        for c in &mut crop {
            *c = u64::from(r.ue()?);
        }
    }

    let height_mbs = height_map_units * if frame_mbs_only { 1 } else { 2 };
    if width_mbs > MAX_MBS || height_mbs > MAX_MBS {
        return Err(DecodeError::Corrupt("picture size out of range"));
    }
    // Crop offsets count in chroma sample units (H.264 section 7.4.2.1.1).
    let chroma_array_type = if separate_colour_plane {
        0
    } else {
        chroma_format_idc
    };
    let (unit_x, unit_y) = match chroma_array_type {
        0 | 3 => (1, 1),
        2 => (2, 1),
        _ => (2, 2),
    };
    let unit_y = unit_y * if frame_mbs_only { 1 } else { 2 };
    let width = (width_mbs * 16).checked_sub(unit_x * (crop[0] + crop[1]));
    let height = (height_mbs * 16).checked_sub(unit_y * (crop[2] + crop[3]));
    match (width, height) {
        (Some(w @ 1..), Some(h @ 1..)) => Ok(SpsInfo {
            width: w as u32,
            height: h as u32,
        }),
        _ => Err(DecodeError::Corrupt("cropping leaves no picture")),
    }
}

/// Drops the emulation-prevention byte from each `00 00 03` run.
fn unescape(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut zeros = 0;
    for &b in data {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// An MSB-first bit reader with Exp-Golomb codes.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn bit(&mut self) -> Result<u32, DecodeError> {
        let byte = self
            .data
            .get(self.pos / 8)
            .ok_or(DecodeError::Corrupt("SPS is truncated"))?;
        let bit = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Ok(u32::from(bit))
    }

    fn flag(&mut self) -> Result<bool, DecodeError> {
        Ok(self.bit()? == 1)
    }

    /// Reads `n <= 32` bits.
    fn u(&mut self, n: u32) -> Result<u32, DecodeError> {
        let mut v = 0u64;
        for _ in 0..n {
            v = v << 1 | u64::from(self.bit()?);
        }
        Ok(v as u32)
    }

    /// Unsigned Exp-Golomb.
    fn ue(&mut self) -> Result<u32, DecodeError> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 32 {
                return Err(DecodeError::Corrupt("Exp-Golomb code is too long"));
            }
        }
        let suffix = u64::from(self.u(zeros)?);
        u32::try_from((1u64 << zeros) - 1 + suffix)
            .map_err(|_| DecodeError::Corrupt("Exp-Golomb code is out of range"))
    }

    /// Signed Exp-Golomb.
    fn se(&mut self) -> Result<i64, DecodeError> {
        let k = i64::from(self.ue()?);
        Ok(if k % 2 == 1 { (k + 1) / 2 } else { -(k / 2) })
    }

    /// Reads past a scaling list of `size` entries; only its length matters here.
    fn skip_scaling_list(&mut self, size: usize) -> Result<(), DecodeError> {
        let (mut last, mut next) = (8i64, 8i64);
        for _ in 0..size {
            if next != 0 {
                next = (last + self.se()? + 256).rem_euclid(256);
            }
            if next != 0 {
                last = next;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds an SPS NAL unit from bit fields, padding the last byte with a stop bit.
    struct BitWriter(Vec<bool>);

    impl BitWriter {
        fn bits(&mut self, v: u32, n: u32) -> &mut Self {
            self.0.extend((0..n).rev().map(|i| v >> i & 1 == 1));
            self
        }
        fn ue(&mut self, v: u32) -> &mut Self {
            let x = u64::from(v) + 1;
            let len = 64 - x.leading_zeros();
            self.0.extend((1..len).map(|_| false));
            self.0.extend((0..len).rev().map(|i| x >> i & 1 == 1));
            self
        }
        fn nal(&self) -> Vec<u8> {
            let mut bits = self.0.clone();
            bits.push(true);
            while !bits.len().is_multiple_of(8) {
                bits.push(false);
            }
            let mut out = vec![0x67];
            let mut zeros = 0;
            for byte in bits
                .chunks(8)
                .map(|c| c.iter().fold(0u8, |a, &b| a << 1 | b as u8))
            {
                if zeros >= 2 && byte <= 3 {
                    out.push(3);
                    zeros = 0;
                }
                zeros = if byte == 0 { zeros + 1 } else { 0 };
                out.push(byte);
            }
            out
        }
    }

    /// A Baseline SPS for `w x h` macroblocks with the given bottom crop.
    fn baseline(w: u32, h: u32, crop_bottom: u32) -> Vec<u8> {
        let mut b = BitWriter(vec![]);
        b.bits(66, 8).bits(0xC0, 8).bits(31, 8).ue(0); // profile, constraints, level, id
        b.ue(0).ue(2).ue(0).bits(0, 1); // frame num, poc type 2, refs, gaps
        b.ue(w - 1).ue(h - 1).bits(1, 1).bits(1, 1); // size, frame_mbs_only, direct_8x8
        if crop_bottom > 0 {
            b.bits(1, 1).ue(0).ue(0).ue(0).ue(crop_bottom);
        } else {
            b.bits(0, 1);
        }
        b.nal()
    }

    #[test]
    fn baseline_size_and_cropping() {
        let info = parse_sps(&baseline(20, 15, 0)).unwrap();
        assert_eq!(
            info,
            SpsInfo {
                width: 320,
                height: 240
            }
        );
        // Bottom crop counts in 2-line units for 4:2:0: 6 units trim 12 lines (112 - 12).
        let info = parse_sps(&baseline(11, 7, 6)).unwrap();
        assert_eq!(
            info,
            SpsInfo {
                width: 176,
                height: 100
            }
        );
    }

    #[test]
    fn high_profile_with_scaling_lists() {
        // profile 100, 4:2:0, 8-bit, scaling matrix: list 0 explicit and read in full (16
        // flat deltas), list 1 explicit and ending early via next_scale == 0, the other six
        // absent.
        let mut b = BitWriter(vec![]);
        b.bits(100, 8).bits(0, 8).bits(40, 8).ue(0);
        b.ue(1).ue(0).ue(0).bits(0, 1).bits(1, 1);
        b.bits(1, 1); // list 0 present
        b.ue(0); // se = 0: next_scale = 8, then 15 more se(0) codes
        for _ in 0..15 {
            b.ue(0);
        }
        b.bits(1, 1); // list 1 present
        b.ue(16); // se = -8: next_scale = 0, rest of the list is inherited
        b.bits(0, 6);
        b.ue(0).ue(0).ue(0).ue(0).bits(0, 1); // frame num, poc type 0 + lsb, refs, gaps
        b.ue(119).ue(67).bits(1, 1).bits(1, 1); // 1920 x 1088
        b.bits(1, 1).ue(0).ue(0).ue(0).ue(4); // crop 8 lines
        let info = parse_sps(&b.nal()).unwrap();
        assert_eq!(
            info,
            SpsInfo {
                width: 1920,
                height: 1080
            }
        );
    }

    #[test]
    fn interlaced_crop_units_double() {
        let mut b = BitWriter(vec![]);
        b.bits(66, 8).bits(0, 8).bits(30, 8).ue(0);
        b.ue(0).ue(2).ue(0).bits(0, 1);
        b.ue(9).ue(4).bits(0, 1).bits(0, 1).bits(1, 1); // 160 x (5 map units x 2 x 16)
        b.bits(1, 1).ue(0).ue(0).ue(0).ue(1);
        // One bottom crop unit is 4 lines when frame_mbs_only_flag is 0.
        assert_eq!(
            parse_sps(&b.nal()).unwrap(),
            SpsInfo {
                width: 160,
                height: 156
            }
        );
    }

    #[test]
    fn emulation_prevention_bytes_are_removed() {
        assert_eq!(
            unescape(&[0, 0, 3, 1, 0, 0, 3, 0, 0, 3]),
            [0, 0, 1, 0, 0, 0, 0]
        );
        assert_eq!(unescape(&[0, 3, 0, 0, 3]), [0, 3, 0, 0]);
    }

    #[test]
    fn malformed_sps_is_corrupt() {
        let corrupt = |nal: &[u8]| matches!(parse_sps(nal), Err(DecodeError::Corrupt(_)));
        assert!(corrupt(&[]));
        assert!(corrupt(&[0x68, 1, 2, 3]));
        assert!(corrupt(&[0x67]));
        let good = baseline(20, 15, 0);
        assert!(corrupt(&good[..5]));
        // An endless run of zero bits is not an Exp-Golomb code.
        assert!(corrupt(&[0x67, 66, 0, 31, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        // Cropping away the whole picture.
        assert!(corrupt(&baseline(1, 1, 8)));
    }
}

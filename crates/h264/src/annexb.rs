//! Annex-B byte streams: splitting access units into NAL units, tracking the parameter
//! sets, and converting slices to the length-prefixed form hardware decoders take.

/// NAL unit type of a coded slice of a non-IDR picture.
pub const NAL_SLICE: u8 = 1;
/// NAL unit type of a coded slice of an IDR picture.
pub const NAL_IDR: u8 = 5;
/// NAL unit type of a sequence parameter set.
pub const NAL_SPS: u8 = 7;
/// NAL unit type of a picture parameter set.
pub const NAL_PPS: u8 = 8;

/// Splits an Annex-B access unit into NAL units, header byte included, start codes removed.
///
/// Both `00 00 01` and `00 00 00 01` start codes are accepted. Zero bytes that precede a
/// start code belong to it, not to the NAL unit before it. Bytes before the first start
/// code, and empty NAL units, are dropped, so data without any start code yields nothing.
pub fn nal_units(data: &[u8]) -> Vec<&[u8]> {
    // Each entry is (offset of the start code, offset just past it).
    let mut codes = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            codes.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut nals = Vec::with_capacity(codes.len());
    for (n, &(_, start)) in codes.iter().enumerate() {
        let end = codes.get(n + 1).map_or(data.len(), |&(code, _)| code);
        let mut nal = &data[start..end];
        // A NAL unit never ends in a zero byte, so these are the next start code's prefix.
        while let [rest @ .., 0] = nal {
            nal = rest;
        }
        if !nal.is_empty() {
            nals.push(nal);
        }
    }
    nals
}

/// The `nal_unit_type` in a NAL unit's header byte; 0 (unspecified) for an empty slice.
pub fn nal_type(nal: &[u8]) -> u8 {
    nal.first().map_or(0, |b| b & 0x1F)
}

/// Joins NAL units, each behind a 4-byte big-endian length.
pub fn to_length_prefixed(nals: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nals.iter().map(|n| n.len() + 4).sum());
    for nal in nals {
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

/// The latest SPS and PPS seen in the stream.
#[derive(Debug, Default, Clone)]
pub struct ParameterSets {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

impl ParameterSets {
    pub fn new() -> Self {
        Self::default()
    }

    /// Remembers any SPS or PPS among `nals`. Returns whether either now differs from
    /// what was remembered, which is also true for the first of each.
    pub fn update(&mut self, nals: &[&[u8]]) -> bool {
        let mut changed = false;
        for nal in nals {
            let slot = match nal_type(nal) {
                NAL_SPS => &mut self.sps,
                NAL_PPS => &mut self.pps,
                _ => continue,
            };
            if slot.as_deref() != Some(*nal) {
                *slot = Some(nal.to_vec());
                changed = true;
            }
        }
        changed
    }

    /// Validate every changed SPS before committing any part of the access unit.
    /// A rejected SPS must still be checked if the sender repeats it.
    pub(crate) fn update_checked(
        &mut self,
        nals: &[&[u8]],
    ) -> Result<Option<crate::SpsInfo>, crate::DecodeError> {
        let mut info = None;
        let mut previous = self.sps();
        for &nal in nals {
            if nal_type(nal) == NAL_SPS && previous != Some(nal) {
                info = Some(crate::parse_sps(nal)?);
                previous = Some(nal);
            }
        }
        self.update(nals);
        Ok(info)
    }

    /// Tracks a nonempty software decoder input. Parameter sets still need
    /// to reach the backend even when there is no slice to display.
    #[cfg(not(target_vendor = "apple"))]
    pub(crate) fn validate_access_unit(
        &mut self,
        au: &[u8],
        seen_idr: &mut bool,
    ) -> Result<bool, crate::DecodeError> {
        let nals = nal_units(au);
        if nals.is_empty() {
            return Err(crate::DecodeError::Corrupt("no Annex-B start code"));
        }
        self.update_checked(&nals)?;
        let mut has_slice = false;
        for nal in nals {
            match nal_type(nal) {
                NAL_IDR => {
                    *seen_idr = true;
                    has_slice = true;
                }
                NAL_SLICE if !*seen_idr || self.sps().is_none() => {
                    return Err(crate::DecodeError::NeedKeyframe);
                }
                NAL_SLICE => has_slice = true,
                _ => {}
            }
        }
        Ok(has_slice)
    }

    /// The latest SPS NAL unit, header byte included.
    pub fn sps(&self) -> Option<&[u8]> {
        self.sps.as_deref()
    }

    /// The latest PPS NAL unit, header byte included.
    pub fn pps(&self) -> Option<&[u8]> {
        self.pps.as_deref()
    }

    /// Forgets both.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_three_and_four_byte_start_codes() {
        let data = [
            0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3, 0, 0, 1, 0x65, 4, 5,
        ];
        let nals = nal_units(&data);
        assert_eq!(nals, [&[0x67, 1, 2][..], &[0x68, 3], &[0x65, 4, 5]]);
    }

    #[test]
    fn tolerates_a_leading_extra_zero() {
        let data = [0, 0, 0, 0, 1, 0x67, 9, 0, 0, 0, 1, 0x68, 8];
        assert_eq!(nal_units(&data), [&[0x67, 9][..], &[0x68, 8]]);
    }

    #[test]
    fn empty_and_garbage_input_have_no_nal_units() {
        assert!(nal_units(&[]).is_empty());
        assert!(nal_units(&[1, 2, 3, 4, 5]).is_empty());
        assert!(nal_units(&[0, 0]).is_empty());
        // Back-to-back start codes leave an empty unit, which is dropped.
        assert_eq!(nal_units(&[0, 0, 1, 0, 0, 1, 0x65, 1]), [&[0x65, 1][..]]);
    }

    #[test]
    fn bytes_before_the_first_start_code_are_ignored() {
        assert_eq!(nal_units(&[7, 7, 0, 0, 1, 0x65, 1]), [&[0x65, 1][..]]);
    }

    #[test]
    fn nal_type_is_the_low_five_bits() {
        assert_eq!(nal_type(&[0x67]), NAL_SPS);
        assert_eq!(nal_type(&[0x68]), NAL_PPS);
        assert_eq!(nal_type(&[0x65]), NAL_IDR);
        assert_eq!(nal_type(&[0x41]), NAL_SLICE);
        assert_eq!(nal_type(&[]), 0);
    }

    #[test]
    fn length_prefix_uses_four_big_endian_bytes() {
        let out = to_length_prefixed(&[&[0x65, 1, 2], &[0x41]]);
        assert_eq!(out, [0, 0, 0, 3, 0x65, 1, 2, 0, 0, 0, 1, 0x41]);
        assert!(to_length_prefixed(&[]).is_empty());
    }

    #[test]
    fn rejected_sps_never_commits_even_on_retry() {
        let mut sets = ParameterSets::new();
        let stream = include_bytes!("../tests/fixtures/solid-320x240.h264");
        let nals = nal_units(stream);
        sets.update_checked(&nals).unwrap();
        let original = sets.clone();
        for _ in 0..2 {
            assert!(matches!(
                sets.update_checked(&[&[0x68, 9], &[0x67], original.sps().unwrap()]),
                Err(crate::DecodeError::Corrupt(_))
            ));
            assert_eq!(sets.sps(), original.sps());
            assert_eq!(sets.pps(), original.pps());
        }
    }

    #[test]
    fn parameter_sets_report_changes() {
        let mut sets = ParameterSets::new();
        let (sps, pps, idr) = (&[0x67, 1][..], &[0x68, 2][..], &[0x65, 3][..]);
        assert!(!sets.update(&[idr]));
        assert!(sets.update(&[sps, pps, idr]));
        assert_eq!(sets.sps(), Some(sps));
        assert_eq!(sets.pps(), Some(pps));
        assert!(!sets.update(&[sps, pps, idr]));
        assert!(sets.update(&[&[0x68, 9]]));
        assert_eq!(sets.pps(), Some(&[0x68, 9][..]));
        assert_eq!(sets.sps(), Some(sps));
        sets.clear();
        assert_eq!(sets.sps(), None);
        assert!(sets.update(&[sps]));
    }
}

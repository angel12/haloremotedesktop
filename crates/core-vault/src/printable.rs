//! The printable code format shared by the Recovery Key and the break-glass code.
//!
//! `bytes ‖ first 2 bytes of SHA-256(bytes)`, base32 without padding, in
//! groups of five joined by `-`.

use data_encoding::{Encoding, BASE32_NOPAD};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::VaultError;

const CHECK_LEN: usize = 2;
const GROUP: usize = 5;

fn checksum(bytes: &[u8]) -> [u8; CHECK_LEN] {
    let digest = Sha256::digest(bytes);
    [digest[0], digest[1]]
}

/// Base32 without padding that ignores non-zero trailing bits, so a typo in the
/// last character is reported by the checksum rather than as a format error.
fn lenient_base32() -> Encoding {
    let mut spec = BASE32_NOPAD.specification();
    spec.check_trailing_bits = false;
    spec.encoding().expect("valid base32 specification")
}

/// `bytes ‖ first 2 bytes of SHA-256(bytes)`, base32 without padding, groups of
/// 5 joined by `-`.
pub(crate) fn encode(bytes: &[u8]) -> String {
    let mut raw = Zeroizing::new(Vec::with_capacity(bytes.len() + CHECK_LEN));
    raw.extend_from_slice(bytes);
    raw.extend_from_slice(&checksum(bytes));
    let encoded = Zeroizing::new(BASE32_NOPAD.encode(&raw[..]));
    encoded
        .as_bytes()
        .chunks(GROUP)
        .map(|c| std::str::from_utf8(c).expect("base32 is ascii"))
        .collect::<Vec<_>>()
        .join("-")
}

/// Forgiving parse (case, any non-alphanumerics ignored, 0→O, 1→I, 8→B,
/// trailing bits ignored). Wrong length is `BadRecoveryKeyFormat`; a checksum
/// mismatch is `RecoveryKeyTypo`.
pub(crate) fn decode(input: &str, len: usize) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    let mut cleaned = Zeroizing::new(String::with_capacity(input.len()));
    for c in input.chars().filter(char::is_ascii_alphanumeric) {
        cleaned.push(match c.to_ascii_uppercase() {
            '0' => 'O',
            '1' => 'I',
            '8' => 'B',
            other => other,
        });
    }
    let raw = Zeroizing::new(
        lenient_base32()
            .decode(cleaned.as_bytes())
            .map_err(|_| VaultError::BadRecoveryKeyFormat)?,
    );
    if raw.len() != len + CHECK_LEN {
        return Err(VaultError::BadRecoveryKeyFormat);
    }
    let (body, check) = raw.split_at(len);
    if check != checksum(body) {
        return Err(VaultError::RecoveryKeyTypo);
    }
    Ok(Zeroizing::new(body.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VaultError;

    #[test]
    fn encode_matches_the_pre_refactor_recovery_key_display() {
        assert_eq!(encode(&[7; 16]), "A4DQO-BYHA4-DQOBY-HA4DQ-OBYHA-7LWC");
        let counting: Vec<u8> = (0..16).collect();
        assert_eq!(encode(&counting), "AAAQE-AYEAU-DAOCA-JBIFQ-YDIOB-67EK");
    }

    #[test]
    fn round_trips_for_16_and_32_bytes() {
        for len in [16usize, 32] {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 7 + 3) as u8).collect();
            assert_eq!(&decode(&encode(&bytes), len).unwrap()[..], &bytes[..]);
        }
    }

    #[test]
    fn a_flipped_character_is_a_typo() {
        let mut chars: Vec<char> = encode(&[9; 32]).chars().collect();
        chars[2] = if chars[2] == 'A' { 'C' } else { 'A' };
        let typo: String = chars.into_iter().collect();
        assert_eq!(decode(&typo, 32).unwrap_err(), VaultError::RecoveryKeyTypo);
    }

    #[test]
    fn a_dropped_group_is_a_format_error() {
        let shown = encode(&[9; 32]);
        let dropped = shown.split('-').skip(1).collect::<Vec<_>>().join("-");
        assert_eq!(
            decode(&dropped, 32).unwrap_err(),
            VaultError::BadRecoveryKeyFormat
        );
    }

    #[test]
    fn case_spaces_and_lookalikes_are_forgiven() {
        let bytes = [0x10u8; 32];
        let shown = encode(&bytes);
        let sloppy = shown
            .to_lowercase()
            .replace('-', " ")
            .replace('o', "0")
            .replace('i', "1")
            .replace('b', "8");
        assert_eq!(&decode(&sloppy, 32).unwrap()[..], &bytes[..]);
    }
}

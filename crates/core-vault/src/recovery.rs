use std::fmt;

use data_encoding::{Encoding, BASE32_NOPAD};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::VaultError;

const KEY_LEN: usize = 16;
const CHECK_LEN: usize = 2;
const GROUP: usize = 5;

/// 128-bit random key shown once to the user as a printable code with a 16-bit checksum.
pub struct RecoveryKey(Zeroizing<[u8; KEY_LEN]>);

fn checksum(key: &[u8]) -> [u8; CHECK_LEN] {
    let digest = Sha256::digest(key);
    [digest[0], digest[1]]
}

/// Base32 without padding that ignores non-zero trailing bits, so a typo in the
/// last character is reported by the checksum rather than as a format error.
fn lenient_base32() -> Encoding {
    let mut spec = BASE32_NOPAD.specification();
    spec.check_trailing_bits = false;
    spec.encoding().expect("valid base32 specification")
}

impl RecoveryKey {
    pub(crate) fn generate() -> Self {
        let mut bytes = Zeroizing::new([0u8; KEY_LEN]);
        OsRng.fill_bytes(&mut bytes[..]);
        Self(bytes)
    }

    #[cfg(test)]
    pub(crate) fn from_test_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// Grouped base32 such as `MFRGG-ZDFMZ-…`. Show once; never log.
    pub fn display(&self) -> String {
        let mut raw = Zeroizing::new([0u8; KEY_LEN + CHECK_LEN]);
        raw[..KEY_LEN].copy_from_slice(&self.0[..]);
        raw[KEY_LEN..].copy_from_slice(&checksum(&self.0[..]));
        let encoded = Zeroizing::new(BASE32_NOPAD.encode(&raw[..]));
        encoded
            .as_bytes()
            .chunks(GROUP)
            .map(|c| std::str::from_utf8(c).expect("base32 is ascii"))
            .collect::<Vec<_>>()
            .join("-")
    }

    pub fn parse(input: &str) -> Result<Self, VaultError> {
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
        if raw.len() != KEY_LEN + CHECK_LEN {
            return Err(VaultError::BadRecoveryKeyFormat);
        }
        let (key, check) = raw.split_at(KEY_LEN);
        if check != checksum(key) {
            return Err(VaultError::RecoveryKeyTypo);
        }
        let mut bytes = Zeroizing::new([0u8; KEY_LEN]);
        bytes.copy_from_slice(key);
        Ok(Self(bytes))
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0[..]
    }
}

impl fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoveryKey(***)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_is_29_chars_in_six_groups() {
        let shown = RecoveryKey::generate().display();
        assert_eq!(shown.len(), 34);
        let groups: Vec<&str> = shown.split('-').collect();
        assert_eq!(
            groups.iter().map(|g| g.len()).collect::<Vec<_>>(),
            [5, 5, 5, 5, 5, 4]
        );
    }

    #[test]
    fn display_parse_roundtrip_is_forgiving() {
        let rk = RecoveryKey::generate();
        let shown = rk.display();
        assert_eq!(
            RecoveryKey::parse(&shown).unwrap().as_bytes(),
            rk.as_bytes()
        );
        let sloppy = shown.to_lowercase().replace('-', " ");
        assert_eq!(
            RecoveryKey::parse(&sloppy).unwrap().as_bytes(),
            rk.as_bytes()
        );
    }

    #[test]
    fn lookalikes_are_mapped() {
        let rk = RecoveryKey::from_test_bytes([0x10; 16]);
        let shown = rk.display();
        let typed = shown.replace('O', "0").replace('I', "1").replace('B', "8");
        assert_ne!(typed, shown);
        assert_eq!(
            RecoveryKey::parse(&typed).unwrap().as_bytes(),
            rk.as_bytes()
        );
    }

    #[test]
    fn single_character_typo_is_reported_as_typo() {
        let rk = RecoveryKey::from_test_bytes([7; 16]);
        let mut chars: Vec<char> = rk.display().chars().collect();
        chars[2] = if chars[2] == 'A' { 'C' } else { 'A' };
        let typo: String = chars.into_iter().collect();
        assert_eq!(
            RecoveryKey::parse(&typo).unwrap_err(),
            VaultError::RecoveryKeyTypo
        );
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(
            RecoveryKey::parse("not-a-key").unwrap_err(),
            VaultError::BadRecoveryKeyFormat
        );
        assert_eq!(
            RecoveryKey::parse("").unwrap_err(),
            VaultError::BadRecoveryKeyFormat
        );
        let short = &RecoveryKey::generate().display()[..20];
        assert_eq!(
            RecoveryKey::parse(short).unwrap_err(),
            VaultError::BadRecoveryKeyFormat
        );
    }

    #[test]
    fn debug_is_redacted() {
        assert_eq!(format!("{:?}", RecoveryKey::generate()), "RecoveryKey(***)");
    }
}

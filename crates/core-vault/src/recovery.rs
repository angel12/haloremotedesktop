use std::fmt;

use rand::rngs::OsRng;
use rand::RngCore;
use zeroize::Zeroizing;

use crate::{printable, VaultError};

const KEY_LEN: usize = 16;

/// 128-bit random key shown once to the user as a printable code with a 16-bit checksum.
pub struct RecoveryKey(Zeroizing<[u8; KEY_LEN]>);

impl RecoveryKey {
    /// A new random Recovery Key (to wrap a key pair under and show once).
    pub fn generate() -> Self {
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
        printable::encode(&self.0[..])
    }

    pub fn parse(input: &str) -> Result<Self, VaultError> {
        let key = printable::decode(input, KEY_LEN)?;
        let mut bytes = Zeroizing::new([0u8; KEY_LEN]);
        bytes.copy_from_slice(&key);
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

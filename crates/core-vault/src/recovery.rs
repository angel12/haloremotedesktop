use std::fmt;

use data_encoding::BASE32_NOPAD;
use rand::rngs::OsRng;
use rand::RngCore;
use zeroize::Zeroizing;

use crate::VaultError;

/// 128-bit random key shown once to the user as a printable code.
pub struct RecoveryKey(Zeroizing<[u8; 16]>);

impl RecoveryKey {
    pub(crate) fn generate() -> Self {
        let mut bytes = Zeroizing::new([0u8; 16]);
        OsRng.fill_bytes(&mut bytes[..]);
        Self(bytes)
    }

    /// Grouped base32, e.g. `MFRG-GZDF-…`. Show once; never log.
    pub fn display(&self) -> String {
        let encoded = Zeroizing::new(BASE32_NOPAD.encode(&self.0[..]));
        encoded
            .as_bytes()
            .chunks(4)
            .map(|c| std::str::from_utf8(c).expect("base32 is ascii"))
            .collect::<Vec<_>>()
            .join("-")
    }

    pub fn parse(input: &str) -> Result<Self, VaultError> {
        let cleaned: Zeroizing<String> = Zeroizing::new(
            input
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .map(|c| c.to_ascii_uppercase())
                .collect(),
        );
        let bytes = Zeroizing::new(
            BASE32_NOPAD
                .decode(cleaned.as_bytes())
                .map_err(|_| VaultError::BadRecoveryKeyFormat)?,
        );
        let arr: [u8; 16] = bytes
            .as_slice()
            .try_into()
            .map_err(|_| VaultError::BadRecoveryKeyFormat)?;
        Ok(Self(Zeroizing::new(arr)))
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
    fn display_parse_roundtrip_is_forgiving() {
        let rk = RecoveryKey::generate();
        let shown = rk.display();
        assert_eq!(shown.len(), 26 + 6); // 26 base32 chars in groups of 4 → 6 dashes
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
    fn rejects_bad_input() {
        assert_eq!(
            RecoveryKey::parse("not-a-key").unwrap_err(),
            VaultError::BadRecoveryKeyFormat
        );
        assert_eq!(
            RecoveryKey::parse("").unwrap_err(),
            VaultError::BadRecoveryKeyFormat
        );
    }

    #[test]
    fn debug_is_redacted() {
        assert_eq!(format!("{:?}", RecoveryKey::generate()), "RecoveryKey(***)");
    }
}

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

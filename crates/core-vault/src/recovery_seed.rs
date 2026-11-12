//! The recovery seed behind the break-glass code (spec 2026-11-11 §recovery).
//!
//! A 32-byte random seed is shown once as a printable break-glass code. The
//! recovery key pair (X25519 and Ed25519) is derived from it with HKDF, so the
//! seed alone rebuilds the recovery identity.

use std::fmt;

use hkdf::Hkdf;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::{printable, UserKeyPair, VaultError};

/// Length of a [`RecoverySeed`] in bytes.
pub const RECOVERY_SEED_LEN: usize = 32;

const INFO_X25519: &[u8] = b"halo recovery x25519 v1";
const INFO_ED25519: &[u8] = b"halo recovery ed25519 v1";

/// 256-bit random seed from which the recovery key pair is derived.
pub struct RecoverySeed(Zeroizing<[u8; RECOVERY_SEED_LEN]>);

impl RecoverySeed {
    /// A fresh seed from the OS random number generator.
    pub fn generate() -> Self {
        let mut bytes = Zeroizing::new([0u8; RECOVERY_SEED_LEN]);
        OsRng.fill_bytes(&mut bytes[..]);
        Self(bytes)
    }

    /// Wraps exactly [`RECOVERY_SEED_LEN`] bytes; any other length is `Malformed`.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, VaultError> {
        let array: &[u8; RECOVERY_SEED_LEN] =
            bytes.try_into().map_err(|_| VaultError::Malformed)?;
        Ok(Self(Zeroizing::new(*array)))
    }

    /// The raw seed bytes. Never log.
    pub fn as_bytes(&self) -> &[u8; RECOVERY_SEED_LEN] {
        &self.0
    }

    /// The break-glass code: the printable encoding of the seed (55 characters
    /// in 11 groups). Show once; never log.
    pub fn break_glass_code(&self) -> Zeroizing<String> {
        Zeroizing::new(printable::encode(&self.0[..]))
    }

    /// Parses a break-glass code. A wrong length (such as a Recovery Key) is
    /// `BadRecoveryKeyFormat`; a checksum mismatch is `RecoveryKeyTypo`.
    pub fn parse_break_glass_code(input: &str) -> Result<Self, VaultError> {
        let bytes = printable::decode(input, RECOVERY_SEED_LEN)?;
        Self::from_bytes(&bytes)
    }

    /// The recovery key pair. X25519 secret and Ed25519 seed are each
    /// HKDF-SHA256 (no salt, the seed as input) with the info strings
    /// `halo recovery x25519 v1` and `halo recovery ed25519 v1`.
    pub fn key_pair(&self) -> UserKeyPair {
        let hkdf = Hkdf::<Sha256>::new(None, &self.0[..]);
        let mut x = Zeroizing::new([0u8; 32]);
        let mut e = Zeroizing::new([0u8; 32]);
        hkdf.expand(INFO_X25519, &mut x[..])
            .expect("32 bytes is a valid HKDF-SHA256 output length");
        hkdf.expand(INFO_ED25519, &mut e[..])
            .expect("32 bytes is a valid HKDF-SHA256 output length");
        let mut joined = Zeroizing::new(Vec::with_capacity(64));
        joined.extend_from_slice(&x[..]);
        joined.extend_from_slice(&e[..]);
        UserKeyPair::from_private_bytes(&joined).expect("64 bytes is a valid private key")
    }
}

impl fmt::Debug for RecoverySeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoverySeed(***)")
    }
}

#[cfg(test)]
mod tests {
    use hkdf::Hkdf;
    use sha2::Sha256;
    use zeroize::Zeroizing;

    use super::*;
    use crate::{RecoveryKey, UserKeyPair, VaultError};

    #[test]
    fn break_glass_code_is_eleven_groups_of_five() {
        let code = RecoverySeed::generate().break_glass_code();
        assert_eq!(code.len(), 65);
        let groups: Vec<&str> = code.split('-').collect();
        assert_eq!(groups.len(), 11);
        assert!(groups.iter().all(|g| g.len() == 5));
    }

    #[test]
    fn code_round_trips_and_typos_are_caught() {
        let seed = RecoverySeed::generate();
        let code = seed.break_glass_code();
        assert_eq!(
            RecoverySeed::parse_break_glass_code(&code)
                .unwrap()
                .as_bytes(),
            seed.as_bytes()
        );
        let mut chars: Vec<char> = code.chars().collect();
        chars[2] = if chars[2] == 'A' { 'C' } else { 'A' };
        let typo: String = chars.into_iter().collect();
        assert_eq!(
            RecoverySeed::parse_break_glass_code(&typo).unwrap_err(),
            VaultError::RecoveryKeyTypo
        );
    }

    #[test]
    fn a_recovery_key_is_not_a_break_glass_code() {
        let shown = RecoveryKey::generate().display();
        assert_eq!(
            RecoverySeed::parse_break_glass_code(&shown).unwrap_err(),
            VaultError::BadRecoveryKeyFormat
        );
    }

    #[test]
    fn from_bytes_requires_32_bytes() {
        assert!(RecoverySeed::from_bytes(&[1; 32]).is_ok());
        assert_eq!(
            RecoverySeed::from_bytes(&[1; 16]).unwrap_err(),
            VaultError::Malformed
        );
    }

    fn expand(seed: &[u8], info: &str) -> Zeroizing<[u8; 32]> {
        let mut out = Zeroizing::new([0u8; 32]);
        Hkdf::<Sha256>::new(None, seed)
            .expand(info.as_bytes(), &mut out[..])
            .unwrap();
        out
    }

    #[test]
    fn key_pair_matches_an_independent_derivation() {
        let seed = RecoverySeed::from_bytes(&[7; 32]).unwrap();
        let x = expand(&[7; 32], "halo recovery x25519 v1");
        let e = expand(&[7; 32], "halo recovery ed25519 v1");
        let mut joined = Zeroizing::new(Vec::new());
        joined.extend_from_slice(&x[..]);
        joined.extend_from_slice(&e[..]);
        let expected = UserKeyPair::from_private_bytes(&joined).unwrap();
        assert_eq!(seed.key_pair().public(), expected.public());
        assert_eq!(seed.key_pair().public(), seed.key_pair().public());
    }

    #[test]
    fn key_pair_vector_is_pinned() {
        let public = RecoverySeed::from_bytes(&[7; 32])
            .unwrap()
            .key_pair()
            .public();
        assert_eq!(
            data_encoding::HEXLOWER.encode(&public.x25519),
            "07b3f918b6aad1bddabf9ad458e25c675a7cad1c8c3a9aafca40e92493b39201"
        );
        assert_eq!(
            data_encoding::HEXLOWER.encode(&public.ed25519),
            "72a2c5cb636ed1285e7f115b4da991df3f214353719bc9c59fd1f4820ea7cca9"
        );
    }

    #[test]
    fn different_seeds_give_different_keys_and_debug_is_redacted() {
        let a = RecoverySeed::from_bytes(&[1; 32]).unwrap();
        let b = RecoverySeed::from_bytes(&[2; 32]).unwrap();
        assert_ne!(a.key_pair().public(), b.key_pair().public());
        assert_eq!(format!("{a:?}"), "RecoverySeed(***)");
    }
}

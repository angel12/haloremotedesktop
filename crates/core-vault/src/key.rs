use std::fmt;

use rand::rngs::OsRng;
use rand::RngCore;
use zeroize::{Zeroize, ZeroizeOnDrop};

/// 256-bit key that encrypts every record. Lives in memory only while unlocked.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct VaultKey(Box<[u8; 32]>);

impl VaultKey {
    pub fn generate() -> Self {
        let mut key = Self::empty();
        OsRng.fill_bytes(key.as_mut_bytes());
        key
    }

    /// Imports a key array, wiping the parameter after copying it into owned storage.
    /// Prefer [`Self::from_slice`] to avoid an additional by-value array copy.
    /// Neither constructor wipes caller-owned copies or compiler temporaries.
    pub fn from_bytes(mut bytes: [u8; 32]) -> Self {
        let mut key = Self::empty();
        key.as_mut_bytes().copy_from_slice(&bytes);
        bytes.zeroize();
        key
    }

    /// Copies borrowed key material directly into owned, zeroizing storage.
    ///
    /// # Errors
    /// Returns [`crate::VaultError::Malformed`] unless the input is exactly 32 bytes.
    pub fn from_slice(bytes: &[u8]) -> Result<Self, crate::VaultError> {
        if bytes.len() != 32 {
            return Err(crate::VaultError::Malformed);
        }
        let mut key = Self::empty();
        key.as_mut_bytes().copy_from_slice(bytes);
        Ok(key)
    }

    pub(crate) fn empty() -> Self {
        Self(Box::new([0u8; 32]))
    }

    pub(crate) fn as_mut_bytes(&mut self) -> &mut [u8; 32] {
        &mut self.0
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for VaultKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VaultKey(***)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borrowed_key_import_validates_length_and_owns_its_bytes() {
        assert_eq!(
            VaultKey::from_slice(&[0; 31]).unwrap_err(),
            crate::VaultError::Malformed
        );
        assert_eq!(
            VaultKey::from_slice(&[0; 33]).unwrap_err(),
            crate::VaultError::Malformed
        );
        let mut source = zeroize::Zeroizing::new([42; 32]);
        let key = VaultKey::from_slice(&source[..]).unwrap();
        source.zeroize();
        assert_eq!(key.as_bytes(), &[42; 32]);
        let mut cloned = key.clone();
        cloned.zeroize();
        assert_eq!(key.as_bytes(), &[42; 32]);
        assert_eq!(cloned.as_bytes(), &[0; 32]);
        assert_eq!(format!("{key:#?}"), "VaultKey(***)");
    }
}

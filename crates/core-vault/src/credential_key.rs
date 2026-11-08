//! Credentials-All Key (CAK) derivation and per-credential key wrapping.
//!
//! Each keyed credential is sealed under its own random Credential Key (CK).
//! The CK is stored next to the ciphertext, wrapped under the CAK. For now the
//! CAK (`cak_key_id` = [`CAK_DERIVED_KEY_ID`]) is derived from the Vault Key, so
//! every device computes the same CAK.

use hkdf::Hkdf;
use sha2::Sha256;
use uuid::Uuid;

use crate::envelope::{open, seal, Envelope, RecordAad};
use crate::{VaultError, VaultKey};

/// `cak_key_id` of the CAK derived from the Vault Key.
pub const CAK_DERIVED_KEY_ID: u32 = 1;
const CAK_INFO: &[u8] = b"halo cak v1";
const RT_CK: &str = "ck";

/// Derives the CAK: HKDF-SHA256(ikm = VK, salt = vault id, info = "halo cak v1").
pub fn derive_cak(vk: &VaultKey, vault_id: Uuid) -> VaultKey {
    let hk = Hkdf::<Sha256>::new(Some(vault_id.as_bytes()), vk.as_bytes());
    let mut out = VaultKey::empty();
    // A 32-byte output is always within HKDF-SHA256's limit.
    if hk.expand(CAK_INFO, out.as_mut_bytes()).is_err() {
        unreachable!("32 bytes is a valid HKDF-SHA256 output length");
    }
    out
}

fn ck_aad(credential_id: Uuid) -> RecordAad<'static> {
    RecordAad {
        record_id: credential_id,
        record_type: RT_CK,
        schema_version: 1,
    }
}

/// Wraps a credential's CK under the CAK, bound to the credential id and `cak_key_id`.
pub fn wrap_credential_key(
    cak: &VaultKey,
    cak_key_id: u32,
    credential_id: Uuid,
    ck: &VaultKey,
) -> Result<Vec<u8>, VaultError> {
    Ok(seal(cak, cak_key_id, &ck_aad(credential_id), ck.as_bytes())?.to_bytes())
}

/// Reverses [`wrap_credential_key`].
pub fn unwrap_credential_key(
    cak: &VaultKey,
    cak_key_id: u32,
    credential_id: Uuid,
    wrapped: &[u8],
) -> Result<VaultKey, VaultError> {
    let env = Envelope::from_bytes(wrapped)?;
    let plain = open(cak, cak_key_id, &ck_aad(credential_id), &env)?;
    VaultKey::from_slice(&plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_is_deterministic_and_separated() {
        let vk = VaultKey::generate();
        let id = Uuid::new_v4();
        assert_eq!(
            derive_cak(&vk, id).as_bytes(),
            derive_cak(&vk, id).as_bytes()
        );
        assert_ne!(
            derive_cak(&vk, id).as_bytes(),
            derive_cak(&vk, Uuid::new_v4()).as_bytes()
        );
        assert_ne!(
            derive_cak(&vk, id).as_bytes(),
            derive_cak(&VaultKey::generate(), id).as_bytes()
        );
        assert_ne!(derive_cak(&vk, id).as_bytes(), vk.as_bytes());
    }

    #[test]
    fn wrap_round_trips_and_hides_the_key() {
        let cak = VaultKey::generate();
        let ck = VaultKey::generate();
        let id = Uuid::new_v4();
        let wrapped = wrap_credential_key(&cak, 1, id, &ck).unwrap();
        assert!(!wrapped.windows(32).any(|w| w == ck.as_bytes()));
        let back = unwrap_credential_key(&cak, 1, id, &wrapped).unwrap();
        assert_eq!(back.as_bytes(), ck.as_bytes());
    }

    #[test]
    fn unwrap_fails_for_wrong_context() {
        let cak = VaultKey::generate();
        let ck = VaultKey::generate();
        let id = Uuid::new_v4();
        let wrapped = wrap_credential_key(&cak, 1, id, &ck).unwrap();
        assert!(unwrap_credential_key(&cak, 1, Uuid::new_v4(), &wrapped).is_err());
        assert!(unwrap_credential_key(&VaultKey::generate(), 1, id, &wrapped).is_err());
        assert!(unwrap_credential_key(&cak, 2, id, &wrapped).is_err());
        assert!(unwrap_credential_key(&cak, 1, id, &wrapped[..10]).is_err());
    }
}

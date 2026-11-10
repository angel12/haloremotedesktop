//! Key commitments for the membership log (spec 2026-11-09 §3.2).
//!
//! The log records a commitment to each key a member is granted, never the
//! key. A commitment is HKDF-SHA256(ikm = key, salt = vault id,
//! info = "halo key commit v1" ‖ context), so it is bound to the vault and to
//! what the key is for: the same bytes committed as a vault key, a CAK or a
//! credential key give unrelated values. A member checks the key they unseal
//! against the log's commitment before using it.

use hkdf::Hkdf;
use sha2::Sha256;
use uuid::Uuid;

use crate::VaultKey;

const INFO: &[u8] = b"halo key commit v1";

fn commit(key: &VaultKey, vault_id: Uuid, context: &[u8]) -> [u8; 32] {
    let mut info = Vec::with_capacity(INFO.len() + context.len());
    info.extend_from_slice(INFO);
    info.extend_from_slice(context);
    let hk = Hkdf::<Sha256>::new(Some(vault_id.as_bytes()), key.as_bytes());
    let mut out = [0u8; 32];
    // A 32-byte output is always within HKDF-SHA256's limit.
    if hk.expand(&info, &mut out).is_err() {
        unreachable!("32 bytes is a valid HKDF-SHA256 output length");
    }
    out
}

/// Commitment to the vault key `key_id` (context `"vk" ‖ key_id` as u32 BE).
pub fn commit_vault_key(vk: &VaultKey, vault_id: Uuid, key_id: u32) -> [u8; 32] {
    let mut context = b"vk".to_vec();
    context.extend_from_slice(&key_id.to_be_bytes());
    commit(vk, vault_id, &context)
}

/// Commitment to the CAK `cak_key_id` (context `"cak" ‖ cak_key_id` as u32 BE).
pub fn commit_cak(cak: &VaultKey, vault_id: Uuid, cak_key_id: u32) -> [u8; 32] {
    let mut context = b"cak".to_vec();
    context.extend_from_slice(&cak_key_id.to_be_bytes());
    commit(cak, vault_id, &context)
}

/// Commitment to one credential's key (context `"ck" ‖ credential_id`, 16 bytes).
pub fn commit_credential_key(ck: &VaultKey, vault_id: Uuid, credential_id: Uuid) -> [u8; 32] {
    let mut context = b"ck".to_vec();
    context.extend_from_slice(credential_id.as_bytes());
    commit(ck, vault_id, &context)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(b: u8) -> VaultKey {
        VaultKey::from_bytes([b; 32])
    }

    #[test]
    fn commitments_are_deterministic() {
        let v = Uuid::from_u128(7);
        assert_eq!(
            commit_vault_key(&key(1), v, 1),
            commit_vault_key(&key(1), v, 1)
        );
        assert_eq!(commit_cak(&key(1), v, 1), commit_cak(&key(1), v, 1));
        let c = Uuid::from_u128(9);
        assert_eq!(
            commit_credential_key(&key(1), v, c),
            commit_credential_key(&key(1), v, c)
        );
    }

    #[test]
    fn commitments_are_separated_by_key_vault_id_and_kind() {
        let (v, w) = (Uuid::from_u128(7), Uuid::from_u128(8));
        let base = commit_vault_key(&key(1), v, 1);
        assert_ne!(base, commit_vault_key(&key(2), v, 1));
        assert_ne!(base, commit_vault_key(&key(1), w, 1));
        assert_ne!(base, commit_vault_key(&key(1), v, 2));
        // Same bytes and id, different kind.
        assert_ne!(base, commit_cak(&key(1), v, 1));
        let cak = commit_cak(&key(1), v, 1);
        assert_ne!(cak, commit_cak(&key(1), v, 2));
        assert_ne!(cak, commit_cak(&key(1), w, 1));
        assert_ne!(cak, commit_cak(&key(2), v, 1));

        let (c, d) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let ck = commit_credential_key(&key(1), v, c);
        assert_ne!(ck, commit_credential_key(&key(1), v, d));
        assert_ne!(ck, commit_credential_key(&key(1), w, c));
        assert_ne!(ck, commit_credential_key(&key(2), v, c));
        assert_ne!(ck, base);
        assert_ne!(ck, cak);
    }

    #[test]
    fn a_commitment_is_not_the_key() {
        let k = key(5);
        assert_ne!(commit_vault_key(&k, Uuid::nil(), 1), *k.as_bytes());
    }
}

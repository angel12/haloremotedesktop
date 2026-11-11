//! Sealed boxes: anyone with a user's X25519 public key can seal bytes that
//! only that user's private key opens (spec 2026-11-08 §2.2).
//!
//! Format (`SEALED_VERSION` 1):
//!
//! ```text
//! version (1) ‖ ephemeral X25519 public key (32) ‖ nonce (24) ‖ ciphertext + tag
//! ```
//!
//! The AEAD key is HKDF-SHA256(ikm = X25519(ephemeral, recipient),
//! salt = ephemeral public ‖ recipient public, info = "halo sealed box v1").
//! The associated data binds the version, the purpose and the ids, so a box
//! sealed for one purpose or one vault never opens as another.

use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use rand::RngCore;
use sha2::Sha256;
use uuid::Uuid;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::user_keys::{UserKeyPair, UserPublicKeys};
use crate::{RecoverySeed, VaultError, VaultKey};

pub const SEALED_VERSION: u8 = 1;
const EPHEMERAL_LEN: usize = 32;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const PREFIX_LEN: usize = 1 + EPHEMERAL_LEN + NONCE_LEN;
const INFO: &[u8] = b"halo sealed box v1";

/// The purpose of a vault key sealed to a member (ids: vault id, user id).
pub const PURPOSE_VAULT_KEY: &str = "vault-key";
/// The purpose of a CAK sealed to a member (ids: vault id, user id; spec 2026-11-09 §3.1).
pub const PURPOSE_CAK: &str = "cak";
/// The purpose of one credential's key sealed to a member
/// (ids: vault id, user id, credential id; spec 2026-11-09 §3.1).
pub const PURPOSE_CREDENTIAL_KEY: &str = "credential-key";
/// The recovery seed sealed to a holder (ids: holder user id).
pub const PURPOSE_RECOVERY_SEED: &str = "recovery-seed";
/// A vault key escrowed to the recovery key (ids: vault id).
pub const PURPOSE_RECOVERY_VAULT_KEY: &str = "recovery-vault-key";
/// A CAK escrowed to the recovery key (ids: vault id).
pub const PURPOSE_RECOVERY_CAK: &str = "recovery-cak";

fn aad(purpose: &str, ids: &[Uuid]) -> Result<Vec<u8>, VaultError> {
    let purpose_len = u16::try_from(purpose.len()).map_err(|_| VaultError::Malformed)?;
    let id_count = u16::try_from(ids.len()).map_err(|_| VaultError::Malformed)?;
    let mut out = Vec::with_capacity(1 + 2 + purpose.len() + 2 + 16 * ids.len());
    out.push(SEALED_VERSION);
    out.extend_from_slice(&purpose_len.to_be_bytes());
    out.extend_from_slice(purpose.as_bytes());
    out.extend_from_slice(&id_count.to_be_bytes());
    for id in ids {
        out.extend_from_slice(id.as_bytes());
    }
    Ok(out)
}

/// The AEAD key for one box; fails for a non-contributory (low-order) point.
fn box_key(
    secret: &StaticSecret,
    their_public: &PublicKey,
    ephemeral_public: &[u8; 32],
    recipient_public: &[u8; 32],
) -> Result<Zeroizing<[u8; 32]>, VaultError> {
    let shared = secret.diffie_hellman(their_public);
    if !shared.was_contributory() {
        return Err(VaultError::Decrypt);
    }
    let mut salt = [0u8; 64];
    salt[..32].copy_from_slice(ephemeral_public);
    salt[32..].copy_from_slice(recipient_public);
    let hk = Hkdf::<Sha256>::new(Some(&salt), shared.as_bytes());
    let mut out = Zeroizing::new([0u8; 32]);
    hk.expand(INFO, &mut out[..])
        .map_err(|_| VaultError::Encrypt)?;
    Ok(out)
}

/// Seals `plaintext` to `recipient`'s X25519 key for `purpose` and `ids`.
pub fn seal_to(
    recipient: &UserPublicKeys,
    purpose: &str,
    ids: &[Uuid],
    plaintext: &[u8],
) -> Result<Vec<u8>, VaultError> {
    let ad = aad(purpose, ids)?;
    let mut eph_bytes = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(&mut eph_bytes[..]);
    let ephemeral = StaticSecret::from(*eph_bytes);
    let ephemeral_public = PublicKey::from(&ephemeral).to_bytes();
    let their = PublicKey::from(recipient.x25519);
    let key = box_key(&ephemeral, &their, &ephemeral_public, &recipient.x25519)
        .map_err(|_| VaultError::Encrypt)?;
    let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
    let ciphertext = XChaCha20Poly1305::new(Key::from_slice(&key[..]))
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad: &ad,
            },
        )
        .map_err(|_| VaultError::Encrypt)?;
    let mut out = Vec::with_capacity(PREFIX_LEN + ciphertext.len());
    out.push(SEALED_VERSION);
    out.extend_from_slice(&ephemeral_public);
    out.extend_from_slice(nonce.as_slice());
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Opens a box made by [`seal_to`]. Any change to the box, the purpose or the
/// ids, or the wrong key, fails with [`VaultError::Decrypt`].
pub fn open_sealed(
    keys: &UserKeyPair,
    purpose: &str,
    ids: &[Uuid],
    sealed: &[u8],
) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    if sealed.len() < PREFIX_LEN + TAG_LEN {
        return Err(VaultError::Malformed);
    }
    if sealed[0] != SEALED_VERSION {
        return Err(VaultError::UnsupportedVersion(sealed[0]));
    }
    let mut ephemeral_public = [0u8; 32];
    ephemeral_public.copy_from_slice(&sealed[1..1 + EPHEMERAL_LEN]);
    let nonce = XNonce::from_slice(&sealed[1 + EPHEMERAL_LEN..PREFIX_LEN]);
    let ad = aad(purpose, ids)?;
    let recipient_public = keys.public().x25519;
    let key = box_key(
        keys.x25519_secret(),
        &PublicKey::from(ephemeral_public),
        &ephemeral_public,
        &recipient_public,
    )?;
    let plain = XChaCha20Poly1305::new(Key::from_slice(&key[..]))
        .decrypt(
            nonce,
            Payload {
                msg: &sealed[PREFIX_LEN..],
                aad: &ad,
            },
        )
        .map_err(|_| VaultError::Decrypt)?;
    Ok(Zeroizing::new(plain))
}

/// Seals a vault key to its member (purpose `"vault-key"`, ids `vault_id ‖ user_id`).
pub fn seal_vault_key(
    recipient: &UserPublicKeys,
    vault_id: Uuid,
    user_id: Uuid,
    vk: &VaultKey,
) -> Result<Vec<u8>, VaultError> {
    seal_to(
        recipient,
        PURPOSE_VAULT_KEY,
        &[vault_id, user_id],
        vk.as_bytes(),
    )
}

/// Opens a grant's `wrapped_vk` made by [`seal_vault_key`].
pub fn open_vault_key(
    keys: &UserKeyPair,
    vault_id: Uuid,
    user_id: Uuid,
    sealed: &[u8],
) -> Result<VaultKey, VaultError> {
    let plain = open_sealed(keys, PURPOSE_VAULT_KEY, &[vault_id, user_id], sealed)?;
    VaultKey::from_slice(&plain)
}

/// Seals the CAK to a member (purpose `"cak"`, ids `vault_id ‖ user_id`).
pub fn seal_cak(
    recipient: &UserPublicKeys,
    vault_id: Uuid,
    user_id: Uuid,
    cak: &VaultKey,
) -> Result<Vec<u8>, VaultError> {
    seal_to(recipient, PURPOSE_CAK, &[vault_id, user_id], cak.as_bytes())
}

/// Opens a CAK sealed by [`seal_cak`].
pub fn open_cak(
    keys: &UserKeyPair,
    vault_id: Uuid,
    user_id: Uuid,
    sealed: &[u8],
) -> Result<VaultKey, VaultError> {
    let plain = open_sealed(keys, PURPOSE_CAK, &[vault_id, user_id], sealed)?;
    VaultKey::from_slice(&plain)
}

/// Seals one credential's key to a member (purpose `"credential-key"`, ids
/// `vault_id ‖ user_id ‖ credential_id`).
pub fn seal_credential_key(
    recipient: &UserPublicKeys,
    vault_id: Uuid,
    user_id: Uuid,
    credential_id: Uuid,
    ck: &VaultKey,
) -> Result<Vec<u8>, VaultError> {
    seal_to(
        recipient,
        PURPOSE_CREDENTIAL_KEY,
        &[vault_id, user_id, credential_id],
        ck.as_bytes(),
    )
}

/// Opens a credential key sealed by [`seal_credential_key`].
pub fn open_credential_key(
    keys: &UserKeyPair,
    vault_id: Uuid,
    user_id: Uuid,
    credential_id: Uuid,
    sealed: &[u8],
) -> Result<VaultKey, VaultError> {
    let plain = open_sealed(
        keys,
        PURPOSE_CREDENTIAL_KEY,
        &[vault_id, user_id, credential_id],
        sealed,
    )?;
    VaultKey::from_slice(&plain)
}

/// Seals the recovery seed to a holder (purpose `"recovery-seed"`, ids `holder_id`).
pub fn seal_recovery_seed(
    holder: &UserPublicKeys,
    holder_id: Uuid,
    seed: &RecoverySeed,
) -> Result<Vec<u8>, VaultError> {
    seal_to(holder, PURPOSE_RECOVERY_SEED, &[holder_id], seed.as_bytes())
}

/// Opens a recovery seed sealed by [`seal_recovery_seed`].
pub fn open_recovery_seed(
    holder: &UserKeyPair,
    holder_id: Uuid,
    sealed: &[u8],
) -> Result<RecoverySeed, VaultError> {
    let plain = open_sealed(holder, PURPOSE_RECOVERY_SEED, &[holder_id], sealed)?;
    RecoverySeed::from_bytes(&plain)
}

/// Escrows a vault key to the recovery key (purpose `"recovery-vault-key"`, ids `vault_id`).
pub fn seal_escrow_vault_key(
    recovery: &UserPublicKeys,
    vault_id: Uuid,
    vk: &VaultKey,
) -> Result<Vec<u8>, VaultError> {
    seal_to(
        recovery,
        PURPOSE_RECOVERY_VAULT_KEY,
        &[vault_id],
        vk.as_bytes(),
    )
}

/// Opens a vault key escrowed by [`seal_escrow_vault_key`].
pub fn open_escrow_vault_key(
    recovery: &UserKeyPair,
    vault_id: Uuid,
    sealed: &[u8],
) -> Result<VaultKey, VaultError> {
    let plain = open_sealed(recovery, PURPOSE_RECOVERY_VAULT_KEY, &[vault_id], sealed)?;
    VaultKey::from_slice(&plain)
}

/// Escrows a CAK to the recovery key (purpose `"recovery-cak"`, ids `vault_id`).
pub fn seal_escrow_cak(
    recovery: &UserPublicKeys,
    vault_id: Uuid,
    cak: &VaultKey,
) -> Result<Vec<u8>, VaultError> {
    seal_to(recovery, PURPOSE_RECOVERY_CAK, &[vault_id], cak.as_bytes())
}

/// Opens a CAK escrowed by [`seal_escrow_cak`].
pub fn open_escrow_cak(
    recovery: &UserKeyPair,
    vault_id: Uuid,
    sealed: &[u8],
) -> Result<VaultKey, VaultError> {
    let plain = open_sealed(recovery, PURPOSE_RECOVERY_CAK, &[vault_id], sealed)?;
    VaultKey::from_slice(&plain)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RecoverySeed;
    use proptest::prelude::*;

    fn ids() -> [Uuid; 2] {
        [Uuid::from_u128(1), Uuid::from_u128(2)]
    }

    #[test]
    fn round_trip_and_layout() {
        let keys = UserKeyPair::generate();
        let sealed = seal_to(&keys.public(), "test", &ids(), b"hello").unwrap();
        assert_eq!(sealed.len(), PREFIX_LEN + 5 + TAG_LEN);
        assert_eq!(sealed[0], SEALED_VERSION);
        assert_eq!(
            &open_sealed(&keys, "test", &ids(), &sealed).unwrap()[..],
            b"hello"
        );
        // Fresh ephemeral key and nonce every time.
        let again = seal_to(&keys.public(), "test", &ids(), b"hello").unwrap();
        assert_ne!(sealed, again);
    }

    #[test]
    fn vault_key_helpers_bind_vault_and_user() {
        let keys = UserKeyPair::generate();
        let vk = VaultKey::generate();
        let (v, u) = (Uuid::new_v4(), Uuid::new_v4());
        let sealed = seal_vault_key(&keys.public(), v, u, &vk).unwrap();
        assert!(!sealed.windows(32).any(|w| w == vk.as_bytes()));
        let back = open_vault_key(&keys, v, u, &sealed).unwrap();
        assert_eq!(back.as_bytes(), vk.as_bytes());
        assert_eq!(
            open_vault_key(&keys, u, v, &sealed).unwrap_err(),
            VaultError::Decrypt
        );
        assert_eq!(
            open_vault_key(&keys, v, Uuid::new_v4(), &sealed).unwrap_err(),
            VaultError::Decrypt
        );
    }

    #[test]
    fn cak_and_credential_key_boxes_round_trip() {
        let keys = UserKeyPair::generate();
        let (v, u, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let k = VaultKey::generate();

        let cak = seal_cak(&keys.public(), v, u, &k).unwrap();
        assert_eq!(
            open_cak(&keys, v, u, &cak).unwrap().as_bytes(),
            k.as_bytes()
        );
        let ck = seal_credential_key(&keys.public(), v, u, c, &k).unwrap();
        assert_eq!(
            open_credential_key(&keys, v, u, c, &ck).unwrap().as_bytes(),
            k.as_bytes()
        );
    }

    #[test]
    fn purposes_do_not_cross() {
        let keys = UserKeyPair::generate();
        let (v, u, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let k = VaultKey::generate();
        let cak = seal_cak(&keys.public(), v, u, &k).unwrap();
        let vk = seal_vault_key(&keys.public(), v, u, &k).unwrap();
        let ck = seal_credential_key(&keys.public(), v, u, c, &k).unwrap();
        let denied = VaultError::Decrypt;

        assert_eq!(open_vault_key(&keys, v, u, &cak).unwrap_err(), denied);
        assert_eq!(open_cak(&keys, v, u, &vk).unwrap_err(), denied);
        assert_eq!(open_cak(&keys, v, u, &ck).unwrap_err(), denied);
        assert_eq!(
            open_credential_key(&keys, v, u, c, &cak).unwrap_err(),
            denied
        );
    }

    #[test]
    fn wrong_ids_fail_to_open() {
        let keys = UserKeyPair::generate();
        let (v, u, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let k = VaultKey::generate();
        let denied = VaultError::Decrypt;

        let cak = seal_cak(&keys.public(), v, u, &k).unwrap();
        assert_eq!(open_cak(&keys, u, v, &cak).unwrap_err(), denied);
        assert_eq!(
            open_cak(&keys, v, Uuid::new_v4(), &cak).unwrap_err(),
            denied
        );
        let ck = seal_credential_key(&keys.public(), v, u, c, &k).unwrap();
        assert_eq!(
            open_credential_key(&keys, v, u, Uuid::new_v4(), &ck).unwrap_err(),
            denied
        );
        assert_eq!(
            open_credential_key(&keys, v, Uuid::new_v4(), c, &ck).unwrap_err(),
            denied
        );
        assert_eq!(
            open_credential_key(&keys, Uuid::new_v4(), u, c, &ck).unwrap_err(),
            denied
        );
        // Another user's key doesn't open it either.
        assert_eq!(
            open_cak(&UserKeyPair::generate(), v, u, &cak).unwrap_err(),
            denied
        );
    }

    #[test]
    fn short_and_unknown_versions_are_refused() {
        let keys = UserKeyPair::generate();
        let sealed = seal_to(&keys.public(), "p", &[], b"x").unwrap();
        assert_eq!(
            open_sealed(&keys, "p", &[], &sealed[..PREFIX_LEN + TAG_LEN - 1]).unwrap_err(),
            VaultError::Malformed
        );
        let mut bumped = sealed.clone();
        bumped[0] = 2;
        assert_eq!(
            open_sealed(&keys, "p", &[], &bumped).unwrap_err(),
            VaultError::UnsupportedVersion(2)
        );
    }

    #[test]
    fn a_low_order_ephemeral_key_is_refused() {
        let keys = UserKeyPair::generate();
        let mut sealed = seal_to(&keys.public(), "p", &[], b"x").unwrap();
        // The all-zero point gives an all-zero shared secret.
        sealed[1..33].fill(0);
        assert_eq!(
            open_sealed(&keys, "p", &[], &sealed).unwrap_err(),
            VaultError::Decrypt
        );
    }

    #[test]
    fn escrow_and_seed_boxes_round_trip() {
        let holder = UserKeyPair::generate();
        let (v, u) = (Uuid::new_v4(), Uuid::new_v4());
        let k = VaultKey::generate();
        let seed = RecoverySeed::generate();

        let s = seal_recovery_seed(&holder.public(), u, &seed).unwrap();
        assert_eq!(
            open_recovery_seed(&holder, u, &s).unwrap().as_bytes(),
            seed.as_bytes()
        );
        let e = seal_escrow_vault_key(&holder.public(), v, &k).unwrap();
        assert_eq!(
            open_escrow_vault_key(&holder, v, &e).unwrap().as_bytes(),
            k.as_bytes()
        );
        let c = seal_escrow_cak(&holder.public(), v, &k).unwrap();
        assert_eq!(
            open_escrow_cak(&holder, v, &c).unwrap().as_bytes(),
            k.as_bytes()
        );
    }

    #[test]
    fn escrow_purposes_do_not_cross() {
        let keys = UserKeyPair::generate();
        let (v, u) = (Uuid::new_v4(), Uuid::new_v4());
        let k = VaultKey::generate();
        let denied = VaultError::Decrypt;
        let esc_vk = seal_escrow_vault_key(&keys.public(), v, &k).unwrap();
        let esc_cak = seal_escrow_cak(&keys.public(), v, &k).unwrap();
        let member_vk = seal_vault_key(&keys.public(), v, u, &k).unwrap();

        assert_eq!(open_escrow_cak(&keys, v, &esc_vk).unwrap_err(), denied);
        assert_eq!(
            open_escrow_vault_key(&keys, v, &esc_cak).unwrap_err(),
            denied
        );
        assert_eq!(open_vault_key(&keys, v, u, &esc_vk).unwrap_err(), denied);
        assert_eq!(open_cak(&keys, v, u, &esc_vk).unwrap_err(), denied);
        assert_eq!(
            open_escrow_vault_key(&keys, v, &member_vk).unwrap_err(),
            denied
        );
        // A sealed seed is not a vault key escrow, even with a matching id.
        let seed = seal_recovery_seed(&keys.public(), v, &RecoverySeed::generate()).unwrap();
        assert_eq!(open_escrow_vault_key(&keys, v, &seed).unwrap_err(), denied);
    }

    #[test]
    fn escrow_and_seed_ids_bind() {
        let keys = UserKeyPair::generate();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let k = VaultKey::generate();
        let denied = VaultError::Decrypt;

        let e = seal_escrow_vault_key(&keys.public(), a, &k).unwrap();
        assert_eq!(open_escrow_vault_key(&keys, b, &e).unwrap_err(), denied);
        let c = seal_escrow_cak(&keys.public(), a, &k).unwrap();
        assert_eq!(open_escrow_cak(&keys, b, &c).unwrap_err(), denied);
        let s = seal_recovery_seed(&keys.public(), a, &RecoverySeed::generate()).unwrap();
        assert_eq!(open_recovery_seed(&keys, b, &s).unwrap_err(), denied);
    }

    #[test]
    fn the_wrong_recovery_key_fails() {
        let right = RecoverySeed::generate().key_pair();
        let wrong = RecoverySeed::generate().key_pair();
        let v = Uuid::new_v4();
        let k = VaultKey::generate();
        let e = seal_escrow_vault_key(&right.public(), v, &k).unwrap();
        assert_eq!(
            open_escrow_vault_key(&wrong, v, &e).unwrap_err(),
            VaultError::Decrypt
        );
        let c = seal_escrow_cak(&right.public(), v, &k).unwrap();
        assert_eq!(
            open_escrow_cak(&wrong, v, &c).unwrap_err(),
            VaultError::Decrypt
        );
    }

    #[test]
    fn escrow_works_through_the_seed_key_pair() {
        let seed = RecoverySeed::generate();
        let v = Uuid::new_v4();
        let k = VaultKey::generate();
        let e = seal_escrow_vault_key(&seed.key_pair().public(), v, &k).unwrap();
        let again = RecoverySeed::from_bytes(seed.as_bytes()).unwrap();
        assert_eq!(
            open_escrow_vault_key(&again.key_pair(), v, &e)
                .unwrap()
                .as_bytes(),
            k.as_bytes()
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        #[test]
        fn only_the_exact_key_purpose_and_ids_open(
            msg in proptest::collection::vec(any::<u8>(), 0..200),
            purpose in "[a-z-]{1,20}",
            other_purpose in "[a-z-]{1,20}",
            a in any::<u128>(),
            b in any::<u128>(),
            flip in any::<prop::sample::Index>(),
            cut in any::<prop::sample::Index>(),
        ) {
            let keys = UserKeyPair::generate();
            let ids = [Uuid::from_u128(a), Uuid::from_u128(b)];
            let sealed = seal_to(&keys.public(), &purpose, &ids, &msg).unwrap();
            prop_assert_eq!(&open_sealed(&keys, &purpose, &ids, &sealed).unwrap()[..], &msg[..]);

            // Wrong key.
            prop_assert!(open_sealed(&UserKeyPair::generate(), &purpose, &ids, &sealed).is_err());
            // Wrong purpose.
            if other_purpose != purpose {
                prop_assert!(open_sealed(&keys, &other_purpose, &ids, &sealed).is_err());
            }
            // Wrong ids: swapped, dropped, changed.
            if a != b {
                prop_assert!(open_sealed(&keys, &purpose, &[ids[1], ids[0]], &sealed).is_err());
            }
            prop_assert!(open_sealed(&keys, &purpose, &ids[..1], &sealed).is_err());
            prop_assert!(open_sealed(&keys, &purpose, &[ids[0], Uuid::from_u128(b ^ 1)], &sealed).is_err());
            // Any flipped bit.
            let mut tampered = sealed.clone();
            let i = flip.index(tampered.len());
            tampered[i] ^= 0x01;
            prop_assert!(open_sealed(&keys, &purpose, &ids, &tampered).is_err());
            // Any truncation.
            let n = cut.index(sealed.len());
            prop_assert!(open_sealed(&keys, &purpose, &ids, &sealed[..n]).is_err());
        }
    }
}

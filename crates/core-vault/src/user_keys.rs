//! A user's key pair for server vaults (spec 2026-11-08 §2.2, §5.1): X25519
//! opens vault keys sealed to the user; Ed25519 is generated and stored now
//! and signs nothing until grants are signed (slice 3).
//!
//! The private halves (64 bytes: X25519 secret ‖ Ed25519 seed) are wrapped
//! twice for the server, under the Halo passphrase and under a Recovery Key.
//! A wrap is self-describing, because the server stores it as one opaque blob:
//!
//! ```text
//! version (1) ‖ kind (1: passphrase, 2: recovery) ‖ m_cost ‖ t_cost ‖ p_cost (u32 BE)
//!   ‖ salt (16) ‖ nonce (24) ‖ XChaCha20-Poly1305(private halves) + tag
//! ```
//!
//! The AEAD key is argon2id(secret, salt, kdf); the associated data is
//! everything before the nonce plus both public keys, so a wrap can't be
//! moved onto another key pair or have its KDF settings swapped.

use std::fmt;

use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use ed25519_dalek::{Signer, SigningKey};
use hkdf::Hkdf;
use rand::RngCore;
use sha2::Sha256;
use uuid::Uuid;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::header::{derive_kek, normalize, normalize_new, random_salt};
use crate::{KdfParams, RecoveryKey, VaultError, VaultKey};

const PERSONAL_KEY_INFO: &[u8] = b"halo personal key v1";

/// Length of [`UserKeyPair::private_bytes`].
pub const USER_PRIVATE_KEY_LEN: usize = 64;
const WRAP_VERSION: u8 = 1;
const KIND_PASSPHRASE: u8 = 1;
const KIND_RECOVERY: u8 = 2;
const WRAP_HEADER_LEN: usize = 2 + 12 + 16;
const NONCE_LEN: usize = 24;
const WRAP_LEN: usize = WRAP_HEADER_LEN + NONCE_LEN + USER_PRIVATE_KEY_LEN + 16;
const WRAP_CONTEXT: &[u8] = b"halo user keys v1";

/// The public halves, as uploaded to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserPublicKeys {
    pub x25519: [u8; 32],
    pub ed25519: [u8; 32],
}

impl UserPublicKeys {
    /// From the server's 32-byte fields; any other length is malformed.
    pub fn from_slices(x25519: &[u8], ed25519: &[u8]) -> Result<Self, VaultError> {
        Ok(UserPublicKeys {
            x25519: x25519.try_into().map_err(|_| VaultError::Malformed)?,
            ed25519: ed25519.try_into().map_err(|_| VaultError::Malformed)?,
        })
    }
}

/// The private key pair. Lives in memory only while the user's server
/// account is unlocked; [`Self::private_bytes`] is what the app keeps in the Keychain.
pub struct UserKeyPair {
    x25519: StaticSecret,
    ed25519: SigningKey,
}

impl fmt::Debug for UserKeyPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("UserKeyPair(***)")
    }
}

/// A key pair made for a first device: the keys, both wraps for
/// `PUT /me/keypair`, and the Recovery Key to show once.
pub struct NewUserKeys {
    pub keys: UserKeyPair,
    pub wrapped_by_passphrase: Vec<u8>,
    pub wrapped_by_recovery: Vec<u8>,
    pub recovery_key: RecoveryKey,
}

impl fmt::Debug for NewUserKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NewUserKeys(***)")
    }
}

impl UserKeyPair {
    pub fn generate() -> Self {
        let mut bytes = Zeroizing::new([0u8; USER_PRIVATE_KEY_LEN]);
        OsRng.fill_bytes(&mut bytes[..]);
        Self::from_array(&bytes)
    }

    fn from_array(bytes: &[u8; USER_PRIVATE_KEY_LEN]) -> Self {
        let mut x = Zeroizing::new([0u8; 32]);
        let mut e = Zeroizing::new([0u8; 32]);
        x.copy_from_slice(&bytes[..32]);
        e.copy_from_slice(&bytes[32..]);
        UserKeyPair {
            x25519: StaticSecret::from(*x),
            ed25519: SigningKey::from_bytes(&e),
        }
    }

    /// Rebuilds the pair from [`Self::private_bytes`] (e.g. from the Keychain).
    pub fn from_private_bytes(bytes: &[u8]) -> Result<Self, VaultError> {
        let array: &[u8; USER_PRIVATE_KEY_LEN] =
            bytes.try_into().map_err(|_| VaultError::Malformed)?;
        Ok(Self::from_array(array))
    }

    /// The 64 private bytes (X25519 secret ‖ Ed25519 seed). Never log.
    pub fn private_bytes(&self) -> Zeroizing<Vec<u8>> {
        let mut out = Zeroizing::new(Vec::with_capacity(USER_PRIVATE_KEY_LEN));
        out.extend_from_slice(self.x25519.as_bytes());
        out.extend_from_slice(self.ed25519.as_bytes());
        out
    }

    pub fn public(&self) -> UserPublicKeys {
        UserPublicKeys {
            x25519: PublicKey::from(&self.x25519).to_bytes(),
            ed25519: self.ed25519.verifying_key().to_bytes(),
        }
    }

    /// Signs `message` with the Ed25519 key (spec 2026-11-09 §4.2); the
    /// membership log's entries are signed this way.
    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.ed25519.sign(message).to_bytes()
    }

    /// This user's Personal Key in one vault (it seals their `overlay`
    /// records, "Save for me"):
    /// HKDF-SHA256(ikm = X25519 secret, salt = vault id,
    /// info = "halo personal key v1" ‖ user id).
    ///
    /// Each device computes it from the key pair; no server ever stores or
    /// supplies it, so a server can't substitute another key for it.
    pub fn personal_key(&self, vault_id: Uuid, user_id: Uuid) -> VaultKey {
        let hk = Hkdf::<Sha256>::new(Some(vault_id.as_bytes()), self.x25519.as_bytes());
        let mut info = Vec::with_capacity(PERSONAL_KEY_INFO.len() + 16);
        info.extend_from_slice(PERSONAL_KEY_INFO);
        info.extend_from_slice(user_id.as_bytes());
        let mut out = VaultKey::empty();
        // A 32-byte output is always within HKDF-SHA256's limit.
        if hk.expand(&info, out.as_mut_bytes()).is_err() {
            unreachable!("32 bytes is a valid HKDF-SHA256 output length");
        }
        out
    }

    pub(crate) fn x25519_secret(&self) -> &StaticSecret {
        &self.x25519
    }

    fn wrap(&self, kind: u8, secret: &[u8], kdf: KdfParams) -> Result<Vec<u8>, VaultError> {
        let salt = random_salt();
        let kek = derive_kek(secret, &salt, kdf)?;
        let mut out = Vec::with_capacity(WRAP_LEN);
        out.push(WRAP_VERSION);
        out.push(kind);
        out.extend_from_slice(&kdf.m_cost_kib.to_be_bytes());
        out.extend_from_slice(&kdf.t_cost.to_be_bytes());
        out.extend_from_slice(&kdf.p_cost.to_be_bytes());
        out.extend_from_slice(&salt);
        let ad = wrap_aad(&out, &self.public());
        let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
        let private = self.private_bytes();
        let ciphertext = XChaCha20Poly1305::new(Key::from_slice(kek.as_bytes()))
            .encrypt(
                &nonce,
                Payload {
                    msg: &private,
                    aad: &ad,
                },
            )
            .map_err(|_| VaultError::Encrypt)?;
        out.extend_from_slice(nonce.as_slice());
        out.extend_from_slice(&ciphertext);
        Ok(out)
    }

    /// Wraps the private halves under a new Halo passphrase (refuses an empty
    /// one and KDF settings below [`KdfParams::MIN_CREATE`]).
    pub fn wrap_with_passphrase(
        &self,
        passphrase: &str,
        kdf: KdfParams,
    ) -> Result<Vec<u8>, VaultError> {
        let passphrase = normalize_new(passphrase)?;
        kdf.check_create()?;
        self.wrap(KIND_PASSPHRASE, passphrase.as_bytes(), kdf)
    }

    pub fn wrap_with_recovery(
        &self,
        recovery_key: &RecoveryKey,
        kdf: KdfParams,
    ) -> Result<Vec<u8>, VaultError> {
        kdf.check_create()?;
        self.wrap(KIND_RECOVERY, recovery_key.as_bytes(), kdf)
    }

    fn unwrap(
        kind: u8,
        wrapped: &[u8],
        secret: &[u8],
        expected: &UserPublicKeys,
    ) -> Result<Self, VaultError> {
        if wrapped.len() != WRAP_LEN {
            return Err(VaultError::Malformed);
        }
        if wrapped[0] != WRAP_VERSION {
            return Err(VaultError::UnsupportedVersion(wrapped[0]));
        }
        if wrapped[1] != kind {
            // A recovery wrap handed in as the passphrase one, or the reverse.
            return Err(VaultError::Malformed);
        }
        let u32_at = |i: usize| {
            let mut b = [0u8; 4];
            b.copy_from_slice(&wrapped[i..i + 4]);
            u32::from_be_bytes(b)
        };
        let kdf = KdfParams {
            m_cost_kib: u32_at(2),
            t_cost: u32_at(6),
            p_cost: u32_at(10),
        };
        // Bounds first: a hostile server must not trigger a huge derivation.
        kdf.validate()?;
        let mut salt = [0u8; 16];
        salt.copy_from_slice(&wrapped[14..WRAP_HEADER_LEN]);
        let kek = derive_kek(secret, &salt, kdf)?;
        let ad = wrap_aad(&wrapped[..WRAP_HEADER_LEN], expected);
        let nonce = XNonce::from_slice(&wrapped[WRAP_HEADER_LEN..WRAP_HEADER_LEN + NONCE_LEN]);
        let plain = Zeroizing::new(
            XChaCha20Poly1305::new(Key::from_slice(kek.as_bytes()))
                .decrypt(
                    nonce,
                    Payload {
                        msg: &wrapped[WRAP_HEADER_LEN + NONCE_LEN..],
                        aad: &ad,
                    },
                )
                .map_err(|_| VaultError::BadSecret)?,
        );
        let keys = Self::from_private_bytes(&plain)?;
        if keys.public() != *expected {
            // Authenticated against these public keys, yet not their pair: a bug
            // or a forged blob. Never hand back keys that don't match.
            return Err(VaultError::Malformed);
        }
        Ok(keys)
    }

    /// Opens the server's `wrapped_by_passphrase`. A wrong passphrase is
    /// [`VaultError::BadSecret`].
    pub fn unwrap_with_passphrase(
        wrapped: &[u8],
        passphrase: &str,
        expected: &UserPublicKeys,
    ) -> Result<Self, VaultError> {
        let passphrase = normalize(passphrase);
        Self::unwrap(KIND_PASSPHRASE, wrapped, passphrase.as_bytes(), expected)
    }

    /// Opens the server's `wrapped_by_recovery`. A wrong Recovery Key is
    /// [`VaultError::BadSecret`].
    pub fn unwrap_with_recovery(
        wrapped: &[u8],
        recovery_key: &RecoveryKey,
        expected: &UserPublicKeys,
    ) -> Result<Self, VaultError> {
        Self::unwrap(KIND_RECOVERY, wrapped, recovery_key.as_bytes(), expected)
    }
}

fn wrap_aad(header: &[u8], public: &UserPublicKeys) -> Vec<u8> {
    let mut ad = Vec::with_capacity(header.len() + WRAP_CONTEXT.len() + 64);
    ad.extend_from_slice(header);
    ad.extend_from_slice(WRAP_CONTEXT);
    ad.extend_from_slice(&public.x25519);
    ad.extend_from_slice(&public.ed25519);
    ad
}

/// Makes a key pair for a first device, wrapped under `passphrase` and a new
/// Recovery Key. Slow (two key derivations).
pub fn create_user_keys(passphrase: &str, kdf: KdfParams) -> Result<NewUserKeys, VaultError> {
    let keys = UserKeyPair::generate();
    let recovery_key = RecoveryKey::generate();
    let wrapped_by_passphrase = keys.wrap_with_passphrase(passphrase, kdf)?;
    let wrapped_by_recovery = keys.wrap_with_recovery(&recovery_key, kdf)?;
    Ok(NewUserKeys {
        keys,
        wrapped_by_passphrase,
        wrapped_by_recovery,
        recovery_key,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const KDF: KdfParams = KdfParams::INSECURE_FOR_TESTS;

    #[test]
    fn the_personal_key_is_derived_and_specific() {
        let keys = UserKeyPair::generate();
        let (vault, user) = (Uuid::new_v4(), Uuid::new_v4());
        let pk = keys.personal_key(vault, user);
        // Deterministic, and the same on another device holding the same keys.
        assert_eq!(keys.personal_key(vault, user).as_bytes(), pk.as_bytes());
        let other_device = UserKeyPair::from_private_bytes(&keys.private_bytes()).unwrap();
        assert_eq!(
            other_device.personal_key(vault, user).as_bytes(),
            pk.as_bytes()
        );
        // Different per vault, per user and per key pair.
        assert_ne!(
            keys.personal_key(Uuid::new_v4(), user).as_bytes(),
            pk.as_bytes()
        );
        assert_ne!(
            keys.personal_key(vault, Uuid::new_v4()).as_bytes(),
            pk.as_bytes()
        );
        assert_ne!(
            UserKeyPair::generate().personal_key(vault, user).as_bytes(),
            pk.as_bytes()
        );
        // Known answer: HKDF-SHA256(x25519 secret, salt = vault, info ‖ user).
        let hk = Hkdf::<Sha256>::new(Some(vault.as_bytes()), &keys.private_bytes()[..32]);
        let mut info = b"halo personal key v1".to_vec();
        info.extend_from_slice(user.as_bytes());
        let mut expected = [0u8; 32];
        hk.expand(&info, &mut expected).unwrap();
        assert_eq!(pk.as_bytes(), &expected);
    }

    #[test]
    fn private_bytes_round_trip_and_public_keys_are_stable() {
        let keys = UserKeyPair::generate();
        let bytes = keys.private_bytes();
        assert_eq!(bytes.len(), USER_PRIVATE_KEY_LEN);
        let back = UserKeyPair::from_private_bytes(&bytes).unwrap();
        assert_eq!(back.public(), keys.public());
        assert_ne!(keys.public().x25519, keys.public().ed25519);
        assert_ne!(UserKeyPair::generate().public(), keys.public());
        assert_eq!(
            UserKeyPair::from_private_bytes(&bytes[..63]).unwrap_err(),
            VaultError::Malformed
        );
        assert_eq!(format!("{keys:?}"), "UserKeyPair(***)");
    }

    #[test]
    fn signatures_verify_against_the_public_ed25519_key() {
        use ed25519_dalek::{Signature, VerifyingKey};
        let keys = UserKeyPair::generate();
        let sig = keys.sign(b"a message");
        let vk = VerifyingKey::from_bytes(&keys.public().ed25519).unwrap();
        let signature = Signature::from_bytes(&sig);
        assert!(vk.verify_strict(b"a message", &signature).is_ok());
        assert!(vk.verify_strict(b"another", &signature).is_err());
        let other = VerifyingKey::from_bytes(&UserKeyPair::generate().public().ed25519).unwrap();
        assert!(other.verify_strict(b"a message", &signature).is_err());
    }

    #[test]
    fn public_keys_from_server_fields() {
        let p = UserPublicKeys::from_slices(&[1; 32], &[2; 32]).unwrap();
        assert_eq!(p.x25519, [1; 32]);
        assert!(UserPublicKeys::from_slices(&[1; 31], &[2; 32]).is_err());
        assert!(UserPublicKeys::from_slices(&[1; 32], &[2; 33]).is_err());
    }

    #[test]
    fn passphrase_and_recovery_wraps_open_the_same_pair() {
        let new = create_user_keys("correct horse", KDF).unwrap();
        let public = new.keys.public();
        assert_eq!(new.wrapped_by_passphrase.len(), WRAP_LEN);
        let private = new.keys.private_bytes();
        for wrapped in [&new.wrapped_by_passphrase, &new.wrapped_by_recovery] {
            assert!(!wrapped.windows(32).any(|w| w == &private[..32]));
        }
        let a = UserKeyPair::unwrap_with_passphrase(
            &new.wrapped_by_passphrase,
            "correct horse",
            &public,
        )
        .unwrap();
        assert_eq!(a.public(), public);
        let code = RecoveryKey::parse(&new.recovery_key.display()).unwrap();
        let b =
            UserKeyPair::unwrap_with_recovery(&new.wrapped_by_recovery, &code, &public).unwrap();
        assert_eq!(&b.private_bytes()[..], &private[..]);
    }

    #[test]
    fn passphrases_are_normalized() {
        let keys = UserKeyPair::generate();
        let wrapped = keys.wrap_with_passphrase("caf\u{e9}", KDF).unwrap();
        assert!(
            UserKeyPair::unwrap_with_passphrase(&wrapped, "cafe\u{301}", &keys.public()).is_ok()
        );
    }

    #[test]
    fn wrong_secrets_and_wrong_kinds_fail() {
        let new = create_user_keys("pw", KDF).unwrap();
        let public = new.keys.public();
        assert_eq!(
            UserKeyPair::unwrap_with_passphrase(&new.wrapped_by_passphrase, "nope", &public)
                .unwrap_err(),
            VaultError::BadSecret
        );
        let other = RecoveryKey::generate();
        assert_eq!(
            UserKeyPair::unwrap_with_recovery(&new.wrapped_by_recovery, &other, &public)
                .unwrap_err(),
            VaultError::BadSecret
        );
        assert_eq!(
            UserKeyPair::unwrap_with_passphrase(&new.wrapped_by_recovery, "pw", &public)
                .unwrap_err(),
            VaultError::Malformed
        );
    }

    #[test]
    fn a_wrap_is_bound_to_its_public_keys_and_header() {
        let new = create_user_keys("pw", KDF).unwrap();
        let public = new.keys.public();
        let other = UserKeyPair::generate().public();
        assert_eq!(
            UserKeyPair::unwrap_with_passphrase(&new.wrapped_by_passphrase, "pw", &other)
                .unwrap_err(),
            VaultError::BadSecret
        );
        // Swapping the salt or the KDF settings breaks the tag (or the bounds).
        for i in [3usize, 15, 40, WRAP_LEN - 1] {
            let mut t = new.wrapped_by_passphrase.clone();
            t[i] ^= 1;
            assert!(
                UserKeyPair::unwrap_with_passphrase(&t, "pw", &public).is_err(),
                "{i}"
            );
        }
        let mut huge = new.wrapped_by_passphrase.clone();
        huge[2..6].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(
            UserKeyPair::unwrap_with_passphrase(&huge, "pw", &public).unwrap_err(),
            VaultError::Malformed
        );
        assert_eq!(
            UserKeyPair::unwrap_with_passphrase(&new.wrapped_by_passphrase[..10], "pw", &public)
                .unwrap_err(),
            VaultError::Malformed
        );
        let mut v2 = new.wrapped_by_passphrase.clone();
        v2[0] = 2;
        assert_eq!(
            UserKeyPair::unwrap_with_passphrase(&v2, "pw", &public).unwrap_err(),
            VaultError::UnsupportedVersion(2)
        );
    }

    #[test]
    fn new_wraps_refuse_weak_settings_and_empty_passphrases() {
        let keys = UserKeyPair::generate();
        let weak = KdfParams {
            m_cost_kib: 16,
            t_cost: 1,
            p_cost: 1,
        };
        assert_eq!(
            keys.wrap_with_passphrase("pw", weak).unwrap_err(),
            VaultError::WeakKdf
        );
        assert_eq!(
            keys.wrap_with_recovery(&RecoveryKey::generate(), weak)
                .unwrap_err(),
            VaultError::WeakKdf
        );
        assert_eq!(
            keys.wrap_with_passphrase("", KDF).unwrap_err(),
            VaultError::EmptyPassphrase
        );
    }

    #[test]
    fn rewrapping_under_a_new_passphrase_keeps_the_pair() {
        let new = create_user_keys("old", KDF).unwrap();
        let public = new.keys.public();
        let opened =
            UserKeyPair::unwrap_with_passphrase(&new.wrapped_by_passphrase, "old", &public)
                .unwrap();
        let rewrapped = opened.wrap_with_passphrase("new", KDF).unwrap();
        assert!(UserKeyPair::unwrap_with_passphrase(&rewrapped, "old", &public).is_err());
        let back = UserKeyPair::unwrap_with_passphrase(&rewrapped, "new", &public).unwrap();
        assert_eq!(back.public(), public);
    }
}

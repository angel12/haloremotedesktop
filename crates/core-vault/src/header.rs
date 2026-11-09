use argon2::{Algorithm, Argon2, Params, Version};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::envelope::{open, seal, Envelope, RecordAad};
use crate::{RecoveryKey, VaultError, VaultKey};

const RT_WRAP_PASSPHRASE: &str = "vault-key/passphrase";
const RT_WRAP_RECOVERY: &str = "vault-key/recovery";
const RT_KEY_CHECK: &str = "vault-header/check";
/// key_id used for the wrapping envelopes themselves.
const WRAP_KEY_ID: u32 = 0;
/// key_id of the first Vault Key; records are sealed with this.
const FIRST_KEY_ID: u32 = 1;
/// The only header format this build reads or writes.
pub const HEADER_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    pub m_cost_kib: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl KdfParams {
    pub const DEFAULT: KdfParams = KdfParams {
        m_cost_kib: 64 * 1024,
        t_cost: 3,
        p_cost: 1,
    };
    /// Minimum strength for creating a vault or setting a passphrase (OWASP Argon2id floor).
    pub const MIN_CREATE: KdfParams = KdfParams {
        m_cost_kib: 19_456,
        t_cost: 2,
        p_cost: 1,
    };
    /// Fast and insecure. Tests only.
    #[cfg(any(test, feature = "test-support"))]
    pub const INSECURE_FOR_TESTS: KdfParams = KdfParams {
        m_cost_kib: 8,
        t_cost: 1,
        p_cost: 1,
    };

    #[cfg(any(test, feature = "test-support"))]
    fn is_test_params(&self) -> bool {
        *self == Self::INSECURE_FOR_TESTS
    }

    #[cfg(not(any(test, feature = "test-support")))]
    fn is_test_params(&self) -> bool {
        false
    }

    /// Rejects parameters that are invalid or weaker than [`Self::MIN_CREATE`].
    pub(crate) fn check_create(&self) -> Result<(), VaultError> {
        self.validate()?;
        let min = Self::MIN_CREATE;
        if self.is_test_params()
            || (self.m_cost_kib >= min.m_cost_kib
                && self.t_cost >= min.t_cost
                && self.p_cost >= min.p_cost)
        {
            Ok(())
        } else {
            Err(VaultError::WeakKdf)
        }
    }

    /// Rejects parameters outside sane bounds so a corrupted or hostile
    /// synced header cannot trigger huge allocations or endless hashing.
    pub fn validate(&self) -> Result<(), VaultError> {
        if (8..=262_144).contains(&self.m_cost_kib)
            && (1..=10).contains(&self.t_cost)
            && (1..=4).contains(&self.p_cost)
        {
            Ok(())
        } else {
            Err(VaultError::Malformed)
        }
    }
}

/// Synced record holding the Vault Key wrapped two ways.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultHeader {
    pub version: u32,
    pub vault_id: Uuid,
    pub key_id: u32,
    /// KDF for the passphrase wrap; can be strengthened on passphrase change.
    pub passphrase_kdf: KdfParams,
    /// KDF for the recovery wrap; fixed when the vault is created.
    pub recovery_kdf: KdfParams,
    pub passphrase_salt: [u8; 16],
    pub recovery_salt: [u8; 16],
    pub wrapped_by_passphrase: Vec<u8>,
    pub wrapped_by_recovery: Vec<u8>,
    /// Envelope sealed with the Vault Key over a digest of every other field.
    pub key_check: Vec<u8>,
}

pub struct NewVault {
    pub key: VaultKey,
    pub header: VaultHeader,
    pub recovery_key: RecoveryKey,
}

pub(crate) fn random_salt() -> [u8; 16] {
    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);
    salt
}

/// NFC-normalizes a passphrase so visually identical input from different
/// keyboards or platforms derives the same key.
pub(crate) fn normalize(passphrase: &str) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(passphrase.len()));
    out.extend(passphrase.nfc());
    out
}

/// Normalizes a passphrase that is about to be set, rejecting an empty one.
pub(crate) fn normalize_new(passphrase: &str) -> Result<Zeroizing<String>, VaultError> {
    let normalized = normalize(passphrase);
    if normalized.is_empty() {
        Err(VaultError::EmptyPassphrase)
    } else {
        Ok(normalized)
    }
}

pub(crate) fn derive_kek(
    secret: &[u8],
    salt: &[u8; 16],
    kdf: KdfParams,
) -> Result<VaultKey, VaultError> {
    kdf.validate()?;
    let params = Params::new(kdf.m_cost_kib, kdf.t_cost, kdf.p_cost, Some(32))
        .map_err(|e| VaultError::Kdf(e.to_string()))?;
    let mut out = VaultKey::empty();
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(secret, salt, out.as_mut_bytes())
        .map_err(|e| VaultError::Kdf(e.to_string()))?;
    Ok(out)
}

fn wrap_aad(vault_id: Uuid, rtype: &str) -> RecordAad<'_> {
    RecordAad {
        record_id: vault_id,
        record_type: rtype,
        schema_version: 1,
    }
}

fn wrap(kek: &VaultKey, vault_id: Uuid, rtype: &str, vk: &VaultKey) -> Result<Vec<u8>, VaultError> {
    Ok(seal(kek, WRAP_KEY_ID, &wrap_aad(vault_id, rtype), vk.as_bytes())?.to_bytes())
}

fn unwrap(
    kek: &VaultKey,
    vault_id: Uuid,
    rtype: &str,
    wrapped: &[u8],
) -> Result<VaultKey, VaultError> {
    let env = Envelope::from_bytes(wrapped)?;
    let plain = open(kek, WRAP_KEY_ID, &wrap_aad(vault_id, rtype), &env).map_err(|e| match e {
        VaultError::Decrypt => VaultError::BadSecret,
        other => other,
    })?;
    VaultKey::from_slice(&plain)
}

pub fn create_vault(passphrase: &str, kdf: KdfParams) -> Result<NewVault, VaultError> {
    create_vault_with_id(passphrase, kdf, Uuid::new_v4())
}

/// Like `create_vault`, for a vault whose id was chosen beforehand (the app's
/// vault registry names the folder after it).
pub fn create_vault_with_id(
    passphrase: &str,
    kdf: KdfParams,
    vault_id: Uuid,
) -> Result<NewVault, VaultError> {
    let passphrase = normalize_new(passphrase)?;
    kdf.check_create()?;
    let key = VaultKey::generate();
    let recovery_key = RecoveryKey::generate();
    let passphrase_salt = random_salt();
    let recovery_salt = random_salt();
    let pkek = derive_kek(passphrase.as_bytes(), &passphrase_salt, kdf)?;
    let rkek = derive_kek(recovery_key.as_bytes(), &recovery_salt, kdf)?;
    let mut header = VaultHeader {
        version: HEADER_VERSION,
        vault_id,
        key_id: FIRST_KEY_ID,
        passphrase_kdf: kdf,
        recovery_kdf: kdf,
        passphrase_salt,
        recovery_salt,
        wrapped_by_passphrase: wrap(&pkek, vault_id, RT_WRAP_PASSPHRASE, &key)?,
        wrapped_by_recovery: wrap(&rkek, vault_id, RT_WRAP_RECOVERY, &key)?,
        key_check: Vec::new(),
    };
    header.seal_check(&key)?;
    Ok(NewVault {
        key,
        header,
        recovery_key,
    })
}

impl VaultHeader {
    /// A device-local header for a server vault (spec 2026-11-08 §5.2): no
    /// passphrase or Recovery Key wraps, because the vault key comes from the
    /// user's grant. It keeps the key check, so a key opened from a grant is
    /// verified like a saved one before the vault unlocks. Never synced.
    pub fn for_server_vault(vault_id: Uuid, key: &VaultKey) -> Result<VaultHeader, VaultError> {
        let mut header = VaultHeader {
            version: HEADER_VERSION,
            vault_id,
            key_id: FIRST_KEY_ID,
            passphrase_kdf: KdfParams::DEFAULT,
            recovery_kdf: KdfParams::DEFAULT,
            passphrase_salt: [0; 16],
            recovery_salt: [0; 16],
            wrapped_by_passphrase: Vec::new(),
            wrapped_by_recovery: Vec::new(),
            key_check: Vec::new(),
        };
        header.seal_check(key)?;
        Ok(header)
    }

    /// False for [`Self::for_server_vault`] headers: no passphrase or Recovery
    /// Key opens them.
    pub fn has_secret_wraps(&self) -> bool {
        !self.wrapped_by_passphrase.is_empty() || !self.wrapped_by_recovery.is_empty()
    }

    /// A copy of this header that `passphrase` and a new Recovery Key also
    /// open, for exporting a server vault (whose header has neither) as a
    /// backup that opens without the server. `key` must be this vault's key;
    /// the vault id, key id and records are unchanged.
    pub fn with_secret_wraps(
        &self,
        key: &VaultKey,
        passphrase: &str,
        kdf: KdfParams,
    ) -> Result<(VaultHeader, RecoveryKey), VaultError> {
        let passphrase = normalize_new(passphrase)?;
        kdf.check_create()?;
        self.verify_key(key)?;
        let recovery_key = RecoveryKey::generate();
        let mut next = self.clone();
        next.passphrase_kdf = kdf;
        next.recovery_kdf = kdf;
        next.passphrase_salt = random_salt();
        next.recovery_salt = random_salt();
        let pkek = derive_kek(passphrase.as_bytes(), &next.passphrase_salt, kdf)?;
        let rkek = derive_kek(recovery_key.as_bytes(), &next.recovery_salt, kdf)?;
        next.wrapped_by_passphrase = wrap(&pkek, next.vault_id, RT_WRAP_PASSPHRASE, key)?;
        next.wrapped_by_recovery = wrap(&rkek, next.vault_id, RT_WRAP_RECOVERY, key)?;
        next.seal_check(key)?;
        Ok((next, recovery_key))
    }

    /// SHA-256 over every field except `key_check`, in a fixed order with length prefixes.
    fn digest(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        let mut field = |bytes: &[u8]| {
            hasher.update((bytes.len() as u32).to_be_bytes());
            hasher.update(bytes);
        };
        field(&self.version.to_be_bytes());
        field(self.vault_id.as_bytes());
        field(&self.key_id.to_be_bytes());
        for kdf in [self.passphrase_kdf, self.recovery_kdf] {
            field(&kdf.m_cost_kib.to_be_bytes());
            field(&kdf.t_cost.to_be_bytes());
            field(&kdf.p_cost.to_be_bytes());
        }
        field(&self.passphrase_salt);
        field(&self.recovery_salt);
        field(&self.wrapped_by_passphrase);
        field(&self.wrapped_by_recovery);
        let mut out = [0u8; 32];
        out.copy_from_slice(&hasher.finalize());
        out
    }

    fn seal_check(&mut self, key: &VaultKey) -> Result<(), VaultError> {
        let digest = self.digest();
        let env = seal(
            key,
            self.key_id,
            &wrap_aad(self.vault_id, RT_KEY_CHECK),
            &digest,
        )?;
        self.key_check = env.to_bytes();
        Ok(())
    }

    /// Proves `key` belongs to this vault and that no header field was altered.
    pub fn verify_key(&self, key: &VaultKey) -> Result<(), VaultError> {
        let env = Envelope::from_bytes(&self.key_check).map_err(|_| VaultError::Malformed)?;
        let plain = open(
            key,
            self.key_id,
            &wrap_aad(self.vault_id, RT_KEY_CHECK),
            &env,
        )
        .map_err(|e| match e {
            VaultError::Decrypt => VaultError::WrongVaultKey,
            other => other,
        })?;
        if plain.as_slice() == self.digest().as_slice() {
            Ok(())
        } else {
            Err(VaultError::Malformed)
        }
    }

    pub fn unlock_with_passphrase(&self, passphrase: &str) -> Result<VaultKey, VaultError> {
        let passphrase = normalize(passphrase);
        let kek = derive_kek(
            passphrase.as_bytes(),
            &self.passphrase_salt,
            self.passphrase_kdf,
        )?;
        let key = unwrap(
            &kek,
            self.vault_id,
            RT_WRAP_PASSPHRASE,
            &self.wrapped_by_passphrase,
        )?;
        self.verify_key(&key)?;
        Ok(key)
    }

    pub fn unlock_with_recovery(&self, recovery_key: &RecoveryKey) -> Result<VaultKey, VaultError> {
        let kek = derive_kek(
            recovery_key.as_bytes(),
            &self.recovery_salt,
            self.recovery_kdf,
        )?;
        let key = unwrap(
            &kek,
            self.vault_id,
            RT_WRAP_RECOVERY,
            &self.wrapped_by_recovery,
        )?;
        self.verify_key(&key)?;
        Ok(key)
    }

    /// Re-wraps the Vault Key under a new passphrase and KDF. Records are untouched.
    ///
    /// Unwraps with `old_passphrase` first, which proves the header and salt
    /// are genuine; a wrong old passphrase returns [`VaultError::BadSecret`].
    /// The recovery wrap, salt and KDF are left as they are.
    pub fn change_passphrase(
        &self,
        old_passphrase: &str,
        new_passphrase: &str,
        kdf: KdfParams,
    ) -> Result<VaultHeader, VaultError> {
        let new_passphrase = normalize_new(new_passphrase)?;
        kdf.check_create()?;
        let key = self.unlock_with_passphrase(old_passphrase)?;
        self.rewrap_passphrase(&key, &new_passphrase, kdf)
    }

    /// Sets a new passphrase with the Recovery Key, for a forgotten passphrase.
    ///
    /// Unwrapping with the Recovery Key proves the header is genuine; a wrong
    /// Recovery Key returns [`VaultError::BadSecret`]. The Vault Key and the
    /// recovery wrap are unchanged, so the same Recovery Key keeps working.
    pub fn reset_passphrase_with_recovery(
        &self,
        recovery_key: &RecoveryKey,
        new_passphrase: &str,
        kdf: KdfParams,
    ) -> Result<VaultHeader, VaultError> {
        let new_passphrase = normalize_new(new_passphrase)?;
        kdf.check_create()?;
        let key = self.unlock_with_recovery(recovery_key)?;
        self.rewrap_passphrase(&key, &new_passphrase, kdf)
    }

    /// A copy of this header with `key` wrapped under a new (normalized)
    /// passphrase, a fresh salt and `kdf`.
    fn rewrap_passphrase(
        &self,
        key: &VaultKey,
        new_passphrase: &str,
        kdf: KdfParams,
    ) -> Result<VaultHeader, VaultError> {
        let mut next = self.clone();
        next.passphrase_salt = random_salt();
        next.passphrase_kdf = kdf;
        let kek = derive_kek(new_passphrase.as_bytes(), &next.passphrase_salt, kdf)?;
        next.wrapped_by_passphrase = wrap(&kek, next.vault_id, RT_WRAP_PASSPHRASE, key)?;
        next.seal_check(key)?;
        Ok(next)
    }

    /// Replaces the Recovery Key. Requires the passphrase; the passphrase wrap is unchanged.
    pub fn regenerate_recovery(
        &self,
        passphrase: &str,
        kdf: KdfParams,
    ) -> Result<(VaultHeader, RecoveryKey), VaultError> {
        kdf.check_create()?;
        let key = self.unlock_with_passphrase(passphrase)?;
        let recovery_key = RecoveryKey::generate();
        let mut next = self.clone();
        next.recovery_salt = random_salt();
        next.recovery_kdf = kdf;
        let rkek = derive_kek(recovery_key.as_bytes(), &next.recovery_salt, kdf)?;
        next.wrapped_by_recovery = wrap(&rkek, next.vault_id, RT_WRAP_RECOVERY, &key)?;
        next.seal_check(&key)?;
        Ok((next, recovery_key))
    }

    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("header always serializes")
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, VaultError> {
        let header: Self = serde_json::from_slice(bytes).map_err(|_| VaultError::Malformed)?;
        if header.version != HEADER_VERSION {
            return Err(VaultError::UnsupportedHeaderVersion(header.version));
        }
        header.passphrase_kdf.validate()?;
        header.recovery_kdf.validate()?;
        Ok(header)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KDF: KdfParams = KdfParams::INSECURE_FOR_TESTS;

    #[test]
    fn server_vault_headers_only_check_the_key() {
        let id = Uuid::new_v4();
        let key = VaultKey::generate();
        let header = VaultHeader::for_server_vault(id, &key).unwrap();
        assert!(!header.has_secret_wraps());
        assert!(header.verify_key(&key).is_ok());
        assert_eq!(
            header.verify_key(&VaultKey::generate()).unwrap_err(),
            VaultError::WrongVaultKey
        );
        assert!(header.unlock_with_passphrase("anything").is_err());
        let back = VaultHeader::from_json(&header.to_json()).unwrap();
        assert_eq!(back, header);
        assert!(create_vault("pw", KDF).unwrap().header.has_secret_wraps());
    }

    #[test]
    fn a_server_header_gains_both_wraps_for_a_backup() {
        let id = Uuid::new_v4();
        let key = VaultKey::generate();
        let header = VaultHeader::for_server_vault(id, &key).unwrap();
        let (backup, recovery) = header.with_secret_wraps(&key, "backup pw", KDF).unwrap();
        assert!(backup.has_secret_wraps());
        assert_eq!((backup.vault_id, backup.key_id), (id, header.key_id));
        let by_pass = backup.unlock_with_passphrase("backup pw").unwrap();
        let by_recovery = backup.unlock_with_recovery(&recovery).unwrap();
        assert_eq!(by_pass.as_bytes(), key.as_bytes());
        assert_eq!(by_recovery.as_bytes(), key.as_bytes());
        assert_eq!(
            header
                .with_secret_wraps(&VaultKey::generate(), "pw", KDF)
                .unwrap_err(),
            VaultError::WrongVaultKey
        );
        assert_eq!(
            header.with_secret_wraps(&key, "", KDF).unwrap_err(),
            VaultError::EmptyPassphrase
        );
    }

    #[test]
    fn create_rejects_kdf_below_minimum() {
        let weak = KdfParams {
            m_cost_kib: 16,
            t_cost: 1,
            p_cost: 1,
        };
        assert_eq!(create_vault("pw", weak).err().unwrap(), VaultError::WeakKdf);
        let low_t = KdfParams {
            t_cost: 1,
            ..KdfParams::MIN_CREATE
        };
        assert_eq!(
            create_vault("pw", low_t).err().unwrap(),
            VaultError::WeakKdf
        );
    }

    #[test]
    fn create_with_id_uses_that_id_and_unlocks() {
        let id = Uuid::new_v4();
        let v = create_vault_with_id("pw", KDF, id).unwrap();
        assert_eq!(v.header.vault_id, id);
        assert!(v.header.unlock_with_passphrase("pw").is_ok());
        assert_ne!(create_vault("pw", KDF).unwrap().header.vault_id, id);
    }

    #[test]
    fn create_accepts_minimum() {
        assert!(create_vault("pw", KdfParams::MIN_CREATE).is_ok());
    }

    #[test]
    fn change_rejects_kdf_below_minimum() {
        let v = create_vault("old", KDF).unwrap();
        let weak = KdfParams {
            m_cost_kib: 16,
            t_cost: 1,
            p_cost: 1,
        };
        assert_eq!(
            v.header.change_passphrase("old", "new", weak).unwrap_err(),
            VaultError::WeakKdf
        );
    }

    #[test]
    fn min_create_matches_spec() {
        assert_eq!(
            KdfParams::MIN_CREATE,
            KdfParams {
                m_cost_kib: 19_456,
                t_cost: 2,
                p_cost: 1
            }
        );
    }

    #[test]
    fn verify_key_accepts_own_key() {
        let v = create_vault("pw", KDF).unwrap();
        v.header.verify_key(&v.key).unwrap();
    }

    #[test]
    fn verify_key_rejects_another_vaults_key() {
        let a = create_vault("pw", KDF).unwrap();
        let b = create_vault("pw", KDF).unwrap();
        assert_eq!(
            a.header.verify_key(&b.key).unwrap_err(),
            VaultError::WrongVaultKey
        );
        assert_eq!(
            b.header.verify_key(&a.key).unwrap_err(),
            VaultError::WrongVaultKey
        );
    }

    #[test]
    fn verify_key_detects_tampered_fields() {
        let v = create_vault("pw", KDF).unwrap();
        let tampered: Vec<VaultHeader> = vec![
            VaultHeader {
                passphrase_kdf: KdfParams { t_cost: 2, ..KDF },
                ..v.header.clone()
            },
            VaultHeader {
                recovery_kdf: KdfParams { t_cost: 2, ..KDF },
                ..v.header.clone()
            },
            VaultHeader {
                passphrase_salt: [9; 16],
                ..v.header.clone()
            },
            VaultHeader {
                recovery_salt: [9; 16],
                ..v.header.clone()
            },
            VaultHeader {
                version: 2,
                ..v.header.clone()
            },
            VaultHeader {
                wrapped_by_recovery: vec![1, 2, 3],
                ..v.header.clone()
            },
        ];
        for h in tampered {
            assert_eq!(h.verify_key(&v.key).unwrap_err(), VaultError::Malformed);
        }
    }

    #[test]
    fn unlock_paths_verify_and_change_rewrites_check() {
        let v = create_vault("old", KDF).unwrap();
        let h2 = v.header.change_passphrase("old", "new", KDF).unwrap();
        assert_ne!(h2.key_check, v.header.key_check);
        h2.verify_key(&v.key).unwrap();
        // A header whose check was swapped in from another vault fails on unlock.
        let other = create_vault("new", KDF).unwrap();
        let spliced = VaultHeader {
            key_check: other.header.key_check.clone(),
            ..h2.clone()
        };
        assert_eq!(
            spliced.unlock_with_passphrase("new").unwrap_err(),
            VaultError::WrongVaultKey
        );
    }

    #[test]
    fn regenerate_recovery_replaces_only_the_recovery_wrap() {
        let v = create_vault("pw", KDF).unwrap();
        let (h2, new_code) = v.header.regenerate_recovery("pw", KDF).unwrap();
        assert_eq!(h2.wrapped_by_passphrase, v.header.wrapped_by_passphrase);
        assert_ne!(h2.recovery_salt, v.header.recovery_salt);
        h2.verify_key(&v.key).unwrap();
        let typed = RecoveryKey::parse(&new_code.display()).unwrap();
        assert_eq!(
            h2.unlock_with_recovery(&typed).unwrap().as_bytes(),
            v.key.as_bytes()
        );
        let old = RecoveryKey::parse(&v.recovery_key.display()).unwrap();
        assert_eq!(
            h2.unlock_with_recovery(&old).unwrap_err(),
            VaultError::BadSecret
        );
        assert_eq!(
            h2.unlock_with_passphrase("pw").unwrap().as_bytes(),
            v.key.as_bytes()
        );
    }

    #[test]
    fn regenerate_recovery_checks_passphrase_and_kdf() {
        let v = create_vault("pw", KDF).unwrap();
        assert_eq!(
            v.header.regenerate_recovery("nope", KDF).err().unwrap(),
            VaultError::BadSecret
        );
        let weak = KdfParams {
            m_cost_kib: 16,
            t_cost: 1,
            p_cost: 1,
        };
        assert_eq!(
            v.header.regenerate_recovery("pw", weak).err().unwrap(),
            VaultError::WeakKdf
        );
    }

    #[test]
    fn passphrase_unlocks_same_key() {
        let v = create_vault("correct horse", KDF).unwrap();
        let k = v.header.unlock_with_passphrase("correct horse").unwrap();
        assert_eq!(k.as_bytes(), v.key.as_bytes());
        assert_eq!(v.header.key_id, 1);
    }

    #[test]
    fn wrong_passphrase_is_bad_secret() {
        let v = create_vault("correct horse", KDF).unwrap();
        assert_eq!(
            v.header.unlock_with_passphrase("wrong").unwrap_err(),
            VaultError::BadSecret
        );
    }

    #[test]
    fn recovery_key_unlocks_same_key() {
        let v = create_vault("pw", KDF).unwrap();
        let typed = RecoveryKey::parse(&v.recovery_key.display()).unwrap();
        let k = v.header.unlock_with_recovery(&typed).unwrap();
        assert_eq!(k.as_bytes(), v.key.as_bytes());
    }

    #[test]
    fn change_passphrase_rewraps_only() {
        let v = create_vault("old", KDF).unwrap();
        let h2 = v
            .header
            .change_passphrase("old", "new", KdfParams::INSECURE_FOR_TESTS)
            .unwrap();
        assert_eq!(
            h2.unlock_with_passphrase("old").unwrap_err(),
            VaultError::BadSecret
        );
        assert_eq!(
            h2.unlock_with_passphrase("new").unwrap().as_bytes(),
            v.key.as_bytes()
        );
        // Recovery path and identity are unchanged.
        assert_eq!(h2.wrapped_by_recovery, v.header.wrapped_by_recovery);
        assert_eq!(h2.vault_id, v.header.vault_id);
        assert_ne!(h2.passphrase_salt, v.header.passphrase_salt);
    }

    #[test]
    fn change_passphrase_requires_old_passphrase() {
        let v = create_vault("old", KDF).unwrap();
        assert_eq!(
            v.header.change_passphrase("wrong", "new", KDF).unwrap_err(),
            VaultError::BadSecret
        );
    }

    #[test]
    fn the_recovery_key_sets_a_new_passphrase() {
        let v = create_vault("forgotten", KDF).unwrap();
        let h2 = v
            .header
            .reset_passphrase_with_recovery(&v.recovery_key, "new", KDF)
            .unwrap();
        assert_eq!(
            h2.unlock_with_passphrase("forgotten").unwrap_err(),
            VaultError::BadSecret
        );
        assert_eq!(
            h2.unlock_with_passphrase("new").unwrap().as_bytes(),
            v.key.as_bytes()
        );
        // The same Recovery Key still works, and the vault is the same.
        assert_eq!(
            h2.unlock_with_recovery(&v.recovery_key).unwrap().as_bytes(),
            v.key.as_bytes()
        );
        assert_eq!(h2.wrapped_by_recovery, v.header.wrapped_by_recovery);
        assert_eq!(h2.vault_id, v.header.vault_id);
    }

    #[test]
    fn a_wrong_recovery_key_sets_nothing() {
        let v = create_vault("pw", KDF).unwrap();
        let other = create_vault("pw", KDF).unwrap();
        assert_eq!(
            v.header
                .reset_passphrase_with_recovery(&other.recovery_key, "new", KDF)
                .unwrap_err(),
            VaultError::BadSecret
        );
        assert_eq!(
            v.header
                .reset_passphrase_with_recovery(&v.recovery_key, "", KDF)
                .unwrap_err(),
            VaultError::EmptyPassphrase
        );
    }

    #[test]
    fn change_passphrase_can_strengthen_kdf() {
        let v = create_vault("old", KDF).unwrap();
        let stronger = KdfParams::MIN_CREATE;
        let h2 = v.header.change_passphrase("old", "new", stronger).unwrap();
        assert_eq!(h2.passphrase_kdf, stronger);
        assert_eq!(h2.recovery_kdf, v.header.recovery_kdf);
        assert_eq!(h2.recovery_salt, v.header.recovery_salt);
        assert_eq!(
            h2.unlock_with_passphrase("new").unwrap().as_bytes(),
            v.key.as_bytes()
        );
        let typed = RecoveryKey::parse(&v.recovery_key.display()).unwrap();
        assert_eq!(
            h2.unlock_with_recovery(&typed).unwrap().as_bytes(),
            v.key.as_bytes()
        );
    }

    #[test]
    fn empty_passphrase_rejected() {
        assert_eq!(
            create_vault("", KDF).err().unwrap(),
            VaultError::EmptyPassphrase
        );
        let v = create_vault("old", KDF).unwrap();
        assert_eq!(
            v.header.change_passphrase("old", "", KDF).unwrap_err(),
            VaultError::EmptyPassphrase
        );
    }

    #[test]
    fn from_json_rejects_unknown_version() {
        let mut h = create_vault("pw", KDF).unwrap().header;
        assert_eq!(h.version, HEADER_VERSION);
        h.version = 2;
        assert_eq!(
            VaultHeader::from_json(&h.to_json()).unwrap_err(),
            VaultError::UnsupportedHeaderVersion(2)
        );
    }

    #[test]
    fn nfc_and_nfd_passphrases_are_equivalent() {
        let v = create_vault("caf\u{e9}", KDF).unwrap();
        let k = v.header.unlock_with_passphrase("cafe\u{301}").unwrap();
        assert_eq!(k.as_bytes(), v.key.as_bytes());
    }

    #[test]
    fn header_json_roundtrip() {
        let v = create_vault("pw", KDF).unwrap();
        let back = VaultHeader::from_json(&v.header.to_json()).unwrap();
        assert_eq!(back, v.header);
        assert_eq!(
            VaultHeader::from_json(b"{nope").unwrap_err(),
            VaultError::Malformed
        );
    }

    fn header_json_with_kdf(kdf: KdfParams) -> Vec<u8> {
        let mut h = create_vault("pw", KDF).unwrap().header;
        h.passphrase_kdf = kdf;
        h.to_json()
    }

    fn header_json_with_recovery_kdf(kdf: KdfParams) -> Vec<u8> {
        let mut h = create_vault("pw", KDF).unwrap().header;
        h.recovery_kdf = kdf;
        h.to_json()
    }

    #[test]
    fn from_json_rejects_out_of_range_kdf() {
        let huge = KdfParams {
            m_cost_kib: u32::MAX,
            ..KDF
        };
        assert_eq!(
            VaultHeader::from_json(&header_json_with_kdf(huge)).unwrap_err(),
            VaultError::Malformed
        );
        let t0 = KdfParams { t_cost: 0, ..KDF };
        assert_eq!(
            VaultHeader::from_json(&header_json_with_kdf(t0)).unwrap_err(),
            VaultError::Malformed
        );
        let p0 = KdfParams { p_cost: 0, ..KDF };
        assert_eq!(
            VaultHeader::from_json(&header_json_with_kdf(p0)).unwrap_err(),
            VaultError::Malformed
        );
        assert_eq!(
            VaultHeader::from_json(&header_json_with_recovery_kdf(huge)).unwrap_err(),
            VaultError::Malformed
        );
        let over_256_mib = KdfParams {
            m_cost_kib: 262_145,
            ..KDF
        };
        assert_eq!(
            VaultHeader::from_json(&header_json_with_kdf(over_256_mib)).unwrap_err(),
            VaultError::Malformed
        );
    }

    #[test]
    fn unlock_rejects_out_of_range_kdf_without_hashing() {
        let mut h = create_vault("pw", KDF).unwrap().header;
        h.passphrase_kdf = KdfParams {
            m_cost_kib: u32::MAX,
            t_cost: u32::MAX,
            p_cost: 1,
        };
        assert_eq!(
            h.unlock_with_passphrase("pw").unwrap_err(),
            VaultError::Malformed
        );
    }

    #[test]
    fn kdf_constants_validate() {
        assert!(KdfParams::DEFAULT.validate().is_ok());
        assert!(KdfParams::INSECURE_FOR_TESTS.validate().is_ok());
    }

    #[test]
    fn default_kdf_matches_spec() {
        assert_eq!(
            KdfParams::DEFAULT,
            KdfParams {
                m_cost_kib: 65536,
                t_cost: 3,
                p_cost: 1
            }
        );
    }
}

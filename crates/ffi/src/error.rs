use halo_core_store::{RepoError, StoreError};
use halo_core_vault::VaultError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ErrorKind {
    WrongPassphrase,
    RecoveryKeyTypo,
    RecoveryKeyFormat,
    WrongVaultKey,
    WeakPassphrase,
    WeakKdf,
    Locked,
    NotFound,
    InUse,
    Invalid,
    Storage,
    Corrupt,
    Unexpected,
}

/// The only error type that crosses into Swift. `message` is user-presentable.
#[derive(Debug, Clone, thiserror::Error, uniffi::Error)]
pub enum HaloError {
    #[error("{message}")]
    Failed {
        kind: ErrorKind,
        message: String,
        retryable: bool,
    },
}

impl HaloError {
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>, retryable: bool) -> Self {
        Self::Failed {
            kind,
            message: message.into(),
            retryable,
        }
    }

    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Failed { kind, .. } => *kind,
        }
    }

    pub(crate) fn invalid(message: &str) -> Self {
        Self::new(ErrorKind::Invalid, message, false)
    }

    #[allow(dead_code)] // first used in Task 5; remove this allow in Task 7
    pub(crate) fn not_found() -> Self {
        Self::new(ErrorKind::NotFound, "That item no longer exists.", false)
    }

    #[allow(dead_code)] // first used in Task 7; remove this allow in Task 7
    pub(crate) fn in_use(message: String) -> Self {
        Self::new(ErrorKind::InUse, message, false)
    }

    pub(crate) fn locked() -> Self {
        Self::new(ErrorKind::Locked, "The vault is locked.", false)
    }

    pub(crate) fn unexpected(message: &str) -> Self {
        Self::new(ErrorKind::Unexpected, message, true)
    }

    pub(crate) fn io(e: std::io::Error) -> Self {
        Self::new(
            ErrorKind::Storage,
            format!("Couldn't access Halo's data folder: {e}"),
            true,
        )
    }

    pub(crate) fn from_store(e: StoreError) -> Self {
        match e {
            StoreError::TooNew { .. } => Self::new(ErrorKind::Corrupt, e.to_string(), false),
            other => Self::new(ErrorKind::Storage, other.to_string(), true),
        }
    }

    pub(crate) fn from_vault(e: VaultError) -> Self {
        use ErrorKind as K;
        let (kind, message, retryable) = match e {
            VaultError::BadSecret => (
                K::WrongPassphrase,
                "That didn't unlock the vault. Check it and try again.",
                true,
            ),
            VaultError::RecoveryKeyTypo => (
                K::RecoveryKeyTypo,
                "That Recovery Key has a typo. Check each group and try again.",
                true,
            ),
            VaultError::BadRecoveryKeyFormat => (
                K::RecoveryKeyFormat,
                "That doesn't look like a Recovery Key.",
                true,
            ),
            VaultError::WrongVaultKey => (
                K::WrongVaultKey,
                "The saved key doesn't belong to this vault.",
                false,
            ),
            VaultError::EmptyPassphrase => (K::WeakPassphrase, "Enter a passphrase.", true),
            VaultError::WeakKdf => (K::WeakKdf, "Key derivation settings are too weak.", false),
            VaultError::Malformed
            | VaultError::Decrypt
            | VaultError::UnsupportedVersion(_)
            | VaultError::WrongKeyId { .. } => (
                K::Corrupt,
                "The vault data is damaged or from a newer version of Halo.",
                false,
            ),
            VaultError::Encrypt | VaultError::Kdf(_) => {
                (K::Unexpected, "Encryption failed unexpectedly.", true)
            }
        };
        Self::new(kind, message, retryable)
    }

    pub(crate) fn from_repo(e: RepoError) -> Self {
        match e {
            RepoError::WrongVaultKey => Self::from_vault(VaultError::WrongVaultKey),
            RepoError::Store(s) => Self::from_store(s),
            RepoError::Vault(v) => Self::from_vault(v),
            RepoError::Json(_) => {
                Self::new(ErrorKind::Corrupt, "A record couldn't be read.", false)
            }
        }
    }
}

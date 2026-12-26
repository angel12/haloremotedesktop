use halo_core_store::{RepoError, StoreError};
use halo_core_vault::VaultError;
use halo_proto_ssh::KeyError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ErrorKind {
    /// Malformed vault header at open; backup recovery is available.
    CorruptHeader,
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
    /// The computer has no address to connect to.
    NoAddress,
    InvalidKey,
    /// The key needs a passphrase, or the one given is wrong.
    WrongKeyPassphrase,
    UnsupportedKeyType,
    /// Replacement was attempted; restore a recovery snapshot before resuming sync.
    RestoreIncomplete,
    /// Server sign-in: the username, password or code is wrong.
    SignInFailed,
    /// Too many attempts (or wrong codes); `message` says how long to wait.
    Throttled,
    /// The server can't be reached (or its certificate isn't trusted).
    ServerUnreachable,
    /// The server refused this device's session: sign in again.
    SignedOut,
    /// The server is up but can't reach its LDAP / Active Directory server
    /// (at sign-in or enrolment). Retryable; the sign-in is not rejected.
    DirectoryUnavailable,
    /// The server needs a newer version of Halo.
    UpdateRequired,
    /// Another device set up the key pair first: unlock it with the passphrase.
    KeyPairExists,
    /// The account has no key pair yet: set one up.
    NoKeyPair,
    /// A member's key differs from the one this device pinned for them. The
    /// message names them. Blocking: remove them and add them again after
    /// checking their fingerprint.
    KeyChanged,
    /// The server's member list for a vault is older than, or differs from,
    /// what this device already verified (a rollback or a fork), or isn't
    /// validly signed. The vault stays closed until the server's log matches.
    MemberLogMismatch,
    /// The keys the server holds for this member don't match the commitments
    /// in the vault's signed member list. The vault does not open.
    KeysMismatch,
    /// The change would leave the vault without a Manager (removing, demoting
    /// or leaving as the only one). Make someone else a Manager first.
    LastManager,
    /// This member's role doesn't allow that (the server or the vault's
    /// access rules refused it).
    NotAllowed,
    /// The server has no Recovery Key yet: a Recovery admin sets it up first.
    RecoveryNotSetUp,
    /// Only a Recovery admin may do that.
    NotRecoveryAdmin,
    /// This account already has an open recovery request.
    RecoveryRequestPending,
    /// An administrator reset this account's keys: set up a new key pair.
    KeysReset,
    /// The server's Recovery Key differs from the one this device pinned.
    /// Blocking until the person has checked the new fingerprint.
    RecoveryKeyChanged,
    /// A vault's escrow doesn't match what this device expects (the sealed
    /// keys don't open, or don't belong to this vault).
    EscrowMismatch,
    /// The server's break-glass record for a vault doesn't match the
    /// Recovery Key's commitments.
    BreakGlassMismatch,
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

/// What follows the username in a [`HaloError::key_changed`] message.
const KEY_CHANGED_TAIL: &str =
    "'s key changed. Remove them and add them again after checking with them.";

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

    pub(crate) fn not_found() -> Self {
        Self::new(ErrorKind::NotFound, "That item no longer exists.", false)
    }

    /// A pinned key changed. The username is in the message.
    pub(crate) fn key_changed(username: &str) -> Self {
        Self::new(
            ErrorKind::KeyChanged,
            format!("{username}{KEY_CHANGED_TAIL}"),
            false,
        )
    }

    /// The username a [`Self::key_changed`] error names.
    pub(crate) fn key_changed_username(&self) -> Option<String> {
        match self {
            Self::Failed {
                kind: ErrorKind::KeyChanged,
                message,
                ..
            } => message.strip_suffix(KEY_CHANGED_TAIL).map(str::to_owned),
            Self::Failed { .. } => None,
        }
    }

    pub(crate) fn log_mismatch() -> Self {
        Self::new(
            ErrorKind::MemberLogMismatch,
            "This server's member list for this vault doesn't match what this device saw before.",
            false,
        )
    }

    pub(crate) fn keys_mismatch() -> Self {
        Self::new(
            ErrorKind::KeysMismatch,
            "This vault's keys don't match its signed member list.",
            false,
        )
    }

    pub(crate) fn last_manager() -> Self {
        Self::new(
            ErrorKind::LastManager,
            "A vault needs at least one Manager. Make someone else a Manager first.",
            false,
        )
    }

    pub(crate) fn not_allowed(message: &str) -> Self {
        Self::new(ErrorKind::NotAllowed, message, false)
    }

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
            StoreError::NotABackup => Self::invalid("That file isn't a Halo backup."),
            StoreError::InvalidStamp(_) => Self::new(ErrorKind::Unexpected, e.to_string(), false),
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
            VaultError::RecordTypeTooLong => (K::Invalid, "Record type is too long.", false),
            VaultError::Malformed
            | VaultError::Decrypt
            | VaultError::UnsupportedVersion(_)
            | VaultError::UnsupportedHeaderVersion(_)
            | VaultError::CredentialKeyUnavailable(_)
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

    pub(crate) fn from_key(e: KeyError) -> Self {
        match e {
            KeyError::Invalid => Self::new(
                ErrorKind::InvalidKey,
                "That isn't a private key Halo can read.",
                false,
            ),
            KeyError::NeedsPassphrase => Self::new(
                ErrorKind::WrongKeyPassphrase,
                "This key is encrypted. Enter its passphrase.",
                true,
            ),
            KeyError::WrongPassphrase => Self::new(
                ErrorKind::WrongKeyPassphrase,
                "That passphrase doesn't unlock the key.",
                true,
            ),
            KeyError::Unsupported(kind) => Self::new(
                ErrorKind::UnsupportedKeyType,
                format!("Halo doesn't support {kind} keys yet."),
                false,
            ),
        }
    }

    pub(crate) fn from_repo(e: RepoError) -> Self {
        match e {
            RepoError::Clock(_) => Self::unexpected("The vault clock is exhausted."),
            RepoError::WrongVaultKey => Self::from_vault(VaultError::WrongVaultKey),
            RepoError::Store(s) => Self::from_store(s),
            RepoError::Vault(v) => Self::from_vault(v),
            RepoError::Json(_) => {
                Self::new(ErrorKind::Corrupt, "A record couldn't be read.", false)
            }
            RepoError::NeedsAllCredentials => {
                Self::not_allowed("Your access to this vault doesn't let you create credentials.")
            }
            RepoError::NoPersonalKey => Self::not_allowed(
                "Your personal key for this vault isn't available on this device.",
            ),
            RepoError::NewerSchema(_) => Self::new(
                ErrorKind::UpdateRequired,
                "Update Halo before editing this record.",
                false,
            ),
            RepoError::Unresealable(_) => Self::unexpected("A record couldn't be re-encrypted."),
        }
    }
}

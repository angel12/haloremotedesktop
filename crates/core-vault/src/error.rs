#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VaultError {
    #[error("encryption failed")]
    Encrypt,
    #[error("decryption failed (wrong key or tampered data)")]
    Decrypt,
    #[error("unsupported envelope version {0}")]
    UnsupportedVersion(u8),
    #[error("unsupported vault header version {0}")]
    UnsupportedHeaderVersion(u32),
    #[error("envelope uses key {found}, expected {expected}")]
    WrongKeyId { found: u32, expected: u32 },
    #[error("malformed data")]
    Malformed,
    #[error("record type exceeds 65535 UTF-8 bytes")]
    RecordTypeTooLong,
    #[error("wrong passphrase or recovery key")]
    BadSecret,
    #[error("invalid recovery key format")]
    BadRecoveryKeyFormat,
    #[error("the recovery key has a typo")]
    RecoveryKeyTypo,
    #[error("passphrase must not be empty")]
    EmptyPassphrase,
    #[error("key derivation settings are weaker than the minimum for a new passphrase")]
    WeakKdf,
    #[error("this key does not belong to this vault")]
    WrongVaultKey,
    #[error("credential key {0} is not available to this device")]
    CredentialKeyUnavailable(u32),
    #[error("key derivation failed: {0}")]
    Kdf(String),
}

#![forbid(unsafe_code)]

mod commitment;
mod credential_key;
mod envelope;
mod error;
mod fingerprint;
mod header;
mod key;
mod printable;
mod recovery;
mod recovery_seed;
mod sealed;
mod user_keys;

pub use commitment::{commit_cak, commit_credential_key, commit_vault_key};
pub use credential_key::{
    derive_cak, unwrap_credential_key, wrap_credential_key, CAK_DERIVED_KEY_ID,
};
pub use envelope::{open, seal, Envelope, RecordAad, ENVELOPE_VERSION};
pub use error::VaultError;
pub use fingerprint::{fingerprint, Fingerprint};
pub use header::{
    create_vault, create_vault_with_id, KdfParams, NewVault, VaultHeader, HEADER_VERSION,
};
pub use key::VaultKey;
pub use recovery::RecoveryKey;
pub use recovery_seed::{RecoverySeed, RECOVERY_SEED_LEN};
pub use sealed::{
    open_cak, open_credential_key, open_escrow_cak, open_escrow_vault_key, open_recovery_seed,
    open_sealed, open_vault_key, seal_cak, seal_credential_key, seal_escrow_cak,
    seal_escrow_vault_key, seal_recovery_seed, seal_to, seal_vault_key, PURPOSE_CAK,
    PURPOSE_CREDENTIAL_KEY, PURPOSE_RECOVERY_CAK, PURPOSE_RECOVERY_SEED,
    PURPOSE_RECOVERY_VAULT_KEY, PURPOSE_VAULT_KEY, SEALED_VERSION,
};
pub use user_keys::{
    create_user_keys, NewUserKeys, UserKeyPair, UserPublicKeys, USER_PRIVATE_KEY_LEN,
};

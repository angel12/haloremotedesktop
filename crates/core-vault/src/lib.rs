#![forbid(unsafe_code)]

mod credential_key;
mod envelope;
mod error;
mod header;
mod key;
mod recovery;
mod sealed;
mod user_keys;

pub use credential_key::{
    derive_cak, unwrap_credential_key, wrap_credential_key, CAK_DERIVED_KEY_ID,
};
pub use envelope::{open, seal, Envelope, RecordAad, ENVELOPE_VERSION};
pub use error::VaultError;
pub use header::{
    create_vault, create_vault_with_id, KdfParams, NewVault, VaultHeader, HEADER_VERSION,
};
pub use key::VaultKey;
pub use recovery::RecoveryKey;
pub use sealed::{
    open_sealed, open_vault_key, seal_to, seal_vault_key, PURPOSE_VAULT_KEY, SEALED_VERSION,
};
pub use user_keys::{
    create_user_keys, NewUserKeys, UserKeyPair, UserPublicKeys, USER_PRIVATE_KEY_LEN,
};

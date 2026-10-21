#![forbid(unsafe_code)]

mod envelope;
mod error;
mod header;
mod key;
mod recovery;

pub use envelope::{open, seal, Envelope, RecordAad, ENVELOPE_VERSION};
pub use error::VaultError;
pub use header::{create_vault, KdfParams, NewVault, VaultHeader, HEADER_VERSION};
pub use key::VaultKey;
pub use recovery::RecoveryKey;

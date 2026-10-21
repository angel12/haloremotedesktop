#![forbid(unsafe_code)]

mod envelope;
mod error;
mod key;

pub use envelope::{open, seal, Envelope, RecordAad, ENVELOPE_VERSION};
pub use error::VaultError;
pub use key::VaultKey;

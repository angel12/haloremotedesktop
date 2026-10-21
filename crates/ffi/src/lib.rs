//! UniFFI bindings for the Halo core.
//!
//! No `#![forbid(unsafe_code)]` here: `setup_scaffolding!` generates the
//! `extern "C"` glue the Swift bindings call.

uniffi::setup_scaffolding!();

mod error;
mod halo_core;
mod tree;

pub use error::{ErrorKind, HaloError};
pub use halo_core::{
    ChangeSet, CoreListener, CoreStatus, HaloCore, KeyHandoff, NewVaultInfo, VaultState,
};
pub use tree::{EndpointRow, NodeKindTag, NodeRow, Position, ProtocolTag, SearchHit};

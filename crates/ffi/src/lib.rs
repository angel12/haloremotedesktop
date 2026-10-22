//! UniFFI bindings for the Halo core.
//!
//! No `#![forbid(unsafe_code)]` here: `setup_scaffolding!` generates the
//! `extern "C"` glue the Swift bindings call.

uniffi::setup_scaffolding!();

mod credentials;
mod error;
mod halo_core;
mod inspector;
mod keys;
mod session;
mod tree;

pub use credentials::{CredKindTag, CredentialInput, CredentialRow, CredentialUpdate, SecretInput};
pub use error::{ErrorKind, HaloError};
pub use halo_core::{
    ChangeSet, CoreListener, CoreStatus, HaloCore, KeyHandoff, NewVaultInfo, VaultState,
};
pub use inspector::{
    ChoiceOption, CredChoice, FieldInput, FieldKind, FieldModel, FieldValue, InspectorLink,
    InspectorModel, InspectorSection, OriginModel, Target,
};
pub use keys::SshPublicKeyInfo;
pub use session::{
    CloseReason, CredentialAnswer, CredentialPromptKind, KbdQuestion, NetworkKind, PromptReason,
    SessionEvent, SessionState, SshSession, TrustKind,
};
pub use tree::{EndpointRow, NodeKindTag, NodeRow, Position, ProtocolTag, SearchHit};

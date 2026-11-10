#![forbid(unsafe_code)]

pub mod credential;
pub mod inherit;
pub mod node;
pub mod pin;
pub mod protocol;
pub mod resolve;
pub mod secret;
pub mod settings;
pub mod sort_key;
pub mod tree;
pub mod trust;

/// The highest record schema this build reads. 1: the bare record JSON.
/// 2: `{"r": record, "c": clocks}` (iCloud sync). 3: a computer holding a
/// Proxmox endpoint, which older apps can't decode. 4: an API token credential.
/// 5: a computer holding a GL.iNet / PiKVM endpoint, or a folder with non-default
/// PiKVM defaults. 6: a credential sealed under its own Credential Key. All six are read.
/// Rows above this are kept untouched, never opened.
pub const SCHEMA_VERSION: u32 = 6;

/// The schema of every row that needs nothing newer than the sync format.
pub const BASE_SCHEMA_VERSION: u32 = 2;

/// The schema of a computer with a Proxmox endpoint: an app that stops at
/// [`BASE_SCHEMA_VERSION`] leaves such a row alone instead of quarantining it.
pub const PROXMOX_SCHEMA_VERSION: u32 = 3;

/// API token credentials must be skipped by readers that only know passwords and keys.
pub const API_TOKEN_SCHEMA_VERSION: u32 = 4;

/// The schema of a computer with a GL.iNet / PiKVM endpoint, and of a folder
/// whose PiKVM defaults are set.
pub const PIKVM_SCHEMA_VERSION: u32 = 5;

/// The schema of a credential sealed under its own Credential Key (wrapped by the
/// Credentials-All Key). Older apps leave such a row alone.
pub const CREDENTIAL_KEYED_SCHEMA_VERSION: u32 = 6;

/// The schema of the vault settings record. Stamped at the newest schema on
/// purpose: an app that doesn't know the `vault_settings` type would drop a
/// schema-2 row of an unknown type from its inbox, but keeps a row whose
/// schema is above its own `SCHEMA_VERSION` untouched.
pub const VAULT_SETTINGS_SCHEMA_VERSION: u32 = 6;

pub use credential::{Credential, CredentialSecret, OverlayEntry};
pub use inherit::{CredRef, Inheritable, Origin, Resolved};
pub use node::{node_schema, Endpoint, Folder, Host, Node, NodeKind};
pub use pin::pin_inherited;
pub use protocol::*;
pub use resolve::*;
pub use secret::SecretText;
pub use settings::VaultSettings;
pub use sort_key::{key_between, SortKeyError};
pub use tree::{Tree, TreeError};
pub use trust::{InsecureAck, InsecureKind, KnownHost, PinnedCert};

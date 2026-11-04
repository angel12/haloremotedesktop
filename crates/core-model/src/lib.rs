#![forbid(unsafe_code)]

pub mod credential;
pub mod inherit;
pub mod node;
pub mod protocol;
pub mod resolve;
pub mod secret;
pub mod sort_key;
pub mod tree;
pub mod trust;

/// The highest record schema this build reads. 1: the bare record JSON.
/// 2: `{"r": record, "c": clocks}` (iCloud sync). 3: a computer holding a
/// Proxmox endpoint, which older apps can't decode. All three are read.
/// Rows above this are kept untouched, never opened.
pub const SCHEMA_VERSION: u32 = 3;

/// The schema of every row that needs nothing newer than the sync format.
pub const BASE_SCHEMA_VERSION: u32 = 2;

/// The schema of a computer with a Proxmox endpoint: an app that stops at
/// [`BASE_SCHEMA_VERSION`] leaves such a row alone instead of quarantining it.
pub const PROXMOX_SCHEMA_VERSION: u32 = 3;

pub use credential::{Credential, CredentialSecret};
pub use inherit::{CredRef, Inheritable, Origin, Resolved};
pub use node::{node_schema, Endpoint, Folder, Host, Node, NodeKind};
pub use protocol::*;
pub use resolve::*;
pub use secret::SecretText;
pub use sort_key::{key_between, SortKeyError};
pub use tree::{Tree, TreeError};
pub use trust::{InsecureAck, InsecureKind, KnownHost, PinnedCert};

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

/// Version of the record payloads this build writes. 1: the bare record JSON.
/// 2: `{"r": record, "c": clocks}` (iCloud sync). Both are read.
pub const SCHEMA_VERSION: u32 = 2;

pub use credential::{Credential, CredentialSecret};
pub use inherit::{CredRef, Inheritable, Origin, Resolved};
pub use node::{Endpoint, Folder, Host, Node, NodeKind};
pub use protocol::*;
pub use resolve::*;
pub use secret::SecretText;
pub use sort_key::{key_between, SortKeyError};
pub use tree::{Tree, TreeError};
pub use trust::{InsecureAck, InsecureKind, KnownHost, PinnedCert};

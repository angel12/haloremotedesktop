//! Directory client for the Halo server (slice 4): LDAP and Active Directory
//! settings, filter and DN helpers, TLS-checked connections, and the user and
//! group lookups sign-in and sync need.
//!
//! TLS uses rustls with the ring provider through a rustls `ClientConfig` built
//! here (system roots plus an optional custom CA, or the custom CA alone); the
//! host name is always verified. An empty password is never sent: it would be
//! an anonymous bind, which "succeeds".
//!
//! Disabled accounts are found with the configured `disabled_filter` (one
//! extra search per batch of users), which works for every preset.
#![forbid(unsafe_code)]

mod directory;
mod settings;
mod test_connection;
mod text;

pub use directory::{BindOutcome, Directory, DirectoryError, DirectoryGroup, DirectoryUser};
pub use settings::{LdapSettings, Preset, Provisioning, SettingsError};
pub use test_connection::{
    test_connection, CertSummary, StepStatus, TestReport, TestStep, TestUserResult,
};
pub use text::{
    directory_id_filter, directory_id_from, dn_eq, escape_filter_bytes, escape_filter_value,
    normalize_dn,
};

//! TEST-ONLY in-process LDAP / Active Directory server for Halo's tests
//! (slice 4 spec §9.1). Never shipped.
//!
//! A [`Directory`] is the live, mutable directory a test controls (users,
//! groups, passwords, disabled flags); an [`LdapTestServer`] serves it over
//! plain LDAP, LDAPS or LDAP with required StartTLS on `127.0.0.1`; [`TestCa`]
//! issues the certificates. Two [`Profile`]s: Active Directory
//! (`sAMAccountName`, 16-byte `objectGUID`, `userAccountControl`, `memberOf`)
//! and a generic one (`uid`, `entryUUID`, `groupOfNames`).
//!
//! The server answers what it understands and refuses the rest with
//! `unwillingToPerform` (53): it never gives a silent wrong answer to a filter
//! it does not support.
//!
//! `ldap3_proto` 0.9 decodes filter values as UTF-8 strings, which cannot
//! carry a binary `objectGUID`. The server's codec re-reads each request's
//! equality values and keeps non-UTF-8 ones byte-exact, so clients may send
//! GUIDs in the usual `\xx` escaped form.

#![forbid(unsafe_code)]

mod codec;
mod directory;
mod filter;
mod server;
mod tls;

pub use directory::{DirUser, Directory, Profile, SEED_PASSWORD, SERVICE_PASSWORD};
pub use server::LdapTestServer;
pub use tls::TestCa;

/// The rustls this crate's TLS types come from.
pub use tokio_rustls::rustls;

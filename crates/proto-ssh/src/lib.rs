//! SSH client for Halo: connect, host-key check, sign-in, PTY shell, and key files.
#![forbid(unsafe_code)]

pub mod keys;

pub use keys::{
    fingerprint, generate_ed25519, key_type, parse_private_key, public_key_of, public_line,
    KeyError,
};
pub use russh::keys::{PrivateKey, PublicKey};

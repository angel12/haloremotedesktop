//! SSH client for Halo: connect, host-key check, sign-in, PTY shell, and key files.
#![forbid(unsafe_code)]

mod auth;
mod client;
mod error;
pub mod keys;
mod read_ahead;
mod shell;

pub use auth::{
    authenticate, AuthOutcome, NoPrompts, PromptReason, Prompter, SavedCredential, SavedSecret,
    Secret, Typed,
};
pub use client::{
    connect, BoxFuture, ConnectParams, Connection, HostKeyCheck, HostKeyInfo, KbdPrompt, KbdStep,
};
pub use error::SshError;
pub use keys::{
    fingerprint, generate_ed25519, key_type, parse_private_key, public_key_of, public_line,
    KeyError,
};
pub use russh::keys::{PrivateKey, PublicKey};
pub use shell::{ShellEvent, ShellReader, ShellWriter};

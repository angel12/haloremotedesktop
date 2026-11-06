//! GL.iNet / PiKVM client pieces for Halo: the sign-in token and the binary
//! and JSON messages kvmd's control and media WebSockets carry.
//!
//! The formats here are the ones the GL.iNet Comet's kvmd 4.82 web UI uses on
//! the wire. The codec modules turn bytes or text into values, or the reverse;
//! [`api`], [`socket`] and [`tls`] carry them over our own TLS connection.
#![forbid(unsafe_code)]

pub mod api;
#[cfg(feature = "capture")]
pub mod capture;
pub mod control;
mod error;
pub mod input;
pub mod media;
pub mod socket;
pub mod tls;
mod token;

pub use api::Kvm;
pub use error::PiKvmError;
pub use token::{from_set_cookie, AuthToken};

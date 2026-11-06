//! GL.iNet / PiKVM client pieces for Halo: the sign-in token and the binary
//! and JSON messages kvmd's control and media WebSockets carry.
//!
//! The formats here are the ones the GL.iNet Comet's kvmd 4.82 web UI uses on
//! the wire. No networking happens in this crate yet: every function turns
//! bytes or text into values, or the reverse.
#![forbid(unsafe_code)]

pub mod control;
mod error;
pub mod input;
pub mod media;
mod token;

pub use error::PiKvmError;
pub use token::{from_set_cookie, AuthToken};

//! RFB (VNC) client for Halo, including Apple Screen Sharing's ARD sign-in.
#![forbid(unsafe_code)]

pub mod auth;
pub mod client;
pub mod decode;
mod error;
pub mod input;
pub mod messages;
mod pixels;

pub use client::{connect, Authed, ConnectParams, Handshake, VncEvent, VncReader, VncWriter};
pub use error::VncError;

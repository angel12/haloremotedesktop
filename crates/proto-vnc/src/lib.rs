//! RFB (VNC) client for Halo, including Apple Screen Sharing's ARD sign-in.
#![forbid(unsafe_code)]

mod adaptive;
pub mod apple;
pub mod auth;
pub mod client;
pub mod decode;
mod error;
pub mod input;
pub mod messages;
mod pixels;

pub use client::{
    connect, connect_stream, AppleFeatures, AppleQuality, Authed, ConnectParams, Handshake,
    VncEvent, VncReader, VncStream, VncWriter,
};
pub use error::VncError;

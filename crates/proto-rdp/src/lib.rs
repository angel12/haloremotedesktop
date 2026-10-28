//! RDP for Halo, on IronRDP's library crates: TLS with certificate pinning,
//! NLA sign-in, and a session that decodes into a shared framebuffer.
#![forbid(unsafe_code)]

pub mod cert;
pub mod connect;
pub mod display;
pub mod error;
pub mod input;
pub mod layout;
pub mod tls;

pub use cert::CertInfo;
pub use connect::{connect, Audio, ConnectParams, Connected, Handshake, RdpCredential};
pub use error::RdpError;

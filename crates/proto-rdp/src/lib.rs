//! RDP for Halo, on IronRDP's library crates: TLS with certificate pinning,
//! NLA sign-in, and a session that decodes into a shared framebuffer.
#![forbid(unsafe_code)]

pub mod capture;
pub mod cert;
pub mod clipboard;
pub mod connect;
pub mod display;
pub mod error;
pub mod input;
pub mod layout;
pub mod session;
pub mod sound;
pub mod tls;

pub use cert::CertInfo;
pub use connect::{connect, Audio, ConnectParams, Connected, Handshake, RdpCredential};
pub use error::RdpError;
pub use session::{RdpEvent, RdpReader, RdpWriter, ReconnectCookie};
pub use sound::{AudioChunk, AudioQueue};

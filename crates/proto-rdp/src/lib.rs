//! RDP for Halo, on IronRDP's library crates: TLS with certificate pinning,
//! NLA sign-in, and a session that decodes into a shared framebuffer.
#![forbid(unsafe_code)]

pub mod capture;
pub mod clipboard;
pub mod connect;
pub mod display;
pub mod error;
pub mod input;
pub mod layout;
pub mod rail;
pub mod rdpfile;
pub mod session;
pub mod sound;
pub mod windows;

pub use connect::{
    connect, Audio, ConnectParams, Connected, Handshake, RdpCredential, Redirect, RedirectTicket,
    SignedIn,
};
pub use error::RdpError;
pub use halo_tls::CertInfo;
pub use session::{RdpEvent, RdpReader, RdpWriter, ReconnectCookie};
pub use sound::{AudioChunk, AudioQueue};

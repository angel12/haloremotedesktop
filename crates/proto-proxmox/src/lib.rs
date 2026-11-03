//! Proxmox VE client pieces for Halo: the API token, the replies Proxmox sends,
//! and the WebSocket that carries a guest's VNC console.
#![forbid(unsafe_code)]

pub mod api;
#[cfg(feature = "capture")]
pub mod capture;
mod error;
pub mod model;
pub mod tls;
mod token;
pub mod ws;

pub use api::Api;
pub use error::ProxmoxError;
pub use token::ApiToken;

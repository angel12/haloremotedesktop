//! Proxmox VE client pieces for Halo: the API token, the replies Proxmox sends,
//! and the WebSocket that carries a guest's VNC console.
#![forbid(unsafe_code)]

mod error;
pub mod model;
mod token;
pub mod ws;

pub use error::ProxmoxError;
pub use token::ApiToken;

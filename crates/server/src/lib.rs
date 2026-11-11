//! The Halo vault server (`halo-server`): `/api/v1`, SQLite storage and
//! migrations, token issuing, the WebSocket hub, backups and the CLI.
//!
//! The web admin ([`web`]) is mounted next to the API with [`app_with`].
#![forbid(unsafe_code)]

pub mod access;
pub mod admin;
pub mod api;
pub mod audit;
pub mod backup;
pub mod cli;
pub mod clock;
pub mod config;
pub mod db;
pub mod directory_check;
pub mod directory_sync;
mod error;
pub mod hub;
pub mod recovery;
pub mod rules;
pub mod serve;
pub mod signin;
pub mod state;
pub mod store;
#[cfg(feature = "test-support")]
pub mod testing;
pub mod tls;
pub mod web;

pub use api::{app, app_with};
pub use clock::{Clock, ManualClock, SystemClock};
pub use config::{Config, DataDir};
pub use db::Db;
pub use error::{ConfigError, StoreError};
pub use state::{AppState, ServerParts};

/// The server's version, as `halo-server version` prints it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

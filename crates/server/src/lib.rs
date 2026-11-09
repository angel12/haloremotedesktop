//! The Halo vault server (`halo-server`): `/api/v1`, SQLite storage and
//! migrations, token issuing, the WebSocket hub, backups and the CLI.
//!
//! The web admin (plan S2) builds on the store and service functions here.
#![forbid(unsafe_code)]

pub mod clock;
pub mod config;
pub mod db;
mod error;
pub mod store;

pub use clock::{Clock, ManualClock, SystemClock};
pub use config::{Config, DataDir};
pub use db::Db;
pub use error::{ConfigError, StoreError};

/// The server's version, as `halo-server version` prints it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

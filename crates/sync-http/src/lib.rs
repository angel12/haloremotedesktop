//! The app's client for a Halo server (spec 2026-11-08 §2.1, §5.2): typed
//! calls to `/api/v1`, one session per server with single-flight token
//! refresh, and the sync loops that drive the existing sync engine for
//! server vaults. Linked into `halo-ffi`; no Swift networking is involved.
#![forbid(unsafe_code)]

mod api;
mod auth;
mod error;
mod transport;
mod url;

pub use api::{ApiClient, REQUEST_TIMEOUT};
pub use auth::{RefreshTiming, Session, TokenSink};
pub use error::ClientError;
pub use url::{ServerUrl, UrlError};

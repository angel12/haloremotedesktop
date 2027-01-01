//! The app's client for a Halo server (spec 2026-11-08 §2.1, §5.2): typed
//! calls to `/api/v1`, one session per server with single-flight token
//! refresh, and the sync loops that drive the existing sync engine for
//! server vaults. Linked into `halo-ffi`; no Swift networking is involved.
#![forbid(unsafe_code)]

mod api;
mod auth;
mod driver;
mod engine;
mod error;
mod loops;
mod transport;
mod url;

pub use api::{ApiClient, SignInAnswer, REQUEST_TIMEOUT};
pub use auth::{AccountFlags, RefreshTiming, Session, TokenSink};
pub use driver::{ServerSync, SyncObserver, SyncState, Timing, VaultEvent};
pub use engine::{
    seq_to_version, version_to_seq, Engine, EngineError, Incoming, Outgoing, ServerState,
};
pub use error::ClientError;
pub use loops::{
    pull, push, validate_results as validate_push_results, PullReport, PushReport, SyncError,
};
pub use url::{ServerUrl, UrlError};

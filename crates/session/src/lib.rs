//! Halo's session layer: one task per open connection, a pulled event stream
//! for the UI, prompts, reconnects. Protocol-agnostic behind [`Driver`].
#![forbid(unsafe_code)]

mod driver;
mod events;
mod machine;
mod manager;
mod prompts;
mod queue;

pub use driver::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
pub use events::{
    CloseReason, CredentialAnswer, CredentialPromptKind, KbdQuestion, NetworkKind, PromptReason,
    SessionEvent, SessionState, TermSize, TrustKind,
};
pub use machine::{BACKOFF_SECS, GIVE_UP_AFTER};
pub use manager::{SessionHandle, SessionManager};
pub use prompts::{CredentialRequest, Prompts, TrustRequest};
pub use queue::{EventQueue, MAX_BACKLOG, OUTPUT_CHUNK};

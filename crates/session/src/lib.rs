//! Halo's session layer: one task per open connection, a pulled event stream
//! for the UI, prompts, reconnects. Protocol-agnostic behind `Driver`.
#![forbid(unsafe_code)]

mod events;
mod prompts;
mod queue;

pub use events::{
    CloseReason, CredentialAnswer, CredentialPromptKind, KbdQuestion, NetworkKind, PromptReason,
    SessionEvent, SessionState, TermSize, TrustKind,
};
pub use prompts::{CredentialRequest, Prompts, TrustRequest};
pub use queue::{EventQueue, MAX_BACKLOG, OUTPUT_CHUNK};

//! Sync logic with no I/O: hybrid logical clocks, per-field stamping and
//! merging of record payloads, and breaking parent loops (spec §2).
#![forbid(unsafe_code)]

mod clocks;
mod cycles;
mod hlc;
mod merge;

pub use clocks::{
    stamp, wipe, Clocks, Payload, Rules, CREDENTIAL_RULES, NODE_RULES, SETTINGS_RULES, TRUST_RULES,
};
pub use cycles::cycle_breaks;
pub use hlc::{Clock, ClockExhausted, Hlc};
pub use merge::merge;

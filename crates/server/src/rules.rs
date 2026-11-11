//! Group rules and pending grants (spec §5). Task 6 of the LDAP plan fills
//! this in; until then only the hook the directory sync calls exists.

use rusqlite::Connection;

use crate::StoreError;

/// What [`recompute_all`] changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncRulesEffect {
    /// Pending grants outstanding across all vaults afterwards.
    pub pending: u32,
    /// Rule-managed members cut off (§5.5).
    pub removed: u32,
}

/// Recomputes pending grants and rule-managed removals for every vault
/// with rules. Called by the directory sync inside its write transaction,
/// after every user was applied. A stub for now: does nothing.
pub fn recompute_all(_conn: &Connection, _now: i64) -> Result<SyncRulesEffect, StoreError> {
    Ok(SyncRulesEffect::default())
}

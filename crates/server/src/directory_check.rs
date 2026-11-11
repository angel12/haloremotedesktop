//! Checking one directory user against the directory (spec §4.1, §4.2):
//! shared by sign-in, the refresh re-check and the sync task.
//!
//! [`apply_found`] is the one place that turns what the directory said
//! into database changes inside a caller's write transaction, including
//! revoking devices and ending admin sessions when the account was just
//! disabled; the caller tells the streams ([`AppState::user_signed_out`])
//! after the commit. [`check_user`] does a whole check: the directory
//! lookup (no transaction held), then [`apply_found`] in one write
//! transaction, then the sign-outs.

use halo_server_api::SignOutReason;
use halo_server_ldap::{DirectoryError, DirectoryUser, LdapSettings};
use rusqlite::{Connection, TransactionBehavior};
use uuid::Uuid;

use crate::store::{self, CheckEffect, DirectoryCheck, FoundEntry};
use crate::{AppState, StoreError};

/// Why a check couldn't be made.
#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    /// The directory couldn't answer; nothing was changed.
    #[error(transparent)]
    Directory(#[from] DirectoryError),
    /// The LDAP source is off.
    #[error("the directory is not enabled")]
    NoDirectory,
    /// The user is missing or not a directory account.
    #[error("not a directory user")]
    NotDirectoryUser,
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// In the required group, or none is required.
pub fn in_required_group(found: &DirectoryUser, settings: &LdapSettings) -> bool {
    settings
        .required_group
        .as_deref()
        .is_none_or(|group| found.in_group(group))
}

/// Whether the user may have an enabled Halo account: not disabled in the
/// directory and in the required group (if one is set).
pub fn is_allowed(found: &DirectoryUser, settings: &LdapSettings) -> bool {
    !found.disabled && in_required_group(found, settings)
}

fn entry_for(found: &DirectoryUser, settings: &LdapSettings) -> FoundEntry {
    FoundEntry {
        dn: found.dn.clone(),
        username: found.username.clone(),
        disabled: found.disabled,
        groups: found.groups.clone(),
        allowed: is_allowed(found, settings),
        admin: settings
            .admin_group
            .as_deref()
            .map(|group| found.in_group(group)),
    }
}

/// Applies the directory's answer for `user_id` (`None` = not found) in the
/// caller's transaction: state, group cache, admin flag, and when the
/// account was just disabled its devices are revoked and its admin sessions
/// ended. Returns the effect; if `disabled_now` the caller must call
/// `state.user_signed_out(user_id, SignOutReason::Disabled)` after commit.
pub fn apply_found(
    conn: &Connection,
    user_id: Uuid,
    found: Option<&DirectoryUser>,
    settings: &LdapSettings,
    now: i64,
) -> Result<CheckEffect, StoreError> {
    let effect = store::apply_directory_check(
        conn,
        user_id,
        &DirectoryCheck {
            found: found.map(|f| entry_for(f, settings)),
        },
        now,
    )?;
    if effect.kept_last_admin {
        tracing::warn!(user = %user_id, "directory change skipped: last enabled admin");
    }
    if effect.disabled_now {
        store::revoke_user_devices(conn, user_id, now)?;
        store::delete_admin_sessions_for(conn, user_id)?;
    }
    Ok(effect)
}

/// Looks the user up in the directory by id (with their groups) and applies
/// the result. The lookup runs outside any transaction; any directory error
/// leaves everything untouched.
pub async fn check_user(state: &AppState, user_id: Uuid) -> Result<CheckEffect, CheckError> {
    let directory = state.directory().ok_or(CheckError::NoDirectory)?;
    let link = state
        .db()
        .run(move |conn| store::directory_link(conn, user_id))
        .await?
        .ok_or(CheckError::NotDirectoryUser)?;
    let mut found = directory
        .find_by_ids(std::slice::from_ref(&link.directory_id))
        .await?;
    let found = found.remove(&link.directory_id);
    let settings = directory.settings().clone();
    let now = state.now();
    // The answer may be a little stale by now (another check or an admin may
    // have changed the user meanwhile). That heals itself: the next check
    // overwrites it, and the refresh decision re-reads `disabled` itself.
    let effect = state
        .db()
        .run(move |conn| -> Result<_, StoreError> {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let groups_before = store::user_groups(&tx, user_id)?;
            let effect = apply_found(&tx, user_id, found.as_ref(), &settings, now)?;
            // Pending grants and cut-offs follow a change of groups or of
            // whether the account is enabled; otherwise nothing moved.
            let moved = effect.disabled_now
                || effect.enabled_now
                || groups_before != store::user_groups(&tx, user_id)?;
            let rules = if moved {
                crate::rules::recompute_all(&tx, now)?
            } else {
                crate::rules::SyncRulesEffect::default()
            };
            tx.commit()?;
            Ok((effect, rules))
        })
        .await?;
    let (effect, rules) = effect;
    rules.announce(state);
    if effect.disabled_now {
        state.user_signed_out(user_id, SignOutReason::Disabled);
    }
    Ok(effect)
}

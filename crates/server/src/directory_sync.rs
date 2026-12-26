//! The directory sync task (spec §4.4): re-checks every directory user
//! against the directory, all or nothing.
//!
//! A run, [`run_once`]:
//! 1. loads the directory users (`source = ldap`);
//! 2. looks them all up by directory id ([`halo_server_ldap::Directory::find_by_ids`],
//!    50 per query, groups included) under a 10 minute limit. Any directory
//!    error, or the timeout, ends the run: status `Failed` with the error,
//!    nothing written to the users;
//! 3. applies the safety brake: if at least 3 users **would newly become
//!    gone or disabled in this run** (a wrong user base and a wrong required
//!    group look alike) and they are more than 10% of all directory users, and the
//!    run was not started with `apply_anyway`, the status is `Paused`
//!    (`paused_gone` = the gone count; `error` holds the message naming both counts) and nothing is applied. Users already
//!    marked gone by an earlier run or check are not counted: the brake
//!    guards against a wrong search base, which shows as a sudden wave of
//!    newly missing users;
//! 4. otherwise one write transaction applies every user
//!    (`directory_check::apply_found`), runs the
//!    pending-grant recompute ([`crate::rules::recompute_all`]: pending
//!    grants and the cut-offs of spec §5.5) and stores the status `Ok`; after commit the users
//!    disabled by the run get their streams signed out and the rules'
//!    pokes (`vault_gone`, `members_changed`, `pending_grants`) go out.
//!
//! Each finished run appends its audit events in the transaction that stores
//! its status (`audit_sync`).
//!
//! A kept last enabled admin (§4.2) is a warning, not a failure: the status
//! is `Ok` and its `error` field carries the warning text
//! ("Kept the last enabled admin ..."). Counts `gone` and `disabled` count
//! what changed in this run.
//!
//! Runs never overlap ([`AppState`] holds a guard; a second caller gets
//! [`RunResult::AlreadyRunning`]). The [`scheduler`] starts the first run a
//! minute after start, then every `directory_sync_secs` (read from the
//! settings each time), and on [`AppState::request_directory_sync`].

use std::collections::HashMap;
use std::time::Duration;

use halo_server_api::SignOutReason;
use halo_server_ldap::{DirectoryUser, LdapSettings};

use rusqlite::TransactionBehavior;
use uuid::Uuid;

use crate::audit::{self, AuditActor, AuditEvent};
use crate::directory_check::{apply_found, is_allowed};
use crate::store::{self, DirectoryState, DirectoryUserRow, SyncCounts, SyncOutcome, SyncStatus};
use crate::{rules, AppState, StoreError};

/// A run is abandoned after this long.
pub const RUN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// The safety brake needs at least this many newly gone users...
pub const BRAKE_MIN_GONE: usize = 3;
/// ...and more than this share (percent) of all directory users.
pub const BRAKE_PERCENT: usize = 10;

/// What a call of [`run_once`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunResult {
    /// No directory handle (LDAP source disabled): nothing ran, status unchanged.
    NoDirectory,
    /// Another run holds the guard: nothing ran, status unchanged.
    AlreadyRunning,
    /// The directory settings changed during the run: nothing was written
    /// and another run was requested.
    Discarded,
    /// A run finished; this is the status it stored.
    Finished(SyncStatus),
}

/// When the scheduler runs.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Wait before the first run.
    pub first_delay: Duration,
    /// Wait between runs; `None` reads `directory_sync_secs` from the
    /// settings before each wait (production).
    pub interval: Option<Duration>,
}

impl Timing {
    pub fn production() -> Timing {
        Timing {
            first_delay: Duration::from_secs(60),
            interval: None,
        }
    }
}

/// What a run with these lookup results would newly do to `users`:
/// `(gone, disabled)`. Gone: not found and not already marked `gone`.
/// Disabled: found, no longer allowed (disabled in the directory or outside
/// the required group) and still enabled in Halo.
pub fn newly_affected(
    users: &[DirectoryUserRow],
    found: &HashMap<String, DirectoryUser>,
    settings: &LdapSettings,
) -> (usize, usize) {
    let mut gone = 0;
    let mut disabled = 0;
    for u in users {
        match found.get(&u.directory_id) {
            None => {
                if u.directory_state != Some(DirectoryState::Gone) {
                    gone += 1;
                }
            }
            Some(f) => {
                if !u.disabled && !is_allowed(f, settings) {
                    disabled += 1;
                }
            }
        }
    }
    (gone, disabled)
}

/// Whether the safety brake stops a run (spec §4.4): `affected` is the
/// newly gone plus newly disabled users. A wrong user base (everyone gone)
/// and a wrong required group (everyone disabled) both look like this.
pub fn brake_trips(affected: usize, total: usize, apply_anyway: bool) -> bool {
    !apply_anyway && affected >= BRAKE_MIN_GONE && affected * 100 > total * BRAKE_PERCENT
}

/// The warning stored when the last enabled admin was kept.
pub fn last_admin_warning(skipped: u32) -> String {
    format!(
        "Kept the last enabled admin: {skipped} directory change(s) to the last enabled admin were skipped."
    )
}

/// One sync run with the production time limit.
pub async fn run_once(state: &AppState, apply_anyway: bool) -> Result<RunResult, StoreError> {
    run_with_timeout(state, apply_anyway, RUN_TIMEOUT).await
}

/// One sync run, abandoned after `timeout` in the directory phase.
pub async fn run_with_timeout(
    state: &AppState,
    apply_anyway: bool,
    timeout: Duration,
) -> Result<RunResult, StoreError> {
    run_hooked(state, apply_anyway, timeout, async {}).await
}

/// [`run_with_timeout`] with a test seam: `after_lookup` is awaited between
/// the directory phase and the write transaction (where a settings save or a
/// user deletion could happen in real life).
pub async fn run_hooked(
    state: &AppState,
    apply_anyway: bool,
    timeout: Duration,
    after_lookup: impl std::future::Future<Output = ()>,
) -> Result<RunResult, StoreError> {
    let approval = apply_anyway.then(|| state.directory_generation());
    run_approved(state, approval, timeout, after_lookup).await
}

async fn run_approved(
    state: &AppState,
    approval: Option<u64>,
    timeout: Duration,
    after_lookup: impl std::future::Future<Output = ()>,
) -> Result<RunResult, StoreError> {
    let Ok(_running) = state.directory_sync_guard().try_lock() else {
        return Ok(RunResult::AlreadyRunning);
    };
    let (generation, client) = state.directory_snapshot();
    let apply_anyway = approval == Some(generation);
    let Some(directory) = client else {
        return Ok(RunResult::NoDirectory);
    };
    let started_at = state.now();
    let users = match state.db().run(|conn| store::directory_users(conn)).await {
        Ok(users) => users,
        Err(err) => {
            let message = format!("loading the directory users failed: {err}");
            return finish(state, generation, failed(started_at, state.now(), message)).await;
        }
    };
    let ids: Vec<String> = users.iter().map(|u| u.directory_id.clone()).collect();

    let lookup = tokio::time::timeout(timeout, directory.find_by_ids(&ids)).await;
    after_lookup.await;
    let found = match lookup {
        Ok(Ok(found)) => found,
        Ok(Err(err)) => {
            return finish(
                state,
                generation,
                failed(started_at, state.now(), err.to_string()),
            )
            .await;
        }
        Err(_) => {
            let message = format!(
                "the sync was abandoned after {} minutes",
                timeout.as_secs() / 60
            );
            return finish(state, generation, failed(started_at, state.now(), message)).await;
        }
    };

    let settings = directory.settings().clone();
    let (gone, newly_disabled) = newly_affected(&users, &found, &settings);
    if brake_trips(gone + newly_disabled, users.len(), apply_anyway) {
        let status = SyncStatus {
            started_at: Some(started_at),
            finished_at: Some(state.now()),
            outcome: SyncOutcome::Paused,
            counts: SyncCounts {
                checked: u32::try_from(users.len()).unwrap_or(u32::MAX),
                gone: u32::try_from(gone).unwrap_or(u32::MAX),
                disabled: u32::try_from(newly_disabled).unwrap_or(u32::MAX),
                ..SyncCounts::default()
            },
            error: Some(format!(
                "{} users would be removed from Halo ({gone} gone from the directory, \
                 {newly_disabled} disabled or outside the required group).",
                gone + newly_disabled
            )),
            paused_gone: Some(u32::try_from(gone).unwrap_or(u32::MAX)),
        };
        return finish(state, generation, status).await;
    }

    let now = state.now();
    let snapshots: HashMap<_, _> = users.into_iter().map(|u| (u.id, u)).collect();
    let tx_state = state.clone();
    let applied = state
        .db()
        .run(move |conn| -> Result<_, StoreError> {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if tx_state.directory_generation() != generation {
                return Ok(None);
            }
            // Users deleted or relinked since the snapshot are skipped.
            let current = store::directory_users(&tx)?;
            let mut counts = SyncCounts::default();
            let mut kept_last_admin = 0u32;
            let mut signed_out: Vec<Uuid> = Vec::new();
            for user in current {
                let Some(snap) = snapshots.get(&user.id) else {
                    continue;
                };
                // A recheck can have the exact same timestamp as the snapshot.
                if user.directory_id != snap.directory_id
                    || user.directory_revision != snap.directory_revision
                {
                    continue;
                }
                let entry = found.get(&user.directory_id);
                let effect = apply_found(&tx, user.id, entry, &settings, now)?;
                counts.checked += 1;
                if effect.disabled_now {
                    counts.disabled += 1;
                    signed_out.push(user.id);
                }
                if effect.enabled_now {
                    counts.enabled += 1;
                }
                if entry.is_none() && snap.directory_state != Some(DirectoryState::Gone) {
                    counts.gone += 1;
                }
                if effect.kept_last_admin {
                    kept_last_admin += 1;
                }
            }
            let rules_effect = rules::recompute_all(&tx, now)?;
            counts.pending = rules_effect.pending;
            counts.removed = rules_effect.removed;
            let status = SyncStatus {
                started_at: Some(started_at),
                finished_at: Some(now),
                outcome: SyncOutcome::Ok,
                counts,
                error: (kept_last_admin > 0).then(|| last_admin_warning(kept_last_admin)),
                paused_gone: None,
            };
            store::put_sync_status(&tx, &status)?;
            audit_sync(&tx, &status, now)?;
            if !tx_state.commit_directory_sync(generation, tx, false)? {
                return Ok(None);
            }
            Ok(Some((status, signed_out, rules_effect)))
        })
        .await;
    match applied {
        Ok(Some((status, signed_out, rules_effect))) => {
            for user in signed_out {
                state.user_signed_out(user, SignOutReason::Disabled);
            }
            state.audit_written();
            rules_effect.announce(state);
            Ok(RunResult::Finished(status))
        }
        Ok(None) => {
            state.request_directory_sync(false);
            Ok(RunResult::Discarded)
        }
        // Nothing was committed; say so on the LDAP page.
        Err(err) => {
            tracing::error!("directory sync failed: {err}");
            finish(
                state,
                generation,
                failed(started_at, state.now(), err.to_string()),
            )
            .await
        }
    }
}

fn failed(started_at: i64, finished_at: i64, error: String) -> SyncStatus {
    SyncStatus {
        started_at: Some(started_at),
        finished_at: Some(finished_at),
        outcome: SyncOutcome::Failed,
        counts: SyncCounts::default(),
        error: Some(error),
        paused_gone: None,
    }
}

async fn finish(
    state: &AppState,
    generation: u64,
    status: SyncStatus,
) -> Result<RunResult, StoreError> {
    let now = state.now();
    let tx_state = state.clone();
    let committed = state
        .db()
        .run(move |conn| -> Result<Option<SyncStatus>, StoreError> {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if tx_state.directory_generation() != generation {
                return Ok(None);
            }
            store::put_sync_status(&tx, &status)?;
            audit_sync(&tx, &status, now)?;
            let committed = tx_state.commit_directory_sync(
                generation,
                tx,
                status.outcome == SyncOutcome::Paused,
            )?;
            Ok(committed.then_some(status))
        })
        .await?;
    let Some(status) = committed else {
        state.request_directory_sync(false);
        return Ok(RunResult::Discarded);
    };
    state.audit_written();
    Ok(RunResult::Finished(status))
}

/// Appends the audit events of a finished run (spec §6.2, actor
/// `directory`) in the transaction that stores its status: one `ldap.sync`
/// with the counts and the outcome, and `ldap.sync_paused` when the safety
/// brake stopped it. The per-user events were appended by
/// [`apply_found`]. The caller calls `state.audit_written()` after the
/// commit.
fn audit_sync(
    conn: &rusqlite::Connection,
    status: &SyncStatus,
    now: i64,
) -> Result<(), StoreError> {
    let outcome = match status.outcome {
        SyncOutcome::Ok => "ok",
        SyncOutcome::Failed => "failed",
        SyncOutcome::Paused => "paused",
    };
    let counts = status.counts;
    let event = AuditEvent::new(AuditActor::directory(), audit::directory::LDAP_SYNC)
        .detail("checked", counts.checked)
        .detail("disabled", counts.disabled)
        .detail("enabled", counts.enabled)
        .detail("gone", counts.gone)
        .detail("pending_grants", counts.pending)
        .detail("removals", counts.removed)
        .detail("outcome", outcome);
    store::audit::append(conn, &event, now)?;
    if status.outcome == SyncOutcome::Paused {
        let event = AuditEvent::new(AuditActor::directory(), audit::directory::LDAP_SYNC_PAUSED)
            .detail("checked", counts.checked)
            .detail("gone", counts.gone)
            .detail("disabled", counts.disabled);
        store::audit::append(conn, &event, now)?;
    }
    Ok(())
}

/// Runs `run` on its own task so a panic can't end the scheduler: a panic
/// is logged and stored as a `Failed` status ("sync run panicked").
pub async fn run_guarded<F, Fut>(state: &AppState, apply_anyway: bool, run: F)
where
    F: FnOnce(AppState, bool) -> Fut,
    Fut: std::future::Future<Output = Result<RunResult, StoreError>> + Send + 'static,
{
    guard_run(state, run(state.clone(), apply_anyway)).await;
}

async fn guard_run(
    state: &AppState,
    run: impl std::future::Future<Output = Result<RunResult, StoreError>> + Send + 'static,
) {
    let generation = state.directory_generation();
    // Dropping the scheduler must also cancel a lookup already in flight.
    let mut runs = tokio::task::JoinSet::new();
    runs.spawn(run);
    match runs.join_next().await.expect("one directory run") {
        Ok(Ok(RunResult::Finished(status))) => {
            tracing::info!(outcome = ?status.outcome, counts = ?status.counts, "directory sync finished");
        }
        Ok(Ok(_)) => {}
        Ok(Err(err)) => tracing::error!("directory sync could not record its status: {err}"),
        Err(join) => {
            tracing::error!("directory sync run ended abnormally: {join}");
            let now = state.now();
            let status = failed(now, now, "sync run panicked".to_string());
            if let Err(err) = finish(state, generation, status).await {
                tracing::error!("directory sync could not record its status: {err}");
            }
        }
    }
}

/// Runs forever: the first run after `timing.first_delay`, then after each
/// run one interval (`directory_sync_secs`, read each time), and at once
/// whenever [`AppState::request_directory_sync`] is called. Does nothing
/// (status unchanged) while the LDAP source is off.
pub async fn scheduler(state: AppState, timing: Timing) {
    let mut wait = timing.first_delay;
    loop {
        let approval = tokio::select! {
            () = tokio::time::sleep(wait) => None,
            apply = state.directory_sync_requested() => apply,
        };
        let worker = state.clone();
        guard_run(&state, async move {
            run_approved(&worker, approval, RUN_TIMEOUT, async {}).await
        })
        .await;
        wait = match timing.interval {
            Some(interval) => interval,
            None => state
                .db()
                .run(|conn| store::get_settings(conn))
                .await
                .map(|s| Duration::from_secs(u64::try_from(s.directory_sync_secs).unwrap_or(3600)))
                .unwrap_or(Duration::from_secs(3600)),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, state: Option<DirectoryState>) -> DirectoryUserRow {
        DirectoryUserRow {
            id: Uuid::new_v4(),
            username: id.into(),
            directory_id: id.into(),
            disabled: false,
            disabled_by: None,
            is_admin: false,
            admin_from_directory: false,
            directory_state: state,
            directory_checked_at: None,
            directory_revision: 0,
        }
    }

    #[test]
    fn the_brake_needs_three_and_more_than_ten_percent() {
        assert!(!brake_trips(2, 5, false), "fewer than 3");
        assert!(brake_trips(3, 10, false));
        assert!(!brake_trips(3, 30, false), "exactly 10% is not more");
        assert!(brake_trips(4, 30, false));
        assert!(!brake_trips(3, 10, true), "apply anyway");
        assert!(!brake_trips(0, 0, false));
    }

    fn found(id: &str, disabled: bool) -> (String, DirectoryUser) {
        (
            id.to_string(),
            DirectoryUser {
                directory_id: id.into(),
                dn: format!("cn={id}"),
                username: id.into(),
                disabled,
                groups: vec![],
            },
        )
    }

    #[test]
    fn only_users_that_would_newly_change_count() {
        let settings = LdapSettings::preset_defaults(halo_server_ldap::Preset::ActiveDirectory);
        let mut already_disabled = row("e", Some(DirectoryState::Disabled));
        already_disabled.disabled = true;
        let users = vec![
            row("a", Some(DirectoryState::Active)),
            row("b", Some(DirectoryState::Gone)),
            row("c", None),
            row("d", Some(DirectoryState::Active)),
            already_disabled,
            row("f", Some(DirectoryState::Active)),
        ];
        let found: HashMap<_, _> = [found("d", true), found("e", true), found("f", false)].into();
        // a and c missing and not yet gone; b already gone; d newly
        // disabled; e already disabled; f fine.
        assert_eq!(newly_affected(&users, &found, &settings), (2, 1));
    }

    #[test]
    fn the_warning_names_the_last_admin() {
        assert!(last_admin_warning(1).starts_with("Kept the last enabled admin"));
    }

    #[test]
    fn production_timing_is_a_minute_then_the_setting() {
        let t = Timing::production();
        assert_eq!(t.first_delay, Duration::from_secs(60));
        assert!(t.interval.is_none());
    }
}

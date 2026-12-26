//! The audit log (spec §6): who did what, as hash-chained rows in
//! `audit_log`, written through [`crate::store::audit::append`] in the same
//! transaction as the change they record.
//!
//! This module holds what callers build events from ([`AuditActor`],
//! [`AuditEvent`], the event names), the [`Tailer`] that copies new rows to
//! stdout after they commit, and the [`ThrottleSummary`] that turns sign-in
//! refusals into one `signin.throttled` event per throttle key per hour.

use std::collections::HashMap;
use std::io::Write;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::Duration;

use halo_vault_log as vlog;
use rusqlite::TransactionBehavior;
use serde_json::{Map, Value};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::store::audit::{self as store, AuditRow};
use crate::{AppState, StoreError};

/// Who acted (the `actor_kind` column).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActorKind {
    /// A user through the API.
    User,
    /// An admin through the web admin.
    Admin,
    /// The directory sync.
    Directory,
    /// A background task of the server itself.
    #[default]
    System,
    /// The `halo-server` command line.
    Cli,
    /// A recovery holder acting through the server's recovery key.
    Recovery,
}

impl ActorKind {
    /// The stored name: `"user"`, `"admin"`, `"directory"`, `"system"`,
    /// `"cli"` or `"recovery"`.
    pub fn as_str(self) -> &'static str {
        match self {
            ActorKind::User => "user",
            ActorKind::Admin => "admin",
            ActorKind::Directory => "directory",
            ActorKind::System => "system",
            ActorKind::Cli => "cli",
            ActorKind::Recovery => "recovery",
        }
    }
}

/// The actor columns of an audit row. Names are stored as they were at the
/// time of the event.
#[derive(Debug, Clone, Default)]
pub struct AuditActor {
    /// What kind of actor.
    pub kind: ActorKind,
    /// The acting user (for `recovery`, the holder).
    pub id: Option<Uuid>,
    /// The acting user's name at the time.
    pub name: Option<String>,
    /// The client's IP address, as text.
    pub ip: Option<String>,
    /// The acting device, for API calls.
    pub device_id: Option<Uuid>,
}

impl AuditActor {
    fn of(kind: ActorKind) -> Self {
        AuditActor {
            kind,
            ..AuditActor::default()
        }
    }

    /// The server's own background tasks.
    pub fn system() -> Self {
        AuditActor::of(ActorKind::System)
    }

    /// The `halo-server` command line.
    pub fn cli() -> Self {
        AuditActor::of(ActorKind::Cli)
    }

    /// The directory sync.
    pub fn directory() -> Self {
        AuditActor::of(ActorKind::Directory)
    }

    /// A user through the API.
    pub fn user(
        id: Uuid,
        name: Option<String>,
        ip: Option<IpAddr>,
        device_id: Option<Uuid>,
    ) -> Self {
        AuditActor {
            kind: ActorKind::User,
            id: Some(id),
            name,
            ip: ip.map(|ip| ip.to_string()),
            device_id,
        }
    }

    /// An admin through the web admin.
    pub fn admin(id: Uuid, name: String, ip: Option<IpAddr>) -> Self {
        AuditActor {
            kind: ActorKind::Admin,
            id: Some(id),
            name: Some(name),
            ip: ip.map(|ip| ip.to_string()),
            device_id: None,
        }
    }

    /// A recovery holder acting through the server's recovery key.
    pub fn recovery(
        holder: Uuid,
        name: Option<String>,
        ip: Option<IpAddr>,
        device_id: Option<Uuid>,
    ) -> Self {
        AuditActor {
            kind: ActorKind::Recovery,
            id: Some(holder),
            name,
            ip: ip.map(|ip| ip.to_string()),
            device_id,
        }
    }
}

/// One event to append. `details` never holds secrets (spec §6.1); its keys
/// serialise sorted (`serde_json::Map` is ordered).
#[derive(Debug, Clone)]
pub struct AuditEvent {
    /// Who acted.
    pub actor: AuditActor,
    /// The event name, one of this module's constants.
    pub event: &'static str,
    /// What kind of thing was acted on (`"user"`, `"device"`, `"vault"`, …).
    pub target_kind: Option<&'static str>,
    /// The thing acted on.
    pub target_id: Option<Uuid>,
    /// Its name at the time.
    pub target_name: Option<String>,
    /// The vault the event belongs to, if any.
    pub vault_id: Option<Uuid>,
    /// Event-specific facts.
    pub details: Map<String, Value>,
}

impl AuditEvent {
    /// An event with no target, vault or details.
    pub fn new(actor: AuditActor, event: &'static str) -> Self {
        AuditEvent {
            actor,
            event,
            target_kind: None,
            target_id: None,
            target_name: None,
            vault_id: None,
            details: Map::new(),
        }
    }

    /// Targets a user (`target_kind` `"user"`).
    pub fn target_user(self, id: Uuid, name: impl Into<String>) -> Self {
        self.target("user", Some(id), Some(name.into()))
    }

    /// Targets a device (`target_kind` `"device"`).
    pub fn target_device(self, id: Uuid, name: Option<String>) -> Self {
        self.target("device", Some(id), name)
    }

    /// Targets a vault (`target_kind` `"vault"`); also sets `vault_id`.
    pub fn target_vault(self, id: Uuid) -> Self {
        self.target("vault", Some(id), None).vault(id)
    }

    /// Sets the target columns.
    pub fn target(mut self, kind: &'static str, id: Option<Uuid>, name: Option<String>) -> Self {
        self.target_kind = Some(kind);
        self.target_id = id;
        self.target_name = name;
        self
    }

    /// Sets `vault_id`.
    pub fn vault(mut self, id: Uuid) -> Self {
        self.vault_id = Some(id);
        self
    }

    /// Adds (or replaces) one `details` entry.
    pub fn detail(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.details.insert(key.to_string(), value.into());
        self
    }
}

/// Sign-in and device events (spec §6.2).
pub mod auth {
    /// A successful sign-in.
    pub const SIGNIN_OK: &str = "signin.ok";
    /// A refused sign-in, with its `reason`.
    pub const SIGNIN_FAILED: &str = "signin.failed";
    /// One summary per throttle key per hour, with a count.
    pub const SIGNIN_THROTTLED: &str = "signin.throttled";
    /// A user enrolled TOTP.
    pub const TOTP_ENROLLED: &str = "totp.enrolled";
    /// A device signed out.
    pub const SIGNOUT: &str = "signout";
    /// A device was revoked (by whom is the actor).
    pub const DEVICE_REVOKED: &str = "device.revoked";
    /// A device was signed out for being idle too long.
    pub const DEVICE_IDLE_EXPIRED: &str = "device.idle_expired";
    /// A retired refresh token came back; the device was revoked.
    pub const REFRESH_REUSE: &str = "refresh.reuse";
    /// A user changed their password.
    pub const PASSWORD_CHANGED: &str = "password.changed";
    /// A user changed their Halo passphrase.
    pub const PASSPHRASE_CHANGED: &str = "passphrase.changed";
    /// A user changed their own Recovery Key.
    pub const RECOVERY_KEY_CHANGED: &str = "recovery_key.changed";
    /// A user created their key pair.
    pub const KEYPAIR_CREATED: &str = "keypair.created";
}

/// Web admin events (spec §6.2).
pub mod admin {
    /// An admin signed in to the web admin.
    pub const ADMIN_SIGNIN_OK: &str = "admin.signin.ok";
    /// A refused web admin sign-in.
    pub const ADMIN_SIGNIN_FAILED: &str = "admin.signin.failed";
    /// A user was created.
    pub const USER_CREATED: &str = "user.created";
    /// An invite link was issued.
    pub const USER_INVITE_ISSUED: &str = "user.invite_issued";
    /// A user was disabled.
    pub const USER_DISABLED: &str = "user.disabled";
    /// A user was enabled.
    pub const USER_ENABLED: &str = "user.enabled";
    /// A user was deleted.
    pub const USER_DELETED: &str = "user.deleted";
    /// A user was made an admin.
    pub const USER_ADMIN_GRANTED: &str = "user.admin_granted";
    /// A user stopped being an admin.
    pub const USER_ADMIN_REVOKED: &str = "user.admin_revoked";
    /// A user's TOTP was reset.
    pub const USER_TOTP_RESET: &str = "user.totp_reset";
    /// All of a user's devices were signed out.
    pub const USER_DEVICES_SIGNED_OUT: &str = "user.devices_signed_out";
    /// A user's keys were reset.
    pub const USER_KEYS_RESET: &str = "user.keys_reset";
    /// A user was made a recovery admin.
    pub const USER_RECOVERY_ADMIN_GRANTED: &str = "user.recovery_admin_granted";
    /// A user stopped being a recovery admin.
    pub const USER_RECOVERY_ADMIN_REVOKED: &str = "user.recovery_admin_revoked";
    /// Server settings changed (key, old → new).
    pub const SETTINGS_CHANGED: &str = "settings.changed";
    /// The LDAP settings were tested.
    pub const LDAP_TESTED: &str = "ldap.tested";
    /// A directory sync was requested.
    pub const LDAP_SYNC_REQUESTED: &str = "ldap.sync_requested";
    /// A paused sync was applied anyway.
    pub const LDAP_BRAKE_APPLIED: &str = "ldap.brake_applied";
    /// A paused sync was kept paused.
    pub const LDAP_BRAKE_KEPT: &str = "ldap.brake_kept";
    /// An admin removed a vault member.
    pub const MEMBER_REMOVED_BY_ADMIN: &str = "member.removed_by_admin";
    /// An admin deleted a directory rule.
    pub const RULE_DELETED_BY_ADMIN: &str = "rule.deleted_by_admin";
    /// An admin deleted a vault.
    pub const VAULT_DELETED_BY_ADMIN: &str = "vault.deleted_by_admin";
    /// "Back up now".
    pub const BACKUP_REQUESTED: &str = "backup.requested";
    /// The audit log was exported, with its filters.
    pub const AUDIT_EXPORTED: &str = "audit.exported";
    /// The audit chain was verified.
    pub const AUDIT_VERIFIED: &str = "audit.verified";
}

/// Vault events (spec §6.2): one per appended log entry, plus vault and
/// rotation lifecycle.
pub mod vault {
    /// A vault was created.
    pub const VAULT_CREATED: &str = "vault.created";
    /// A vault was deleted by its owner.
    pub const VAULT_DELETED: &str = "vault.deleted";
    /// A member was added.
    pub const MEMBER_ADDED: &str = "member.added";
    /// A member's role or scope changed.
    pub const MEMBER_CHANGED: &str = "member.changed";
    /// A member was removed.
    pub const MEMBER_REMOVED: &str = "member.removed";
    /// A member left.
    pub const MEMBER_LEFT: &str = "member.left";
    /// A directory rule was added.
    pub const RULE_ADDED: &str = "rule.added";
    /// A directory rule was removed.
    pub const RULE_REMOVED: &str = "rule.removed";
    /// Recovery was turned on for the vault.
    pub const RECOVERY_ENABLED: &str = "recovery.enabled";
    /// Recovery was turned off for the vault.
    pub const RECOVERY_DISABLED: &str = "recovery.disabled";
    /// A member was recovered through the recovery key.
    pub const MEMBER_RECOVERED: &str = "member.recovered";
    /// A key rotation started.
    pub const ROTATION_STARTED: &str = "rotation.started";
    /// A key rotation committed.
    pub const ROTATION_COMMITTED: &str = "rotation.committed";
    /// A key rotation was abandoned.
    pub const ROTATION_ABANDONED: &str = "rotation.abandoned";
}

/// Directory events (spec §6.2).
pub mod directory {
    /// A directory user was provisioned.
    pub const USER_PROVISIONED: &str = "user.provisioned";
    /// The directory disabled a user.
    pub const USER_DISABLED_BY_DIRECTORY: &str = "user.disabled_by_directory";
    /// The directory enabled a user.
    pub const USER_ENABLED_BY_DIRECTORY: &str = "user.enabled_by_directory";
    /// A user is gone from the directory.
    pub const USER_GONE_FROM_DIRECTORY: &str = "user.gone_from_directory";
    /// The directory made a user an admin.
    pub const USER_ADMIN_FROM_DIRECTORY: &str = "user.admin_from_directory";
    /// A user lost directory admin.
    pub const USER_ADMIN_LOST_DIRECTORY: &str = "user.admin_lost_directory";
    /// A sync ran (counts and outcome).
    pub const LDAP_SYNC: &str = "ldap.sync";
    /// A sync paused at the safety brake.
    pub const LDAP_SYNC_PAUSED: &str = "ldap.sync_paused";
    /// A pending grant was created.
    pub const PENDING_GRANT_CREATED: &str = "pending_grant.created";
    /// A pending grant was fulfilled.
    pub const PENDING_GRANT_FULFILLED: &str = "pending_grant.fulfilled";
}

/// Recovery events (spec §6.2).
pub mod recovery {
    /// The server's recovery key was created.
    pub const RECOVERY_KEY_CREATED: &str = "recovery.key_created";
    /// The server's recovery key was replaced.
    pub const RECOVERY_KEY_REPLACED: &str = "recovery.key_replaced";
    /// A flagged holder is waiting for confirmation.
    pub const RECOVERY_HOLDER_WAITING: &str = "recovery.holder_waiting";
    /// A holder was confirmed.
    pub const RECOVERY_HOLDER_CONFIRMED: &str = "recovery.holder_confirmed";
    /// A holder was removed.
    pub const RECOVERY_HOLDER_REMOVED: &str = "recovery.holder_removed";
    /// An access token proved the recovery key by answering a break-glass
    /// challenge (`key_id`); its holder actions follow as actor `recovery`.
    pub const RECOVERY_BREAK_GLASS_USED: &str = "recovery.break_glass_used";
    /// A user asked to be recovered.
    pub const RECOVERY_REQUEST_CREATED: &str = "recovery.request_created";
    /// A recovery request was cancelled.
    pub const RECOVERY_REQUEST_CANCELLED: &str = "recovery.request_cancelled";
    /// A recovery request expired.
    pub const RECOVERY_REQUEST_EXPIRED: &str = "recovery.request_expired";
    /// A recovery request was approved.
    pub const RECOVERY_REQUEST_APPROVED: &str = "recovery.request_approved";
    /// A recovery request was denied.
    pub const RECOVERY_REQUEST_DENIED: &str = "recovery.request_denied";
}

/// Server events (spec §6.2).
pub mod server {
    /// The server started (`version`).
    pub const SERVER_STARTED: &str = "server.started";
    /// The database was migrated (`from`, `to`).
    pub const SERVER_MIGRATED: &str = "server.migrated";
    /// Written into a restored database by `halo-server restore`.
    pub const SERVER_RESTORED: &str = "server.restored";
    /// `halo-server reset-admin` ran.
    pub const SERVER_RESET_ADMIN: &str = "server.reset_admin";
    /// A backup was made.
    pub const BACKUP_MADE: &str = "backup.made";
    /// Old events were pruned (`through_seq`, `through_hash`, `count`).
    pub const AUDIT_PRUNED: &str = "audit.pruned";
}

/// A log role as audit details name it: `"viewer"`, `"editor"` or
/// `"manager"`.
pub fn role_name(role: vlog::Role) -> &'static str {
    match role {
        vlog::Role::Viewer => "viewer",
        vlog::Role::Editor => "editor",
        vlog::Role::Manager => "manager",
    }
}

/// A scope as audit details summarise it, never naming credentials: `"all"`,
/// `"none"` or `{"selected": <count>}`.
pub fn scope_summary(scope: &vlog::Scope) -> Value {
    match scope {
        vlog::Scope::All => Value::from("all"),
        vlog::Scope::None => Value::from("none"),
        vlog::Scope::Selected(ids) => {
            let mut selected = Map::new();
            selected.insert("selected".to_string(), Value::from(ids.len()));
            Value::Object(selected)
        }
    }
}

/// Appends `event` in its own Immediate transaction at `state.now()`, then
/// wakes the tailer. For events with no change of their own to share a
/// transaction with: refusals, `server.started`, summaries.
pub async fn record(state: &AppState, event: AuditEvent) -> Result<i64, StoreError> {
    let now = state.now();
    let seq = state
        .db()
        .run(move |conn| -> Result<i64, StoreError> {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let seq = store::append(&tx, &event, now)?;
            tx.commit()?;
            Ok(seq)
        })
        .await?;
    state.audit_written();
    Ok(seq)
}

/// How long a throttle key's refusals are counted before they are summarised.
pub const THROTTLE_WINDOW_SECS: i64 = 3_600;

/// Most throttle keys [`ThrottleSummary`] counts separately at once.
pub const THROTTLE_MAX_KEYS: usize = 1_000;

/// Where [`ThrottleSummary`] counts refusals for keys past
/// [`THROTTLE_MAX_KEYS`].
pub const THROTTLE_OVERFLOW_KEY: &str = "overflow";

/// Longest throttle key [`ThrottleSummary`] keeps, in characters.
pub const THROTTLE_KEY_CHARS: usize = 64;

/// Counts sign-in refusals per throttle key, so the audit log gets one
/// `signin.throttled` per key per hour rather than one row per attempt.
/// Lives in memory: counts not yet committed are lost on restart.
#[derive(Debug, Default)]
pub struct ThrottleSummary {
    /// Key → (window start, refusals since).
    windows: Mutex<HashMap<String, (i64, u64)>>,
    /// At most one drained batch (max keys plus overflow). Only flushers
    /// take this lock, so database waits never block new refusals.
    pending: Mutex<Vec<(String, u64)>>,
}

impl ThrottleSummary {
    fn windows(&self) -> std::sync::MutexGuard<'_, HashMap<String, (i64, u64)>> {
        match self.windows.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Counts one refusal for `key` at `now`; the key's window starts at its
    /// first refusal. Keys are cut to [`THROTTLE_KEY_CHARS`] characters (they
    /// can hold whatever was typed as a username). Once
    /// [`THROTTLE_MAX_KEYS`] keys are being counted, refusals for further
    /// keys are counted under [`THROTTLE_OVERFLOW_KEY`].
    pub fn note(&self, key: &str, now: i64) {
        let key = match key.char_indices().nth(THROTTLE_KEY_CHARS) {
            Some((end, _)) => &key[..end],
            None => key,
        };
        let mut windows = self.windows();
        let key = if windows.contains_key(key) {
            key
        } else {
            let counted = windows.len() - usize::from(windows.contains_key(THROTTLE_OVERFLOW_KEY));
            if counted < THROTTLE_MAX_KEYS {
                key
            } else {
                THROTTLE_OVERFLOW_KEY
            }
        };
        let entry = windows.entry(key.to_string()).or_insert((now, 0));
        entry.1 += 1;
    }

    /// Takes the keys whose window began at least [`THROTTLE_WINDOW_SECS`]
    /// before `now`, with their counts, sorted by key.
    pub fn drain(&self, now: i64) -> Vec<(String, u64)> {
        let mut drained: Vec<_> = self
            .windows()
            .extract_if(|_, (start, _)| now.saturating_sub(*start) >= THROTTLE_WINDOW_SECS)
            .map(|(key, (_, count))| (key, count))
            .collect();
        drained.sort();
        drained
    }

    fn flush(&self, conn: &mut rusqlite::Connection, now: i64) -> Result<usize, StoreError> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending.is_empty() {
            *pending = self.drain(now);
        }
        if pending.is_empty() {
            return Ok(0);
        }

        // BEGIN and append failures leave the batch intact for the next tick.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (key, count) in pending.iter() {
            let event = AuditEvent::new(AuditActor::system(), auth::SIGNIN_THROTTLED)
                .detail("key", key.as_str())
                .detail("count", *count);
            store::append(&tx, &event, now)?;
        }
        // Inspect the transaction before rusqlite's drop rolls it back.
        // An open transaction can safely be retried after rollback. If SQLite
        // already ended it, replay could duplicate a committed audit batch.
        if let Err(err) = tx.execute_batch("COMMIT") {
            if tx.is_autocommit() {
                tracing::warn!(
                    keys = pending.len(),
                    "audit: throttle summary commit outcome unknown, skipping replay"
                );
                pending.clear();
            }
            return Err(err.into());
        }
        let written = pending.len();
        pending.clear();
        Ok(written)
    }
}

/// Writes one pending or newly due batch of `signin.throttled` events
/// (`{ "key", "count" }`, actor `system`). Run by the [`Tailer`] each minute.
pub async fn flush_throttle_summary(state: &AppState) -> Result<usize, StoreError> {
    // Drain and acknowledge in the same blocking job: a failed checkout or
    // cancellation of the async caller must not lose or replay a batch.
    let worker = state.clone();
    state
        .db()
        .run(move |conn| {
            let written = worker.throttle_summary().flush(conn, worker.now())?;
            if written > 0 {
                worker.audit_written();
            }
            Ok(written)
        })
        .await
}

/// How often the tailer looks for new rows without being woken.
const TAIL_POLL: Duration = Duration::from_secs(1);
/// How often the tailer drains the throttle summary.
const THROTTLE_FLUSH: Duration = Duration::from_secs(60);
/// Rows read per query while catching up.
const TAIL_BATCH: u32 = 500;

/// The stdout copy of the audit log (spec §6.3): a task that prints every
/// row committed after it started as one `{"halo_audit":{…}}` line. Woken by
/// [`AppState::audit_written`] and polling every second besides, it also
/// drains the throttle summary each minute.
pub struct Tailer;

/// The running tailer task; [`abort`](TailerHandle::abort) it at shutdown
/// (dropping the handle also stops it).
pub struct TailerHandle {
    task: JoinHandle<()>,
}

impl TailerHandle {
    /// Stops the task.
    pub fn abort(&self) {
        self.task.abort();
    }
}

impl Drop for TailerHandle {
    /// A dropped handle (say, `serve::run` failing to listen) stops the task too.
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Tailer {
    /// Starts the tailer at the current highest `seq` (older rows are never
    /// printed), or just below the `server.migrated` row this process's
    /// [`crate::Db::open`] wrote, so that one reaches stdout too. Lines go to
    /// `out` (stdout in production) from a thread of their own, never
    /// blocking the async runtime. The start point is read before this
    /// returns, so rows committed afterwards are all printed.
    pub async fn spawn(
        state: &AppState,
        out: Box<dyn Write + Send>,
    ) -> Result<TailerHandle, StoreError> {
        let mut after = state.db().run(|conn| store::max_seq(conn)).await?;
        if let Some(migrated) = state.db().migrated_audit_seq() {
            after = after.min(migrated - 1);
        }
        let lines = spawn_writer(out)?;
        let task = tokio::spawn(tail(state.clone(), after, lines));
        Ok(TailerHandle { task })
    }
}

/// Lines queued for the writer thread before the tailer waits.
const WRITE_QUEUE: usize = 1_024;

/// A thread that writes each line it receives to `out`, until the sender
/// is dropped. A failing writer is logged once per streak of failures.
fn spawn_writer(
    mut out: Box<dyn Write + Send>,
) -> Result<tokio::sync::mpsc::Sender<String>, StoreError> {
    let (sender, mut lines) = tokio::sync::mpsc::channel::<String>(WRITE_QUEUE);
    std::thread::Builder::new()
        .name("halo-audit-stdout".into())
        .spawn(move || {
            let mut failing = false;
            while let Some(line) = lines.blocking_recv() {
                match writeln!(out, "{line}").and_then(|()| out.flush()) {
                    Ok(()) if failing => {
                        tracing::info!("audit: writing to stdout works again");
                        failing = false;
                    }
                    Ok(()) => {}
                    Err(err) if !failing => {
                        tracing::warn!("audit: writing to stdout failed: {err}");
                        failing = true;
                    }
                    Err(_) => {}
                }
            }
        })?;
    Ok(sender)
}

async fn tail(state: AppState, mut after: i64, lines: tokio::sync::mpsc::Sender<String>) {
    let mut poll = tokio::time::interval(TAIL_POLL);
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut flush = tokio::time::interval(THROTTLE_FLUSH);
    flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    flush.tick().await; // the first tick is immediate
    loop {
        tokio::select! {
            () = state.audit_notified() => {}
            _ = poll.tick() => {}
            _ = flush.tick() => {
                if let Err(err) = flush_throttle_summary(&state).await {
                    tracing::warn!("audit: writing sign-in throttle summaries failed: {err}");
                }
            }
        }
        loop {
            let rows = match state
                .db()
                .run(move |conn| store::rows_after(conn, after, TAIL_BATCH))
                .await
            {
                Ok(rows) => rows,
                Err(err) => {
                    tracing::warn!("audit: reading new events failed: {err}");
                    break;
                }
            };
            for row in &rows {
                let line = serde_json::json!({ "halo_audit": row_json(row) });
                if lines.send(line.to_string()).await.is_err() {
                    tracing::warn!("audit: the stdout writer stopped; no more audit lines");
                    return;
                }
                after = row.seq;
            }
            if rows.len() < TAIL_BATCH as usize {
                break;
            }
        }
    }
}

/// Every column of `row` as JSON: ids hyphenated, hashes in lower-case hex,
/// `details` as an object, `time` as Unix seconds and as `time_utc`
/// (RFC 3339).
pub fn row_json(row: &AuditRow) -> Value {
    let id = |id: Option<Uuid>| id.map(|id| id.hyphenated().to_string());
    let details = serde_json::from_str::<Value>(&row.details)
        .unwrap_or_else(|_| Value::String(row.details.clone()));
    let time_utc = chrono::DateTime::from_timestamp(row.time, 0)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
    serde_json::json!({
        "seq": row.seq,
        "time": row.time,
        "time_utc": time_utc,
        "actor_kind": row.actor_kind,
        "actor_id": id(row.actor_id),
        "actor_name": row.actor_name,
        "ip": row.ip,
        "device_id": id(row.device_id),
        "event": row.event,
        "target_kind": row.target_kind,
        "target_id": id(row.target_id),
        "target_name": row.target_name,
        "vault_id": id(row.vault_id),
        "details": details,
        "prev_hash": store::hex(&row.prev_hash),
        "hash": store::hex(&row.hash),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_batch_survives_begin_failure_and_partial_rollback() {
        let mut conn = crate::store::test_conn();
        let summary = ThrottleSummary::default();
        summary.note("a", 0);
        summary.note("a", 1);
        summary.note("b", 0);
        conn.execute_batch("BEGIN").unwrap();
        assert!(summary.flush(&mut conn, 3600).is_err());
        conn.execute_batch(
            "ROLLBACK;
             CREATE TRIGGER fail_second BEFORE INSERT ON audit_log
             WHEN NEW.seq = 2 BEGIN SELECT RAISE(ABORT, 'second row'); END;",
        )
        .unwrap();
        summary.note("a", 3601);
        assert!(summary.flush(&mut conn, 3602).is_err());
        assert_eq!(store::max_seq(&conn).unwrap(), 0);
        conn.execute_batch("DROP TRIGGER fail_second").unwrap();
        assert_eq!(summary.flush(&mut conn, 3603).unwrap(), 2);
        assert_eq!(summary.flush(&mut conn, 3604).unwrap(), 0);
        assert_eq!(summary.flush(&mut conn, 7201).unwrap(), 1);
        let details: Vec<Value> = store::rows_after(&conn, 0, 10)
            .unwrap()
            .iter()
            .map(|row| serde_json::from_str(&row.details).unwrap())
            .collect();
        assert_eq!(
            details,
            vec![
                serde_json::json!({"key": "a", "count": 2}),
                serde_json::json!({"key": "b", "count": 1}),
                serde_json::json!({"key": "a", "count": 1}),
            ]
        );
    }

    #[test]
    fn throttle_batch_retries_after_a_deferred_constraint_blocks_commit() {
        let mut conn = crate::store::test_conn();
        conn.execute_batch(
            "CREATE TABLE missing_parent(id INTEGER PRIMARY KEY);
             CREATE TABLE child(id INTEGER REFERENCES missing_parent(id) DEFERRABLE INITIALLY DEFERRED);
             CREATE TRIGGER fail_commit AFTER INSERT ON audit_log
             BEGIN INSERT INTO child VALUES (1); END;",
        ).unwrap();
        let summary = ThrottleSummary::default();
        summary.note("a", 0);
        assert!(summary.flush(&mut conn, 3600).is_err());
        assert!(conn.is_autocommit());
        assert_eq!(store::max_seq(&conn).unwrap(), 0);
        conn.execute_batch("DROP TRIGGER fail_commit").unwrap();
        assert_eq!(summary.flush(&mut conn, 3601).unwrap(), 1);
        assert_eq!(summary.flush(&mut conn, 3602).unwrap(), 0);
        assert_eq!(store::max_seq(&conn).unwrap(), 1);
    }

    #[test]
    fn throttle_summary_waits_an_hour_from_the_first_refusal() {
        let summary = ThrottleSummary::default();
        let t = 1_000;
        summary.note("signin-user:ada", t);
        summary.note("signin-user:ada", t + 10);
        summary.note("signin-user:ada", t + 20);
        assert!(summary.drain(t + 20).is_empty());
        assert!(summary.drain(t + 3_599).is_empty());
        assert_eq!(
            summary.drain(t + 3_600),
            vec![("signin-user:ada".to_string(), 3)]
        );
        assert!(summary.drain(t + 10_000).is_empty());
    }

    #[test]
    fn throttle_summary_keeps_keys_apart() {
        let summary = ThrottleSummary::default();
        summary.note("b", 0);
        summary.note("a", 100);
        summary.note("b", 200);
        assert_eq!(summary.drain(3_600), vec![("b".to_string(), 2)]);
        assert_eq!(summary.drain(3_700), vec![("a".to_string(), 1)]);
    }

    #[test]
    fn throttle_summary_cuts_long_keys_on_a_char_boundary() {
        let summary = ThrottleSummary::default();
        let long = format!("signin-user:{}", "é".repeat(100));
        summary.note(&long, 0);
        summary.note(&long, 1);
        let drained = summary.drain(3_600);
        assert_eq!(drained.len(), 1);
        let (key, count) = &drained[0];
        assert_eq!(key.chars().count(), THROTTLE_KEY_CHARS);
        assert!(long.starts_with(key.as_str()));
        assert_eq!(*count, 2);
        summary.note("short", 0);
        assert_eq!(summary.drain(3_600), vec![("short".to_string(), 1)]);
    }

    #[test]
    fn throttle_summary_folds_keys_past_the_cap_into_overflow() {
        let summary = ThrottleSummary::default();
        for i in 0..THROTTLE_MAX_KEYS {
            summary.note(&format!("k{i:04}"), 0);
        }
        summary.note("extra-1", 5);
        summary.note("extra-2", 6);
        summary.note("k0000", 7); // already counted: stays its own
        let drained = summary.drain(3_700);
        assert_eq!(drained.len(), THROTTLE_MAX_KEYS + 1);
        assert!(drained.contains(&(THROTTLE_OVERFLOW_KEY.to_string(), 2)));
        assert!(drained.contains(&("k0000".to_string(), 2)));
        assert!(drained.iter().all(|(key, _)| !key.starts_with("extra")));
        // Drained: new keys are counted on their own again.
        summary.note("extra-3", 4_000);
        assert_eq!(summary.drain(7_600), vec![("extra-3".to_string(), 1)]);
    }

    #[test]
    fn actor_kinds_have_their_stored_names() {
        let kinds = [
            (ActorKind::User, "user"),
            (ActorKind::Admin, "admin"),
            (ActorKind::Directory, "directory"),
            (ActorKind::System, "system"),
            (ActorKind::Cli, "cli"),
            (ActorKind::Recovery, "recovery"),
        ];
        for (kind, name) in kinds {
            assert_eq!(kind.as_str(), name);
        }
        assert_eq!(AuditActor::system().kind, ActorKind::System);
        assert_eq!(AuditActor::cli().kind, ActorKind::Cli);
        assert_eq!(AuditActor::directory().kind, ActorKind::Directory);
    }

    #[test]
    fn event_builder_sets_targets() {
        let (user, device, vault) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let actor = AuditActor::user(user, None, None, None);
        let e = AuditEvent::new(actor.clone(), auth::DEVICE_REVOKED)
            .target_device(device, Some("phone".into()));
        assert_eq!(
            (
                e.target_kind,
                e.target_id,
                e.target_name.as_deref(),
                e.vault_id
            ),
            (Some("device"), Some(device), Some("phone"), None)
        );
        let e = AuditEvent::new(actor, super::vault::RULE_ADDED)
            .target("rule", None, Some("ops".into()))
            .vault(vault)
            .detail("a", 1)
            .detail("a", 2);
        assert_eq!(
            (e.target_kind, e.target_id, e.vault_id),
            (Some("rule"), None, Some(vault))
        );
        assert_eq!(e.details["a"], 2);
    }
}

//! SQLite (WAL) with a small, bounded connection pool. Async callers go
//! through [`Db::run`], which waits for a free slot *before* taking a thread
//! from tokio's blocking pool, then borrows a connection there.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use tokio::sync::Semaphore;

use crate::audit::{self, AuditActor, AuditEvent};
use crate::StoreError;

/// Most connections open at once. Further callers wait for one to come back.
pub const MAX_CONNECTIONS: usize = 16;

/// Numbered schema migrations; `PRAGMA user_version` is the count applied.
/// Each runs in its own transaction. Never edit a released entry: append.
pub const MIGRATIONS: &[&str] = &[
    // v1: slice 2 tables (spec §3.2), plus users.totp_last_step (a TOTP code
    // works once), refresh_history (rotated refresh token hashes, for reuse
    // detection and the one-time retry grace) and setup_tokens (first-run
    // setup and reset-admin links).
    r#"
    CREATE TABLE users (
        id BLOB PRIMARY KEY,
        username TEXT NOT NULL UNIQUE COLLATE NOCASE,
        password_hash TEXT,
        totp_secret BLOB,
        totp_last_step INTEGER,
        is_admin INTEGER NOT NULL DEFAULT 0,
        disabled INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE invites (
        token_hash BLOB PRIMARY KEY,
        user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        expires_at INTEGER NOT NULL,
        used_at INTEGER
    );
    CREATE TABLE devices (
        id BLOB PRIMARY KEY,
        user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        name TEXT NOT NULL,
        platform TEXT NOT NULL,
        refresh_hash BLOB UNIQUE,
        created_at INTEGER NOT NULL,
        last_seen_at INTEGER NOT NULL,
        last_ip TEXT,
        revoked_at INTEGER,
        passphrase_at INTEGER
    );
    CREATE INDEX devices_user ON devices(user_id);
    CREATE TABLE refresh_history (
        hash BLOB PRIMARY KEY,
        device_id BLOB NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
        retired_at INTEGER NOT NULL,
        grace_until INTEGER
    );
    CREATE INDEX refresh_history_device ON refresh_history(device_id);
    CREATE TABLE access_tokens (
        hash BLOB PRIMARY KEY,
        device_id BLOB NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
        expires_at INTEGER NOT NULL
    );
    CREATE INDEX access_tokens_device ON access_tokens(device_id);
    CREATE TABLE user_keys (
        user_id BLOB PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
        public_x25519 BLOB NOT NULL,
        public_ed25519 BLOB NOT NULL,
        wrapped_by_passphrase BLOB NOT NULL,
        wrapped_by_recovery BLOB NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE TABLE vaults (
        id BLOB PRIMARY KEY,
        owner_id BLOB NOT NULL,
        created_at INTEGER NOT NULL,
        deleted_at INTEGER
    );
    CREATE INDEX vaults_owner ON vaults(owner_id);
    CREATE TABLE grants (
        vault_id BLOB NOT NULL REFERENCES vaults(id) ON DELETE CASCADE,
        user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        role TEXT NOT NULL,
        scope TEXT NOT NULL,
        wrapped_vk BLOB NOT NULL,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (vault_id, user_id)
    );
    CREATE INDEX grants_user ON grants(user_id);
    CREATE TABLE records (
        vault_id BLOB NOT NULL REFERENCES vaults(id) ON DELETE CASCADE,
        id TEXT NOT NULL,
        rtype TEXT NOT NULL,
        schema INTEGER NOT NULL,
        seq INTEGER NOT NULL,
        envelope BLOB NOT NULL,
        deleted INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        PRIMARY KEY (vault_id, id)
    );
    CREATE UNIQUE INDEX records_seq ON records(vault_id, seq);
    CREATE TABLE vault_seq (
        vault_id BLOB PRIMARY KEY REFERENCES vaults(id) ON DELETE CASCADE,
        next_seq INTEGER NOT NULL
    );
    CREATE TABLE server_settings (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
    CREATE TABLE admin_sessions (
        hash BLOB PRIMARY KEY,
        user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        csrf TEXT NOT NULL,
        expires_at INTEGER NOT NULL,
        idle_at INTEGER NOT NULL
    );
    CREATE TABLE throttle (
        key TEXT PRIMARY KEY,
        failures INTEGER NOT NULL,
        locked_until INTEGER NOT NULL
    );
    CREATE TABLE setup_tokens (
        token_hash BLOB PRIMARY KEY,
        user_id BLOB REFERENCES users(id) ON DELETE CASCADE,
        expires_at INTEGER,
        used_at INTEGER
    );
    "#,
    // v2: `store_epoch` (sent with every /changes page): a random id for this
    // copy of the data; `halo-server restore` writes a new one.
    r#"
    INSERT OR IGNORE INTO server_settings (key, value)
        VALUES ('store_epoch', lower(hex(randomblob(16))));
    "#,
    // v3: shared vaults (slice 3, spec §5.1). Every slice 2 grant was an
    // owner's self-grant, so it becomes Manager with scope All on key
    // generation 1, with the credentials-all key derived from the vault key
    // (`cak_key_id` 1, no `wrapped_cak`). Existing logs are empty (legacy
    // vaults); existing records are on key generation 1.
    //
    // `rotation_due` and `admin_removed_at` hold the time they were set.
    // `rotations.touched_at` is the last request on the rotation, which is
    // abandoned an hour later.
    r#"
    ALTER TABLE vaults ADD COLUMN key_id INTEGER NOT NULL DEFAULT 1;
    ALTER TABLE vaults ADD COLUMN log_head_seq INTEGER;
    ALTER TABLE vaults ADD COLUMN log_head_hash BLOB;
    ALTER TABLE vaults ADD COLUMN rotation_due INTEGER;

    ALTER TABLE grants ADD COLUMN key_id INTEGER NOT NULL DEFAULT 1;
    ALTER TABLE grants ADD COLUMN cak_key_id INTEGER NOT NULL DEFAULT 1;
    ALTER TABLE grants ADD COLUMN wrapped_cak BLOB;
    ALTER TABLE grants ADD COLUMN admin_removed_at INTEGER;
    UPDATE grants SET role = 'manager', scope = '"all"';

    ALTER TABLE records ADD COLUMN owner_id BLOB;
    ALTER TABLE records ADD COLUMN key_id INTEGER NOT NULL DEFAULT 1;
    CREATE INDEX records_owner ON records(vault_id, owner_id) WHERE owner_id IS NOT NULL;

    CREATE TABLE grant_cks (
        vault_id BLOB NOT NULL,
        user_id BLOB NOT NULL,
        credential_id BLOB NOT NULL,
        sealed_ck BLOB NOT NULL,
        PRIMARY KEY (vault_id, user_id, credential_id),
        FOREIGN KEY (vault_id, user_id) REFERENCES grants(vault_id, user_id) ON DELETE CASCADE
    );
    CREATE TABLE vault_log (
        vault_id BLOB NOT NULL REFERENCES vaults(id) ON DELETE CASCADE,
        seq INTEGER NOT NULL,
        bytes BLOB NOT NULL,
        signer BLOB NOT NULL,
        kind TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (vault_id, seq)
    );
    CREATE TABLE rotations (
        id BLOB PRIMARY KEY,
        vault_id BLOB NOT NULL UNIQUE REFERENCES vaults(id) ON DELETE CASCADE,
        by_user BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        new_key_id INTEGER NOT NULL,
        base_seq INTEGER NOT NULL,
        started_at INTEGER NOT NULL,
        touched_at INTEGER NOT NULL
    );
    CREATE TABLE staged_records (
        rotation_id BLOB NOT NULL REFERENCES rotations(id) ON DELETE CASCADE,
        id TEXT NOT NULL,
        rtype TEXT NOT NULL,
        schema INTEGER NOT NULL,
        envelope BLOB NOT NULL,
        staged_from_seq INTEGER NOT NULL,
        PRIMARY KEY (rotation_id, id)
    );
    "#,
    // v4: LDAP / Active Directory (slice 4, spec §3.1, §5.4, §5.5).
    //
    // `users.source` is `local` | `ldap`; `directory_id` is the directory's
    // immutable id (unique); `disabled_by` is `admin` | `directory` while
    // `disabled = 1` (the `disabled` flag stays the single truth, so every
    // slice 1-3 query still works); `directory_state` is `active` |
    // `disabled` | `gone`. Existing disabled users were disabled by an admin.
    //
    // `user_groups` caches each directory user's groups (normalised DNs,
    // written at every directory check); `vault_rules` mirrors the live rules
    // of each vault's log (`role` is `viewer` | `editor`; `scope` is the JSON
    // `"all"` | `"none"` | `{"selected":[uuid,...]}`, the same text `grants`
    // uses; `admin_removed_at` is set when an admin deleted the rule);
    // `pending_grants.rule_ids` is a JSON array of rule uuids.
    // `grants.removed_reason` is `admin` | `directory` when `admin_removed_at`
    // is set (earlier removals were by an admin); `grants.via_rules` is a JSON
    // array of the rule uuids the member's latest `add`/`change` named, NULL
    // for a manual member (kept in step when entries are appended, instead of
    // replaying the log on every members listing).
    // `ldap_sync` holds the one row `put_sync_status` writes.
    r#"
    ALTER TABLE users ADD COLUMN source TEXT NOT NULL DEFAULT 'local';
    ALTER TABLE users ADD COLUMN directory_id TEXT;
    ALTER TABLE users ADD COLUMN directory_dn TEXT;
    ALTER TABLE users ADD COLUMN disabled_by TEXT;
    ALTER TABLE users ADD COLUMN directory_state TEXT;
    ALTER TABLE users ADD COLUMN directory_checked_at INTEGER;
    ALTER TABLE users ADD COLUMN admin_from_directory INTEGER NOT NULL DEFAULT 0;
    UPDATE users SET disabled_by = 'admin' WHERE disabled = 1;
    CREATE UNIQUE INDEX users_directory_id ON users(directory_id)
        WHERE directory_id IS NOT NULL;

    CREATE TABLE user_groups (
        user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        group_dn TEXT NOT NULL,
        PRIMARY KEY (user_id, group_dn)
    );
    CREATE INDEX user_groups_group ON user_groups(group_dn);
    CREATE TABLE totp_enrolments (
        token_hash BLOB PRIMARY KEY,
        user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        secret BLOB NOT NULL,
        expires_at INTEGER NOT NULL
    );
    CREATE TABLE ldap_sync (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        started_at INTEGER,
        finished_at INTEGER,
        outcome TEXT,
        counts TEXT,
        error TEXT,
        paused_gone INTEGER
    );
    CREATE TABLE vault_rules (
        vault_id BLOB NOT NULL REFERENCES vaults(id) ON DELETE CASCADE,
        rule_id BLOB NOT NULL,
        group_dn TEXT NOT NULL,
        group_name TEXT NOT NULL,
        role TEXT NOT NULL,
        scope TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        admin_removed_at INTEGER,
        PRIMARY KEY (vault_id, rule_id)
    );
    CREATE INDEX vault_rules_group ON vault_rules(group_dn);
    CREATE TABLE pending_grants (
        vault_id BLOB NOT NULL REFERENCES vaults(id) ON DELETE CASCADE,
        user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        role TEXT NOT NULL,
        scope TEXT NOT NULL,
        rule_ids TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (vault_id, user_id)
    );

    ALTER TABLE grants ADD COLUMN removed_reason TEXT;
    ALTER TABLE grants ADD COLUMN via_rules TEXT;
    UPDATE grants SET removed_reason = 'admin' WHERE admin_removed_at IS NOT NULL;
    "#,
    // v5: a manual removal sticks while the user still matches a rule.
    r#"
    CREATE TABLE rule_exclusions (
        vault_id   BLOB NOT NULL,
        user_id    BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (vault_id, user_id)
    );
    "#,
    // v6: wrong codes an in-app TOTP enrolment has survived.
    r#"
    ALTER TABLE totp_enrolments ADD COLUMN wrong_codes INTEGER NOT NULL DEFAULT 0;
    "#,
    // v7: recovery and audit (slice 5, spec §6.1, §7.1).
    r#"
    CREATE TABLE audit_log (
        seq INTEGER PRIMARY KEY,
        time INTEGER NOT NULL,
        actor_kind TEXT NOT NULL,
        actor_id BLOB,
        actor_name TEXT,
        ip TEXT,
        device_id BLOB,
        event TEXT NOT NULL,
        target_kind TEXT,
        target_id BLOB,
        target_name TEXT,
        vault_id BLOB,
        details TEXT NOT NULL,
        prev_hash BLOB NOT NULL,
        hash BLOB NOT NULL
    );
    CREATE INDEX audit_log_time ON audit_log(time);
    CREATE INDEX audit_log_actor ON audit_log(actor_id);
    CREATE INDEX audit_log_target ON audit_log(target_id);
    CREATE INDEX audit_log_vault ON audit_log(vault_id);
    CREATE INDEX audit_log_event ON audit_log(event);
    CREATE TABLE recovery_keys (
        id INTEGER PRIMARY KEY,
        public_x25519 BLOB NOT NULL,
        public_ed25519 BLOB NOT NULL,
        successor_statement BLOB,
        created_by BLOB NOT NULL,
        created_at INTEGER NOT NULL,
        replaced_at INTEGER
    );
    CREATE TABLE recovery_holders (
        user_id BLOB PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
        sealed_seed BLOB,
        key_id INTEGER,
        flagged_by BLOB,
        flagged_at INTEGER NOT NULL,
        confirmed_by BLOB,
        confirmed_at INTEGER
    );
    CREATE TABLE recovery_requests (
        id BLOB PRIMARY KEY,
        user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        public_x25519 BLOB NOT NULL,
        public_ed25519 BLOB NOT NULL,
        wrapped_by_passphrase BLOB NOT NULL,
        wrapped_by_recovery BLOB NOT NULL,
        device_id BLOB,
        ip TEXT,
        created_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL,
        state TEXT NOT NULL,
        decided_by BLOB,
        decided_at INTEGER,
        statement BLOB
    );
    CREATE UNIQUE INDEX recovery_requests_open ON recovery_requests(user_id) WHERE state = 'open';
    CREATE TABLE vault_escrow (
        vault_id BLOB PRIMARY KEY,
        key_id INTEGER NOT NULL,
        cak_key_id INTEGER NOT NULL,
        recovery_key_id INTEGER NOT NULL,
        sealed_vk BLOB NOT NULL,
        sealed_cak BLOB NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE TABLE pending_recovers (
        vault_id BLOB NOT NULL,
        user_id BLOB NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        request_id BLOB NOT NULL,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (vault_id, user_id)
    );
    CREATE TABLE recovery_proofs (
        token_hash BLOB PRIMARY KEY,
        recovery_key_id INTEGER NOT NULL,
        expires_at INTEGER NOT NULL
    );
    CREATE TABLE recovery_challenges (
        nonce BLOB PRIMARY KEY,
        device_id BLOB NOT NULL,
        expires_at INTEGER NOT NULL
    );
    ALTER TABLE user_keys ADD COLUMN reset_at INTEGER;
    ALTER TABLE user_keys ADD COLUMN key_reset_statement BLOB;
    ALTER TABLE users ADD COLUMN recovery_admin INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE vaults ADD COLUMN recovery TEXT NOT NULL DEFAULT 'never';
    "#,
    // v8: distinguish directory checks even within one clock tick.
    "ALTER TABLE users ADD COLUMN directory_revision INTEGER NOT NULL DEFAULT 0;",
];

/// The schema version that created `audit_log`.
pub(crate) const AUDIT_SINCE: u32 = 7;

/// The `server_settings` key `halo-server restore` leaves in a restored
/// database too old to hold audit rows; [`Db::open`] turns it into
/// `server.restored`.
pub(crate) const RESTORED_MARKER: &str = "restored_from";

/// Opens a connection with the server's pragmas (WAL, foreign keys, busy wait).
/// A database it creates is owner-only (0600) on Unix, as backups are; SQLite
/// gives the `-wal` and `-shm` files the database file's mode.
pub fn open_connection(path: &Path) -> Result<Connection, StoreError> {
    #[cfg(unix)]
    create_private_if_missing(path)?;
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(conn)
}

/// Creates an empty owner-only file at `path` unless something is there.
#[cfg(unix)]
fn create_private_if_missing(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Err(err) if err.kind() != std::io::ErrorKind::AlreadyExists => Err(err),
        _ => Ok(()),
    }
}

/// Opens the database for `halo-server audit verify` without writing:
/// read-only, so no migration runs and a restore marker stays for the
/// server to record. Refuses a schema older than the audit log
/// ([`StoreError::TooOld`]) or newer than this build
/// ([`StoreError::TooNew`]).
pub fn open_read_only(path: &Path) -> Result<Connection, StoreError> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "query_only", "ON")?;
    let found: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let supported = u32::try_from(MIGRATIONS.len()).unwrap_or(u32::MAX);
    if found > supported {
        return Err(StoreError::TooNew { found, supported });
    }
    if found < AUDIT_SINCE {
        return Err(StoreError::TooOld {
            found,
            needed: AUDIT_SINCE,
        });
    }
    Ok(conn)
}

/// Applies the migrations `conn` hasn't seen. Returns the resulting version.
///
/// Each step runs in a write (`IMMEDIATE`) transaction that re-reads
/// `user_version` first, so the CLI and a running server can't both apply
/// the same migration.
///
/// Migrating an existing database (one past v0) appends `server.migrated`
/// (`{ "from", "to" }`, actor `system`) in the same transaction as the last
/// step, once the audit table exists (v7 creates it). A fresh database
/// records nothing. The time is the system clock's: no server clock exists
/// yet.
pub fn migrate(conn: &mut Connection) -> Result<u32, StoreError> {
    migrate_recording(conn).map(|(version, _)| version)
}

/// [`migrate`], also returning the `seq` of the `server.migrated` row it
/// wrote, if it wrote one.
fn migrate_recording(conn: &mut Connection) -> Result<(u32, Option<i64>), StoreError> {
    let mut migrated = None;
    let supported = u32::try_from(MIGRATIONS.len()).unwrap_or(u32::MAX);
    let mut from: Option<u32> = None;
    loop {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let found: u32 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if found > supported {
            return Err(StoreError::TooNew { found, supported });
        }
        let Some(sql) = MIGRATIONS.get(found as usize) else {
            return Ok((supported, migrated));
        };
        let version = found + 1;
        let from = *from.get_or_insert(found);
        let step = || -> rusqlite::Result<()> {
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", version)?;
            Ok(())
        };
        step().map_err(|source| StoreError::Migration { version, source })?;
        if version == supported && from > 0 && version >= AUDIT_SINCE {
            let event = AuditEvent::new(AuditActor::system(), audit::server::SERVER_MIGRATED)
                .detail("from", from)
                .detail("to", version);
            migrated = Some(crate::store::audit::append(
                &tx,
                &event,
                crate::Clock::now(&crate::SystemClock),
            )?);
        }
        tx.commit()
            .map_err(|source| StoreError::Migration { version, source })?;
    }
}

/// Appends `server.restored` (actor `cli`, `backup` = the marker's value) if
/// `halo-server restore` left a [`RESTORED_MARKER`], and deletes the marker
/// in the same transaction. Returns the new row's `seq`. Runs after the
/// migrations, so the audit table exists.
fn record_restored(conn: &mut Connection) -> Result<Option<i64>, StoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let backup: Option<String> = tx
        .query_row(
            "SELECT value FROM server_settings WHERE key = ?1",
            [RESTORED_MARKER],
            |row| row.get(0),
        )
        .optional()?;
    let Some(backup) = backup else {
        return Ok(None);
    };
    tx.execute(
        "DELETE FROM server_settings WHERE key = ?1",
        [RESTORED_MARKER],
    )?;
    let event =
        AuditEvent::new(AuditActor::cli(), audit::server::SERVER_RESTORED).detail("backup", backup);
    let seq = crate::store::audit::append(&tx, &event, crate::Clock::now(&crate::SystemClock))?;
    tx.commit()?;
    Ok(Some(seq))
}

/// A cloneable handle to the database file and its connections.
#[derive(Clone)]
pub struct Db {
    inner: Arc<DbInner>,
}

struct DbInner {
    path: PathBuf,
    pool: Mutex<Pool>,
    returned: Condvar,
    /// Slots for [`Db::run`]: waiting here holds no thread.
    slots: Arc<Semaphore>,
    /// The first `server.migrated` or `server.restored` row [`Db::open`]
    /// wrote, if it wrote one.
    migrated_seq: Option<i64>,
}

struct Pool {
    idle: Vec<Connection>,
    /// Connections open, idle or lent out.
    open: usize,
}

impl std::fmt::Debug for Db {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Db")
            .field("path", &self.inner.path)
            .finish()
    }
}

/// A connection out of the pool, handed back when dropped, so a panic in
/// [`Db::run_blocking`]'s `f` still frees its slot.
struct CheckedOut<'a> {
    db: &'a Db,
    conn: Option<Connection>,
}

impl Drop for CheckedOut<'_> {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.db.give_back(conn);
        }
    }
}

impl Db {
    /// Opens (creating if needed) the database and runs migrations.
    pub fn open(path: &Path) -> Result<Db, StoreError> {
        let mut conn = open_connection(path)?;
        let (_, migrated) = migrate_recording(&mut conn)?;
        let restored = record_restored(&mut conn)?;
        let migrated_seq = migrated.or(restored);
        Ok(Db {
            inner: Arc::new(DbInner {
                path: path.to_path_buf(),
                pool: Mutex::new(Pool {
                    idle: vec![conn],
                    open: 1,
                }),
                returned: Condvar::new(),
                slots: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
                migrated_seq,
            }),
        })
    }

    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// The `seq` of the first `server.migrated` or `server.restored` audit
    /// row this handle's [`Db::open`] wrote, if opening migrated an existing
    /// database or consumed a restore marker. The
    /// [`crate::audit::Tailer`] starts just below it.
    pub fn migrated_audit_seq(&self) -> Option<i64> {
        self.inner.migrated_seq
    }

    fn pool(&self) -> MutexGuard<'_, Pool> {
        match self.inner.pool.lock() {
            Ok(pool) => pool,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// An idle connection, a new one while fewer than [`MAX_CONNECTIONS`]
    /// are open, or (blocking) the next one given back.
    fn take(&self) -> Result<Connection, StoreError> {
        let mut pool = self.pool();
        loop {
            if let Some(conn) = pool.idle.pop() {
                return Ok(conn);
            }
            if pool.open < MAX_CONNECTIONS {
                pool.open += 1;
                drop(pool);
                return open_connection(&self.inner.path).inspect_err(|_| {
                    self.pool().open -= 1;
                    self.inner.returned.notify_one();
                });
            }
            pool = match self.inner.returned.wait(pool) {
                Ok(pool) => pool,
                Err(poisoned) => poisoned.into_inner(),
            };
        }
    }

    /// Keeps the connection unless a transaction was left open on it.
    fn give_back(&self, conn: Connection) {
        let mut pool = self.pool();
        if conn.is_autocommit() {
            pool.idle.push(conn);
        } else {
            pool.open -= 1;
            drop(pool);
            drop(conn);
        }
        self.inner.returned.notify_one();
    }

    /// Runs `f` with a pooled connection on the current thread (blocking
    /// while all [`MAX_CONNECTIONS`] are in use). For the CLI and for code
    /// already on a blocking thread; never call it from inside `f` of
    /// another `run`.
    pub fn run_blocking<T, E>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, E>,
    ) -> Result<T, E>
    where
        E: From<StoreError>,
    {
        let mut checked_out = CheckedOut {
            db: self,
            conn: Some(self.take()?),
        };
        let conn = checked_out.conn.as_mut().expect("set just above");
        f(conn)
    }

    /// Runs `f` with a pooled connection on tokio's blocking pool. Callers
    /// beyond [`MAX_CONNECTIONS`] wait their turn (in order) without
    /// holding a thread.
    pub async fn run<T, E, F>(&self, f: F) -> Result<T, E>
    where
        F: FnOnce(&mut Connection) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<StoreError> + Send + 'static,
    {
        let permit = self
            .inner
            .slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| E::from(StoreError::Worker(e.to_string())))?;
        let db = self.clone();
        tokio::task::spawn_blocking(move || {
            // Cancellation of the caller cannot stop a running blocking job.
            let _permit = permit;
            db.run_blocking(f)
        })
        .await
        .map_err(|e| E::from(StoreError::Worker(e.to_string())))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancelled_request_keeps_db_slot_until_worker_exits() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("halo.db")).unwrap();
        let slots = db.inner.slots.clone();
        let (started, running) = tokio::sync::oneshot::channel();
        let (release, wait) = tokio::sync::oneshot::channel::<()>();
        let caller = tokio::spawn(async move {
            db.run(move |_| {
                started.send(()).unwrap();
                let _ = wait.blocking_recv();
                Ok::<_, StoreError>(())
            })
            .await
        });
        running.await.unwrap();
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        assert_eq!(slots.available_permits(), MAX_CONNECTIONS - 1);
        release.send(()).unwrap();
        let _all = slots.acquire_many(MAX_CONNECTIONS as u32).await.unwrap();
    }

    /// `halo.db` holds password hashes and TOTP secrets, like the backups:
    /// a fresh database and SQLite's sidecars are owner-only.
    #[cfg(unix)]
    #[test]
    fn a_new_database_and_its_sidecars_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.db");
        let db = Db::open(&path).unwrap();
        let _hold = db.take().unwrap();
        for name in ["halo.db", "halo.db-wal", "halo.db-shm"] {
            let mode = std::fs::metadata(dir.path().join(name))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "{name}");
        }
    }

    /// A panic inside `f` still hands the connection back: losing a slot
    /// per panic would leave every later caller waiting once all are gone.
    #[test]
    fn a_panic_returns_its_connection_to_the_pool() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("halo.db")).unwrap();
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            db.run_blocking(|_| -> Result<(), StoreError> { panic!("boom") })
        }));
        assert!(panicked.is_err());
        let pool = db.pool();
        assert_eq!((pool.open, pool.idle.len()), (1, 1));
    }

    #[test]
    fn migrations_create_every_table_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.db");
        let db = Db::open(&path).unwrap();
        let tables: Vec<String> = db
            .run_blocking(|conn| -> Result<_, StoreError> {
                let mut stmt = conn
                    .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")?;
                let rows = stmt.query_map([], |row| row.get(0))?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .unwrap();
        for table in [
            "access_tokens",
            "admin_sessions",
            "audit_log",
            "pending_recovers",
            "recovery_challenges",
            "recovery_holders",
            "recovery_keys",
            "recovery_proofs",
            "recovery_requests",
            "vault_escrow",
            "devices",
            "grant_cks",
            "grants",
            "invites",
            "records",
            "refresh_history",
            "rotations",
            "server_settings",
            "setup_tokens",
            "staged_records",
            "ldap_sync",
            "pending_grants",
            "rule_exclusions",
            "throttle",
            "totp_enrolments",
            "user_groups",
            "user_keys",
            "users",
            "vault_log",
            "vault_rules",
            "vault_seq",
            "vaults",
        ] {
            assert!(tables.iter().any(|t| t == table), "missing {table}");
        }
        drop(db);
        // Reopening applies nothing new.
        let mut conn = open_connection(&path).unwrap();
        assert_eq!(migrate(&mut conn).unwrap(), MIGRATIONS.len() as u32);
        let mode: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
    }

    #[test]
    fn a_newer_schema_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.db");
        let conn = open_connection(&path).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
        drop(conn);
        assert!(matches!(
            Db::open(&path),
            Err(StoreError::TooNew { found: 99, .. })
        ));
    }

    #[test]
    fn data_written_under_v1_survives_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.db");
        {
            // A database left at v1 (before `store_epoch`).
            let conn = open_connection(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
            conn.execute(
                "INSERT INTO users (id, username, is_admin, created_at) VALUES (?1, 'ada', 1, 5)",
                [uuid::Uuid::new_v4()],
            )
            .unwrap();
        }
        // Migrate the v1 database, then reopen it and check the original data.
        let mut other = open_connection(&path).unwrap();
        assert_eq!(migrate(&mut other).unwrap(), MIGRATIONS.len() as u32);
        let db = Db::open(&path).unwrap();
        let users = db
            .run_blocking(|conn| crate::store::list_users(conn))
            .unwrap();
        assert_eq!(users.len(), 1);
        assert_eq!(
            (users[0].username.as_str(), users[0].is_admin),
            ("ada", true)
        );
        // v2 gave it a store epoch, which reopening keeps.
        let epoch = db
            .run_blocking(|conn| crate::store::store_epoch(conn))
            .unwrap();
        assert_eq!(epoch.len(), 32);
        drop(db);
        let db = Db::open(&path).unwrap();
        assert_eq!(
            db.run_blocking(|conn| crate::store::store_epoch(conn))
                .unwrap(),
            epoch
        );
    }

    #[test]
    fn a_slice_2_database_migrates_to_v3_keeping_its_vaults_grants_and_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.db");
        let (ada, vault) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        {
            // A database left at v2, with one vault, its owner's grant and
            // two records.
            let conn = open_connection(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.execute_batch(MIGRATIONS[1]).unwrap();
            conn.pragma_update(None, "user_version", 2).unwrap();
            conn.execute(
                "INSERT INTO users (id, username, created_at) VALUES (?1, 'ada', 1)",
                [ada],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO vaults (id, owner_id, created_at) VALUES (?1, ?2, 2)",
                rusqlite::params![vault, ada],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO vault_seq (vault_id, next_seq) VALUES (?1, 3)",
                [vault],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at)
                 VALUES (?1, ?2, 'manager', '\"all\"', x'0a0b', 2)",
                rusqlite::params![vault, ada],
            )
            .unwrap();
            for (id, seq) in [("a", 1), ("b", 2)] {
                conn.execute(
                    "INSERT INTO records
                     (vault_id, id, rtype, schema, seq, envelope, deleted, updated_at)
                     VALUES (?1, ?2, 'host', 1, ?3, x'ff', 0, 3)",
                    rusqlite::params![vault, id, seq],
                )
                .unwrap();
            }
        }
        let db = Db::open(&path).unwrap();
        db.run_blocking(|conn| -> Result<(), StoreError> {
            let version: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
            assert_eq!(version, MIGRATIONS.len() as u32);

            let vault_row = crate::store::get_vault(conn, vault)?.unwrap();
            assert_eq!(
                (
                    vault_row.owner_id,
                    vault_row.created_at,
                    vault_row.deleted_at
                ),
                (ada, 2, None)
            );
            assert_eq!(
                (vault_row.key_id, vault_row.rotation_due, vault_row.log_head),
                (1, None, None)
            );
            assert_eq!(crate::store::vault_head(conn, vault)?, 2);

            let grant = crate::store::grant_for(conn, vault, ada)?.unwrap();
            assert_eq!(
                (grant.role, grant.scope.clone()),
                (halo_server_api::Role::Manager, halo_server_api::Scope::All)
            );
            assert_eq!(grant.wrapped_vk, vec![0x0a, 0x0b]);
            assert_eq!((grant.key_id, grant.cak_key_id), (1, 1));
            assert_eq!((grant.wrapped_cak, grant.wrapped_cks), (None, vec![]));
            let removed: Option<i64> = conn.query_row(
                "SELECT admin_removed_at FROM grants WHERE vault_id = ?1",
                [vault],
                |r| r.get(0),
            )?;
            assert_eq!(removed, None);

            let page = crate::store::changes(
                conn,
                vault,
                &crate::access::Caller::manager(uuid::Uuid::nil()),
                0,
                10,
            )?;
            let view: Vec<_> = page
                .records
                .iter()
                .map(|r| {
                    (
                        r.id.as_str(),
                        r.seq,
                        r.key_id,
                        r.envelope.as_bytes().to_vec(),
                    )
                })
                .collect();
            assert_eq!(view, [("a", 1, 1, vec![0xff]), ("b", 2, 1, vec![0xff])]);
            let owners: i64 = conn.query_row(
                "SELECT COUNT(*) FROM records WHERE owner_id IS NOT NULL",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(owners, 0);

            assert!(crate::store::load_log(conn, vault)?.is_empty());
            for table in ["vault_log", "grant_cks", "rotations", "staged_records"] {
                let rows: i64 =
                    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?;
                assert_eq!(rows, 0, "{table}");
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_v6_database_migrates_to_current_keeping_users_and_vaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.db");
        let (ada, vault) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        {
            let conn = open_connection(&path).unwrap();
            for sql in &MIGRATIONS[..6] {
                conn.execute_batch(sql).unwrap();
            }
            conn.pragma_update(None, "user_version", 6).unwrap();
            conn.execute(
                "INSERT INTO users (id, username, is_admin, disabled, created_at)
                 VALUES (?1, 'ada', 1, 0, 1)",
                rusqlite::params![ada],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO vaults (id, owner_id, created_at) VALUES (?1, ?2, 2)",
                rusqlite::params![vault, ada],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO user_keys (user_id, public_x25519, public_ed25519,
                                        wrapped_by_passphrase, wrapped_by_recovery, updated_at)
                 VALUES (?1, x'01', x'02', x'03', x'04', 3)",
                rusqlite::params![ada],
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        db.run_blocking(|conn| -> Result<(), StoreError> {
            let version: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
            assert_eq!(version, MIGRATIONS.len() as u32);
            let (name, admin, recovery_admin): (String, i64, i64) = conn.query_row(
                "SELECT username, is_admin, recovery_admin FROM users",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            assert_eq!((name.as_str(), admin, recovery_admin), ("ada", 1, 0));
            let revision: i64 =
                conn.query_row("SELECT directory_revision FROM users", [], |r| r.get(0))?;
            assert_eq!(revision, 0);
            let recovery: String =
                conn.query_row("SELECT recovery FROM vaults", [], |r| r.get(0))?;
            assert_eq!(recovery, "never");
            let (x, reset_at, statement): (Vec<u8>, Option<i64>, Option<Vec<u8>>) = conn
                .query_row(
                    "SELECT public_x25519, reset_at, key_reset_statement FROM user_keys",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?;
            assert_eq!((x, reset_at, statement), (vec![1], None, None));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn migrating_an_existing_database_records_server_migrated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.db");
        {
            let conn = open_connection(&path).unwrap();
            for sql in &MIGRATIONS[..6] {
                conn.execute_batch(sql).unwrap();
            }
            conn.pragma_update(None, "user_version", 6).unwrap();
        }
        let db = Db::open(&path).unwrap();
        let rows = db
            .run_blocking(|conn| crate::store::audit::rows_after(conn, 0, 100))
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event, "server.migrated");
        assert_eq!(rows[0].actor_kind, "system");
        let details: serde_json::Value = serde_json::from_str(&rows[0].details).unwrap();
        assert_eq!(
            details,
            serde_json::json!({ "from": 6, "to": MIGRATIONS.len() })
        );
        assert_eq!(db.migrated_audit_seq(), Some(1));
        drop(db);
        // Reopening at the current version records nothing more.
        let db = Db::open(&path).unwrap();
        let count = db
            .run_blocking(|conn| crate::store::audit::max_seq(conn))
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(db.migrated_audit_seq(), None);
    }

    #[test]
    fn a_fresh_database_records_no_migration() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("halo.db")).unwrap();
        let count = db
            .run_blocking(|conn| crate::store::audit::max_seq(conn))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn a_v3_database_migrates_to_v4_keeping_users_and_marking_disabled_ones_admin() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.db");
        let (ada, bob, vault) = (
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
        );
        {
            let conn = open_connection(&path).unwrap();
            for sql in &MIGRATIONS[..3] {
                conn.execute_batch(sql).unwrap();
            }
            conn.pragma_update(None, "user_version", 3).unwrap();
            for (id, name, admin, disabled) in [(ada, "ada", 1, 0), (bob, "bob", 0, 1)] {
                conn.execute(
                    "INSERT INTO users (id, username, is_admin, disabled, created_at)
                     VALUES (?1, ?2, ?3, ?4, 1)",
                    rusqlite::params![id, name, admin, disabled],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO vaults (id, owner_id, created_at) VALUES (?1, ?2, 2)",
                rusqlite::params![vault, ada],
            )
            .unwrap();
            for (user, removed) in [(ada, None), (bob, Some(7))] {
                conn.execute(
                    "INSERT INTO grants (vault_id, user_id, role, scope, wrapped_vk, created_at,
                                         admin_removed_at)
                     VALUES (?1, ?2, 'viewer', '\"all\"', x'01', 2, ?3)",
                    rusqlite::params![vault, user, removed],
                )
                .unwrap();
            }
        }
        let db = Db::open(&path).unwrap();
        db.run_blocking(|conn| -> Result<(), StoreError> {
            let version: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
            assert_eq!(version, MIGRATIONS.len() as u32);
            let users = crate::store::list_users(conn)?;
            let view: Vec<_> = users
                .iter()
                .map(|u| {
                    (
                        u.username.as_str(),
                        u.is_admin,
                        u.disabled,
                        u.source,
                        u.disabled_by,
                        u.directory_state,
                        u.admin_from_directory,
                    )
                })
                .collect();
            assert_eq!(
                view,
                [
                    (
                        "ada",
                        true,
                        false,
                        halo_server_api::AccountSource::Local,
                        None,
                        None,
                        false
                    ),
                    (
                        "bob",
                        false,
                        true,
                        halo_server_api::AccountSource::Local,
                        Some(crate::store::DisabledBy::Admin),
                        None,
                        false
                    ),
                ]
            );
            let members = crate::store::list_members(conn, vault)?;
            let reasons: Vec<_> = members
                .iter()
                .map(|m| (m.admin_removed, m.removed_reason, m.via_rules.len()))
                .collect();
            assert_eq!(
                reasons,
                [
                    (false, None, 0),
                    (true, Some(halo_server_api::RemovedReason::Admin), 0)
                ]
            );
            for table in [
                "user_groups",
                "totp_enrolments",
                "ldap_sync",
                "vault_rules",
                "pending_grants",
            ] {
                let rows: i64 =
                    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?;
                assert_eq!(rows, 0, "{table}");
            }
            Ok(())
        })
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_pool_never_opens_more_than_its_limit() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("halo.db")).unwrap();
        let busy = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let peak = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..(MAX_CONNECTIONS * 4) {
            let (db, busy, peak) = (db.clone(), busy.clone(), peak.clone());
            handles.push(tokio::spawn(async move {
                db.run(move |_conn| -> Result<(), StoreError> {
                    use std::sync::atomic::Ordering::SeqCst;
                    let now = busy.fetch_add(1, SeqCst) + 1;
                    peak.fetch_max(now, SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    busy.fetch_sub(1, SeqCst);
                    Ok(())
                })
                .await
            }));
        }
        for handle in handles {
            handle.await.unwrap().unwrap();
        }
        let peak = peak.load(std::sync::atomic::Ordering::SeqCst);
        assert!((1..=MAX_CONNECTIONS).contains(&peak), "peak {peak}");
        assert!(db.pool().open <= MAX_CONNECTIONS);
    }

    #[tokio::test]
    async fn run_uses_the_blocking_pool_and_reuses_connections() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("halo.db")).unwrap();
        let mut handles = Vec::new();
        for i in 0..20i64 {
            let db = db.clone();
            handles.push(tokio::spawn(async move {
                db.run(move |conn| -> Result<i64, StoreError> {
                    Ok(conn.query_row("SELECT ?1 + 1", [i], |row| row.get(0))?)
                })
                .await
            }));
        }
        for (i, handle) in handles.into_iter().enumerate() {
            assert_eq!(handle.await.unwrap().unwrap(), i as i64 + 1);
        }
        let pool = db.pool();
        assert!((1..=MAX_CONNECTIONS).contains(&pool.idle.len()));
        assert_eq!(pool.idle.len(), pool.open);
    }
}

//! Consistent SQLite online backups: on demand (`halo-server backup <path>`,
//! "Back up now") and nightly into `<data>/backups`, keeping the newest
//! `backup_keep`.
//!
//! Backups hold password hashes and TOTP secrets in the clear, so files are
//! created owner-only (0600) and `<data>/backups` is 0700.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{Local, NaiveDateTime, TimeZone};
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};

use crate::audit::{self, AuditActor, AuditEvent};
use crate::{AppState, DataDir, Db, StoreError};

const PREFIX: &str = "halo-";
const SUFFIX: &str = ".db";

/// One backup file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupInfo {
    pub path: PathBuf,
    pub size: u64,
    /// Unix seconds, from the file's modification time.
    pub created_at: i64,
}

/// Copies the live database to `dest` with SQLite's online backup API,
/// through a temporary `<dest>.partial` (an older one left by a crash is
/// replaced) renamed into place. The copy is taken in one step, a consistent
/// snapshot that writers can't restart (WAL readers don't block them).
/// Returns the size in bytes.
pub fn backup_to(db: &Db, dest: &Path) -> Result<u64, StoreError> {
    let partial = dest.with_extension("partial");
    match std::fs::remove_file(&partial) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    create_private(&partial)?;
    let copied = db.run_blocking(|conn| -> Result<(), StoreError> {
        let mut out = Connection::open(&partial)?;
        let backup = Backup::new(conn, &mut out)?;
        loop {
            match backup.step(-1)? {
                StepResult::Done => return Ok(()),
                // Retry: a lock was briefly unavailable.
                _ => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    });
    if let Err(e) = copied {
        let _ = std::fs::remove_file(&partial);
        return Err(e);
    }
    std::fs::rename(&partial, dest)?;
    Ok(std::fs::metadata(dest)?.len())
}

/// `halo-server restore <backup>`, with the server stopped: takes the live
/// database for itself ([`hold_live`]; refuses with
/// [`StoreError::DatabaseInUse`] while anything else has it open, changing
/// nothing), checks the backup, copies it to `<data>/halo.db.restoring`,
/// gives it a new store epoch (so every device starts over, whatever its
/// cursor) and only then renames it over `<data>/halo.db`, after removing the
/// old database's `-wal` (already folded in) and `-shm`. Returns the new
/// epoch.
pub fn restore(source: &Path, data: &DataDir) -> Result<String, StoreError> {
    let live = data.db_path();
    let staged = live.with_extension("db.restoring");
    // Held until the swap is done, so no server opens the old file meanwhile.
    let held = hold_live(&live)?;
    let remove = |path: &Path| match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    let sidecars = |db: &Path| -> std::io::Result<()> {
        for suffix in ["-wal", "-shm"] {
            let mut name = db.as_os_str().to_owned();
            name.push(suffix);
            remove(Path::new(&name))?;
        }
        Ok(())
    };
    remove(&staged)?;
    sidecars(&staged)?;
    create_private(&staged)?;
    let epoch = (|| -> Result<String, StoreError> {
        let from = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| StoreError::NotABackup(source.to_path_buf()))?;
        let tables: i64 = from
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'
                 AND name IN ('users', 'devices', 'vaults', 'records', 'server_settings')",
                [],
                |row| row.get(0),
            )
            .map_err(|_| StoreError::NotABackup(source.to_path_buf()))?;
        if tables != 5 {
            return Err(StoreError::NotABackup(source.to_path_buf()));
        }
        {
            let mut out = Connection::open(&staged)?;
            let backup = Backup::new(&from, &mut out)?;
            while backup.step(-1)? != StepResult::Done {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        // Not migrated here: the server does that when it starts, so an older
        // image can still restore its own backup (a downgrade).
        let conn = crate::db::open_connection(&staged)?;
        let found: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let supported = u32::try_from(crate::db::MIGRATIONS.len()).unwrap_or(u32::MAX);
        if found > supported {
            return Err(StoreError::TooNew { found, supported });
        }
        let epoch = crate::store::new_store_epoch(&conn)?;
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        conn.close().map_err(|(_, e)| e)?;
        Ok(epoch)
    })();
    let epoch = match epoch {
        Ok(epoch) => epoch,
        Err(e) => {
            let _ = remove(&staged);
            let _ = sidecars(&staged);
            return Err(e);
        }
    };
    if let Some(conn) = &held {
        // Out of WAL mode, still holding the lock: SQLite removes the (empty)
        // WAL itself, and closing `held` after the swap won't delete the path
        // `halo.db-wal`, which belongs to the new database by then. The
        // server turns WAL back on when it opens a file.
        conn.query_row("PRAGMA journal_mode = DELETE", [], |_| Ok(()))?;
        conn.execute_batch("BEGIN EXCLUSIVE; COMMIT;")?;
    }
    sidecars(&live)?;
    std::fs::rename(&staged, &live)?;
    sidecars(&staged)?;
    drop(held);
    // The restore is done: a failure to say so in the audit log is reported,
    // not an error (the database is already the backup).
    if let Err(e) = note_restored(&live, source) {
        eprintln!("Restored, but could not record server.restored in the audit log: {e}");
    }
    Ok(epoch)
}

/// Records the restore in the restored database at `live` (spec §6.2): a
/// `server.restored` event (actor `cli`, `backup` = the backup's file name)
/// if the database is at schema v7 or later. An older backup has no audit
/// table yet (the server migrates it when it starts), so it gets the
/// [`crate::db::RESTORED_MARKER`] setting instead, which [`Db::open`] turns
/// into the event, and a line says so.
fn note_restored(live: &Path, source: &Path) -> Result<(), StoreError> {
    let backup = source
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut conn = crate::db::open_connection(live)?;
    let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if version >= crate::db::AUDIT_SINCE {
        let event = AuditEvent::new(AuditActor::cli(), audit::server::SERVER_RESTORED)
            .detail("backup", backup);
        crate::store::audit::append(&tx, &event, crate::Clock::now(&crate::SystemClock))?;
        tx.commit()?;
    } else {
        tx.execute(
            "INSERT INTO server_settings (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            rusqlite::params![crate::db::RESTORED_MARKER, backup],
        )?;
        tx.commit()?;
        println!(
            "The backup is from an older schema (v{version}): server.restored will be recorded at the next start."
        );
    }
    conn.close().map_err(|(_, e)| e)?;
    Ok(())
}

/// Opens the live database (if there is one) and holds it exclusively: fails
/// with [`StoreError::DatabaseInUse`] when any other connection has it open,
/// even one idle between transactions, in this process or another (a server in
/// a second container sharing the volume included: these are `fcntl` locks).
///
/// Every WAL connection keeps a shared lock on the database file while it is
/// open, and a connection in `locking_mode=EXCLUSIVE` needs the exclusive
/// lock as soon as it reads, so with no busy wait the first read fails at
/// once if anyone else is connected. Holding it, the WAL is checkpointed into
/// the database file, so removing the sidecars afterwards loses nothing even
/// if the final rename fails. Drop the connection to release it.
///
/// A live file SQLite can't read as a database (damaged) isn't held: there is
/// nothing to keep, and restoring a backup over it is the point.
pub fn hold_live(live: &Path) -> Result<Option<Connection>, StoreError> {
    if !live.exists() {
        return Ok(None);
    }
    let conn = Connection::open_with_flags(
        live,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::ZERO)?;
    let held = (|| -> rusqlite::Result<bool> {
        conn.query_row("PRAGMA locking_mode = EXCLUSIVE", [], |_| Ok(()))?;
        // The first read takes the exclusive lock (WAL), the write makes sure
        // of it in any journal mode.
        conn.execute_batch("BEGIN EXCLUSIVE; COMMIT;")?;
        let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
        Ok(busy == 0)
    })();
    match held {
        Ok(true) => Ok(Some(conn)),
        Ok(false) => Err(StoreError::DatabaseInUse),
        Err(e) => match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
                Err(StoreError::DatabaseInUse)
            }
            Some(rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt) => {
                Ok(None)
            }
            _ => Err(e.into()),
        },
    }
}

/// An empty file only the owner can read and write.
fn create_private(path: &Path) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).map(drop)
}

/// Creates `dir` (owner-only on Unix) if needed.
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// `halo-YYYYMMDD-HHMMSS.db` for a local time: names sort by age.
pub fn file_name(at: NaiveDateTime) -> String {
    format!("{PREFIX}{}{SUFFIX}", at.format("%Y%m%d-%H%M%S"))
}

fn is_backup_name(name: &str) -> bool {
    name.starts_with(PREFIX) && name.ends_with(SUFFIX)
}

/// Backup files in `dir`, oldest first.
fn backups_in(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(is_backup_name)
            })
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    // By stem, so `…-030000` sorts before its same-second twin `…-030000-1`.
    files.sort_by_key(|p| p.file_stem().map(|s| s.to_os_string()));
    Ok(files)
}

/// Deletes all but the newest `keep` backups; returns what it removed.
pub fn prune(dir: &Path, keep: usize) -> std::io::Result<Vec<PathBuf>> {
    let files = backups_in(dir)?;
    let excess = files.len().saturating_sub(keep);
    let removed: Vec<PathBuf> = files.into_iter().take(excess).collect();
    for path in &removed {
        std::fs::remove_file(path)?;
    }
    Ok(removed)
}

/// The newest backup in `dir`, if any.
pub fn last_backup(dir: &Path) -> std::io::Result<Option<BackupInfo>> {
    let Some(path) = backups_in(dir)?.pop() else {
        return Ok(None);
    };
    let meta = std::fs::metadata(&path)?;
    let created_at = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0);
    Ok(Some(BackupInfo {
        path,
        size: meta.len(),
        created_at,
    }))
}

/// Writes a new backup into `dir` named for local time `now`, then prunes to `keep`.
pub fn backup_into(db: &Db, dir: &Path, now: i64, keep: usize) -> Result<BackupInfo, StoreError> {
    create_private_dir(dir)?;
    let local = Local
        .timestamp_opt(now, 0)
        .single()
        .map(|t| t.naive_local())
        .unwrap_or_default();
    let mut path = dir.join(file_name(local));
    let mut n = 1;
    while path.exists() {
        path = dir.join(format!(
            "{}-{n}{SUFFIX}",
            file_name(local).trim_end_matches(SUFFIX)
        ));
        n += 1;
    }
    let size = backup_to(db, &path)?;
    prune(dir, keep)?;
    Ok(BackupInfo {
        path,
        size,
        created_at: now,
    })
}

/// The next `hour:00` strictly after `now` (local wall-clock time).
pub fn next_run(now: NaiveDateTime, hour: u8) -> NaiveDateTime {
    let today = now
        .date()
        .and_hms_opt(u32::from(hour.min(23)), 0, 0)
        .unwrap_or(now);
    if today > now {
        today
    } else {
        today + chrono::Duration::days(1)
    }
}

/// How long to sleep from the real local time until the next backup.
fn until_next(hour: u8) -> Duration {
    let now = Local::now();
    let next = next_run(now.naive_local(), hour);
    let at = Local
        .from_local_datetime(&next)
        .earliest()
        // A DST gap swallowed the hour: run an hour later.
        .unwrap_or_else(|| now + chrono::Duration::hours(1));
    (at - now).to_std().unwrap_or(Duration::from_secs(60))
}

/// Appends `backup.made` (actor `system`; `file` is the file's name, `bytes`
/// its size) for a backup that was written, and wakes the audit tailer. The
/// event is not in the backup itself: it was taken first.
pub async fn record_backup(state: &AppState, info: &BackupInfo) -> Result<i64, StoreError> {
    let file = info
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let event = AuditEvent::new(AuditActor::system(), audit::server::BACKUP_MADE)
        .detail("file", file)
        .detail("bytes", info.size);
    audit::record(state, event).await
}

/// Deletes audit events older than the retention setting (spec §6.5) and
/// returns how many went. Forever (the setting is `None`) deletes nothing.
/// [`crate::store::audit::prune`] runs its own transactions and appends
/// `audit.pruned`, so the audit tailer is woken when anything was written.
pub async fn prune_audit(state: &AppState) -> Result<u64, StoreError> {
    let now = state.now();
    let deleted = state
        .db()
        .run(move |conn| -> Result<u64, StoreError> {
            let Some(days) = crate::store::get_settings(conn)?.audit_retention_days else {
                return Ok(0);
            };
            crate::store::audit::prune(conn, now - i64::from(days) * 86_400, now)
        })
        .await?;
    // `prune` writes its checkpoint only when it deletes, but a resumed cut
    // can write nothing: waking the tailer is cheap either way.
    state.audit_written();
    Ok(deleted)
}

/// One night's work: removes expired admin sessions, marks overdue recovery
/// requests expired, and writes a backup into `<data>/backups`, keeping
/// `backup_keep`, records `backup.made`, then prunes old audit events.
/// Failures are logged, not returned.
pub async fn nightly_run(state: &AppState) {
    let keep = state.config().backup_keep as usize;
    match crate::web::session::sweep_expired_sessions(state).await {
        Ok(0) => {}
        Ok(n) => tracing::info!(sessions = n, "expired admin sessions removed"),
        Err(e) => tracing::error!("removing expired admin sessions failed: {e}"),
    }
    match crate::recovery::sweep_and_announce(state, state.now()).await {
        Ok(0) => {}
        Ok(n) => tracing::info!(requests = n, "overdue recovery requests expired"),
        Err(e) => tracing::error!("expiring recovery requests failed: {e}"),
    }
    let (db, dir, now) = (
        state.db().clone(),
        state.data_dir().backups_dir(),
        state.now(),
    );
    let result = tokio::task::spawn_blocking(move || backup_into(&db, &dir, now, keep)).await;
    match result {
        Ok(Ok(info)) => {
            tracing::info!(path = %info.path.display(), size = info.size, "nightly backup written");
            if let Err(e) = record_backup(state, &info).await {
                tracing::error!("recording the nightly backup failed: {e}");
            }
        }
        Ok(Err(e)) => tracing::error!("nightly backup failed: {e}"),
        Err(e) => tracing::error!("nightly backup task failed: {e}"),
    }
    match prune_audit(state).await {
        Ok(0) => {}
        Ok(n) => tracing::info!(events = n, "old audit events deleted"),
        Err(e) => tracing::error!("pruning the audit log failed: {e}"),
    }
}

/// Runs forever: every night at `backup_hour`, [`nightly_run`].
pub async fn nightly(state: AppState) {
    let hour = state.config().backup_hour;
    loop {
        tokio::time::sleep(until_next(hour)).await;
        nightly_run(&state).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn at(d: u32, h: u32, m: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 11, d)
            .unwrap()
            .and_hms_opt(h, m, 0)
            .unwrap()
    }

    #[test]
    fn next_run_is_today_or_tomorrow_at_the_hour() {
        assert_eq!(next_run(at(8, 1, 30), 3), at(8, 3, 0));
        assert_eq!(next_run(at(8, 3, 0), 3), at(9, 3, 0));
        assert_eq!(next_run(at(8, 23, 59), 3), at(9, 3, 0));
        assert_eq!(next_run(at(8, 22, 0), 23), at(8, 23, 0));
    }

    #[test]
    fn names_sort_by_time() {
        assert_eq!(file_name(at(8, 3, 0)), "halo-20261108-030000.db");
        assert!(file_name(at(8, 3, 0)) < file_name(at(9, 2, 0)));
        assert!(is_backup_name("halo-20261108-030000-1.db"));
        assert!(!is_backup_name("halo.db"));
    }

    #[test]
    fn backups_are_consistent_copies_and_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("halo.db")).unwrap();
        db.run_blocking(|conn| -> Result<(), StoreError> {
            crate::store::create_user(conn, "ada", true, 0)?;
            Ok(())
        })
        .unwrap();
        let backups = dir.path().join("backups");
        assert_eq!(last_backup(&backups).unwrap(), None);
        let start = 1_800_000_000;
        let mut written = Vec::new();
        for i in 0..4 {
            written.push(backup_into(&db, &backups, start + i * 86_400, 2).unwrap());
        }
        // Same second twice: a suffix keeps both.
        let twin = backup_into(&db, &backups, start + 3 * 86_400, 3).unwrap();
        assert_ne!(twin.path, written[3].path);
        assert_eq!(last_backup(&backups).unwrap().unwrap().path, twin.path);
        let left = backups_in(&backups).unwrap();
        assert_eq!(left.len(), 3);
        assert!(!written[0].path.exists() && !written[1].path.exists());
        let last = last_backup(&backups).unwrap().unwrap();
        assert!(last.size > 0);

        let copy = Db::open(&written[3].path).unwrap();
        let users = copy
            .run_blocking(|conn| crate::store::list_users(conn))
            .unwrap();
        assert_eq!(users[0].username, "ada");
        let manual = dir.path().join("manual.db");
        // A crash left a partial file behind: it is replaced.
        std::fs::write(manual.with_extension("partial"), b"junk").unwrap();
        assert!(backup_to(&db, &manual).unwrap() > 0);
        assert!(!manual.with_extension("partial").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&manual), 0o600);
            assert_eq!(mode(&last.path), 0o600);
            assert_eq!(mode(&backups), 0o700);
        }
    }

    #[test]
    fn a_backup_finishes_while_writes_keep_coming() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("halo.db")).unwrap();
        db.run_blocking(|conn| -> Result<(), StoreError> {
            conn.execute_batch("CREATE TABLE filler (id INTEGER PRIMARY KEY, body BLOB)")?;
            for _ in 0..1000 {
                conn.execute("INSERT INTO filler (body) VALUES (zeroblob(4096))", [])?;
            }
            Ok(())
        })
        .unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = {
            let (db, stop) = (db.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut writes = 0u64;
                while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                    db.run_blocking(|conn| -> Result<usize, StoreError> {
                        Ok(conn.execute("INSERT INTO filler (body) VALUES (zeroblob(64))", [])?)
                    })
                    .unwrap();
                    writes += 1;
                }
                writes
            })
        };
        // Let the writer get going, then back up while it writes.
        std::thread::sleep(Duration::from_millis(20));
        let dest = dir.path().join("busy.db");
        let size = backup_to(&db, &dest).unwrap();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(writer.join().unwrap() > 0);
        assert!(size > 4 * 1024 * 1024);
        let copy = Connection::open(&dest).unwrap();
        let rows: i64 = copy
            .query_row("SELECT COUNT(*) FROM filler", [], |row| row.get(0))
            .unwrap();
        assert!(rows >= 1000);
    }

    /// A data folder whose live database has user "root", and a backup of it
    /// taken then. Every connection to the live database is closed.
    fn data_with_backup() -> (tempfile::TempDir, DataDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir(dir.path().to_path_buf());
        let db = Db::open(&data.db_path()).unwrap();
        db.run_blocking(|conn| crate::store::create_user(conn, "root", true, 0))
            .unwrap();
        let backup = dir.path().join("before.db");
        backup_to(&db, &backup).unwrap();
        drop(db);
        (dir, data, backup)
    }

    /// Usernames in the database at `path`.
    fn users(path: &Path) -> Vec<String> {
        let conn = Connection::open(path).unwrap();
        let mut stmt = conn
            .prepare("SELECT username FROM users ORDER BY username")
            .unwrap();
        let names = stmt
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<String>, _>>()
            .unwrap();
        names
    }

    fn sidecar(db: &Path, suffix: &str) -> PathBuf {
        let mut name = db.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    }

    /// The live database and its sidecars, byte for byte (`None`: absent).
    fn files(live: &Path) -> Vec<Option<Vec<u8>>> {
        [
            PathBuf::from(live),
            sidecar(live, "-wal"),
            sidecar(live, "-shm"),
        ]
        .iter()
        .map(|p| std::fs::read(p).ok())
        .collect()
    }

    /// Adds user `name` through `conn` without checkpointing: it is only in
    /// the WAL.
    fn write_to_wal(conn: &Connection, name: &str) {
        conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        crate::store::create_user(conn, name, false, 0).unwrap();
    }

    /// Leftovers review: an idle connection (open, no transaction) still
    /// counts. `restore` refuses before touching anything, and the data that
    /// is only in the live WAL stays there.
    #[test]
    fn restore_refuses_while_an_idle_connection_has_the_database_open() {
        let (_dir, data, backup) = data_with_backup();
        let live = data.db_path();
        let other = crate::db::open_connection(&live).unwrap();
        write_to_wal(&other, "later");
        assert!(std::fs::metadata(sidecar(&live, "-wal")).unwrap().len() > 0);
        assert!(other.is_autocommit());
        let before = files(&live);

        let err = restore(&backup, &data).unwrap_err();
        assert!(matches!(err, StoreError::DatabaseInUse), "{err}");
        assert_eq!(
            err.to_string(),
            "A Halo server is still using the database. Stop it first (docker compose stop halo), then run restore again."
        );
        assert_eq!(files(&live), before);
        assert!(!live.with_extension("db.restoring").exists());
        // The other connection carries on as before.
        write_to_wal(&other, "later2");

        drop(other);
        restore(&backup, &data).unwrap();
        assert_eq!(users(&live), ["root"]);
    }

    /// The server's own pool (idle connections between requests) counts too.
    #[test]
    fn restore_refuses_while_a_server_pool_has_the_database_open() {
        let (_dir, data, backup) = data_with_backup();
        let live = data.db_path();
        let db = Db::open(&live).unwrap();
        db.run_blocking(|conn| crate::store::create_user(conn, "later", false, 0))
            .unwrap();
        let before = files(&live);
        assert!(matches!(
            restore(&backup, &data),
            Err(StoreError::DatabaseInUse)
        ));
        assert_eq!(files(&live), before);
        drop(db);
        restore(&backup, &data).unwrap();
        assert_eq!(users(&live), ["root"]);
    }

    /// While held, nobody else can read the database; the WAL is already in
    /// the main file, so losing the sidecars then loses nothing.
    #[test]
    fn holding_the_live_database_checkpoints_its_wal_and_keeps_others_out() {
        let (dir, data, _backup) = data_with_backup();
        let live = data.db_path();
        let writer = crate::db::open_connection(&live).unwrap();
        write_to_wal(&writer, "later");
        // A crash: the WAL stays as it is (no checkpoint on close).
        let crashed = dir.path().join("crashed");
        std::fs::create_dir(&crashed).unwrap();
        let copy = crashed.join("halo.db");
        std::fs::copy(&live, &copy).unwrap();
        std::fs::copy(sidecar(&live, "-wal"), sidecar(&copy, "-wal")).unwrap();
        drop(writer);

        let held = hold_live(&copy).unwrap().unwrap();
        let other = Connection::open(&copy).unwrap();
        other.busy_timeout(Duration::ZERO).unwrap();
        let err = other
            .query_row("SELECT COUNT(*) FROM users", [], |row| row.get::<_, i64>(0))
            .unwrap_err();
        assert_eq!(
            err.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy),
            "{err}"
        );
        drop(other);
        // The main file alone has "later".
        let main_only = crashed.join("main-only.db");
        std::fs::copy(&copy, &main_only).unwrap();
        assert_eq!(users(&main_only), ["later", "root"]);
        drop(held);
        assert!(hold_live(&crashed.join("absent.db")).unwrap().is_none());
    }

    /// Restoring over a crashed server's files: its WAL doesn't leak into the
    /// restored database, which is the backup's.
    #[test]
    fn restore_replaces_a_crashed_databases_wal() {
        let (dir, data, backup) = data_with_backup();
        let live = data.db_path();
        let writer = crate::db::open_connection(&live).unwrap();
        write_to_wal(&writer, "later");
        let crashed = DataDir(dir.path().join("crashed"));
        std::fs::create_dir(&crashed.0).unwrap();
        std::fs::copy(&live, crashed.db_path()).unwrap();
        std::fs::copy(sidecar(&live, "-wal"), sidecar(&crashed.db_path(), "-wal")).unwrap();
        drop(writer);

        restore(&backup, &crashed).unwrap();
        assert!(!sidecar(&crashed.db_path(), "-wal").exists());
        assert!(!sidecar(&crashed.db_path(), "-shm").exists());
        assert_eq!(users(&crashed.db_path()), ["root"]);
        // The server opens it as usual (WAL again).
        let db = Db::open(&crashed.db_path()).unwrap();
        let mode: String = db
            .run_blocking(|conn| -> Result<String, StoreError> {
                Ok(conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?)
            })
            .unwrap();
        assert_eq!(mode, "wal");
    }

    /// A damaged live file can still be replaced.
    #[test]
    fn restore_replaces_a_live_file_that_isnt_a_database() {
        let (_dir, data, backup) = data_with_backup();
        let live = data.db_path();
        std::fs::write(&live, vec![7u8; 8192]).unwrap();
        restore(&backup, &data).unwrap();
        assert_eq!(users(&live), ["root"]);
    }

    const HOLD_ENV: &str = "HALO_TEST_HOLD_DB";

    /// The child half of the next test: with `HALO_TEST_HOLD_DB` set, opens
    /// that database, writes to its WAL, says "ready" and idles until killed.
    /// Without it (a normal test run) it does nothing.
    #[test]
    fn hold_open_child() {
        let Some(path) = std::env::var_os(HOLD_ENV) else {
            return;
        };
        let conn = crate::db::open_connection(Path::new(&path)).unwrap();
        write_to_wal(&conn, "later");
        println!("ready");
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
    }

    /// Another process (as a server in another container sharing the volume)
    /// holding the database open, idle, is seen: `restore` refuses. Killed
    /// (a crash), its WAL-only write doesn't end up in the restored database.
    #[test]
    fn restore_refuses_while_another_process_has_the_database_open() {
        use std::io::BufRead;
        let (_dir, data, backup) = data_with_backup();
        let live = data.db_path();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["backup::tests::hold_open_child", "--exact", "--nocapture"])
            .env(HOLD_ENV, &live)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        loop {
            line.clear();
            assert!(out.read_line(&mut line).unwrap() > 0, "child exited early");
            if line.trim() == "ready" {
                break;
            }
        }
        let before = files(&live);
        let refused = restore(&backup, &data);
        let after = files(&live);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(
            matches!(refused, Err(StoreError::DatabaseInUse)),
            "{refused:?}"
        );
        assert_eq!(after, before);

        restore(&backup, &data).unwrap();
        assert_eq!(users(&live), ["root"]);
    }
}

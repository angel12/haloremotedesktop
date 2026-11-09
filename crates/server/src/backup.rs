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

/// `halo-server restore <backup>`, with the server stopped: checks the
/// backup, copies it to `<data>/halo.db.restoring`, gives it a new store
/// epoch (so every device starts over, whatever its cursor) and
/// only then renames it over `<data>/halo.db`, after removing the old
/// database's `-wal` and `-shm`. Returns the new epoch.
pub fn restore(source: &Path, data: &DataDir) -> Result<String, StoreError> {
    let live = data.db_path();
    let staged = live.with_extension("db.restoring");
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
    sidecars(&live)?;
    std::fs::rename(&staged, &live)?;
    sidecars(&staged)?;
    Ok(epoch)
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

/// Runs forever: every night at `backup_hour`, removes expired admin
/// sessions and writes a backup, keeping `backup_keep`.
pub async fn nightly(state: AppState) {
    let (hour, keep) = (
        state.config().backup_hour,
        state.config().backup_keep as usize,
    );
    loop {
        tokio::time::sleep(until_next(hour)).await;
        match crate::web::session::sweep_expired_sessions(&state).await {
            Ok(0) => {}
            Ok(n) => tracing::info!(sessions = n, "expired admin sessions removed"),
            Err(e) => tracing::error!("removing expired admin sessions failed: {e}"),
        }
        let (db, dir, now) = (
            state.db().clone(),
            state.data_dir().backups_dir(),
            state.now(),
        );
        let result = tokio::task::spawn_blocking(move || backup_into(&db, &dir, now, keep)).await;
        match result {
            Ok(Ok(info)) => {
                tracing::info!(path = %info.path.display(), size = info.size, "nightly backup written")
            }
            Ok(Err(e)) => tracing::error!("nightly backup failed: {e}"),
            Err(e) => tracing::error!("nightly backup task failed: {e}"),
        }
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
}

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, DatabaseName, OpenFlags, OptionalExtension};

use crate::store::{migrate, MIGRATIONS};
use crate::{Store, StoreError, META_HEADER};

pub const SNAPSHOT_PREFIX: &str = "halo-snapshot-";
const SNAPSHOT_SUFFIX: &str = ".sqlite";

/// Tables each migration creates, indexed by schema version - 1.
const SCHEMA_TABLES: &[&[&str]] = &[&["records", "outbox", "quarantine", "meta"], &["inbox"]];

#[derive(PartialEq)]
struct BackupColumn {
    name: String,
    declared_type: String,
    required: bool,
    default: Option<String>,
    primary_key: i64,
}

impl Store {
    /// Copies the whole database (already-encrypted records, including what is
    /// still in the WAL) to `path`, replacing any file there. The copy goes to
    /// `<path>.partial` first and is renamed into place, so a failure never
    /// damages an existing file at `path`.
    pub fn copy_to(&self, path: &Path) -> Result<(), StoreError> {
        self.copy_to_with(path, &[])
    }

    /// Like [`Self::copy_to`], with the copy's `meta` changed before it
    /// appears at `path`: each `(key, Some(value))` is set, each
    /// `(key, None)` removed. This store is unchanged.
    pub fn copy_to_with_meta(
        &self,
        path: &Path,
        changes: &[(&str, Option<&[u8]>)],
    ) -> Result<(), StoreError> {
        self.copy_to_with(path, changes)
    }

    fn copy_to_with(
        &self,
        path: &Path,
        changes: &[(&str, Option<&[u8]>)],
    ) -> Result<(), StoreError> {
        let mut name = path
            .file_name()
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?
            .to_os_string();
        name.push(".partial");
        let tmp = path.with_file_name(name);
        let result = (|| -> Result<(), StoreError> {
            self.conn.backup(DatabaseName::Main, &tmp, None)?;
            if !changes.is_empty() {
                let mut copy = Connection::open(&tmp)?;
                let tx = copy.transaction()?;
                for (key, value) in changes {
                    match value {
                        Some(value) => tx.execute(
                            "INSERT INTO meta (key, value) VALUES (?1, ?2)
                             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                            rusqlite::params![key, value],
                        )?,
                        None => tx.execute("DELETE FROM meta WHERE key = ?1", [key])?,
                    };
                }
                tx.commit()?;
                copy.close().map_err(|(_, e)| e)?;
            }
            fs::File::open(&tmp)?.sync_all()?;
            fs::rename(&tmp, path)?;
            Ok(())
        })();
        if result.is_err() && tmp.is_file() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    /// Copies the whole database (already-encrypted records) to `dir`.
    pub fn snapshot_to(&self, dir: &Path, stamp: &str) -> Result<PathBuf, StoreError> {
        if stamp.is_empty() || stamp.contains(['/', '\\']) || stamp.contains("..") {
            return Err(StoreError::InvalidStamp(stamp.to_string()));
        }
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("{SNAPSHOT_PREFIX}{stamp}{SNAPSHOT_SUFFIX}"));
        self.copy_to(&path)?;
        Ok(path)
    }

    /// Replaces the contents of this open store with the backup at `source`.
    /// The source is validated first; on any rejection nothing changes.
    pub fn restore_from(&mut self, source: &Path) -> Result<(), StoreError> {
        self.restore_from_with(source, MIGRATIONS)
    }

    pub(crate) fn restore_from_with(
        &mut self,
        source: &Path,
        migrations: &[&str],
    ) -> Result<(), StoreError> {
        let staged = Self::prepare_restore_with(source, migrations)?;
        self.replace_from_prepared(&staged)
    }

    /// Validates, migrates and resets a private copy before touching the live store.
    pub fn prepare_restore(source: &Path) -> Result<Self, StoreError> {
        Self::prepare_restore_with(source, MIGRATIONS)
    }

    fn prepare_restore_with(source: &Path, migrations: &[&str]) -> Result<Self, StoreError> {
        check_backup_with(source, migrations)?;
        let mut staged = Self {
            conn: Connection::open_in_memory()?,
        };
        staged.conn.restore(
            DatabaseName::Main,
            source,
            None::<fn(rusqlite::backup::Progress)>,
        )?;
        // Validate the copied bytes too, rather than trusting a previous path read.
        validate_backup(&staged.conn, migrations)?;
        migrate(&mut staged.conn, migrations, None)?;
        staged.after_restore()?;
        Ok(staged)
    }

    /// Replaces the live database with a prepared copy. Callers must discard caches
    /// even on failure: an I/O error here is not a pre-mutation rejection.
    pub fn replace_from_prepared(&mut self, staged: &Self) -> Result<(), StoreError> {
        let backup = rusqlite::backup::Backup::new(&staged.conn, &mut self.conn)?;
        backup.run_to_completion(128, std::time::Duration::from_millis(10), None)?;
        Ok(())
    }

    /// Runs after a restore, once the schema is current. Sync extends this:
    /// re-stamp clocks, clear remote versions and engine state, and mark
    /// records dirty, since the restored data no longer matches the server.
    /// Resets sync state and asks for a re-stamp on the next unlock (sync spec §7).
    pub fn after_restore(&mut self) -> Result<(), StoreError> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        self.reset_after_restore(now_ms)
    }
}

/// The stamp of a snapshot file name (`YYYYMMDDTHHMMSSZ` plus any suffix),
/// without the prefix and `.sqlite`.
pub fn snapshot_stamp(path: &Path) -> Option<&str> {
    path.file_name()?
        .to_str()?
        .strip_prefix(SNAPSHOT_PREFIX)?
        .strip_suffix(SNAPSHOT_SUFFIX)
}

/// Validates `source` as a Halo backup without changing anything, and returns
/// its stored vault header bytes.
pub fn check_backup(source: &Path) -> Result<Vec<u8>, StoreError> {
    check_backup_with(source, MIGRATIONS)
}

fn check_backup_with(source: &Path, migrations: &[&str]) -> Result<Vec<u8>, StoreError> {
    let not_a_backup = |_| StoreError::NotABackup;
    // Read-only and immutable: no -wal or -shm appears next to the user's file.
    let text = source.to_str().ok_or(StoreError::NotABackup)?;
    let encoded = text
        .replace('%', "%25")
        .replace('?', "%3F")
        .replace('#', "%23");
    let conn = Connection::open_with_flags(
        format!("file:{encoded}?immutable=1"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(not_a_backup)?;
    validate_backup(&conn, migrations)
}

fn validate_backup(conn: &Connection, migrations: &[&str]) -> Result<Vec<u8>, StoreError> {
    let not_a_backup = |_| StoreError::NotABackup;
    let version: u32 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(not_a_backup)?;
    let supported = migrations.len() as u32;
    if version > supported {
        return Err(StoreError::TooNew {
            found: version,
            supported,
        });
    }
    if version == 0 {
        return Err(StoreError::NotABackup);
    }
    let quick: String = conn
        .pragma_query_value(None, "quick_check", |r| r.get(0))
        .map_err(not_a_backup)?;
    if quick != "ok" {
        return Err(StoreError::NotABackup);
    }
    let mut expected = Connection::open_in_memory()?;
    migrate(&mut expected, &migrations[..version as usize], None)?;
    for table in SCHEMA_TABLES
        .iter()
        .take(version as usize)
        .flat_map(|t| t.iter())
    {
        let found: bool = conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
                [table],
                |r| r.get(0),
            )
            .map_err(not_a_backup)?;
        if !found {
            return Err(StoreError::NotABackup);
        }
        let columns = |db: &Connection| -> rusqlite::Result<Vec<BackupColumn>> {
            db.prepare(&format!("PRAGMA table_info({table})"))?
                .query_map([], |row| {
                    Ok(BackupColumn {
                        name: row.get(1)?,
                        declared_type: row.get(2)?,
                        required: row.get(3)?,
                        default: row.get(4)?,
                        primary_key: row.get(5)?,
                    })
                })?
                .collect()
        };
        let actual = columns(conn).map_err(not_a_backup)?;
        for required in columns(&expected).map_err(not_a_backup)? {
            if !actual.contains(&required) {
                return Err(StoreError::NotABackup);
            }
        }
    }

    let header: Option<Vec<u8>> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [META_HEADER],
            |r| r.get(0),
        )
        .optional()
        .map_err(not_a_backup)?;
    header.ok_or(StoreError::NotABackup)
}

/// Snapshot files in `dir`, oldest first. A missing `dir` has none.
pub fn list_snapshots(dir: &Path) -> Result<Vec<PathBuf>, StoreError> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut out = Vec::new();
    for entry in entries {
        let path = entry?.path();
        let is_snapshot = path.is_file()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(SNAPSHOT_PREFIX) && n.ends_with(SNAPSHOT_SUFFIX));
        if is_snapshot {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

/// Deletes all but the newest `keep` plain daily snapshots (a 16-character
/// stamp, no suffix); snapshots with a suffix such as `-pre-restore` are kept.
pub fn prune_daily_snapshots(dir: &Path, keep: usize) -> Result<Vec<PathBuf>, StoreError> {
    let daily: Vec<PathBuf> = list_snapshots(dir)?
        .into_iter()
        .filter(|p| snapshot_stamp(p).is_some_and(|s| s.len() == 16))
        .collect();
    let excess = daily.len().saturating_sub(keep);
    let removed: Vec<PathBuf> = daily.into_iter().take(excess).collect();
    for path in &removed {
        fs::remove_file(path)?;
    }
    Ok(removed)
}

/// Deletes all but the newest `keep` snapshots; returns what was removed.
pub fn prune_snapshots(dir: &Path, keep: usize) -> Result<Vec<PathBuf>, StoreError> {
    let all = list_snapshots(dir)?;
    let excess = all.len().saturating_sub(keep);
    let removed: Vec<PathBuf> = all.into_iter().take(excess).collect();
    for path in &removed {
        fs::remove_file(path)?;
    }
    Ok(removed)
}

/// Replaces the database at `target` with the snapshot. Close any `Store` on `target` first.
pub fn restore_snapshot(snapshot: &Path, target: &Path) -> Result<(), StoreError> {
    let source = Connection::open_with_flags(snapshot, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    source.backup(DatabaseName::Main, target, None)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RecordRow;
    use uuid::Uuid;

    fn row() -> RecordRow {
        RecordRow {
            id: Uuid::new_v4(),
            rtype: "node".into(),
            schema: 1,
            envelope: b"sealed".to_vec(),
            deleted: false,
            version: None,
        }
    }

    #[test]
    fn damaged_schema_and_reset_failure_preserve_live_data() {
        for damage in [
            "DROP TABLE inbox",
            "ALTER TABLE inbox RENAME COLUMN seq TO missing",
            "ALTER TABLE records RENAME COLUMN envelope TO missing",
            "ALTER TABLE outbox RENAME COLUMN generation TO missing",
            "CREATE TRIGGER reject_reset BEFORE DELETE ON inbox BEGIN SELECT RAISE(ABORT, 'injected'); END; INSERT INTO inbox VALUES (x'00','x',1,x'00',x'00',1)",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("backup.sqlite");
            let mut source = Store::open(&path).unwrap();
            source.meta_set("vault_header", b"header").unwrap();
            source.conn.execute_batch(damage).unwrap();
            drop(source);
            let mut live = Store::open_in_memory().unwrap();
            live.meta_set("marker", b"original").unwrap();
            assert!(live.restore_from(&path).is_err(), "{damage}");
            assert_eq!(live.meta_get("marker").unwrap(), Some(b"original".to_vec()), "{damage}");
        }
    }

    #[test]
    fn snapshot_contains_records() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open_in_memory().unwrap();
        let r = row();
        s.put_local(&r, 1).unwrap();
        let path = s.snapshot_to(dir.path(), "20261020T000000Z").unwrap();
        assert!(path.ends_with("halo-snapshot-20261020T000000Z.sqlite"));
        let snap = Store::open(&path).unwrap();
        assert_eq!(snap.get(r.id).unwrap(), Some(r));
    }

    fn header_store() -> Store {
        let mut s = Store::open_in_memory().unwrap();
        s.meta_set(META_HEADER, b"hdr").unwrap();
        s
    }

    #[test]
    fn copy_to_includes_wal_rows_and_header() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(&dir.path().join("a.sqlite")).unwrap();
        s.meta_set(META_HEADER, b"hdr").unwrap();
        let r = row();
        s.put_local(&r, 1).unwrap();
        let out = dir.path().join("copy.sqlite");
        s.copy_to(&out).unwrap();
        let c = Store::open(&out).unwrap();
        assert_eq!(c.get(r.id).unwrap(), Some(r));
        assert_eq!(c.meta_get(META_HEADER).unwrap(), Some(b"hdr".to_vec()));
    }

    #[test]
    fn copy_to_with_meta_changes_only_the_copys_meta() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(&dir.path().join("a.sqlite")).unwrap();
        s.meta_set(META_HEADER, b"hdr").unwrap();
        s.meta_set("gone", b"x").unwrap();
        let r = row();
        s.put_local(&r, 1).unwrap();
        let out = dir.path().join("copy.sqlite");
        s.copy_to_with_meta(
            &out,
            &[
                (META_HEADER, Some(b"new")),
                ("gone", None),
                ("absent", None),
                ("added", Some(b"y")),
            ],
        )
        .unwrap();
        assert_eq!(s.meta_get(META_HEADER).unwrap(), Some(b"hdr".to_vec()));
        assert_eq!(s.meta_get("gone").unwrap(), Some(b"x".to_vec()));
        let c = Store::open(&out).unwrap();
        assert_eq!(c.get(r.id).unwrap(), Some(r));
        assert_eq!(c.meta_get(META_HEADER).unwrap(), Some(b"new".to_vec()));
        assert_eq!(c.meta_get("gone").unwrap(), None);
        assert_eq!(c.meta_get("added").unwrap(), Some(b"y".to_vec()));
        assert!(!dir.path().join("copy.sqlite.partial").exists());
        check_backup(&out).unwrap();
    }

    #[test]
    fn restore_from_replaces_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = Store::open(&dir.path().join("a.sqlite")).unwrap();
        a.meta_set(META_HEADER, b"hdr").unwrap();
        let r1 = row();
        a.put_local(&r1, 1).unwrap();
        let out = dir.path().join("copy.sqlite");
        a.copy_to(&out).unwrap();
        let r2 = row();
        a.put_local(&r2, 2).unwrap();
        a.quarantine(r1.id, "x", 3).unwrap();
        a.restore_from(&out).unwrap();
        assert_eq!(a.get(r1.id).unwrap(), Some(r1));
        assert_eq!(a.get(r2.id).unwrap(), None);
    }

    #[test]
    fn restore_from_rejects_bad_sources_and_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = header_store();
        let r = row();
        s.put_local(&r, 1).unwrap();

        let text = dir.path().join("t.txt");
        std::fs::write(&text, b"this is not sqlite, just some text padding padding").unwrap();
        assert!(matches!(s.restore_from(&text), Err(StoreError::NotABackup)));

        let empty = dir.path().join("empty.sqlite");
        Connection::open(&empty).unwrap();
        assert!(matches!(
            s.restore_from(&empty),
            Err(StoreError::NotABackup)
        ));

        let nohdr = dir.path().join("nohdr.sqlite");
        Store::open(&nohdr).unwrap();
        assert!(matches!(
            s.restore_from(&nohdr),
            Err(StoreError::NotABackup)
        ));

        let new = dir.path().join("new.sqlite");
        {
            let mut n = Store::open(&new).unwrap();
            n.meta_set(META_HEADER, b"h").unwrap();
        }
        Connection::open(&new)
            .unwrap()
            .pragma_update(None, "user_version", 99)
            .unwrap();
        assert!(matches!(
            s.restore_from(&new),
            Err(StoreError::TooNew { found: 99, .. })
        ));

        assert_eq!(s.get(r.id).unwrap(), Some(r));
        assert_eq!(s.meta_get(META_HEADER).unwrap(), Some(b"hdr".to_vec()));
    }

    #[test]
    fn list_snapshots_edge_cases() {
        let dir = tempfile::tempdir().unwrap();
        assert!(list_snapshots(&dir.path().join("missing"))
            .unwrap()
            .is_empty());
        assert!(prune_snapshots(&dir.path().join("missing"), 7)
            .unwrap()
            .is_empty());
        std::fs::create_dir(dir.path().join("halo-snapshot-20261001T000000Z.sqlite")).unwrap();
        assert!(list_snapshots(dir.path()).unwrap().is_empty());
        let s = Store::open_in_memory().unwrap();
        for bad in ["", "a/b", "a\\b", "..", "x..y"] {
            assert!(matches!(
                s.snapshot_to(dir.path(), bad),
                Err(StoreError::InvalidStamp(_))
            ));
        }
    }

    #[test]
    fn daily_pruning_ignores_suffixed_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open_in_memory().unwrap();
        s.snapshot_to(dir.path(), "20260101T000000Z-pre-restore")
            .unwrap();
        s.snapshot_to(dir.path(), "20260101T000000Z-presync")
            .unwrap();
        for day in 1..=9 {
            s.snapshot_to(dir.path(), &format!("202610{day:02}T000000Z"))
                .unwrap();
        }
        let removed = prune_daily_snapshots(dir.path(), 7).unwrap();
        assert_eq!(removed.len(), 2);
        let left = list_snapshots(dir.path()).unwrap();
        assert_eq!(left.len(), 9);
        assert!(left
            .iter()
            .any(|p| p.ends_with("halo-snapshot-20260101T000000Z-presync.sqlite")));
        assert!(left
            .iter()
            .any(|p| p.ends_with("halo-snapshot-20260101T000000Z-pre-restore.sqlite")));
        assert_eq!(
            snapshot_stamp(&left[0]),
            Some("20260101T000000Z-pre-restore")
        );
    }

    #[test]
    fn copy_to_failure_keeps_existing_target_and_leaves_no_partial() {
        let dir = tempfile::tempdir().unwrap();
        let s = header_store();
        let target = dir.path().join("good.sqlite");
        s.copy_to(&target).unwrap();
        let before = std::fs::read(&target).unwrap();
        assert!(!dir.path().join("good.sqlite.partial").exists());
        // The temp path is a directory, so the copy cannot be written there.
        std::fs::create_dir(dir.path().join("good.sqlite.partial")).unwrap();
        assert!(s.copy_to(&target).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), before);
        // A target in a missing directory fails and leaves nothing behind.
        let missing = dir.path().join("nope").join("x.sqlite");
        assert!(s.copy_to(&missing).is_err());
        assert!(!dir.path().join("nope").exists());
    }

    #[test]
    fn partial_files_are_not_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path()
                .join("halo-snapshot-20261001T000000Z.sqlite.partial"),
            b"x",
        )
        .unwrap();
        assert!(list_snapshots(dir.path()).unwrap().is_empty());
        let s = Store::open_in_memory().unwrap();
        s.snapshot_to(dir.path(), "20261002T000000Z").unwrap();
        assert_eq!(list_snapshots(dir.path()).unwrap().len(), 1);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn check_backup_rejects_missing_tables_and_damage() {
        let dir = tempfile::tempdir().unwrap();
        let no_records = dir.path().join("norec.sqlite");
        {
            let c = Connection::open(&no_records).unwrap();
            c.execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, value BLOB);
                 INSERT INTO meta VALUES ('vault_header', x'01');
                 PRAGMA user_version = 1;",
            )
            .unwrap();
        }
        assert!(matches!(
            check_backup(&no_records),
            Err(StoreError::NotABackup)
        ));

        let good = dir.path().join("good.sqlite");
        {
            let mut s = Store::open(&good).unwrap();
            s.meta_set(META_HEADER, b"h").unwrap();
            for i in 0..200 {
                let mut r = row();
                r.envelope = vec![i as u8; 2000];
                s.put_local(&r, 1).unwrap();
            }
            s.copy_to(&dir.path().join("full.sqlite")).unwrap();
        }
        let full = dir.path().join("full.sqlite");
        assert!(check_backup(&full).is_ok());
        let bytes = std::fs::read(&full).unwrap();

        let truncated = dir.path().join("trunc.sqlite");
        std::fs::write(&truncated, &bytes[..bytes.len() / 2]).unwrap();
        assert!(matches!(
            check_backup(&truncated),
            Err(StoreError::NotABackup)
        ));

        let corrupt = dir.path().join("corrupt.sqlite");
        let mut damaged = bytes.clone();
        for b in &mut damaged[8192..8192 + 4096] {
            *b = 0xFF;
        }
        std::fs::write(&corrupt, damaged).unwrap();
        assert!(matches!(
            check_backup(&corrupt),
            Err(StoreError::NotABackup)
        ));
    }

    #[test]
    fn check_backup_leaves_no_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(&dir.path().join("a.sqlite")).unwrap();
        s.meta_set(META_HEADER, b"h").unwrap();
        let out = dir.path().join("out.sqlite");
        s.copy_to(&out).unwrap();
        let before = std::fs::read_dir(dir.path()).unwrap().count();
        check_backup(&out).unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), before);
        assert!(!dir.path().join("out.sqlite-wal").exists());
        assert!(!dir.path().join("out.sqlite-shm").exists());
    }

    #[test]
    fn older_backup_is_migrated_after_restore() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("v1.sqlite");
        {
            let mut s = Store::open(&src).unwrap();
            s.meta_set(META_HEADER, b"h").unwrap();
        }
        // The restore hook needs the sync tables, so the extra migration comes after them.
        let newer = [
            MIGRATIONS[0],
            MIGRATIONS[1],
            "CREATE TABLE extra (x INTEGER);",
        ];
        let mut live = Store::open_with(&dir.path().join("live.sqlite"), &newer).unwrap();
        live.restore_from_with(&src, &newer).unwrap();
        assert_eq!(live.schema_version().unwrap(), 3);
        live.conn
            .execute("INSERT INTO extra VALUES (1)", [])
            .unwrap();
        assert_eq!(live.meta_get(META_HEADER).unwrap(), Some(b"h".to_vec()));
    }

    #[test]
    fn prune_keeps_newest() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open_in_memory().unwrap();
        for day in 1..=9 {
            s.snapshot_to(dir.path(), &format!("202610{day:02}T000000Z"))
                .unwrap();
        }
        std::fs::write(dir.path().join("unrelated.txt"), b"x").unwrap();
        let removed = prune_snapshots(dir.path(), 7).unwrap();
        assert_eq!(removed.len(), 2);
        assert!(removed[0].ends_with("halo-snapshot-20261001T000000Z.sqlite"));
        let left = list_snapshots(dir.path()).unwrap();
        assert_eq!(left.len(), 7);
        assert!(left[0].ends_with("halo-snapshot-20261003T000000Z.sqlite"));
        assert!(dir.path().join("unrelated.txt").exists());
    }

    #[test]
    fn restoring_asks_sync_for_a_restamp() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("halo.sqlite");
        let backup = dir.path().join("backup.sqlite");
        {
            let mut s = Store::open(&db).unwrap();
            s.meta_set(META_HEADER, b"h").unwrap();
            s.meta_set(crate::sync_keys::PHASE, b"active").unwrap();
            s.snapshot_to(dir.path(), "x").unwrap();
            std::fs::rename(dir.path().join("halo-snapshot-x.sqlite"), &backup).unwrap();
        }
        let mut s = Store::open(&db).unwrap();
        s.restore_from(&backup).unwrap();
        assert!(s
            .meta_get(crate::sync_keys::RESTAMP_PENDING)
            .unwrap()
            .is_some());
        assert_eq!(
            s.meta_get(crate::sync_keys::PHASE).unwrap().as_deref(),
            Some(crate::sync_keys::PHASE_AWAITING)
        );
    }

    #[test]
    fn restore_brings_back_earlier_state() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("halo.sqlite");
        let r = row();
        let snap = {
            let mut s = Store::open(&db).unwrap();
            s.put_local(&r, 1).unwrap();
            let snap = s
                .snapshot_to(&dir.path().join("snaps"), "20261020T000000Z")
                .unwrap();
            s.quarantine(r.id, "simulated bad merge", 2).unwrap();
            assert_eq!(s.get(r.id).unwrap(), None);
            snap
        };
        restore_snapshot(&snap, &db).unwrap();
        let s = Store::open(&db).unwrap();
        assert_eq!(s.get(r.id).unwrap(), Some(r));
    }
}

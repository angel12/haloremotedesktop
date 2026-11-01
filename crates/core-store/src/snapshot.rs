use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, DatabaseName, OpenFlags, OptionalExtension};

use crate::store::{migrate, MIGRATIONS};
use crate::{Store, StoreError};

pub const SNAPSHOT_PREFIX: &str = "halo-snapshot-";
const SNAPSHOT_SUFFIX: &str = ".sqlite";

impl Store {
    /// Copies the whole database (already-encrypted records, including what is
    /// still in the WAL) to `path`, replacing any file there.
    pub fn copy_to(&self, path: &Path) -> Result<(), StoreError> {
        self.conn.backup(DatabaseName::Main, path, None)?;
        Ok(())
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
        check_backup(source)?;
        self.conn.restore(
            DatabaseName::Main,
            source,
            None::<fn(rusqlite::backup::Progress)>,
        )?;
        migrate(&mut self.conn, MIGRATIONS, None)
    }
}

/// Validates `source` as a Halo backup without changing anything, and returns
/// its stored vault header bytes.
pub fn check_backup(source: &Path) -> Result<Vec<u8>, StoreError> {
    let not_a_backup = |_| StoreError::NotABackup;
    let conn = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(not_a_backup)?;
    let version: u32 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(not_a_backup)?;
    let supported = MIGRATIONS.len() as u32;
    if version > supported {
        return Err(StoreError::TooNew {
            found: version,
            supported,
        });
    }
    if version == 0 {
        return Err(StoreError::NotABackup);
    }
    let header: Option<Vec<u8>> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'vault_header'",
            [],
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
            remote_version: None,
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
        s.meta_set("vault_header", b"hdr").unwrap();
        s
    }

    #[test]
    fn copy_to_includes_wal_rows_and_header() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(&dir.path().join("a.sqlite")).unwrap();
        s.meta_set("vault_header", b"hdr").unwrap();
        let r = row();
        s.put_local(&r, 1).unwrap();
        let out = dir.path().join("copy.sqlite");
        s.copy_to(&out).unwrap();
        let c = Store::open(&out).unwrap();
        assert_eq!(c.get(r.id).unwrap(), Some(r));
        assert_eq!(c.meta_get("vault_header").unwrap(), Some(b"hdr".to_vec()));
    }

    #[test]
    fn restore_from_replaces_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = Store::open(&dir.path().join("a.sqlite")).unwrap();
        a.meta_set("vault_header", b"hdr").unwrap();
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
            n.meta_set("vault_header", b"h").unwrap();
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
        assert_eq!(s.meta_get("vault_header").unwrap(), Some(b"hdr".to_vec()));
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

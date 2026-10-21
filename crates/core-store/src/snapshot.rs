use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, DatabaseName, OpenFlags};

use crate::{Store, StoreError};

pub const SNAPSHOT_PREFIX: &str = "halo-snapshot-";
const SNAPSHOT_SUFFIX: &str = ".sqlite";

impl Store {
    /// Copies the whole database (already-encrypted records) to `dir`.
    pub fn snapshot_to(&self, dir: &Path, stamp: &str) -> Result<PathBuf, StoreError> {
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("{SNAPSHOT_PREFIX}{stamp}{SNAPSHOT_SUFFIX}"));
        self.conn.backup(DatabaseName::Main, &path, None)?;
        Ok(path)
    }
}

/// Snapshot files in `dir`, oldest first.
pub fn list_snapshots(dir: &Path) -> Result<Vec<PathBuf>, StoreError> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let is_snapshot = path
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

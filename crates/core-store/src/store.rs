use std::path::{Path, PathBuf};

use rusqlite::{Connection, DatabaseName};

use crate::StoreError;

/// SQLite `meta` key for the serialized vault header; part of the persisted database format.
pub const META_HEADER: &str = "vault_header";

pub(crate) const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_sync.sql"),
];

/// SQLite derives new sidecar modes from the database. Secure it before
/// SQLite opens it, including files left behind by earlier builds.
pub(crate) fn prepare_database(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        use std::{fs, io};
        fn restrict(path: &Path) -> io::Result<()> {
            let meta = fs::symlink_metadata(path)?;
            if !meta.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected a regular database file",
                ));
            }
            if meta.permissions().mode() & 0o077 != 0 {
                fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
            }
            Ok(())
        }
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
        {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => restrict(path)?,
            Err(e) => return Err(e),
        }
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            if let Err(e) = restrict(Path::new(&name)) {
                if e.kind() != io::ErrorKind::NotFound {
                    return Err(e);
                }
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Local SQLite database. Holds only encrypted envelopes plus sync bookkeeping.
pub struct Store {
    pub(crate) conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Self::open_with(path, MIGRATIONS)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let mut conn = Connection::open_in_memory()?;
        migrate(&mut conn, MIGRATIONS, None)?;
        Ok(Self { conn })
    }

    /// Fails with [`StoreError::TooNew`] if the database was written by a newer build.
    pub(crate) fn open_with(path: &Path, migrations: &[&str]) -> Result<Self, StoreError> {
        prepare_database(path)?;
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_millis(5_000))?;
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0))?;
        let current = user_version(&conn)? as usize;
        let backup = if current > 0 && current < migrations.len() {
            let backup_path = path.with_extension(format!("pre-v{}.bak", migrations.len()));
            prepare_database(&backup_path)?;
            conn.backup(DatabaseName::Main, &backup_path, None)?;
            Some(backup_path)
        } else {
            None
        };
        migrate(&mut conn, migrations, backup)?;
        Ok(Self { conn })
    }

    pub fn schema_version(&self) -> Result<u32, StoreError> {
        user_version(&self.conn)
    }
}

fn user_version(conn: &Connection) -> Result<u32, StoreError> {
    Ok(conn.pragma_query_value(None, "user_version", |r| r.get(0))?)
}

pub(crate) fn migrate(
    conn: &mut Connection,
    migrations: &[&str],
    backup: Option<PathBuf>,
) -> Result<(), StoreError> {
    let current = user_version(conn)? as usize;
    if current > migrations.len() {
        return Err(StoreError::TooNew {
            found: current as u32,
            supported: migrations.len() as u32,
        });
    }
    for (i, sql) in migrations.iter().enumerate().skip(current) {
        let version = (i + 1) as u32;
        let step = |conn: &mut Connection| -> rusqlite::Result<()> {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", version)?;
            tx.commit()
        };
        step(conn).map_err(|source| StoreError::Migration {
            version,
            source,
            backup: backup.clone(),
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const V1: &str = MIGRATIONS[0];

    #[test]
    #[cfg(unix)]
    fn database_and_exports_are_private_even_after_upgrade() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        drop(Store::open_with(&path, &[V1]).unwrap());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let s = Store::open(&path).unwrap();
        let snapshots = dir.path().join("snapshots");
        let snapshot = s.snapshot_to(&snapshots, "one").unwrap();
        let export = dir.path().join("export");
        fs::write(&export, b"old").unwrap();
        fs::set_permissions(&export, fs::Permissions::from_mode(0o644)).unwrap();
        s.export_quarantine(&export).unwrap();
        for file in [
            path.clone(),
            path.with_extension("pre-v2.bak"),
            dir.path().join("db-wal"),
            dir.path().join("db-shm"),
            snapshot,
            export,
            snapshots,
        ] {
            assert_eq!(
                fs::metadata(&file).unwrap().permissions().mode() & 0o077,
                0,
                "{file:?}"
            );
        }
    }

    #[test]
    fn file_store_uses_wal() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("halo.sqlite")).unwrap();
        let mode: String = s
            .conn
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
    }

    #[test]
    fn reopening_does_not_rerun_migrations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.sqlite");
        {
            let s = Store::open(&path).unwrap();
            s.conn
                .execute("INSERT INTO meta (key, value) VALUES ('k', x'01')", [])
                .unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(s.schema_version().unwrap(), MIGRATIONS.len() as u32);
        let n: i64 = s
            .conn
            .query_row("SELECT COUNT(*) FROM meta", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn upgrading_backs_up_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.sqlite");
        drop(Store::open_with(&path, &[V1]).unwrap());
        let s = Store::open_with(&path, &[V1, "CREATE TABLE extra (x INTEGER);"]).unwrap();
        assert_eq!(s.schema_version().unwrap(), 2);
        assert!(path.with_extension("pre-v2.bak").exists());
    }

    #[test]
    fn newer_database_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.sqlite");
        drop(Store::open_with(&path, &[V1, "CREATE TABLE extra (x INTEGER);"]).unwrap());
        match Store::open_with(&path, &[V1]).err().unwrap() {
            StoreError::TooNew { found, supported } => {
                assert_eq!(found, 2);
                assert_eq!(supported, 1);
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn failed_migration_keeps_previous_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.sqlite");
        drop(Store::open_with(&path, &[V1]).unwrap());
        let err = Store::open_with(&path, &[V1, "THIS IS NOT SQL;"])
            .err()
            .unwrap();
        match err {
            StoreError::Migration {
                version, backup, ..
            } => {
                assert_eq!(version, 2);
                assert!(backup.unwrap().exists());
            }
            other => panic!("unexpected error: {other}"),
        }
        assert_eq!(
            Store::open_with(&path, &[V1])
                .unwrap()
                .schema_version()
                .unwrap(),
            1
        );
    }
}

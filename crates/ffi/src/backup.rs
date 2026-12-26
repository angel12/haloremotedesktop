//! Vault export, restore and daily snapshots.
//!
//! The database holds only encrypted envelopes plus the vault header, so a copy
//! of it is an encrypted backup: opening it still needs the passphrase or the
//! Recovery Key.
//!
//! These synchronous APIs perform blocking filesystem/SQLite work: callers must
//! run them on a blocking executor, never the UI thread or a session worker.
//! The Swift CoreStore uses Task.detached. The core lock intentionally spans the
//! copy/replacement: releasing it without a separate operation gate could race
//! restore or a vault switch. with_vault_store checks the current phase under
//! that lock when the queued operation actually starts. Do not snapshot a store
//! pointer or authorize against an earlier UI phase before dispatching work.

use std::path::{Path, PathBuf};

use halo_core_store::{
    check_backup, list_snapshots, prune_daily_snapshots, snapshot_stamp, sync_keys, SNAPSHOT_PREFIX,
};
use halo_core_vault::{derive_cak, VaultHeader, CAK_DERIVED_KEY_ID};
use zeroize::Zeroizing;

use crate::error::{ErrorKind, HaloError};
use crate::halo_core::{now_ms, HaloCore, Phase, META_HEADER};
use crate::server_move::META_ICLOUD_COPY;
use crate::server_recovery_vault::META_RECOVERY_NOTICE;
use crate::server_trust::{META_SERVER_CHECKPOINT, META_SERVER_LOG};
use crate::server_vault::{META_SERVER_GRANT, META_SERVER_USER};
use crate::sync::{META_MOVED_TO, META_SERVER_MOVE};

const KEEP_SNAPSHOTS: usize = 7;
const SNAPSHOT_SUFFIX: &str = ".sqlite";
const PRE_RESTORE: &str = "-pre-restore";
const MS_PER_DAY: i64 = 86_400_000;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SnapshotInfo {
    pub path: String,
    pub taken_at_ms: i64,
    pub pre_restore: bool,
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Civil date `(year, month, day)` for days since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// `YYYYMMDDTHHMMSSZ` in UTC.
fn format_stamp(ms: i64) -> String {
    let days = ms.div_euclid(MS_PER_DAY);
    let secs = ms.rem_euclid(MS_PER_DAY) / 1000;
    let (y, mo, d) = civil_from_days(days);
    format!(
        "{y:04}{mo:02}{d:02}T{:02}{:02}{:02}Z",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// Parses the leading `YYYYMMDDTHHMMSSZ` of `stamp` into UTC milliseconds.
fn parse_stamp(stamp: &str) -> Option<i64> {
    let b = stamp.as_bytes();
    if b.len() < 16 || b[8] != b'T' || b[15] != b'Z' {
        return None;
    }
    let suffix = &stamp[16..];
    if !suffix.is_empty()
        && !(suffix.len() > 1
            && suffix.starts_with('-')
            && suffix[1..]
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c == b'-'))
    {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let part = stamp.get(r)?;
        if part.bytes().all(|c| c.is_ascii_digit()) {
            part.parse().ok()
        } else {
            None
        }
    };
    let (y, mo, d) = (num(0..4)?, num(4..6)?, num(6..8)?);
    let (h, mi, s) = (num(9..11)?, num(11..13)?, num(13..15)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 59 {
        return None;
    }
    let days = days_from_civil(y, mo, d);
    if civil_from_days(days) != (y, mo, d) {
        return None;
    }
    Some(days * MS_PER_DAY + (h * 3600 + mi * 60 + s) * 1000)
}

/// A plain daily snapshot has exactly a 16-character stamp, no suffix.
fn is_daily(path: &Path) -> bool {
    snapshot_stamp(path).is_some_and(|s| s.len() == 16)
}

/// Canonical form of `path`, which may not exist yet: its folder is resolved.
fn canonical(path: &Path) -> Option<PathBuf> {
    if let Ok(p) = path.canonicalize() {
        return Some(p);
    }
    Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?))
}

/// The vault header saved in `store`.
fn stored_header(store: &halo_core_store::Store) -> Result<VaultHeader, HaloError> {
    let bytes = store
        .meta_get(META_HEADER)
        .map_err(HaloError::from_store)?
        .ok_or_else(|| HaloError::invalid("There is no vault to back up yet."))?;
    VaultHeader::from_json(&bytes).map_err(HaloError::from_vault)
}

/// `meta` a server vault's backup leaves out (with its sync phase set to
/// off): the server account, its sync and engine state, the cached grant, the
/// verified member log and its checkpoint, and any Move to Server progress.
/// Added with Add Backup, the copy then doesn't offer to resume syncing.
const SERVER_ONLY_META: &[&str] = &[
    sync_keys::ACCOUNT,
    sync_keys::ENGINE_STATE,
    sync_keys::REMOTE_HEADER,
    sync_keys::REMOTE_HEADER_VERSION,
    sync_keys::HEADER_VERSION,
    sync_keys::HEADER_DIRTY,
    sync_keys::NOTICE,
    META_SERVER_GRANT,
    META_SERVER_USER,
    META_SERVER_LOG,
    META_SERVER_CHECKPOINT,
    META_SERVER_MOVE,
    META_RECOVERY_NOTICE,
    META_MOVED_TO,
    META_ICLOUD_COPY,
];

fn needs_passphrase() -> HaloError {
    HaloError::invalid("Choose a passphrase for this backup: this vault has none of its own.")
}

fn not_a_backup() -> HaloError {
    HaloError::invalid("That file isn't a Halo backup.")
}

/// Reject live database and sidecar aliases before reading or staging a backup.
fn reject_live_path(data_dir: &Path, path: &Path) -> Result<(), HaloError> {
    let Some(target) = canonical(path) else {
        return Ok(());
    };
    let Some(dir) = data_dir.canonicalize().ok() else {
        return Ok(());
    };
    let live = ["halo.sqlite", "halo.sqlite-wal", "halo.sqlite-shm"];
    if live.iter().any(|n| {
        let live = dir.join(n);
        if canonical(&live).as_ref() == Some(&target) {
            return true;
        }
        #[cfg(unix)]
        if let (Ok(a), Ok(b)) = (live.metadata(), target.metadata()) {
            use std::os::unix::fs::MetadataExt;
            return a.dev() == b.dev() && a.ino() == b.ino();
        }
        false
    }) {
        return Err(HaloError::invalid(
            "Choose a different file; that one is Halo's own vault.",
        ));
    }
    Ok(())
}

impl HaloCore {
    pub(crate) fn reject_live_path(&self, path: &Path) -> Result<(), HaloError> {
        reject_live_path(self.data_dir(), path)
    }

    pub(crate) fn snapshot_if_due_at(&self, now_ms: i64) -> Result<bool, HaloError> {
        let dir = self.snapshots_dir();
        let today = &format_stamp(now_ms)[..8];
        let written = self.with_vault_store(|store| {
            let existing = list_snapshots(&dir).map_err(HaloError::from_store)?;
            if existing
                .iter()
                .filter(|p| is_daily(p))
                .any(|p| snapshot_stamp(p).is_some_and(|s| s.starts_with(today)))
            {
                return Ok(false);
            }
            store
                .snapshot_to(&dir, &format_stamp(now_ms))
                .map_err(HaloError::from_store)?;
            prune_daily_snapshots(&dir, KEEP_SNAPSHOTS).map_err(HaloError::from_store)?;
            Ok(true)
        })?;
        Ok(written.unwrap_or(false))
    }
}

pub(crate) fn snapshot_before_restore(
    store: &halo_core_store::Store,
    dir: &Path,
    mut at: i64,
) -> Result<(), HaloError> {
    loop {
        let stamp = format!("{}{PRE_RESTORE}", format_stamp(at));
        if !dir
            .join(format!("{SNAPSHOT_PREFIX}{stamp}{SNAPSHOT_SUFFIX}"))
            .exists()
        {
            store
                .snapshot_to(dir, &stamp)
                .map_err(HaloError::from_store)?;
            return Ok(());
        }
        at += 1000;
    }
}

/// Repairs a vault whose header prevents opening HaloCore. No core or other
/// database user may be alive for this directory. Preserves the damaged database.
/// The caller must obtain replacement consent: validation is structural and does
/// not prove possession of the backup's passphrase or Recovery Key.
#[uniffi::export]
pub fn recover_backup(data_dir: String, path: String) -> Result<(), HaloError> {
    let dir = Path::new(&data_dir);
    reject_live_path(dir, Path::new(&path))?;
    let mut staged =
        halo_core_store::Store::prepare_restore(Path::new(&path)).map_err(HaloError::from_store)?;
    let header = staged
        .meta_get("vault_header")
        .map_err(HaloError::from_store)?
        .ok_or_else(not_a_backup)?;
    VaultHeader::from_json(&header).map_err(|_| not_a_backup())?;
    let mut live =
        halo_core_store::Store::open(&dir.join("halo.sqlite")).map_err(HaloError::from_store)?;
    crate::server_vault::settle_restored_server_state(&mut staged, &live)
        .map_err(HaloError::from_store)?;
    snapshot_before_restore(&live, &dir.join("snapshots"), now_ms())?;
    live.replace_from_prepared(&staged)
        .map_err(HaloError::from_store)
}

#[uniffi::export]
impl HaloCore {
    /// Writes a full, still-encrypted copy of the vault to `path`, replacing
    /// any file there. A vault that [`Self::backup_needs_passphrase`] is
    /// refused: use [`Self::export_backup_with_passphrase`].
    pub fn export_backup(&self, path: String) -> Result<(), HaloError> {
        self.reject_live_path(Path::new(&path))?;
        self.with_vault_store(|store| {
            if !stored_header(store)?.has_secret_wraps() {
                return Err(needs_passphrase());
            }
            store
                .copy_to(Path::new(&path))
                .map_err(HaloError::from_store)
        })?
        .ok_or_else(|| HaloError::invalid("There is no vault to back up yet."))
    }

    /// True when the vault's header has no passphrase or Recovery Key wraps
    /// (a server vault, spec 2026-11-08 §5.2): a plain copy would open only
    /// with the server account, so exporting it needs a backup passphrase.
    pub fn backup_needs_passphrase(&self) -> Result<bool, HaloError> {
        self.with_vault_store(|store| Ok(!stored_header(store)?.has_secret_wraps()))?
            .ok_or_else(|| HaloError::invalid("There is no vault to back up yet."))
    }

    /// Exports a vault that [`Self::backup_needs_passphrase`]: the copy's
    /// header also wraps the vault key under `passphrase` and a new Recovery
    /// Key, which is returned (shown once), and the copy has sync off and no
    /// server state (`SERVER_ONLY_META`), so it is a plain Local vault. The
    /// vault must be unlocked; it is unchanged. Slow (key derivation).
    pub fn export_backup_with_passphrase(
        &self,
        path: String,
        passphrase: String,
    ) -> Result<String, HaloError> {
        self.export_backup_with_passphrase_using(path, passphrase, || {})
    }

    /// Replaces the vault with the backup at `path` and leaves it locked.
    /// An existing vault is snapshotted first (`*-pre-restore`).
    /// Callers must confirm replacement and warn that the backup's credentials
    /// are required. Structural validation does not verify those credentials.
    pub fn restore_backup(&self, path: String) -> Result<(), HaloError> {
        let source = Path::new(&path);
        self.reject_live_path(source)?;
        let header = check_backup(source).map_err(|e| match e {
            halo_core_store::StoreError::TooNew { .. } => HaloError::new(
                ErrorKind::Invalid,
                "This backup was made by a newer version of Halo.",
                false,
            ),
            other => HaloError::from_store(other),
        })?;
        VaultHeader::from_json(&header).map_err(|_| not_a_backup())?;
        self.restore_store_from(source, now_ms())
    }

    /// Writes today's snapshot if there isn't one yet and keeps the newest 7.
    /// Returns whether one was written.
    pub fn snapshot_if_due(&self) -> Result<bool, HaloError> {
        self.snapshot_if_due_at(now_ms())
    }

    /// Local snapshots, newest first.
    pub fn list_snapshots(&self) -> Result<Vec<SnapshotInfo>, HaloError> {
        let paths = list_snapshots(&self.snapshots_dir()).map_err(HaloError::from_store)?;
        let mut out: Vec<SnapshotInfo> = paths
            .iter()
            .filter_map(|p| {
                let stamp = snapshot_stamp(p)?;
                Some(SnapshotInfo {
                    path: p.to_str()?.to_string(),
                    taken_at_ms: parse_stamp(stamp)?,
                    pre_restore: stamp.ends_with(PRE_RESTORE),
                })
            })
            .collect();
        out.sort_by(|a, b| b.taken_at_ms.cmp(&a.taken_at_ms).then(b.path.cmp(&a.path)));
        Ok(out)
    }
}

impl HaloCore {
    pub(crate) fn export_backup_with_passphrase_using(
        &self,
        path: String,
        passphrase: String,
        before_copy: impl FnOnce(),
    ) -> Result<String, HaloError> {
        let passphrase = Zeroizing::new(passphrase);
        self.reject_live_path(Path::new(&path))?;
        let (header, key, kdf) = {
            let inner = self.lock_inner()?;
            match &inner.phase {
                Phase::Unlocked { repo, header, .. } => {
                    (header.clone(), repo.key().clone(), inner.kdf)
                }
                Phase::Locked { .. } => {
                    return Err(HaloError::invalid("Unlock the vault to export it."))
                }
                Phase::NoVault { .. } => {
                    return Err(HaloError::invalid("There is no vault to back up yet."))
                }
                Phase::Swapping => {
                    return Err(HaloError::unexpected("The vault is changing state."))
                }
            }
        };
        if header.has_secret_wraps() {
            return Err(HaloError::invalid(
                "This vault opens with its own passphrase: export it without one.",
            ));
        }
        let (backup, recovery) = header
            .with_secret_wraps(&key, &passphrase, kdf)
            .map_err(HaloError::from_vault)?;
        drop(key);
        let json = backup.to_json();
        before_copy();
        self.with_unlocked(|repo, _, _, _| {
            let store = repo.store();
            if stored_header(store)? != header {
                return Err(HaloError::invalid("The vault changed. Export it again."));
            }
            // Derivation released the lock. Reframe the same rows we copy,
            // including edits made while the header stayed unchanged.
            let derived = derive_cak(repo.key(), header.vault_id);
            let to = (CAK_DERIVED_KEY_ID, &derived);
            // Selected grants have no CAK. Derived frames already need no
            // work, so all other frames use only the individual CKs we hold.
            let from = repo
                .keys()
                .cak
                .as_ref()
                .map(|(id, cak)| (*id, cak))
                .unwrap_or(to);
            let reframed = repo
                .reframed_credentials(from, to)
                .map_err(HaloError::from_repo)?;
            let mut changes: Vec<(&str, Option<&[u8]>)> = vec![
                (META_HEADER, Some(&json)),
                (sync_keys::PHASE, Some(sync_keys::PHASE_OFF)),
            ];
            changes.extend(SERVER_ONLY_META.iter().map(|key| (*key, None)));
            store
                .copy_to_with_meta(Path::new(&path), &changes)
                .map_err(HaloError::from_store)?;
            if reframed.is_empty() {
                return Ok(());
            }
            let write = || -> Result<(), halo_core_store::StoreError> {
                let mut copy = halo_core_store::Store::open(Path::new(&path))?;
                reframed.iter().try_for_each(|row| copy.put_remote(row))
            };
            write().map_err(|e| {
                let _ = std::fs::remove_file(&path);
                HaloError::from_store(e)
            })
        })?;
        Ok(recovery.display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::halo_core::unlocked_test_core;
    use crate::{Position, VaultState};
    use halo_core_vault::KdfParams;

    const DAY: i64 = MS_PER_DAY;
    // 2026-11-01T12:34:56Z
    const T0: i64 = 1_793_536_496_000;

    fn open(dir: &Path) -> std::sync::Arc<HaloCore> {
        HaloCore::open_with_kdf(dir, KdfParams::INSECURE_FOR_TESTS).unwrap()
    }

    fn names(c: &HaloCore) -> Vec<String> {
        let mut v: Vec<String> = c
            .children(None)
            .unwrap()
            .into_iter()
            .map(|n| n.name)
            .collect();
        v.sort();
        v
    }

    fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
        r.err().expect("expected an error").kind()
    }

    #[test]
    fn invalid_backups_preserve_live_bytes_cache_and_existing_snapshot() {
        for bad in ["empty", "truncated", "random", "schema", "header"] {
            let (d, c) = unlocked_test_core();
            c.create_folder(None, "Keep".into(), Position::End).unwrap();
            c.snapshot_if_due_at(T0).unwrap();
            let snapshots = c.list_snapshots().unwrap();
            let saved = std::fs::read(&snapshots[0].path).unwrap();
            let source = d.path().join("bad.sqlite");
            c.export_backup(source.to_str().unwrap().into()).unwrap();
            match bad {
                "empty" => std::fs::write(&source, []).unwrap(),
                "truncated" => {
                    let bytes = std::fs::read(&source).unwrap();
                    std::fs::write(&source, &bytes[..100]).unwrap();
                }
                "random" => std::fs::write(&source, [0xa5; 4096]).unwrap(),
                "schema" => {
                    let conn = rusqlite::Connection::open(&source).unwrap();
                    conn.execute_batch("DROP TABLE inbox").unwrap();
                }
                _ => {
                    let mut store = halo_core_store::Store::open(&source).unwrap();
                    store.meta_set("vault_header", b"broken").unwrap();
                }
            }
            let live = d.path().join("halo.sqlite");
            let before = std::fs::read(&live).unwrap();
            assert!(
                c.restore_backup(source.to_str().unwrap().into()).is_err(),
                "{bad}"
            );
            assert_eq!(std::fs::read(&live).unwrap(), before, "{bad}");
            assert_eq!(c.state(), VaultState::Unlocked);
            assert_eq!(names(&c), ["Keep"]);
            drop(c);
            let mut store = halo_core_store::Store::open(&live).unwrap();
            store.meta_set("vault_header", b"broken").unwrap();
            drop(store);
            assert_eq!(
                HaloCore::open(d.path().to_str().unwrap().into())
                    .err()
                    .unwrap()
                    .kind(),
                ErrorKind::CorruptHeader
            );
            let before = std::fs::read(&live).unwrap();
            assert!(
                recover_backup(
                    d.path().to_str().unwrap().into(),
                    source.to_str().unwrap().into()
                )
                .is_err(),
                "{bad}"
            );
            assert_eq!(std::fs::read(&live).unwrap(), before, "{bad}");
            assert_eq!(std::fs::read(&snapshots[0].path).unwrap(), saved);
            assert_eq!(
                list_snapshots(&d.path().join("snapshots")).unwrap().len(),
                1
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn recovery_rejects_live_files_and_aliases_without_mutation() {
        let (d, c) = unlocked_test_core();
        drop(c);
        let live = d.path().join("halo.sqlite");
        let mut store = halo_core_store::Store::open(&live).unwrap();
        store.meta_set("vault_header", b"broken").unwrap();
        drop(store);
        assert!(HaloCore::open(d.path().to_str().unwrap().into()).is_err());
        for name in ["halo.sqlite", "halo.sqlite-wal", "halo.sqlite-shm"] {
            let file = d.path().join(name);
            if !file.exists() {
                std::fs::write(&file, b"sidecar").unwrap();
            }
            let before = std::fs::read(&file).unwrap();
            let symlink = d.path().join(format!("{name}-symlink"));
            let hardlink = d.path().join(format!("{name}-hardlink"));
            std::os::unix::fs::symlink(&file, &symlink).unwrap();
            std::fs::hard_link(&file, &hardlink).unwrap();
            for source in [&file, &symlink, &hardlink] {
                assert_eq!(
                    kind(recover_backup(
                        d.path().to_str().unwrap().into(),
                        source.to_str().unwrap().into()
                    )),
                    ErrorKind::Invalid
                );
                assert_eq!(std::fs::read(&file).unwrap(), before);
                assert!(!d.path().join("snapshots").exists());
            }
        }
    }

    #[test]
    fn unsupported_header_and_schema_do_not_offer_header_recovery() {
        for header in [true, false] {
            let (d, c) = unlocked_test_core();
            drop(c);
            let live = d.path().join("halo.sqlite");
            if header {
                let mut store = halo_core_store::Store::open(&live).unwrap();
                let bytes = store.meta_get("vault_header").unwrap().unwrap();
                let mut value = VaultHeader::from_json(&bytes).unwrap();
                value.version = 999;
                store.meta_set("vault_header", &value.to_json()).unwrap();
            } else {
                let conn = rusqlite::Connection::open(&live).unwrap();
                conn.pragma_update(None, "user_version", 999).unwrap();
            }
            let error = HaloCore::open(d.path().to_str().unwrap().into())
                .err()
                .unwrap();
            assert_ne!(error.kind(), ErrorKind::CorruptHeader);
        }
    }

    #[test]
    fn corrupt_header_can_be_recovered_without_a_core() {
        let (d, c) = unlocked_test_core();
        c.create_folder(None, "Recovered".into(), Position::End)
            .unwrap();
        let backup = d.path().join("healthy.sqlite");
        c.export_backup(backup.to_str().unwrap().into()).unwrap();
        drop(c);
        let mut live = halo_core_store::Store::open(&d.path().join("halo.sqlite")).unwrap();
        live.meta_set("vault_header", b"corrupt").unwrap();
        drop(live);
        for _ in 0..2 {
            assert!(HaloCore::open(d.path().to_str().unwrap().into()).is_err());
        }
        recover_backup(
            d.path().to_str().unwrap().into(),
            backup.to_str().unwrap().into(),
        )
        .unwrap();
        let c = open(d.path());
        assert_eq!(c.state(), VaultState::Locked);
        c.unlock_with_passphrase("pw".into()).unwrap();
        assert_eq!(names(&c), vec!["Recovered"]);
        let snapshots = c.list_snapshots().unwrap();
        assert_eq!(snapshots.len(), 1);
        let damaged = halo_core_store::Store::open(Path::new(&snapshots[0].path)).unwrap();
        assert_eq!(
            damaged.meta_get("vault_header").unwrap(),
            Some(b"corrupt".to_vec())
        );
        assert!(check_backup(&backup).is_ok());
    }

    #[test]
    fn same_vault_malformed_backup_preserves_cache_and_database() {
        let (d, c) = unlocked_test_core();
        c.create_folder(None, "Before".into(), Position::End)
            .unwrap();
        let backup = d.path().join("bad.sqlite");
        c.export_backup(backup.to_str().unwrap().into()).unwrap();
        c.create_folder(None, "After".into(), Position::End)
            .unwrap();
        let conn = rusqlite::Connection::open(&backup).unwrap();
        conn.execute_batch("DROP TABLE inbox").unwrap();
        drop(conn);
        assert!(c.restore_backup(backup.to_str().unwrap().into()).is_err());
        assert_eq!(c.state(), VaultState::Unlocked);
        assert_eq!(names(&c), vec!["After", "Before"]);
        c.lock();
        c.unlock_with_passphrase("pw".into()).unwrap();
        assert_eq!(names(&c), vec!["After", "Before"]);
        assert!(c.list_snapshots().unwrap().is_empty());
    }

    #[test]
    fn civil_dates() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2000, 2, 29), 11_016);
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(format_stamp(0), "19700101T000000Z");
        assert_eq!(format_stamp(T0), "20261101T123456Z");
        assert_eq!(parse_stamp("20261101T123456Z"), Some(T0));
        assert_eq!(parse_stamp("20261101T123456Z-pre-restore"), Some(T0));
        assert_eq!(parse_stamp("20260231T000000Z"), None);
        assert_eq!(parse_stamp("garbage"), None);
    }

    #[test]
    fn export_then_restore_round_trip() {
        let (d, c) = unlocked_test_core();
        c.create_folder(None, "Keep".into(), Position::End).unwrap();
        let out = d.path().join("out.halobackup");
        c.export_backup(out.to_str().unwrap().into()).unwrap();
        c.create_folder(None, "Extra".into(), Position::End)
            .unwrap();
        c.restore_backup(out.to_str().unwrap().into()).unwrap();
        assert_eq!(c.state(), VaultState::Locked);
        c.unlock_with_passphrase("pw".into()).unwrap();
        assert_eq!(names(&c), vec!["Keep"]);
    }

    #[test]
    fn restore_into_a_fresh_core() {
        let (d, c) = unlocked_test_core();
        c.create_folder(None, "Keep".into(), Position::End).unwrap();
        let out = d.path().join("out.halobackup");
        c.export_backup(out.to_str().unwrap().into()).unwrap();
        let d2 = tempfile::tempdir().unwrap();
        let fresh = open(d2.path());
        assert_eq!(fresh.state(), VaultState::NoVault);
        fresh.restore_backup(out.to_str().unwrap().into()).unwrap();
        assert_eq!(fresh.state(), VaultState::Locked);
        assert!(fresh.list_snapshots().unwrap().is_empty());
        fresh.unlock_with_passphrase("pw".into()).unwrap();
        assert_eq!(names(&fresh), vec!["Keep"]);
        drop(open(d2.path()));
    }

    #[test]
    fn restoring_another_vault_changes_the_passphrase() {
        let (d, other) = unlocked_test_core();
        other
            .change_passphrase("pw".into(), "other".into())
            .unwrap();
        let out = d.path().join("other.halobackup");
        other.export_backup(out.to_str().unwrap().into()).unwrap();
        let (_d2, c) = unlocked_test_core();
        c.restore_backup(out.to_str().unwrap().into()).unwrap();
        assert_eq!(c.state(), VaultState::Locked);
        assert_eq!(
            kind(c.unlock_with_passphrase("pw".into())),
            ErrorKind::WrongPassphrase
        );
        c.unlock_with_passphrase("other".into()).unwrap();
    }

    #[test]
    fn a_rejected_file_changes_nothing() {
        let (d, c) = unlocked_test_core();
        c.create_folder(None, "Keep".into(), Position::End).unwrap();
        let bad = d.path().join("bad.bin");
        std::fs::write(&bad, vec![7u8; 4096]).unwrap();
        let e = c.restore_backup(bad.to_str().unwrap().into()).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Invalid);
        assert_eq!(c.state(), VaultState::Unlocked);
        assert_eq!(names(&c), vec!["Keep"]);
        assert!(c.list_snapshots().unwrap().is_empty());
    }

    #[test]
    fn restore_leaves_one_pre_restore_snapshot_that_restores() {
        let (d, c) = unlocked_test_core();
        c.create_folder(None, "Old".into(), Position::End).unwrap();
        let out = d.path().join("out.halobackup");
        c.export_backup(out.to_str().unwrap().into()).unwrap();
        c.create_folder(None, "New".into(), Position::End).unwrap();
        c.restore_backup(out.to_str().unwrap().into()).unwrap();
        let snaps = c.list_snapshots().unwrap();
        assert_eq!(snaps.len(), 1);
        assert!(snaps[0].pre_restore);
        assert!(snaps[0].path.ends_with("-pre-restore.sqlite"));
        c.restore_backup(snaps[0].path.clone()).unwrap();
        c.unlock_with_passphrase("pw".into()).unwrap();
        assert_eq!(names(&c), vec!["New", "Old"]);
    }

    #[test]
    fn snapshots_are_daily_and_pruned() {
        let (_d, c) = unlocked_test_core();
        assert!(c.snapshot_if_due_at(T0).unwrap());
        assert!(!c.snapshot_if_due_at(T0 + 1000).unwrap());
        assert!(c.snapshot_if_due_at(T0 + DAY).unwrap());
        for i in 2..9 {
            assert!(c.snapshot_if_due_at(T0 + i * DAY).unwrap());
        }
        let snaps = c.list_snapshots().unwrap();
        assert_eq!(snaps.len(), 7);
        assert_eq!(snaps[0].taken_at_ms, T0 + 8 * DAY);
        assert_eq!(snaps[6].taken_at_ms, T0 + 2 * DAY);
    }

    #[test]
    fn no_vault_has_nothing_to_snapshot_or_export() {
        let d = tempfile::tempdir().unwrap();
        let c = open(d.path());
        assert!(!c.snapshot_if_due_at(T0).unwrap());
        assert_eq!(
            kind(c.export_backup(d.path().join("x").to_str().unwrap().into())),
            ErrorKind::Invalid
        );
    }

    #[test]
    fn list_is_newest_first_with_flags() {
        let (d, c) = unlocked_test_core();
        c.snapshot_if_due_at(T0).unwrap();
        c.snapshot_if_due_at(T0 + DAY).unwrap();
        let dir = d.path().join("snapshots");
        let pre = dir.join(format!(
            "{SNAPSHOT_PREFIX}{}{PRE_RESTORE}{SNAPSHOT_SUFFIX}",
            format_stamp(T0 + 2 * DAY)
        ));
        std::fs::copy(
            dir.join(format!(
                "{SNAPSHOT_PREFIX}{}{SNAPSHOT_SUFFIX}",
                format_stamp(T0)
            )),
            &pre,
        )
        .unwrap();
        std::fs::write(dir.join("halo-snapshot-junk.sqlite"), b"x").unwrap();
        let snaps = c.list_snapshots().unwrap();
        let got: Vec<(i64, bool)> = snaps
            .iter()
            .map(|s| (s.taken_at_ms, s.pre_restore))
            .collect();
        assert_eq!(
            got,
            vec![(T0 + 2 * DAY, true), (T0 + DAY, false), (T0, false)]
        );
    }

    #[test]
    fn pre_restore_snapshots_survive_daily_pruning_and_dont_count_as_daily() {
        let (d, c) = unlocked_test_core();
        let dir = d.path().join("snapshots");
        c.snapshot_if_due_at(T0 - DAY).unwrap();
        let pre = format!(
            "{SNAPSHOT_PREFIX}{}{PRE_RESTORE}{SNAPSHOT_SUFFIX}",
            format_stamp(T0 - 20 * DAY)
        );
        std::fs::copy(
            dir.join(format!(
                "{SNAPSHOT_PREFIX}{}{SNAPSHOT_SUFFIX}",
                format_stamp(T0 - DAY)
            )),
            dir.join(&pre),
        )
        .unwrap();
        let sync = format!(
            "{SNAPSHOT_PREFIX}{}-presync{SNAPSHOT_SUFFIX}",
            format_stamp(T0 - 21 * DAY)
        );
        std::fs::copy(dir.join(&pre), dir.join(&sync)).unwrap();
        // A pre-restore taken today does not stand in for today's daily.
        let today_pre = format!(
            "{SNAPSHOT_PREFIX}{}{PRE_RESTORE}{SNAPSHOT_SUFFIX}",
            format_stamp(T0 - 1000)
        );
        std::fs::copy(dir.join(&pre), dir.join(&today_pre)).unwrap();
        assert!(c.snapshot_if_due_at(T0).unwrap());
        for i in 1..9 {
            assert!(c.snapshot_if_due_at(T0 + i * DAY).unwrap());
        }
        let snaps = c.list_snapshots().unwrap();
        let daily = snaps
            .iter()
            .filter(|s| is_daily(Path::new(&s.path)))
            .count();
        assert_eq!(daily, 7);
        assert!(snaps
            .iter()
            .any(|s| s.path.ends_with(&pre) && s.pre_restore));
        assert!(snaps.iter().any(|s| s.path.ends_with(&today_pre)));
        let ps = snaps.iter().find(|s| s.path.ends_with(&sync)).unwrap();
        assert!(!ps.pre_restore);
        assert_eq!(snaps.len(), 7 + 3);
    }

    #[test]
    fn stamps_are_parsed_strictly() {
        assert_eq!(parse_stamp("20261101T123456Z-presync"), Some(T0));
        for bad in [
            "20261101T123456Zjunk",
            "20261101T123456Z-",
            "20261101T123456Z-Pre",
            "20261101T123456Z-a1",
            "20261101T123456Z ",
            "+0261101T123456Z",
            "20261101T123456",
        ] {
            assert_eq!(parse_stamp(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_live_database_is_not_a_backup_path() {
        let (d, c) = unlocked_test_core();
        c.create_folder(None, "Keep".into(), Position::End).unwrap();
        for name in ["halo.sqlite", "halo.sqlite-wal", "halo.sqlite-shm"] {
            let p = d.path().join(name);
            assert_eq!(
                kind(c.export_backup(p.to_str().unwrap().into())),
                ErrorKind::Invalid
            );
            assert_eq!(
                kind(c.restore_backup(p.to_str().unwrap().into())),
                ErrorKind::Invalid
            );
            assert_eq!(
                kind(c.export_quarantine(p.to_str().unwrap().into())),
                ErrorKind::Invalid
            );
            let dotted = d.path().join(".").join(name);
            assert_eq!(
                kind(c.export_backup(dotted.to_str().unwrap().into())),
                ErrorKind::Invalid
            );
        }
        assert_eq!(c.state(), VaultState::Unlocked);
        assert_eq!(names(&c), vec!["Keep"]);
    }

    #[cfg(unix)]
    #[test]
    fn quarantine_export_rejects_vault_aliases() {
        let (d, c) = unlocked_test_core();
        let live = d.path().join("halo.sqlite");
        let hard = d.path().join("hard");
        let symbolic = d.path().join("symbolic");
        std::fs::hard_link(&live, &hard).unwrap();
        std::os::unix::fs::symlink(&live, &symbolic).unwrap();
        for path in [hard, symbolic] {
            assert_eq!(
                kind(c.export_quarantine(path.to_str().unwrap().into())),
                ErrorKind::Invalid
            );
        }
        assert_eq!(c.state(), VaultState::Unlocked);
    }

    #[test]
    fn a_failing_pre_restore_snapshot_aborts_the_restore() {
        let (d, c) = unlocked_test_core();
        c.create_folder(None, "Old".into(), Position::End).unwrap();
        let out = d.path().join("out.halobackup");
        c.export_backup(out.to_str().unwrap().into()).unwrap();
        c.create_folder(None, "New".into(), Position::End).unwrap();
        std::fs::write(d.path().join("snapshots"), b"a file, not a folder").unwrap();
        assert!(c.restore_backup(out.to_str().unwrap().into()).is_err());
        assert_eq!(c.state(), VaultState::Unlocked);
        assert_eq!(names(&c), vec!["New", "Old"]);
    }
}

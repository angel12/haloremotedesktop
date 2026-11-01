//! Vault export, restore and daily snapshots.
//!
//! The database holds only encrypted envelopes plus the vault header, so a copy
//! of it is an encrypted backup: opening it still needs the passphrase or the
//! Recovery Key.

use std::path::Path;

use halo_core_store::{check_backup, list_snapshots, prune_snapshots, SNAPSHOT_PREFIX};
use halo_core_vault::VaultHeader;

use crate::error::{ErrorKind, HaloError};
use crate::halo_core::{now_ms, HaloCore};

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

/// The stamp part of a snapshot file name, without prefix and suffix.
fn stamp_of(path: &Path) -> Option<&str> {
    path.file_name()?
        .to_str()?
        .strip_prefix(SNAPSHOT_PREFIX)?
        .strip_suffix(SNAPSHOT_SUFFIX)
}

fn not_a_backup() -> HaloError {
    HaloError::invalid("That file isn't a Halo backup.")
}

impl HaloCore {
    pub(crate) fn snapshot_if_due_at(&self, now_ms: i64) -> Result<bool, HaloError> {
        let dir = self.snapshots_dir();
        let today = &format_stamp(now_ms)[..8];
        let written = self.with_vault_store(|store| {
            let existing = list_snapshots(&dir).map_err(HaloError::from_store)?;
            if existing
                .iter()
                .any(|p| stamp_of(p).is_some_and(|s| s.starts_with(today)))
            {
                return Ok(false);
            }
            store
                .snapshot_to(&dir, &format_stamp(now_ms))
                .map_err(HaloError::from_store)?;
            prune_snapshots(&dir, KEEP_SNAPSHOTS).map_err(HaloError::from_store)?;
            Ok(true)
        })?;
        Ok(written.unwrap_or(false))
    }
}

#[uniffi::export]
impl HaloCore {
    /// Writes a full, still-encrypted copy of the vault to `path`, replacing
    /// any file there.
    pub fn export_backup(&self, path: String) -> Result<(), HaloError> {
        self.with_vault_store(|store| {
            store
                .copy_to(Path::new(&path))
                .map_err(HaloError::from_store)
        })?
        .ok_or_else(|| HaloError::invalid("There is no vault to back up yet."))
    }

    /// Replaces the vault with the backup at `path` and leaves it locked.
    /// An existing vault is snapshotted first (`*-pre-restore`).
    pub fn restore_backup(&self, path: String) -> Result<(), HaloError> {
        let source = Path::new(&path);
        let header = check_backup(source).map_err(|e| match e {
            halo_core_store::StoreError::TooNew { .. } => HaloError::new(
                ErrorKind::Invalid,
                "This backup was made by a newer version of Halo.",
                false,
            ),
            other => HaloError::from_store(other),
        })?;
        VaultHeader::from_json(&header).map_err(|_| not_a_backup())?;
        // Never reuse a name: the file being restored may be an earlier
        // pre-restore snapshot taken in this same second.
        let dir = self.snapshots_dir();
        let mut at = now_ms();
        let stamp = loop {
            let stamp = format!("{}{PRE_RESTORE}", format_stamp(at));
            if !dir
                .join(format!("{SNAPSHOT_PREFIX}{stamp}{SNAPSHOT_SUFFIX}"))
                .exists()
            {
                break stamp;
            }
            at += 1000;
        };
        self.restore_store_from(source, &stamp)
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
                let stamp = stamp_of(p)?;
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
}

//! Staged key rotations (spec §5.3): a Manager re-encrypts the vault's
//! records under a new key and stages them here; the commit swaps them in.

use halo_server_api::{StagedRecord, RTYPE_OVERLAY};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::StoreError;

/// A rotation with no request for this long is abandoned.
pub const ROTATION_IDLE_SECS: i64 = 60 * 60;

/// An open rotation. A vault has at most one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rotation {
    pub id: Uuid,
    pub vault_id: Uuid,
    pub by_user: Uuid,
    pub new_key_id: u32,
    /// The membership log head `seq` the rotation was started against.
    pub base_seq: u64,
    pub started_at: i64,
    /// The last request on the rotation.
    pub touched_at: i64,
}

/// What [`commit_staged_rotation`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StagedCommit {
    /// The staged records replaced the live ones.
    Committed {
        /// How many records were replaced.
        records: u64,
        /// The highest `seq` assigned, `None` if the vault had no records.
        last_seq: Option<u64>,
    },
    /// Nothing changed: these live records have no staged copy of their
    /// current version, or were staged but have since changed or been
    /// deleted (ascending).
    ChangedSinceStage(Vec<String>),
}

fn seq_in(seq: u64) -> i64 {
    i64::try_from(seq).unwrap_or(i64::MAX)
}

fn rotation_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Rotation> {
    Ok(Rotation {
        id: row.get(0)?,
        vault_id: row.get(1)?,
        by_user: row.get(2)?,
        new_key_id: row.get(3)?,
        base_seq: u64::try_from(row.get::<_, i64>(4)?).unwrap_or(0),
        started_at: row.get(5)?,
        touched_at: row.get(6)?,
    })
}

const ROTATION_COLUMNS: &str =
    "id, vault_id, by_user, new_key_id, base_seq, started_at, touched_at";

/// Opens a rotation. Returns false (and changes nothing) if the vault
/// already has one; call [`abandon_stale_rotation`] first.
pub fn create_rotation(
    conn: &Connection,
    vault_id: Uuid,
    id: Uuid,
    by_user: Uuid,
    new_key_id: u32,
    base_seq: u64,
    now: i64,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "INSERT OR IGNORE INTO rotations
         (id, vault_id, by_user, new_key_id, base_seq, started_at, touched_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
        params![id, vault_id, by_user, new_key_id, seq_in(base_seq), now],
    )? == 1)
}

/// The vault's open rotation, if any.
pub fn open_rotation(conn: &Connection, vault_id: Uuid) -> Result<Option<Rotation>, StoreError> {
    Ok(conn
        .query_row(
            &format!("SELECT {ROTATION_COLUMNS} FROM rotations WHERE vault_id = ?1"),
            [vault_id],
            rotation_from_row,
        )
        .optional()?)
}

/// The vault's rotation with this id, if it is the open one.
pub fn find_rotation(
    conn: &Connection,
    vault_id: Uuid,
    rotation_id: Uuid,
) -> Result<Option<Rotation>, StoreError> {
    Ok(conn
        .query_row(
            &format!("SELECT {ROTATION_COLUMNS} FROM rotations WHERE vault_id = ?1 AND id = ?2"),
            params![vault_id, rotation_id],
            rotation_from_row,
        )
        .optional()?)
}

/// Records a request on the rotation, keeping it open another
/// [`ROTATION_IDLE_SECS`].
pub fn touch_rotation(conn: &Connection, rotation_id: Uuid, now: i64) -> Result<(), StoreError> {
    conn.execute(
        "UPDATE rotations SET touched_at = ?2 WHERE id = ?1",
        params![rotation_id, now],
    )?;
    Ok(())
}

/// Abandons the vault's rotation if it has been idle for
/// [`ROTATION_IDLE_SECS`], staged records and all. Returns whether it did.
pub fn abandon_stale_rotation(
    conn: &Connection,
    vault_id: Uuid,
    now: i64,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "DELETE FROM rotations WHERE vault_id = ?1 AND touched_at <= ?2",
        params![vault_id, now.saturating_sub(ROTATION_IDLE_SECS)],
    )? == 1)
}

/// Abandons the rotation and its staged records. Returns false if the vault
/// has no such rotation.
pub fn abandon_rotation(
    conn: &Connection,
    vault_id: Uuid,
    rotation_id: Uuid,
) -> Result<bool, StoreError> {
    Ok(conn.execute(
        "DELETE FROM rotations WHERE vault_id = ?1 AND id = ?2",
        params![vault_id, rotation_id],
    )? == 1)
}

/// Stages re-encrypted records, replacing any earlier copy of the same id.
/// A record with `deleted` set removes that id from staging instead.
pub fn stage_records(
    conn: &Connection,
    rotation_id: Uuid,
    records: &[StagedRecord],
) -> Result<(), StoreError> {
    let mut put = conn.prepare_cached(
        "INSERT INTO staged_records
         (rotation_id, id, rtype, schema, envelope, staged_from_seq)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (rotation_id, id) DO UPDATE SET
           rtype = excluded.rtype, schema = excluded.schema,
           envelope = excluded.envelope, staged_from_seq = excluded.staged_from_seq",
    )?;
    let mut unstage =
        conn.prepare_cached("DELETE FROM staged_records WHERE rotation_id = ?1 AND id = ?2")?;
    for record in records {
        if record.deleted {
            unstage.execute(params![rotation_id, record.id])?;
        } else {
            put.execute(params![
                rotation_id,
                record.id,
                record.rtype,
                record.schema,
                record.envelope.as_bytes(),
                seq_in(record.from_seq),
            ])?;
        }
    }
    Ok(())
}

/// The least a rotation may stage in total: 256 MiB of envelopes.
pub const MIN_STAGED_BYTES: u64 = 256 * 1024 * 1024;

/// Which of the `records` to be staged (those not marked `deleted`) are not a
/// live, non-overlay record of the vault right now at their `from_seq`.
/// Ascending, no repeats.
pub fn unstageable_ids(
    conn: &Connection,
    vault_id: Uuid,
    records: &[StagedRecord],
) -> Result<Vec<String>, StoreError> {
    let mut live = conn.prepare_cached(
        "SELECT 1 FROM records
         WHERE vault_id = ?1 AND id = ?2 AND deleted = 0 AND rtype <> ?3 AND seq = ?4",
    )?;
    let mut unknown = std::collections::BTreeSet::new();
    for record in records.iter().filter(|r| !r.deleted) {
        let at = params![vault_id, record.id, RTYPE_OVERLAY, seq_in(record.from_seq)];
        if !live.exists(at)? {
            unknown.insert(record.id.clone());
        }
    }
    Ok(unknown.into_iter().collect())
}

/// The envelope bytes the rotation has staged, each id counted once.
pub fn staged_bytes(conn: &Connection, rotation_id: Uuid) -> Result<u64, StoreError> {
    let bytes: i64 = conn.query_row(
        "SELECT COALESCE(SUM(LENGTH(envelope)), 0) FROM staged_records WHERE rotation_id = ?1",
        [rotation_id],
        |row| row.get(0),
    )?;
    Ok(u64::try_from(bytes).unwrap_or(0))
}

/// The most envelope bytes a rotation of the vault may stage: the larger of
/// `floor` ([`MIN_STAGED_BYTES`] in production) and twice the envelope bytes
/// of the vault's live non-overlay records.
pub fn staging_cap(conn: &Connection, vault_id: Uuid, floor: u64) -> Result<u64, StoreError> {
    let live: i64 = conn.query_row(
        "SELECT COALESCE(SUM(LENGTH(envelope)), 0) FROM records
         WHERE vault_id = ?1 AND deleted = 0 AND rtype <> ?2",
        params![vault_id, RTYPE_OVERLAY],
        |row| row.get(0),
    )?;
    Ok(cap_for(floor, u64::try_from(live).unwrap_or(0)))
}

fn cap_for(floor: u64, live_bytes: u64) -> u64 {
    floor.max(live_bytes.saturating_mul(2))
}

/// How many records the rotation has staged.
pub fn staged_count(conn: &Connection, rotation_id: Uuid) -> Result<u64, StoreError> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM staged_records WHERE rotation_id = ?1",
        [rotation_id],
        |row| row.get(0),
    )?;
    Ok(u64::try_from(count).unwrap_or(0))
}

/// The ids that stop a commit: live (not deleted, not overlay) records
/// without a staged copy made from their current `seq`, and staged ids
/// whose live record is gone, deleted or an overlay. Ascending.
fn uncovered_ids(
    conn: &Connection,
    vault_id: Uuid,
    rotation_id: Uuid,
) -> Result<Vec<String>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT r.id FROM records r
           LEFT JOIN staged_records s ON s.rotation_id = ?2 AND s.id = r.id
           WHERE r.vault_id = ?1 AND r.deleted = 0 AND r.rtype <> ?3
             AND (s.id IS NULL OR s.staged_from_seq <> r.seq)
         UNION
         SELECT s.id FROM staged_records s
           LEFT JOIN records r ON r.vault_id = ?1 AND r.id = s.id
           WHERE s.rotation_id = ?2
             AND (r.id IS NULL OR r.deleted = 1 OR r.rtype = ?3)
         ORDER BY 1",
    )?;
    let rows = stmt.query_map(params![vault_id, rotation_id, RTYPE_OVERLAY], |row| {
        row.get(0)
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Commits the rotation's staged records, or reports why it can't.
///
/// If every live record has a staged copy made from its current `seq` (and
/// nothing stale is staged), each staged record replaces its live one with a
/// new `seq` (in id order, from the vault's counter) and the rotation's
/// `key_id`; `vaults.key_id` becomes `new_key_id`; and the rotation and its
/// staging are removed. Overlays and tombstones are left as they are.
/// Otherwise nothing changes. The caller handles the log, the grants and
/// `rotation_due`, in the same transaction, and rolls back on any error.
pub fn commit_staged_rotation(
    conn: &Connection,
    rotation: &Rotation,
    now: i64,
) -> Result<StagedCommit, StoreError> {
    let (vault_id, rotation_id) = (rotation.vault_id, rotation.id);
    let uncovered = uncovered_ids(conn, vault_id, rotation_id)?;
    if !uncovered.is_empty() {
        return Ok(StagedCommit::ChangedSinceStage(uncovered));
    }
    let mut next: i64 = conn.query_row(
        "SELECT next_seq FROM vault_seq WHERE vault_id = ?1",
        [vault_id],
        |row| row.get(0),
    )?;
    let first = next;
    {
        let mut staged = conn.prepare(
            "SELECT id, rtype, schema, envelope FROM staged_records
             WHERE rotation_id = ?1 ORDER BY id",
        )?;
        let mut rows = staged.query([rotation_id])?;
        let mut write = conn.prepare_cached(
            "UPDATE records SET rtype = ?3, schema = ?4, envelope = ?5, seq = ?6,
                    key_id = ?7, updated_at = ?8
             WHERE vault_id = ?1 AND id = ?2",
        )?;
        while let Some(row) = rows.next()? {
            write.execute(params![
                vault_id,
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u32>(2)?,
                row.get::<_, Vec<u8>>(3)?,
                next,
                rotation.new_key_id,
                now
            ])?;
            next += 1;
        }
    }
    conn.execute(
        "UPDATE vault_seq SET next_seq = ?2 WHERE vault_id = ?1",
        params![vault_id, next],
    )?;
    super::set_vault_key_id(conn, vault_id, rotation.new_key_id)?;
    conn.execute("DELETE FROM rotations WHERE id = ?1", [rotation_id])?;
    let records = u64::try_from(next - first).unwrap_or(0);
    Ok(StagedCommit::Committed {
        records,
        last_seq: (records > 0).then(|| u64::try_from(next - 1).unwrap_or(0)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::Caller;
    use crate::store::{
        apply_push, changes, create_user, create_vault, get_vault, test_conn, vault_head,
    };
    use halo_server_api::{Blob, RecordIn};

    fn setup() -> (Connection, Uuid, Uuid) {
        let conn = test_conn();
        let ada = create_user(&conn, "ada", false, 0).unwrap();
        let vault = Uuid::new_v4();
        create_vault(&conn, vault, ada.id, &[1], 0).unwrap();
        (conn, vault, ada.id)
    }

    fn rec(id: &str, rtype: &str, base_seq: u64, body: u8) -> RecordIn {
        RecordIn {
            id: id.into(),
            rtype: rtype.into(),
            schema: 1,
            base_seq,
            envelope: Blob(vec![body; 3]),
            deleted: false,
            key_id: u32::from(rtype != "overlay"),
        }
    }

    fn staged(id: &str, from_seq: u64, body: u8) -> StagedRecord {
        StagedRecord {
            id: id.into(),
            rtype: "host".into(),
            schema: 2,
            from_seq,
            envelope: Blob(vec![body; 3]),
            deleted: false,
        }
    }

    fn open(conn: &Connection, vault: Uuid, by: Uuid, now: i64) -> Rotation {
        let id = Uuid::new_v4();
        assert!(create_rotation(conn, vault, id, by, 2, 0, now).unwrap());
        find_rotation(conn, vault, id).unwrap().unwrap()
    }

    #[test]
    fn a_vault_has_one_rotation_found_touched_and_abandoned() {
        let (conn, vault, ada) = setup();
        assert!(open_rotation(&conn, vault).unwrap().is_none());
        let rotation = open(&conn, vault, ada, 100);
        assert_eq!(
            rotation,
            Rotation {
                id: rotation.id,
                vault_id: vault,
                by_user: ada,
                new_key_id: 2,
                base_seq: 0,
                started_at: 100,
                touched_at: 100,
            }
        );
        assert_eq!(open_rotation(&conn, vault).unwrap(), Some(rotation.clone()));
        // A second one is refused and changes nothing.
        assert!(!create_rotation(&conn, vault, Uuid::new_v4(), ada, 3, 7, 101).unwrap());
        assert_eq!(open_rotation(&conn, vault).unwrap(), Some(rotation.clone()));
        // Another vault's id finds nothing.
        assert!(find_rotation(&conn, Uuid::new_v4(), rotation.id)
            .unwrap()
            .is_none());
        assert!(find_rotation(&conn, vault, Uuid::new_v4())
            .unwrap()
            .is_none());

        touch_rotation(&conn, rotation.id, 500).unwrap();
        assert_eq!(
            open_rotation(&conn, vault).unwrap().unwrap().touched_at,
            500
        );
        // Abandoned only once idle for the full hour since the last touch.
        assert!(!abandon_stale_rotation(&conn, vault, 500 + ROTATION_IDLE_SECS - 1).unwrap());
        assert!(abandon_stale_rotation(&conn, vault, 500 + ROTATION_IDLE_SECS).unwrap());
        assert!(open_rotation(&conn, vault).unwrap().is_none());
        assert!(!abandon_stale_rotation(&conn, vault, 99_999).unwrap());

        // Abandoning by id, and only the vault's own.
        let rotation = open(&conn, vault, ada, 1);
        stage_records(&conn, rotation.id, &[staged("a", 1, 1)]).unwrap();
        assert!(!abandon_rotation(&conn, Uuid::new_v4(), rotation.id).unwrap());
        assert!(abandon_rotation(&conn, vault, rotation.id).unwrap());
        assert!(!abandon_rotation(&conn, vault, rotation.id).unwrap());
        assert_eq!(staged_count(&conn, rotation.id).unwrap(), 0);
        assert!(create_rotation(&conn, vault, Uuid::new_v4(), ada, 2, 0, 2).unwrap());
    }

    #[test]
    fn staging_replaces_a_copy_and_deleted_drops_it() {
        let (conn, vault, ada) = setup();
        let rotation = open(&conn, vault, ada, 1);
        stage_records(&conn, rotation.id, &[staged("a", 1, 1), staged("b", 2, 2)]).unwrap();
        assert_eq!(staged_count(&conn, rotation.id).unwrap(), 2);
        let drop_b = StagedRecord {
            deleted: true,
            ..staged("b", 2, 2)
        };
        stage_records(
            &conn,
            rotation.id,
            &[staged("a", 5, 9), drop_b, staged("c", 3, 3)],
        )
        .unwrap();
        assert_eq!(staged_count(&conn, rotation.id).unwrap(), 2);
        let (seq, env): (i64, Vec<u8>) = conn
            .query_row(
                "SELECT staged_from_seq, envelope FROM staged_records WHERE id = 'a'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((seq, env), (5, vec![9; 3]));
    }

    #[test]
    fn a_covered_vault_commits_with_new_seqs_and_key_id() {
        let (conn, vault, ada) = setup();
        apply_push(
            &conn,
            vault,
            &Caller::manager(Uuid::nil()),
            &[
                rec("b", "host", 0, 1),
                rec("a", "host", 0, 1),
                rec("gone", "host", 0, 1),
                rec("ov", "overlay", 0, 1),
            ],
            0,
        )
        .unwrap();
        // Delete one, so it is a tombstone (seq 5).
        let tomb = RecordIn {
            deleted: true,
            ..rec("gone", "host", 3, 0)
        };
        apply_push(&conn, vault, &Caller::manager(Uuid::nil()), &[tomb], 1).unwrap();
        let head = vault_head(&conn, vault).unwrap();
        assert_eq!(head, 5);
        let rotation = open(&conn, vault, ada, 10);
        // Staged out of order; `a` is seq 2, `b` seq 1; the overlay and the
        // tombstone need no copy.
        stage_records(&conn, rotation.id, &[staged("b", 1, 7), staged("a", 2, 8)]).unwrap();

        let done = commit_staged_rotation(&conn, &rotation, 20).unwrap();
        assert_eq!(
            done,
            StagedCommit::Committed {
                records: 2,
                last_seq: Some(7)
            }
        );
        let page = changes(&conn, vault, &Caller::manager(Uuid::nil()), 0, 100).unwrap();
        let view: Vec<_> = page
            .records
            .iter()
            .map(|r| {
                (
                    r.id.as_str(),
                    r.seq,
                    r.key_id,
                    r.schema,
                    r.envelope.as_bytes()[0],
                )
            })
            .collect();
        // Untouched rows keep their seqs and key ids; staged ones move to the
        // end in id order under the new key.
        assert_eq!(
            view,
            [
                ("ov", 4, 0, 1, 1),
                ("gone", 5, 1, 1, 0),
                ("a", 6, 2, 2, 8),
                ("b", 7, 2, 2, 7)
            ]
        );
        assert_eq!(vault_head(&conn, vault).unwrap(), 7);
        assert_eq!(get_vault(&conn, vault).unwrap().unwrap().key_id, 2);
        assert!(open_rotation(&conn, vault).unwrap().is_none());
        assert_eq!(staged_count(&conn, rotation.id).unwrap(), 0);
        let updated: i64 = conn
            .query_row("SELECT updated_at FROM records WHERE id = 'a'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(updated, 20);
    }

    #[test]
    fn an_empty_vault_commits_nothing_but_the_key_id() {
        let (conn, vault, ada) = setup();
        let rotation = open(&conn, vault, ada, 1);
        assert_eq!(
            commit_staged_rotation(&conn, &rotation, 2).unwrap(),
            StagedCommit::Committed {
                records: 0,
                last_seq: None
            }
        );
        assert_eq!(get_vault(&conn, vault).unwrap().unwrap().key_id, 2);
    }

    #[test]
    fn a_commit_names_every_record_it_does_not_cover_and_changes_nothing() {
        let (conn, vault, ada) = setup();
        apply_push(
            &conn,
            vault,
            &Caller::manager(Uuid::nil()),
            &[
                rec("a", "host", 0, 1),
                rec("b", "host", 0, 1),
                rec("c", "host", 0, 1),
                rec("d", "host", 0, 1),
                rec("e", "host", 0, 1),
                rec("ov", "overlay", 0, 1),
            ],
            0,
        )
        .unwrap();
        let rotation = open(&conn, vault, ada, 10);
        stage_records(
            &conn,
            rotation.id,
            &[
                staged("a", 1, 1),
                staged("b", 2, 1),
                staged("c", 3, 1),
                staged("d", 4, 1),
                // Never existed, and an overlay.
                staged("zz", 1, 1),
                staged("ov", 6, 1),
            ],
        )
        .unwrap();
        // b changes after staging, c is deleted; e was never staged.
        apply_push(
            &conn,
            vault,
            &Caller::manager(Uuid::nil()),
            &[rec("b", "host", 2, 2)],
            11,
        )
        .unwrap();
        apply_push(
            &conn,
            vault,
            &Caller::manager(Uuid::nil()),
            &[RecordIn {
                deleted: true,
                ..rec("c", "host", 3, 0)
            }],
            11,
        )
        .unwrap();
        let before = changes(&conn, vault, &Caller::manager(Uuid::nil()), 0, 100)
            .unwrap()
            .records;

        assert_eq!(
            commit_staged_rotation(&conn, &rotation, 20).unwrap(),
            StagedCommit::ChangedSinceStage(["b", "c", "e", "ov", "zz"].map(String::from).to_vec())
        );
        assert_eq!(
            changes(&conn, vault, &Caller::manager(Uuid::nil()), 0, 100)
                .unwrap()
                .records,
            before
        );
        assert_eq!(get_vault(&conn, vault).unwrap().unwrap().key_id, 1);
        assert!(open_rotation(&conn, vault).unwrap().is_some());
        assert_eq!(staged_count(&conn, rotation.id).unwrap(), 6);

        // Restaging what changed, and dropping what must not be there, fixes it.
        let drop = |id: &str| StagedRecord {
            deleted: true,
            ..staged(id, 0, 0)
        };
        stage_records(
            &conn,
            rotation.id,
            &[
                staged("b", 7, 5),
                staged("e", 5, 5),
                drop("c"),
                drop("zz"),
                drop("ov"),
            ],
        )
        .unwrap();
        assert!(matches!(
            commit_staged_rotation(&conn, &rotation, 21).unwrap(),
            StagedCommit::Committed { records: 4, .. }
        ));
    }

    #[test]
    fn only_live_non_overlay_records_may_be_staged() {
        let (conn, vault, ada) = setup();
        let manager = Caller::manager(ada);
        let push = |records: &[RecordIn]| {
            apply_push(&conn, vault, &manager, records, 1).unwrap();
        };
        push(&[rec("live", "host", 0, 1), rec("gone", "host", 0, 1)]);
        let gone = changes(&conn, vault, &manager, 0, 100)
            .unwrap()
            .records
            .into_iter()
            .find(|r| r.id == "gone")
            .unwrap();
        push(&[RecordIn {
            deleted: true,
            envelope: Blob::default(),
            ..rec("gone", "host", gone.seq, 1)
        }]);
        let unknown = unstageable_ids(
            &conn,
            vault,
            &[
                staged("live", 1, 1),
                staged("gone", 1, 1),
                staged("never", 1, 1),
                staged("never", 1, 2),
                StagedRecord {
                    deleted: true,
                    ..staged("unstage-only", 1, 1)
                },
            ],
        )
        .unwrap();
        assert_eq!(unknown, vec!["gone".to_string(), "never".to_string()]);
        // Another vault's live record is not this vault's.
        let other = Uuid::new_v4();
        create_vault(&conn, other, ada, &[1], 0).unwrap();
        assert_eq!(
            unstageable_ids(&conn, other, &[staged("live", 1, 1)]).unwrap(),
            vec!["live".to_string()]
        );
    }

    /// A staged copy must be made from the record's current `seq`: one from
    /// an older or a future `seq` is refused, or a later edit reaching that
    /// `seq` would let a stale envelope commit.
    #[test]
    fn a_staged_copy_must_be_made_from_the_current_seq() {
        let (conn, vault, ada) = setup();
        let manager = Caller::manager(ada);
        apply_push(&conn, vault, &manager, &[rec("x", "host", 0, 1)], 1).unwrap();
        let seq = changes(&conn, vault, &manager, 0, 100)
            .unwrap()
            .records
            .into_iter()
            .find(|r| r.id == "x")
            .unwrap()
            .seq;
        assert!(unstageable_ids(&conn, vault, &[staged("x", seq, 1)])
            .unwrap()
            .is_empty());
        for from_seq in [seq - 1, seq + 1] {
            assert_eq!(
                unstageable_ids(&conn, vault, &[staged("x", from_seq, 1)]).unwrap(),
                vec!["x".to_string()],
                "from_seq {from_seq}"
            );
        }
    }

    #[test]
    fn staged_bytes_count_each_id_once_and_the_cap_has_a_floor_and_scales() {
        let (conn, vault, ada) = setup();
        let rotation = open(&conn, vault, ada, 1);
        assert_eq!(staged_bytes(&conn, rotation.id).unwrap(), 0);
        stage_records(&conn, rotation.id, &[staged("a", 1, 1), staged("b", 1, 1)]).unwrap();
        assert_eq!(staged_bytes(&conn, rotation.id).unwrap(), 6);
        stage_records(&conn, rotation.id, &[staged("a", 1, 2)]).unwrap();
        assert_eq!(staged_bytes(&conn, rotation.id).unwrap(), 6);
        // A small vault has the 256 MiB floor; a large one twice its bytes.
        assert_eq!(
            staging_cap(&conn, vault, MIN_STAGED_BYTES).unwrap(),
            256 * 1024 * 1024
        );
        assert_eq!(cap_for(MIN_STAGED_BYTES, 0), MIN_STAGED_BYTES);
        assert_eq!(
            cap_for(MIN_STAGED_BYTES, MIN_STAGED_BYTES / 2),
            MIN_STAGED_BYTES
        );
        assert_eq!(
            cap_for(MIN_STAGED_BYTES, MIN_STAGED_BYTES),
            2 * MIN_STAGED_BYTES
        );
        assert_eq!(cap_for(MIN_STAGED_BYTES, u64::MAX), u64::MAX);
        // A live record's bytes count toward it (far under the floor here).
        let manager = Caller::manager(ada);
        let big = |id: &str, rtype: &str| RecordIn {
            envelope: Blob(vec![1; 1024]),
            ..rec(id, rtype, 0, 1)
        };
        apply_push(&conn, vault, &manager, &[big("x", "host")], 1).unwrap();
        let live: i64 = conn
            .query_row(
                "SELECT SUM(LENGTH(envelope)) FROM records WHERE vault_id = ?1",
                [vault],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(live, 1024);
        assert_eq!(
            staging_cap(&conn, vault, MIN_STAGED_BYTES).unwrap(),
            MIN_STAGED_BYTES
        );
    }
}

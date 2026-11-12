//! Records with a per-vault, strictly increasing `seq`.

use halo_server_api::{
    Blob, ChangesResponse, PushResult, RecordIn, RecordOut, MAX_CHANGES_BYTES, RTYPE_OVERLAY,
};
use rusqlite::{params, Connection, OptionalExtension, Row};
use uuid::Uuid;

use crate::access::{can_read, check_write, Caller, ExistingRow, Incoming, WriteDecision};
use crate::StoreError;

/// What a push did: per-record results in request order, and the highest
/// `seq` written (`None` if every record conflicted).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushOutcome {
    pub results: Vec<PushResult>,
    pub last_seq: Option<u64>,
}

fn seq_out(seq: i64) -> u64 {
    u64::try_from(seq).unwrap_or(0)
}

fn seq_in(seq: u64) -> i64 {
    i64::try_from(seq).unwrap_or(i64::MAX)
}

fn record_from_row(row: &Row<'_>) -> rusqlite::Result<RecordOut> {
    Ok(RecordOut {
        id: row.get(0)?,
        rtype: row.get(1)?,
        schema: row.get(2)?,
        seq: seq_out(row.get(3)?),
        envelope: Blob(row.get(4)?),
        deleted: row.get(5)?,
        key_id: row.get(6)?,
    })
}

const RECORD_COLUMNS: &str = "id, rtype, schema, seq, envelope, deleted, key_id";

/// The vault's latest `seq`: the highest ever assigned, 0 if none.
pub fn vault_head(conn: &Connection, vault_id: Uuid) -> Result<u64, StoreError> {
    let next: Option<i64> = conn
        .query_row(
            "SELECT next_seq FROM vault_seq WHERE vault_id = ?1",
            [vault_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(next.map_or(0, |next| seq_out(next - 1)))
}

/// Most rows one `/changes` request examines, so a caller who may read
/// little of a large vault can't hold the database for long. A page that
/// hits it carries `more` and the cursor it reached, possibly with no records.
const MAX_SCANNED: usize = 5_000;

/// The records `caller` may read with `seq > cursor`, ascending, at most
/// `limit` (callers clamp it) and, past the first, at most
/// [`MAX_CHANGES_BYTES`] of envelopes; and the vault's `head`. Records the
/// caller may not read (see [`can_read`]) are skipped but still advance
/// `next_cursor`, and `head` still counts them. Callers refuse a `cursor`
/// above `head`.
pub fn changes(
    conn: &Connection,
    vault_id: Uuid,
    caller: &Caller,
    cursor: u64,
    limit: u32,
) -> Result<ChangesResponse, StoreError> {
    changes_within(
        conn,
        vault_id,
        caller,
        cursor,
        limit,
        MAX_CHANGES_BYTES,
        MAX_SCANNED,
    )
}

/// The ids of the vault's live credential records (tombstones excluded).
pub fn live_credential_ids(conn: &Connection, vault_id: Uuid) -> Result<Vec<String>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id FROM records
         WHERE vault_id = ?1 AND rtype = 'credential' AND deleted = 0
         ORDER BY id",
    )?;
    let rows = stmt.query_map([vault_id], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The vault's live credential records whose ids are among `ids`, in the
/// `/changes` wire shape, by `seq`: what a holder needs to re-seal a
/// Selected member's credential keys.
pub fn credential_records(
    conn: &Connection,
    vault_id: Uuid,
    ids: &[Uuid],
) -> Result<Vec<RecordOut>, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {RECORD_COLUMNS} FROM records
         WHERE vault_id = ?1 AND rtype = 'credential' AND deleted = 0
         ORDER BY seq"
    ))?;
    let rows = stmt.query_map([vault_id], record_from_row)?;
    let mut out = Vec::new();
    for record in rows {
        let record = record?;
        if Uuid::parse_str(&record.id).is_ok_and(|id| ids.contains(&id)) {
            out.push(record);
        }
    }
    Ok(out)
}

fn changes_within(
    conn: &Connection,
    vault_id: Uuid,
    caller: &Caller,
    cursor: u64,
    limit: u32,
    max_bytes: usize,
    max_scanned: usize,
) -> Result<ChangesResponse, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {RECORD_COLUMNS}, owner_id FROM records WHERE vault_id = ?1 AND seq > ?2
         ORDER BY seq"
    ))?;
    let mut rows = stmt.query(params![vault_id, seq_in(cursor)])?;
    let mut records: Vec<RecordOut> = Vec::new();
    let mut bytes = 0usize;
    let mut scanned = 0usize;
    let mut next_cursor = cursor;
    let mut more = false;
    // Rows are read one at a time, so a page never loads more than it sends
    // plus one record. `next_cursor` is the last row consumed, so a row that
    // ends the page is read again first on the next one.
    while let Some(row) = rows.next()? {
        if scanned == max_scanned {
            more = true;
            break;
        }
        let record = record_from_row(row)?;
        let owner: Option<Uuid> = row.get(7)?;
        if !can_read(caller, &record.rtype, &record.id, owner) {
            scanned += 1;
            next_cursor = record.seq;
            continue;
        }
        let size = record.envelope.as_bytes().len();
        if records.len() == limit as usize
            || (!records.is_empty() && bytes.saturating_add(size) > max_bytes)
        {
            more = true;
            break;
        }
        scanned += 1;
        bytes = bytes.saturating_add(size);
        next_cursor = record.seq;
        records.push(record);
    }
    Ok(ChangesResponse {
        records,
        next_cursor,
        more,
        head: vault_head(conn, vault_id)?,
        store_epoch: Some(super::store_epoch(conn)?),
    })
}

/// Applies a batch for `caller`, who holds the grant on `vault_id`. Each
/// record is first judged by [`check_write`]: `forbidden` or `stale_key`
/// results write nothing. Then it's written when the stored copy's `seq`
/// equals its `base_seq`, or when there's no stored copy (whatever
/// `base_seq` says); otherwise it's a conflict carrying the stored copy,
/// unless the caller may not read that copy, which is `forbidden` so the
/// copy isn't leaked. Each write takes the vault's next `seq`. Overlays are
/// stored with the caller as owner; a delete keeps the stored `rtype`. Run
/// inside a (write) transaction.
pub fn apply_push(
    conn: &Connection,
    vault_id: Uuid,
    caller: &Caller,
    records: &[RecordIn],
    now: i64,
) -> Result<PushOutcome, StoreError> {
    let (mut next, vault_key_id): (i64, u32) = conn.query_row(
        "SELECT s.next_seq, v.key_id FROM vault_seq s JOIN vaults v ON v.id = s.vault_id
         WHERE s.vault_id = ?1",
        [vault_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let mut results = Vec::with_capacity(records.len());
    let mut last_seq = None;
    for record in records {
        let stored = conn
            .query_row(
                &format!(
                    "SELECT {RECORD_COLUMNS}, owner_id FROM records
                     WHERE vault_id = ?1 AND id = ?2"
                ),
                params![vault_id, record.id],
                |row| Ok((record_from_row(row)?, row.get::<_, Option<Uuid>>(7)?)),
            )
            .optional()?;
        let existing = stored.as_ref().map(|(server, owner)| ExistingRow {
            rtype: server.rtype.clone(),
            deleted: server.deleted,
            owner_id: *owner,
        });
        let incoming = Incoming {
            id: &record.id,
            rtype: &record.rtype,
            deleted: record.deleted,
            key_id: record.key_id,
        };
        match check_write(caller, vault_key_id, existing.as_ref(), &incoming) {
            WriteDecision::Allow => {}
            WriteDecision::Forbidden => {
                results.push(PushResult::Forbidden {
                    id: record.id.clone(),
                });
                continue;
            }
            WriteDecision::StaleKey(key_id) => {
                results.push(PushResult::StaleKey {
                    id: record.id.clone(),
                    key_id,
                });
                continue;
            }
        }
        if let Some((server, owner)) = stored {
            if server.seq != record.base_seq {
                results.push(if can_read(caller, &server.rtype, &server.id, owner) {
                    PushResult::Conflict {
                        id: record.id.clone(),
                        server,
                    }
                } else {
                    PushResult::Forbidden {
                        id: record.id.clone(),
                    }
                });
                continue;
            }
        }
        let rtype = existing
            .as_ref()
            .filter(|_| record.deleted)
            .map_or(record.rtype.as_str(), |row| row.rtype.as_str());
        let owner = (rtype == RTYPE_OVERLAY).then_some(caller.user_id);
        let seq = next;
        next += 1;
        conn.execute(
            "INSERT INTO records
             (vault_id, id, rtype, schema, seq, envelope, deleted, updated_at, key_id, owner_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT (vault_id, id) DO UPDATE SET
               rtype = excluded.rtype, schema = excluded.schema, seq = excluded.seq,
               envelope = excluded.envelope, deleted = excluded.deleted,
               updated_at = excluded.updated_at, key_id = excluded.key_id,
               owner_id = excluded.owner_id",
            params![
                vault_id,
                record.id,
                rtype,
                record.schema,
                seq,
                record.envelope.as_bytes(),
                record.deleted,
                now,
                record.key_id,
                owner
            ],
        )?;
        results.push(PushResult::Ok {
            id: record.id.clone(),
            seq: seq_out(seq),
        });
        last_seq = Some(seq_out(seq));
    }
    conn.execute(
        "UPDATE vault_seq SET next_seq = ?2 WHERE vault_id = ?1",
        params![vault_id, next],
    )?;
    Ok(PushOutcome { results, last_seq })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{create_user, create_vault, delete_vault, test_conn, vault_stats};
    use halo_server_api::{Role, Scope};

    fn rec(id: &str, base_seq: u64, body: u8) -> RecordIn {
        RecordIn {
            id: id.into(),
            rtype: "host".into(),
            schema: 1,
            base_seq,
            envelope: Blob(vec![body; 4]),
            deleted: false,
            key_id: 1,
        }
    }

    fn manager() -> Caller {
        Caller::manager(Uuid::nil())
    }

    fn setup() -> (Connection, Uuid) {
        let conn = test_conn();
        let ada = create_user(&conn, "ada", false, 0).unwrap();
        let vault = Uuid::new_v4();
        create_vault(&conn, vault, ada.id, &[1], 0).unwrap();
        (conn, vault)
    }

    /// Final review M3: pages stop at the byte budget, never empty.
    #[test]
    fn pages_stop_at_the_byte_budget_with_at_least_one_record() {
        let (conn, vault) = setup();
        let big = |id: &str, n: usize| RecordIn {
            envelope: Blob(vec![7; n]),
            ..rec(id, 0, 0)
        };
        apply_push(
            &conn,
            vault,
            &Caller::manager(Uuid::nil()),
            &[big("a", 40), big("b", 40), big("c", 100), big("d", 10)],
            0,
        )
        .unwrap();
        let page = changes_within(&conn, vault, &manager(), 0, 500, 90, 1000).unwrap();
        let ids: Vec<&str> = page.records.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!((page.next_cursor, page.more), (2, true));
        // A record over the budget comes alone.
        let page = changes_within(&conn, vault, &manager(), 2, 500, 90, 1000).unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!((page.next_cursor, page.more), (3, true));
        let page = changes_within(&conn, vault, &manager(), 3, 500, 90, 1000).unwrap();
        assert_eq!(page.records[0].id, "d");
        assert_eq!((page.next_cursor, page.more), (4, false));
        // The count limit still applies.
        let page = changes_within(&conn, vault, &manager(), 0, 1, 1000, 1000).unwrap();
        assert_eq!((page.records.len(), page.more), (1, true));
    }

    #[test]
    fn writes_take_increasing_seqs_and_conflicts_return_the_stored_copy() {
        let (conn, vault) = setup();
        let out = apply_push(
            &conn,
            vault,
            &Caller::manager(Uuid::nil()),
            &[rec("a", 0, 1), rec("b", 0, 2)],
            10,
        )
        .unwrap();
        assert_eq!(
            out.results,
            vec![
                PushResult::Ok {
                    id: "a".into(),
                    seq: 1
                },
                PushResult::Ok {
                    id: "b".into(),
                    seq: 2
                }
            ]
        );
        assert_eq!(out.last_seq, Some(2));
        // Stale base: conflict with the server copy; fresh base: ok.
        let out = apply_push(
            &conn,
            vault,
            &Caller::manager(Uuid::nil()),
            &[rec("a", 0, 9), rec("b", 2, 3)],
            11,
        )
        .unwrap();
        match &out.results[0] {
            PushResult::Conflict { id, server } => {
                assert_eq!(id, "a");
                assert_eq!((server.seq, server.envelope.as_bytes()), (1, &[1u8; 4][..]));
            }
            other => panic!("expected conflict, got {other:?}"),
        }
        assert_eq!(
            out.results[1],
            PushResult::Ok {
                id: "b".into(),
                seq: 3
            }
        );
        // A record the server doesn't have is accepted whatever its base.
        let out = apply_push(
            &conn,
            vault,
            &Caller::manager(Uuid::nil()),
            &[rec("c", 42, 4)],
            12,
        )
        .unwrap();
        assert_eq!(
            out.results[0],
            PushResult::Ok {
                id: "c".into(),
                seq: 4
            }
        );
        // All conflicts: no seq written.
        let out = apply_push(
            &conn,
            vault,
            &Caller::manager(Uuid::nil()),
            &[rec("c", 1, 4)],
            13,
        )
        .unwrap();
        assert_eq!(out.last_seq, None);
    }

    #[test]
    fn duplicate_ids_in_one_batch_conflict_after_the_first() {
        let (conn, vault) = setup();
        let out = apply_push(
            &conn,
            vault,
            &Caller::manager(Uuid::nil()),
            &[rec("a", 0, 1), rec("a", 0, 2)],
            1,
        )
        .unwrap();
        assert!(matches!(out.results[0], PushResult::Ok { seq: 1, .. }));
        assert!(matches!(out.results[1], PushResult::Conflict { .. }));
    }

    #[test]
    fn changes_page_in_seq_order_with_tombstones() {
        let (conn, vault) = setup();
        let batch: Vec<_> = (0..5).map(|i| rec(&format!("r{i}"), 0, i)).collect();
        apply_push(&conn, vault, &Caller::manager(Uuid::nil()), &batch, 1).unwrap();
        let mut delete = rec("r1", 2, 0);
        delete.deleted = true;
        delete.envelope = Blob::default();
        apply_push(&conn, vault, &Caller::manager(Uuid::nil()), &[delete], 2).unwrap();

        assert_eq!(
            changes(&conn, vault, &Caller::manager(Uuid::nil()), 0, 1)
                .unwrap()
                .head,
            6
        );
        let page = changes(&conn, vault, &Caller::manager(Uuid::nil()), 0, 2).unwrap();
        let ids: Vec<_> = page
            .records
            .iter()
            .map(|r| (r.id.as_str(), r.seq))
            .collect();
        assert_eq!(ids, [("r0", 1), ("r2", 3)]);
        assert_eq!((page.next_cursor, page.more), (3, true));
        let page = changes(&conn, vault, &Caller::manager(Uuid::nil()), 3, 10).unwrap();
        let ids: Vec<_> = page.records.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["r3", "r4", "r1"]);
        assert!(page.records[2].deleted && page.records[2].envelope.is_empty());
        assert_eq!((page.next_cursor, page.more), (6, false));
        let page = changes(&conn, vault, &Caller::manager(Uuid::nil()), 6, 10).unwrap();
        assert!(page.records.is_empty());
        assert_eq!((page.next_cursor, page.more), (6, false));

        let stats = &vault_stats(&conn).unwrap()[0];
        assert_eq!((stats.record_count, stats.size_bytes), (4, 16));
        assert_eq!(stats.last_change, Some(2));
        delete_vault(&conn, vault, 3).unwrap();
        let page = changes(&conn, vault, &Caller::manager(Uuid::nil()), 0, 10).unwrap();
        assert!(page.records.is_empty());
        assert_eq!(page.head, 6, "the counter outlives the records");
    }

    #[test]
    fn a_recreated_vault_carries_on_above_its_old_seqs() {
        let (conn, vault) = setup();
        assert_eq!(vault_head(&conn, vault).unwrap(), 0);
        apply_push(
            &conn,
            vault,
            &Caller::manager(Uuid::nil()),
            &[rec("a", 0, 1), rec("b", 0, 2)],
            1,
        )
        .unwrap();
        let owner = crate::store::get_vault(&conn, vault)
            .unwrap()
            .unwrap()
            .owner_id;
        delete_vault(&conn, vault, 2).unwrap();
        create_vault(&conn, vault, owner, &[1], 3).unwrap();
        let out = apply_push(
            &conn,
            vault,
            &Caller::manager(Uuid::nil()),
            &[rec("a", 0, 3)],
            4,
        )
        .unwrap();
        assert_eq!(out.last_seq, Some(3));
        let page = changes(&conn, vault, &Caller::manager(Uuid::nil()), 0, 10).unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!((page.head, page.next_cursor), (3, 3));
        assert_eq!(vault_head(&conn, Uuid::new_v4()).unwrap(), 0);
    }

    #[test]
    fn records_keep_their_key_id() {
        let (conn, vault) = setup();
        let mgr = manager();
        let at = |id: &str, rtype: &str, key_id: u32| RecordIn {
            key_id,
            rtype: rtype.into(),
            ..rec(id, 0, 1)
        };
        apply_push(&conn, vault, &mgr, &[at("a", "host", 1)], 0).unwrap();
        crate::store::set_vault_key_id(&conn, vault, 3).unwrap();
        apply_push(
            &conn,
            vault,
            &mgr,
            &[at("c", "host", 3), at("o", "overlay", 0)],
            0,
        )
        .unwrap();
        let page = changes(&conn, vault, &mgr, 0, 10).unwrap();
        let ids: Vec<(&str, u32)> = page
            .records
            .iter()
            .map(|r| (r.id.as_str(), r.key_id))
            .collect();
        assert_eq!(ids, [("a", 1), ("c", 3), ("o", 0)]);
        // An update takes the new key id; a conflict reports the stored one.
        let stale = RecordIn {
            base_seq: 1,
            ..at("a", "host", 1)
        };
        let out = apply_push(&conn, vault, &mgr, &[stale], 1).unwrap();
        assert_eq!(
            out.results[0],
            PushResult::StaleKey {
                id: "a".into(),
                key_id: 3
            }
        );
        let out = apply_push(
            &conn,
            vault,
            &mgr,
            &[RecordIn {
                base_seq: 1,
                ..at("a", "host", 3)
            }],
            1,
        )
        .unwrap();
        assert!(matches!(out.results[0], PushResult::Ok { .. }));
        let out = apply_push(
            &conn,
            vault,
            &mgr,
            &[RecordIn {
                base_seq: 1,
                ..at("a", "host", 3)
            }],
            2,
        )
        .unwrap();
        match &out.results[0] {
            PushResult::Conflict { server, .. } => assert_eq!(server.key_id, 3),
            other => panic!("{other:?}"),
        }
    }

    fn caller(role: Role, scope: Scope) -> Caller {
        Caller::new(Uuid::from_u128(7), role, scope)
    }

    /// Credentials the caller can't read are skipped but advance the cursor
    /// and count toward `head`.
    #[test]
    fn filtered_records_advance_the_cursor_and_never_stall_a_page() {
        let (conn, vault) = setup();
        let mine = Uuid::from_u128(1);
        let cred = |id: &str| RecordIn {
            rtype: "credential".into(),
            ..rec(id, 0, 1)
        };
        let mut batch: Vec<RecordIn> = (10..20u128)
            .map(|n| cred(&Uuid::from_u128(n).to_string()))
            .collect();
        batch.push(cred(&mine.to_string()));
        batch.push(rec("host", 0, 2));
        apply_push(&conn, vault, &manager(), &batch, 0).unwrap();
        let viewer = caller(Role::Viewer, Scope::Selected(vec![mine]));

        // Ten hidden credentials come first: the first page already
        // reaches the first visible one.
        let page = changes_within(&conn, vault, &viewer, 0, 1, 1000, 1000).unwrap();
        let ids: Vec<&str> = page.records.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, [mine.to_string()]);
        assert_eq!((page.next_cursor, page.more, page.head), (11, true, 12));
        // The next page resumes there and ends at the end.
        let page = changes_within(&conn, vault, &viewer, 11, 1, 1000, 1000).unwrap();
        assert_eq!(page.records[0].id, "host");
        assert_eq!((page.next_cursor, page.more), (12, false));

        // A scan cap returns an empty page that still moves the cursor.
        let page = changes_within(&conn, vault, &viewer, 0, 10, 1000, 4).unwrap();
        assert!(page.records.is_empty());
        assert_eq!((page.next_cursor, page.more), (4, true));
        let mut cursor = 0;
        let mut seen = Vec::new();
        for _ in 0..20 {
            let page = changes_within(&conn, vault, &viewer, cursor, 10, 1000, 4).unwrap();
            assert!(page.next_cursor > cursor || !page.more, "must progress");
            seen.extend(page.records.iter().map(|r| r.id.clone()));
            cursor = page.next_cursor;
            if !page.more {
                break;
            }
        }
        assert_eq!(seen, [mine.to_string(), "host".to_string()]);
        assert_eq!(cursor, 12);

        // Only hidden records at the end: no records, cursor at the last one.
        let page = changes_within(&conn, vault, &viewer, 12, 10, 1000, 1000).unwrap();
        assert_eq!(
            (page.records.len(), page.next_cursor, page.more),
            (0, 12, false)
        );
        apply_push(
            &conn,
            vault,
            &manager(),
            &[cred(&Uuid::from_u128(99).to_string())],
            1,
        )
        .unwrap();
        let page = changes(&conn, vault, &viewer, 12, 10).unwrap();
        assert_eq!(
            (page.records.len(), page.next_cursor, page.more, page.head),
            (0, 13, false, 13)
        );
    }

    #[test]
    fn overlays_are_stored_for_the_caller_and_read_only_by_them() {
        let (conn, vault) = setup();
        let ada = caller(Role::Editor, Scope::None);
        let bea = Caller::new(Uuid::from_u128(8), Role::Viewer, Scope::None);
        let overlay = |id: &str, key_id: u32| RecordIn {
            rtype: "overlay".into(),
            key_id,
            ..rec(id, 0, 1)
        };
        let out = apply_push(&conn, vault, &ada, &[overlay("o", 0)], 0).unwrap();
        assert!(matches!(out.results[0], PushResult::Ok { seq: 1, .. }));
        let owner: Option<Uuid> = conn
            .query_row("SELECT owner_id FROM records WHERE id = 'o'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(owner, Some(ada.user_id));
        assert_eq!(changes(&conn, vault, &ada, 0, 10).unwrap().records.len(), 1);
        let page = changes(&conn, vault, &bea, 0, 10).unwrap();
        assert!(page.records.is_empty());
        assert_eq!((page.next_cursor, page.head), (1, 1));
        // Another member's overlay, even with a stale base, is `forbidden`:
        // the server copy stays out of the result. Same for a Manager.
        for who in [&bea, &Caller::manager(Uuid::from_u128(9))] {
            let out = apply_push(&conn, vault, who, &[overlay("o", 0)], 1).unwrap();
            assert_eq!(out.results, [PushResult::Forbidden { id: "o".into() }]);
            assert_eq!(out.last_seq, None);
        }
        // The owner's own stale write is a plain conflict.
        let out = apply_push(&conn, vault, &ada, &[overlay("o", 0)], 1).unwrap();
        assert!(matches!(out.results[0], PushResult::Conflict { .. }));
        // An overlay needs key id 0.
        let out = apply_push(&conn, vault, &ada, &[overlay("p", 1)], 1).unwrap();
        assert_eq!(out.results, [PushResult::Forbidden { id: "p".into() }]);
    }

    #[test]
    fn a_tombstone_keeps_the_rtype_it_deletes() {
        let (conn, vault) = setup();
        let ed = caller(Role::Editor, Scope::None);
        apply_push(
            &conn,
            vault,
            &ed,
            &[RecordIn {
                rtype: "node".into(),
                ..rec("n", 0, 1)
            }],
            0,
        )
        .unwrap();
        let tomb = RecordIn {
            rtype: "known_host".into(),
            deleted: true,
            ..rec("n", 1, 0)
        };
        let out = apply_push(&conn, vault, &ed, &[tomb], 1).unwrap();
        assert!(matches!(out.results[0], PushResult::Ok { .. }));
        let rtype: String = conn
            .query_row("SELECT rtype FROM records WHERE id = 'n'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rtype, "node");
    }
}

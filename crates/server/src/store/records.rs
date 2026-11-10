//! Records with a per-vault, strictly increasing `seq`.

use halo_server_api::{Blob, ChangesResponse, PushResult, RecordIn, RecordOut, MAX_CHANGES_BYTES};
use rusqlite::{params, Connection, OptionalExtension, Row};
use uuid::Uuid;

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

/// Records with `seq > cursor`, ascending, at most `limit` (callers clamp
/// it) and, past the first, at most [`MAX_CHANGES_BYTES`] of envelopes; and
/// the vault's `head`. Callers refuse a `cursor` above `head`.
pub fn changes(
    conn: &Connection,
    vault_id: Uuid,
    cursor: u64,
    limit: u32,
) -> Result<ChangesResponse, StoreError> {
    changes_within(conn, vault_id, cursor, limit, MAX_CHANGES_BYTES)
}

fn changes_within(
    conn: &Connection,
    vault_id: Uuid,
    cursor: u64,
    limit: u32,
    max_bytes: usize,
) -> Result<ChangesResponse, StoreError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {RECORD_COLUMNS} FROM records WHERE vault_id = ?1 AND seq > ?2
         ORDER BY seq LIMIT ?3"
    ))?;
    let mut rows = stmt.query(params![vault_id, seq_in(cursor), i64::from(limit) + 1])?;
    let mut records: Vec<RecordOut> = Vec::new();
    let mut bytes = 0usize;
    let mut more = false;
    // Rows are read one at a time, so a page never loads more than it sends
    // plus one record.
    while let Some(row) = rows.next()? {
        if records.len() == limit as usize {
            more = true;
            break;
        }
        let record = record_from_row(row)?;
        let size = record.envelope.as_bytes().len();
        if !records.is_empty() && bytes.saturating_add(size) > max_bytes {
            more = true;
            break;
        }
        bytes = bytes.saturating_add(size);
        records.push(record);
    }
    let next_cursor = records.last().map_or(cursor, |r| r.seq);
    Ok(ChangesResponse {
        records,
        next_cursor,
        more,
        head: vault_head(conn, vault_id)?,
        store_epoch: Some(super::store_epoch(conn)?),
    })
}

/// Applies a batch. A record is written when the stored copy's `seq` equals
/// its `base_seq`, or when there's no stored copy (whatever `base_seq` says);
/// otherwise it's a conflict carrying the stored copy. Each write takes the
/// vault's next `seq`. Run inside a (write) transaction.
pub fn apply_push(
    conn: &Connection,
    vault_id: Uuid,
    records: &[RecordIn],
    now: i64,
) -> Result<PushOutcome, StoreError> {
    let mut next: i64 = conn.query_row(
        "SELECT next_seq FROM vault_seq WHERE vault_id = ?1",
        [vault_id],
        |row| row.get(0),
    )?;
    let mut results = Vec::with_capacity(records.len());
    let mut last_seq = None;
    for record in records {
        let stored = conn
            .query_row(
                &format!("SELECT {RECORD_COLUMNS} FROM records WHERE vault_id = ?1 AND id = ?2"),
                params![vault_id, record.id],
                record_from_row,
            )
            .optional()?;
        if let Some(server) = stored {
            if server.seq != record.base_seq {
                results.push(PushResult::Conflict {
                    id: record.id.clone(),
                    server,
                });
                continue;
            }
        }
        let seq = next;
        next += 1;
        conn.execute(
            "INSERT INTO records
             (vault_id, id, rtype, schema, seq, envelope, deleted, updated_at, key_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (vault_id, id) DO UPDATE SET
               rtype = excluded.rtype, schema = excluded.schema, seq = excluded.seq,
               envelope = excluded.envelope, deleted = excluded.deleted,
               updated_at = excluded.updated_at, key_id = excluded.key_id",
            params![
                vault_id,
                record.id,
                record.rtype,
                record.schema,
                seq,
                record.envelope.as_bytes(),
                record.deleted,
                now,
                record.key_id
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
            &[big("a", 40), big("b", 40), big("c", 100), big("d", 10)],
            0,
        )
        .unwrap();
        let page = changes_within(&conn, vault, 0, 500, 90).unwrap();
        let ids: Vec<&str> = page.records.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!((page.next_cursor, page.more), (2, true));
        // A record over the budget comes alone.
        let page = changes_within(&conn, vault, 2, 500, 90).unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!((page.next_cursor, page.more), (3, true));
        let page = changes_within(&conn, vault, 3, 500, 90).unwrap();
        assert_eq!(page.records[0].id, "d");
        assert_eq!((page.next_cursor, page.more), (4, false));
        // The count limit still applies.
        let page = changes_within(&conn, vault, 0, 1, 1000).unwrap();
        assert_eq!((page.records.len(), page.more), (1, true));
    }

    #[test]
    fn writes_take_increasing_seqs_and_conflicts_return_the_stored_copy() {
        let (conn, vault) = setup();
        let out = apply_push(&conn, vault, &[rec("a", 0, 1), rec("b", 0, 2)], 10).unwrap();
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
        let out = apply_push(&conn, vault, &[rec("a", 0, 9), rec("b", 2, 3)], 11).unwrap();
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
        let out = apply_push(&conn, vault, &[rec("c", 42, 4)], 12).unwrap();
        assert_eq!(
            out.results[0],
            PushResult::Ok {
                id: "c".into(),
                seq: 4
            }
        );
        // All conflicts: no seq written.
        let out = apply_push(&conn, vault, &[rec("c", 1, 4)], 13).unwrap();
        assert_eq!(out.last_seq, None);
    }

    #[test]
    fn duplicate_ids_in_one_batch_conflict_after_the_first() {
        let (conn, vault) = setup();
        let out = apply_push(&conn, vault, &[rec("a", 0, 1), rec("a", 0, 2)], 1).unwrap();
        assert!(matches!(out.results[0], PushResult::Ok { seq: 1, .. }));
        assert!(matches!(out.results[1], PushResult::Conflict { .. }));
    }

    #[test]
    fn changes_page_in_seq_order_with_tombstones() {
        let (conn, vault) = setup();
        let batch: Vec<_> = (0..5).map(|i| rec(&format!("r{i}"), 0, i)).collect();
        apply_push(&conn, vault, &batch, 1).unwrap();
        let mut delete = rec("r1", 2, 0);
        delete.deleted = true;
        delete.envelope = Blob::default();
        apply_push(&conn, vault, &[delete], 2).unwrap();

        assert_eq!(changes(&conn, vault, 0, 1).unwrap().head, 6);
        let page = changes(&conn, vault, 0, 2).unwrap();
        let ids: Vec<_> = page
            .records
            .iter()
            .map(|r| (r.id.as_str(), r.seq))
            .collect();
        assert_eq!(ids, [("r0", 1), ("r2", 3)]);
        assert_eq!((page.next_cursor, page.more), (3, true));
        let page = changes(&conn, vault, 3, 10).unwrap();
        let ids: Vec<_> = page.records.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["r3", "r4", "r1"]);
        assert!(page.records[2].deleted && page.records[2].envelope.is_empty());
        assert_eq!((page.next_cursor, page.more), (6, false));
        let page = changes(&conn, vault, 6, 10).unwrap();
        assert!(page.records.is_empty());
        assert_eq!((page.next_cursor, page.more), (6, false));

        let stats = &vault_stats(&conn).unwrap()[0];
        assert_eq!((stats.record_count, stats.size_bytes), (4, 16));
        assert_eq!(stats.last_change, Some(2));
        delete_vault(&conn, vault, 3).unwrap();
        let page = changes(&conn, vault, 0, 10).unwrap();
        assert!(page.records.is_empty());
        assert_eq!(page.head, 6, "the counter outlives the records");
    }

    #[test]
    fn a_recreated_vault_carries_on_above_its_old_seqs() {
        let (conn, vault) = setup();
        assert_eq!(vault_head(&conn, vault).unwrap(), 0);
        apply_push(&conn, vault, &[rec("a", 0, 1), rec("b", 0, 2)], 1).unwrap();
        let owner = crate::store::get_vault(&conn, vault)
            .unwrap()
            .unwrap()
            .owner_id;
        delete_vault(&conn, vault, 2).unwrap();
        create_vault(&conn, vault, owner, &[1], 3).unwrap();
        let out = apply_push(&conn, vault, &[rec("a", 0, 3)], 4).unwrap();
        assert_eq!(out.last_seq, Some(3));
        let page = changes(&conn, vault, 0, 10).unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!((page.head, page.next_cursor), (3, 3));
        assert_eq!(vault_head(&conn, Uuid::new_v4()).unwrap(), 0);
    }

    #[test]
    fn records_keep_their_key_id() {
        let (conn, vault) = setup();
        let at = |id: &str, key_id: u32| RecordIn {
            key_id,
            ..rec(id, 0, 1)
        };
        apply_push(&conn, vault, &[at("a", 1), at("b", 0), at("c", 3)], 0).unwrap();
        let page = changes(&conn, vault, 0, 10).unwrap();
        let ids: Vec<(&str, u32)> = page
            .records
            .iter()
            .map(|r| (r.id.as_str(), r.key_id))
            .collect();
        assert_eq!(ids, [("a", 1), ("b", 0), ("c", 3)]);
        // An update takes the new key id; a conflict reports the stored one.
        let out = apply_push(
            &conn,
            vault,
            &[RecordIn {
                key_id: 5,
                ..rec("a", 1, 2)
            }],
            1,
        )
        .unwrap();
        assert!(matches!(out.results[0], PushResult::Ok { .. }));
        let out = apply_push(&conn, vault, &[rec("a", 1, 3)], 2).unwrap();
        match &out.results[0] {
            PushResult::Conflict { server, .. } => assert_eq!(server.key_id, 5),
            other => panic!("{other:?}"),
        }
    }
}

//! The hash-chained `audit_log` table (spec §6.1, §6.4–6.6).
//!
//! Each row's `hash` covers the previous row's `hash` (its `prev_hash`) and
//! every other column, so a changed, inserted or removed row shows up in
//! [`verify`]. Pruning removes only a prefix of the chain and records where
//! it stopped.

use rusqlite::types::Value as SqlValue;
use rusqlite::TransactionBehavior;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row, Transaction};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::audit::{self, AuditActor, AuditEvent};
use crate::StoreError;

/// Domain separation for [`row_hash`].
const HASH_DOMAIN: &[u8] = b"halo audit v1";

/// Rows [`prune`] deletes per transaction.
pub const PRUNE_BATCH: i64 = 5_000;

/// One stored event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRow {
    /// Position in the chain, from 1.
    pub seq: i64,
    /// Unix seconds.
    pub time: i64,
    /// `user`, `admin`, `directory`, `system`, `cli` or `recovery`.
    pub actor_kind: String,
    /// The acting user (for `recovery`, the holder).
    pub actor_id: Option<Uuid>,
    /// The actor's name at the time.
    pub actor_name: Option<String>,
    /// The client's IP address.
    pub ip: Option<String>,
    /// The acting device.
    pub device_id: Option<Uuid>,
    /// The event name.
    pub event: String,
    /// What kind of thing was acted on.
    pub target_kind: Option<String>,
    /// The thing acted on.
    pub target_id: Option<Uuid>,
    /// Its name at the time.
    pub target_name: Option<String>,
    /// The vault the event belongs to.
    pub vault_id: Option<Uuid>,
    /// A JSON object with sorted keys.
    pub details: String,
    /// The previous row's `hash`; zeros for the first event ever.
    pub prev_hash: [u8; 32],
    /// [`row_hash`] of this row.
    pub hash: [u8; 32],
}

/// Lower-case hex of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

fn put_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    // Audit fields are names, addresses and small JSON objects, far below
    // 4 GiB; saturating keeps the encoding total without a panic path.
    let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    hasher.update(len.to_be_bytes());
    hasher.update(bytes);
}

fn put_optional(hasher: &mut Sha256, bytes: Option<&[u8]>) {
    match bytes {
        None => hasher.update([0]),
        Some(bytes) => {
            hasher.update([1]);
            put_bytes(hasher, bytes);
        }
    }
}

/// SHA-256 of `"halo audit v1" ‖ prev_hash ‖` the row's columns in table
/// order: `seq` and `time` as 8-byte big-endian; `actor_kind`, `event` and
/// `details` as `u32 BE length ‖ UTF-8`; every optional column as a presence
/// byte (0 absent; 1 then `u32 BE length ‖ bytes`), ids as their 16 bytes.
/// `row.prev_hash` and `row.hash` are not read.
pub fn row_hash(prev_hash: &[u8; 32], row: &AuditRow) -> [u8; 32] {
    fn id(id: &Option<Uuid>) -> Option<&[u8]> {
        id.as_ref().map(|id| id.as_bytes().as_slice())
    }
    fn text(text: &Option<String>) -> Option<&[u8]> {
        text.as_deref().map(str::as_bytes)
    }
    let mut h = Sha256::new();
    h.update(HASH_DOMAIN);
    h.update(prev_hash);
    h.update(row.seq.to_be_bytes());
    h.update(row.time.to_be_bytes());
    put_bytes(&mut h, row.actor_kind.as_bytes());
    put_optional(&mut h, id(&row.actor_id));
    put_optional(&mut h, text(&row.actor_name));
    put_optional(&mut h, text(&row.ip));
    put_optional(&mut h, id(&row.device_id));
    put_bytes(&mut h, row.event.as_bytes());
    put_optional(&mut h, text(&row.target_kind));
    put_optional(&mut h, id(&row.target_id));
    put_optional(&mut h, text(&row.target_name));
    put_optional(&mut h, id(&row.vault_id));
    put_bytes(&mut h, row.details.as_bytes());
    h.finalize().into()
}

const COLUMNS: &str = "seq, time, actor_kind, actor_id, actor_name, ip, device_id, event, \
                       target_kind, target_id, target_name, vault_id, details, prev_hash, hash";

fn hash_column(row: &Row<'_>, index: usize) -> rusqlite::Result<[u8; 32]> {
    let bytes: Vec<u8> = row.get(index)?;
    <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Blob,
            "audit hash is not 32 bytes".into(),
        )
    })
}

fn row_from(row: &Row<'_>) -> rusqlite::Result<AuditRow> {
    Ok(AuditRow {
        seq: row.get(0)?,
        time: row.get(1)?,
        actor_kind: row.get(2)?,
        actor_id: row.get(3)?,
        actor_name: row.get(4)?,
        ip: row.get(5)?,
        device_id: row.get(6)?,
        event: row.get(7)?,
        target_kind: row.get(8)?,
        target_id: row.get(9)?,
        target_name: row.get(10)?,
        vault_id: row.get(11)?,
        details: row.get(12)?,
        prev_hash: hash_column(row, 13)?,
        hash: hash_column(row, 14)?,
    })
}

/// The highest `seq` and its `hash`, if any row exists.
fn head(conn: &Connection) -> Result<Option<(i64, [u8; 32])>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT seq, hash FROM audit_log ORDER BY seq DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, hash_column(row, 1)?)),
        )
        .optional()?)
}

/// Appends `event` at `now` as the next row of the chain and returns its
/// `seq`.
///
/// Call it inside the caller's open **Immediate** transaction, the one that
/// makes the change the event records: it reads the chain's head and inserts
/// the row in one statement sequence, which is only safe while no other
/// writer can append in between.
pub fn append(conn: &Connection, event: &AuditEvent, now: i64) -> Result<i64, StoreError> {
    let (seq, prev_hash) = match head(conn)? {
        Some((seq, hash)) => (seq + 1, hash),
        None => (1, [0; 32]),
    };
    let AuditActor {
        kind,
        id,
        name,
        ip,
        device_id,
    } = &event.actor;
    let mut row = AuditRow {
        seq,
        time: now,
        actor_kind: kind.as_str().to_string(),
        actor_id: *id,
        actor_name: name.clone(),
        ip: ip.clone(),
        device_id: *device_id,
        event: event.event.to_string(),
        target_kind: event.target_kind.map(str::to_string),
        target_id: event.target_id,
        target_name: event.target_name.clone(),
        vault_id: event.vault_id,
        details: serde_json::Value::Object(event.details.clone()).to_string(),
        prev_hash,
        hash: [0; 32],
    };
    row.hash = row_hash(&prev_hash, &row);
    conn.execute(
        &format!(
            "INSERT INTO audit_log ({COLUMNS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)"
        ),
        params![
            row.seq,
            row.time,
            row.actor_kind,
            row.actor_id,
            row.actor_name,
            row.ip,
            row.device_id,
            row.event,
            row.target_kind,
            row.target_id,
            row.target_name,
            row.vault_id,
            row.details,
            row.prev_hash.as_slice(),
            row.hash.as_slice(),
        ],
    )?;
    Ok(seq)
}

/// The highest `seq`, or 0 when the table is empty.
pub fn max_seq(conn: &Connection) -> Result<i64, StoreError> {
    Ok(head(conn)?.map_or(0, |(seq, _)| seq))
}

/// Up to `limit` rows with `seq > after`, oldest first.
pub fn rows_after(conn: &Connection, after: i64, limit: u32) -> Result<Vec<AuditRow>, StoreError> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM audit_log WHERE seq > ?1 ORDER BY seq LIMIT ?2"
    ))?;
    let rows = stmt
        .query_map(params![after, limit], row_from)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// What [`verify`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verification {
    /// Every hash and link checks out.
    Intact {
        /// Rows checked.
        events: u64,
    },
    /// The first row whose hash, or link to the row before, doesn't match.
    Broken {
        /// That row's `seq`.
        seq: i64,
    },
    /// No rows.
    Empty,
}

/// A prune's cut: the last deleted `seq` and its hash.
type Checkpoint = (i64, [u8; 32]);

/// Where the newest `audit.pruned` row says the chain was cut: the last
/// deleted `seq` and its hash. `None` when nothing was ever pruned;
/// `Some(None)` when that row's details don't parse.
fn latest_checkpoint(conn: &Connection) -> Result<Option<Option<Checkpoint>>, StoreError> {
    let details: Option<String> = conn
        .query_row(
            "SELECT details FROM audit_log WHERE event = ?1 ORDER BY seq DESC LIMIT 1",
            [audit::server::AUDIT_PRUNED],
            |row| row.get(0),
        )
        .optional()?;
    Ok(details.map(|details| parse_checkpoint(&details)))
}

fn parse_checkpoint(details: &str) -> Option<Checkpoint> {
    let value: serde_json::Value = serde_json::from_str(details).ok()?;
    let seq = value.get("through_seq")?.as_i64()?;
    let hash = value.get("through_hash")?.as_str()?;
    let mut bytes = [0u8; 32];
    if hash.len() != 64 || !hash.is_ascii() {
        return None;
    }
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hash.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some((seq, bytes))
}

/// Recomputes the chain oldest first (spec §6.4).
///
/// The lowest row is anchored: it is `seq` 1 with a zero `prev_hash`, or
/// the newest `audit.pruned` row says the chain was cut just below it
/// (`through_seq` = its `seq` − 1, `through_hash` = its `prev_hash`). While a
/// prune is unfinished (rows at or below `through_seq` remain), the row at
/// `through_seq` must instead have `through_hash` as its hash. Anything else
/// is [`Verification::Broken`] at the lowest row: rows were removed from the
/// start. Every row's hash is recomputed, and every later row's `prev_hash`
/// must be the hash before it. A row that can't be read is broken too.
pub fn verify(conn: &Connection) -> Result<Verification, StoreError> {
    verify_after_checkpoint(conn, || {})
}

fn verify_after_checkpoint(
    conn: &Connection,
    after_checkpoint: impl FnOnce(),
) -> Result<Verification, StoreError> {
    // A prune can replace the checkpoint and delete the prefix between
    // queries. Reuse the caller's transaction when it already owns a snapshot.
    let _snapshot = conn
        .is_autocommit()
        .then(|| Transaction::new_unchecked(conn, TransactionBehavior::Deferred))
        .transpose()?;
    let checkpoint = latest_checkpoint(conn)?;
    after_checkpoint();
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM audit_log ORDER BY seq"))?;
    let mut rows = stmt.query([])?;
    let mut previous: Option<[u8; 32]> = None;
    // An unfinished prune's cut, still to be met while walking.
    let mut pending: Option<(i64, [u8; 32], i64)> = None;
    let mut events = 0u64;
    while let Some(row) = rows.next()? {
        let seq: i64 = row.get(0)?;
        let Ok(row) = row_from(row) else {
            return Ok(Verification::Broken { seq });
        };
        match previous {
            None => {
                let anchored = if row.seq == 1 && row.prev_hash == [0; 32] {
                    true
                } else {
                    match checkpoint {
                        Some(Some((through, hash))) if through == row.seq - 1 => {
                            hash == row.prev_hash
                        }
                        Some(Some((through, hash))) if through >= row.seq => {
                            pending = Some((through, hash, row.seq));
                            true
                        }
                        _ => false,
                    }
                };
                if !anchored {
                    return Ok(Verification::Broken { seq: row.seq });
                }
            }
            Some(hash) if hash != row.prev_hash => {
                return Ok(Verification::Broken { seq: row.seq });
            }
            Some(_) => {}
        }
        if row_hash(&row.prev_hash, &row) != row.hash {
            return Ok(Verification::Broken { seq: row.seq });
        }
        if let Some((through, hash, lowest)) = pending {
            if row.seq == through {
                if row.hash != hash {
                    return Ok(Verification::Broken { seq: lowest });
                }
                pending = None;
            }
        }
        previous = Some(row.hash);
        events += 1;
    }
    if let Some((_, _, lowest)) = pending {
        return Ok(Verification::Broken { seq: lowest });
    }
    Ok(if events == 0 {
        Verification::Empty
    } else {
        Verification::Intact { events }
    })
}

/// Deletes events older than `before_time` and returns how many went.
///
/// Only a prefix of the chain goes: rows up to (not including) the first
/// one at or after `before_time`, and never the newest row. The cut is
/// decided first, and its checkpoint, `audit.pruned` (`{ through_seq,
/// through_hash, count }`, actor `system`, at `now`), is appended in the
/// first batch's transaction, so a failure part-way leaves a recorded cut
/// that [`verify`] accepts and the next prune finishes. Each batch of
/// [`PRUNE_BATCH`] rows is its own Immediate transaction, so call this with
/// no transaction open on `conn`. No new cut and nothing left of an earlier
/// one: nothing is deleted and no event written.
pub fn prune(conn: &Connection, before_time: i64, now: i64) -> Result<u64, StoreError> {
    prune_batches(conn, before_time, now, usize::MAX)
}

/// [`prune`], stopping after `max_batches` transactions (tests use this to
/// leave a prune unfinished).
fn prune_batches(
    conn: &Connection,
    before_time: i64,
    now: i64,
    max_batches: usize,
) -> Result<u64, StoreError> {
    let mut through: Option<i64> = None;
    let mut count = 0u64;
    for _ in 0..max_batches {
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        let through_seq = match through {
            Some(seq) => seq,
            None => {
                let Some(seq) = start_prune(&tx, before_time, now)? else {
                    return Ok(0);
                };
                through = Some(seq);
                seq
            }
        };
        let deleted = tx.execute(
            "DELETE FROM audit_log WHERE seq IN
               (SELECT seq FROM audit_log WHERE seq <= ?1 ORDER BY seq LIMIT ?2)",
            params![through_seq, PRUNE_BATCH],
        )?;
        count += u64::try_from(deleted).unwrap_or(u64::MAX);
        let more: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM audit_log WHERE seq <= ?1)",
            [through_seq],
            |row| row.get(0),
        )?;
        tx.commit()?;
        if !more {
            break;
        }
    }
    Ok(count)
}

/// Decides how far a prune deletes, inside its first transaction: a new cut
/// past the newest checkpoint is recorded with `audit.pruned`; otherwise an
/// unfinished earlier cut (rows at or below it remain) is resumed with no new
/// event. `None`: nothing to delete.
fn start_prune(conn: &Connection, before_time: i64, now: i64) -> Result<Option<i64>, StoreError> {
    let earlier = latest_checkpoint(conn)?.flatten().map(|(seq, _)| seq);
    if let Some((cut, cut_hash)) = prune_point(conn, before_time)? {
        if earlier.is_none_or(|earlier| cut > earlier) {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM audit_log WHERE seq <= ?1",
                [cut],
                |row| row.get(0),
            )?;
            let event = AuditEvent::new(AuditActor::system(), audit::server::AUDIT_PRUNED)
                .detail("through_seq", cut)
                .detail("through_hash", hex(&cut_hash))
                .detail("count", count);
            append(conn, &event, now)?;
            return Ok(Some(cut));
        }
    }
    let Some(earlier) = earlier else {
        return Ok(None);
    };
    let unfinished: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM audit_log WHERE seq <= ?1)",
        [earlier],
        |row| row.get(0),
    )?;
    Ok(unfinished.then_some(earlier))
}

/// The last row [`prune`] may delete, and its hash: the row before the first
/// one at or after `before_time`, and never the newest.
fn prune_point(conn: &Connection, before_time: i64) -> Result<Option<(i64, [u8; 32])>, StoreError> {
    let Some((newest, _)) = head(conn)? else {
        return Ok(None);
    };
    let first_kept: Option<i64> = conn.query_row(
        "SELECT MIN(seq) FROM audit_log WHERE time >= ?1",
        [before_time],
        |row| row.get(0),
    )?;
    let limit = first_kept.unwrap_or(newest).min(newest);
    Ok(conn
        .query_row(
            "SELECT seq, hash FROM audit_log WHERE seq < ?1 ORDER BY seq DESC LIMIT 1",
            [limit],
            |row| Ok((row.get(0)?, hash_column(row, 1)?)),
        )
        .optional()?)
}

/// Filters for the Audit page and its exports. Every set field must match.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditFilter {
    /// Events at or after this time (Unix seconds).
    pub from: Option<i64>,
    /// Events before this time (exclusive).
    pub to: Option<i64>,
    /// Events whose name starts with this (e.g. `"signin."`), literally.
    pub event_prefix: Option<String>,
    /// Events where this user is the actor or the target.
    pub user: Option<Uuid>,
    /// Events in this vault.
    pub vault: Option<Uuid>,
}

/// The `WHERE` clause and its parameters for `filter`.
fn filter_sql(filter: &AuditFilter) -> (String, Vec<SqlValue>) {
    let mut clauses: Vec<&str> = vec!["1"];
    let mut values: Vec<SqlValue> = Vec::new();
    let mut push = |clause: &'static str, value: SqlValue, values: &mut Vec<SqlValue>| {
        clauses.push(clause);
        values.push(value);
    };
    if let Some(from) = filter.from {
        push("time >= ?", SqlValue::Integer(from), &mut values);
    }
    if let Some(to) = filter.to {
        push("time < ?", SqlValue::Integer(to), &mut values);
    }
    if let Some(prefix) = &filter.event_prefix {
        let pattern = prefix
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        push(
            "event LIKE ? ESCAPE '\\'",
            SqlValue::Text(format!("{pattern}%")),
            &mut values,
        );
    }
    if let Some(user) = filter.user {
        let id = SqlValue::Blob(user.as_bytes().to_vec());
        push("(actor_id = ? OR target_id = ?)", id.clone(), &mut values);
        values.push(id);
    }
    if let Some(vault) = filter.vault {
        push(
            "vault_id = ?",
            SqlValue::Blob(vault.as_bytes().to_vec()),
            &mut values,
        );
    }
    (clauses.join(" AND "), values)
}

/// Up to `limit` rows matching `filter`, newest first, all below
/// `before_seq` when given (the next page starts below the last `seq` seen).
pub fn query(
    conn: &Connection,
    filter: &AuditFilter,
    before_seq: Option<i64>,
    limit: u32,
) -> Result<Vec<AuditRow>, StoreError> {
    let (mut sql, mut values) = filter_sql(filter);
    if let Some(before) = before_seq {
        sql.push_str(" AND seq < ?");
        values.push(SqlValue::Integer(before));
    }
    values.push(SqlValue::Integer(i64::from(limit)));
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM audit_log WHERE {sql} ORDER BY seq DESC LIMIT ?"
    ))?;
    let rows = stmt
        .query_map(params_from_iter(values), row_from)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Calls `f` with every row matching `filter`, oldest first, one at a time
/// (exports stream with no size cap). Stops at `f`'s first error.
pub fn for_each(
    conn: &Connection,
    filter: &AuditFilter,
    mut f: impl FnMut(&AuditRow) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    let (sql, values) = filter_sql(filter);
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM audit_log WHERE {sql} ORDER BY seq"
    ))?;
    let mut rows = stmt.query(params_from_iter(values))?;
    while let Some(row) = rows.next()? {
        f(&row_from(row)?)?;
    }
    Ok(())
}

/// A user's own activity (`GET /me/activity`): up to `limit` rows at or
/// after `since` where the user is the actor or the target, newest first,
/// below `before_seq` when given.
pub fn activity(
    conn: &Connection,
    user: Uuid,
    since: i64,
    before_seq: Option<i64>,
    limit: u32,
) -> Result<Vec<AuditRow>, StoreError> {
    let filter = AuditFilter {
        from: Some(since),
        user: Some(user),
        ..AuditFilter::default()
    };
    query(conn, &filter, before_seq, limit)
}

#[cfg(test)]
mod tests;

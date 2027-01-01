//! Sync bookkeeping: outbox generations, pushes, conflicts and the inbox of
//! remote records waiting for the vault key (spec 2026-11-01 §3).

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use uuid::Uuid;

use crate::records::{to_record, RECORD_COLUMNS};
use crate::{RecordRow, Store, StoreError, META_HEADER};

/// Whether a local header edit must be uploaded to the sync backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderUpload {
    Queue,
    Skip,
}

/// After this many conflicts in a row, a record is flagged and held back.
pub const MAX_CONFLICTS: u32 = 5;

/// `meta` keys holding sync state. The FFI's sync engine owns their meaning;
/// they live here so a restore can reset them (see [`Store::reset_after_restore`]).
pub mod keys {
    pub const PHASE: &str = "sync_phase";
    pub const ACCOUNT: &str = "sync_account";
    pub const ENGINE_STATE: &str = "sync_engine_state";
    pub const REMOTE_HEADER: &str = "sync_remote_header";
    pub const REMOTE_HEADER_VERSION: &str = "sync_remote_header_version";
    pub const HEADER_VERSION: &str = "sync_header_version";
    pub const HEADER_DIRTY: &str = "sync_header_dirty";
    pub const NOTICE: &str = "sync_notice";
    /// Set by a restore: every record gets fresh clocks on the next unlock,
    /// and nothing uploads before that.
    pub const RESTAMP_PENDING: &str = "sync_restamp_pending";
    /// The phase value for "off".
    pub const PHASE_OFF: &[u8] = b"off";
    pub const PHASE_AWAITING: &[u8] = b"awaiting_first_fetch";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutboxEntry {
    pub generation: u64,
    pub conflicts: u32,
    pub flagged: bool,
}

/// The inbox `rtype` of a remote deletion that arrived before the zone was
/// confirmed as this vault's: it waits there and applies when the inbox
/// drains. A later save for the same id replaces it.
pub const RTYPE_DELETED_MARKER: &str = "deleted";

/// A remote record waiting to be merged, still encrypted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxRow {
    pub id: Uuid,
    pub rtype: String,
    pub schema: u32,
    pub envelope: Vec<u8>,
    pub version: Vec<u8>,
}

/// This device's id in clock readings (4 bytes, little-endian).
pub(crate) const META_DEVICE_ID: &str = "device_id";

/// Picks and stores a new random device id (also after a restore).
pub(crate) fn new_device_id(store: &mut Store) -> Result<u32, StoreError> {
    let bytes = *Uuid::new_v4().as_bytes();
    let device = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    store.meta_set(META_DEVICE_ID, &device.to_le_bytes())?;
    Ok(device)
}

/// The next value of the counter that never repeats (`outbox_seq`).
fn next_seq(conn: &Connection) -> Result<u64, StoreError> {
    Ok(conn.query_row(
        "INSERT INTO meta (key, value) VALUES ('outbox_seq', 1)
         ON CONFLICT(key) DO UPDATE SET value = value + 1
         RETURNING value",
        [],
        |r| r.get(0),
    )?)
}

/// Queues `id` with the next generation (a counter that never repeats).
pub(crate) fn enqueue(tx: &Transaction<'_>, id: Uuid, now_ms: i64) -> Result<u64, StoreError> {
    let generation = next_seq(tx)?;
    tx.execute(
        "INSERT INTO outbox (id, queued_at, generation) VALUES (?1, ?2, ?3)
         ON CONFLICT(id) DO UPDATE SET generation = excluded.generation",
        params![id, now_ms, generation],
    )?;
    Ok(generation)
}

pub(crate) enum MergeOutbox<'a> {
    Clear(u64),
    Renew,
    Quarantine(&'a str),
}

fn write_remote(conn: &Connection, row: &RecordRow) -> Result<(), StoreError> {
    conn.execute(
        &format!(
            "INSERT OR REPLACE INTO records ({RECORD_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
        ),
        params![
            row.id,
            row.rtype,
            row.schema,
            row.envelope,
            row.deleted,
            row.version
        ],
    )?;
    Ok(())
}

impl Store {
    /// A new generation from the same never-repeating counter the outbox
    /// uses (the vault header's dirty generation takes one too).
    pub fn next_generation(&mut self) -> Result<u64, StoreError> {
        next_seq(&self.conn)
    }

    /// Writes a record that came from (or now matches) the server. Never queues it.
    pub fn put_remote(&mut self, row: &RecordRow) -> Result<(), StoreError> {
        write_remote(&self.conn, row)
    }

    /// A retry skips a version already stored, so its outbox action must
    /// commit with the row, including any displaced local copy.
    pub(crate) fn put_merged(
        &mut self,
        row: &RecordRow,
        action: MergeOutbox<'_>,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        if let MergeOutbox::Quarantine(reason) = action {
            Self::copy_to_quarantine(&tx, row.id, reason, now_ms)?;
        }
        write_remote(&tx, row)?;
        match action {
            MergeOutbox::Clear(generation) => {
                clear_if_current(&tx, row.id, generation)?;
            }
            MergeOutbox::Renew => {
                enqueue(&tx, row.id, now_ms)?;
            }
            MergeOutbox::Quarantine(_) => {
                tx.execute("DELETE FROM outbox WHERE id = ?1", [row.id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_version(&mut self, id: Uuid, version: Option<&[u8]>) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE records SET version = ?2 WHERE id = ?1",
            params![id, version],
        )?;
        Ok(())
    }

    pub fn outbox_entry(&self, id: Uuid) -> Result<Option<OutboxEntry>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT generation, conflicts, flagged FROM outbox WHERE id = ?1",
                [id],
                |r| {
                    Ok(OutboxEntry {
                        generation: r.get(0)?,
                        conflicts: r.get(1)?,
                        flagged: r.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    /// The server accepted `sent_generation`. Stores the new version and
    /// clears the outbox entry unless the record was edited again meanwhile.
    /// Returns true if it is still dirty.
    pub fn push_succeeded(
        &mut self,
        id: Uuid,
        version: &[u8],
        sent_generation: u64,
    ) -> Result<bool, StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE records SET version = ?2 WHERE id = ?1",
            params![id, version],
        )?;
        let still_dirty = clear_if_current(&tx, id, sent_generation)?;
        tx.commit()?;
        Ok(still_dirty)
    }

    /// The server deleted the record as asked: removes the tombstone and its
    /// outbox entry. Returns true if the record was written again meanwhile
    /// (no longer a tombstone), so it is still dirty.
    pub fn delete_succeeded(&mut self, id: Uuid) -> Result<bool, StoreError> {
        let tx = self.conn.transaction()?;
        let deleted: Option<bool> = tx
            .query_row("SELECT deleted FROM records WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        let still_dirty = if deleted == Some(false) {
            tx.query_row("SELECT 1 FROM outbox WHERE id = ?1", [id], |_| Ok(()))
                .optional()?
                .is_some()
        } else {
            tx.execute("DELETE FROM records WHERE id = ?1", [id])?;
            tx.execute("DELETE FROM outbox WHERE id = ?1", [id])?;
            false
        };
        tx.commit()?;
        Ok(still_dirty)
    }

    /// Drops the outbox entry if it still has `generation` (the merge equals
    /// the server copy, so there is nothing to send). Returns true if dropped.
    pub fn drop_outbox(&mut self, id: Uuid, generation: u64) -> Result<bool, StoreError> {
        Ok(self.conn.execute(
            "DELETE FROM outbox WHERE id = ?1 AND generation = ?2",
            params![id, generation],
        )? > 0)
    }

    /// Counts a conflict; past [`MAX_CONFLICTS`] the record is flagged.
    /// Returns true if it is flagged now.
    pub fn note_conflict(&mut self, id: Uuid) -> Result<bool, StoreError> {
        let flagged: Option<bool> = self
            .conn
            .query_row(
                "UPDATE outbox SET conflicts = conflicts + 1,
                     flagged = (conflicts + 1 > ?2)
                 WHERE id = ?1 RETURNING flagged",
                params![id, MAX_CONFLICTS],
                |r| r.get(0),
            )
            .optional()?;
        Ok(flagged.unwrap_or(false))
    }

    pub fn flagged(&self) -> Result<Vec<Uuid>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM outbox WHERE flagged = 1 ORDER BY id")?;
        let ids = stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<Uuid>>>()?;
        Ok(ids)
    }

    /// Lets a flagged record try again from zero conflicts.
    pub fn unflag(&mut self, id: Uuid) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE outbox SET flagged = 0, conflicts = 0 WHERE id = ?1",
            [id],
        )?;
        Ok(())
    }

    /// A backend switch must not copy unknown records or clear deferred remote edits.
    pub fn has_future_records(&self) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM records WHERE schema > ?1)
                 OR EXISTS(SELECT 1 FROM inbox WHERE schema > ?1)",
            [halo_core_model::SCHEMA_VERSION],
            |row| row.get(0),
        )?)
    }

    pub fn outbox_count(&self) -> Result<u32, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get(0))?)
    }

    /// Applies a deletion made on another device: an unpushed local edit is
    /// quarantined first, never lost. Also removes `id` from the inbox.
    /// Returns the removed row's type, if there was one.
    pub fn apply_remote_delete(
        &mut self,
        id: Uuid,
        now_ms: i64,
    ) -> Result<Option<String>, StoreError> {
        let local = self.get(id)?;
        if let Some(row) = &local {
            if !row.deleted && self.outbox_entry(id)?.is_some() {
                self.quarantine(id, "deleted on another device while edited here", now_ms)?;
            }
        }
        self.remove_record(id)?;
        Ok(local.map(|r| r.rtype))
    }

    /// The record was deleted on the server: forget it here too.
    pub fn remove_record(&mut self, id: Uuid) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM records WHERE id = ?1", [id])?;
        tx.execute("DELETE FROM outbox WHERE id = ?1", [id])?;
        tx.execute("DELETE FROM inbox WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// Every record id, live or tombstoned.
    pub fn record_ids(&self) -> Result<Vec<Uuid>, StoreError> {
        let mut stmt = self.conn.prepare("SELECT id FROM records ORDER BY id")?;
        let ids = stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<Uuid>>>()?;
        Ok(ids)
    }

    /// Every record, for re-encrypting or re-stamping the whole vault.
    pub fn all_records(&self) -> Result<Vec<RecordRow>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(&format!("SELECT {RECORD_COLUMNS} FROM records ORDER BY id"))?;
        let rows = stmt
            .query_map([], to_record)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Queues every record (a first upload, or a new account or zone).
    pub fn mark_all_dirty(&mut self, now_ms: i64) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        mark_all_dirty(&tx, now_ms)?;
        tx.commit()?;
        Ok(())
    }

    /// Forgets every server version, so the next push creates records afresh.
    pub fn clear_versions(&mut self) -> Result<(), StoreError> {
        self.conn.execute("UPDATE records SET version = NULL", [])?;
        Ok(())
    }

    /// Removes every record, the outbox and the quarantine (switching this
    /// device to another vault; a snapshot is taken first by the caller).
    /// `meta` pairs are applied in the same transaction: `Some` sets the
    /// key, `None` deletes it.
    pub fn clear_vault_data(&mut self, meta: &[(&str, Option<&[u8]>)]) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute_batch("DELETE FROM records; DELETE FROM outbox; DELETE FROM quarantine;")?;
        apply_meta(&tx, meta)?;
        tx.commit()?;
        Ok(())
    }

    /// Overwrites the given records in place (their stored version and place
    /// in the outbox untouched: nothing is queued or dequeued) and applies
    /// `meta` pairs (`Some` sets, `None` deletes), all in one transaction.
    /// After a key rotation: the same content under new keys.
    pub fn replace_rows_and_meta(
        &mut self,
        rows: &[RecordRow],
        meta: &[(&str, Option<&[u8]>)],
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        for row in rows {
            write_remote(&tx, row)?;
        }
        apply_meta(&tx, meta)?;
        tx.commit()?;
        Ok(())
    }

    /// Adds or replaces a waiting remote record; later arrivals sort last.
    pub fn inbox_put(&mut self, row: &InboxRow) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT OR REPLACE INTO inbox (id, rtype, schema, envelope, version, seq)
             VALUES (?1, ?2, ?3, ?4, ?5, (SELECT COALESCE(MAX(seq), 0) + 1 FROM inbox))",
            params![row.id, row.rtype, row.schema, row.envelope, row.version],
        )?;
        Ok(())
    }

    /// Waiting remote records in arrival order.
    pub fn inbox(&self) -> Result<Vec<InboxRow>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, rtype, schema, envelope, version FROM inbox ORDER BY seq")?;
        let rows = stmt
            .query_map([], |r| {
                Ok(InboxRow {
                    id: r.get(0)?,
                    rtype: r.get(1)?,
                    schema: r.get(2)?,
                    envelope: r.get(3)?,
                    version: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn in_inbox(&self, id: Uuid) -> Result<bool, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT 1 FROM inbox WHERE id = ?1", [id], |_| Ok(()))
            .optional()?
            .is_some())
    }

    pub fn inbox_remove(&mut self, id: Uuid) -> Result<(), StoreError> {
        self.conn.execute("DELETE FROM inbox WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn clear_inbox(&mut self) -> Result<(), StoreError> {
        self.conn.execute("DELETE FROM inbox", [])?;
        Ok(())
    }

    /// Run after a database was restored from a backup (spec 2026-11-01 §7):
    /// a new device id, no server versions, engine state or waiting
    /// records, and a re-stamp of every record on the next unlock. If sync
    /// was on, it starts again with a first fetch.
    pub fn reset_after_restore(&mut self, now_ms: i64) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let phase: Option<Vec<u8>> = tx
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                [keys::PHASE],
                |r| r.get(0),
            )
            .optional()?;
        let bytes = *Uuid::new_v4().as_bytes();
        apply_meta(&tx, &[(META_DEVICE_ID, Some(&bytes[..4]))])?;
        tx.execute("UPDATE records SET version = NULL", [])?;
        tx.execute("DELETE FROM inbox", [])?;
        for key in [
            keys::ENGINE_STATE,
            keys::REMOTE_HEADER,
            keys::REMOTE_HEADER_VERSION,
            keys::HEADER_VERSION,
        ] {
            apply_meta(&tx, &[(key, None)])?;
        }
        apply_meta(&tx, &[(keys::RESTAMP_PENDING, Some(b"1"))])?;
        if phase.is_some_and(|p| p != keys::PHASE_OFF) {
            apply_meta(
                &tx,
                &[
                    (keys::PHASE, Some(keys::PHASE_AWAITING)),
                    (keys::HEADER_DIRTY, Some(b"1")),
                ],
            )?;
        }
        mark_all_dirty(&tx, now_ms)?;
        tx.commit()?;
        Ok(())
    }

    /// Queues `id` again with a new generation.
    pub fn requeue(&mut self, id: Uuid, now_ms: i64) -> Result<u64, StoreError> {
        let tx = self.conn.transaction()?;
        let generation = enqueue(&tx, id, now_ms)?;
        tx.commit()?;
        Ok(generation)
    }

    /// Keeps a remote record that couldn't be read, without touching the local one.
    pub fn quarantine_remote(
        &mut self,
        row: &InboxRow,
        reason: &str,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO quarantine (id, rtype, schema, envelope, deleted, version, reason, at)
             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?7)",
            params![
                row.id,
                row.rtype,
                row.schema,
                row.envelope,
                row.version,
                reason,
                now_ms
            ],
        )?;
        Ok(())
    }

    /// Replaces every record with `rows` and queues them all, in one
    /// transaction (re-encrypting the vault). Clears the outbox; versions
    /// aren't cleared here, the caller passes rows without one.
    /// `meta` pairs are applied in the same transaction: `Some` sets the key,
    /// `None` deletes it.
    pub fn replace_all_records(
        &mut self,
        rows: &[RecordRow],
        now_ms: i64,
        meta: &[(&str, Option<&[u8]>)],
    ) -> Result<(), StoreError> {
        self.replace_records_and_quarantine(rows, &[], now_ms, meta)
    }

    pub(crate) fn replace_records_and_quarantine(
        &mut self,
        rows: &[RecordRow],
        quarantine: &[(Uuid, String)],
        now_ms: i64,
        meta: &[(&str, Option<&[u8]>)],
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        for (id, reason) in quarantine {
            Self::copy_to_quarantine(&tx, *id, reason, now_ms)?;
        }
        tx.execute_batch("DELETE FROM records; DELETE FROM outbox;")?;
        for row in rows {
            tx.execute(
                &format!("INSERT INTO records ({RECORD_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6)"),
                params![
                    row.id,
                    row.rtype,
                    row.schema,
                    row.envelope,
                    row.deleted,
                    row.version
                ],
            )?;
            enqueue(&tx, row.id, now_ms)?;
        }
        apply_meta(&tx, meta)?;
        tx.commit()?;
        Ok(())
    }

    /// Persists a local vault header edit and its optional upload generation atomically.
    pub fn replace_vault_header(
        &mut self,
        header: &[u8],
        upload: HeaderUpload,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        apply_meta(&tx, &[(META_HEADER, Some(header))])?;
        if upload == HeaderUpload::Queue {
            let generation = next_seq(&tx)?;
            apply_meta(
                &tx,
                &[(keys::HEADER_DIRTY, Some(&generation.to_le_bytes()))],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn meta_remove(&mut self, key: &str) -> Result<(), StoreError> {
        self.conn
            .execute("DELETE FROM meta WHERE key = ?1", [key])?;
        Ok(())
    }
}

fn apply_meta(tx: &Transaction<'_>, meta: &[(&str, Option<&[u8]>)]) -> Result<(), StoreError> {
    for (key, value) in meta {
        match value {
            Some(v) => tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, v],
            )?,
            None => tx.execute("DELETE FROM meta WHERE key = ?1", [key])?,
        };
    }
    Ok(())
}

fn clear_if_current(tx: &Transaction<'_>, id: Uuid, sent: u64) -> Result<bool, StoreError> {
    tx.execute(
        "DELETE FROM outbox WHERE id = ?1 AND generation = ?2",
        params![id, sent],
    )?;
    let left: Option<u64> = tx
        .query_row("SELECT generation FROM outbox WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(left.is_some())
}

fn mark_all_dirty(tx: &Transaction<'_>, now_ms: i64) -> Result<(), StoreError> {
    let ids: Vec<Uuid> = {
        let mut stmt = tx.prepare("SELECT id FROM records ORDER BY id")?;
        let ids = stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<Uuid>>>()?;
        ids
    };
    for id in ids {
        enqueue(tx, id, now_ms)?;
    }
    tx.execute("UPDATE outbox SET conflicts = 0, flagged = 0", [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(payload: &[u8]) -> RecordRow {
        RecordRow {
            id: Uuid::new_v4(),
            rtype: "node".into(),
            schema: 2,
            envelope: payload.to_vec(),
            deleted: false,
            version: None,
        }
    }

    fn generation(s: &Store, id: Uuid) -> u64 {
        s.outbox_entry(id).unwrap().unwrap().generation
    }

    #[test]
    fn every_local_edit_takes_a_new_generation() {
        let mut s = Store::open_in_memory().unwrap();
        let a = row(b"a");
        let b = row(b"b");
        s.put_local(&a, 1).unwrap();
        let g1 = generation(&s, a.id);
        s.put_local(&b, 2).unwrap();
        s.put_local(&a, 3).unwrap();
        let g2 = generation(&s, a.id);
        assert!(g2 > g1);
        assert!(g2 > generation(&s, b.id));
        assert_eq!(s.outbox(10).unwrap(), vec![a.id, b.id], "queue order kept");
    }

    #[test]
    fn next_generation_shares_the_outbox_counter() {
        let mut s = Store::open_in_memory().unwrap();
        let a = row(b"a");
        s.put_local(&a, 1).unwrap();
        let g1 = generation(&s, a.id);
        let header = s.next_generation().unwrap();
        assert!(header > g1);
        s.put_local(&a, 2).unwrap();
        assert!(generation(&s, a.id) > header);
    }

    #[test]
    fn an_edit_during_a_push_stays_dirty() {
        let mut s = Store::open_in_memory().unwrap();
        let mut a = row(b"v1");
        s.put_local(&a, 1).unwrap();
        let sent = generation(&s, a.id);
        a.envelope = b"v2".to_vec();
        s.put_local(&a, 2).unwrap(); // edited while the push was in flight
        assert!(s.push_succeeded(a.id, b"tag-1", sent).unwrap());
        assert_eq!(s.outbox(10).unwrap(), vec![a.id]);
        let stored = s.get(a.id).unwrap().unwrap();
        assert_eq!(stored.version.as_deref(), Some(&b"tag-1"[..]));
        let again = generation(&s, a.id);
        assert!(!s.push_succeeded(a.id, b"tag-2", again).unwrap());
        assert!(s.outbox(10).unwrap().is_empty());
    }

    #[test]
    fn put_remote_never_queues_and_keeps_the_version() {
        let mut s = Store::open_in_memory().unwrap();
        let mut a = row(b"remote");
        a.version = Some(b"tag".to_vec());
        s.put_remote(&a).unwrap();
        assert_eq!(s.get(a.id).unwrap(), Some(a));
        assert!(s.outbox(10).unwrap().is_empty());
    }

    #[test]
    fn a_pushed_tombstone_is_removed() {
        let mut s = Store::open_in_memory().unwrap();
        let mut a = row(b"");
        a.deleted = true;
        s.put_local(&a, 1).unwrap();
        assert!(!s.delete_succeeded(a.id).unwrap());
        assert!(s.outbox(10).unwrap().is_empty());
        assert_eq!(s.get(a.id).unwrap(), None);
    }

    #[test]
    fn conflicts_past_the_limit_flag_and_hold_the_record_back() {
        let mut s = Store::open_in_memory().unwrap();
        let a = row(b"a");
        s.put_local(&a, 1).unwrap();
        for _ in 0..MAX_CONFLICTS {
            assert!(!s.note_conflict(a.id).unwrap());
        }
        assert!(s.note_conflict(a.id).unwrap());
        assert!(s.outbox(10).unwrap().is_empty());
        assert_eq!(s.flagged().unwrap(), vec![a.id]);
        s.unflag(a.id).unwrap();
        assert_eq!(s.outbox(10).unwrap(), vec![a.id]);
        assert_eq!(s.outbox_entry(a.id).unwrap().unwrap().conflicts, 0);
        assert!(!s.note_conflict(Uuid::new_v4()).unwrap(), "not queued");
    }

    #[test]
    fn drop_outbox_only_drops_the_generation_it_names() {
        let mut s = Store::open_in_memory().unwrap();
        let a = row(b"a");
        s.put_local(&a, 1).unwrap();
        let g = generation(&s, a.id);
        assert!(!s.drop_outbox(a.id, g + 1).unwrap());
        assert!(s.drop_outbox(a.id, g).unwrap());
        assert!(s.outbox(10).unwrap().is_empty());
    }

    #[test]
    fn inbox_keeps_the_latest_copy_in_arrival_order() {
        let mut s = Store::open_in_memory().unwrap();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let entry = |id, env: &[u8]| InboxRow {
            id,
            rtype: "node".into(),
            schema: 2,
            envelope: env.to_vec(),
            version: b"v".to_vec(),
        };
        s.inbox_put(&entry(a, b"a1")).unwrap();
        s.inbox_put(&entry(b, b"b1")).unwrap();
        s.inbox_put(&entry(a, b"a2")).unwrap();
        let rows = s.inbox().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].id, rows[1].id), (b, a));
        assert_eq!(rows[1].envelope, b"a2");
        assert!(s.in_inbox(a).unwrap());
        s.inbox_remove(a).unwrap();
        assert!(!s.in_inbox(a).unwrap());
        s.clear_inbox().unwrap();
        assert!(s.inbox().unwrap().is_empty());
    }

    #[test]
    fn mark_all_dirty_and_clear_versions() {
        let mut s = Store::open_in_memory().unwrap();
        let mut a = row(b"a");
        a.version = Some(b"t".to_vec());
        s.put_remote(&a).unwrap();
        s.mark_all_dirty(5).unwrap();
        assert_eq!(s.outbox(10).unwrap(), vec![a.id]);
        s.clear_versions().unwrap();
        assert_eq!(s.get(a.id).unwrap().unwrap().version, None);
        s.remove_record(a.id).unwrap();
        assert_eq!(s.get(a.id).unwrap(), None);
        assert!(s.outbox(10).unwrap().is_empty());
    }

    #[test]
    fn a_restore_forgets_sync_state_and_asks_for_a_restamp() {
        let mut s = Store::open_in_memory().unwrap();
        let mut a = row(b"a");
        a.version = Some(b"t".to_vec());
        s.put_remote(&a).unwrap();
        s.meta_set(keys::PHASE, b"active").unwrap();
        s.meta_set(keys::ENGINE_STATE, b"state").unwrap();
        s.meta_set("device_id", &7u32.to_le_bytes()).unwrap();
        s.inbox_put(&InboxRow {
            id: Uuid::new_v4(),
            rtype: "node".into(),
            schema: 2,
            envelope: vec![1],
            version: vec![2],
        })
        .unwrap();
        s.reset_after_restore(9).unwrap();
        assert_eq!(s.get(a.id).unwrap().unwrap().version, None);
        assert_eq!(s.outbox(10).unwrap(), vec![a.id]);
        assert!(s.inbox().unwrap().is_empty());
        assert_eq!(s.meta_get(keys::ENGINE_STATE).unwrap(), None);
        assert_eq!(
            s.meta_get(keys::PHASE).unwrap().as_deref(),
            Some(keys::PHASE_AWAITING)
        );
        assert!(s.meta_get(keys::RESTAMP_PENDING).unwrap().is_some());
        assert_ne!(
            s.meta_get("device_id").unwrap(),
            Some(7u32.to_le_bytes().to_vec())
        );
    }

    #[test]
    fn a_restore_leaves_sync_off_when_it_was_off() {
        let mut s = Store::open_in_memory().unwrap();
        s.reset_after_restore(1).unwrap();
        assert_eq!(s.meta_get(keys::PHASE).unwrap(), None);
        assert_eq!(s.meta_get(keys::HEADER_DIRTY).unwrap(), None);
    }

    #[test]
    fn migration_two_keeps_v1_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.sqlite");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(crate::store::MIGRATIONS[0]).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
            conn.execute(
                "INSERT INTO records (id, rtype, schema, envelope, deleted, remote_version)
                 VALUES (?1, 'node', 1, x'01', 0, 'old-tag')",
                [Uuid::nil()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO outbox (id, queued_at) VALUES (?1, 7)",
                [Uuid::nil()],
            )
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        let r = s.get(Uuid::nil()).unwrap().unwrap();
        assert_eq!(r.envelope, vec![1]);
        assert_eq!(r.version.as_deref(), Some(&b"old-tag"[..]));
        assert_eq!(s.outbox(10).unwrap(), vec![Uuid::nil()]);
        assert_eq!(s.outbox_entry(Uuid::nil()).unwrap().unwrap().generation, 0);
    }
}

use std::io::Write;
use std::path::Path;

use rusqlite::{params, OptionalExtension, Row};
use uuid::Uuid;

use crate::{Store, StoreError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordRow {
    pub id: Uuid,
    pub rtype: String,
    pub schema: u32,
    pub envelope: Vec<u8>,
    /// Hard-deleted (purged) record kept as a tombstone for sync.
    pub deleted: bool,
    /// Backend version of the last push or pull: opaque bytes (CloudKit's
    /// archived system fields, a server's etag).
    pub version: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantinedRow {
    pub qid: i64,
    pub id: Uuid,
    pub rtype: String,
    pub schema: u32,
    pub envelope: Vec<u8>,
    pub deleted: bool,
    pub version: Option<Vec<u8>>,
    pub reason: String,
    pub at_ms: i64,
}

pub(crate) const RECORD_COLUMNS: &str = "id, rtype, schema, envelope, deleted, version";

pub(crate) fn to_record(r: &Row<'_>) -> rusqlite::Result<RecordRow> {
    Ok(RecordRow {
        id: r.get(0)?,
        rtype: r.get(1)?,
        schema: r.get(2)?,
        envelope: r.get(3)?,
        deleted: r.get(4)?,
        version: r.get(5)?,
    })
}

impl Store {
    /// Local edit: write the record and queue it for sync with the next
    /// generation, atomically. Keeps the stored version.
    pub fn put_local(&mut self, row: &RecordRow, now_ms: i64) -> Result<(), StoreError> {
        self.put_local_all(std::slice::from_ref(row), now_ms)
    }

    /// `put_local` for several records in one transaction: all are written
    /// and queued, or none is.
    pub fn put_local_all(&mut self, rows: &[RecordRow], now_ms: i64) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        for row in rows {
            Self::put_local_in(&tx, row, now_ms)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn put_local_in(
        tx: &rusqlite::Transaction<'_>,
        row: &RecordRow,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        tx.execute(
            "INSERT INTO records (id, rtype, schema, envelope, deleted, version)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
                 rtype = excluded.rtype,
                 schema = excluded.schema,
                 envelope = excluded.envelope,
                 deleted = excluded.deleted",
            params![
                row.id,
                row.rtype,
                row.schema,
                row.envelope,
                row.deleted,
                row.version
            ],
        )?;
        crate::sync::enqueue(tx, row.id, now_ms)?;
        Ok(())
    }

    pub fn get(&self, id: Uuid) -> Result<Option<RecordRow>, StoreError> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {RECORD_COLUMNS} FROM records WHERE id = ?1"),
                [id],
                to_record,
            )
            .optional()?)
    }

    pub fn list_by_type(&self, rtype: &str) -> Result<Vec<RecordRow>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {RECORD_COLUMNS} FROM records WHERE rtype = ?1 ORDER BY id"
        ))?;
        let rows = stmt
            .query_map([rtype], to_record)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Queued ids, oldest first. Flagged records are left out.
    pub fn outbox(&self, limit: u32) -> Result<Vec<Uuid>, StoreError> {
        self.outbox_page(limit, 0)
    }

    /// A page of queued IDs, in stable queue order while the caller holds its lock.
    pub fn outbox_page(&self, limit: u32, offset: u64) -> Result<Vec<Uuid>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id FROM outbox WHERE flagged = 0 ORDER BY queued_at, id LIMIT ?1 OFFSET ?2",
        )?;
        let ids = stmt
            .query_map(rusqlite::params![limit, offset], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<Uuid>>>()?;
        Ok(ids)
    }

    /// Moves an unreadable record aside. Never deletes the data.
    pub fn quarantine(&mut self, id: Uuid, reason: &str, now_ms: i64) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        Self::copy_to_quarantine(&tx, id, reason, now_ms)?;
        tx.execute("DELETE FROM records WHERE id = ?1", [id])?;
        tx.execute("DELETE FROM outbox WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn copy_to_quarantine(
        tx: &rusqlite::Transaction<'_>,
        id: Uuid,
        reason: &str,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        tx.execute(
            "INSERT INTO quarantine (id, rtype, schema, envelope, deleted, version, reason, at)
             SELECT id, rtype, schema, envelope, deleted, version, ?2, ?3
             FROM records WHERE id = ?1",
            params![id, reason, now_ms],
        )?;
        Ok(())
    }

    /// Moves a quarantine entry back into `records`. Does not touch the outbox.
    pub fn unquarantine(&mut self, qid: i64) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO records (id, rtype, schema, envelope, deleted, version)
             SELECT id, rtype, schema, envelope, deleted, version
             FROM quarantine WHERE qid = ?1",
            [qid],
        )?;
        tx.execute("DELETE FROM quarantine WHERE qid = ?1", [qid])?;
        tx.commit()?;
        Ok(())
    }

    pub fn quarantined(&self) -> Result<Vec<QuarantinedRow>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT qid, id, rtype, schema, envelope, deleted, version, reason, at FROM quarantine ORDER BY at, qid")?;
        let rows = stmt
            .query_map([], |r| {
                Ok(QuarantinedRow {
                    qid: r.get(0)?,
                    id: r.get(1)?,
                    rtype: r.get(2)?,
                    schema: r.get(3)?,
                    envelope: r.get(4)?,
                    deleted: r.get(5)?,
                    version: r.get(6)?,
                    reason: r.get(7)?,
                    at_ms: r.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Whether any row could hold a vault's data: a record, a quarantined
    /// record, or a sync outbox or inbox entry.
    pub fn holds_rows(&self) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM records) OR EXISTS (SELECT 1 FROM quarantine)
                 OR EXISTS (SELECT 1 FROM outbox) OR EXISTS (SELECT 1 FROM inbox)",
            [],
            |r| r.get(0),
        )?)
    }

    pub fn quarantine_count(&self) -> Result<u32, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM quarantine", [], |r| r.get(0))?)
    }

    /// Writes every quarantined entry as one JSON object per line. Envelopes stay encrypted.
    pub fn export_quarantine(&self, path: &Path) -> Result<usize, StoreError> {
        let rows = self.quarantined()?;
        let mut options = std::fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let file = options
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.set_len(0)?;
        let mut out = std::io::BufWriter::new(file);
        for q in &rows {
            let line = serde_json::json!({
                "qid": q.qid,
                "id": q.id.to_string(),
                "rtype": q.rtype,
                "schema": q.schema,
                "deleted": q.deleted,
                "version_b64": q.version.as_ref().map(|v| data_encoding::BASE64.encode(v)),
                "reason": q.reason,
                "at_ms": q.at_ms,
                "envelope_b64": data_encoding::BASE64.encode(&q.envelope),
            });
            writeln!(out, "{line}")?;
        }
        out.flush()?;
        Ok(rows.len())
    }

    pub fn meta_get(&self, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn meta_set(&mut self, key: &str, value: &[u8]) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_rows_sees_records_and_the_outbox() {
        let mut s = Store::open_in_memory().unwrap();
        assert!(!s.holds_rows().unwrap());
        let a = row("node", b"sealed-bytes");
        s.put_local(&a, 1).unwrap();
        assert!(s.holds_rows().unwrap());
        let s = Store::open_in_memory().unwrap();
        s.conn
            .execute("INSERT INTO outbox (id, queued_at) VALUES (x'01', 7)", [])
            .unwrap();
        assert!(s.holds_rows().unwrap());
    }

    #[test]
    fn export_quarantine_writes_encrypted_json_lines() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open_in_memory().unwrap();
        let a = row("node", b"sealed-bytes");
        s.put_local(&a, 1).unwrap();
        s.quarantine(a.id, "decrypt: bad", 5).unwrap();
        assert_eq!(s.quarantine_count().unwrap(), 1);

        let path = dir.path().join("quarantine.jsonl");
        assert_eq!(s.export_quarantine(&path).unwrap(), 1);
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 1);
        let v: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(v["id"], a.id.to_string());
        assert_eq!(v["reason"], "decrypt: bad");
        let env = data_encoding::BASE64
            .decode(v["envelope_b64"].as_str().unwrap().as_bytes())
            .unwrap();
        assert_eq!(env, b"sealed-bytes");
    }

    fn row(rtype: &str, payload: &[u8]) -> RecordRow {
        RecordRow {
            id: Uuid::new_v4(),
            rtype: rtype.into(),
            schema: 1,
            envelope: payload.to_vec(),
            deleted: false,
            version: None,
        }
    }

    #[test]
    fn outbox_dedupes_and_keeps_first_queue_time() {
        let mut s = Store::open_in_memory().unwrap();
        let a = row("node", b"a");
        let b = row("node", b"b");
        s.put_local(&a, 10).unwrap();
        s.put_local(&b, 20).unwrap();
        s.put_local(&a, 30).unwrap(); // edit again: still ahead of b
        assert_eq!(s.outbox(10).unwrap(), vec![a.id, b.id]);
        assert_eq!(s.outbox(1).unwrap(), vec![a.id]);
    }

    #[test]
    fn a_push_clears_the_outbox_and_local_edits_keep_the_version() {
        let mut s = Store::open_in_memory().unwrap();
        let mut a = row("node", b"a");
        s.put_local(&a, 1).unwrap();
        let generation = s.outbox_entry(a.id).unwrap().unwrap().generation;
        assert!(!s.push_succeeded(a.id, b"ck-tag-1", generation).unwrap());
        assert!(s.outbox(10).unwrap().is_empty());
        a.envelope = b"a2".to_vec();
        s.put_local(&a, 2).unwrap();
        let stored = s.get(a.id).unwrap().unwrap();
        assert_eq!(stored.envelope, b"a2");
        assert_eq!(stored.version.as_deref(), Some(&b"ck-tag-1"[..]));
        assert_eq!(s.outbox(10).unwrap(), vec![a.id]);
    }

    #[test]
    fn quarantine_moves_row_without_losing_it() {
        let mut s = Store::open_in_memory().unwrap();
        let a = row("node", b"garbage");
        s.put_local(&a, 1).unwrap();
        s.push_succeeded(a.id, b"ck-9", 1).unwrap();
        s.quarantine(a.id, "decryption failed", 5).unwrap();
        assert_eq!(s.get(a.id).unwrap(), None);
        assert!(s.outbox(10).unwrap().is_empty());
        let q = s.quarantined().unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].id, a.id);
        assert_eq!(q[0].envelope, b"garbage");
        assert_eq!(q[0].reason, "decryption failed");
        assert_eq!(q[0].at_ms, 5);
        assert_eq!(q[0].schema, 1);
        assert!(!q[0].deleted);
        assert_eq!(q[0].version.as_deref(), Some(&b"ck-9"[..]));
    }

    #[test]
    fn quarantining_same_id_twice_keeps_both_copies() {
        let mut s = Store::open_in_memory().unwrap();
        let mut a = row("node", b"v1");
        s.put_local(&a, 1).unwrap();
        s.quarantine(a.id, "bad", 2).unwrap();
        a.envelope = b"v2".to_vec();
        s.put_local(&a, 3).unwrap();
        s.quarantine(a.id, "bad again", 4).unwrap();
        let q = s.quarantined().unwrap();
        assert_eq!(q.len(), 2);
        assert!(q.iter().all(|r| r.id == a.id));
        assert_eq!(q[0].envelope, b"v1");
        assert_eq!(q[1].envelope, b"v2");
    }

    #[test]
    fn unquarantine_restores_row() {
        let mut s = Store::open_in_memory().unwrap();
        let a = row("node", b"payload");
        s.put_local(&a, 1).unwrap();
        s.push_succeeded(a.id, b"ck-3", 1).unwrap();
        s.quarantine(a.id, "decrypt: wrong key", 2).unwrap();
        let qid = s.quarantined().unwrap()[0].qid;
        s.unquarantine(qid).unwrap();
        let restored = s.get(a.id).unwrap().unwrap();
        assert_eq!(restored.envelope, b"payload");
        assert_eq!(restored.version.as_deref(), Some(&b"ck-3"[..]));
        assert!(s.quarantined().unwrap().is_empty());
        assert!(s.outbox(10).unwrap().is_empty());
    }

    #[test]
    fn meta_roundtrip() {
        let mut s = Store::open_in_memory().unwrap();
        assert_eq!(s.meta_get("vault_header").unwrap(), None);
        s.meta_set("vault_header", b"v1").unwrap();
        s.meta_set("vault_header", b"v2").unwrap();
        assert_eq!(s.meta_get("vault_header").unwrap(), Some(b"v2".to_vec()));
    }
}

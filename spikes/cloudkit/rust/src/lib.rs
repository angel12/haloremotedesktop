//! Throwaway spike: a passive sync store driven by CKSyncEngine from Swift.
//!
//! Records are `{ id, fields: name -> (value, hlc) }`. The wire payload is JSON
//! (standing in for the encrypted envelope). Merge keeps the newest value per
//! field, ordered by a hybrid logical clock. State is persisted as one JSON file
//! so a cold start can restore records, outbox and the CKSyncEngine state blob.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum SyncError {
    #[error("io: {msg}")]
    Io { msg: String },
    #[error("bad payload: {msg}")]
    BadPayload { msg: String },
}

/// Hybrid logical clock. Ordered by (wall_ms, counter, node).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, uniffi::Record)]
pub struct Hlc {
    pub wall_ms: u64,
    pub counter: u32,
    pub node: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FieldVal {
    v: String,
    hlc: Hlc,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Payload {
    fields: BTreeMap<String, FieldVal>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Rec {
    fields: BTreeMap<String, FieldVal>,
    /// Opaque server version: the CKRecord's archived system fields.
    version: Option<Vec<u8>>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    records: BTreeMap<String, Rec>,
    outbox: BTreeSet<String>,
    clock: Option<Hlc>,
    engine_state: Option<Vec<u8>>,
}

/// What Swift sends to CloudKit.
#[derive(Debug, Clone, uniffi::Record)]
pub struct OutgoingRecord {
    pub id: String,
    /// Archived CKRecord system fields from the last server copy, if any.
    pub version: Option<Vec<u8>>,
    pub payload: Vec<u8>,
}

/// What Swift received from CloudKit.
#[derive(Debug, Clone, uniffi::Record)]
pub struct RemoteRecord {
    pub id: String,
    pub version: Vec<u8>,
    pub payload: Vec<u8>,
    pub deleted: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ApplyReport {
    pub applied: u32,
    /// Records whose merged result differs from the server copy and so were
    /// (re)queued for upload.
    pub requeued: Vec<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FieldView {
    pub name: String,
    pub value: String,
    pub hlc: Hlc,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct RecordView {
    pub id: String,
    pub fields: Vec<FieldView>,
    pub dirty: bool,
    pub has_version: bool,
}

/// Implemented in Swift. Rust never calls it while holding its lock, so the
/// Swift side may call straight back into the store.
#[uniffi::export(with_foreign)]
pub trait SyncListener: Send + Sync {
    /// Local edits put these ids in the outbox; the driver should tell
    /// CKSyncEngine they have pending saves.
    fn outbox_changed(&self, ids: Vec<String>);
    /// Record contents changed (local or remote); refresh UI.
    fn records_changed(&self);
}

#[derive(uniffi::Object)]
pub struct SyncStore {
    path: PathBuf,
    node: String,
    state: Mutex<State>,
    listener: Mutex<Option<Arc<dyn SyncListener>>>,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn merge_fields(into: &mut BTreeMap<String, FieldVal>, other: &BTreeMap<String, FieldVal>) {
    for (k, theirs) in other {
        match into.get(k) {
            Some(ours) if ours.hlc >= theirs.hlc => {}
            _ => {
                into.insert(k.clone(), theirs.clone());
            }
        }
    }
}

fn decode(bytes: &[u8]) -> Result<Payload, SyncError> {
    serde_json::from_slice(bytes).map_err(|e| SyncError::BadPayload { msg: e.to_string() })
}

fn encode(fields: &BTreeMap<String, FieldVal>) -> Vec<u8> {
    serde_json::to_vec(&Payload { fields: fields.clone() }).unwrap()
}

impl State {
    fn tick(&mut self, node: &str) -> Hlc {
        let now = now_ms();
        let next = match &self.clock {
            Some(c) if c.wall_ms >= now => Hlc { wall_ms: c.wall_ms, counter: c.counter + 1, node: node.into() },
            _ => Hlc { wall_ms: now, counter: 0, node: node.into() },
        };
        self.clock = Some(next.clone());
        next
    }

    fn observe(&mut self, node: &str, fields: &BTreeMap<String, FieldVal>) {
        for f in fields.values() {
            let newer = match &self.clock {
                Some(c) => (f.hlc.wall_ms, f.hlc.counter) > (c.wall_ms, c.counter),
                None => true,
            };
            if newer {
                self.clock = Some(Hlc { wall_ms: f.hlc.wall_ms, counter: f.hlc.counter, node: node.into() });
            }
        }
    }

    /// Merge a server copy into local state. Returns true if the merged
    /// result differs from the server and must be pushed.
    fn merge_server(&mut self, node: &str, r: &RemoteRecord) -> Result<bool, SyncError> {
        let server = decode(&r.payload)?;
        self.observe(node, &server.fields);
        let rec = self.records.entry(r.id.clone()).or_default();
        merge_fields(&mut rec.fields, &server.fields);
        rec.version = Some(r.version.clone());
        let differs = rec.fields != server.fields;
        if differs {
            self.outbox.insert(r.id.clone());
        } else {
            self.outbox.remove(&r.id);
        }
        Ok(differs)
    }
}

impl SyncStore {
    fn save(&self, st: &State) -> Result<(), SyncError> {
        let tmp = self.path.with_extension("tmp");
        let bytes = serde_json::to_vec(st).unwrap();
        std::fs::write(&tmp, bytes).map_err(|e| SyncError::Io { msg: e.to_string() })?;
        std::fs::rename(&tmp, &self.path).map_err(|e| SyncError::Io { msg: e.to_string() })
    }

    fn listener(&self) -> Option<Arc<dyn SyncListener>> {
        self.listener.lock().unwrap().clone()
    }
}

#[uniffi::export]
impl SyncStore {
    /// Opens (or creates) the store file. `node` identifies this device in HLCs.
    #[uniffi::constructor]
    pub fn open(path: String, node: String) -> Result<Arc<Self>, SyncError> {
        let path = PathBuf::from(path);
        let state = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| SyncError::Io { msg: e.to_string() })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(e) => return Err(SyncError::Io { msg: e.to_string() }),
        };
        Ok(Arc::new(Self { path, node, state: Mutex::new(state), listener: Mutex::new(None) }))
    }

    pub fn set_listener(&self, listener: Option<Arc<dyn SyncListener>>) {
        *self.listener.lock().unwrap() = listener;
    }

    // ---- UI-facing ----

    pub fn local_edit(&self, id: String, field: String, value: String) -> Result<(), SyncError> {
        {
            let mut st = self.state.lock().unwrap();
            let hlc = st.tick(&self.node);
            st.records.entry(id.clone()).or_default().fields.insert(field, FieldVal { v: value, hlc });
            st.outbox.insert(id.clone());
            self.save(&st)?;
        }
        // Lock released before calling out to Swift.
        if let Some(l) = self.listener() {
            l.outbox_changed(vec![id]);
            l.records_changed();
        }
        Ok(())
    }

    pub fn records(&self) -> Vec<RecordView> {
        let st = self.state.lock().unwrap();
        st.records
            .iter()
            .map(|(id, r)| RecordView {
                id: id.clone(),
                fields: r
                    .fields
                    .iter()
                    .map(|(k, f)| FieldView { name: k.clone(), value: f.v.clone(), hlc: f.hlc.clone() })
                    .collect(),
                dirty: st.outbox.contains(id),
                has_version: r.version.is_some(),
            })
            .collect()
    }

    // ---- driver-facing (the core-sync interface under test) ----

    /// Ids in the outbox, up to `limit`. The driver registers these with
    /// CKSyncEngine; the payload is fetched lazily by `outgoing(id)`.
    pub fn pending_changes(&self, limit: u32) -> Vec<String> {
        let st = self.state.lock().unwrap();
        st.outbox.iter().take(limit as usize).cloned().collect()
    }

    /// The current payload for one pending id (called from CKSyncEngine's
    /// batch record provider). None if it is no longer pending.
    pub fn outgoing(&self, id: String) -> Option<OutgoingRecord> {
        let st = self.state.lock().unwrap();
        if !st.outbox.contains(&id) {
            return None;
        }
        st.records.get(&id).map(|r| OutgoingRecord { id, version: r.version.clone(), payload: encode(&r.fields) })
    }

    pub fn apply_remote(&self, records: Vec<RemoteRecord>) -> Result<ApplyReport, SyncError> {
        let mut requeued = Vec::new();
        let applied = records.len() as u32;
        {
            let mut st = self.state.lock().unwrap();
            for r in &records {
                if r.deleted {
                    st.records.remove(&r.id);
                    st.outbox.remove(&r.id);
                } else if st.merge_server(&self.node, r)? {
                    requeued.push(r.id.clone());
                }
            }
            self.save(&st)?;
        }
        if let Some(l) = self.listener() {
            if !requeued.is_empty() {
                l.outbox_changed(requeued.clone());
            }
            l.records_changed();
        }
        Ok(ApplyReport { applied, requeued })
    }

    /// A save succeeded. `sent_payload` is what was actually uploaded; if the
    /// record changed locally since, it stays in the outbox. Returns true when
    /// it is still dirty (driver must re-queue it).
    pub fn push_succeeded(&self, id: String, version: Vec<u8>, sent_payload: Vec<u8>) -> Result<bool, SyncError> {
        let mut st = self.state.lock().unwrap();
        let sent = decode(&sent_payload)?;
        let Some(rec) = st.records.get_mut(&id) else { return Ok(false) };
        rec.version = Some(version);
        let still_dirty = rec.fields != sent.fields;
        if !still_dirty {
            st.outbox.remove(&id);
        }
        self.save(&st)?;
        Ok(still_dirty)
    }

    /// serverRecordChanged: merge the server copy, adopt its version, and
    /// return the merged record to upload.
    pub fn resolve_conflict(&self, id: String, server: RemoteRecord) -> Result<OutgoingRecord, SyncError> {
        let out = {
            let mut st = self.state.lock().unwrap();
            st.merge_server(&self.node, &server)?;
            // Even if equal to the server we return it; driver decides.
            st.outbox.insert(id.clone());
            let r = &st.records[&id];
            let out = OutgoingRecord { id: id.clone(), version: r.version.clone(), payload: encode(&r.fields) };
            self.save(&st)?;
            out
        };
        if let Some(l) = self.listener() {
            l.records_changed();
        }
        Ok(out)
    }

    pub fn save_engine_state(&self, bytes: Vec<u8>) -> Result<(), SyncError> {
        let mut st = self.state.lock().unwrap();
        st.engine_state = Some(bytes);
        self.save(&st)
    }

    pub fn load_engine_state(&self) -> Option<Vec<u8>> {
        self.state.lock().unwrap().engine_state.clone()
    }

    /// Forget all server state (account switch / zone deleted).
    pub fn reset_sync_state(&self) -> Result<(), SyncError> {
        let mut st = self.state.lock().unwrap();
        st.engine_state = None;
        let ids: Vec<String> = st.records.keys().cloned().collect();
        for (_, r) in st.records.iter_mut() {
            r.version = None;
        }
        st.outbox.extend(ids);
        self.save(&st)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(dir: &tempfile::TempDir, node: &str) -> Arc<SyncStore> {
        SyncStore::open(dir.path().join(format!("{node}.json")).to_string_lossy().into(), node.into()).unwrap()
    }

    fn as_remote(o: &OutgoingRecord, ver: &[u8]) -> RemoteRecord {
        RemoteRecord { id: o.id.clone(), version: ver.to_vec(), payload: o.payload.clone(), deleted: false }
    }

    fn val(s: &SyncStore, id: &str, f: &str) -> String {
        s.records().into_iter().find(|r| r.id == id).unwrap().fields.into_iter().find(|x| x.name == f).unwrap().value
    }

    #[test]
    fn conflict_round_trip_converges() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (store(&d, "mac"), store(&d, "phone"));
        // Seed: A creates, "server" accepts, B fetches.
        a.local_edit("r1".into(), "name".into(), "host".into()).unwrap();
        a.local_edit("r1".into(), "port".into(), "22".into()).unwrap();
        let o = a.outgoing("r1".into()).unwrap();
        assert!(!a.push_succeeded("r1".into(), b"v1".to_vec(), o.payload.clone()).unwrap());
        b.apply_remote(vec![as_remote(&o, b"v1")]).unwrap();
        assert!(b.pending_changes(10).is_empty());

        // Offline edits: different fields, then same field (B later).
        a.local_edit("r1".into(), "name".into(), "host-a".into()).unwrap();
        b.local_edit("r1".into(), "port".into(), "2222".into()).unwrap();
        a.local_edit("r1".into(), "user".into(), "alice".into()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        b.local_edit("r1".into(), "user".into(), "bob".into()).unwrap();

        // A pushes first and wins v2.
        let oa = a.outgoing("r1".into()).unwrap();
        a.push_succeeded("r1".into(), b"v2".to_vec(), oa.payload.clone()).unwrap();
        // B's push conflicts against v2.
        let merged = b.resolve_conflict("r1".into(), as_remote(&oa, b"v2")).unwrap();
        assert_eq!(merged.version.as_deref(), Some(&b"v2"[..]));
        b.push_succeeded("r1".into(), b"v3".to_vec(), merged.payload.clone()).unwrap();
        // A fetches v3.
        a.apply_remote(vec![as_remote(&merged, b"v3")]).unwrap();

        for s in [&a, &b] {
            assert_eq!(val(s, "r1", "name"), "host-a");
            assert_eq!(val(s, "r1", "port"), "2222");
            assert_eq!(val(s, "r1", "user"), "bob");
            assert!(s.pending_changes(10).is_empty());
        }
    }

    #[test]
    fn edit_during_push_stays_dirty() {
        let d = tempfile::tempdir().unwrap();
        let a = store(&d, "mac");
        a.local_edit("r1".into(), "x".into(), "1".into()).unwrap();
        let o = a.outgoing("r1".into()).unwrap();
        a.local_edit("r1".into(), "x".into(), "2".into()).unwrap();
        assert!(a.push_succeeded("r1".into(), b"v1".to_vec(), o.payload).unwrap());
        assert_eq!(a.pending_changes(10), vec!["r1".to_string()]);
    }

    #[test]
    fn state_survives_reopen() {
        let d = tempfile::tempdir().unwrap();
        let a = store(&d, "mac");
        a.local_edit("r1".into(), "x".into(), "1".into()).unwrap();
        a.save_engine_state(vec![1, 2, 3]).unwrap();
        drop(a);
        let a = store(&d, "mac");
        assert_eq!(a.load_engine_state(), Some(vec![1, 2, 3]));
        assert_eq!(a.pending_changes(10), vec!["r1".to_string()]);
    }
}

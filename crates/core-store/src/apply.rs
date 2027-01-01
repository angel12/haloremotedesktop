//! Merging remote records into the vault, and the whole-vault steps sync
//! needs: breaking parent loops, collapsing duplicate trust records, the
//! 30-day Trash purge, and re-stamping or re-encrypting every record
//! (spec 2026-11-01 §2, §4, §5, §7).

use std::collections::{BTreeMap, BTreeSet};

use halo_core_model::{InsecureAck, KnownHost, PinnedCert, SCHEMA_VERSION};
use halo_core_sync::{cycle_breaks, merge, stamp};
use halo_core_vault::{VaultError, VaultKey};
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::repository::quarantine_reason;
use crate::sync::MergeOutbox;
use crate::{
    rules_for, InboxRow, RecordRow, RepoError, Repository, RTYPE_DELETED_MARKER,
    RTYPE_INSECURE_ACK, RTYPE_KNOWN_HOST, RTYPE_NODE, RTYPE_PINNED_CERT,
};

/// Trashed nodes are deleted for good after this many days (spec §3).
pub const TRASH_DAYS: i64 = 30;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// What merging one remote record did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Merged {
    /// The local copy already matched; nothing changed here.
    Unchanged,
    /// Keep the incoming version in the inbox until a compatible build can merge it.
    Deferred,
    /// The local copy changed and now equals the server's.
    Changed,
    /// The merge differs from the server's copy: stored, and queued to push.
    Requeued,
    /// The remote copy couldn't be read; it was quarantined, the local copy kept.
    Quarantined,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DrainReport {
    /// Records whose local copy changed.
    pub changed: Vec<Uuid>,
    /// Records queued to push (merges that differ from the server, broken
    /// loops, removed duplicates).
    pub queued: Vec<Uuid>,
    pub quarantined: usize,
    /// Record types that changed, so callers know what to reload.
    pub types: BTreeSet<String>,
}

impl Repository {
    /// Merges one remote record with the local copy (spec §4 "Applying
    /// remote records"). Keep the server's change tag for the next push
    /// unless the local row needs a newer app to merge it.
    pub fn merge_remote(&mut self, remote: &InboxRow, now_ms: i64) -> Result<Merged, RepoError> {
        let local = self.store().get(remote.id)?;

        if local
            .as_ref()
            .is_some_and(|l| l.version.as_deref() == Some(&remote.version[..]))
        {
            // The copy we already hold (often our own save coming back in a
            // fetch): nothing to merge; any local edit stays queued.
            return Ok(Merged::Unchanged);
        }
        let remote_row = RecordRow {
            id: remote.id,
            rtype: remote.rtype.clone(),
            schema: remote.schema,
            envelope: remote.envelope.clone(),
            deleted: false,
            version: Some(remote.version.clone()),
        };
        let dirty = self.store().outbox_entry(remote.id)?;
        if remote.schema > SCHEMA_VERSION {
            // Written by a newer app: keep it untouched (read-only here).
            // An unpushed local edit is set aside first, never overwritten.
            if local.is_some() && dirty.is_some() {
                self.store_mut().put_merged(
                    &remote_row,
                    MergeOutbox::Quarantine("superseded by a newer version of Halo"),
                    now_ms,
                )?;
            } else {
                self.store_mut().put_remote(&remote_row)?;
            }
            return Ok(Merged::Changed);
        }
        // A downgraded client cannot merge future fields. Keep the original
        // change tag too, so a queued edit cannot blindly overwrite the server.
        if local
            .as_ref()
            .is_some_and(|row| !row.deleted && row.schema > SCHEMA_VERSION)
        {
            return Ok(Merged::Deferred);
        }
        let theirs = match self.payload(&remote_row) {
            Ok(p) => p,
            Err(RepoError::Vault(VaultError::CredentialKeyUnavailable(_))) => {
                // Sealed under a key this device lacks: keep it untouched, as
                // for a newer schema, rather than quarantining it.
                if local.is_some() && dirty.is_some() {
                    self.store_mut().put_merged(
                        &remote_row,
                        MergeOutbox::Quarantine("superseded by a copy this device can't open yet"),
                        now_ms,
                    )?;
                } else {
                    self.store_mut().put_remote(&remote_row)?;
                }
                return Ok(Merged::Changed);
            }
            Err(e) => {
                let reason = quarantine_reason(&e);
                self.store_mut()
                    .quarantine_remote(remote, &reason, now_ms)?;
                return Ok(Merged::Quarantined);
            }
        };
        self.observe(&theirs)?;

        let local = match local {
            None => {
                self.store_mut().put_remote(&remote_row)?;
                return Ok(Merged::Changed);
            }
            Some(row) if row.deleted => {
                // Our delete is waiting to go out: it wins. Carry the
                // server's version so the delete matches its change tag.
                self.store_mut()
                    .set_version(remote.id, Some(&remote.version))?;
                return Ok(Merged::Unchanged);
            }
            Some(row) => row,
        };
        let ours = match self.payload(&local) {
            Ok(p) => p,
            Err(e) => {
                let reason = quarantine_reason(&e);
                self.store_mut().put_merged(
                    &remote_row,
                    MergeOutbox::Quarantine(&reason),
                    now_ms,
                )?;
                return Ok(Merged::Changed);
            }
        };
        let Some(entry) = dirty else {
            // Nothing of ours is waiting to upload, so the server's copy
            // already holds everything this device pushed: it wins whole.
            // Merging here could bring back fields the server's history
            // dropped (the merge isn't associative across delete-vs-edit).
            self.store_mut().put_remote(&remote_row)?;
            return Ok(if ours == theirs {
                Merged::Unchanged
            } else {
                Merged::Changed
            });
        };
        let merged = merge(rules_for(&remote.rtype), &ours, &theirs);
        if merged == theirs {
            self.store_mut().put_merged(
                &remote_row,
                MergeOutbox::Clear(entry.generation),
                now_ms,
            )?;
            return Ok(if ours == theirs {
                Merged::Unchanged
            } else {
                Merged::Changed
            });
        }
        let mut row = self.seal_merged(&remote_row, &merged)?;
        row.version = remote_row.version;
        self.store_mut()
            .put_merged(&row, MergeOutbox::Renew, now_ms)?;
        Ok(Merged::Requeued)
    }

    /// Merges every waiting remote record except vault headers (the caller
    /// handles those first), then breaks loops and collapses duplicate
    /// trust records.
    pub fn drain_inbox(&mut self, now_ms: i64) -> Result<DrainReport, RepoError> {
        const PENDING_REPORT: &str = "sync_pending_drain_report";
        let pending = self.store().meta_get(PENDING_REPORT)?;
        let recovering = pending.is_some();
        let mut report: DrainReport = pending
            .map(|bytes| serde_json::from_slice(&bytes))
            .transpose()?
            .unwrap_or_default();
        let entries = self.store().inbox()?;
        if entries.is_empty() && !recovering {
            return Ok(report);
        }
        // Journal reload/repair intent before any mutation, including deletions
        // which remove their inbox marker. A retry (or restart) finishes cleanup.
        let mut intent = report.clone();
        for entry in &entries {
            if is_synced_record(&entry.rtype) || entry.rtype == RTYPE_DELETED_MARKER {
                intent.changed.push(entry.id);
                intent.types.insert(if entry.rtype == RTYPE_DELETED_MARKER {
                    self.store()
                        .get(entry.id)?
                        .map_or_else(|| RTYPE_NODE.to_owned(), |r| r.rtype)
                } else {
                    entry.rtype.clone()
                });
            }
        }
        self.store_mut()
            .meta_set(PENDING_REPORT, &serde_json::to_vec(&intent)?)?;
        let mut deferred = BTreeSet::new();
        let merged = (|| -> Result<(), RepoError> {
            for entry in &entries {
                if entry.rtype == RTYPE_DELETED_MARKER {
                    // A deletion held until the zone was confirmed.
                    let rtype = self.store_mut().apply_remote_delete(entry.id, now_ms)?;
                    report.changed.push(entry.id);
                    report
                        .types
                        .insert(rtype.unwrap_or_else(|| RTYPE_NODE.to_owned()));
                    continue;
                }
                if !is_synced_record(&entry.rtype) {
                    if entry.rtype == RTYPE_VAULT_HEADER {
                        continue;
                    }
                    if entry.schema > SCHEMA_VERSION {
                        // A type from a newer app: kept untouched, the same way
                        // as a newer-schema record (merge_remote never decrypts it).
                        self.merge_remote(entry, now_ms)?;
                    }
                    // Otherwise a type this app should know but doesn't: dropped.
                    continue;
                }
                match self.merge_remote(entry, now_ms)? {
                    Merged::Changed | Merged::Unchanged => {
                        // A previous attempt may have committed this row but failed
                        // before the caller refreshed its in-memory view.
                        report.changed.push(entry.id);
                        report.types.insert(entry.rtype.clone());
                    }
                    Merged::Requeued => {
                        report.changed.push(entry.id);
                        report.queued.push(entry.id);
                        report.types.insert(entry.rtype.clone());
                    }
                    Merged::Deferred => {
                        deferred.insert(entry.id);
                    }
                    Merged::Quarantined => report.quarantined += 1,
                }
            }
            Ok(())
        })();
        if merged.is_err() {
            // Still attempt the invariant-restoring steps for the committed
            // prefix. The durable intent survives if storage also blocks repair.
            report = intent;
        }
        let repaired = (|| -> Result<(), RepoError> {
            if report.types.contains(RTYPE_NODE) {
                let broken = self.break_cycles(now_ms)?;
                report.changed.extend(&broken);
                report.queued.extend(broken);
            }
            if report.types.iter().any(|t| {
                [RTYPE_KNOWN_HOST, RTYPE_INSECURE_ACK, RTYPE_PINNED_CERT].contains(&t.as_str())
            }) {
                report.queued.extend(self.dedupe_trust(now_ms)?);
            }
            Ok(())
        })();
        merged?;
        repaired?;
        if recovering {
            for id in self.store().outbox(u32::MAX)? {
                if self
                    .store()
                    .get(id)?
                    .is_some_and(|r| report.types.contains(&r.rtype))
                {
                    report.queued.push(id);
                }
            }
        }
        self.store_mut()
            .meta_set(PENDING_REPORT, &serde_json::to_vec(&report)?)?;
        for entry in entries {
            if entry.rtype != RTYPE_VAULT_HEADER && !deferred.contains(&entry.id) {
                self.store_mut().inbox_remove(entry.id)?;
            }
        }
        for ids in [&mut report.changed, &mut report.queued] {
            ids.sort();
            ids.dedup();
        }
        self.store_mut().meta_remove(PENDING_REPORT)?;
        Ok(report)
    }

    /// Moves to the root the node that closes each parent loop (spec §3).
    pub fn break_cycles(&mut self, now_ms: i64) -> Result<Vec<Uuid>, RepoError> {
        let tree = self.load_tree(now_ms)?.tree;
        let mut clocks = BTreeMap::new();
        for node in tree.iter() {
            if let Some(row) = self.store().get(node.id)? {
                if let Ok(p) = self.payload(&row) {
                    clocks.insert(node.id, p.c.get("/parent_id").copied().unwrap_or_default());
                }
            }
        }
        let picks = cycle_breaks(&tree, |id| clocks.get(&id).copied().unwrap_or_default());
        for id in &picks {
            let mut node = tree.get(*id).expect("picked from the tree").clone();
            node.parent_id = None;
            self.save_node(&node, now_ms)?;
        }
        Ok(picks)
    }

    /// Keeps one trust record per server (the newest) and deletes the rest,
    /// so two devices trusting the same server can't leave two answers.
    pub fn dedupe_trust(&mut self, now_ms: i64) -> Result<Vec<Uuid>, RepoError> {
        let mut gone = Vec::new();
        gone.extend(self.dedupe::<KnownHost, _>(RTYPE_KNOWN_HOST, now_ms, |k| {
            (
                KnownHost::normalize_host(&k.host),
                k.port,
                String::new(),
                k.added_at_ms,
                k.id,
            )
        })?);
        gone.extend(
            self.dedupe::<InsecureAck, _>(RTYPE_INSECURE_ACK, now_ms, |a| {
                (
                    KnownHost::normalize_host(&a.host),
                    a.port,
                    match a.kind {
                        halo_core_model::InsecureKind::Unencrypted => "unencrypted",
                        halo_core_model::InsecureKind::NoPassword => "no_password",
                    }
                    .to_owned(),
                    a.added_at_ms,
                    a.id,
                )
            })?,
        );
        gone.extend(
            self.dedupe::<PinnedCert, _>(RTYPE_PINNED_CERT, now_ms, |c| {
                (
                    KnownHost::normalize_host(&c.host),
                    c.port,
                    serde_json::to_string(&c.protocol).expect("protocol serializes"),
                    c.added_at_ms,
                    c.id,
                )
            })?,
        );
        Ok(gone)
    }

    fn dedupe<T: DeserializeOwned, F>(
        &mut self,
        rtype: &str,
        now_ms: i64,
        key: F,
    ) -> Result<Vec<Uuid>, RepoError>
    where
        F: Fn(&T) -> (String, u16, String, i64, Uuid),
    {
        let mut newest: BTreeMap<(String, u16, String), (i64, Uuid)> = BTreeMap::new();
        let mut all = Vec::new();
        for row in self.store().list_by_type(rtype)? {
            if row.deleted || row.schema > SCHEMA_VERSION {
                continue;
            }
            let Ok(payload) = self.payload(&row) else {
                continue;
            };
            let Ok(item) = T::deserialize(&payload.r) else {
                continue;
            };
            let (host, port, kind, added, id) = key(&item);
            if id != row.id {
                // Leave quarantine to load_rows. This id may belong to another record.
                continue;
            }
            let slot = newest.entry((host, port, kind)).or_insert((added, id));
            if (added, id) > *slot {
                *slot = (added, id);
            }
            all.push(id);
        }
        let keep: BTreeSet<Uuid> = newest.values().map(|(_, id)| *id).collect();
        let mut gone = Vec::new();
        for id in all.into_iter().filter(|id| !keep.contains(id)) {
            self.delete_record(id, rtype, now_ms)?;
            gone.push(id);
        }
        Ok(gone)
    }

    /// Deletes for good the nodes that have been in the Trash for more than
    /// [`TRASH_DAYS`], with everything inside them. Returns the ids.
    pub fn purge_trash(&mut self, now_ms: i64) -> Result<Vec<Uuid>, RepoError> {
        let tree = self.load_tree(now_ms)?.tree;
        let cutoff = now_ms - TRASH_DAYS * DAY_MS;
        let mut gone = BTreeSet::new();
        for node in tree.trashed() {
            if node.deleted_at.is_some_and(|t| t < cutoff) {
                gone.extend(tree.subtree(node.id));
            }
        }
        for id in &gone {
            self.delete_record(*id, RTYPE_NODE, now_ms)?;
        }
        Ok(gone.into_iter().collect())
    }

    /// Re-seals every live record with fresh clocks for every unit, under
    /// `target` (another vault's key) or this key, and queues them all.
    /// Tombstones are dropped and versions cleared. Used to copy this
    /// device's items into another vault and after a restore (§5, §7).
    ///
    /// Records this build can't read are never dropped: with no `target`,
    /// unknown-type and newer-schema rows are carried over unchanged (version
    /// cleared); every other unreadable row is copied to quarantine. All of
    /// them are counted in the return value (the rows not re-sealed).
    /// Quarantine, replacement, clocks and metadata commit together. Quarantined
    /// ciphertext still requires the source vault key after a cross-vault copy.
    pub fn reseal_all(
        &mut self,
        target: Option<(&VaultKey, u32)>,
        now_ms: i64,
        meta: &[(&str, Option<&[u8]>)],
    ) -> Result<usize, RepoError> {
        self.reseal_all_with_cak(target, None, now_ms, meta)
    }

    /// [`Self::reseal_all`] where records copied under `target` are sealed with
    /// `target_cak` (that vault's Credentials-All Key), so its credentials come
    /// out keyed. Without it they are written in the old format and left for
    /// migration. Ignored when there is no `target`: this repository's own CAK applies.
    pub fn reseal_all_with_cak(
        &mut self,
        target: Option<(&VaultKey, u32)>,
        target_cak: Option<VaultKey>,
        now_ms: i64,
        meta: &[(&str, Option<&[u8]>)],
    ) -> Result<usize, RepoError> {
        let rows = self.store().all_records()?;
        let mut clock = self.clock;
        let at = clock.tick(now_ms)?;
        let clock_bytes = serde_json::to_vec(&at)?;
        let sealer = match target {
            Some((key, key_id)) => {
                let sealer =
                    Repository::new_verified(crate::Store::open_in_memory()?, key.clone(), key_id);
                Some(match target_cak {
                    Some(cak) => sealer.with_cak(cak),
                    None => sealer,
                })
            }
            None => None,
        };
        let mut fresh = Vec::new();
        let mut skipped = 0;
        let mut quarantine = Vec::new();
        for row in rows {
            if row.deleted {
                continue;
            }
            if row.schema > SCHEMA_VERSION || !is_vault_record(&row.rtype) {
                skipped += 1;
                if target.is_none() {
                    fresh.push(RecordRow {
                        version: None,
                        ..row
                    });
                } else {
                    quarantine.push((
                        row.id,
                        "unsupported type or schema; encrypted under the source vault key"
                            .to_owned(),
                    ));
                }
                continue;
            }
            let mut payload = match self.payload(&row) {
                Ok(p) => p,
                Err(RepoError::Vault(VaultError::CredentialKeyUnavailable(_))) => {
                    // Unreadable only for lack of a key we may get later: carry
                    // it forward untouched like a newer-schema row.
                    skipped += 1;
                    if target.is_none() {
                        fresh.push(RecordRow {
                            version: None,
                            ..row
                        });
                    } else {
                        quarantine.push((
                            row.id,
                            "credential key unavailable; encrypted under the source vault key"
                                .to_owned(),
                        ));
                    }
                    continue;
                }
                Err(e) => {
                    skipped += 1;
                    let reason = quarantine_reason(&e);
                    quarantine.push((row.id, reason));
                    continue;
                }
            };
            payload.c.clear();
            stamp(rules_for(&row.rtype), None, &payload.r, &mut payload.c, at);
            let sealed = sealer
                .as_ref()
                .unwrap_or(self)
                .seal_payload(row.id, &row.rtype, &payload)?;
            fresh.push(sealed);
        }
        let mut meta = meta.to_vec();
        meta.push((crate::repository::META_HLC_LAST, Some(&clock_bytes)));
        self.store_mut()
            .replace_records_and_quarantine(&fresh, &quarantine, now_ms, &meta)?;
        self.clock = clock;
        Ok(skipped)
    }
}

/// The vault header's record type; the sync engine handles those rows.
const RTYPE_VAULT_HEADER: &str = "vault_header";

/// Records the sync engine merges: the vault's records and this member's overlays.
fn is_synced_record(rtype: &str) -> bool {
    is_vault_record(rtype) || rtype == crate::RTYPE_OVERLAY
}

/// Records that belong to the vault (not the header). Overlays are the
/// member's own, so a vault copy or restore carries them over unchanged.
pub(crate) fn is_vault_record(rtype: &str) -> bool {
    [
        RTYPE_NODE,
        crate::RTYPE_CREDENTIAL,
        RTYPE_KNOWN_HOST,
        RTYPE_INSECURE_ACK,
        RTYPE_PINNED_CERT,
        crate::RTYPE_VAULT_SETTINGS,
    ]
    .contains(&rtype)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use halo_core_model::{Node, Protocol};
    use halo_core_sync::Payload;

    fn device(key: &VaultKey) -> Repository {
        Repository::new_verified(Store::open_in_memory().unwrap(), key.clone(), 1)
    }

    /// What the server would hand the other device for `id`.
    fn sent(from: &Repository, id: Uuid, version: &[u8]) -> InboxRow {
        let row = from.store().get(id).unwrap().unwrap();
        InboxRow {
            id,
            rtype: row.rtype,
            schema: row.schema,
            envelope: row.envelope,
            version: version.to_vec(),
        }
    }

    fn node(r: &mut Repository, id: Uuid) -> Node {
        r.load_tree(0).unwrap().tree.get(id).unwrap().clone()
    }

    fn marker(id: Uuid) -> InboxRow {
        InboxRow {
            id,
            rtype: RTYPE_DELETED_MARKER.to_owned(),
            schema: 0,
            envelope: vec![],
            version: vec![],
        }
    }

    #[test]
    fn partial_merge_failure_keeps_repair_intent_across_repository_reopen() {
        let key = VaultKey::generate();
        let (mut source, mut target) = (device(&key), device(&key));
        let mut a = Node::new_folder("a", None, "V");
        let mut b = Node::new_folder("b", Some(a.id), "k");
        a.parent_id = Some(b.id);
        source.save_node(&a, 1).unwrap();
        source.save_node(&b, 2).unwrap();
        for id in [a.id, b.id] {
            target
                .store_mut()
                .inbox_put(&sent(&source, id, b"v"))
                .unwrap();
        }
        target.store().conn.execute_batch("CREATE TRIGGER fail_second BEFORE INSERT ON records WHEN (SELECT count(*) FROM records) = 1 BEGIN SELECT RAISE(ABORT, 'injected'); END;").unwrap();
        assert!(target.drain_inbox(3).is_err());
        assert!(target.store().get(a.id).unwrap().is_some());
        target
            .store()
            .conn
            .execute_batch("DROP TRIGGER fail_second")
            .unwrap();
        let mut target = Repository::new_verified(target.into_store(), key, 1);
        let report = target.drain_inbox(4).unwrap();
        assert!(report.changed.contains(&a.id));
        assert!(report.changed.contains(&b.id));
        assert!(!report.queued.is_empty());
        b = node(&mut target, b.id);
        assert_eq!(b.parent_id, None);
        assert!(target.store().inbox().unwrap().is_empty());
    }

    #[test]
    fn deletion_failure_retains_the_report_for_already_removed_markers() {
        let key = VaultKey::generate();
        let mut target = device(&key);
        let a = Node::new_folder("a", None, "V");
        let b = Node::new_folder("b", None, "k");
        for node in [&a, &b] {
            target.save_node(node, 1).unwrap();
            target.store_mut().inbox_put(&marker(node.id)).unwrap();
        }
        target.store().conn.execute_batch("CREATE TRIGGER fail_delete BEFORE DELETE ON records WHEN (SELECT count(*) FROM records) = 1 BEGIN SELECT RAISE(ABORT, 'injected'); END;").unwrap();
        assert!(target.drain_inbox(2).is_err());
        assert!(target.store().get(a.id).unwrap().is_none());
        target
            .store()
            .conn
            .execute_batch("DROP TRIGGER fail_delete")
            .unwrap();
        let report = target.drain_inbox(3).unwrap();
        assert!(report.changed.contains(&a.id) && report.changed.contains(&b.id));
        assert!(target.store().inbox().unwrap().is_empty());
        assert!(target.store().get(b.id).unwrap().is_none());
    }

    #[test]
    fn failed_drain_retries_repairs_and_reports_committed_changes() {
        let key = VaultKey::generate();
        let (mut source, mut target) = (device(&key), device(&key));
        let a = Node::new_folder("a", None, "V");
        let b = Node::new_folder("b", None, "k");
        source.save_node(&a, 1).unwrap();
        source.save_node(&b, 1).unwrap();
        for id in [a.id, b.id] {
            target
                .store_mut()
                .inbox_put(&sent(&source, id, b"v"))
                .unwrap();
        }
        target.store().conn.execute_batch("CREATE TRIGGER fail_cleanup BEFORE DELETE ON inbox BEGIN SELECT RAISE(ABORT, 'injected'); END;").unwrap();
        assert!(target.drain_inbox(2).is_err());
        assert_eq!(target.store().inbox().unwrap().len(), 2);
        target
            .store()
            .conn
            .execute_batch("DROP TRIGGER fail_cleanup")
            .unwrap();
        let report = target.drain_inbox(3).unwrap();
        assert!(report.changed.contains(&a.id) && report.changed.contains(&b.id));
        assert!(report.types.contains(RTYPE_NODE));
        assert!(target.store().inbox().unwrap().is_empty());
        assert_eq!(target.drain_inbox(4).unwrap(), DrainReport::default());
    }

    #[test]
    fn a_held_deletion_quarantines_a_dirty_local_row() {
        let key = VaultKey::generate();
        let mut r = device(&key);
        let f = Node::new_folder("Prod", None, "V");
        r.save_node(&f, 1_000).unwrap();
        r.store_mut().inbox_put(&marker(f.id)).unwrap();
        let report = r.drain_inbox(2_000).unwrap();
        assert_eq!(report.changed, vec![f.id]);
        assert!(report.types.contains(RTYPE_NODE));
        assert_eq!(r.store().get(f.id).unwrap(), None);
        let q = r.store().quarantined().unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].id, f.id);
        assert!(r.store().inbox().unwrap().is_empty());
    }

    #[test]
    fn a_record_sent_again_after_a_held_deletion_wins() {
        let key = VaultKey::generate();
        let (mut mac, mut phone) = (device(&key), device(&key));
        let f = Node::new_folder("Prod", None, "V");
        mac.save_node(&f, 1_000).unwrap();
        phone.store_mut().inbox_put(&marker(f.id)).unwrap();
        phone
            .store_mut()
            .inbox_put(&sent(&mac, f.id, b"t2"))
            .unwrap();
        phone.drain_inbox(2_000).unwrap();
        assert_eq!(node(&mut phone, f.id), f);
        assert!(phone.store().quarantined().unwrap().is_empty());
    }

    #[test]
    fn unknown_inbox_types_are_kept_if_newer_or_dropped() {
        let key = VaultKey::generate();
        let mut r = device(&key);
        let row = |rtype: &str, schema: u32| InboxRow {
            id: Uuid::new_v4(),
            rtype: rtype.to_owned(),
            schema,
            envelope: vec![1, 2, 3],
            version: b"v".to_vec(),
        };
        let newer = row("gadget", SCHEMA_VERSION + 1);
        let stale = row("gadget", SCHEMA_VERSION);
        let header = row(RTYPE_VAULT_HEADER, 1);
        for r_ in [&newer, &stale, &header] {
            r.store_mut().inbox_put(r_).unwrap();
        }
        r.drain_inbox(1_000).unwrap();
        let kept = r.store().get(newer.id).unwrap().unwrap();
        assert_eq!(kept.envelope, newer.envelope);
        assert_eq!(kept.version.as_deref(), Some(&b"v"[..]));
        assert_eq!(r.store().get(stale.id).unwrap(), None);
        let waiting: Vec<Uuid> = r.store().inbox().unwrap().iter().map(|i| i.id).collect();
        assert_eq!(waiting, vec![header.id], "only the header row waits");
    }

    #[test]
    fn a_new_remote_record_is_stored_with_its_version_and_not_queued() {
        let key = VaultKey::generate();
        let (mut mac, mut phone) = (device(&key), device(&key));
        let f = Node::new_folder("Prod", None, "V");
        mac.save_node(&f, 1_000).unwrap();
        assert_eq!(
            phone.merge_remote(&sent(&mac, f.id, b"t1"), 2_000).unwrap(),
            Merged::Changed
        );
        let row = phone.store().get(f.id).unwrap().unwrap();
        assert_eq!(row.version.as_deref(), Some(&b"t1"[..]));
        assert!(phone.store().outbox(10).unwrap().is_empty());
        assert_eq!(node(&mut phone, f.id), f);
    }

    #[test]
    fn offline_edits_on_both_devices_merge_field_by_field() {
        let key = VaultKey::generate();
        let (mut mac, mut phone) = (device(&key), device(&key));
        let f = Node::new_folder("Prod", None, "V");
        mac.save_node(&f, 1_000).unwrap();
        phone.merge_remote(&sent(&mac, f.id, b"t1"), 1_500).unwrap();

        let mut on_mac = f.clone();
        on_mac.name = "Production".into();
        mac.save_node(&on_mac, 2_000).unwrap();
        let mut on_phone = f.clone();
        on_phone.notes = "racks 3-4".into();
        phone.save_node(&on_phone, 3_000).unwrap();

        // The Mac pushes first; the phone merges the server copy.
        assert_eq!(
            phone.merge_remote(&sent(&mac, f.id, b"t2"), 4_000).unwrap(),
            Merged::Requeued
        );
        let merged = node(&mut phone, f.id);
        assert_eq!(
            (merged.name.as_str(), merged.notes.as_str()),
            ("Production", "racks 3-4")
        );
        assert_eq!(phone.store().outbox(10).unwrap(), vec![f.id]);
        assert_eq!(
            phone.store().get(f.id).unwrap().unwrap().version.as_deref(),
            Some(&b"t2"[..]),
            "the push carries the server's version"
        );
        // The phone's merge reaches the Mac, which has nothing left to send.
        let g = mac.store().outbox_entry(f.id).unwrap().unwrap().generation;
        mac.store_mut().push_succeeded(f.id, b"t2", g).unwrap();
        assert_eq!(
            mac.merge_remote(&sent(&phone, f.id, b"t3"), 5_000).unwrap(),
            Merged::Changed
        );
        assert_eq!(node(&mut mac, f.id), merged);
        assert!(mac.store().outbox(10).unwrap().is_empty());
    }

    #[test]
    fn a_dirty_record_the_server_already_covers_leaves_the_outbox() {
        let key = VaultKey::generate();
        let (mut mac, mut phone) = (device(&key), device(&key));
        let f = Node::new_folder("Prod", None, "V");
        mac.save_node(&f, 1_000).unwrap();
        phone.merge_remote(&sent(&mac, f.id, b"t1"), 1_500).unwrap();
        let mut older = f.clone();
        older.name = "old".into();
        phone.save_node(&older, 2_000).unwrap();
        let mut newer = f.clone();
        newer.name = "new".into();
        mac.save_node(&newer, 3_000).unwrap();
        assert_eq!(
            phone.merge_remote(&sent(&mac, f.id, b"t2"), 4_000).unwrap(),
            Merged::Changed
        );
        assert_eq!(node(&mut phone, f.id).name, "new");
        assert!(phone.store().outbox(10).unwrap().is_empty());
    }

    #[test]
    fn failed_outbox_mutation_rolls_back_the_merge_until_retry() {
        for (operation, keep_local_edit) in [("DELETE", false), ("UPDATE", true)] {
            let key = VaultKey::generate();
            let (mut source, mut target) = (device(&key), device(&key));
            let mut folder = Node::new_folder("Prod", None, "V");
            let id = folder.id;
            source.save_node(&folder, 1_000).unwrap();
            target
                .merge_remote(&sent(&source, id, b"v1"), 1_500)
                .unwrap();
            let mut local = folder.clone();
            if keep_local_edit {
                local.notes = "local notes".into();
            } else {
                local.name = "old name".into();
            }
            target.save_node(&local, 2_000).unwrap();
            folder.name = "server name".into();
            source.save_node(&folder, 3_000).unwrap();
            target
                .store_mut()
                .inbox_put(&sent(&source, id, b"v2"))
                .unwrap();
            let original = target.store().get(id).unwrap().unwrap();
            let pending = target.store().outbox_entry(id).unwrap().unwrap();

            target
                .store()
                .conn
                .execute_batch(&format!(
                    "CREATE TEMP TRIGGER fail_outbox BEFORE {operation} ON outbox
                 BEGIN SELECT RAISE(ABORT, 'injected'); END;"
                ))
                .unwrap();
            assert!(target.drain_inbox(4_000).is_err());
            assert_eq!(target.store().get(id).unwrap(), Some(original));
            assert_eq!(target.store().outbox_entry(id).unwrap(), Some(pending));
            assert_eq!(target.store().inbox().unwrap().len(), 1);

            target
                .store()
                .conn
                .execute_batch("DROP TRIGGER fail_outbox")
                .unwrap();
            let mut target = Repository::new_verified(target.into_store(), key, 1);
            let report = target.drain_inbox(5_000).unwrap();
            assert_eq!(
                target.store().get(id).unwrap().unwrap().version.as_deref(),
                Some(&b"v2"[..])
            );
            assert!(target.store().inbox().unwrap().is_empty());
            let after = target.store().outbox_entry(id).unwrap();
            if keep_local_edit {
                folder.notes = local.notes;
                assert!(after.unwrap().generation > pending.generation);
                assert_eq!(report.queued, vec![id]);
            } else {
                assert_eq!(after, None);
                assert!(report.queued.is_empty());
            }
            assert_eq!(node(&mut target, id), folder);
        }
    }

    #[test]
    fn failed_remote_replacement_keeps_the_dirty_record_out_of_quarantine() {
        let mut target = device(&VaultKey::generate());
        let folder = Node::new_folder("Local", None, "V");
        target.save_node(&folder, 1_000).unwrap();
        let mut remote = sent(&target, folder.id, b"v2");
        remote.schema = SCHEMA_VERSION + 1;
        let original = target.store().get(folder.id).unwrap().unwrap();
        let pending = target.store().outbox_entry(folder.id).unwrap().unwrap();
        target
            .store()
            .conn
            .execute_batch(
                "CREATE TEMP TRIGGER fail_replace BEFORE INSERT ON records
             BEGIN SELECT RAISE(ABORT, 'injected'); END;",
            )
            .unwrap();
        assert!(target.merge_remote(&remote, 2_000).is_err());
        assert_eq!(target.store().get(folder.id).unwrap(), Some(original));
        assert_eq!(
            target.store().outbox_entry(folder.id).unwrap(),
            Some(pending)
        );
        assert_eq!(target.store().quarantine_count().unwrap(), 0);

        target
            .store()
            .conn
            .execute_batch("DROP TRIGGER fail_replace")
            .unwrap();
        assert_eq!(
            target.merge_remote(&remote, 3_000).unwrap(),
            Merged::Changed
        );
        assert_eq!(
            target.store().get(folder.id).unwrap().unwrap().schema,
            remote.schema
        );
        assert_eq!(target.store().outbox_entry(folder.id).unwrap(), None);
        assert_eq!(target.store().quarantine_count().unwrap(), 1);
    }

    #[test]
    fn an_unreadable_remote_copy_is_quarantined_and_the_local_kept() {
        let key = VaultKey::generate();
        let mut mac = device(&key);
        let mut stranger = device(&VaultKey::generate());
        let f = Node::new_folder("Prod", None, "V");
        mac.save_node(&f, 1_000).unwrap();
        stranger.save_node(&f, 1_000).unwrap();
        assert_eq!(
            mac.merge_remote(&sent(&stranger, f.id, b"t"), 2_000)
                .unwrap(),
            Merged::Quarantined
        );
        assert_eq!(node(&mut mac, f.id), f);
        assert_eq!(mac.store().quarantine_count().unwrap(), 1);
    }

    #[test]
    fn our_own_save_coming_back_changes_nothing() {
        let key = VaultKey::generate();
        let mut mac = device(&key);
        let f = Node::new_folder("Prod", None, "V");
        mac.save_node(&f, 1_000).unwrap();
        let g = mac.store().outbox_entry(f.id).unwrap().unwrap().generation;
        mac.store_mut().push_succeeded(f.id, b"t1", g).unwrap();
        let echo = sent(&mac, f.id, b"t1");
        let mut renamed = f.clone();
        renamed.name = "Renamed".into();
        mac.save_node(&renamed, 2_000).unwrap();
        assert_eq!(mac.merge_remote(&echo, 3_000).unwrap(), Merged::Unchanged);
        assert_eq!(node(&mut mac, f.id).name, "Renamed");
        assert_eq!(mac.store().outbox(10).unwrap(), vec![f.id]);
    }

    #[test]
    fn a_clean_local_copy_takes_the_server_copy_whole() {
        let key = VaultKey::generate();
        let (mut mac, mut phone) = (device(&key), device(&key));
        let f = Node::new_folder("Prod", None, "V");
        phone.save_node(&f, 1_000).unwrap();
        // The Mac's copy carries a newer clock but nothing waiting to upload.
        let mut newer = f.clone();
        newer.name = "Mac".into();
        mac.save_node(&newer, 5_000).unwrap();
        let g = mac.store().outbox_entry(f.id).unwrap().unwrap().generation;
        mac.store_mut().push_succeeded(f.id, b"t1", g).unwrap();
        assert_eq!(
            mac.merge_remote(&sent(&phone, f.id, b"t2"), 6_000).unwrap(),
            Merged::Changed
        );
        assert_eq!(node(&mut mac, f.id).name, "Prod");
        assert!(mac.store().outbox(10).unwrap().is_empty());
    }

    #[test]
    fn a_pending_delete_wins_and_takes_the_server_version() {
        let key = VaultKey::generate();
        let (mut mac, mut phone) = (device(&key), device(&key));
        let f = Node::new_folder("Prod", None, "V");
        mac.save_node(&f, 1_000).unwrap();
        phone.merge_remote(&sent(&mac, f.id, b"t1"), 1_500).unwrap();
        phone.delete_record(f.id, RTYPE_NODE, 2_000).unwrap();
        assert_eq!(
            phone.merge_remote(&sent(&mac, f.id, b"t2"), 3_000).unwrap(),
            Merged::Unchanged
        );
        let row = phone.store().get(f.id).unwrap().unwrap();
        assert!(row.deleted);
        assert_eq!(row.version.as_deref(), Some(&b"t2"[..]));
    }

    #[test]
    fn crossed_moves_converge_with_one_folder_at_the_root() {
        let key = VaultKey::generate();
        let (mut mac, mut phone) = (device(&key), device(&key));
        let a = Node::new_folder("A", None, "V");
        let b = Node::new_folder("B", None, "k");
        for n in [&a, &b] {
            mac.save_node(n, 1_000).unwrap();
            phone.merge_remote(&sent(&mac, n.id, b"t1"), 1_000).unwrap();
        }
        let mut a_in_b = a.clone();
        a_in_b.parent_id = Some(b.id);
        mac.save_node(&a_in_b, 2_000).unwrap();
        let mut b_in_a = b.clone();
        b_in_a.parent_id = Some(a.id);
        phone.save_node(&b_in_a, 3_000).unwrap();

        for (n, v) in [(a.id, b"m2"), (b.id, b"m2")] {
            phone.store_mut().inbox_put(&sent(&mac, n, v)).unwrap();
        }
        let report = phone.drain_inbox(4_000).unwrap();
        assert_eq!(
            report.queued,
            vec![b.id],
            "B moved last, so B goes to the root"
        );
        let tree = phone.load_tree(0).unwrap().tree;
        assert_eq!(tree.get(a.id).unwrap().parent_id, Some(b.id));
        assert_eq!(tree.get(b.id).unwrap().parent_id, None);

        // The Mac gets the phone's copies and agrees.
        for n in [a.id, b.id] {
            mac.store_mut().inbox_put(&sent(&phone, n, b"p3")).unwrap();
        }
        mac.drain_inbox(5_000).unwrap();
        let mac_tree = mac.load_tree(0).unwrap().tree;
        assert_eq!(mac_tree.get(a.id).unwrap().parent_id, Some(b.id));
        assert_eq!(mac_tree.get(b.id).unwrap().parent_id, None);
    }

    #[test]
    fn insecure_ack_deduplication_keeps_distinct_kinds() {
        use halo_core_model::InsecureKind;
        let key = VaultKey::generate();
        let (mut source, mut target) = (device(&key), device(&key));
        let old = source
            .ack_insecure("host", 5900, Protocol::Vnc, InsecureKind::Unencrypted, 1)
            .unwrap();
        let newer = target
            .ack_insecure("host", 5900, Protocol::Vnc, InsecureKind::Unencrypted, 2)
            .unwrap();
        let other = target
            .ack_insecure("host", 5900, Protocol::Vnc, InsecureKind::NoPassword, 2)
            .unwrap();
        target
            .store_mut()
            .inbox_put(&sent(&source, old.id, b"v"))
            .unwrap();
        target.drain_inbox(3).unwrap();
        let kept = target.load_insecure_acks(3).unwrap();
        assert_eq!(kept.len(), 2);
        assert!(kept.iter().any(|a| a.id == newer.id));
        assert!(kept.iter().any(|a| a.id == other.id));
    }

    #[test]
    fn mismatched_trust_id_cannot_remove_an_unrelated_node_or_valid_host() {
        let key = VaultKey::generate();
        let (mut source, mut target) = (device(&key), device(&key));
        let folder = Node::new_folder("unrelated", None, "V");
        target.save_node(&folder, 1).unwrap();
        let host = target
            .trust_host("db01", 22, "ssh-ed25519", "SHA256:valid", 2_000)
            .unwrap();
        // A malformed loser would delete the folder. A malformed winner would
        // instead cause the real host to be removed.
        for added in [1_000, 3_000] {
            let mut bad = KnownHost::new("db01", 22, "ssh-ed25519", "SHA256:bad", added);
            let row_id = bad.id;
            bad.id = folder.id;
            let payload = Payload {
                r: serde_json::to_value(bad).unwrap(),
                c: Default::default(),
            };
            let row = source
                .seal_payload(row_id, RTYPE_KNOWN_HOST, &payload)
                .unwrap();
            source.store_mut().put_remote(&row).unwrap();
            target
                .store_mut()
                .inbox_put(&sent(&source, row_id, b"v"))
                .unwrap();
            let report = target.drain_inbox(4_000).unwrap();
            assert!(report.queued.is_empty());
            assert_eq!(node(&mut target, folder.id), folder);
            assert_eq!(
                target.load_known_hosts(4_000).unwrap(),
                std::slice::from_ref(&host)
            );
            assert!(target
                .store()
                .quarantined()
                .unwrap()
                .iter()
                .any(|q| q.id == row_id));
        }
    }

    #[test]
    fn duplicate_trust_records_collapse_to_the_newest() {
        let key = VaultKey::generate();
        let (mut mac, mut phone) = (device(&key), device(&key));
        let old = mac
            .trust_host("db01", 22, "ssh-ed25519", "SHA256:old", 1_000)
            .unwrap();
        let new = phone
            .trust_host("DB01", 22, "ssh-ed25519", "SHA256:new", 2_000)
            .unwrap();
        phone
            .store_mut()
            .inbox_put(&sent(&mac, old.id, b"t"))
            .unwrap();
        let report = phone.drain_inbox(3_000).unwrap();
        assert_eq!(report.queued, vec![old.id]);
        let hosts = phone.load_known_hosts(0).unwrap();
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].id, new.id);
        assert!(phone.store().get(old.id).unwrap().unwrap().deleted);
    }

    #[test]
    fn trash_older_than_thirty_days_is_deleted_with_its_contents() {
        let mut r = device(&VaultKey::generate());
        let mut old = Node::new_folder("old", None, "V");
        let inside = Node::new_host("h", Some(old.id), "V", "10.0.0.1");
        let mut recent = Node::new_folder("recent", None, "k");
        let now = 100 * DAY_MS;
        old.deleted_at = Some(now - 31 * DAY_MS);
        recent.deleted_at = Some(now - 29 * DAY_MS);
        for n in [&old, &inside, &recent] {
            r.save_node(n, 1).unwrap();
        }
        let mut gone = r.purge_trash(now).unwrap();
        gone.sort();
        let mut want = vec![old.id, inside.id];
        want.sort();
        assert_eq!(gone, want);
        let tree = r.load_tree(now).unwrap().tree;
        assert!(tree.get(old.id).is_none() && tree.get(inside.id).is_none());
        assert!(tree.get(recent.id).is_some());
        assert!(r.store().get(old.id).unwrap().unwrap().deleted);
    }

    #[test]
    fn resealing_under_another_key_keeps_every_item_and_queues_it() {
        let (x, y) = (VaultKey::generate(), VaultKey::generate());
        let mut r = device(&x);
        let mut host = Node::new_host("db01", None, "V", "10.0.0.1");
        host.as_host_mut()
            .unwrap()
            .add_endpoint(halo_core_model::Endpoint::new(
                halo_core_model::ProtocolSettings::new_default(Protocol::Ssh),
            ));
        r.save_node(&host, 1_000).unwrap();
        r.trust_host("db01", 22, "ssh-ed25519", "SHA256:k", 1_000)
            .unwrap();
        let gone = Node::new_folder("gone", None, "k");
        r.save_node(&gone, 1_000).unwrap();
        r.delete_record(gone.id, RTYPE_NODE, 1_500).unwrap();
        let g = r.store().outbox_entry(host.id).unwrap().unwrap().generation;
        r.store_mut()
            .push_succeeded(host.id, b"old-tag", g)
            .unwrap();

        assert_eq!(r.reseal_all(Some((&y, 1)), 2_000, &[]).unwrap(), 0);
        let store = r.into_store();
        assert_eq!(store.get(gone.id).unwrap(), None, "tombstones are dropped");
        assert_eq!(store.get(host.id).unwrap().unwrap().version, None);
        assert_eq!(store.outbox(10).unwrap().len(), 2);
        let mut in_y = Repository::new_verified(store, y, 1);
        assert_eq!(in_y.load_tree(0).unwrap().tree.get(host.id), Some(&host));
        assert_eq!(in_y.load_known_hosts(0).unwrap().len(), 1);
        let p = in_y
            .payload(&in_y.store().get(host.id).unwrap().unwrap())
            .unwrap();
        assert!(p.c.values().all(|h| h.wall_ms == 2_000), "fresh clocks win");
    }

    #[test]
    fn a_schema_3_proxmox_host_syncs_between_devices_and_merges() {
        use halo_core_model::{Endpoint, ProtocolSettings};
        let key = VaultKey::generate();
        let (mut mac, mut phone) = (device(&key), device(&key));
        let mut host = Node::new_host("pve", None, "V", "10.0.0.5");
        host.as_host_mut()
            .unwrap()
            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
                Protocol::Proxmox,
            )));
        mac.save_node(&host, 1_000).unwrap();
        assert_eq!(mac.store().get(host.id).unwrap().unwrap().schema, 3);

        // A plain apply of the copy.
        assert_eq!(
            phone
                .merge_remote(&sent(&mac, host.id, b"t1"), 2_000)
                .unwrap(),
            Merged::Changed
        );
        assert_eq!(node(&mut phone, host.id), host);

        // Both edit: the merge re-seals at schema 3 (AAD included) and loads.
        let mut a = host.clone();
        a.name = "pve-a".into();
        mac.save_node(&a, 3_000).unwrap();
        let mut b = host.clone();
        b.notes = "lab".into();
        phone.save_node(&b, 3_500).unwrap();
        phone
            .merge_remote(&sent(&mac, host.id, b"t2"), 4_000)
            .unwrap();
        let row = phone.store().get(host.id).unwrap().unwrap();
        assert_eq!(row.schema, 3);
        let merged = node(&mut phone, host.id);
        assert_eq!(
            (merged.name.as_str(), merged.notes.as_str()),
            ("pve-a", "lab")
        );
    }

    #[test]
    fn a_schema_5_pikvm_host_syncs_between_devices_and_merges() {
        use halo_core_model::{Endpoint, ProtocolSettings};
        let key = VaultKey::generate();
        let (mut mac, mut phone) = (device(&key), device(&key));
        let mut host = Node::new_host("kvm", None, "V", "10.0.0.6");
        host.as_host_mut()
            .unwrap()
            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
                Protocol::PiKvm,
            )));
        mac.save_node(&host, 1_000).unwrap();
        assert_eq!(mac.store().get(host.id).unwrap().unwrap().schema, 5);
        assert_eq!(
            phone
                .merge_remote(&sent(&mac, host.id, b"t1"), 2_000)
                .unwrap(),
            Merged::Changed
        );
        assert_eq!(node(&mut phone, host.id), host);

        // Both edit: one sets view-only, the other the name; both survive.
        let mut a = host.clone();
        for ep in a.as_host_mut().unwrap().endpoints.values_mut() {
            if let ProtocolSettings::PiKvm(s) = &mut ep.settings {
                s.view_only = halo_core_model::Inheritable::Value(true);
            }
        }
        mac.save_node(&a, 3_000).unwrap();
        let mut b = host.clone();
        b.name = "kvm-b".into();
        phone.save_node(&b, 3_500).unwrap();
        phone
            .merge_remote(&sent(&mac, host.id, b"t2"), 4_000)
            .unwrap();
        assert_eq!(phone.store().get(host.id).unwrap().unwrap().schema, 5);
        let merged = node(&mut phone, host.id);
        assert_eq!(merged.name, "kvm-b");
        let ProtocolSettings::PiKvm(s) = &merged
            .as_host()
            .unwrap()
            .endpoints
            .values()
            .next()
            .unwrap()
            .settings
        else {
            panic!("not pikvm")
        };
        assert_eq!(s.view_only, halo_core_model::Inheritable::Value(true));
    }

    #[test]
    fn older_remote_preserves_future_local_rows_and_queue() {
        for dirty in [false, true] {
            let mut r = device(&VaultKey::generate());
            let f = Node::new_folder("local", None, "V");
            r.save_node(&f, 1).unwrap();
            let remote = sent(&r, f.id, b"remote");
            let mut future = r.store().get(f.id).unwrap().unwrap();
            future.schema = SCHEMA_VERSION + 1;
            future.envelope = vec![9; 20];
            future.version = Some(b"base".to_vec());
            r.store_mut().put_remote(&future).unwrap();
            if dirty {
                r.store_mut().put_local(&future, 2).unwrap();
            } else {
                let entry = r.store().outbox_entry(f.id).unwrap().unwrap();
                r.store_mut().drop_outbox(f.id, entry.generation).unwrap();
            }
            let queue = r.store().outbox(10).unwrap();
            r.store_mut().inbox_put(&remote).unwrap();
            r.drain_inbox(3).unwrap();
            assert_eq!(r.store().inbox().unwrap(), vec![remote.clone()]);
            assert_eq!(r.store().get(f.id).unwrap(), Some(future));
            assert_eq!(r.store().outbox(10).unwrap(), queue);
            // Simulate the row becoming readable after upgrade.
            let mut readable = r.store().get(f.id).unwrap().unwrap();
            readable.schema = remote.schema;
            readable.envelope = remote.envelope.clone();
            r.store_mut().put_remote(&readable).unwrap();
            r.drain_inbox(4).unwrap();
            assert!(r.store().inbox().unwrap().is_empty());
            assert_eq!(
                r.store().get(f.id).unwrap().unwrap().version,
                Some(remote.version)
            );
        }
    }

    #[test]
    fn a_newer_schema_copy_keeps_an_unpushed_local_edit_in_quarantine() {
        let key = VaultKey::generate();
        let mut r = device(&key);
        let f = Node::new_folder("Prod", None, "V");
        r.save_node(&f, 1_000).unwrap();
        let old = r.store().get(f.id).unwrap().unwrap();
        let mut remote = sent(&r, f.id, b"t9");
        remote.schema = SCHEMA_VERSION + 1;
        remote.envelope = vec![9, 9, 9];
        assert_eq!(r.merge_remote(&remote, 2_000).unwrap(), Merged::Changed);
        let row = r.store().get(f.id).unwrap().unwrap();
        assert_eq!(row.schema, SCHEMA_VERSION + 1);
        let q = r.store().quarantined().unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].envelope, old.envelope);
        assert!(r.store().outbox(10).unwrap().is_empty());
    }

    #[test]
    fn resealing_keeps_what_it_cannot_read() {
        let key = VaultKey::generate();
        let other = VaultKey::generate();
        let setup = || {
            let mut r = device(&key);
            let good = Node::new_folder("good", None, "V");
            r.save_node(&good, 1_000).unwrap();
            let mut stranger = device(&VaultKey::generate());
            let junk = Node::new_folder("junk", None, "k");
            stranger.save_node(&junk, 1_000).unwrap();
            let mut garbage = stranger.store().get(junk.id).unwrap().unwrap();
            garbage.version = None;
            r.store_mut().put_remote(&garbage).unwrap();
            let mut newer = stranger.store().get(junk.id).unwrap().unwrap();
            newer.id = Uuid::new_v4();
            newer.schema = SCHEMA_VERSION + 1;
            newer.version = None;
            r.store_mut().put_remote(&newer).unwrap();
            (r, good, junk, newer)
        };

        let (mut r, good, junk, newer) = setup();
        assert_eq!(r.reseal_all(None, 2_000, &[]).unwrap(), 2);
        let kept = r.store().get(newer.id).unwrap().unwrap();
        assert_eq!(kept.envelope, newer.envelope);
        assert_eq!(kept.schema, newer.schema);
        assert!(r.store().get(junk.id).unwrap().is_none());
        let q = r.store().quarantined().unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].id, junk.id);
        assert!(r.load_tree(0).unwrap().tree.get(good.id).is_some());

        let (mut r, _good, _junk, newer) = setup();
        assert_eq!(r.reseal_all(Some((&other, 1)), 2_000, &[]).unwrap(), 2);
        assert!(r.store().get(newer.id).unwrap().is_none());
        assert!(r
            .store()
            .quarantined()
            .unwrap()
            .iter()
            .any(|q| q.id == newer.id));
    }

    #[test]
    fn an_old_format_dirty_credential_merges_with_a_keyed_remote_and_reseals_keyed() {
        use halo_core_model::{Credential, CredentialSecret, SecretText};
        let vk = VaultKey::generate();
        let vid = Uuid::new_v4();
        let cak = halo_core_vault::derive_cak(&vk, vid);
        let mut remote_dev = device(&vk).with_cak(cak.clone());
        let mut c = Credential {
            id: Uuid::new_v4(),
            name: "n".into(),
            username: "u".into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new("pw"),
            },
        };
        // The local device saved the credential in the old format and has it queued.
        let mut local = device(&vk);
        local.save_credential(&c, 1).unwrap();
        // The other device edits the username later and syncs keyed.
        remote_dev
            .store_mut()
            .put_remote(&local.store().get(c.id).unwrap().unwrap())
            .unwrap();
        let mut mine = c.clone();
        c.username = "remote-user".into();
        remote_dev.save_credential(&c, 5_000).unwrap();
        // The local device edits the name while still writing the old format.
        mine.name = "local-name".into();
        local.save_credential(&mine, 6_000).unwrap();
        assert_eq!(local.store().get(c.id).unwrap().unwrap().schema, 2);

        let mut local = local.with_cak(cak);
        let incoming = sent(&remote_dev, c.id, b"v2");
        assert_eq!(
            incoming.schema,
            halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION
        );
        local.merge_remote(&incoming, 7_000).unwrap();
        let merged = local.store().get(c.id).unwrap().unwrap();
        assert_eq!(
            merged.schema,
            halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION
        );
        let got = local.load_credential(c.id).unwrap().unwrap();
        assert_eq!(got.name, "local-name");
        assert_eq!(got.username, "remote-user");
        assert!(local.store().outbox_entry(c.id).unwrap().is_some());
    }

    #[test]
    fn a_keyed_remote_without_a_cak_is_kept_untouched_not_quarantined() {
        let vk = VaultKey::generate();
        let vid = Uuid::new_v4();
        let mut keyed = device(&vk).with_cak(halo_core_vault::derive_cak(&vk, vid));
        let c = halo_core_model::Credential {
            id: Uuid::new_v4(),
            name: "n".into(),
            username: "u".into(),
            domain: None,
            secret: halo_core_model::CredentialSecret::Password {
                password: halo_core_model::SecretText::new("pw"),
            },
        };
        keyed.save_credential(&c, 1).unwrap();
        let mut plain = device(&vk);
        let incoming = sent(&keyed, c.id, b"v1");
        assert_eq!(plain.merge_remote(&incoming, 2).unwrap(), Merged::Changed);
        assert!(plain.store().quarantined().unwrap().is_empty());
        assert_eq!(
            plain.store().get(c.id).unwrap().unwrap().envelope,
            incoming.envelope
        );
    }

    #[test]
    fn vault_settings_round_trip_and_queue() {
        use halo_core_model::VaultSettings;
        let vk = VaultKey::generate();
        let mut r = device(&vk);
        assert_eq!(r.load_vault_settings().unwrap(), None);
        r.save_vault_settings(
            &VaultSettings {
                name: "Home".into(),
                moved_to: None,
            },
            1_000,
        )
        .unwrap();
        assert_eq!(r.load_vault_settings().unwrap().unwrap().name, "Home");
        let row = r
            .store()
            .get(crate::VAULT_SETTINGS_RECORD_ID)
            .unwrap()
            .unwrap();
        assert_eq!(row.rtype, crate::RTYPE_VAULT_SETTINGS);
        assert_eq!(row.schema, halo_core_model::VAULT_SETTINGS_SCHEMA_VERSION);
        assert!(r
            .store()
            .outbox_entry(crate::VAULT_SETTINGS_RECORD_ID)
            .unwrap()
            .is_some());
    }

    #[test]
    fn concurrent_vault_name_edits_merge_to_the_newest() {
        use halo_core_model::VaultSettings;
        let vk = VaultKey::generate();
        let mut a = device(&vk);
        let mut b = device(&vk);
        a.save_vault_settings(
            &VaultSettings {
                name: "Base".into(),
                moved_to: None,
            },
            1_000,
        )
        .unwrap();
        let base = a
            .store()
            .get(crate::VAULT_SETTINGS_RECORD_ID)
            .unwrap()
            .unwrap();
        b.store_mut().put_remote(&base).unwrap();
        a.save_vault_settings(
            &VaultSettings {
                name: "From A".into(),
                moved_to: None,
            },
            5_000,
        )
        .unwrap();
        b.save_vault_settings(
            &VaultSettings {
                name: "From B".into(),
                moved_to: None,
            },
            6_000,
        )
        .unwrap();
        let from_a = sent(&a, crate::VAULT_SETTINGS_RECORD_ID, b"v2");
        b.merge_remote(&from_a, 7_000).unwrap();
        assert_eq!(b.load_vault_settings().unwrap().unwrap().name, "From B");
        // And the other way: the older local edit loses to a newer remote one.
        let mut c = device(&vk);
        c.store_mut().put_remote(&base).unwrap();
        c.save_vault_settings(
            &VaultSettings {
                name: "Old C".into(),
                moved_to: None,
            },
            2_000,
        )
        .unwrap();
        let from_b = sent(&b, crate::VAULT_SETTINGS_RECORD_ID, b"v3");
        c.merge_remote(&from_b, 8_000).unwrap();
        assert_eq!(c.load_vault_settings().unwrap().unwrap().name, "From B");
    }

    #[test]
    fn vault_settings_arrive_through_the_inbox_and_survive_reseal() {
        use halo_core_model::VaultSettings;
        let vk = VaultKey::generate();
        let mut a = device(&vk);
        a.save_vault_settings(
            &VaultSettings {
                name: "Lab".into(),
                moved_to: None,
            },
            1_000,
        )
        .unwrap();
        let mut b = device(&vk);
        let incoming = sent(&a, crate::VAULT_SETTINGS_RECORD_ID, b"v1");
        b.store_mut().inbox_put(&incoming).unwrap();
        let report = b.drain_inbox(2_000).unwrap();
        assert!(report.types.contains(crate::RTYPE_VAULT_SETTINGS));
        assert_eq!(b.load_vault_settings().unwrap().unwrap().name, "Lab");
        assert_eq!(b.reseal_all(None, 3_000, &[]).unwrap(), 0);
        assert_eq!(b.load_vault_settings().unwrap().unwrap().name, "Lab");
    }

    #[test]
    fn copying_into_another_vault_seals_credentials_keyed_when_given_its_cak() {
        use halo_core_model::{Credential, CredentialSecret, SecretText};
        let (src, dst) = (VaultKey::generate(), VaultKey::generate());
        let dst_cak = halo_core_vault::derive_cak(&dst, Uuid::new_v4());
        let mut r = device(&src);
        let c = Credential {
            id: Uuid::new_v4(),
            name: "n".into(),
            username: "u".into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new("pw"),
            },
        };
        r.save_credential(&c, 1).unwrap();
        r.reseal_all_with_cak(Some((&dst, 1)), Some(dst_cak.clone()), 2_000, &[])
            .unwrap();
        let row = r.store().get(c.id).unwrap().unwrap();
        assert_eq!(row.schema, halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION);
        let mut copy = Repository::new_verified(r.into_store(), dst, 1).with_cak(dst_cak);
        assert_eq!(copy.load_credentials(3_000).unwrap().credentials.len(), 1);
    }

    #[test]
    fn reseal_carries_credentials_it_has_no_key_for_forward_untouched() {
        use halo_core_model::{Credential, CredentialSecret, SecretText};
        let key = VaultKey::generate();
        let cak = halo_core_vault::derive_cak(&key, Uuid::new_v4());
        let mut r = device(&key).with_cak(cak);
        let c = Credential {
            id: Uuid::new_v4(),
            name: "n".into(),
            username: "u".into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new("pw"),
            },
        };
        r.save_credential(&c, 1).unwrap();
        let before = r.store().get(c.id).unwrap().unwrap();
        assert_eq!(
            before.schema,
            halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION
        );
        // Reopen without the CAK.
        let mut no_cak = Repository::new_verified(r.into_store(), key.clone(), 1);
        assert_eq!(no_cak.reseal_all(None, 2_000, &[]).unwrap(), 1);
        let after = no_cak.store().get(c.id).unwrap().unwrap();
        assert_eq!(after.envelope, before.envelope);
        assert_eq!(after.schema, before.schema);
        assert_eq!(no_cak.store().quarantine_count().unwrap(), 0);
    }
}

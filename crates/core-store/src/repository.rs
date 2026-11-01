use halo_core_model::{
    Credential, InsecureAck, InsecureKind, KnownHost, Node, PinnedCert, Protocol, Tree,
    SCHEMA_VERSION,
};
use halo_core_vault::{open, seal, Envelope, RecordAad, VaultError, VaultKey};
use serde::de::DeserializeOwned;
use serde::Serialize;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{RecordRow, Store, StoreError};

pub const RTYPE_NODE: &str = "node";
pub const RTYPE_CREDENTIAL: &str = "credential";
pub const RTYPE_KNOWN_HOST: &str = "known_host";
pub const RTYPE_INSECURE_ACK: &str = "insecure_ack";
pub const RTYPE_PINNED_CERT: &str = "pinned_cert";

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("vault key does not match this store")]
    WrongVaultKey,
}

#[derive(Debug, Default)]
pub struct LoadedTree {
    pub tree: Tree,
    /// Rows moved to quarantine during this load.
    pub quarantined: usize,
    /// Rows written by a newer app version; left untouched.
    pub newer_schema: usize,
    /// Rows sealed with an envelope version or key this build can't use; left untouched.
    pub unreadable: usize,
}

#[derive(Debug, Default)]
pub struct LoadedCredentials {
    pub credentials: Vec<Credential>,
    pub quarantined: usize,
    pub newer_schema: usize,
    pub unreadable: usize,
}

#[derive(Debug, Default)]
struct LoadCounts {
    quarantined: usize,
    newer_schema: usize,
    unreadable: usize,
}

/// Quarantine reason that never embeds decrypted data.
fn quarantine_reason(e: &RepoError) -> String {
    match e {
        RepoError::Vault(v) => format!("decrypt: {v}"),
        RepoError::Json(j) => format!(
            "parse: {:?} at line {} col {}",
            j.classify(),
            j.line(),
            j.column()
        ),
        RepoError::Store(_) => "store".to_owned(),
        RepoError::WrongVaultKey => "wrong vault key".to_owned(),
    }
}

/// Encrypted persistence for model types. Requires an unlocked Vault Key.
pub struct Repository {
    store: Store,
    key: VaultKey,
    key_id: u32,
    /// True when the key was proven against the vault header (`VaultHeader::verify_key`).
    key_verified: bool,
}

impl Repository {
    /// The key was verified against the vault header, so every decrypt failure is corruption.
    pub fn new_verified(store: Store, key: VaultKey, key_id: u32) -> Self {
        Self {
            store,
            key,
            key_id,
            key_verified: true,
        }
    }

    /// The key is unproven; a load where nothing decrypts is treated as a wrong key.
    pub fn new_unverified(store: Store, key: VaultKey, key_id: u32) -> Self {
        Self {
            store,
            key,
            key_id,
            key_verified: false,
        }
    }

    /// Gives the store back, dropping (and zeroizing) the key.
    pub fn into_store(self) -> Store {
        self.store
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut Store {
        &mut self.store
    }

    pub fn save_node(&mut self, node: &Node, now_ms: i64) -> Result<(), RepoError> {
        self.put(node.id, RTYPE_NODE, node, now_ms)
    }

    pub fn save_credential(
        &mut self,
        credential: &Credential,
        now_ms: i64,
    ) -> Result<(), RepoError> {
        self.put(credential.id, RTYPE_CREDENTIAL, credential, now_ms)
    }

    pub fn load_credential(&self, id: Uuid) -> Result<Option<Credential>, RepoError> {
        match self.store.get(id)? {
            Some(row) if row.rtype == RTYPE_CREDENTIAL && !row.deleted => {
                Ok(Some(self.decrypt(&row)?))
            }
            _ => Ok(None),
        }
    }

    /// Decrypts every node. Unreadable rows are quarantined, newer-schema rows skipped.
    ///
    /// For an unverified key only: if every attempted row fails to decrypt and
    /// none succeeds, the key is assumed wrong (the guard is skipped for keys
    /// verified against the vault header): returns [`RepoError::WrongVaultKey`] and quarantines nothing.
    pub fn load_tree(&mut self, now_ms: i64) -> Result<LoadedTree, RepoError> {
        let (nodes, counts) = self.load_rows::<Node>(RTYPE_NODE, now_ms, |n| n.id)?;
        let mut tree = Tree::new();
        for node in nodes {
            tree.upsert(node);
        }
        Ok(LoadedTree {
            tree,
            quarantined: counts.quarantined,
            newer_schema: counts.newer_schema,
            unreadable: counts.unreadable,
        })
    }

    /// Decrypts every live credential, with the same rules as [`Self::load_tree`].
    pub fn load_credentials(&mut self, now_ms: i64) -> Result<LoadedCredentials, RepoError> {
        let (credentials, counts) =
            self.load_rows::<Credential>(RTYPE_CREDENTIAL, now_ms, |c| c.id)?;
        Ok(LoadedCredentials {
            credentials,
            quarantined: counts.quarantined,
            newer_schema: counts.newer_schema,
            unreadable: counts.unreadable,
        })
    }

    /// Every live trusted host key, with the same quarantine rules as [`Self::load_tree`].
    pub fn load_known_hosts(&mut self, now_ms: i64) -> Result<Vec<KnownHost>, RepoError> {
        let (hosts, _) = self.load_rows::<KnownHost>(RTYPE_KNOWN_HOST, now_ms, |k| k.id)?;
        Ok(hosts)
    }

    /// The trusted key for `(host, port)`, if any. `host` is normalized first.
    pub fn find_known_host(
        &mut self,
        host: &str,
        port: u16,
        now_ms: i64,
    ) -> Result<Option<KnownHost>, RepoError> {
        Ok(self
            .load_known_hosts(now_ms)?
            .into_iter()
            .find(|k| k.matches(host, port)))
    }

    /// Trusts a key for `(host, port)`, replacing any key already trusted there
    /// (the record keeps its id, so sync sees an update, not a new record).
    pub fn trust_host(
        &mut self,
        host: &str,
        port: u16,
        key_type: &str,
        fingerprint: &str,
        now_ms: i64,
    ) -> Result<KnownHost, RepoError> {
        let mut record = KnownHost::new(host, port, key_type, fingerprint, now_ms);
        if let Some(existing) = self.find_known_host(host, port, now_ms)? {
            record.id = existing.id;
        }
        self.put(record.id, RTYPE_KNOWN_HOST, &record, now_ms)?;
        Ok(record)
    }

    pub fn forget_known_host(&mut self, id: Uuid, now_ms: i64) -> Result<(), RepoError> {
        self.delete_record(id, RTYPE_KNOWN_HOST, now_ms)
    }

    /// Every live insecure-connection acknowledgement, with the same quarantine rules as [`Self::load_tree`].
    pub fn load_insecure_acks(&mut self, now_ms: i64) -> Result<Vec<InsecureAck>, RepoError> {
        let (acks, _) = self.load_rows::<InsecureAck>(RTYPE_INSECURE_ACK, now_ms, |a| a.id)?;
        Ok(acks)
    }

    /// The acknowledgement of `kind` for `(host, port)`, if any.
    pub fn find_insecure_ack(
        &mut self,
        host: &str,
        port: u16,
        kind: InsecureKind,
        now_ms: i64,
    ) -> Result<Option<InsecureAck>, RepoError> {
        Ok(self
            .load_insecure_acks(now_ms)?
            .into_iter()
            .find(|a| a.matches(host, port, kind)))
    }

    /// Records the acknowledgement; acknowledging again keeps the existing record.
    pub fn ack_insecure(
        &mut self,
        host: &str,
        port: u16,
        protocol: Protocol,
        kind: InsecureKind,
        now_ms: i64,
    ) -> Result<InsecureAck, RepoError> {
        if let Some(existing) = self.find_insecure_ack(host, port, kind, now_ms)? {
            return Ok(existing);
        }
        let record = InsecureAck::new(host, port, protocol, kind, now_ms);
        self.put(record.id, RTYPE_INSECURE_ACK, &record, now_ms)?;
        Ok(record)
    }

    /// Every live pinned certificate, with the same quarantine rules as [`Self::load_tree`].
    pub fn load_pinned_certs(&mut self, now_ms: i64) -> Result<Vec<PinnedCert>, RepoError> {
        let (certs, _) = self.load_rows::<PinnedCert>(RTYPE_PINNED_CERT, now_ms, |c| c.id)?;
        Ok(certs)
    }

    /// The certificate pinned for `(host, port)`, if any. `host` is normalized first.
    pub fn find_pinned_cert(
        &mut self,
        host: &str,
        port: u16,
        now_ms: i64,
    ) -> Result<Option<PinnedCert>, RepoError> {
        Ok(self
            .load_pinned_certs(now_ms)?
            .into_iter()
            .find(|c| c.matches(host, port)))
    }

    /// Pins a certificate for `(host, port)`, replacing any pinned there (the
    /// record keeps its id, so sync sees an update, not a new record).
    pub fn pin_cert(&mut self, cert: PinnedCert, now_ms: i64) -> Result<PinnedCert, RepoError> {
        let mut record = cert;
        record.host = KnownHost::normalize_host(&record.host);
        if let Some(existing) = self.find_pinned_cert(&record.host, record.port, now_ms)? {
            record.id = existing.id;
        }
        self.put(record.id, RTYPE_PINNED_CERT, &record, now_ms)?;
        Ok(record)
    }

    /// Replaces a record with a sync tombstone (empty envelope, `deleted = true`) and queues it.
    pub fn delete_record(&mut self, id: Uuid, rtype: &str, now_ms: i64) -> Result<(), RepoError> {
        let row = RecordRow {
            id,
            rtype: rtype.to_owned(),
            schema: SCHEMA_VERSION,
            envelope: Vec::new(),
            deleted: true,
            remote_version: None,
        };
        self.store.put_local(&row, now_ms)?;
        Ok(())
    }

    fn load_rows<T: DeserializeOwned>(
        &mut self,
        rtype: &str,
        now_ms: i64,
        id_of: fn(&T) -> Uuid,
    ) -> Result<(Vec<T>, LoadCounts), RepoError> {
        let mut counts = LoadCounts::default();
        let mut items = Vec::new();
        // Pass 1: classify every row without mutating the store.
        let mut failures: Vec<(Uuid, String)> = Vec::new();
        let mut decrypted = 0usize;
        let mut decrypt_failures = 0usize;
        for row in self.store.list_by_type(rtype)? {
            if row.deleted {
                continue;
            }
            if row.schema > SCHEMA_VERSION {
                counts.newer_schema += 1;
                continue;
            }
            match self.decrypt::<T>(&row) {
                Ok(item) if id_of(&item) == row.id => {
                    decrypted += 1;
                    items.push(item);
                }
                Ok(_) => {
                    decrypted += 1;
                    failures.push((row.id, "record id mismatch".to_owned()));
                }
                Err(RepoError::Vault(
                    VaultError::UnsupportedVersion(_) | VaultError::WrongKeyId { .. },
                )) => counts.unreadable += 1,
                Err(e) => {
                    match &e {
                        RepoError::Vault(VaultError::Decrypt) => decrypt_failures += 1,
                        // A parse failure means the AEAD opened: the key is right.
                        RepoError::Json(_) => decrypted += 1,
                        _ => {}
                    }
                    failures.push((row.id, quarantine_reason(&e)));
                }
            }
        }
        if !self.key_verified && decrypt_failures > 0 && decrypted == 0 {
            return Err(RepoError::WrongVaultKey);
        }
        // Pass 2: quarantine the failures.
        for (id, reason) in failures {
            self.store.quarantine(id, &reason, now_ms)?;
            counts.quarantined += 1;
        }
        Ok((items, counts))
    }

    fn put<T: Serialize>(
        &mut self,
        id: Uuid,
        rtype: &str,
        value: &T,
        now_ms: i64,
    ) -> Result<(), RepoError> {
        let plaintext = Zeroizing::new(serde_json::to_vec(value)?);
        let aad = RecordAad {
            record_id: id,
            record_type: rtype,
            schema_version: SCHEMA_VERSION,
        };
        let envelope = seal(&self.key, self.key_id, &aad, &plaintext)?;
        let row = RecordRow {
            id,
            rtype: rtype.to_owned(),
            schema: SCHEMA_VERSION,
            envelope: envelope.to_bytes(),
            deleted: false,
            remote_version: None,
        };
        self.store.put_local(&row, now_ms)?;
        Ok(())
    }

    fn decrypt<T: DeserializeOwned>(&self, row: &RecordRow) -> Result<T, RepoError> {
        let envelope = Envelope::from_bytes(&row.envelope)?;
        let aad = RecordAad {
            record_id: row.id,
            record_type: &row.rtype,
            schema_version: row.schema,
        };
        let plaintext = open(&self.key, self.key_id, &aad, &envelope)?;
        Ok(serde_json::from_slice(&plaintext)?)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use halo_core_model::{CredentialSecret, Endpoint, Protocol, ProtocolSettings, SecretText};

    fn repo() -> Repository {
        Repository::new_unverified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1)
    }

    fn sample_tree() -> (Node, Node) {
        let folder = Node::new_folder("Prod", None, "V");
        let mut host = Node::new_host("very-secret-hostname", Some(folder.id), "V", "10.99.4.21");
        host.as_host_mut()
            .unwrap()
            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Ssh)));
        (folder, host)
    }

    #[test]
    fn tree_roundtrips_through_encryption() {
        let mut r = repo();
        let (folder, host) = sample_tree();
        r.save_node(&folder, 1).unwrap();
        r.save_node(&host, 2).unwrap();
        let loaded = r.load_tree(3).unwrap();
        assert_eq!(loaded.quarantined, 0);
        assert_eq!(loaded.newer_schema, 0);
        assert_eq!(loaded.tree.len(), 2);
        assert_eq!(loaded.tree.get(host.id), Some(&host));
    }

    #[test]
    fn stored_bytes_contain_no_plaintext() {
        let mut r = repo();
        let (_, host) = sample_tree();
        r.save_node(&host, 1).unwrap();
        let row = r.store().get(host.id).unwrap().unwrap();
        let needle = b"very-secret-hostname";
        assert!(!row.envelope.windows(needle.len()).any(|w| w == needle));
        assert_eq!(row.rtype, RTYPE_NODE);
        assert_eq!(row.schema, SCHEMA_VERSION);
    }

    #[test]
    fn saving_queues_for_sync() {
        let mut r = repo();
        let (folder, _) = sample_tree();
        r.save_node(&folder, 1).unwrap();
        assert_eq!(r.store().outbox(10).unwrap(), vec![folder.id]);
    }

    #[test]
    fn credential_roundtrips() {
        let mut r = repo();
        let c = Credential {
            id: Uuid::new_v4(),
            name: "root-key".into(),
            username: "root".into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new("hunter2"),
            },
        };
        r.save_credential(&c, 1).unwrap();
        assert_eq!(r.load_credential(c.id).unwrap(), Some(c));
        assert_eq!(r.load_credential(Uuid::new_v4()).unwrap(), None);
    }

    #[test]
    fn corrupt_record_is_quarantined_not_deleted() {
        let mut r = repo();
        let (folder, host) = sample_tree();
        r.save_node(&folder, 1).unwrap();
        // An intact row proves the key is right, so the corrupt one is quarantined.
        r.save_node(&host, 1).unwrap();
        let mut row = r.store().get(folder.id).unwrap().unwrap();
        let last = row.envelope.len() - 1;
        row.envelope[last] ^= 0xFF;
        r.store_mut().put_local(&row, 2).unwrap();

        let loaded = r.load_tree(3).unwrap();
        assert_eq!(loaded.quarantined, 1);
        assert_eq!(loaded.tree.len(), 1);
        assert!(loaded.tree.get(host.id).is_some());
        let q = r.store().quarantined().unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].id, folder.id);
    }

    #[test]
    fn wrong_key_quarantines_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.sqlite");
        let (folder, host) = sample_tree();
        {
            let mut a =
                Repository::new_unverified(Store::open(&path).unwrap(), VaultKey::generate(), 1);
            a.save_node(&folder, 1).unwrap();
            a.save_node(&host, 2).unwrap();
        }
        let mut b =
            Repository::new_unverified(Store::open(&path).unwrap(), VaultKey::generate(), 1);
        assert!(matches!(b.load_tree(3), Err(RepoError::WrongVaultKey)));
        assert!(b.store().quarantined().unwrap().is_empty());
        assert!(b.store().get(folder.id).unwrap().is_some());
        assert!(b.store().get(host.id).unwrap().is_some());
    }

    #[test]
    fn envelope_moved_to_another_id_is_quarantined() {
        let mut r = repo();
        let (folder, host) = sample_tree();
        r.save_node(&folder, 1).unwrap();
        r.save_node(&host, 2).unwrap();
        let folder_row = r.store().get(folder.id).unwrap().unwrap();
        let mut host_row = r.store().get(host.id).unwrap().unwrap();
        host_row.envelope = folder_row.envelope;
        r.store_mut().put_local(&host_row, 3).unwrap();

        let loaded = r.load_tree(4).unwrap();
        assert_eq!(loaded.quarantined, 1);
        assert!(loaded.tree.get(folder.id).is_some());
        assert!(loaded.tree.get(host.id).is_none());
    }

    #[test]
    fn newer_schema_records_are_left_alone() {
        let mut r = repo();
        let (folder, _) = sample_tree();
        r.save_node(&folder, 1).unwrap();
        let mut row = r.store().get(folder.id).unwrap().unwrap();
        row.schema = SCHEMA_VERSION + 1;
        r.store_mut().put_local(&row, 2).unwrap();

        let loaded = r.load_tree(3).unwrap();
        assert_eq!(loaded.newer_schema, 1);
        assert_eq!(loaded.quarantined, 0);
        assert!(r.store().get(folder.id).unwrap().is_some());
    }

    fn seal_row(key: &VaultKey, key_id: u32, id: Uuid, payload: &[u8]) -> RecordRow {
        let aad = RecordAad {
            record_id: id,
            record_type: RTYPE_NODE,
            schema_version: SCHEMA_VERSION,
        };
        RecordRow {
            id,
            rtype: RTYPE_NODE.to_owned(),
            schema: SCHEMA_VERSION,
            envelope: seal(key, key_id, &aad, payload).unwrap().to_bytes(),
            deleted: false,
            remote_version: None,
        }
    }

    #[test]
    fn parse_failure_reason_contains_no_plaintext() {
        let mut r = Repository::new_unverified(
            Store::open_in_memory().unwrap(),
            VaultKey::from_bytes([7; 32]),
            1,
        );
        let id = Uuid::new_v4();
        let row = seal_row(
            &VaultKey::from_bytes([7; 32]),
            1,
            id,
            br#"{"name":"very-secret-hostname"}"#,
        );
        r.store_mut().put_local(&row, 1).unwrap();
        let loaded = r.load_tree(2).unwrap();
        assert_eq!(loaded.quarantined, 1);
        let q = r.store().quarantined().unwrap();
        assert!(q[0].reason.starts_with("parse:"), "{}", q[0].reason);
        assert!(!q[0].reason.contains("very-secret-hostname"));
    }

    #[test]
    fn tombstones_are_skipped() {
        let mut r = repo();
        let (folder, _) = sample_tree();
        r.save_node(&folder, 1).unwrap();
        let mut row = r.store().get(folder.id).unwrap().unwrap();
        row.deleted = true;
        r.store_mut().put_local(&row, 2).unwrap();
        let loaded = r.load_tree(3).unwrap();
        assert_eq!(loaded.quarantined, 0);
        assert!(loaded.tree.is_empty());
        assert!(r.store().get(folder.id).unwrap().is_some());

        let c = Credential {
            id: Uuid::new_v4(),
            name: "k".into(),
            username: "u".into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new("pw"),
            },
        };
        r.save_credential(&c, 4).unwrap();
        let mut crow = r.store().get(c.id).unwrap().unwrap();
        crow.deleted = true;
        r.store_mut().put_local(&crow, 5).unwrap();
        assert_eq!(r.load_credential(c.id).unwrap(), None);
    }

    #[test]
    fn wrong_key_id_rows_are_left_untouched() {
        let mut r = Repository::new_unverified(
            Store::open_in_memory().unwrap(),
            VaultKey::from_bytes([7; 32]),
            1,
        );
        let id = Uuid::new_v4();
        let row = seal_row(&VaultKey::from_bytes([7; 32]), 2, id, b"{}");
        r.store_mut().put_local(&row, 1).unwrap();
        let loaded = r.load_tree(2).unwrap();
        assert_eq!(loaded.unreadable, 1);
        assert_eq!(loaded.quarantined, 0);
        assert!(r.store().get(id).unwrap().is_some());
    }
}

#[cfg(test)]
mod key_verification_tests {
    use super::*;

    fn sealed_row(key: &VaultKey, plaintext: &[u8]) -> RecordRow {
        let id = Uuid::new_v4();
        let aad = RecordAad {
            record_id: id,
            record_type: RTYPE_NODE,
            schema_version: SCHEMA_VERSION,
        };
        RecordRow {
            id,
            rtype: RTYPE_NODE.to_owned(),
            schema: SCHEMA_VERSION,
            envelope: seal(key, 1, &aad, plaintext).unwrap().to_bytes(),
            deleted: false,
            remote_version: None,
        }
    }

    #[test]
    fn verified_key_quarantines_even_when_every_row_fails() {
        let mut r = Repository::new_verified(
            Store::open_in_memory().unwrap(),
            VaultKey::from_bytes([1; 32]),
            1,
        );
        let foreign = sealed_row(&VaultKey::from_bytes([2; 32]), b"{}");
        r.store_mut().put_local(&foreign, 1).unwrap();
        let loaded = r.load_tree(2).unwrap();
        assert_eq!(loaded.quarantined, 1);
    }

    #[test]
    fn parse_failure_counts_as_decrypted_for_the_guard() {
        let mut r = Repository::new_unverified(
            Store::open_in_memory().unwrap(),
            VaultKey::from_bytes([3; 32]),
            1,
        );
        let parse_fail = sealed_row(&VaultKey::from_bytes([3; 32]), b"{\"not\":\"a node\"}");
        let wrong_key = sealed_row(&VaultKey::from_bytes([4; 32]), b"{}");
        r.store_mut().put_local(&parse_fail, 1).unwrap();
        r.store_mut().put_local(&wrong_key, 2).unwrap();
        let loaded = r.load_tree(3).unwrap();
        assert_eq!(loaded.quarantined, 2);
    }

    #[test]
    fn into_store_returns_the_store() {
        let r =
            Repository::new_unverified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1);
        let store = r.into_store();
        assert_eq!(store.quarantine_count().unwrap(), 0);
    }
}

#[cfg(test)]
mod delete_and_credential_tests {
    use super::*;
    use halo_core_model::{CredentialSecret, SecretText};

    fn cred(name: &str) -> Credential {
        Credential {
            id: Uuid::new_v4(),
            name: name.into(),
            username: "admin".into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new("pw"),
            },
        }
    }

    #[test]
    fn delete_record_tombstones_and_queues() {
        let mut r =
            Repository::new_verified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1);
        let node = Node::new_folder("Prod", None, "V");
        r.save_node(&node, 1).unwrap();
        r.store_mut().mark_pushed(node.id, "v1").unwrap();
        r.delete_record(node.id, RTYPE_NODE, 2).unwrap();
        let row = r.store().get(node.id).unwrap().unwrap();
        assert!(row.deleted);
        assert!(row.envelope.is_empty());
        assert_eq!(row.remote_version.as_deref(), Some("v1"));
        assert_eq!(r.store().outbox(10).unwrap(), vec![node.id]);
        assert!(r.load_tree(3).unwrap().tree.is_empty());
    }

    #[test]
    fn load_credentials_returns_live_credentials() {
        let mut r =
            Repository::new_verified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1);
        let (a, b) = (cred("a"), cred("b"));
        r.save_credential(&a, 1).unwrap();
        r.save_credential(&b, 2).unwrap();
        r.delete_record(b.id, RTYPE_CREDENTIAL, 3).unwrap();
        let loaded = r.load_credentials(4).unwrap();
        assert_eq!(loaded.credentials, vec![a]);
        assert_eq!(loaded.quarantined, 0);
    }

    #[test]
    fn corrupt_credential_is_quarantined() {
        let mut r =
            Repository::new_verified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1);
        let a = cred("a");
        r.save_credential(&a, 1).unwrap();
        let mut row = r.store().get(a.id).unwrap().unwrap();
        let last = row.envelope.len() - 1;
        row.envelope[last] ^= 0xFF;
        r.store_mut().put_local(&row, 2).unwrap();
        let loaded = r.load_credentials(3).unwrap();
        assert!(loaded.credentials.is_empty());
        assert_eq!(loaded.quarantined, 1);
    }
}

#[cfg(test)]
mod known_host_tests {
    use super::*;

    fn repo() -> Repository {
        Repository::new_unverified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1)
    }

    #[test]
    fn known_hosts_are_found_replaced_and_forgotten() {
        let mut r = repo();
        assert_eq!(r.find_known_host("db01", 22, 1).unwrap(), None);
        let first = r
            .trust_host("DB01", 22, "ssh-ed25519", "SHA256:old", 1)
            .unwrap();
        let found = r.find_known_host("db01", 22, 2).unwrap().unwrap();
        assert_eq!(found, first);
        assert_eq!(r.find_known_host("db01", 2222, 2).unwrap(), None);

        let second = r
            .trust_host("db01", 22, "ssh-rsa", "SHA256:new", 3)
            .unwrap();
        assert_eq!(second.id, first.id, "replacing keeps the record id");
        let hosts = r.load_known_hosts(4).unwrap();
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].fingerprint, "SHA256:new");

        r.forget_known_host(first.id, 5).unwrap();
        assert_eq!(r.find_known_host("db01", 22, 6).unwrap(), None);
    }

    #[test]
    fn known_hosts_are_encrypted_at_rest() {
        let mut r = repo();
        let k = r
            .trust_host("very-secret-host", 22, "ssh-ed25519", "SHA256:abc", 1)
            .unwrap();
        let row = r.store().get(k.id).unwrap().unwrap();
        assert_eq!(row.rtype, RTYPE_KNOWN_HOST);
        let needle = b"very-secret-host";
        assert!(!row.envelope.windows(needle.len()).any(|w| w == needle));
    }
}

#[cfg(test)]
mod insecure_ack_tests {
    use super::*;

    fn repo() -> Repository {
        Repository::new_unverified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1)
    }

    #[test]
    fn acks_are_found_by_kind_and_stored_once() {
        let mut r = repo();
        let kind = InsecureKind::Unencrypted;
        assert_eq!(
            r.find_insecure_ack("mac-mini", 5900, kind, 1).unwrap(),
            None
        );
        let first = r
            .ack_insecure("Mac-Mini", 5900, Protocol::ScreenSharing, kind, 1)
            .unwrap();
        let again = r
            .ack_insecure("mac-mini", 5900, Protocol::ScreenSharing, kind, 2)
            .unwrap();
        assert_eq!(again, first, "acknowledging twice keeps one record");
        assert_eq!(r.load_insecure_acks(3).unwrap().len(), 1);
        assert_eq!(
            r.find_insecure_ack("mac-mini", 5900, kind, 3).unwrap(),
            Some(first.clone())
        );
        assert_eq!(
            r.find_insecure_ack("mac-mini", 5900, InsecureKind::NoPassword, 3)
                .unwrap(),
            None
        );
        let row = r.store().get(first.id).unwrap().unwrap();
        assert_eq!(row.rtype, RTYPE_INSECURE_ACK);
        assert!(!row.envelope.windows(8).any(|w| w == b"mac-mini"));
    }
}

#[cfg(test)]
mod pinned_cert_tests {
    use super::*;

    fn repo() -> Repository {
        Repository::new_unverified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1)
    }

    #[test]
    fn pins_are_found_and_replaced_in_place() {
        let mut r = repo();
        assert_eq!(r.find_pinned_cert("pc01", 3389, 1).unwrap(), None);
        let first = r
            .pin_cert(
                PinnedCert::new("PC01", 3389, Protocol::Rdp, "AA:01", "CN=pc01", 100, 1),
                1,
            )
            .unwrap();
        assert_eq!(
            r.find_pinned_cert("pc01", 3389, 2).unwrap(),
            Some(first.clone())
        );
        assert_eq!(r.find_pinned_cert("pc01", 3390, 2).unwrap(), None);
        let renewed = r
            .pin_cert(
                PinnedCert::new("pc01", 3389, Protocol::Rdp, "BB:02", "CN=pc01", 200, 3),
                3,
            )
            .unwrap();
        assert_eq!(renewed.id, first.id, "a new pin replaces the old record");
        assert_eq!(r.load_pinned_certs(4).unwrap(), vec![renewed.clone()]);
        let row = r.store().get(first.id).unwrap().unwrap();
        assert_eq!(row.rtype, RTYPE_PINNED_CERT);
        assert!(!row.envelope.windows(4).any(|w| w == b"pc01"));
    }
}

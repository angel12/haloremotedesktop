use halo_core_model::{Credential, Node, Tree, SCHEMA_VERSION};
use halo_core_vault::{open, seal, Envelope, RecordAad, VaultError, VaultKey};
use serde::de::DeserializeOwned;
use serde::Serialize;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{RecordRow, Store, StoreError};

pub const RTYPE_NODE: &str = "node";
pub const RTYPE_CREDENTIAL: &str = "credential";

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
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
    }
}

/// Encrypted persistence for model types. Requires an unlocked Vault Key.
pub struct Repository {
    store: Store,
    key: VaultKey,
    key_id: u32,
}

impl Repository {
    pub fn new(store: Store, key: VaultKey, key_id: u32) -> Self {
        Self { store, key, key_id }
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
    pub fn load_tree(&mut self, now_ms: i64) -> Result<LoadedTree, RepoError> {
        let mut out = LoadedTree::default();
        for row in self.store.list_by_type(RTYPE_NODE)? {
            if row.deleted {
                continue;
            }
            if row.schema > SCHEMA_VERSION {
                out.newer_schema += 1;
                continue;
            }
            match self.decrypt::<Node>(&row) {
                Ok(node) if node.id == row.id => out.tree.upsert(node),
                Ok(_) => {
                    self.store
                        .quarantine(row.id, "record id mismatch", now_ms)?;
                    out.quarantined += 1;
                }
                Err(RepoError::Vault(
                    VaultError::UnsupportedVersion(_) | VaultError::WrongKeyId { .. },
                )) => out.unreadable += 1,
                Err(e) => {
                    self.store
                        .quarantine(row.id, &quarantine_reason(&e), now_ms)?;
                    out.quarantined += 1;
                }
            }
        }
        Ok(out)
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
        Repository::new(Store::open_in_memory().unwrap(), VaultKey::generate(), 1)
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
        let (folder, _) = sample_tree();
        r.save_node(&folder, 1).unwrap();
        let mut row = r.store().get(folder.id).unwrap().unwrap();
        let last = row.envelope.len() - 1;
        row.envelope[last] ^= 0xFF;
        r.store_mut().put_local(&row, 2).unwrap();

        let loaded = r.load_tree(3).unwrap();
        assert_eq!(loaded.quarantined, 1);
        assert!(loaded.tree.is_empty());
        let q = r.store().quarantined().unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].id, folder.id);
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
        let mut r = Repository::new(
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
        let mut r = Repository::new(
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

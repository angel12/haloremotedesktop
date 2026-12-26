use halo_core_model::{
    node_schema, Credential, InsecureAck, InsecureKind, KnownHost, Node, OverlayEntry, PinnedCert,
    Protocol, Tree, VaultSettings, BASE_SCHEMA_VERSION, CREDENTIAL_KEYED_SCHEMA_VERSION,
    SCHEMA_VERSION, VAULT_SETTINGS_SCHEMA_VERSION,
};
use halo_core_sync::{
    stamp, Clock, Hlc, Payload, Rules, CREDENTIAL_RULES, NODE_RULES, SETTINGS_RULES, TRUST_RULES,
};
use std::collections::{HashMap, HashSet};

use halo_core_vault::{
    open, seal, unwrap_credential_key, wrap_credential_key, Envelope, RecordAad, VaultError,
    VaultKey, CAK_DERIVED_KEY_ID,
};
use serde::de::DeserializeOwned;
use serde::Deserialize as _;
use serde::Serialize;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::apply::is_vault_record;
use crate::keyed_credential::{self, KeyedFrame};
use crate::keys::VaultKeys;
use crate::sync::{new_device_id, META_DEVICE_ID};
use crate::{RecordRow, Store, StoreError};

pub const RTYPE_NODE: &str = "node";
pub const RTYPE_CREDENTIAL: &str = "credential";
pub const RTYPE_KNOWN_HOST: &str = "known_host";
pub const RTYPE_INSECURE_ACK: &str = "insecure_ack";
pub const RTYPE_PINNED_CERT: &str = "pinned_cert";
pub const RTYPE_VAULT_SETTINGS: &str = "vault_settings";
/// A member's private sign-in for a host, sealed under their Personal Key.
pub const RTYPE_OVERLAY: &str = "overlay";

/// The envelope `key_id` of every overlay (the Personal Key has no rotation).
const OVERLAY_KEY_ID: u32 = 0;

/// The one vault-settings record's fixed id. Every vault has its own store
/// (and its own sync zone), so a constant is enough; it also makes two
/// devices that both set a name before syncing edit the same record and
/// merge instead of creating duplicates. Next to the header's `...0001`.
pub const VAULT_SETTINGS_RECORD_ID: Uuid = Uuid::from_u128(0x4a1d0000_0000_4000_8000_000000000002);

pub(crate) const META_HLC_LAST: &str = "hlc_last";

/// How a record type splits into merge units.
pub fn rules_for(rtype: &str) -> &'static Rules {
    match rtype {
        RTYPE_NODE => &NODE_RULES,
        RTYPE_CREDENTIAL => &CREDENTIAL_RULES,
        RTYPE_VAULT_SETTINGS => &SETTINGS_RULES,
        // Only the owner writes an overlay: the newest copy wins whole.
        RTYPE_OVERLAY => &TRUST_RULES,
        _ => &TRUST_RULES,
    }
}

/// This device's clock, from `meta` (a random device id on first use).
fn load_clock(store: &mut Store) -> Result<Clock, StoreError> {
    let device = match store.meta_get(META_DEVICE_ID)? {
        Some(bytes) if bytes.len() == 4 => u32::from_le_bytes(bytes.try_into().expect("4 bytes")),
        _ => new_device_id(store)?,
    };
    let last = store
        .meta_get(META_HLC_LAST)?
        .and_then(|b| serde_json::from_slice::<Hlc>(&b).ok())
        .unwrap_or_default();
    Ok(Clock::new(device, last))
}

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error(transparent)]
    Clock(#[from] halo_core_sync::ClockExhausted),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("vault key does not match this store")]
    WrongVaultKey,
    /// Creating a credential needs the Credentials-All Key to wrap its new key.
    #[error("creating a credential needs access to all credentials")]
    NeedsAllCredentials,
    /// Overlays are sealed under the Personal Key, which this device doesn't hold.
    #[error("no personal key")]
    NoPersonalKey,
    #[error("record {0} was written by a newer version of Halo")]
    NewerSchema(Uuid),
    /// A live record that can't be re-encrypted for a rotation (unknown type,
    /// newer schema, or sealed under a key this device lacks).
    #[error("record {0} can't be re-encrypted")]
    Unresealable(Uuid),
}

/// One record re-encrypted by [`Repository::reseal_for_rotation`], ready to stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResealedRecord {
    pub id: Uuid,
    pub rtype: String,
    pub schema: u32,
    /// The backend version of the stored row this was resealed from.
    pub from_version: Option<Vec<u8>>,
    pub envelope: Vec<u8>,
}

/// What one [`Repository::migrate_credentials`] batch did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MigrateReport {
    /// Credentials re-sealed into the keyed format by this call.
    pub migrated: usize,
    /// Readable old-format credentials still waiting.
    pub remaining: usize,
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
pub(crate) fn quarantine_reason(e: &RepoError) -> String {
    match e {
        RepoError::Vault(v) => format!("decrypt: {v}"),
        RepoError::Json(j) => format!(
            "parse: {:?} at line {} col {}",
            j.classify(),
            j.line(),
            j.column()
        ),
        RepoError::Clock(_) => "clock exhausted".to_owned(),
        RepoError::Store(_) => "store".to_owned(),
        RepoError::WrongVaultKey => "wrong vault key".to_owned(),
        RepoError::NeedsAllCredentials => "needs all credentials".to_owned(),
        RepoError::NoPersonalKey => "no personal key".to_owned(),
        RepoError::NewerSchema(_) => "newer record schema".to_owned(),
        RepoError::Unresealable(_) => "unresealable".to_owned(),
    }
}

/// A record to save with [`Repository::save_batch`].
pub enum NewRecord<'a> {
    Node(&'a Node),
    Credential(&'a Credential),
    KnownHost(&'a KnownHost),
    PinnedCert(&'a PinnedCert),
    InsecureAck(&'a InsecureAck),
}

impl NewRecord<'_> {
    fn parts(&self) -> Result<(Uuid, &'static str, Payload), RepoError> {
        Ok(match self {
            Self::Node(v) => (v.id, RTYPE_NODE, Payload::from_record(*v)?),
            Self::Credential(v) => (v.id, RTYPE_CREDENTIAL, Payload::from_record(*v)?),
            Self::KnownHost(v) => (v.id, RTYPE_KNOWN_HOST, Payload::from_record(*v)?),
            Self::PinnedCert(v) => (v.id, RTYPE_PINNED_CERT, Payload::from_record(*v)?),
            Self::InsecureAck(v) => (v.id, RTYPE_INSECURE_ACK, Payload::from_record(*v)?),
        })
    }
}

/// Encrypted persistence for model types. Requires an unlocked Vault Key.
pub struct Repository {
    store: Store,
    /// Boxed: the key set is large and the repository sits inside enums.
    keys: Box<VaultKeys>,
    /// True when the key was proven against the vault header (`VaultHeader::verify_key`).
    key_verified: bool,
    /// Built from a bare Vault Key and no CAK yet: credentials are written in
    /// the old unkeyed format. Any other constructor means keyed credentials only.
    legacy_unkeyed: bool,
    pub(crate) clock: Clock,
}

impl Repository {
    /// The key was verified against the vault header, so every decrypt failure is corruption.
    /// Credentials stay in the old format until [`Self::with_cak`].
    pub fn new_verified(store: Store, key: VaultKey, key_id: u32) -> Self {
        Self::new(store, VaultKeys::new(key, key_id), true, true)
    }

    /// The key is unproven; a load where nothing decrypts is treated as a wrong key.
    /// Credentials stay in the old format until [`Self::with_cak`].
    pub fn new_unverified(store: Store, key: VaultKey, key_id: u32) -> Self {
        Self::new(store, VaultKeys::new(key, key_id), false, true)
    }

    /// A repository over the full key material of a (shared) vault. Credentials
    /// are keyed: creating one needs `keys.cak` ([`RepoError::NeedsAllCredentials`]).
    pub fn with_keys(store: Store, keys: VaultKeys, key_verified: bool) -> Self {
        Self::new(store, keys, key_verified, false)
    }

    fn new(mut store: Store, keys: VaultKeys, key_verified: bool, legacy_unkeyed: bool) -> Self {
        // A clock that can't be read or saved starts from zero with a fresh
        // device id: still correct, only less likely to win ties.
        let clock = load_clock(&mut store)
            .unwrap_or_else(|_| Clock::new(Uuid::new_v4().as_u128() as u32, Hlc::default()));
        Self {
            store,
            keys: Box::new(keys),
            key_verified,
            legacy_unkeyed,
            clock,
        }
    }

    /// Supplies the derived Credentials-All Key (`derive_cak`, id
    /// [`CAK_DERIVED_KEY_ID`]), enabling the keyed credential format.
    #[must_use]
    pub fn with_cak(mut self, cak: VaultKey) -> Self {
        self.keys.cak = Some((CAK_DERIVED_KEY_ID, cak));
        self.legacy_unkeyed = false;
        self
    }

    /// Swaps the key material, e.g. after a rotation committed. Stored rows
    /// must already be sealed under the new keys (see [`Self::rekey_local`], which
    /// does both).
    pub fn set_keys(&mut self, keys: VaultKeys) {
        *self.keys = keys;
        self.legacy_unkeyed = false;
    }

    pub fn keys(&self) -> &VaultKeys {
        &self.keys
    }

    pub fn key_id(&self) -> u32 {
        self.keys.key_id
    }

    /// The vault key, to verify a header that arrived from another device.
    pub fn key(&self) -> &VaultKey {
        &self.keys.vk
    }

    /// A clock reading for a local edit, persisted so it never repeats.
    pub fn tick(&mut self, now_ms: i64) -> Result<Hlc, RepoError> {
        let at = self.clock.tick(now_ms)?;
        self.store
            .meta_set(META_HLC_LAST, &serde_json::to_vec(&at)?)?;
        Ok(at)
    }

    /// Moves this device's clock past readings seen in merged records.
    pub fn observe(&mut self, payload: &Payload) -> Result<(), RepoError> {
        let before = self.clock.last();
        for h in payload.c.values() {
            self.clock.observe(*h);
        }
        if self.clock.last() != before {
            self.store
                .meta_set(META_HLC_LAST, &serde_json::to_vec(&self.clock.last())?)?;
        }
        Ok(())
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

    /// The vault's settings record, if one was ever saved.
    pub fn load_vault_settings(&self) -> Result<Option<VaultSettings>, RepoError> {
        match self.store.get(VAULT_SETTINGS_RECORD_ID)? {
            Some(row)
                if row.rtype == RTYPE_VAULT_SETTINGS
                    && !row.deleted
                    && row.schema <= SCHEMA_VERSION =>
            {
                Ok(Some(self.decrypt(&row)?))
            }
            _ => Ok(None),
        }
    }

    /// Saves the vault settings (field-wise clocks; unchanged saves queue nothing).
    pub fn save_vault_settings(
        &mut self,
        settings: &VaultSettings,
        now_ms: i64,
    ) -> Result<(), RepoError> {
        self.put(
            VAULT_SETTINGS_RECORD_ID,
            RTYPE_VAULT_SETTINGS,
            settings,
            now_ms,
        )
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

    /// The certificate pinned for `(host, port, protocol)`, if any. `host` is normalized first.
    pub fn find_pinned_cert(
        &mut self,
        host: &str,
        port: u16,
        protocol: Protocol,
        now_ms: i64,
    ) -> Result<Option<PinnedCert>, RepoError> {
        Ok(self
            .load_pinned_certs(now_ms)?
            .into_iter()
            .find(|c| c.matches(host, port, protocol)))
    }

    /// Pins a certificate for `(host, port, protocol)`, replacing any pinned there (the
    /// record keeps its id, so sync sees an update, not a new record).
    pub fn pin_cert(&mut self, cert: PinnedCert, now_ms: i64) -> Result<PinnedCert, RepoError> {
        let mut record = cert;
        record.host = KnownHost::normalize_host(&record.host);
        if let Some(existing) =
            self.find_pinned_cert(&record.host, record.port, record.protocol, now_ms)?
        {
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
            // Readable by every app that can read the sync format, so an
            // older device still applies the delete.
            schema: BASE_SCHEMA_VERSION,
            envelope: Vec::new(),
            deleted: true,
            version: None,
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
        self.load_rows_at_schema(rtype, now_ms, id_of, SCHEMA_VERSION)
    }

    fn load_rows_at_schema<T: DeserializeOwned>(
        &mut self,
        rtype: &str,
        now_ms: i64,
        id_of: fn(&T) -> Uuid,
        max_schema: u32,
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
            if row.schema > max_schema {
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
                    VaultError::UnsupportedVersion(_)
                    | VaultError::WrongKeyId { .. }
                    | VaultError::CredentialKeyUnavailable(_),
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

    /// Saves a local edit: stamps every unit that changed since the stored
    /// copy with one new clock reading, seals it and queues it. Saving an
    /// unchanged record only advances the local clock.
    fn put<T: Serialize>(
        &mut self,
        id: Uuid,
        rtype: &str,
        value: &T,
        now_ms: i64,
    ) -> Result<(), RepoError> {
        let payload = Payload::from_record(value)?;
        if let Some(row) = self.prepare_put(id, rtype, payload, now_ms)? {
            self.store.put_local(&row, now_ms)?;
        }
        Ok(())
    }

    /// Saves new records in one transaction: every record is written and
    /// queued for sync, or none is. For records that don't exist yet (fresh
    /// ids); an existing id is saved like any local edit.
    pub fn save_batch(&mut self, records: &[NewRecord<'_>], now_ms: i64) -> Result<(), RepoError> {
        let mut rows = Vec::with_capacity(records.len());
        for record in records {
            let (id, rtype, payload) = record.parts()?;
            rows.extend(self.prepare_put(id, rtype, payload, now_ms)?);
        }
        self.store.put_local_all(&rows, now_ms)?;
        Ok(())
    }

    /// The sealed row a local edit would write, or `None` if nothing changed.
    fn prepare_put(
        &mut self,
        id: Uuid,
        rtype: &str,
        mut payload: Payload,
        now_ms: i64,
    ) -> Result<Option<RecordRow>, RepoError> {
        let mut old = match self.store.get(id)? {
            Some(row) if !row.deleted => {
                // A skipped row can still be targeted by a fixed id, such as vault settings.
                if row.schema > SCHEMA_VERSION {
                    return Err(RepoError::NewerSchema(id));
                }
                match self.payload(&row) {
                    Ok(p) => Some(p),
                    // Never overwrite a keyed row this device can't open.
                    Err(e @ RepoError::Vault(VaultError::CredentialKeyUnavailable(_))) => {
                        return Err(e)
                    }
                    Err(_) => None,
                }
            }
            _ => None,
        };
        if let Some(previous) = &mut old {
            payload.c = std::mem::take(&mut previous.c);
        }
        let at = self.tick(now_ms)?;
        let changed = stamp(
            rules_for(rtype),
            old.as_ref().map(|p| &p.r),
            &payload.r,
            &mut payload.c,
            at,
        );
        if !changed && old.is_some() {
            return Ok(None);
        }
        Ok(Some(self.seal_payload(id, rtype, &payload)?))
    }

    /// Seals a payload as a row at the schema it needs (no version; the store keeps the old one).
    ///
    /// Credentials are written in the keyed format (see `keyed_credential`),
    /// reusing the CK of the stored row when it is keyed. With the CAK the CK
    /// is wrapped afresh; with only that CK the stored frame is kept as it is.
    /// A new credential without the CAK is [`RepoError::NeedsAllCredentials`].
    /// Overlays are sealed under the Personal Key.
    pub fn seal_payload(
        &self,
        id: Uuid,
        rtype: &str,
        payload: &Payload,
    ) -> Result<RecordRow, RepoError> {
        let held = (rtype == RTYPE_CREDENTIAL && !self.legacy_unkeyed)
            .then(|| self.stored_credential_key(id))
            .flatten();
        seal_row(&self.keys, self.legacy_unkeyed, id, rtype, payload, held)
    }

    /// The CK (and its stored frame) of the keyed row for `id`, so edits keep one CK per credential.
    fn stored_credential_key(&self, id: Uuid) -> Option<HeldCk> {
        let row = self.store.get(id).ok()??;
        self.held_credential_key(&row)
    }

    /// The CK (and frame) of a keyed credential `row`, when we can open it.
    fn held_credential_key(&self, row: &RecordRow) -> Option<HeldCk> {
        if row.deleted
            || row.rtype != RTYPE_CREDENTIAL
            || row.schema != CREDENTIAL_KEYED_SCHEMA_VERSION
        {
            return None;
        }
        let frame = KeyedFrame::parse(&row.envelope).ok()?;
        let ck = self.credential_key(row.id, &frame).ok()?;
        Some(HeldCk {
            ck,
            frame: Some((frame.cak_key_id, frame.wrapped_ck.to_vec())),
        })
    }

    /// [`Self::seal_payload`] for a merge of a local edit into the server's
    /// copy `server`: a credential keeps the CK (and frame) of the server's
    /// copy, which the other members hold, rather than ours. After a rotation
    /// the two can differ (the server's has a fresh CK).
    pub(crate) fn seal_merged(
        &self,
        server: &RecordRow,
        payload: &Payload,
    ) -> Result<RecordRow, RepoError> {
        let held = (server.rtype == RTYPE_CREDENTIAL && !self.legacy_unkeyed)
            .then(|| {
                self.held_credential_key(server)
                    .or_else(|| self.stored_credential_key(server.id))
            })
            .flatten();
        seal_row(
            &self.keys,
            self.legacy_unkeyed,
            server.id,
            &server.rtype,
            payload,
            held,
        )
    }

    /// The Credential Key of each live keyed credential in `ids`, to seal to a
    /// member with a Selected scope and to commit to in the log. Each is
    /// opened as when reading the credential: with our CAK, or the CK we were
    /// granted. A credential that is missing, deleted, in the old unkeyed
    /// format or unreadable with our keys is [`RepoError::Unresealable`].
    pub fn credential_keys(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, VaultKey>, RepoError> {
        let mut out = HashMap::new();
        for id in ids {
            let held = self
                .stored_credential_key(*id)
                .ok_or(RepoError::Unresealable(*id))?;
            out.insert(*id, held.ck);
        }
        Ok(out)
    }

    /// Opens a keyed frame's CK: with our CAK when its id matches the frame's,
    /// else with the CK we were granted for this credential.
    pub(crate) fn credential_key(
        &self,
        id: Uuid,
        frame: &KeyedFrame<'_>,
    ) -> Result<VaultKey, RepoError> {
        if let Some((cak_id, cak)) = &self.keys.cak {
            if *cak_id == frame.cak_key_id {
                return Ok(unwrap_credential_key(
                    cak,
                    frame.cak_key_id,
                    id,
                    frame.wrapped_ck,
                )?);
            }
        }
        match self.keys.cks.get(&id) {
            Some(ck) => Ok(ck.clone()),
            None => Err(VaultError::CredentialKeyUnavailable(frame.cak_key_id).into()),
        }
    }

    /// Opens a row into its record and clocks. Schema-1 rows have no clocks.
    ///
    /// Keyed credentials need the CAK or their CK; without either this fails
    /// with [`VaultError::CredentialKeyUnavailable`], which loads count as
    /// unreadable rather than quarantining the row. Overlays need the Personal
    /// Key and fail the same way (key id 0) without it.
    pub fn payload(&self, row: &RecordRow) -> Result<Payload, RepoError> {
        let aad = RecordAad {
            record_id: row.id,
            record_type: &row.rtype,
            schema_version: row.schema,
        };
        let plaintext = if row.rtype == RTYPE_OVERLAY {
            let Some(pk) = &self.keys.pk else {
                return Err(VaultError::CredentialKeyUnavailable(OVERLAY_KEY_ID).into());
            };
            let envelope = Envelope::from_bytes(&row.envelope)?;
            open(pk, OVERLAY_KEY_ID, &aad, &envelope)?
        } else if row.rtype == RTYPE_CREDENTIAL && row.schema == CREDENTIAL_KEYED_SCHEMA_VERSION {
            let frame = KeyedFrame::parse(&row.envelope)?;
            let ck = self.credential_key(row.id, &frame)?;
            let inner = Envelope::from_bytes(frame.inner)?;
            open(&ck, self.keys.key_id, &aad, &inner)?
        } else {
            let envelope = Envelope::from_bytes(&row.envelope)?;
            open(&self.keys.vk, self.keys.key_id, &aad, &envelope)?
        };
        if row.schema < 2 {
            Ok(Payload {
                r: serde_json::from_slice(&plaintext)?,
                c: Default::default(),
            })
        } else {
            Ok(serde_json::from_slice(&plaintext)?)
        }
    }

    /// Saves the sign-in this member keeps for `host_id`. An existing entry for
    /// the host is replaced; a new one gets a random record id (record ids are
    /// shared by the whole vault, so they must not be guessable from the host).
    /// Needs the Personal Key ([`RepoError::NoPersonalKey`]).
    pub fn save_overlay(
        &mut self,
        host_id: Uuid,
        credential: &Credential,
        now_ms: i64,
    ) -> Result<(), RepoError> {
        if self.keys.pk.is_none() {
            return Err(RepoError::NoPersonalKey);
        }
        let id = self
            .overlays_for_host(host_id)?
            .first()
            .map_or_else(Uuid::new_v4, |(id, _)| *id);
        let entry = OverlayEntry {
            host_id,
            credential: credential.clone(),
        };
        self.put(id, RTYPE_OVERLAY, &entry, now_ms)
    }

    /// Every sign-in this member saved. Empty without the Personal Key.
    pub fn load_overlays(&self) -> Result<Vec<OverlayEntry>, RepoError> {
        Ok(self
            .overlay_rows()?
            .into_iter()
            .map(|(_, _, entry)| entry)
            .collect())
    }

    /// The sign-in this member saved for `host_id`, if any.
    pub fn overlay_for_host(&self, host_id: Uuid) -> Result<Option<OverlayEntry>, RepoError> {
        Ok(self
            .overlays_for_host(host_id)?
            .into_iter()
            .next()
            .map(|(_, entry)| entry))
    }

    /// Deletes the sign-in saved for `host_id` (every entry for it, should two
    /// devices have created one each). Nothing saved is not an error.
    pub fn delete_overlay(&mut self, host_id: Uuid, now_ms: i64) -> Result<(), RepoError> {
        for (id, _) in self.overlays_for_host(host_id)? {
            self.delete_record(id, RTYPE_OVERLAY, now_ms)?;
        }
        Ok(())
    }

    /// The live overlay entries for a host, newest first, with their record ids.
    fn overlays_for_host(&self, host_id: Uuid) -> Result<Vec<(Uuid, OverlayEntry)>, RepoError> {
        Ok(self
            .overlay_rows()?
            .into_iter()
            .filter(|(_, _, entry)| entry.host_id == host_id)
            .map(|(id, _, entry)| (id, entry))
            .collect())
    }

    /// Readable live overlays as `(record id, clock, entry)`, newest first. Rows
    /// that can't be opened (no Personal Key, corrupt) are skipped.
    fn overlay_rows(&self) -> Result<Vec<(Uuid, Hlc, OverlayEntry)>, RepoError> {
        if self.keys.pk.is_none() {
            return Ok(Vec::new());
        }
        let mut found = Vec::new();
        for row in self.store.list_by_type(RTYPE_OVERLAY)? {
            if row.deleted || row.schema > SCHEMA_VERSION {
                continue;
            }
            let Ok(payload) = self.payload(&row) else {
                continue;
            };
            let Ok(entry) = OverlayEntry::deserialize(&payload.r) else {
                continue;
            };
            let at = payload.c.values().copied().max().unwrap_or_default();
            found.push((row.id, at, entry));
        }
        found.sort_by(|a, b| b.1.cmp(&a.1).then(b.0.cmp(&a.0)));
        Ok(found)
    }

    /// Re-encrypts every live non-overlay record for a rotation: under `new`'s
    /// VK and key id, with credentials keyed under `new`'s CAK. A credential gets
    /// its CK from `new_cks` when present (a fresh CK for what the departed
    /// could read), else keeps its CK. Content and clocks are unchanged and the
    /// store is not touched; stage the result, then [`Self::rekey_local`] once the
    /// commit lands. Overlays and tombstones are skipped.
    ///
    /// Needs the CAK in both key sets ([`RepoError::NeedsAllCredentials`] for
    /// `new`), and fails with [`RepoError::Unresealable`] on a live record it
    /// can't read or doesn't understand: rotating must never drop data.
    pub fn reseal_for_rotation(
        &self,
        new: &VaultKeys,
        new_cks: &HashMap<Uuid, VaultKey>,
    ) -> Result<Vec<ResealedRecord>, RepoError> {
        self.reseal_records_for_rotation(new, new_cks, None)
    }

    /// [`Self::reseal_for_rotation`] for the records in `only` (every one when
    /// `None`): the restage after the server reports records that changed
    /// since they were staged. Ids that aren't live records here are left out.
    pub fn reseal_records_for_rotation(
        &self,
        new: &VaultKeys,
        new_cks: &HashMap<Uuid, VaultKey>,
        only: Option<&HashSet<Uuid>>,
    ) -> Result<Vec<ResealedRecord>, RepoError> {
        if new.cak.is_none() {
            return Err(RepoError::NeedsAllCredentials);
        }
        let mut out = Vec::new();
        for row in self.store.all_records()? {
            if row.deleted
                || row.rtype == RTYPE_OVERLAY
                || only.is_some_and(|ids| !ids.contains(&row.id))
            {
                continue;
            }
            if row.schema > SCHEMA_VERSION || !is_vault_record(&row.rtype) {
                return Err(RepoError::Unresealable(row.id));
            }
            let payload = match self.payload(&row) {
                Ok(p) => p,
                Err(RepoError::Vault(
                    VaultError::CredentialKeyUnavailable(_) | VaultError::UnsupportedVersion(_),
                )) => return Err(RepoError::Unresealable(row.id)),
                Err(e) => return Err(e),
            };
            let held = if row.rtype == RTYPE_CREDENTIAL {
                let ck = match new_cks.get(&row.id) {
                    Some(ck) => Some(ck.clone()),
                    None if row.schema == CREDENTIAL_KEYED_SCHEMA_VERSION => {
                        let frame = KeyedFrame::parse(&row.envelope)?;
                        Some(self.credential_key(row.id, &frame)?)
                    }
                    None => None,
                };
                ck.map(|ck| HeldCk { ck, frame: None })
            } else {
                None
            };
            let sealed = seal_row(new, false, row.id, &row.rtype, &payload, held)?;
            out.push(ResealedRecord {
                id: row.id,
                rtype: row.rtype,
                schema: sealed.schema,
                from_version: row.version,
                envelope: sealed.envelope,
            });
        }
        Ok(out)
    }

    /// Moves every stored record to the new keys after a rotation committed
    /// (ours, or another Manager's that this member now follows), and installs
    /// them, in one transaction together with `meta` (the new grant and log
    /// the vault reopens from, and the like): a crash leaves either the old
    /// keys with the old rows or the new keys with the new rows.
    ///
    /// Each live non-overlay record this device can read is re-encrypted under
    /// `new`, keeping its content, clocks, server version and place in the
    /// outbox, so an edit that hasn't been sent is sealed under the new key
    /// too. Credentials keep their CK (a CK from `new_cks`, else from `new`'s
    /// grant, else the one they have); with no CAK in `new` a credential keeps
    /// its stored frame, as a CK-only holder's edit does. Rows this device can't
    /// read (what it lost access to, a newer schema, an unknown type) stay
    /// untouched and unreadable. The next pull replaces the rest with the
    /// server's copies, which are under the new keys.
    ///
    /// Returns how many records were re-encrypted.
    pub fn rekey_local(
        &mut self,
        new: VaultKeys,
        new_cks: &HashMap<Uuid, VaultKey>,
        meta: &[(&str, Option<&[u8]>)],
    ) -> Result<usize, RepoError> {
        let mut rows = Vec::new();
        for row in self.store.all_records()? {
            if row.deleted
                || row.rtype == RTYPE_OVERLAY
                || row.schema > SCHEMA_VERSION
                || !is_vault_record(&row.rtype)
            {
                continue;
            }
            let Ok(payload) = self.payload(&row) else {
                continue;
            };
            let held = if row.rtype == RTYPE_CREDENTIAL {
                let old = self.held_credential_key(&row);
                let granted = new_cks.get(&row.id).or_else(|| new.cks.get(&row.id));
                match (&new.cak, granted, old) {
                    // With the CAK a credential is framed afresh under it. An
                    // old-format one has no CK yet and gets a fresh one.
                    (Some(_), granted, old) => granted
                        .cloned()
                        .or_else(|| old.map(|h| h.ck))
                        .map(|ck| HeldCk { ck, frame: None }),
                    // Without it the stored frame stays, and the CK we were
                    // granted seals the content.
                    (None, Some(ck), Some(old)) => Some(HeldCk {
                        ck: ck.clone(),
                        frame: old.frame,
                    }),
                    // Not readable under the new keys: left as it is.
                    (None, _, _) => continue,
                }
            } else {
                None
            };
            let sealed = seal_row(&new, false, row.id, &row.rtype, &payload, held)?;
            rows.push(RecordRow {
                id: row.id,
                rtype: row.rtype,
                schema: sealed.schema,
                envelope: sealed.envelope,
                deleted: false,
                version: row.version,
            });
        }
        self.store.replace_rows_and_meta(&rows, meta)?;
        self.set_keys(new);
        Ok(rows.len())
    }

    /// The credentials that need re-framing under the CAK `to`: every live
    /// credential not framed under `to`'s id gets its CK re-wrapped under
    /// `to`, and an old-format one is sealed afresh into the keyed format.
    /// CKs, ciphertexts, clocks and stored versions are unchanged, and the
    /// store is not touched: write the rows with `Store::put_remote` (no
    /// queueing) so peers still on the old CAK aren't sent frames they can't
    /// read.
    ///
    /// A frame is opened with `from` when its id is `from`'s, else with the CK
    /// we hold for that credential; any other (unreadable) row is skipped and
    /// stays untouched. Move to Server and the first unlock of a moved vault
    /// use this to leave the derived CAK (id 1) for the vault's random one.
    pub fn reframed_credentials(
        &self,
        from: (u32, &VaultKey),
        to: (u32, &VaultKey),
    ) -> Result<Vec<RecordRow>, RepoError> {
        let mut keys = (*self.keys).clone();
        keys.cak = Some((to.0, to.1.clone()));
        let mut out = Vec::new();
        for row in self.store.list_by_type(RTYPE_CREDENTIAL)? {
            if row.deleted || row.schema > SCHEMA_VERSION {
                continue;
            }
            if row.schema == CREDENTIAL_KEYED_SCHEMA_VERSION {
                let Ok(frame) = KeyedFrame::parse(&row.envelope) else {
                    continue;
                };
                if frame.cak_key_id == to.0 {
                    continue;
                }
                let ck = if frame.cak_key_id == from.0 {
                    match unwrap_credential_key(from.1, from.0, row.id, frame.wrapped_ck) {
                        Ok(ck) => ck,
                        Err(_) => continue,
                    }
                } else if let Some(ck) = self.keys.cks.get(&row.id) {
                    ck.clone()
                } else {
                    continue;
                };
                let wrapped = wrap_credential_key(to.1, to.0, row.id, &ck)?;
                let envelope = keyed_credential::encode(to.0, &wrapped, frame.inner)?;
                out.push(RecordRow { envelope, ..row });
            } else {
                let Ok(payload) = self.payload(&row) else {
                    continue;
                };
                let sealed = seal_row(&keys, false, row.id, RTYPE_CREDENTIAL, &payload, None)?;
                out.push(RecordRow {
                    version: row.version,
                    ..sealed
                });
            }
        }
        Ok(out)
    }

    /// Re-seals up to `limit` readable, live, old-format credentials into the keyed
    /// format and queues them for sync. The record and its clocks are unchanged.
    /// Call again until `remaining` is 0. Needs a CAK; idempotent.
    pub fn migrate_credentials(
        &mut self,
        now_ms: i64,
        limit: usize,
    ) -> Result<MigrateReport, RepoError> {
        if self.keys.cak.is_none() {
            return Err(VaultError::CredentialKeyUnavailable(CAK_DERIVED_KEY_ID).into());
        }
        let mut pending = Vec::new();
        for row in self.store.list_by_type(RTYPE_CREDENTIAL)? {
            if row.deleted || row.schema >= CREDENTIAL_KEYED_SCHEMA_VERSION {
                continue;
            }
            if let Ok(payload) = self.payload(&row) {
                pending.push((row.id, payload));
            }
        }
        let batch = pending.len().min(limit);
        for (id, payload) in pending.drain(..batch) {
            let row = self.seal_payload(id, RTYPE_CREDENTIAL, &payload)?;
            self.store.put_local(&row, now_ms)?;
        }
        Ok(MigrateReport {
            migrated: batch,
            remaining: pending.len(),
        })
    }

    fn decrypt<T: DeserializeOwned>(&self, row: &RecordRow) -> Result<T, RepoError> {
        let payload = self.payload(row)?;
        Ok(T::deserialize(&payload.r)?)
    }
}
/// Select the schema before sealing: it is authenticated as part of the AAD.
fn schema_for(rtype: &str, payload: &Payload) -> u32 {
    match rtype {
        RTYPE_NODE => Node::deserialize(&payload.r).map_or(SCHEMA_VERSION, |n| node_schema(&n)),
        RTYPE_CREDENTIAL => {
            Credential::deserialize(&payload.r).map_or(SCHEMA_VERSION, |c| match c.secret {
                halo_core_model::CredentialSecret::ApiToken { .. } => {
                    halo_core_model::API_TOKEN_SCHEMA_VERSION
                }
                _ => BASE_SCHEMA_VERSION,
            })
        }
        // A record naming a protocol an older app doesn't know is stamped
        // past that app, which then leaves it alone instead of quarantining it.
        RTYPE_PINNED_CERT => PinnedCert::deserialize(&payload.r)
            .map_or(SCHEMA_VERSION, |c| protocol_schema(c.protocol)),
        RTYPE_INSECURE_ACK => InsecureAck::deserialize(&payload.r)
            .map_or(SCHEMA_VERSION, |a| protocol_schema(a.protocol)),
        RTYPE_VAULT_SETTINGS => VAULT_SETTINGS_SCHEMA_VERSION,
        _ => BASE_SCHEMA_VERSION,
    }
}

/// A credential's existing CK, and the wrapped copy a CK-only holder must keep.
struct HeldCk {
    ck: VaultKey,
    /// The stored frame's `(cak_key_id, wrapped CK)`.
    frame: Option<(u32, Vec<u8>)>,
}

/// Seals one record under `keys`. See [`Repository::seal_payload`]; `held` is
/// the credential's CK when it already has one. `legacy_unkeyed` writes
/// credentials in the old format under the VK.
fn seal_row(
    keys: &VaultKeys,
    legacy_unkeyed: bool,
    id: Uuid,
    rtype: &str,
    payload: &Payload,
    held: Option<HeldCk>,
) -> Result<RecordRow, RepoError> {
    let plaintext = Zeroizing::new(serde_json::to_vec(payload)?);
    let keyed = rtype == RTYPE_CREDENTIAL && !legacy_unkeyed;
    let schema = if keyed {
        CREDENTIAL_KEYED_SCHEMA_VERSION
    } else {
        schema_for(rtype, payload)
    };
    let aad = RecordAad {
        record_id: id,
        record_type: rtype,
        schema_version: schema,
    };
    let envelope = if rtype == RTYPE_OVERLAY {
        let pk = keys.pk.as_ref().ok_or(RepoError::NoPersonalKey)?;
        seal(pk, OVERLAY_KEY_ID, &aad, &plaintext)?.to_bytes()
    } else if keyed {
        let (cak_key_id, wrapped, ck) = match (&keys.cak, held) {
            (Some((cak_key_id, cak)), held) => {
                let ck = held.map_or_else(VaultKey::generate, |h| h.ck);
                let wrapped = wrap_credential_key(cak, *cak_key_id, id, &ck)?;
                (*cak_key_id, wrapped, ck)
            }
            (
                None,
                Some(HeldCk {
                    ck,
                    frame: Some((cak_key_id, wrapped)),
                }),
            ) => (cak_key_id, wrapped, ck),
            (None, _) => return Err(RepoError::NeedsAllCredentials),
        };
        let inner = seal(&ck, keys.key_id, &aad, &plaintext)?.to_bytes();
        keyed_credential::encode(cak_key_id, &wrapped, &inner)?
    } else {
        seal(&keys.vk, keys.key_id, &aad, &plaintext)?.to_bytes()
    };
    Ok(RecordRow {
        id,
        rtype: rtype.to_owned(),
        schema,
        envelope,
        deleted: false,
        version: None,
    })
}

/// The schema an app must have to know `protocol`.
fn protocol_schema(protocol: Protocol) -> u32 {
    match protocol {
        Protocol::PiKvm => halo_core_model::PIKVM_SCHEMA_VERSION,
        Protocol::Proxmox => halo_core_model::PROXMOX_SCHEMA_VERSION,
        Protocol::Rdp | Protocol::Ssh | Protocol::Vnc | Protocol::ScreenSharing => {
            BASE_SCHEMA_VERSION
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use halo_core_model::{CredentialSecret, Endpoint, Protocol, ProtocolSettings, SecretText};

    pub(super) fn repo() -> Repository {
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
    fn save_batch_writes_every_record_and_queues_them() {
        let mut r = repo();
        let (folder, host) = sample_tree();
        let known = KnownHost::new("10.99.4.21", 22, "ssh-ed25519", "SHA256:x", 5);
        r.save_batch(
            &[
                NewRecord::Node(&folder),
                NewRecord::Node(&host),
                NewRecord::KnownHost(&known),
            ],
            10,
        )
        .unwrap();
        let loaded = r.load_tree(11).unwrap();
        assert_eq!(loaded.tree.len(), 2);
        assert_eq!(r.load_known_hosts(11).unwrap(), vec![known.clone()]);
        for id in [folder.id, host.id, known.id] {
            assert!(r.store().outbox_entry(id).unwrap().is_some());
        }
    }

    #[test]
    fn save_batch_is_all_or_nothing() {
        let mut r = repo();
        let (folder, host) = sample_tree();
        r.store()
            .conn
            .execute_batch(
                "CREATE TRIGGER fail_second BEFORE INSERT ON records
                 WHEN (SELECT count(*) FROM records) = 2
                 BEGIN SELECT RAISE(ABORT, 'injected'); END;",
            )
            .unwrap();
        r.save_node(&Node::new_folder("Existing", None, "A"), 1)
            .unwrap();
        let outbox_before = r.store().outbox(100).unwrap();
        assert!(r
            .save_batch(&[NewRecord::Node(&folder), NewRecord::Node(&host)], 2)
            .is_err());
        assert!(r.store().get(folder.id).unwrap().is_none());
        assert!(r.store().get(host.id).unwrap().is_none());
        assert_eq!(r.store().outbox(100).unwrap(), outbox_before);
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
        assert_eq!(row.schema, BASE_SCHEMA_VERSION);
    }

    #[test]
    fn saves_stamp_only_what_changed_and_moves_count() {
        let mut r = repo();
        let (_, mut host) = sample_tree();
        r.save_node(&host, 1_000).unwrap();
        let first = r
            .payload(&r.store().get(host.id).unwrap().unwrap())
            .unwrap();
        host.parent_id = None;
        host.sort_key = "k".into();
        r.save_node(&host, 2_000).unwrap();
        let second = r
            .payload(&r.store().get(host.id).unwrap().unwrap())
            .unwrap();
        assert_eq!(second.c["/name"], first.c["/name"]);
        assert!(second.c["/parent_id"] > first.c["/parent_id"]);
        assert_eq!(second.c["/parent_id"].wall_ms, 2_000);
        assert_eq!(second.c["/sort_key"], second.c["/parent_id"]);
    }

    #[test]
    fn saving_an_unchanged_record_queues_nothing() {
        let mut r = repo();
        let (folder, _) = sample_tree();
        r.save_node(&folder, 1).unwrap();
        let g = r
            .store()
            .outbox_entry(folder.id)
            .unwrap()
            .unwrap()
            .generation;
        r.save_node(&folder, 2).unwrap();
        assert_eq!(
            r.store()
                .outbox_entry(folder.id)
                .unwrap()
                .unwrap()
                .generation,
            g
        );
    }

    #[test]
    fn schema_one_rows_still_load() {
        let key = VaultKey::from_bytes([3; 32]);
        let mut r = Repository::new_verified(Store::open_in_memory().unwrap(), key.clone(), 1);
        let (folder, _) = sample_tree();
        let aad = RecordAad {
            record_id: folder.id,
            record_type: RTYPE_NODE,
            schema_version: 1,
        };
        let row = RecordRow {
            id: folder.id,
            rtype: RTYPE_NODE.to_owned(),
            schema: 1,
            envelope: seal(&key, 1, &aad, &serde_json::to_vec(&folder).unwrap())
                .unwrap()
                .to_bytes(),
            deleted: false,
            version: None,
        };
        r.store_mut().put_remote(&row).unwrap();
        assert_eq!(r.load_tree(1).unwrap().tree.get(folder.id), Some(&folder));
        let mut renamed = folder.clone();
        renamed.name = "Renamed".into();
        r.save_node(&renamed, 5).unwrap();
        let stored = r.store().get(folder.id).unwrap().unwrap();
        assert_eq!(stored.schema, BASE_SCHEMA_VERSION);
        let p = r.payload(&stored).unwrap();
        assert!(p.c.contains_key("/name"));
        assert!(
            !p.c.contains_key("/notes"),
            "unchanged fields keep no clock"
        );
    }

    #[test]
    fn the_clock_survives_reopening_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("halo.sqlite");
        let key = VaultKey::from_bytes([4; 32]);
        let (folder, _) = sample_tree();
        let (device, last) = {
            let mut r = Repository::new_verified(Store::open(&path).unwrap(), key.clone(), 1);
            r.save_node(&folder, 9_000).unwrap();
            let p = r
                .payload(&r.store().get(folder.id).unwrap().unwrap())
                .unwrap();
            (p.c["/name"].device, p.c["/name"])
        };
        let mut r = Repository::new_verified(Store::open(&path).unwrap(), key, 1);
        let next = r.tick(1).unwrap();
        assert_eq!(next.device, device);
        assert!(
            next > last,
            "a wall clock that went back still moves forward"
        );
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

    fn host_with(protocol: Protocol) -> Node {
        let mut host = Node::new_host("pve", None, "V", "10.0.0.5");
        host.as_host_mut()
            .unwrap()
            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(protocol)));
        host
    }

    #[test]
    fn a_proxmox_host_is_stamped_schema_3_and_other_records_stay_at_2() {
        let mut r = repo();
        let vnc = host_with(Protocol::Vnc);
        let pve = host_with(Protocol::Proxmox);
        let mut folder = Node::new_folder("Prod", None, "V");
        folder.as_folder_mut().unwrap().defaults.proxmox.port =
            halo_core_model::Inheritable::Value(8007);
        for n in [&vnc, &pve, &folder] {
            r.save_node(n, 1).unwrap();
        }
        let schema = |r: &Repository, id| r.store().get(id).unwrap().unwrap().schema;
        assert_eq!(schema(&r, vnc.id), 2);
        assert_eq!(schema(&r, pve.id), 3);
        // A folder with Proxmox defaults is 3: an older app would drop the key on re-save.
        assert_eq!(schema(&r, folder.id), 3);
        assert_eq!(schema(&r, vnc.id), BASE_SCHEMA_VERSION);
        assert_eq!(schema(&r, pve.id), halo_core_model::PROXMOX_SCHEMA_VERSION);
        assert!(schema(&r, pve.id) <= SCHEMA_VERSION);
    }

    #[test]
    fn a_pikvm_host_and_a_folder_with_pikvm_defaults_are_stamped_schema_5() {
        let mut r = repo();
        let vnc = host_with(Protocol::Vnc);
        let pve = host_with(Protocol::Proxmox);
        let kvm = host_with(Protocol::PiKvm);
        let mut both = host_with(Protocol::Proxmox);
        both.as_host_mut()
            .unwrap()
            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
                Protocol::PiKvm,
            )));
        let mut folder = Node::new_folder("Prod", None, "V");
        folder.as_folder_mut().unwrap().defaults.pikvm.port =
            halo_core_model::Inheritable::Value(8443);
        for n in [&vnc, &pve, &kvm, &both, &folder] {
            r.save_node(n, 1).unwrap();
        }
        let schema = |r: &Repository, id| r.store().get(id).unwrap().unwrap().schema;
        assert_eq!(schema(&r, vnc.id), 2);
        assert_eq!(schema(&r, pve.id), 3, "Proxmox is unchanged");
        assert_eq!(schema(&r, kvm.id), halo_core_model::PIKVM_SCHEMA_VERSION);
        assert_eq!(schema(&r, kvm.id), 5);
        assert_eq!(schema(&r, both.id), 5, "the highest an endpoint needs");
        assert_eq!(schema(&r, folder.id), 5);
    }

    #[test]
    fn a_pikvm_row_round_trips_and_is_above_what_an_app_reading_4_opens() {
        let mut r = repo();
        let host = host_with(Protocol::PiKvm);
        r.save_node(&host, 1).unwrap();
        let loaded = r.load_tree(2).unwrap();
        assert_eq!(loaded.newer_schema, 0);
        assert_eq!(loaded.tree.get(host.id), Some(&host));
        let row = r.store().get(host.id).unwrap().unwrap();
        // An app whose SCHEMA_VERSION is 4 takes the `row.schema > SCHEMA_VERSION`
        // branch: the row is kept untouched and never opened.
        assert!(row.schema > halo_core_model::API_TOKEN_SCHEMA_VERSION);
        // The schema is in the AAD.
        let mut forged = row;
        forged.schema = 4;
        assert!(matches!(
            r.payload(&forged),
            Err(RepoError::Vault(VaultError::Decrypt))
        ));
    }

    #[test]
    fn an_api_token_credential_stays_at_schema_4() {
        let mut r = repo();
        let c = Credential {
            id: Uuid::new_v4(),
            name: "t".into(),
            username: "root@pam!halo".into(),
            domain: None,
            secret: halo_core_model::CredentialSecret::ApiToken {
                secret: halo_core_model::SecretText::new("s"),
            },
        };
        r.save_credential(&c, 1).unwrap();
        assert_eq!(r.store().get(c.id).unwrap().unwrap().schema, 4);
    }

    #[test]
    fn a_folder_with_only_vnc_defaults_stays_at_schema_2() {
        let mut r = repo();
        let mut folder = Node::new_folder("Prod", None, "V");
        folder.as_folder_mut().unwrap().defaults.vnc.port =
            halo_core_model::Inheritable::Value(5901);
        r.save_node(&folder, 1).unwrap();
        assert_eq!(r.store().get(folder.id).unwrap().unwrap().schema, 2);
    }

    #[test]
    fn a_folder_returns_to_schema_2_when_its_proxmox_defaults_are_cleared() {
        let mut r = repo();
        let mut folder = Node::new_folder("Prod", None, "V");
        folder.as_folder_mut().unwrap().defaults.proxmox.port =
            halo_core_model::Inheritable::Value(8007);
        r.save_node(&folder, 1).unwrap();
        assert_eq!(r.store().get(folder.id).unwrap().unwrap().schema, 3);
        folder.as_folder_mut().unwrap().defaults.proxmox =
            halo_core_model::ProtocolDefaults::default();
        r.save_node(&folder, 2).unwrap();
        assert_eq!(r.store().get(folder.id).unwrap().unwrap().schema, 2);
    }

    #[test]
    fn a_host_that_loses_its_proxmox_endpoint_goes_back_to_schema_2() {
        let mut r = repo();
        let mut host = host_with(Protocol::Proxmox);
        r.save_node(&host, 1).unwrap();
        assert_eq!(r.store().get(host.id).unwrap().unwrap().schema, 3);
        host.as_host_mut().unwrap().endpoints.clear();
        r.save_node(&host, 2).unwrap();
        assert_eq!(r.store().get(host.id).unwrap().unwrap().schema, 2);
        host.as_host_mut()
            .unwrap()
            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(
                Protocol::Proxmox,
            )));
        r.save_node(&host, 3).unwrap();
        assert_eq!(r.store().get(host.id).unwrap().unwrap().schema, 3);
    }

    #[test]
    fn a_schema_3_row_round_trips_through_load_and_is_sealed_with_its_schema() {
        let mut r = repo();
        let host = host_with(Protocol::Proxmox);
        r.save_node(&host, 1).unwrap();
        let loaded = r.load_tree(2).unwrap();
        assert_eq!(loaded.newer_schema, 0);
        assert_eq!(loaded.quarantined, 0);
        assert_eq!(loaded.tree.get(host.id), Some(&host));
        // The schema is in the AAD: claiming 2 for a schema-3 envelope fails to open.
        let mut row = r.store().get(host.id).unwrap().unwrap();
        row.schema = 2;
        assert!(matches!(
            r.payload(&row),
            Err(RepoError::Vault(VaultError::Decrypt))
        ));
    }

    #[test]
    fn a_delete_is_a_schema_2_tombstone_even_for_a_proxmox_host() {
        let mut r = repo();
        let host = host_with(Protocol::Proxmox);
        r.save_node(&host, 1).unwrap();
        r.delete_record(host.id, RTYPE_NODE, 2).unwrap();
        let row = r.store().get(host.id).unwrap().unwrap();
        assert!(row.deleted);
        assert_eq!(row.schema, BASE_SCHEMA_VERSION);
    }

    #[test]
    fn rename_preserves_newer_vault_settings_without_queuing_an_edit() {
        let mut r = repo();
        let id = VAULT_SETTINGS_RECORD_ID;
        let future = RecordRow {
            id,
            rtype: RTYPE_VAULT_SETTINGS.into(),
            schema: SCHEMA_VERSION + 1,
            envelope: vec![1, 2, 3],
            deleted: false,
            version: Some(b"future".to_vec()),
        };
        r.store_mut().put_remote(&future).unwrap();
        assert_eq!(r.load_vault_settings().unwrap(), None);
        let before = r.clock.last();
        let renamed = VaultSettings {
            name: "Renamed".into(),
            moved_to: None,
        };
        assert!(matches!(
            r.save_vault_settings(&renamed, 42),
            Err(RepoError::NewerSchema(found)) if found == id
        ));
        assert_eq!(r.clock.last(), before);
        assert_eq!(r.store().get(id).unwrap(), Some(future));
        assert!(r.store().outbox_entry(id).unwrap().is_none());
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
            version: None,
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
            version: None,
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
}

#[cfg(test)]
pub(crate) mod delete_and_credential_tests {
    use super::*;
    use halo_core_model::{CredentialSecret, SecretText};

    pub(crate) fn cred(name: &str) -> Credential {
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
    fn batch_credential_edits_preserve_unchanged_secret_clocks() {
        let mut r =
            Repository::new_verified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1);
        let mut c = cred("original");
        r.save_credential(&c, 1).unwrap();
        c.name = "renamed".into();
        r.save_batch(&[NewRecord::Credential(&c)], 2).unwrap();
        let row = r.store().get(c.id).unwrap().unwrap();
        let payload = r.payload(&row).unwrap();
        assert_eq!(payload.c["/secret"].wall_ms, 1);
        assert_eq!(payload.c["/name"].wall_ms, 2);
        r.save_batch(&[NewRecord::Credential(&c)], 3).unwrap();
        assert_eq!(r.store().get(c.id).unwrap().unwrap().envelope, row.envelope);
        assert_eq!(r.load_credential(c.id).unwrap(), Some(c));
    }

    #[test]
    fn delete_record_tombstones_and_queues() {
        let mut r =
            Repository::new_verified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1);
        let node = Node::new_folder("Prod", None, "V");
        r.save_node(&node, 1).unwrap();
        r.store_mut().push_succeeded(node.id, b"v1", 1).unwrap();
        r.delete_record(node.id, RTYPE_NODE, 2).unwrap();
        let row = r.store().get(node.id).unwrap().unwrap();
        assert!(row.deleted);
        assert!(row.envelope.is_empty());
        assert_eq!(row.version.as_deref(), Some(&b"v1"[..]));
        assert_eq!(r.store().outbox(10).unwrap(), vec![node.id]);
        assert!(r.load_tree(3).unwrap().tree.is_empty());
    }

    #[test]
    fn token_schema_survives_edits_resealing_snapshots_and_old_readers() {
        let mut r =
            Repository::new_verified(Store::open_in_memory().unwrap(), VaultKey::generate(), 1);
        let mut c = cred("token");
        c.secret = CredentialSecret::ApiToken {
            secret: SecretText::new("secret"),
        };
        r.save_credential(&c, 1).unwrap();
        c.name = "edited".into();
        r.save_credential(&c, 2).unwrap();
        let row = r.store().get(c.id).unwrap().unwrap();
        assert_eq!(row.schema, 4);
        assert_eq!(r.load_credentials(3).unwrap().credentials, vec![c.clone()]);
        let payload = r.payload(&row).unwrap();
        // Sync merges use the same sealing path.
        let resealed = r.seal_payload(c.id, RTYPE_CREDENTIAL, &payload).unwrap();
        assert_eq!(resealed.schema, 4);
        assert_eq!(r.payload(&resealed).unwrap().r, payload.r);
        let dir = tempfile::tempdir().unwrap();
        let path = r
            .store()
            .snapshot_to(dir.path(), "20261105T000000Z")
            .unwrap();
        let backup = Store::open(&path).unwrap();
        let restored = backup.get(c.id).unwrap().unwrap();
        assert_eq!(restored.schema, row.schema);
        assert_eq!(restored.envelope, row.envelope);
        for old_schema in [2, 3] {
            let (items, counts) = r
                .load_rows_at_schema::<Credential>(RTYPE_CREDENTIAL, 4, |c| c.id, old_schema)
                .unwrap();
            assert!(items.is_empty());
            assert_eq!(counts.newer_schema, 1);
            assert_eq!(counts.quarantined, 0);
            let preserved = r.store().get(c.id).unwrap().unwrap();
            assert_eq!(preserved.schema, row.schema);
            assert_eq!(preserved.envelope, row.envelope);
        }
        let mut wrong_aad = row;
        wrong_aad.schema = 3;
        assert!(matches!(
            r.payload(&wrong_aad),
            Err(RepoError::Vault(VaultError::Decrypt))
        ));
        // An explicit conversion back to password may use the old schema.
        c.secret = CredentialSecret::Password {
            password: SecretText::new("secret"),
        };
        r.save_credential(&c, 5).unwrap();
        assert_eq!(r.store().get(c.id).unwrap().unwrap().schema, 2);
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
    use super::tests::repo;
    use super::*;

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
    use super::tests::repo;
    use super::*;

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
    use super::tests::repo;
    use super::*;

    #[test]
    fn pins_are_found_and_replaced_in_place() {
        let mut r = repo();
        assert_eq!(
            r.find_pinned_cert("pc01", 3389, Protocol::Rdp, 1).unwrap(),
            None
        );
        let first = r
            .pin_cert(
                PinnedCert::new("PC01", 3389, Protocol::Rdp, "AA:01", "CN=pc01", 100, 1),
                1,
            )
            .unwrap();
        assert_eq!(
            r.find_pinned_cert("pc01", 3389, Protocol::Rdp, 2).unwrap(),
            Some(first.clone())
        );
        assert_eq!(
            r.find_pinned_cert("pc01", 3390, Protocol::Rdp, 2).unwrap(),
            None
        );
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
    #[test]
    fn pins_and_acks_are_stamped_with_the_schema_their_protocol_needs() {
        use halo_core_model::{PIKVM_SCHEMA_VERSION, PROXMOX_SCHEMA_VERSION};
        let mut r = repo();
        let schema_of = |r: &Repository, id| r.store().get(id).unwrap().unwrap().schema;
        let rdp = r
            .pin_cert(PinnedCert::new("a", 3389, Protocol::Rdp, "AA", "", 1, 1), 1)
            .unwrap();
        assert_eq!(schema_of(&r, rdp.id), BASE_SCHEMA_VERSION);
        // An app that doesn't know the protocol leaves the row alone instead
        // of quarantining it.
        let kvm = r
            .pin_cert(
                PinnedCert::new("b", 443, Protocol::PiKvm, "BB", "", 1, 1),
                1,
            )
            .unwrap();
        assert_eq!(schema_of(&r, kvm.id), PIKVM_SCHEMA_VERSION);
        let pve = r
            .pin_cert(
                PinnedCert::new("c", 8006, Protocol::Proxmox, "CC", "", 1, 1),
                1,
            )
            .unwrap();
        assert_eq!(schema_of(&r, pve.id), PROXMOX_SCHEMA_VERSION);
        let vnc = r
            .ack_insecure("d", 5900, Protocol::Vnc, InsecureKind::NoPassword, 1)
            .unwrap();
        assert_eq!(schema_of(&r, vnc.id), BASE_SCHEMA_VERSION);
        let kvm_ack = r
            .ack_insecure("e", 443, Protocol::PiKvm, InsecureKind::Unencrypted, 1)
            .unwrap();
        assert_eq!(schema_of(&r, kvm_ack.id), PIKVM_SCHEMA_VERSION);
        assert_eq!(r.load_pinned_certs(2).unwrap().len(), 3);
    }

    #[test]
    fn pins_are_separate_by_protocol_and_normalize_old_hosts() {
        let mut r = repo();
        let mut old = PinnedCert::new("pc01", 8006, Protocol::Rdp, "AA", "", 100, 1);
        old.host = "PC01.".into();
        r.put(old.id, RTYPE_PINNED_CERT, &old, 1).unwrap();
        let other = r
            .pin_cert(
                PinnedCert::new("pc01.", 8006, Protocol::Proxmox, "BB", "", 100, 2),
                2,
            )
            .unwrap();
        assert_ne!(old.id, other.id);
        r.dedupe_trust(3).unwrap();
        assert_eq!(
            r.find_pinned_cert("pc01", 8006, Protocol::Rdp, 4)
                .unwrap()
                .unwrap()
                .id,
            old.id
        );
        assert_eq!(
            r.find_pinned_cert("PC01.", 8006, Protocol::Proxmox, 4)
                .unwrap()
                .unwrap()
                .id,
            other.id
        );
    }
}

#[cfg(test)]
mod keyed_credential_tests {
    use super::delete_and_credential_tests::cred;
    use super::tests::repo;
    use super::*;
    use halo_core_model::{CredentialSecret, SecretText};

    fn vault() -> (VaultKey, Uuid) {
        (VaultKey::generate(), Uuid::new_v4())
    }

    fn keyed_repo(vk: &VaultKey, vault_id: Uuid) -> Repository {
        Repository::new_verified(Store::open_in_memory().unwrap(), vk.clone(), 1)
            .with_cak(halo_core_vault::derive_cak(vk, vault_id))
    }

    fn stored_ck(r: &Repository, id: Uuid) -> VaultKey {
        let row = r.store().get(id).unwrap().unwrap();
        let frame = KeyedFrame::parse(&row.envelope).unwrap();
        unwrap_credential_key(
            &r.keys.cak.as_ref().unwrap().1,
            frame.cak_key_id,
            id,
            frame.wrapped_ck,
        )
        .unwrap()
    }

    #[test]
    fn a_credential_with_a_cak_is_stored_keyed_and_round_trips() {
        let (vk, vid) = vault();
        let mut r = keyed_repo(&vk, vid);
        let mut c = cred("pw");
        c.secret = CredentialSecret::Password {
            password: SecretText::new("hunter2-plain"),
        };
        let mut token = cred("token");
        token.secret = CredentialSecret::ApiToken {
            secret: SecretText::new("tok-plain"),
        };
        r.save_credential(&c, 1).unwrap();
        r.save_credential(&token, 2).unwrap();
        for (id, needle) in [(c.id, &b"hunter2-plain"[..]), (token.id, &b"tok-plain"[..])] {
            let row = r.store().get(id).unwrap().unwrap();
            assert_eq!(row.schema, CREDENTIAL_KEYED_SCHEMA_VERSION);
            assert!(!row.envelope.windows(needle.len()).any(|w| w == needle));
        }
        assert_eq!(r.load_credential(c.id).unwrap(), Some(c.clone()));
        let loaded = r.load_credentials(3).unwrap();
        assert_eq!(loaded.credentials.len(), 2);
        assert_eq!((loaded.quarantined, loaded.unreadable), (0, 0));
    }

    #[test]
    fn the_credential_key_is_stable_across_edits() {
        let (vk, vid) = vault();
        let mut r = keyed_repo(&vk, vid);
        let mut c = cred("first");
        r.save_credential(&c, 1).unwrap();
        let first_row = r.store().get(c.id).unwrap().unwrap();
        let first = stored_ck(&r, c.id);
        c.name = "second".into();
        r.save_credential(&c, 2).unwrap();
        let second_row = r.store().get(c.id).unwrap().unwrap();
        assert_ne!(first_row.envelope, second_row.envelope);
        assert_eq!(first.as_bytes(), stored_ck(&r, c.id).as_bytes());
        // Another credential gets its own key.
        let other = cred("other");
        r.save_credential(&other, 3).unwrap();
        assert_ne!(first.as_bytes(), stored_ck(&r, other.id).as_bytes());
    }

    /// A repository without a CAK writes `n` old-format credentials, then reopens with one.
    fn old_rows_then_cak(n: usize) -> (Repository, Vec<Credential>, VaultKey, Uuid) {
        let (vk, vid) = vault();
        let mut old = Repository::new_verified(Store::open_in_memory().unwrap(), vk.clone(), 1);
        let creds: Vec<_> = (0..n).map(|i| cred(&format!("c{i}"))).collect();
        for c in &creds {
            old.save_credential(c, 1).unwrap();
        }
        let r = Repository::new_verified(old.into_store(), vk.clone(), 1)
            .with_cak(halo_core_vault::derive_cak(&vk, vid));
        (r, creds, vk, vid)
    }

    #[test]
    fn old_format_credentials_still_load_when_a_cak_is_set() {
        let (mut r, creds, _, _) = old_rows_then_cak(2);
        let loaded = r.load_credentials(2).unwrap();
        assert_eq!(loaded.credentials.len(), 2);
        assert_eq!(
            r.load_credential(creds[0].id).unwrap().as_ref(),
            Some(&creds[0])
        );
        let row = r.store().get(creds[0].id).unwrap().unwrap();
        assert_eq!(row.schema, BASE_SCHEMA_VERSION);
    }

    #[test]
    fn migrating_converts_in_batches_keeping_clocks_and_queuing_sync() {
        let (mut r, creds, _, _) = old_rows_then_cak(5);
        for c in &creds {
            let g = r.store().outbox_entry(c.id).unwrap().unwrap().generation;
            r.store_mut().drop_outbox(c.id, g).unwrap();
        }
        assert!(r.store().outbox(10).unwrap().is_empty());
        let before: Vec<_> = creds
            .iter()
            .map(|c| r.payload(&r.store().get(c.id).unwrap().unwrap()).unwrap())
            .collect();

        let first = r.migrate_credentials(10, 2).unwrap();
        assert_eq!(
            first,
            MigrateReport {
                migrated: 2,
                remaining: 3
            }
        );
        assert_eq!(r.store().outbox(10).unwrap().len(), 2);
        let second = r.migrate_credentials(11, 10).unwrap();
        assert_eq!(
            second,
            MigrateReport {
                migrated: 3,
                remaining: 0
            }
        );
        assert_eq!(r.store().outbox(10).unwrap().len(), 5);
        let third = r.migrate_credentials(12, 10).unwrap();
        assert_eq!(
            third,
            MigrateReport {
                migrated: 0,
                remaining: 0
            }
        );

        for (c, old) in creds.iter().zip(&before) {
            let row = r.store().get(c.id).unwrap().unwrap();
            assert_eq!(row.schema, CREDENTIAL_KEYED_SCHEMA_VERSION);
            assert_eq!(
                &r.payload(&row).unwrap(),
                old,
                "record and clocks unchanged"
            );
        }
        let loaded = r.load_credentials(13).unwrap();
        assert_eq!(loaded.credentials.len(), 5);
    }

    #[test]
    fn migrating_needs_a_cak_and_skips_deleted_rows() {
        let mut r = repo();
        assert!(r.migrate_credentials(1, 10).is_err());
        let (mut r, creds, _, _) = old_rows_then_cak(2);
        r.delete_record(creds[0].id, RTYPE_CREDENTIAL, 2).unwrap();
        let report = r.migrate_credentials(3, 10).unwrap();
        assert_eq!(
            report,
            MigrateReport {
                migrated: 1,
                remaining: 0
            }
        );
        assert!(r.store().get(creds[0].id).unwrap().unwrap().deleted);
    }

    #[test]
    fn a_repository_without_a_cak_counts_keyed_rows_as_unreadable() {
        let (vk, vid) = vault();
        let mut keyed = keyed_repo(&vk, vid);
        let (c, d) = (cred("a"), cred("b"));
        keyed.save_credential(&c, 1).unwrap();
        keyed.save_credential(&d, 1).unwrap();
        let before = keyed.store().get(c.id).unwrap().unwrap();
        let mut plain = Repository::new_unverified(keyed.into_store(), vk, 1);
        let loaded = plain.load_credentials(2).unwrap();
        assert!(loaded.credentials.is_empty());
        assert_eq!((loaded.unreadable, loaded.quarantined), (2, 0));
        assert!(plain.store().quarantined().unwrap().is_empty());
        assert!(matches!(
            plain.load_credential(c.id),
            Err(RepoError::Vault(VaultError::CredentialKeyUnavailable(1)))
        ));
        // Saving over a keyed row it can't open is refused, not clobbered.
        let mut edited = c.clone();
        edited.name = "x".into();
        assert!(plain.save_credential(&edited, 3).is_err());
        assert_eq!(plain.store().get(c.id).unwrap().unwrap(), before);
    }

    #[test]
    fn tampering_with_the_keyed_frame_is_detected() {
        let (vk, vid) = vault();
        let mut r = keyed_repo(&vk, vid);
        let c = cred("a");
        r.save_credential(&c, 1).unwrap();
        let row = r.store().get(c.id).unwrap().unwrap();
        // Another credential's wrapped CK can't be swapped in (bound to the id).
        let other = cred("b");
        r.save_credential(&other, 2).unwrap();
        let other_row = r.store().get(other.id).unwrap().unwrap();
        let mut forged = row.clone();
        let mine = KeyedFrame::parse(&row.envelope).unwrap();
        let theirs = KeyedFrame::parse(&other_row.envelope).unwrap();
        forged.envelope = keyed_credential::encode(1, theirs.wrapped_ck, mine.inner).unwrap();
        assert!(r.payload(&forged).is_err());
        let mut bad_schema = row;
        bad_schema.envelope[0] ^= 0xFF;
        assert!(r.payload(&bad_schema).is_err());
    }

    #[test]
    fn two_devices_with_different_cks_read_each_others_rows() {
        let (vk, vid) = vault();
        let (mut a, mut b) = (keyed_repo(&vk, vid), keyed_repo(&vk, vid));
        let c = cred("shared");
        a.save_credential(&c, 1).unwrap();
        b.save_credential(&c, 1).unwrap();
        assert_ne!(
            stored_ck(&a, c.id).as_bytes(),
            stored_ck(&b, c.id).as_bytes()
        );
        let row = a.store().get(c.id).unwrap().unwrap();
        let mut inbox = crate::InboxRow {
            id: c.id,
            rtype: row.rtype,
            schema: row.schema,
            envelope: row.envelope,
            version: b"v1".to_vec(),
        };
        b.merge_remote(&inbox, 2).unwrap();
        assert_eq!(b.load_credential(c.id).unwrap(), Some(c.clone()));
        let row = b.store().get(c.id).unwrap().unwrap();
        inbox.envelope = row.envelope;
        inbox.version = b"v2".to_vec();
        a.merge_remote(&inbox, 3).unwrap();
        assert_eq!(a.load_credential(c.id).unwrap(), Some(c));
    }
}

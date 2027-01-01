//! Server vaults inside one core (spec 2026-11-08 §5.2): no passphrase
//! header; the keys come from the user's grant, sealed to their X25519 key.
//! The grant (as the server's JSON), the verified membership log and its
//! checkpoint are cached in the vault's own database (the grant is sealed, so
//! that is safe), which lets a server vault unlock offline with the same
//! checks ([`crate::server_trust`]). The local header only carries the key
//! check ([`VaultHeader::for_server_vault`]), or is the old iCloud header for
//! a moved vault.
//!
//! [`ServerEngine`] adapts the passive [`SyncEngine`] to `halo-sync-http`'s
//! [`Engine`] trait. Server vaults never send or take the vault header record.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use halo_core_model::Tree;
use halo_core_store::{sync_keys, Repository, Store, VaultKeys};
use halo_core_vault::{UserKeyPair, VaultHeader, VaultKey};
use halo_server_api::{Grant, RTYPE_OVERLAY};
use halo_sync_http::{Engine, EngineError, Incoming, Outgoing};
use uuid::Uuid;

use crate::error::HaloError;
use crate::halo_core::{ChangeSet, CoreStatus, HaloCore, KeyHandoff, Phase, META_HEADER};
use crate::server_move::META_ICLOUD_COPY;
use crate::server_rotation::{Coverage, META_SERVER_COVERAGE};
use crate::server_trust::{
    decode_checkpoint, decode_log, encode_checkpoint, encode_log, head_of, verify, PinStore,
    StoredTrust, TrustCache, Verified, Who, META_SERVER_CHECKPOINT, META_SERVER_LOG,
};
use crate::sync::{RemoteRecord, SyncEngine, HEADER_RECORD_ID, RTYPE_VAULT_HEADER};
use crate::sync::{META_SERVER_MOVE, SERVER_ACCOUNT_PREFIX};
use halo_core_store::sync_keys::ACCOUNT as META_ACCOUNT;

/// The user's grant as the server's JSON ([`Grant`]): the sealed VK, CAK and
/// CKs (the Personal Key is derived, never stored). (Slice 2 cached the bare
/// sealed VK here; such a cache reads as no grant and is replaced at the next
/// online open.)
pub(crate) const META_SERVER_GRANT: &str = "server_grant";
/// The user id the grant is sealed for (its associated data).
pub(crate) const META_SERVER_USER: &str = "server_user";

/// One background pass per vault in each operation's registry.
pub(crate) struct PassGuard {
    passes: &'static Mutex<HashSet<Uuid>>,
    vault: Uuid,
}

impl PassGuard {
    pub(crate) fn claim(passes: &'static Mutex<HashSet<Uuid>>, vault: Uuid) -> Option<Self> {
        let mut held = passes.lock().unwrap_or_else(|e| e.into_inner());
        if !held.insert(vault) {
            return None;
        }
        Some(Self { passes, vault })
    }
}

impl Drop for PassGuard {
    fn drop(&mut self) {
        let mut held = self.passes.lock().unwrap_or_else(|e| e.into_inner());
        held.remove(&self.vault);
    }
}

/// Passphrase and Recovery Key unlocks don't apply to a server-only header.
pub(crate) fn refuse_secret_unlock(header: &VaultHeader) -> Result<(), HaloError> {
    if header.has_secret_wraps() {
        Ok(())
    } else {
        Err(HaloError::invalid(
            "This vault is on a server. Unlock it with your server account.",
        ))
    }
}

fn st(e: halo_core_store::StoreError) -> HaloError {
    HaloError::from_store(e)
}

/// Gives a prepared restore (`staged`, before it replaces the live database)
/// the live vault's server state, or none at all.
///
/// When the live vault syncs with a server, the copy gets the
/// live grant, user and account and awaits a first fetch, whatever the
/// backup had: the vault stays the server vault it is registered as and
/// unlocks with the grant. Otherwise, the server-only keys a backup may still
/// carry (one made before backups dropped them) are removed, and a `server:`
/// account with them, sync off: the copy is a plain vault, not half a server
/// vault. Another account (iCloud) stays as the backup has it.
pub(crate) fn settle_restored_server_state(
    staged: &mut Store,
    live: &Store,
) -> Result<(), halo_core_store::StoreError> {
    // A missing key is valid. An unreadable account or checkpoint must abort
    // the restore before the live database is replaced.
    match live.meta_get(META_ACCOUNT)? {
        Some(account) if account.starts_with(SERVER_ACCOUNT_PREFIX.as_bytes()) => {
            for key in [
                META_SERVER_GRANT,
                META_SERVER_USER,
                META_SERVER_LOG,
                META_SERVER_CHECKPOINT,
            ] {
                match live.meta_get(key)? {
                    Some(value) => staged.meta_set(key, &value)?,
                    None => staged.meta_remove(key)?,
                }
            }
            staged.meta_set(META_ACCOUNT, &account)?;
            // The sync starts over, so what the old cursor covered is moot.
            staged.meta_remove(META_SERVER_COVERAGE)?;
            staged.meta_set(sync_keys::PHASE, sync_keys::PHASE_AWAITING)?;
        }
        _ => {
            for key in [
                META_SERVER_GRANT,
                META_SERVER_USER,
                META_SERVER_LOG,
                META_SERVER_CHECKPOINT,
                META_SERVER_COVERAGE,
                META_SERVER_MOVE,
                crate::server_recovery_vault::META_RECOVERY_NOTICE,
                META_ICLOUD_COPY,
            ] {
                staged.meta_remove(key)?;
            }
            let server_account = staged
                .meta_get(META_ACCOUNT)?
                .is_some_and(|a| a.starts_with(SERVER_ACCOUNT_PREFIX.as_bytes()));
            if server_account {
                staged.meta_remove(META_ACCOUNT)?;
                staged.meta_set(sync_keys::PHASE, sync_keys::PHASE_OFF)?;
            }
        }
    }
    Ok(())
}

impl HaloCore {
    /// Makes this empty core a server vault: a key-check header for
    /// `vault_id`, the verified `cache` (grant and log) and the vault unlocked
    /// with `keys`. For a new server vault and for attaching an existing one
    /// (its records arrive with the first pull).
    pub(crate) fn create_server_vault(
        &self,
        vault_id: Uuid,
        keys: VaultKeys,
        cache: &TrustCache,
        user_id: Uuid,
    ) -> Result<(), HaloError> {
        let header =
            VaultHeader::for_server_vault(vault_id, &keys.vk).map_err(HaloError::from_vault)?;
        {
            let mut inner = self.lock_inner()?;
            let mut store = match std::mem::replace(&mut inner.phase, Phase::Swapping) {
                Phase::NoVault { store } => store,
                other => {
                    inner.phase = other;
                    return Err(HaloError::invalid("A vault already exists."));
                }
            };
            let written = write_trust_cache(&mut store, cache, user_id)
                .and_then(|_| store.meta_set(META_HEADER, &header.to_json()))
                .and_then(|_| store.meta_set(META_SERVER_COVERAGE, &Coverage::of(&keys).encode()));
            if let Err(e) = written {
                inner.phase = Phase::NoVault { store };
                return Err(st(e));
            }
            let repo = Repository::with_keys(store, keys, true);
            inner.phase = Phase::Unlocked {
                repo,
                header,
                tree: Tree::new(),
                credentials: BTreeMap::new(),
                status: CoreStatus::default(),
            };
        }
        self.notify(ChangeSet {
            structure: true,
            vault: true,
            ..ChangeSet::default()
        });
        Ok(())
    }

    /// Caches a verified grant and log in the vault's database (Move to
    /// Server, converting a moved vault, every online open). The checkpoint
    /// becomes the log's head, in the same transaction as the log, grant and
    /// user.
    ///
    /// The trust cache never moves back: a cache whose log head is below the
    /// stored checkpoint, or whose key generation is below the one the
    /// unlocked repository holds, is a stale answer that lost a race with a
    /// newer one (a fetch started before a rekey, say), and is refused as an
    /// `Ok` no-op. The check is made under the core's lock, next to the write.
    pub(crate) fn save_trust_cache(
        &self,
        cache: &TrustCache,
        user_id: Uuid,
    ) -> Result<(), HaloError> {
        let mut inner = self.lock_inner()?;
        let (store, key_id) = match &mut inner.phase {
            Phase::Locked { store, .. } => (store, None),
            Phase::Unlocked { repo, .. } => {
                let key_id = repo.key_id();
                (repo.store_mut(), Some(key_id))
            }
            _ => return Err(HaloError::invalid("No vault exists yet.")),
        };
        if cache_regresses(store, key_id, cache).map_err(st)? {
            return Ok(());
        }
        write_trust_cache(store, cache, user_id).map_err(st)
    }

    /// What this vault's database holds of the trust state. Damaged parts
    /// read as absent (the next online open replaces them) except that a
    /// damaged checkpoint is kept as an error: dropping it would drop the
    /// rollback check.
    pub(crate) fn stored_trust(&self) -> Result<StoredTrust, HaloError> {
        self.with_vault_store(|store| {
            let grant = store
                .meta_get(META_SERVER_GRANT)
                .map_err(st)?
                .and_then(|b| serde_json::from_slice::<Grant>(&b).ok());
            let log = store
                .meta_get(META_SERVER_LOG)
                .map_err(st)?
                .and_then(|b| decode_log(&b))
                .unwrap_or_default();
            let checkpoint = match store.meta_get(META_SERVER_CHECKPOINT).map_err(st)? {
                Some(b) => Some(decode_checkpoint(&b).ok_or_else(|| {
                    HaloError::new(
                        crate::ErrorKind::Corrupt,
                        "This device's record of the vault's member list is damaged.",
                        false,
                    )
                })?),
                None => None,
            };
            Ok(StoredTrust {
                grant,
                log,
                checkpoint,
            })
        })?
        .ok_or_else(|| HaloError::invalid("No vault exists yet."))
    }

    /// The cached grant and log, verified offline with `me` and the pins:
    /// everything an online open checks (replay, checkpoint, pins,
    /// commitments).
    pub(crate) fn verified_from_cache(
        &self,
        me: &UserKeyPair,
        pins: &PinStore,
    ) -> Result<Verified, HaloError> {
        let vault = self
            .header_vault_id()
            .ok_or_else(|| HaloError::invalid("No vault exists yet."))?;
        let stored = self.stored_trust()?;
        let user = self
            .with_vault_store(|store| store.meta_get(META_SERVER_USER).map_err(st))?
            .flatten()
            .and_then(|b| Uuid::from_slice(&b).ok());
        let (Some(grant), Some(user), false) = (stored.grant, user, stored.log.is_empty()) else {
            return Err(HaloError::new(
                crate::ErrorKind::Invalid,
                "This vault needs its member list from the server. Connect and sign in again.",
                true,
            ));
        };
        let who = Who {
            vault,
            user,
            me,
            pins,
        };
        verify(
            &who,
            &stored.log,
            stored.checkpoint,
            &grant,
            &Default::default(),
        )
    }

    /// Verifies the cached grant and log and unlocks. Works offline. Returns
    /// the vault key so Swift may keep it like any other.
    #[cfg(test)]
    pub(crate) fn unlock_with_grant(
        &self,
        me: &UserKeyPair,
        pins: &PinStore,
    ) -> Result<KeyHandoff, HaloError> {
        self.unlock_with_grant_for(self.locked_header()?, me, pins)
    }

    pub(crate) fn unlock_with_grant_for(
        &self,
        header: crate::halo_core::LockedHeader,
        me: &UserKeyPair,
        pins: &PinStore,
    ) -> Result<KeyHandoff, HaloError> {
        let verified = self.verified_from_cache(me, pins)?;
        header
            .verify_key(&verified.keys.vk)
            .map_err(HaloError::from_vault)?;
        let handoff = KeyHandoff {
            bytes: verified.keys.vk.as_bytes().to_vec(),
        };
        let keys = verified.keys;
        self.install_with(&header, move |_| keys, true)?;
        Ok(handoff)
    }

    /// An unlocked vault takes `keys` (the verified keys of the server
    /// vault it just became): credentials under the derived CAK are re-framed
    /// under the vault's CAK. A locked vault does the same when it unlocks.
    pub(crate) fn adopt_server_keys(&self, keys: VaultKeys) -> Result<(), HaloError> {
        let mut inner = self.lock_inner()?;
        if let Phase::Unlocked { repo, header, .. } = &mut inner.phase {
            repo.set_keys(keys);
            crate::halo_core::reframe_from_derived(repo, header.vault_id);
        }
        Ok(())
    }

    /// The unlocked vault moves to `keys` after a rotation (this device's own,
    /// or another Manager's): every readable record is re-encrypted under the
    /// new keys in place (an unsent edit included, still queued), the key
    /// check of the local header follows the new Vault Key, and the verified
    /// `cache` (the new grant and log the vault reopens from) is stored, all
    /// in one transaction ([`Repository::rekey_local`]). `new_cks` are fresh
    /// credential keys to use (a rotation's own); the rest keep theirs.
    ///
    /// Sync resumes through `ServerSync::keys_changed`, which pulls from 0.
    pub(crate) fn adopt_rekey(
        &self,
        keys: VaultKeys,
        new_cks: &HashMap<Uuid, VaultKey>,
        cache: &TrustCache,
        user: Uuid,
    ) -> Result<(), HaloError> {
        let mut inner = self.lock_inner()?;
        let Phase::Unlocked { repo, header, .. } = &mut inner.phase else {
            return Err(HaloError::locked());
        };
        // Only ever forward: a rekey that another thread already applied (or
        // an older one) leaves the vault, its keys and its cache as they are.
        let held = repo.key_id();
        if keys.key_id <= held
            || cache_regresses(repo.store_mut(), Some(held), cache).map_err(st)?
        {
            return Ok(());
        }
        let next = VaultHeader::for_server_vault(header.vault_id, &keys.vk)
            .map_err(HaloError::from_vault)?;
        let mut meta = trust_cache_meta(cache, user);
        meta.push((META_HEADER, next.to_json()));
        meta.push((META_SERVER_COVERAGE, Coverage::of(&keys).encode()));
        let pairs: Vec<(&str, Option<&[u8]>)> = meta
            .iter()
            .map(|(key, value)| (*key, Some(value.as_slice())))
            .collect();
        repo.rekey_local(keys, new_cks, &pairs)
            .map_err(HaloError::from_repo)?;
        *header = next;
        Ok(())
    }

    /// The unlocked vault takes `keys` of the same generation (the member's
    /// grant changed: a credential key added or taken away) and stores the
    /// verified `cache`. Records are untouched.
    pub(crate) fn update_server_keys(
        &self,
        keys: VaultKeys,
        cache: &TrustCache,
        user: Uuid,
    ) -> Result<(), HaloError> {
        let mut inner = self.lock_inner()?;
        let Phase::Unlocked { repo, .. } = &mut inner.phase else {
            return Err(HaloError::locked());
        };
        let key_id = repo.key_id();
        if cache_regresses(repo.store_mut(), Some(key_id), cache).map_err(st)? {
            return Ok(());
        }
        write_trust_cache(repo.store_mut(), cache, user).map_err(st)?;
        repo.set_keys(keys);
        Ok(())
    }

    /// The key material of the unlocked vault.
    pub(crate) fn server_keys(&self) -> Result<VaultKeys, HaloError> {
        self.with_unlocked(|repo, _, _, _| Ok(repo.keys().clone()))
    }

    /// The unlocked vault's key generation (what its records are sealed
    /// under); `None` when locked.
    pub(crate) fn server_key_id(&self) -> Option<u32> {
        match &self.lock_inner().ok()?.phase {
            Phase::Unlocked { repo, .. } => Some(repo.key_id()),
            _ => None,
        }
    }

    /// The unlocked vault's key, to seal it for the server.
    pub(crate) fn vault_key(&self) -> Result<VaultKey, HaloError> {
        match &self.lock_inner()?.phase {
            Phase::Unlocked { repo, .. } => Ok(repo.key().clone()),
            _ => Err(HaloError::locked()),
        }
    }

    /// Runs `hook` (with no lock held) whenever the outbox may have new
    /// entries; `None` removes it.
    pub(crate) fn set_server_hook(&self, hook: Option<Arc<dyn Fn() + Send + Sync>>) {
        *self.server_hook.lock().unwrap_or_else(|e| e.into_inner()) = hook;
    }
}

/// The meta pairs that cache a verified grant and log (see
/// [`HaloCore::save_trust_cache`]): the log, its checkpoint (the log's head),
/// the grant and the user it is sealed for.
fn trust_cache_meta(cache: &TrustCache, user: Uuid) -> Vec<(&'static str, Vec<u8>)> {
    let mut meta = vec![(META_SERVER_LOG, encode_log(&cache.log))];
    if let Some(head) = head_of(&cache.log) {
        meta.push((META_SERVER_CHECKPOINT, encode_checkpoint(&head)));
    }
    meta.push((
        META_SERVER_GRANT,
        serde_json::to_vec(&cache.grant).unwrap_or_default(),
    ));
    meta.push((META_SERVER_USER, user.as_bytes().to_vec()));
    meta
}

/// Writes the log, checkpoint, grant and user in one transaction.
pub(crate) fn write_trust_cache(
    store: &mut Store,
    cache: &TrustCache,
    user: Uuid,
) -> Result<(), halo_core_store::StoreError> {
    let meta = trust_cache_meta(cache, user);
    let pairs: Vec<(&str, Option<&[u8]>)> = meta
        .iter()
        .map(|(key, value)| (*key, Some(value.as_slice())))
        .collect();
    store.replace_rows_and_meta(&[], &pairs)
}

/// True when writing `cache` would move the trust state back: its log head is
/// below the stored checkpoint, or its grant is of a lower key generation than
/// `key_id`, the one the repository holds (`None` while locked).
pub(crate) fn cache_regresses(
    store: &Store,
    key_id: Option<u32>,
    cache: &TrustCache,
) -> Result<bool, halo_core_store::StoreError> {
    if key_id.is_some_and(|held| cache.grant.key_id < held) {
        return Ok(true);
    }
    let stored = store
        .meta_get(META_SERVER_CHECKPOINT)?
        .and_then(|b| decode_checkpoint(&b));
    Ok(match (stored, head_of(&cache.log)) {
        (Some(cp), Some(head)) => head.seq < cp.seq,
        (Some(_), None) => true,
        (None, _) => false,
    })
}

fn engine_error(e: HaloError) -> EngineError {
    EngineError(e.to_string())
}

fn is_header(id: &str, rtype: &str) -> bool {
    id == HEADER_RECORD_ID || rtype == RTYPE_VAULT_HEADER
}

/// The sync engine of one server vault, as `halo-sync-http` drives it.
pub(crate) struct ServerEngine {
    pub(crate) sync: Arc<SyncEngine>,
    hooks: Option<EngineHooks>,
}

/// What the account wants to hear from a vault's engine.
#[derive(Clone)]
pub(crate) struct EngineHooks {
    /// The server refused to store this record from this member, and the
    /// local copy was reverted.
    pub(crate) forbidden: Arc<dyn Fn(&str) + Send + Sync>,
    /// True for a key generation the vault's sync doesn't wait for: records
    /// under it can't be had (the verified log never reached it).
    pub(crate) ignored_key: Arc<dyn Fn(u32) -> bool + Send + Sync>,
}

impl ServerEngine {
    pub(crate) fn new(sync: Arc<SyncEngine>) -> Self {
        Self { sync, hooks: None }
    }

    pub(crate) fn with_hooks(mut self, hooks: EngineHooks) -> Self {
        self.hooks = Some(hooks);
        self
    }
}

impl Engine for ServerEngine {
    fn load_state(&self) -> Result<Option<Vec<u8>>, EngineError> {
        self.sync.load_engine_state().map_err(engine_error)
    }

    fn save_state(&self, state: Vec<u8>) -> Result<(), EngineError> {
        self.sync.save_engine_state(state).map_err(engine_error)
    }

    fn pending(&self, limit: u32, excluded: &[String]) -> Result<Vec<String>, EngineError> {
        let mut excluded = excluded.to_vec();
        excluded.push(HEADER_RECORD_ID.to_owned());
        Ok(self
            .sync
            .pending_changes_excluding(limit, excluded)
            .map_err(engine_error)?
            .into_iter()
            .map(|c| c.id)
            .collect())
    }

    fn outgoing(&self, id: &str) -> Result<Option<Outgoing>, EngineError> {
        if id == HEADER_RECORD_ID {
            return Ok(None);
        }
        // Overlays are sealed under the Personal Key (generation 0); every
        // other record under the vault key generation the repository holds,
        // read with the envelope under one lock.
        let (outgoing, key_id) = self
            .sync
            .outgoing_keyed(id.to_owned())
            .map_err(engine_error)?;
        Ok(outgoing.map(|o| Outgoing {
            key_id: if o.record_type == RTYPE_OVERLAY {
                0
            } else {
                key_id.unwrap_or(1)
            },
            id: o.id,
            rtype: o.record_type,
            schema: o.schema,
            version: o.version,
            envelope: o.envelope,
            deleted: o.deleted,
            generation: o.generation,
        }))
    }

    fn apply_remote(&self, records: Vec<Incoming>) -> Result<(), EngineError> {
        let records: Vec<RemoteRecord> = records
            .into_iter()
            .filter(|r| !is_header(&r.id, &r.rtype))
            .map(|r| RemoteRecord {
                id: r.id,
                record_type: r.rtype,
                schema: r.schema,
                version: r.version,
                envelope: r.envelope,
            })
            .collect();
        if records.is_empty() {
            return Ok(());
        }
        self.sync
            .apply_remote(records)
            .map(|_| ())
            .map_err(engine_error)
    }

    fn remote_deleted(&self, ids: Vec<String>) -> Result<(), EngineError> {
        let ids: Vec<String> = ids
            .into_iter()
            .filter(|id| id != HEADER_RECORD_ID)
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        self.sync
            .remote_deleted(ids)
            .map(|_| ())
            .map_err(engine_error)
    }

    fn push_succeeded(
        &self,
        id: &str,
        version: Vec<u8>,
        generation: u64,
    ) -> Result<bool, EngineError> {
        self.sync
            .push_succeeded(id.to_owned(), version, generation)
            .map_err(engine_error)
    }

    fn delete_succeeded(&self, id: &str) -> Result<bool, EngineError> {
        self.sync
            .delete_succeeded(id.to_owned())
            .map_err(engine_error)
    }

    fn reset(&self) -> Result<(), EngineError> {
        self.sync.restart_server().map_err(engine_error)
    }

    /// The member may not write `id` (their role or scope changed, or they
    /// edited a vault they can only view): the local copy goes back to the
    /// server's. A record the server never had is dropped; for one it has, the
    /// edit is discarded and the driver pulls again, which brings the server's
    /// copy back.
    fn forbidden(&self, id: &str) -> Result<(), EngineError> {
        if self
            .sync
            .discard_pending(id.to_owned())
            .map_err(engine_error)?
        {
            if let Some(hooks) = &self.hooks {
                (hooks.forbidden)(id);
            }
        }
        Ok(())
    }

    fn holds_key(&self, key_id: u32) -> bool {
        self.sync
            .core()
            .server_key_id()
            .is_some_and(|held| held >= key_id)
            || self
                .hooks
                .as_ref()
                .is_some_and(|hooks| (hooks.ignored_key)(key_id))
    }

    fn resolve_conflict(&self, id: &str, server: Incoming) -> Result<(), EngineError> {
        if is_header(id, &server.rtype) {
            return Ok(());
        }
        self.sync
            .resolve_conflict(
                id.to_owned(),
                RemoteRecord {
                    id: server.id,
                    record_type: server.rtype,
                    schema: server.schema,
                    version: server.version,
                    envelope: server.envelope,
                },
            )
            .map_err(engine_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_account::placeholder_key_pair;
    use crate::server_trust::{new_server_vault, test_vault};
    use crate::{ErrorKind, Position, VaultState};
    use halo_core_vault::{open_vault_key, KdfParams};
    use halo_server::testing::TestServer;
    use halo_server_api::{DeviceInfo, SignInRequest};
    use halo_sync_http::{pull, push, ApiClient, ServerUrl, Session, TokenSink};

    fn open(dir: &std::path::Path) -> Arc<HaloCore> {
        HaloCore::open_with_kdf(dir, KdfParams::INSECURE_FOR_TESTS).unwrap()
    }

    fn pins(dir: &std::path::Path) -> PinStore {
        PinStore::new(dir, "account")
    }

    fn server_core(
        keys: &UserKeyPair,
        vault: Uuid,
        user: Uuid,
    ) -> (tempfile::TempDir, Arc<HaloCore>, VaultKeys, TrustCache) {
        let dir = tempfile::tempdir().unwrap();
        let core = open(dir.path());
        let (vault_keys, cache) = test_vault(keys, user, vault);
        core.create_server_vault(vault, vault_keys.clone(), &cache, user)
            .unwrap();
        (dir, core, vault_keys, cache)
    }

    #[test]
    fn unreadable_server_metadata_aborts_both_restore_paths() {
        let (dir, core) = crate::halo_core::unlocked_test_core();
        let backup = dir.path().join("backup.sqlite");
        let path = backup.to_str().unwrap().to_owned();
        core.export_backup(path.clone()).unwrap();
        let db = dir.path().join("halo.sqlite");
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                rusqlite::params![META_ACCOUNT, b"server:test".as_slice()],
            )
            .unwrap();
            // SQLite accepts an integer here, but meta_get requires a blob.
            conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, 1)",
                [META_SERVER_CHECKPOINT],
            )
            .unwrap();
        }
        assert_eq!(
            core.restore_backup(path.clone()).unwrap_err().kind(),
            ErrorKind::Storage
        );
        assert_eq!(core.state(), VaultState::Unlocked);
        drop(core);
        let mut live = Store::open(&db).unwrap();
        live.meta_set(META_HEADER, b"broken").unwrap();
        drop(live);
        let err = crate::recover_backup(dir.path().to_str().unwrap().into(), path).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Storage);
        let live = Store::open(&db).unwrap();
        assert_eq!(live.meta_get(META_HEADER).unwrap().unwrap(), b"broken");
        assert!(!dir.path().join("snapshots").exists());
    }

    #[test]
    fn a_server_vault_unlocks_from_its_cached_grant_only() {
        let keys = UserKeyPair::generate();
        let (vault, user) = (Uuid::new_v4(), Uuid::new_v4());
        let (dir, core, vault_keys, cache) = server_core(&keys, vault, user);
        let vk = vault_keys.vk.clone();
        assert_eq!(core.state(), VaultState::Unlocked);
        assert_eq!(core.header_vault_id(), Some(vault));
        core.create_folder(None, "Servers".into(), Position::End)
            .unwrap();
        core.lock();
        let refused = core.unlock_with_passphrase("anything".into()).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Invalid);
        let pins = pins(dir.path());
        assert_eq!(
            core.unlock_with_grant(&UserKeyPair::generate(), &pins)
                .unwrap_err()
                .kind(),
            ErrorKind::WrongVaultKey
        );
        // Simulate a relock while the account fetches a grant. The old
        // attempt cannot publish unlocked state even with a valid grant.
        let started = core.locked_header().unwrap();
        core.lock();
        assert_eq!(
            core.unlock_with_grant_for(started, &keys, &pins)
                .unwrap_err()
                .kind(),
            ErrorKind::Locked
        );
        assert_eq!(core.state(), VaultState::Locked);
        let handoff = core.unlock_with_grant(&keys, &pins).unwrap();
        assert_eq!(handoff.bytes, vk.as_bytes().to_vec());
        assert_eq!(core.children(None).unwrap().len(), 1);
        drop(core);
        // From disk, offline.
        let again = open(dir.path());
        assert_eq!(again.state(), VaultState::Locked);
        again.unlock_with_grant(&keys, &pins).unwrap();
        assert_eq!(again.vault_key().unwrap().as_bytes(), vk.as_bytes());
        // A second create is refused.
        assert!(again
            .create_server_vault(vault, vault_keys, &cache, user)
            .is_err());
    }

    #[test]
    fn server_mode_queues_everything_but_never_the_header() {
        let dir = tempfile::tempdir().unwrap();
        let core = open(dir.path());
        core.create_vault("pw".into()).unwrap();
        let folder = core.create_folder(None, "A".into(), Position::End).unwrap();
        let sync = core.clone().sync();
        sync.enable("icloud-user".into()).unwrap();
        sync.enable_server("http://localhost:8080#ada").unwrap();
        assert!(sync.is_server_mode().unwrap());
        assert_eq!(sync.status().unwrap().phase, crate::SyncPhase::Active);
        let engine = ServerEngine::new(sync.clone());
        let pending = engine.pending(100, &[]).unwrap();
        assert!(pending.contains(&folder));
        assert!(!pending.contains(&HEADER_RECORD_ID.to_owned()));
        assert!(engine.outgoing(HEADER_RECORD_ID).unwrap().is_none());
        let out = engine.outgoing(&folder).unwrap().unwrap();
        assert_eq!(out.version, None);
        // A snapshot was taken before switching.
        assert!(dir.path().join("snapshots").exists());
        // A header record from the server is ignored.
        engine
            .apply_remote(vec![Incoming {
                id: HEADER_RECORD_ID.into(),
                rtype: RTYPE_VAULT_HEADER.into(),
                schema: 1,
                version: vec![0; 8],
                envelope: b"{}".to_vec(),
            }])
            .unwrap();
        assert_eq!(sync.status().unwrap().phase, crate::SyncPhase::Active);
        // A restored server: every version is forgotten and everything queued again.
        let version = halo_sync_http::seq_to_version(7);
        let gen = engine.outgoing(&folder).unwrap().unwrap().generation;
        engine.push_succeeded(&folder, version, gen).unwrap();
        assert!(!engine.pending(100, &[]).unwrap().contains(&folder));
        engine.reset().unwrap();
        assert!(engine.pending(100, &[]).unwrap().contains(&folder));
        assert_eq!(engine.outgoing(&folder).unwrap().unwrap().version, None);
        assert!(sync.is_server_mode().unwrap());
        sync.disable().unwrap();
        assert!(!sync.is_server_mode().unwrap());
        assert!(engine.reset().is_err());
    }

    #[test]
    fn the_engine_sends_the_repositorys_key_id_and_knows_which_keys_it_holds() {
        let keys = UserKeyPair::generate();
        let (_dir, core, vault_keys, _) = server_core(&keys, Uuid::new_v4(), Uuid::new_v4());
        let sync = core.clone().sync();
        sync.enable_server("test#ada").unwrap();
        let folder = core.create_folder(None, "A".into(), Position::End).unwrap();
        let engine = ServerEngine::new(sync);
        assert_eq!(engine.outgoing(&folder).unwrap().unwrap().key_id, 1);
        assert!(engine.holds_key(1));
        assert!(!engine.holds_key(2), "a newer generation isn't held yet");
        // After a rotation the repository holds the next generation.
        core.adopt_server_keys(VaultKeys {
            key_id: 2,
            ..vault_keys
        })
        .unwrap();
        assert!(engine.holds_key(2));
        assert_eq!(engine.outgoing(&folder).unwrap().unwrap().key_id, 2);
        // The envelope and the generation it goes out under are read together.
        let (record, key_id) = engine.sync.outgoing_keyed(folder.clone()).unwrap();
        assert!(record.is_some());
        assert_eq!(key_id, Some(2));
        // A locked vault holds nothing.
        core.lock();
        assert!(!engine.holds_key(1));
    }

    struct NoSink;
    impl TokenSink for NoSink {
        fn save_refresh_token(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn two_cores_sync_through_the_server() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let server = rt.block_on(TestServer::start());
        let ada = rt.block_on(server.add_user("ada", "password-1"));
        let api = ApiClient::new(ServerUrl::parse(&server.url()).unwrap());
        let sign_in = |name: &str| {
            let resp = rt
                .block_on(api.sign_in(&SignInRequest {
                    username: "ada".into(),
                    password: "password-1".into(),
                    totp: server.totp(&ada),
                    device: DeviceInfo {
                        name: name.into(),
                        platform: "test".into(),
                    },
                }))
                .unwrap();
            Session::signed_in(api.clone(), &resp, Arc::new(NoSink))
        };
        let (mac, phone) = (sign_in("Mac"), sign_in("iPhone"));
        let keys = UserKeyPair::generate();
        let vault = Uuid::new_v4();
        let (vk, cak) = (VaultKey::generate(), VaultKey::generate());
        let new = new_server_vault(&keys, ada.id, vault, &vk, &cak).unwrap();
        let da = tempfile::tempdir().unwrap();
        let a = open(da.path());
        a.create_server_vault(
            vault,
            VaultKeys::new(vk, 1).with_cak(2, cak),
            &new.cache,
            ada.id,
        )
        .unwrap();
        let access = rt.block_on(mac.access()).unwrap();
        rt.block_on(api.put_key_pair(&access, &placeholder_key_pair(&keys)))
            .unwrap();
        rt.block_on(api.create_vault(&access, &new.request))
            .unwrap();
        let sa = a.clone().sync();
        sa.enable_server("test#ada").unwrap();
        let folder = a.create_folder(None, "Lab".into(), Position::End).unwrap();
        let ea = ServerEngine::new(sa);
        rt.block_on(push(&mac, vault, &ea)).unwrap();

        // The phone opens the grant from GET /vaults.
        let access = rt.block_on(phone.access()).unwrap();
        let list = rt.block_on(api.vaults(&access)).unwrap();
        let grant = list.vaults[0].grant.clone();
        let opened = open_vault_key(&keys, vault, ada.id, grant.wrapped_vk.as_bytes()).unwrap();
        let opened_cak = halo_core_vault::open_cak(
            &keys,
            vault,
            ada.id,
            grant.wrapped_cak.as_ref().unwrap().as_bytes(),
        )
        .unwrap();
        let db = tempfile::tempdir().unwrap();
        let b = open(db.path());
        b.create_server_vault(
            vault,
            VaultKeys::new(opened, 1).with_cak(2, opened_cak),
            &TrustCache {
                grant,
                log: new.cache.log.clone(),
            },
            ada.id,
        )
        .unwrap();
        let sb = b.clone().sync();
        sb.enable_server("test#ada").unwrap();
        let eb = ServerEngine::new(sb);
        rt.block_on(pull(&phone, vault, &eb)).unwrap();
        rt.block_on(push(&phone, vault, &eb)).unwrap();
        assert_eq!(b.node(folder.clone()).unwrap().name, "Lab");

        b.rename(folder.clone(), "Lab 2".into()).unwrap();
        rt.block_on(push(&phone, vault, &eb)).unwrap();
        rt.block_on(pull(&mac, vault, &ea)).unwrap();
        assert_eq!(a.node(folder).unwrap().name, "Lab 2");
        assert_eq!(ea.pending(10, &[]).unwrap(), Vec::<String>::new());
        drop(server);
    }
}

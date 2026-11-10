//! Server vaults inside one core (spec 2026-11-08 §5.2): no passphrase
//! header; the vault key comes from the user's grant, sealed to their X25519
//! key. The grant is cached in the vault's own database (it is sealed, so
//! that is safe), which lets a server vault unlock offline. The local header
//! only carries the key check ([`VaultHeader::for_server_vault`]), or is the
//! old iCloud header for a moved vault.
//!
//! [`ServerEngine`] adapts the passive [`SyncEngine`] to `halo-sync-http`'s
//! [`Engine`] trait. Server vaults never send or take the vault header record.

use std::collections::BTreeMap;
use std::sync::Arc;

use halo_core_model::Tree;
use halo_core_store::{sync_keys, Repository, Store};
use halo_core_vault::{derive_cak, open_vault_key, UserKeyPair, VaultHeader, VaultKey};
use halo_sync_http::{Engine, EngineError, Incoming, Outgoing};
use uuid::Uuid;

use crate::error::HaloError;
use crate::halo_core::{ChangeSet, CoreStatus, HaloCore, KeyHandoff, Phase, META_HEADER};
use crate::server_move::META_ICLOUD_COPY;
use crate::sync::{RemoteRecord, SyncEngine, HEADER_RECORD_ID, RTYPE_VAULT_HEADER};
use crate::sync::{META_SERVER_MOVE, SERVER_ACCOUNT_PREFIX};
use halo_core_store::sync_keys::ACCOUNT as META_ACCOUNT;

/// The vault key sealed to this user (the grant's `wrapped_vk`).
pub(crate) const META_SERVER_GRANT: &str = "server_grant";
/// The user id the grant is sealed for (its associated data).
pub(crate) const META_SERVER_USER: &str = "server_user";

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

/// A server vault's own state, kept across a restore into it: the cached
/// grant, the user it is sealed for, and the `server:` sync account.
pub(crate) struct ServerState {
    grant: Option<Vec<u8>>,
    user: Option<Vec<u8>>,
    account: Vec<u8>,
}

/// The server state of `live` when its sync account is a server's. A store
/// whose meta can't be read has none to carry.
pub(crate) fn server_state_of(live: &Store) -> Option<ServerState> {
    let account = live.meta_get(META_ACCOUNT).ok()??;
    if !account.starts_with(SERVER_ACCOUNT_PREFIX.as_bytes()) {
        return None;
    }
    Some(ServerState {
        grant: live.meta_get(META_SERVER_GRANT).ok()?,
        user: live.meta_get(META_SERVER_USER).ok()?,
        account,
    })
}

/// Gives a prepared restore (`staged`, before it replaces the live database)
/// the live vault's server state, or none at all.
///
/// With `carried` (the live vault syncs with a server), the copy gets the
/// live grant, user and account and awaits a first fetch, whatever the
/// backup had: the vault stays the server vault it is registered as and
/// unlocks with the grant. Without, the server-only keys a backup may still
/// carry (one made before backups dropped them) are removed, and a `server:`
/// account with them, sync off: the copy is a plain vault, not half a server
/// vault. Another account (iCloud) stays as the backup has it.
pub(crate) fn settle_restored_server_state(
    staged: &mut Store,
    carried: Option<ServerState>,
) -> Result<(), halo_core_store::StoreError> {
    let set = |store: &mut Store, key: &str, value: Option<&[u8]>| match value {
        Some(value) => store.meta_set(key, value),
        None => store.meta_remove(key),
    };
    match carried {
        Some(state) => {
            set(staged, META_SERVER_GRANT, state.grant.as_deref())?;
            set(staged, META_SERVER_USER, state.user.as_deref())?;
            staged.meta_set(META_ACCOUNT, &state.account)?;
            staged.meta_set(sync_keys::PHASE, sync_keys::PHASE_AWAITING)?;
        }
        None => {
            for key in [
                META_SERVER_GRANT,
                META_SERVER_USER,
                META_SERVER_MOVE,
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
    /// `vault_id`, the cached grant, and the vault unlocked with `key`.
    /// For a new server vault and for attaching an existing one (its records
    /// arrive with the first pull).
    pub(crate) fn create_server_vault(
        &self,
        vault_id: Uuid,
        key: VaultKey,
        grant: &[u8],
        user_id: Uuid,
    ) -> Result<(), HaloError> {
        let header =
            VaultHeader::for_server_vault(vault_id, &key).map_err(HaloError::from_vault)?;
        {
            let mut inner = self.lock_inner()?;
            let mut store = match std::mem::replace(&mut inner.phase, Phase::Swapping) {
                Phase::NoVault { store } => store,
                other => {
                    inner.phase = other;
                    return Err(HaloError::invalid("A vault already exists."));
                }
            };
            let written = store
                .meta_set(META_SERVER_GRANT, grant)
                .and_then(|_| store.meta_set(META_SERVER_USER, user_id.as_bytes()))
                .and_then(|_| store.meta_set(META_HEADER, &header.to_json()));
            if let Err(e) = written {
                inner.phase = Phase::NoVault { store };
                return Err(st(e));
            }
            let cak = derive_cak(&key, vault_id);
            let repo = Repository::new_verified(store, key, header.key_id).with_cak(cak);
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

    /// Caches the grant of an existing vault (Move to Server, converting a moved vault).
    pub(crate) fn save_server_grant(&self, grant: &[u8], user_id: Uuid) -> Result<(), HaloError> {
        let mut inner = self.lock_inner()?;
        let store = match &mut inner.phase {
            Phase::Locked { store, .. } => store,
            Phase::Unlocked { repo, .. } => repo.store_mut(),
            _ => return Err(HaloError::invalid("No vault exists yet.")),
        };
        store.meta_set(META_SERVER_GRANT, grant).map_err(st)?;
        store
            .meta_set(META_SERVER_USER, user_id.as_bytes())
            .map_err(st)
    }

    /// Opens the cached grant with the user's key pair and unlocks. Works
    /// offline. Returns the vault key so Swift may keep it like any other.
    pub(crate) fn unlock_with_grant(&self, keys: &UserKeyPair) -> Result<KeyHandoff, HaloError> {
        let header = self.locked_header()?;
        let (grant, user) = {
            let inner = self.lock_inner()?;
            let Phase::Locked { store, .. } = &inner.phase else {
                return Err(HaloError::invalid("The vault is already unlocked."));
            };
            (
                store.meta_get(META_SERVER_GRANT).map_err(st)?,
                store.meta_get(META_SERVER_USER).map_err(st)?,
            )
        };
        let (Some(grant), Some(user)) = (grant, user) else {
            return Err(HaloError::invalid(
                "This vault has no server key yet. Sign in to the server again.",
            ));
        };
        let user = Uuid::from_slice(&user).map_err(|_| HaloError::invalid("Bad server user."))?;
        let key = open_vault_key(keys, header.vault_id, user, &grant).map_err(|_| {
            HaloError::new(
                crate::ErrorKind::WrongVaultKey,
                "Your server key doesn't open this vault.",
                false,
            )
        })?;
        header.verify_key(&key).map_err(HaloError::from_vault)?;
        self.handoff_and_install(&header, key)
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

fn engine_error(e: HaloError) -> EngineError {
    EngineError(e.to_string())
}

fn is_header(id: &str, rtype: &str) -> bool {
    id == HEADER_RECORD_ID || rtype == RTYPE_VAULT_HEADER
}

/// The sync engine of one server vault, as `halo-sync-http` drives it.
pub(crate) struct ServerEngine {
    pub(crate) sync: Arc<SyncEngine>,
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
        Ok(self
            .sync
            .outgoing(id.to_owned())
            .map_err(engine_error)?
            .map(|o| Outgoing {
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
    use crate::{ErrorKind, Position, VaultState};
    use halo_core_vault::{seal_vault_key, KdfParams};
    use halo_server::testing::TestServer;
    use halo_server_api::{Blob, CreateVaultRequest, DeviceInfo, SignInRequest};
    use halo_sync_http::{pull, push, ApiClient, ServerUrl, Session, TokenSink};

    fn open(dir: &std::path::Path) -> Arc<HaloCore> {
        HaloCore::open_with_kdf(dir, KdfParams::INSECURE_FOR_TESTS).unwrap()
    }

    fn server_core(
        keys: &UserKeyPair,
        vault: Uuid,
        user: Uuid,
        vk: &VaultKey,
    ) -> (tempfile::TempDir, Arc<HaloCore>, Vec<u8>) {
        let dir = tempfile::tempdir().unwrap();
        let core = open(dir.path());
        let grant = seal_vault_key(&keys.public(), vault, user, vk).unwrap();
        core.create_server_vault(vault, vk.clone(), &grant, user)
            .unwrap();
        (dir, core, grant)
    }

    #[test]
    fn a_server_vault_unlocks_from_its_cached_grant_only() {
        let keys = UserKeyPair::generate();
        let (vault, user, vk) = (Uuid::new_v4(), Uuid::new_v4(), VaultKey::generate());
        let (dir, core, _) = server_core(&keys, vault, user, &vk);
        assert_eq!(core.state(), VaultState::Unlocked);
        assert_eq!(core.header_vault_id(), Some(vault));
        core.create_folder(None, "Servers".into(), Position::End)
            .unwrap();
        core.lock();
        let refused = core.unlock_with_passphrase("anything".into()).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Invalid);
        assert_eq!(
            core.unlock_with_grant(&UserKeyPair::generate())
                .unwrap_err()
                .kind(),
            ErrorKind::WrongVaultKey
        );
        let handoff = core.unlock_with_grant(&keys).unwrap();
        assert_eq!(handoff.bytes, vk.as_bytes().to_vec());
        assert_eq!(core.children(None).unwrap().len(), 1);
        drop(core);
        // From disk, offline.
        let again = open(dir.path());
        assert_eq!(again.state(), VaultState::Locked);
        again.unlock_with_grant(&keys).unwrap();
        assert_eq!(again.vault_key().unwrap().as_bytes(), vk.as_bytes());
        // A second create is refused.
        assert!(again
            .create_server_vault(vault, vk.clone(), &[1], user)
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
        let engine = ServerEngine { sync: sync.clone() };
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
        let (vault, vk) = (Uuid::new_v4(), VaultKey::generate());
        let (_da, a, grant) = server_core(&keys, vault, ada.id, &vk);
        let access = rt.block_on(mac.access()).unwrap();
        rt.block_on(api.create_vault(
            &access,
            &CreateVaultRequest {
                id: vault,
                // Real genesis entries arrive with the shared-vault client; the
                // server ignores both until then.
                genesis: Blob(Vec::new()),
                wrapped_vk: Blob(grant),
                wrapped_cak: Blob(Vec::new()),
            },
        ))
        .unwrap();
        let sa = a.clone().sync();
        sa.enable_server("test#ada").unwrap();
        let folder = a.create_folder(None, "Lab".into(), Position::End).unwrap();
        let ea = ServerEngine { sync: sa };
        rt.block_on(push(&mac, vault, &ea)).unwrap();

        // The phone opens the grant from GET /vaults.
        let access = rt.block_on(phone.access()).unwrap();
        let list = rt.block_on(api.vaults(&access)).unwrap();
        let wrapped = list.vaults[0].grant.wrapped_vk.as_bytes().to_vec();
        let opened = open_vault_key(&keys, vault, ada.id, &wrapped).unwrap();
        let db = tempfile::tempdir().unwrap();
        let b = open(db.path());
        b.create_server_vault(vault, opened, &wrapped, ada.id)
            .unwrap();
        let sb = b.clone().sync();
        sb.enable_server("test#ada").unwrap();
        let eb = ServerEngine { sync: sb };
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

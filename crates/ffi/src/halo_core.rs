use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use halo_core_model::{Credential, Tree, VaultSettings};
use halo_core_store::{Repository, Store, VaultKeys};
use halo_core_vault::{
    create_vault_with_id, derive_cak, KdfParams, RecoveryKey, VaultError, VaultHeader, VaultKey,
    CAK_DERIVED_KEY_ID,
};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

use crate::backup::snapshot_before_restore;
use crate::error::HaloError;

const DB_FILE: &str = "halo.sqlite";
pub(crate) use halo_core_store::META_HEADER;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum VaultState {
    NoVault,
    Locked,
    Unlocked,
    /// Terminal failure: discard this core and reopen the vault.
    Failed,
}

/// The 32-byte vault key, handed to Swift only so it can be stored in the Keychain.
#[derive(Clone, Zeroize, uniffi::Record)]
pub struct KeyHandoff {
    pub bytes: Vec<u8>,
}

impl fmt::Debug for KeyHandoff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeyHandoff(***)")
    }
}

#[derive(Clone, Zeroize, uniffi::Record)]
pub struct NewVaultInfo {
    /// Shown once; never stored by Halo.
    pub recovery_code: String,
    pub key: KeyHandoff,
}

impl fmt::Debug for NewVaultInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NewVaultInfo { recovery_code: ***, key: *** }")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct CoreStatus {
    pub quarantined: u32,
    pub unreadable: u32,
    pub newer_schema: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct ChangeSet {
    pub nodes: Vec<String>,
    /// True when any list may need re-fetching or re-sorting: parents, order,
    /// visibility (Trash or restore) or the set of nodes changed, or any
    /// shown-in-lists attribute changed (name, address, icon, color, favorite).
    /// A name change always sets it, because some lists are sorted by name.
    /// An endpoint label alone does not.
    pub structure: bool,
    /// True when credentials or their `used_by` counts may have changed:
    /// a credential was created, updated or deleted, a credential slot was set,
    /// or nodes or endpoints that may reference a credential were removed.
    pub credentials: bool,
    pub vault: bool,
}

/// Implemented in Swift. Called without any core lock held; may call back in.
#[uniffi::export(with_foreign)]
pub trait CoreListener: Send + Sync {
    fn changed(&self, change: ChangeSet);
}

pub(crate) enum Phase {
    NoVault {
        store: Store,
    },
    Locked {
        store: Store,
        header: VaultHeader,
    },
    Unlocked {
        repo: Repository,
        header: VaultHeader,
        tree: Tree,
        credentials: BTreeMap<Uuid, Credential>,
        status: CoreStatus,
    },
    /// Only while a method swaps phases under the lock.
    Swapping,
}

/// The credentials a read sees: the vault's own (those this device can
/// decrypt; an unreadable one is simply absent) and, behind them, the member's
/// private "Save for me" sign-ins ([`Creds::overlay`]). Derefs to the map of
/// the vault's own credentials.
pub(crate) struct Creds<'a> {
    shared: &'a BTreeMap<Uuid, Credential>,
    repo: Option<&'a Repository>,
}

impl<'a> Creds<'a> {
    /// A view with no overlays (a plain map of credentials), for tests.
    #[cfg(test)]
    pub(crate) fn of(shared: &'a BTreeMap<Uuid, Credential>) -> Self {
        Self { shared, repo: None }
    }

    /// The member's saved sign-in for `host`, if they saved one and the vault
    /// holds their Personal Key (derived when the vault opens). Read on demand,
    /// so it is always current.
    pub(crate) fn overlay(&self, host: Uuid) -> Option<Credential> {
        self.repo?
            .overlay_for_host(host)
            .ok()
            .flatten()
            .map(|entry| entry.credential)
    }
}

impl std::ops::Deref for Creds<'_> {
    type Target = BTreeMap<Uuid, Credential>;
    fn deref(&self) -> &Self::Target {
        self.shared
    }
}

pub(crate) struct Inner {
    pub(crate) phase: Phase,
    pub(crate) kdf: KdfParams,
    lock_generation: u64,
}

/// A repeated lock cancels earlier unlocks even when the header is unchanged.
pub(crate) struct LockedHeader {
    header: VaultHeader,
    pub(crate) session: Option<Arc<halo_sync_http::Session>>,
    generation: u64,
}

impl std::ops::Deref for LockedHeader {
    type Target = VaultHeader;

    fn deref(&self) -> &VaultHeader {
        &self.header
    }
}

#[derive(uniffi::Object)]
pub struct HaloCore {
    // Restore replaces the store. A local move spans several separate inner locks.
    // Count replacements even when the backup has the same key and header.
    store_change: Mutex<u64>,
    inner: Mutex<Inner>,
    listener: Mutex<Option<Arc<dyn CoreListener>>>,
    /// Created on the first `open_ssh`; sessions run on the process-wide runtime.
    sessions: OnceLock<halo_session::SessionManager>,
    /// The vault id `create_vault` gives a new vault, set by the registry so
    /// the folder name and the header agree. Random when unset.
    pub(crate) intended_vault_id: OnceLock<Uuid>,
    /// Halo's data folder (snapshots go in `snapshots/` inside it).
    pub(crate) data_dir: PathBuf,
    pub(crate) sync_listener: Mutex<Option<Arc<dyn crate::sync::SyncListener>>>,
    /// The certificate `list_proxmox_guests` last saw for each host and port;
    /// `trust_proxmox_certificate` pins only one of these.
    pub(crate) proxmox_seen: Mutex<HashMap<(String, u16), halo_session::CertInfo>>,
    /// Told when the outbox may have new entries, for server vaults: the
    /// Rust sync driver pushes them (Swift's listener may be set too).
    pub(crate) server_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// The member's role and scope as last read from the cached member log.
    pub(crate) access_memo: Mutex<crate::server_access::AccessMemo>,
}

/// The header changed while a slow header update was running; retryable.
fn header_changed() -> HaloError {
    HaloError::new(
        crate::error::ErrorKind::Invalid,
        "The vault changed while this was running. Try again.",
        true,
    )
}

/// Maps an error from a passphrase or Recovery Key unlock. The secret already
/// unwrapped the key, so a failed key check means the header is damaged, not
/// that a saved key belongs to another vault.
fn from_header_unlock(e: VaultError) -> HaloError {
    match e {
        VaultError::WrongVaultKey => HaloError::from_vault(VaultError::Malformed),
        other => HaloError::from_vault(other),
    }
}

/// Credentials re-sealed per `migrate_credentials` call.
const MIGRATE_BATCH: usize = 50;

/// Re-seals old-format credentials into the keyed format, in batches, unless
/// the iCloud sync phase is still awaiting its first fetch (the zone may hold
/// keyed copies this device has not merged yet; `initial_fetch_done` runs this
/// later). A failure never blocks the caller: both formats stay readable and
/// the next unlock retries. Returns how many credentials were queued.
pub(crate) fn migrate_credentials_best_effort(repo: &mut Repository, now: i64) -> usize {
    use halo_core_store::sync_keys::{PHASE, PHASE_AWAITING};
    // A Viewer's rewrites would be refused by the server.
    if crate::server_access::read_only(repo.store()) {
        return 0;
    }
    match repo.store().meta_get(PHASE) {
        Ok(Some(p)) if p == PHASE_AWAITING => return 0,
        Ok(_) => {}
        Err(_) => return 0,
    }
    let mut total = 0;
    loop {
        match repo.migrate_credentials(now, MIGRATE_BATCH) {
            Ok(r) => {
                total += r.migrated;
                if r.remaining == 0 || r.migrated == 0 {
                    return total;
                }
            }
            Err(_) => return total,
        }
    }
}

/// Re-frames the credentials still under the derived CAK (key id 1) under the
/// repository's own CAK, for a vault that left the derived one (a moved
/// vault's first open as a server vault). Rows are written without queueing:
/// their content is unchanged, and peers still on the derived CAK mustn't
/// be sent frames they can't read. Best effort: what isn't re-framed stays
/// as it is (unreadable until the next open retries).
pub(crate) fn reframe_from_derived(repo: &mut Repository, vault_id: Uuid) {
    let Some((cak_id, cak)) = repo.keys().cak.clone() else {
        return;
    };
    if cak_id == CAK_DERIVED_KEY_ID {
        return;
    }
    let derived = derive_cak(repo.key(), vault_id);
    let Ok(rows) = repo.reframed_credentials((CAK_DERIVED_KEY_ID, &derived), (cak_id, &cak)) else {
        return;
    };
    for row in rows {
        if repo.store_mut().put_remote(&row).is_err() {
            return;
        }
    }
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn private_dir_builder() -> std::fs::DirBuilder {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
}

impl HaloCore {
    pub(crate) fn open_with_kdf(data_dir: &Path, kdf: KdfParams) -> Result<Arc<Self>, HaloError> {
        private_dir_builder()
            .recursive(true)
            .create(data_dir)
            .map_err(HaloError::io)?;
        let store = Store::open(&data_dir.join(DB_FILE)).map_err(HaloError::from_store)?;
        let phase = match store.meta_get(META_HEADER).map_err(HaloError::from_store)? {
            None => Phase::NoVault { store },
            Some(bytes) => Phase::Locked {
                header: VaultHeader::from_json(&bytes).map_err(|error| match error {
                    VaultError::Malformed => HaloError::new(
                        crate::error::ErrorKind::CorruptHeader,
                        "The vault header is damaged. Restore a backup to recover it.",
                        false,
                    ),
                    other => HaloError::from_vault(other),
                })?,
                store,
            },
        };
        Ok(Arc::new(Self {
            inner: Mutex::new(Inner {
                phase,
                kdf,
                lock_generation: 0,
            }),
            listener: Mutex::new(None),
            sessions: OnceLock::new(),
            intended_vault_id: OnceLock::new(),
            data_dir: data_dir.to_path_buf(),
            sync_listener: Mutex::new(None),
            proxmox_seen: Mutex::new(HashMap::new()),
            server_hook: Mutex::new(None),
            access_memo: Mutex::default(),
            store_change: Mutex::new(0),
        }))
    }

    pub(crate) fn begin_store_change(&self) -> Result<MutexGuard<'_, u64>, HaloError> {
        self.store_change
            .try_lock()
            .map_err(|_| HaloError::in_use("A move or restore is in progress. Try again.".into()))
    }

    pub(crate) fn check_move_header(&self, started: &LockedHeader) -> Result<(), HaloError> {
        match &self.lock_inner()?.phase {
            Phase::Locked { header, .. } | Phase::Unlocked { header, .. }
                if *header == started.header =>
            {
                Ok(())
            }
            _ => Err(header_changed()),
        }
    }

    pub(crate) fn lock_inner(&self) -> Result<MutexGuard<'_, Inner>, HaloError> {
        // A panic may have committed storage changes and consumed the old phase.
        // Never revive that state or continue using a partially transitioned core.
        self.inner.lock().map_err(|_| {
            HaloError::new(
                crate::ErrorKind::Unexpected,
                "Halo core failed. Restart Halo to reopen the vault.",
                false,
            )
        })
    }

    /// Persists `next` and installs it, only if the unlocked vault's header is
    /// still `snapshot` (the one the slow derivation started from). Notifies
    /// `vault` after releasing the lock.
    fn replace_header(&self, snapshot: &VaultHeader, next: VaultHeader) -> Result<(), HaloError> {
        {
            let mut inner = self.lock_inner()?;
            match &mut inner.phase {
                Phase::Unlocked {
                    repo,
                    header: current,
                    ..
                } if *current == *snapshot => {
                    let queue_upload = crate::sync::phase_of(repo.store())
                        .map_err(HaloError::from_store)?
                        != crate::sync::SyncPhase::Off;
                    repo.store_mut()
                        .replace_vault_header(
                            &next.to_json(),
                            if queue_upload {
                                halo_core_store::HeaderUpload::Queue
                            } else {
                                halo_core_store::HeaderUpload::Skip
                            },
                        )
                        .map_err(HaloError::from_store)?;
                    *current = next;
                }
                Phase::Unlocked { .. } => return Err(header_changed()),
                _ => return Err(HaloError::locked()),
            }
        }
        self.notify(ChangeSet {
            vault: true,
            ..ChangeSet::default()
        });
        self.outbox_changed();
        Ok(())
    }

    /// Calls the listener with no core lock held.
    pub(crate) fn notify(&self, change: ChangeSet) {
        let listener = self
            .listener
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(listener) = listener {
            listener.changed(change);
        }
    }

    /// Tells the sync driver the outbox may have new entries. No lock held.
    pub(crate) fn outbox_changed(&self) {
        let listener = self
            .sync_listener
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(listener) = listener {
            listener.outbox_changed();
        }
        let hook = self
            .server_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    pub(crate) fn vault_changed(&self) {
        self.notify(ChangeSet {
            structure: true,
            vault: true,
            ..ChangeSet::default()
        });
    }

    pub(crate) fn locked_header(&self) -> Result<LockedHeader, HaloError> {
        let inner = self.lock_inner()?;
        match &inner.phase {
            Phase::Locked { store, header } => {
                let bytes = store
                    .meta_get(META_HEADER)
                    .map_err(HaloError::from_store)?
                    .ok_or_else(|| HaloError::invalid("Restore a backup to recover this vault."))?;
                let stored = VaultHeader::from_json(&bytes).map_err(HaloError::from_vault)?;
                if stored != *header {
                    return Err(HaloError::invalid(
                        "The vault changed. Reopen it before unlocking.",
                    ));
                }
                Ok(LockedHeader {
                    header: stored,
                    session: None,
                    generation: inner.lock_generation,
                })
            }
            Phase::Unlocked { .. } => Err(HaloError::invalid("The vault is already unlocked.")),
            Phase::NoVault { .. } => Err(HaloError::invalid("No vault exists yet.")),
            Phase::Swapping => Err(HaloError::unexpected("The vault is changing state.")),
        }
    }

    /// Installs a key already verified against `header` and loads the tree.
    pub(crate) fn install(&self, header: &LockedHeader, key: VaultKey) -> Result<(), HaloError> {
        self.install_with(
            header,
            move |current| {
                let cak = derive_cak(&key, current.vault_id);
                VaultKeys::new(key, current.key_id).with_derived_cak(cak)
            },
            false,
        )
    }

    /// [`Self::install`] with the key material `keys` builds for the stored
    /// header. A server vault (`server`) whose CAK isn't the derived one has
    /// its credentials still framed under the derived CAK (a moved vault)
    /// re-framed under it first, without queueing them for sync.
    pub(crate) fn install_with(
        &self,
        header: &LockedHeader,
        keys: impl FnOnce(&VaultHeader) -> VaultKeys,
        server: bool,
    ) -> Result<(), HaloError> {
        {
            let mut inner = self.lock_inner()?;
            if inner.lock_generation != header.generation {
                return Err(HaloError::locked());
            }
            // Reject an already retired session before any unlock-time writes.
            // Check again at publication without holding the guard across I/O.
            if let Some(session) = &header.session {
                drop(session.signed_in_guard().map_err(|_| {
                    HaloError::new(crate::ErrorKind::SignedOut, "Sign in again.", false)
                })?);
            }
            // A move can switch to server sync after the caller read an iCloud
            // key. Check under the same lock as installation, before swapping.
            if !server {
                if let Phase::Locked { store, .. } = &inner.phase {
                    if crate::sync::server_store(store)? {
                        return Err(HaloError::invalid(
                            "This vault is on a server. Unlock it with your server account.",
                        ));
                    }
                }
            }
            let (store, current) = match std::mem::replace(&mut inner.phase, Phase::Swapping) {
                Phase::Locked {
                    store,
                    header: current,
                } if current == header.header => (store, current),
                other => {
                    inner.phase = other;
                    return Err(HaloError::invalid("The vault changed while unlocking."));
                }
            };
            let mut repo = Repository::with_keys(store, keys(&current), true);
            if server {
                reframe_from_derived(&mut repo, current.vault_id);
            }
            let now = now_ms();
            let mut current = current;
            if let Err(e) = crate::sync::on_unlock(&mut repo, &mut current, now) {
                inner.phase = Phase::Locked {
                    store: repo.into_store(),
                    header: current,
                };
                return Err(e);
            }
            migrate_credentials_best_effort(&mut repo, now);
            let loaded = repo
                .load_tree(now)
                .map_err(HaloError::from_repo)
                .and_then(|tree| {
                    let creds = repo.load_credentials(now).map_err(HaloError::from_repo)?;
                    let quarantined = repo
                        .store()
                        .quarantine_count()
                        .map_err(HaloError::from_store)?;
                    Ok((tree, creds, quarantined))
                });
            match loaded {
                Ok((loaded, creds, quarantined)) => {
                    let status = CoreStatus {
                        quarantined,
                        unreadable: (loaded.unreadable + creds.unreadable) as u32,
                        newer_schema: (loaded.newer_schema + creds.newer_schema) as u32,
                    };
                    let credentials = creds.credentials.into_iter().map(|c| (c.id, c)).collect();
                    // Sign-out and publication must be ordered even before
                    // the sync observer reaches this particular vault.
                    let _permit = match header
                        .session
                        .as_ref()
                        .map(|s| s.signed_in_guard())
                        .transpose()
                    {
                        Ok(permit) => permit,
                        Err(_) => {
                            inner.phase = Phase::Locked {
                                store: repo.into_store(),
                                header: current,
                            };
                            return Err(HaloError::new(
                                crate::ErrorKind::SignedOut,
                                "Sign in again.",
                                false,
                            ));
                        }
                    };
                    inner.phase = Phase::Unlocked {
                        repo,
                        header: current,
                        tree: loaded.tree,
                        credentials,
                        status,
                    };
                }
                Err(e) => {
                    inner.phase = Phase::Locked {
                        store: repo.into_store(),
                        header: current,
                    };
                    return Err(e);
                }
            }
        }
        self.vault_changed();
        self.outbox_changed();
        Ok(())
    }

    pub(crate) fn handoff_and_install(
        &self,
        header: &LockedHeader,
        key: VaultKey,
    ) -> Result<KeyHandoff, HaloError> {
        let mut handoff = KeyHandoff {
            bytes: key.as_bytes().to_vec(),
        };
        if let Err(e) = self.install(header, key) {
            handoff.zeroize();
            return Err(e);
        }
        Ok(handoff)
    }

    /// Runs a query against the unlocked vault.
    ///
    /// `f` runs while the core lock is held: it must not call back into
    /// `HaloCore` (that would deadlock).
    pub(crate) fn read<R>(
        &self,
        f: impl FnOnce(&Tree, &Creds<'_>) -> Result<R, HaloError>,
    ) -> Result<R, HaloError> {
        match &self.lock_inner()?.phase {
            Phase::Unlocked {
                tree,
                credentials,
                repo,
                ..
            } => f(
                tree,
                &Creds {
                    shared: credentials,
                    repo: Some(repo),
                },
            ),
            _ => Err(HaloError::locked()),
        }
    }

    /// Runs `f` against the unlocked vault without notifying or queuing a sync
    /// wake-up: for reading (and gathering records to copy elsewhere). Same
    /// locking rules as `read`.
    pub(crate) fn with_unlocked<R>(
        &self,
        f: impl FnOnce(&mut Repository, &Tree, &BTreeMap<Uuid, Credential>, i64) -> Result<R, HaloError>,
    ) -> Result<R, HaloError> {
        match &mut self.lock_inner()?.phase {
            Phase::Unlocked {
                repo,
                tree,
                credentials,
                ..
            } => f(repo, tree, credentials, now_ms()),
            _ => Err(HaloError::locked()),
        }
    }

    /// Runs `f` against the unlocked repository without notifying: for records
    /// no list shows, such as trusted host keys. Same locking rules as `read`.
    pub(crate) fn with_repo<R>(
        &self,
        f: impl FnOnce(&mut Repository, i64) -> Result<R, HaloError>,
    ) -> Result<R, HaloError> {
        let result = match &mut self.lock_inner()?.phase {
            Phase::Unlocked { repo, .. } => f(repo, now_ms()),
            _ => Err(HaloError::locked()),
        }?;
        self.outbox_changed();
        Ok(result)
    }

    pub(crate) fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub(crate) fn snapshots_dir(&self) -> PathBuf {
        self.data_dir.join("snapshots")
    }

    /// Runs `f` with the store when a vault exists (Locked or Unlocked).
    pub(crate) fn with_vault_store<R>(
        &self,
        f: impl FnOnce(&Store) -> Result<R, HaloError>,
    ) -> Result<Option<R>, HaloError> {
        match &self.lock_inner()?.phase {
            Phase::Locked { store, .. } => f(store).map(Some),
            Phase::Unlocked { repo, .. } => f(repo.store()).map(Some),
            Phase::NoVault { .. } => Ok(None),
            Phase::Swapping => Err(HaloError::unexpected("The vault is changing state.")),
        }
    }

    /// Replaces the vault database with the backup at `source` and leaves the
    /// core Locked. A `-pre-restore`
    /// snapshot (stamp from `now_ms`) is taken first when a vault exists; if that fails,
    /// nothing changes. Notifies after releasing the lock.
    pub(crate) fn restore_store_from(&self, source: &Path, now_ms: i64) -> Result<(), HaloError> {
        self.restore_store_using(source, now_ms, |store, staged| {
            store
                .replace_from_prepared(staged)
                .map_err(HaloError::from_store)
        })
    }

    fn restore_store_using(
        &self,
        source: &Path,
        now_ms: i64,
        replace: impl FnOnce(&mut Store, &Store) -> Result<(), HaloError>,
    ) -> Result<(), HaloError> {
        let mut staged = Store::prepare_restore(source).map_err(HaloError::from_store)?;
        let bytes = staged
            .meta_get(META_HEADER)
            .map_err(HaloError::from_store)?
            .ok_or_else(|| HaloError::invalid("That file isn't a Halo backup."))?;
        let restored_header = VaultHeader::from_json(&bytes).map_err(HaloError::from_vault)?;
        let outcome;
        {
            let mut generation = self.begin_store_change()?;
            let mut inner = self.lock_inner()?;
            let store = match &inner.phase {
                Phase::Unlocked { repo, .. } => repo.store(),
                Phase::Locked { store, .. } | Phase::NoVault { store } => store,
                Phase::Swapping => {
                    return Err(HaloError::unexpected("The vault is changing state."))
                }
            };
            // The vault stays what it is registered as: a server vault keeps
            // its grant and account, anything else gets no server state.
            crate::server_vault::settle_restored_server_state(&mut staged, store)
                .map_err(HaloError::from_store)?;
            if !matches!(inner.phase, Phase::NoVault { .. }) {
                snapshot_before_restore(store, &self.snapshots_dir(), now_ms)?;
            }
            let old = std::mem::replace(&mut inner.phase, Phase::Swapping);
            let mut store = match old {
                Phase::Unlocked { repo, .. } => repo.into_store(),
                Phase::Locked { store, .. } | Phase::NoVault { store } => store,
                Phase::Swapping => unreachable!("phase checked under the lock"),
            };
            *generation = generation.wrapping_add(1);
            outcome = replace(&mut store, &staged);
            // Never retain a decrypted tree after replacement was attempted. If reading
            // fails, stay locked; corruption must never become an empty-vault state.
            let header = store
                .meta_get(META_HEADER)
                .ok()
                .flatten()
                .and_then(|bytes| VaultHeader::from_json(&bytes).ok())
                .unwrap_or(restored_header);
            inner.phase = Phase::Locked { store, header };
        }
        self.vault_changed();
        outcome.map_err(|_| HaloError::new(
            crate::ErrorKind::RestoreIncomplete,
            "Restore could not finish. Your previous vault is in snapshots; restore it before resuming sync.",
            false,
        ))
    }

    /// The session manager, if any session was ever opened.
    pub(crate) fn started_session_manager(&self) -> Option<&halo_session::SessionManager> {
        self.sessions.get()
    }

    /// Ends every session this core opened. Locking does not (sessions keep
    /// running on their own connections); removing a vault does.
    pub(crate) fn close_sessions(&self) {
        if let Some(m) = self.sessions.get() {
            m.close_all();
        }
    }

    /// The vault id from the header (plaintext), if the vault exists.
    pub(crate) fn header_vault_id(&self) -> Option<Uuid> {
        match &self.lock_inner().ok()?.phase {
            Phase::Locked { header, .. } | Phase::Unlocked { header, .. } => Some(header.vault_id),
            _ => None,
        }
    }

    /// The session manager, created on first use.
    pub(crate) fn session_manager(&self) -> Result<&halo_session::SessionManager, HaloError> {
        if let Some(m) = self.sessions.get() {
            return Ok(m);
        }
        let m = halo_session::SessionManager::new()
            .map_err(|e| HaloError::unexpected(&format!("Couldn't start sessions: {e}")))?;
        let _ = self.sessions.set(m);
        self.sessions
            .get()
            .ok_or_else(|| HaloError::unexpected("Couldn't start sessions."))
    }

    /// Runs a command against the unlocked vault, then notifies (lock released).
    ///
    /// `f` runs while the core lock is held: it must not call back into
    /// `HaloCore` (that would deadlock). The returned `ChangeSet` is sent once,
    /// after the lock is released.
    pub(crate) fn write<R>(
        &self,
        f: impl FnOnce(
            &mut Repository,
            &mut Tree,
            &mut BTreeMap<Uuid, Credential>,
            i64,
        ) -> Result<(R, ChangeSet), HaloError>,
    ) -> Result<R, HaloError> {
        let (result, change) = {
            let mut inner = self.lock_inner()?;
            match &mut inner.phase {
                Phase::Unlocked {
                    repo,
                    tree,
                    credentials,
                    ..
                } => f(repo, tree, credentials, now_ms())?,
                _ => return Err(HaloError::locked()),
            }
        };
        self.notify(change);
        self.outbox_changed();
        Ok(result)
    }
}

#[uniffi::export]
impl HaloCore {
    /// Opens (creating if needed) Halo's data folder.
    #[uniffi::constructor]
    pub fn open(data_dir: String) -> Result<Arc<Self>, HaloError> {
        Self::open_with_kdf(Path::new(&data_dir), KdfParams::DEFAULT)
    }

    pub fn state(&self) -> VaultState {
        let Ok(inner) = self.lock_inner() else {
            return VaultState::Failed;
        };
        match inner.phase {
            Phase::NoVault { .. } => VaultState::NoVault,
            Phase::Locked { .. } | Phase::Swapping => VaultState::Locked,
            Phase::Unlocked { .. } => VaultState::Unlocked,
        }
    }

    /// The vault's name, or `None` if none was ever set. Needs the vault unlocked.
    pub fn vault_name(&self) -> Result<Option<String>, HaloError> {
        match &self.lock_inner()?.phase {
            Phase::Unlocked { repo, .. } => Ok(repo
                .load_vault_settings()
                .map_err(HaloError::from_repo)?
                .map(|s| s.name)),
            _ => Err(HaloError::locked()),
        }
    }

    /// Names the vault (trimmed; 1 to 100 characters). Syncs like any record.
    pub fn set_vault_name(&self, name: String) -> Result<(), HaloError> {
        let name = VaultSettings::normalize_name(&name)
            .ok_or_else(|| HaloError::invalid("A vault name is 1 to 100 characters."))?;
        self.write(move |repo, _, _, now| {
            // Other settings (moved_to) are kept as they are.
            let moved_to = repo
                .load_vault_settings()
                .map_err(HaloError::from_repo)?
                .and_then(|s| s.moved_to);
            repo.save_vault_settings(&VaultSettings { name, moved_to }, now)
                .map_err(HaloError::from_repo)?;
            Ok((
                (),
                ChangeSet {
                    vault: true,
                    ..ChangeSet::default()
                },
            ))
        })
    }

    /// Slow (key derivation). Call from a background task.
    pub fn create_vault(&self, passphrase: String) -> Result<NewVaultInfo, HaloError> {
        let passphrase = Zeroizing::new(passphrase);
        let kdf = {
            let inner = self.lock_inner()?;
            match inner.phase {
                Phase::NoVault { .. } => inner.kdf,
                _ => return Err(HaloError::invalid("A vault already exists.")),
            }
        };
        let vault_id = self
            .intended_vault_id
            .get()
            .copied()
            .unwrap_or_else(Uuid::new_v4);
        let created = create_vault_with_id(&passphrase, kdf, vault_id);
        drop(passphrase);
        let new = created.map_err(HaloError::from_vault)?;
        let mut info = NewVaultInfo {
            recovery_code: new.recovery_key.display(),
            key: KeyHandoff {
                bytes: new.key.as_bytes().to_vec(),
            },
        };
        {
            let mut inner = self.lock_inner()?;
            let mut store = match std::mem::replace(&mut inner.phase, Phase::Swapping) {
                Phase::NoVault { store } => store,
                other => {
                    inner.phase = other;
                    info.zeroize();
                    return Err(HaloError::invalid("A vault already exists."));
                }
            };
            if let Err(e) = store.meta_set(META_HEADER, &new.header.to_json()) {
                inner.phase = Phase::NoVault { store };
                info.zeroize();
                return Err(HaloError::from_store(e));
            }
            let cak = derive_cak(&new.key, new.header.vault_id);
            let repo = Repository::new_verified(store, new.key, new.header.key_id).with_cak(cak);
            inner.phase = Phase::Unlocked {
                repo,
                header: new.header,
                tree: Tree::new(),
                credentials: BTreeMap::new(),
                status: CoreStatus::default(),
            };
        }
        self.vault_changed();
        Ok(info)
    }

    /// Unlocks with key bytes from the Keychain.
    pub fn unlock_with_key(&self, key: Vec<u8>) -> Result<(), HaloError> {
        let key_bytes = Zeroizing::new(key);
        let key = VaultKey::from_slice(&key_bytes)
            .map_err(|_| HaloError::invalid("A vault key is 32 bytes."))?;
        drop(key_bytes);
        let header = self.locked_header()?;
        header.verify_key(&key).map_err(HaloError::from_vault)?;
        self.install(&header, key)
    }

    /// Slow (key derivation). Returns the key so Swift can re-seed the Keychain.
    pub fn unlock_with_passphrase(&self, passphrase: String) -> Result<KeyHandoff, HaloError> {
        let passphrase = Zeroizing::new(passphrase);
        let header = self.locked_header()?;
        crate::server_vault::refuse_secret_unlock(&header)?;
        let result = header.unlock_with_passphrase(&passphrase);
        drop(passphrase);
        let key = result.map_err(from_header_unlock)?;
        self.handoff_and_install(&header, key)
    }

    /// Slow (key derivation). Returns the key so Swift can re-seed the Keychain.
    pub fn unlock_with_recovery(&self, code: String) -> Result<KeyHandoff, HaloError> {
        let code = Zeroizing::new(code);
        let header = self.locked_header()?;
        crate::server_vault::refuse_secret_unlock(&header)?;
        let parsed = RecoveryKey::parse(&code);
        drop(code);
        let recovery = parsed.map_err(HaloError::from_vault)?;
        let key = header
            .unlock_with_recovery(&recovery)
            .map_err(from_header_unlock)?;
        self.handoff_and_install(&header, key)
    }

    /// Slow (key derivation). The vault key, and so the Keychain item, is unchanged.
    pub fn change_passphrase(&self, old: String, new: String) -> Result<(), HaloError> {
        let old = Zeroizing::new(old);
        let new = Zeroizing::new(new);
        let (header, kdf) = {
            let inner = self.lock_inner()?;
            match &inner.phase {
                Phase::Unlocked { header, .. } => (header.clone(), inner.kdf),
                _ => return Err(HaloError::locked()),
            }
        };
        let result = header.change_passphrase(&old, &new, kdf);
        drop(old);
        drop(new);
        let next = result.map_err(HaloError::from_vault)?;
        self.replace_header(&header, next)
    }

    /// Slow (key derivation). Sets a new passphrase with the Recovery Key, for
    /// a forgotten passphrase. The vault key and the Recovery Key are
    /// unchanged; with sync on, the new passphrase reaches other devices.
    pub fn reset_passphrase_with_recovery(
        &self,
        code: String,
        new: String,
    ) -> Result<(), HaloError> {
        let code = Zeroizing::new(code);
        let new = Zeroizing::new(new);
        let (header, kdf) = {
            let inner = self.lock_inner()?;
            match &inner.phase {
                Phase::Unlocked { header, .. } => (header.clone(), inner.kdf),
                _ => return Err(HaloError::locked()),
            }
        };
        let parsed = RecoveryKey::parse(&code);
        drop(code);
        let result =
            parsed.and_then(|recovery| header.reset_passphrase_with_recovery(&recovery, &new, kdf));
        drop(new);
        let next = result.map_err(from_header_unlock)?;
        self.replace_header(&header, next)
    }

    /// Slow (key derivation). Replaces the Recovery Key and returns the new code.
    pub fn regenerate_recovery_key(&self, passphrase: String) -> Result<String, HaloError> {
        let passphrase = Zeroizing::new(passphrase);
        let (header, kdf) = {
            let inner = self.lock_inner()?;
            match &inner.phase {
                Phase::Unlocked { header, .. } => (header.clone(), inner.kdf),
                _ => return Err(HaloError::locked()),
            }
        };
        let result = header.regenerate_recovery(&passphrase, kdf);
        let (next, recovery) = result.map_err(from_header_unlock)?;
        self.replace_header(&header, next)?;
        Ok(recovery.display())
    }

    /// Drops healthy unlocked state; the vault key is zeroized.
    /// A poisoned core stays Failed and is never inspected or reused. Its remaining
    /// owned secrets are dropped only when all owners release the core.
    pub fn lock(&self) {
        let changed = {
            let Ok(mut inner) = self.lock_inner() else {
                self.vault_changed();
                return;
            };
            inner.lock_generation = inner.lock_generation.wrapping_add(1);
            match std::mem::replace(&mut inner.phase, Phase::Swapping) {
                Phase::Unlocked { repo, header, .. } => {
                    inner.phase = Phase::Locked {
                        store: repo.into_store(),
                        header,
                    };
                    true
                }
                other => {
                    inner.phase = other;
                    false
                }
            }
        };
        if changed {
            self.vault_changed();
        }
    }

    pub fn status(&self) -> Result<CoreStatus, HaloError> {
        Ok(match &self.lock_inner()?.phase {
            Phase::Unlocked { status, .. } => status.clone(),
            _ => CoreStatus::default(),
        })
    }

    /// Writes quarantined records (still encrypted) as JSON Lines. Returns the count.
    pub fn export_quarantine(&self, path: String) -> Result<u32, HaloError> {
        self.reject_live_path(Path::new(&path))?;
        match &self.lock_inner()?.phase {
            Phase::Unlocked { repo, .. } => repo
                .store()
                .export_quarantine(Path::new(&path))
                .map(|n| n as u32)
                .map_err(HaloError::from_store),
            _ => Err(HaloError::locked()),
        }
    }

    /// Retains the listener. Owners must capture the core weakly or clear this
    /// with None on teardown. Swift CoreBridge captures CoreStore weakly.
    pub fn set_listener(&self, listener: Option<Arc<dyn CoreListener>>) {
        *self.listener.lock().unwrap_or_else(|e| e.into_inner()) = listener;
    }
}

#[cfg(test)]
pub(crate) fn unlocked_test_core() -> (tempfile::TempDir, Arc<HaloCore>) {
    let dir = tempfile::tempdir().unwrap();
    let core = HaloCore::open_with_kdf(dir.path(), KdfParams::INSECURE_FOR_TESTS).unwrap();
    core.create_vault("pw".into()).unwrap();
    (dir, core)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;
    use std::sync::Weak;

    fn core(dir: &Path) -> Arc<HaloCore> {
        HaloCore::open_with_kdf(dir, KdfParams::INSECURE_FOR_TESTS).unwrap()
    }

    fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
        r.err().expect("expected an error").kind()
    }

    #[test]
    fn a_panicked_transition_cannot_reuse_partial_core_state() {
        let (_dir, core) = unlocked_test_core();
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut inner = core.lock_inner().unwrap();
            inner.phase = Phase::Swapping;
            panic!("injected transition failure");
        }));
        assert!(failed.is_err());
        assert_eq!(core.state(), VaultState::Failed);
        assert_eq!(kind(core.status()), ErrorKind::Unexpected);
        assert_eq!(kind(core.read(|_, _| Ok(()))), ErrorKind::Unexpected);
        assert_eq!(
            kind(core.unlock_with_passphrase("pw".into())),
            ErrorKind::Unexpected
        );
        assert_eq!(kind(core.with_repo(|_, _| Ok(()))), ErrorKind::Unexpected);
        assert_eq!(kind(core.clone().sync().status()), ErrorKind::Unexpected);
        core.lock();
        assert_eq!(core.state(), VaultState::Failed);
    }

    #[test]
    fn secret_entry_errors_do_not_disclose_inputs_or_change_state() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        let marker = "HALO_SYNTHETIC_ENTRY_SECRET";
        let errors = [
            c.unlock_with_passphrase(marker.into()).err().unwrap(),
            c.unlock_with_recovery(marker.into()).err().unwrap(),
            c.change_passphrase(marker.into(), marker.into())
                .unwrap_err(),
            c.reset_passphrase_with_recovery(marker.into(), marker.into())
                .unwrap_err(),
            c.regenerate_recovery_key(marker.into()).unwrap_err(),
        ];
        assert_eq!(c.state(), VaultState::NoVault);
        c.create_vault("test password".into()).unwrap();
        let exists = c.create_vault(marker.into()).err().unwrap();
        c.lock();
        let bad_passphrase = c.unlock_with_passphrase(marker.into()).err().unwrap();
        let bad_recovery = c.unlock_with_recovery(marker.into()).err().unwrap();
        let bad_key = c.unlock_with_key(vec![42; 31]).unwrap_err();
        assert_eq!(c.state(), VaultState::Locked);
        for error in errors
            .into_iter()
            .chain([exists, bad_passphrase, bad_recovery, bad_key])
        {
            for diagnostic in [
                format!("{error}"),
                format!("{error:?}"),
                format!("{error:#?}"),
            ] {
                assert!(!diagnostic.contains(marker));
            }
        }
        c.unlock_with_passphrase("test password".into()).unwrap();
    }

    #[test]
    fn a_same_id_restore_invalidates_an_unlock_in_progress() {
        let (dir, core) = unlocked_test_core();
        let path = dir.path().join("backup.sqlite");
        core.export_backup(path.to_str().unwrap().into()).unwrap();
        core.change_passphrase("pw".into(), "new".into()).unwrap();
        core.lock();

        // Pause after verification, before the unlock reacquires the phase lock.
        let header = core.locked_header().unwrap();
        let key = header.unlock_with_passphrase("new").unwrap();
        core.restore_backup(path.to_str().unwrap().into()).unwrap();
        assert_eq!(core.header_vault_id(), Some(header.vault_id));
        assert_eq!(kind(core.install(&header, key)), ErrorKind::Invalid);
        assert_eq!(core.state(), VaultState::Locked);
        core.unlock_with_passphrase("pw".into()).unwrap();
    }

    #[test]
    fn failure_after_replacement_discards_same_vault_cache() {
        let (dir, core) = unlocked_test_core();
        core.create_folder(None, "Before".into(), crate::Position::End)
            .unwrap();
        let backup = dir.path().join("backup.sqlite");
        core.export_backup(backup.to_str().unwrap().into()).unwrap();
        core.create_folder(None, "After".into(), crate::Position::End)
            .unwrap();
        let recorder = Arc::new(Recorder {
            core: Mutex::new(Some(Arc::downgrade(&core))),
            seen: Mutex::new(Vec::new()),
        });
        core.set_listener(Some(recorder.clone()));
        let result = core.restore_store_using(&backup, now_ms(), |live, staged| {
            live.replace_from_prepared(staged)
                .map_err(HaloError::from_store)?;
            Err(HaloError::unexpected("injected failure after replacement"))
        });
        assert_eq!(
            result.unwrap_err().kind(),
            crate::ErrorKind::RestoreIncomplete
        );
        {
            let seen = recorder.seen.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert!(seen[0].0.vault);
            assert_eq!(seen[0].1, VaultState::Locked);
        }
        assert_eq!(core.state(), VaultState::Locked);
        assert!(core.children(None).is_err());
        core.unlock_with_passphrase("pw".into()).unwrap();
        let names: Vec<_> = core
            .children(None)
            .unwrap()
            .into_iter()
            .map(|n| n.name)
            .collect();
        assert_eq!(names, vec!["Before"]);
        assert_eq!(core.list_snapshots().unwrap().len(), 1);
    }

    #[test]
    fn read_and_write_need_an_unlocked_vault() {
        let (_dir, c) = unlocked_test_core();
        assert_eq!(
            c.read(|tree, creds| Ok(tree.len() + creds.len())).unwrap(),
            0
        );
        let n = c
            .write(|_, _, _, now| Ok((now > 0, ChangeSet::default())))
            .unwrap();
        assert!(n);
        c.lock();
        assert_eq!(kind(c.read(|_, _| Ok(()))), ErrorKind::Locked);
        assert_eq!(
            kind(c.write(|_, _, _, _| Ok(((), ChangeSet::default())))),
            ErrorKind::Locked
        );
    }

    #[test]
    fn create_unlocks_and_returns_code_and_key() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        let info = c.create_vault("pw".into()).unwrap();
        assert_eq!(c.state(), VaultState::Unlocked);
        assert_eq!(info.recovery_code.len(), 34);
        assert_eq!(info.key.bytes.len(), 32);
        assert_eq!(kind(c.create_vault("again".into())), ErrorKind::Invalid);
    }

    #[test]
    fn reopen_is_locked_and_every_unlock_path_works() {
        let dir = tempfile::tempdir().unwrap();
        let info = core(dir.path()).create_vault("pw".into()).unwrap();

        let c = core(dir.path());
        assert_eq!(c.state(), VaultState::Locked);
        c.unlock_with_key(info.key.bytes.clone()).unwrap();
        assert_eq!(c.state(), VaultState::Unlocked);

        c.lock();
        assert_eq!(c.state(), VaultState::Locked);
        assert_eq!(
            kind(c.unlock_with_passphrase("nope".into())),
            ErrorKind::WrongPassphrase
        );
        let handoff = c.unlock_with_passphrase("pw".into()).unwrap();
        assert_eq!(handoff.bytes, info.key.bytes);

        c.lock();
        let handoff = c
            .unlock_with_recovery(info.recovery_code.to_lowercase())
            .unwrap();
        assert_eq!(handoff.bytes, info.key.bytes);
    }

    #[test]
    fn wrong_or_malformed_key_keeps_the_vault_locked() {
        let dir = tempfile::tempdir().unwrap();
        core(dir.path()).create_vault("pw".into()).unwrap();
        let c = core(dir.path());
        assert_eq!(
            kind(c.unlock_with_key(vec![9; 32])),
            ErrorKind::WrongVaultKey
        );
        assert_eq!(kind(c.unlock_with_key(vec![9; 31])), ErrorKind::Invalid);
        assert_eq!(c.state(), VaultState::Locked);
    }

    #[test]
    fn recovery_typo_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let info = core(dir.path()).create_vault("pw".into()).unwrap();
        let c = core(dir.path());
        let mut chars: Vec<char> = info.recovery_code.chars().collect();
        chars[1] = if chars[1] == 'A' { 'C' } else { 'A' };
        let typo: String = chars.into_iter().collect();
        assert_eq!(
            kind(c.unlock_with_recovery(typo)),
            ErrorKind::RecoveryKeyTypo
        );
    }

    #[test]
    fn the_recovery_key_resets_a_forgotten_passphrase() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        let info = c.create_vault("forgotten".into()).unwrap();
        assert_eq!(
            kind(c.reset_passphrase_with_recovery("not a key".into(), "new".into())),
            ErrorKind::RecoveryKeyFormat
        );
        c.reset_passphrase_with_recovery(info.recovery_code.to_lowercase(), "new".into())
            .unwrap();
        c.lock();
        assert_eq!(
            kind(c.unlock_with_passphrase("forgotten".into())),
            ErrorKind::WrongPassphrase
        );
        let key = c.unlock_with_passphrase("new".into()).unwrap();
        assert_eq!(key.bytes, info.key.bytes, "same vault key");
        c.lock();
        assert_eq!(
            kind(c.reset_passphrase_with_recovery(info.recovery_code.clone(), "x".into())),
            ErrorKind::Locked
        );
    }

    #[test]
    fn change_passphrase_requires_unlock_and_old_passphrase() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        c.create_vault("old".into()).unwrap();
        assert_eq!(
            kind(c.change_passphrase("wrong".into(), "new".into())),
            ErrorKind::WrongPassphrase
        );
        c.change_passphrase("old".into(), "new".into()).unwrap();
        c.lock();
        assert_eq!(
            kind(c.change_passphrase("new".into(), "x".into())),
            ErrorKind::Locked
        );
        assert_eq!(
            kind(c.unlock_with_passphrase("old".into())),
            ErrorKind::WrongPassphrase
        );
        c.unlock_with_passphrase("new".into()).unwrap();
    }

    #[test]
    fn regenerate_recovery_key_replaces_the_code() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        let info = c.create_vault("pw".into()).unwrap();
        assert_eq!(
            kind(c.regenerate_recovery_key("nope".into())),
            ErrorKind::WrongPassphrase
        );
        let code = c.regenerate_recovery_key("pw".into()).unwrap();
        assert_eq!(code.len(), 34);
        c.lock();
        assert_eq!(
            kind(c.regenerate_recovery_key("pw".into())),
            ErrorKind::Locked
        );
        assert_eq!(
            kind(c.unlock_with_recovery(info.recovery_code.clone())),
            ErrorKind::WrongPassphrase
        );
        c.unlock_with_recovery(code).unwrap();
    }

    #[test]
    fn status_and_export_need_an_unlocked_vault() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        c.create_vault("pw".into()).unwrap();
        assert_eq!(c.status().unwrap(), CoreStatus::default());
        let out = dir.path().join("q.jsonl");
        assert_eq!(
            c.export_quarantine(out.to_string_lossy().into_owned())
                .unwrap(),
            0
        );
        c.lock();
        assert_eq!(
            kind(c.export_quarantine(out.to_string_lossy().into_owned())),
            ErrorKind::Locked
        );
    }

    #[test]
    fn spliced_key_check_is_reported_as_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let other_dir = tempfile::tempdir().unwrap();
        core(dir.path()).create_vault("pw".into()).unwrap();
        core(other_dir.path()).create_vault("pw".into()).unwrap();

        let read_header = |d: &Path| {
            let store = Store::open(&d.join(DB_FILE)).unwrap();
            VaultHeader::from_json(&store.meta_get(META_HEADER).unwrap().unwrap()).unwrap()
        };
        let spliced = VaultHeader {
            key_check: read_header(other_dir.path()).key_check,
            ..read_header(dir.path())
        };
        Store::open(&dir.path().join(DB_FILE))
            .unwrap()
            .meta_set(META_HEADER, &spliced.to_json())
            .unwrap();

        let c = core(dir.path());
        let err = c.unlock_with_passphrase("pw".into()).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Corrupt);
        assert_eq!(
            err.to_string(),
            "The vault data is damaged or from a newer version of Halo."
        );
        assert_eq!(c.state(), VaultState::Locked);
    }

    #[test]
    fn secrets_are_redacted_in_debug_output() {
        let info = NewVaultInfo {
            recovery_code: "ABCDE-FGHIJ".into(),
            key: KeyHandoff {
                bytes: vec![0xAB; 32],
            },
        };
        assert_eq!(format!("{:?}", info.key), "KeyHandoff(***)");
        assert_eq!(
            format!("{info:?}"),
            "NewVaultInfo { recovery_code: ***, key: *** }"
        );
    }

    struct Recorder {
        core: Mutex<Option<Weak<HaloCore>>>,
        seen: Mutex<Vec<(ChangeSet, VaultState)>>,
    }

    impl CoreListener for Recorder {
        fn changed(&self, change: ChangeSet) {
            // Re-enters the core from inside the callback: must not deadlock.
            let state = self
                .core
                .lock()
                .unwrap()
                .as_ref()
                .and_then(Weak::upgrade)
                .map(|c| c.state())
                .unwrap_or(VaultState::NoVault);
            self.seen.lock().unwrap().push((change, state));
        }
    }

    #[test]
    fn regenerate_recovery_key_persists_and_notifies_once() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        c.create_vault("pw".into()).unwrap();
        let recorder = Arc::new(Recorder {
            core: Mutex::new(Some(Arc::downgrade(&c))),
            seen: Mutex::new(Vec::new()),
        });
        c.set_listener(Some(recorder.clone() as Arc<dyn CoreListener>));
        let code = c.regenerate_recovery_key("pw".into()).unwrap();
        {
            let seen = recorder.seen.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert!(seen[0].0.vault);
        }
        c.lock();
        c.unlock_with_passphrase("pw".into()).unwrap();
        drop(c);
        let reopened = core(dir.path());
        reopened.unlock_with_recovery(code).unwrap();
    }

    #[test]
    fn replace_header_failure_preserves_memory_and_disk() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        c.create_vault("pw".into()).unwrap();
        let snapshot = match &mut c.lock_inner().unwrap().phase {
            Phase::Unlocked { header, repo, .. } => {
                repo.store_mut()
                    .meta_set(halo_core_store::sync_keys::PHASE, b"active")
                    .unwrap();
                header.clone()
            }
            _ => unreachable!(),
        };
        let (next, _) = snapshot
            .regenerate_recovery("pw", KdfParams::INSECURE_FOR_TESTS)
            .unwrap();
        let db = rusqlite::Connection::open(dir.path().join(DB_FILE)).unwrap();
        db.execute_batch("CREATE TRIGGER fail BEFORE INSERT ON meta WHEN NEW.key = 'sync_header_dirty' BEGIN SELECT RAISE(ABORT, 'injected'); END;").unwrap();
        assert!(c.replace_header(&snapshot, next.clone()).is_err());
        match &c.lock_inner().unwrap().phase {
            Phase::Unlocked { header, repo, .. } => {
                assert_eq!(header, &snapshot);
                assert_eq!(
                    repo.store().meta_get(META_HEADER).unwrap().unwrap(),
                    snapshot.to_json()
                );
            }
            _ => unreachable!(),
        }
        db.execute_batch("DROP TRIGGER fail").unwrap();
        c.replace_header(&snapshot, next.clone()).unwrap();
        drop(c);
        let store = Store::open(&dir.path().join(DB_FILE)).unwrap();
        assert_eq!(
            store.meta_get(META_HEADER).unwrap().unwrap(),
            next.to_json()
        );
    }

    #[test]
    fn replace_header_rejects_a_stale_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        c.create_vault("pw".into()).unwrap();
        let snapshot = match &c.lock_inner().unwrap().phase {
            Phase::Unlocked { header, .. } => header.clone(),
            _ => unreachable!(),
        };
        // Another update lands first, so `snapshot` is now stale.
        c.change_passphrase("pw".into(), "pw2".into()).unwrap();
        let (stale_next, _) = snapshot
            .regenerate_recovery("pw", KdfParams::INSECURE_FOR_TESTS)
            .unwrap();
        let err = c.replace_header(&snapshot, stale_next).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Invalid);
        c.lock();
        assert_eq!(
            kind(c.replace_header(&snapshot, snapshot.clone())),
            ErrorKind::Locked
        );
    }

    #[test]
    fn change_passphrase_then_regenerate_both_stick() {
        // The snapshot guard cannot be raced deterministically, so this checks
        // the sequential case: each call starts from the previous header.
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        c.create_vault("old".into()).unwrap();
        c.change_passphrase("old".into(), "new".into()).unwrap();
        let code = c.regenerate_recovery_key("new".into()).unwrap();
        c.lock();
        c.unlock_with_passphrase("new".into()).unwrap();
        c.lock();
        c.unlock_with_recovery(code).unwrap();
    }

    #[test]
    fn listener_is_notified_and_may_reenter() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        let recorder = Arc::new(Recorder {
            core: Mutex::new(Some(Arc::downgrade(&c))),
            seen: Mutex::new(Vec::new()),
        });
        c.set_listener(Some(recorder.clone() as Arc<dyn CoreListener>));
        c.create_vault("pw".into()).unwrap();
        c.lock();
        let seen = recorder.seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].0.vault);
        assert_eq!(seen[0].1, VaultState::Unlocked);
        assert_eq!(seen[1].1, VaultState::Locked);
    }

    use halo_core_model::{CredentialSecret, SecretText};
    use halo_core_store::{RecordRow, RTYPE_CREDENTIAL};
    use halo_core_sync::Payload;

    fn seed_old_credential(c: &HaloCore, name: &str) -> Uuid {
        let cred = Credential {
            id: Uuid::new_v4(),
            name: name.into(),
            username: "admin".into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new("pw"),
            },
        };
        let mut inner = c.lock_inner().unwrap();
        let Phase::Unlocked { repo, .. } = &mut inner.phase else {
            unreachable!()
        };
        // A repository without a CAK writes the old format.
        let plain = Repository::new_verified(
            Store::open_in_memory().unwrap(),
            repo.key().clone(),
            repo.key_id(),
        );
        let row: RecordRow = plain
            .seal_payload(
                cred.id,
                RTYPE_CREDENTIAL,
                &Payload {
                    r: serde_json::to_value(&cred).unwrap(),
                    c: Default::default(),
                },
            )
            .unwrap();
        repo.store_mut().put_local(&row, 1).unwrap();
        let gen = repo
            .store()
            .outbox_entry(cred.id)
            .unwrap()
            .unwrap()
            .generation;
        repo.store_mut().drop_outbox(cred.id, gen).unwrap();
        cred.id
    }

    fn row_schema(c: &HaloCore, id: Uuid) -> (u32, bool) {
        let mut inner = c.lock_inner().unwrap();
        let Phase::Unlocked { repo, .. } = &mut inner.phase else {
            unreachable!()
        };
        (
            repo.store().get(id).unwrap().unwrap().schema,
            repo.store().outbox_entry(id).unwrap().is_some(),
        )
    }

    #[test]
    fn unlocking_migrates_old_format_credentials_and_queues_them() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        let key = c.create_vault("pw".into()).unwrap().key.bytes;
        let ids: Vec<Uuid> = (0..3)
            .map(|n| seed_old_credential(&c, &format!("c{n}")))
            .collect();
        assert!(ids.iter().all(|id| row_schema(&c, *id) == (2, false)));
        drop(c);
        let c = core(dir.path());
        c.unlock_with_key(key).unwrap();
        for id in &ids {
            assert_eq!(
                row_schema(&c, *id),
                (halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION, true)
            );
        }
        // They still resolve.
        c.read(|_, creds| {
            assert_eq!(creds.len(), 3);
            assert!(creds.values().all(|x| x.username == "admin"));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn migration_waits_for_the_initial_fetch_when_sync_is_awaiting_it() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        let key = c.create_vault("pw".into()).unwrap().key.bytes;
        let id = seed_old_credential(&c, "c");
        {
            let mut inner = c.lock_inner().unwrap();
            let Phase::Unlocked { repo, .. } = &mut inner.phase else {
                unreachable!()
            };
            repo.store_mut()
                .meta_set(
                    halo_core_store::sync_keys::PHASE,
                    halo_core_store::sync_keys::PHASE_AWAITING,
                )
                .unwrap();
        }
        c.lock();
        c.unlock_with_key(key).unwrap();
        assert_eq!(row_schema(&c, id), (2, false));
        c.clone().sync().initial_fetch_done().unwrap();
        assert_eq!(
            row_schema(&c, id),
            (halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION, true)
        );
        c.read(|_, creds| {
            assert!(creds.contains_key(&id));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_new_credential_is_written_keyed() {
        let (_dir, c) = unlocked_test_core();
        let mut inner = c.lock_inner().unwrap();
        let Phase::Unlocked { repo, .. } = &mut inner.phase else {
            unreachable!()
        };
        let cred = Credential {
            id: Uuid::new_v4(),
            name: "new".into(),
            username: "u".into(),
            domain: None,
            secret: CredentialSecret::Password {
                password: SecretText::new("pw"),
            },
        };
        repo.save_credential(&cred, 5).unwrap();
        assert_eq!(
            repo.store().get(cred.id).unwrap().unwrap().schema,
            halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION
        );
    }

    #[test]
    fn the_vault_name_round_trips_and_is_queued() {
        let dir = tempfile::tempdir().unwrap();
        let c = core(dir.path());
        assert_eq!(kind(c.vault_name()), ErrorKind::Locked);
        c.create_vault("pw".into()).unwrap();
        assert_eq!(c.vault_name().unwrap(), None);
        let recorder = Arc::new(Recorder {
            core: Mutex::new(Some(Arc::downgrade(&c))),
            seen: Mutex::new(Vec::new()),
        });
        c.set_listener(Some(recorder.clone() as Arc<dyn CoreListener>));
        c.set_vault_name("  Home Lab ".into()).unwrap();
        assert_eq!(c.vault_name().unwrap().as_deref(), Some("Home Lab"));
        assert_eq!(recorder.seen.lock().unwrap().len(), 1);
        assert!(recorder.seen.lock().unwrap()[0].0.vault);
        {
            let mut inner = c.lock_inner().unwrap();
            let Phase::Unlocked { repo, .. } = &mut inner.phase else {
                unreachable!()
            };
            assert!(repo
                .store()
                .outbox_entry(halo_core_store::VAULT_SETTINGS_RECORD_ID)
                .unwrap()
                .is_some());
        }
        c.lock();
        assert_eq!(kind(c.set_vault_name("x".into())), ErrorKind::Locked);
        c.unlock_with_passphrase("pw".into()).unwrap();
        assert_eq!(c.vault_name().unwrap().as_deref(), Some("Home Lab"));
    }

    #[test]
    fn bad_vault_names_are_rejected() {
        let (_dir, c) = unlocked_test_core();
        for bad in ["", "   ", &"x".repeat(101)] {
            assert_eq!(kind(c.set_vault_name(bad.into())), ErrorKind::Invalid);
        }
        assert_eq!(c.vault_name().unwrap(), None);
        c.set_vault_name("x".repeat(100)).unwrap();
    }
}

//! The app's list of vaults: one `HaloCore` per entry, each in its own folder.
//!
//! Layout under the root folder:
//!
//! ```text
//! vaults.json                 { "version": 1, "vaults": [{ id, kind, name, order }] }
//!                             (version 2 once a server vault is listed: older
//!                             Halos then say "from a newer version" instead of failing)
//! vaults/<entry id>/          halo.sqlite (+ -wal, -shm), snapshots/, halo.pre-vN.bak
//! ```
//!
//! `vaults.json` is device-local and never synced; `name` is a plaintext cache
//! so a locked sidebar can show names. The real name is the encrypted
//! `vault_settings` record.
//!
//! **Entry id versus the header's `vault_id`.** The entry id is the folder name
//! and the app's key for the vault (Keychain account, session tabs). It equals
//! the header's `vault_id` for upgraded installs, new local vaults (the core is
//! told the id before `create_vault`) and backups added into an unused folder. It
//! differs for "keep both" restores and retained folders (the header keeps its id)
//! and for the iCloud vault, whose header arrives from the remote on join.
//! Never assume they match: ask the registry.
//!
//! Like the other synchronous FFI work, these calls touch the disk and must
//! not run on the UI thread.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use halo_core_model::VaultSettings;
use halo_core_store::{check_backup, Store, META_HEADER};
use halo_core_vault::{KdfParams, VaultHeader};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{ErrorKind, HaloError};
use crate::halo_core::{private_dir_builder, HaloCore, VaultState};

const REGISTRY_FILE: &str = "vaults.json";
const VAULTS_DIR: &str = "vaults";
const DB_FILE: &str = "halo.sqlite";
const FORMAT_VERSION: u32 = 2;
/// Written while no server vault is listed, so older versions keep reading the file.
const FORMAT_VERSION_LOCAL: u32 = 1;
const DEFAULT_NAME: &str = "Halo";
/// The entry id for an old install whose database or header can't be read, when
/// no half-finished move names a folder. Fixed, so a crashed move resumes into
/// the same folder. Its bytes spell "halo" and "legacy".
const LEGACY_VAULT_ID: Uuid = Uuid::from_u128(0x6861_6c6f_0000_4000_8000_6c65_6761_6379);

/// Where a vault syncs. In `vaults.json`: `"icloud"`, `"local"`, or
/// `{ "server": { "url": ..., "account_id": ... } }`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "lowercase")]
pub enum VaultKind {
    Icloud,
    Local,
    /// Synced with a Halo server. `url` is the normalized server URL;
    /// `account_id` names the signed-in account (the server's user id).
    Server {
        url: String,
        account_id: String,
    },
}

impl VaultKind {
    pub(crate) fn is_server(&self) -> bool {
        matches!(self, VaultKind::Server { .. })
    }
}

/// What `move_nodes` did once the copy was written.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MoveOutcome {
    /// The new ids of the copied top-level nodes, in order.
    pub new_ids: Vec<String>,
    /// False when the copy succeeded but the originals are still in the
    /// source and not in its Trash.
    pub source_trashed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct VaultEntry {
    /// Folder name and the app's key for this vault (a UUID string).
    pub id: String,
    pub kind: VaultKind,
    /// Plaintext cache of the vault's name.
    pub name: String,
    /// Position in the sidebar, 0 first.
    pub order: u32,
}

/// What `add_from_backup` did.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum BackupAdd {
    Added {
        entry: VaultEntry,
    },
    /// A registered vault already has this backup's vault id. Offer Replace
    /// (`HaloCore::restore_backup` on that vault) or Keep Both
    /// (`add_from_backup_keep_both`).
    AlreadyRegistered {
        existing_id: String,
    },
}

#[derive(Serialize, Deserialize)]
struct RegistryFile {
    version: u32,
    vaults: Vec<VaultEntry>,
}

struct State {
    entries: Vec<VaultEntry>,
    cores: HashMap<String, Arc<HaloCore>>,
}

#[derive(uniffi::Object)]
pub struct VaultRegistry {
    root: PathBuf,
    kdf: KdfParams,
    state: Mutex<State>,
    /// Server accounts opened so far (`servers.json` holds their records).
    accounts: Mutex<crate::server_account::Accounts>,
    server_timing: Mutex<halo_sync_http::Timing>,
}

fn storage(message: impl Into<String>) -> HaloError {
    HaloError::new(ErrorKind::Storage, message, true)
}

fn corrupt_registry() -> HaloError {
    HaloError::new(
        ErrorKind::Corrupt,
        "Halo's list of vaults is damaged.",
        false,
    )
}

fn vault_dir(root: &Path, id: &str) -> PathBuf {
    root.join(VAULTS_DIR).join(id)
}

fn registry_path(root: &Path) -> PathBuf {
    root.join(REGISTRY_FILE)
}

/// Writes `vaults.json` atomically: temp file, fsync, rename, fsync of the folder.
fn write_registry(root: &Path, entries: &[VaultEntry]) -> Result<(), HaloError> {
    let version = if entries.iter().any(|e| e.kind.is_server()) {
        FORMAT_VERSION
    } else {
        FORMAT_VERSION_LOCAL
    };
    let file = RegistryFile {
        version,
        vaults: entries.to_vec(),
    };
    let bytes = serde_json::to_vec_pretty(&file).map_err(|_| corrupt_registry())?;
    private_dir_builder()
        .recursive(true)
        .create(root)
        .map_err(HaloError::io)?;
    let tmp = root.join("vaults.json.tmp");
    let write = || -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, registry_path(root))?;
        // Best effort: not every platform can fsync a directory.
        if let Ok(dir) = fs::File::open(root) {
            let _ = dir.sync_all();
        }
        Ok(())
    };
    write().map_err(|e| {
        let _ = fs::remove_file(&tmp);
        HaloError::io(e)
    })
}

fn read_registry(root: &Path) -> Result<Option<Vec<VaultEntry>>, HaloError> {
    let bytes = match fs::read(registry_path(root)) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(HaloError::io(e)),
    };
    let file: RegistryFile = serde_json::from_slice(&bytes).map_err(|_| corrupt_registry())?;
    if file.version > FORMAT_VERSION {
        return Err(HaloError::new(
            ErrorKind::Corrupt,
            "Halo's list of vaults is from a newer version of Halo.",
            false,
        ));
    }
    // Entry ids identify folders. Only header ids may repeat (Keep Both).
    let mut ids = HashSet::new();
    for entry in &file.vaults {
        let id = Uuid::parse_str(&entry.id).map_err(|_| corrupt_registry())?;
        if !ids.insert(id) {
            return Err(corrupt_registry());
        }
    }
    let mut entries = file.vaults;
    entries.sort_by_key(|e| e.order);
    Ok(Some(entries))
}

fn renumber(entries: &mut [VaultEntry]) {
    for (i, e) in entries.iter_mut().enumerate() {
        e.order = i as u32;
    }
}

// --- the upgrade move (spec section 6) -------------------------------------

/// Files that belong to a vault, next to `halo.sqlite` in the old layout.
fn is_vault_file(name: &str) -> bool {
    matches!(
        name,
        "halo.sqlite" | "halo.sqlite-wal" | "halo.sqlite-shm" | "snapshots"
    ) || (name.starts_with("halo.pre-v") && name.ends_with(".bak"))
}

fn remove_if_exists(path: &Path) -> Result<(), HaloError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(HaloError::io(e)),
    }
}

/// Whether the root holds a vault's snapshots or pre-migration backups.
fn has_other_vault_files(root: &Path) -> Result<bool, HaloError> {
    Ok(fs::read_dir(root)
        .map_err(HaloError::io)?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .any(|n| is_vault_file(&n) && !n.starts_with(DB_FILE)))
}

/// The only folder under `vaults/` holding a database: where an interrupted
/// move was going. No registry exists yet, so no other vault can.
fn interrupted_target(root: &Path) -> Option<(String, PathBuf)> {
    let mut found = fs::read_dir(root.join(VAULTS_DIR)).ok()?.filter_map(|e| {
        let e = e.ok()?;
        let id = e.file_name().into_string().ok()?;
        Uuid::parse_str(&id).ok()?;
        e.path().join(DB_FILE).exists().then(|| (id, e.path()))
    });
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// The only folder under `vaults/` named like a vault id, if there is exactly one.
fn single_vault_folder(root: &Path) -> Option<Uuid> {
    let mut found = fs::read_dir(root.join(VAULTS_DIR))
        .ok()?
        .filter_map(|e| Uuid::parse_str(&e.ok()?.file_name().into_string().ok()?).ok());
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// Moves an old single-vault install into `vaults/<id>/` and writes
/// `vaults.json` last. Every step is a rename of something that is either at
/// the root or already moved, so running it again after a crash finishes it.
fn upgrade_layout(root: &Path) -> Result<Option<Vec<VaultEntry>>, HaloError> {
    let old_db = root.join(DB_FILE);
    let (id, target) = if old_db.exists() {
        // Opening replays any -wal and checkpoints it away on close. A file
        // that won't open (damaged, or from a newer Halo) is still moved, never
        // deleted: the vault then fails to open on its own and the app shows it
        // as "Can't open" while the others work.
        let opened = Store::open(&old_db)
            .and_then(|store| Ok((store.meta_get(META_HEADER)?, store.holds_rows()?)))
            .ok();
        let id = match opened {
            // Installed but never set up: nothing to keep. A store without a
            // header that still holds rows, or left snapshots or backups
            // beside it, was set up once: it is moved like a damaged one.
            Some((None, false)) if !has_other_vault_files(root)? => {
                for name in ["halo.sqlite", "halo.sqlite-wal", "halo.sqlite-shm"] {
                    remove_if_exists(&root.join(name))?;
                }
                write_registry(root, &[])?;
                return Ok(Some(Vec::new()));
            }
            Some((Some(header), _)) => VaultHeader::from_json(&header).map(|h| h.vault_id).ok(),
            _ => None,
        };
        // Without a readable header the id must not change between attempts, or a
        // crash part way would strand files in two folders: reuse the one folder
        // an earlier attempt made, else the fixed legacy id.
        let id = id
            .or_else(|| single_vault_folder(root))
            .unwrap_or(LEGACY_VAULT_ID)
            .to_string();
        let target = vault_dir(root, &id);
        (id, target)
    } else if let Some(found) = interrupted_target(root) {
        found
    } else {
        return Ok(None);
    };
    private_dir_builder()
        .recursive(true)
        .create(&target)
        .map_err(HaloError::io)?;
    // The database moves last, so "halo.sqlite at the root" still means "unfinished"
    // and the id can be read again.
    let mut names: Vec<String> = fs::read_dir(root)
        .map_err(HaloError::io)?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| is_vault_file(n) && n != DB_FILE)
        .collect();
    names.sort();
    for name in names {
        fs::rename(root.join(&name), target.join(&name)).map_err(HaloError::io)?;
    }
    if old_db.exists() {
        fs::rename(&old_db, target.join(DB_FILE)).map_err(HaloError::io)?;
    }
    // A database that can't be opened is registered as Local; it opens (or
    // reports why not) when the vault is used.
    let kind = match Store::open(&target.join(DB_FILE))
        .and_then(|store| store.meta_get(halo_core_store::sync_keys::PHASE))
    {
        Ok(Some(p)) if p != halo_core_store::sync_keys::PHASE_OFF => VaultKind::Icloud,
        _ => VaultKind::Local,
    };
    let entries = vec![VaultEntry {
        id,
        kind,
        name: DEFAULT_NAME.to_owned(),
        order: 0,
    }];
    write_registry(root, &entries)?;
    Ok(Some(entries))
}

// --- the registry ------------------------------------------------------------

impl VaultRegistry {
    pub(crate) fn open_with_kdf(root: &Path, kdf: KdfParams) -> Result<Arc<Self>, HaloError> {
        private_dir_builder()
            .recursive(true)
            .create(root)
            .map_err(HaloError::io)?;
        let entries = match read_registry(root)? {
            Some(entries) => entries,
            None => upgrade_layout(root)?.unwrap_or_default(),
        };
        Ok(Arc::new(Self {
            root: root.to_path_buf(),
            kdf,
            state: Mutex::new(State {
                entries,
                cores: HashMap::new(),
            }),
            accounts: Mutex::new(Default::default()),
            server_timing: Mutex::new(halo_sync_http::Timing::default()),
        }))
    }

    fn state(&self) -> Result<MutexGuard<'_, State>, HaloError> {
        self.state.lock().map_err(|_| {
            HaloError::new(
                ErrorKind::Unexpected,
                "Halo's vault list failed. Restart Halo.",
                false,
            )
        })
    }

    /// The cached core for `id`, opened on first use.
    fn core_in(&self, state: &mut State, id: &str) -> Result<Arc<HaloCore>, HaloError> {
        if let Some(core) = state.cores.get(id) {
            return Ok(core.clone());
        }
        if !state.entries.iter().any(|e| e.id == id) {
            return Err(HaloError::not_found());
        }
        let core = HaloCore::open_with_kdf(&vault_dir(&self.root, id), self.kdf)?;
        if let Ok(vault_id) = Uuid::parse_str(id) {
            let _ = core.intended_vault_id.set(vault_id);
        }
        state.cores.insert(id.to_owned(), core.clone());
        Ok(core)
    }

    /// Reserve a new folder exclusively. Removed vaults may still own their data,
    /// and registered entries may temporarily have no folder on disk.
    fn reserve_folder(&self, state: &State, mut id: Uuid) -> Result<(String, PathBuf), HaloError> {
        private_dir_builder()
            .recursive(true)
            .create(self.root.join(VAULTS_DIR))
            .map_err(HaloError::io)?;
        loop {
            if !state
                .entries
                .iter()
                .any(|e| Uuid::parse_str(&e.id).ok() == Some(id))
            {
                let name = id.to_string();
                let dir = vault_dir(&self.root, &name);
                match private_dir_builder().create(&dir) {
                    Ok(()) => return Ok((name, dir)),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(HaloError::io(e)),
                }
            }
            id = Uuid::new_v4();
        }
    }

    fn register_empty(
        &self,
        state: &mut State,
        id: Uuid,
        kind: VaultKind,
        name: String,
    ) -> Result<VaultEntry, HaloError> {
        let (id, dir) = self.reserve_folder(state, id)?;
        self.push_entry(state, id, kind, name).inspect_err(|_| {
            let _ = fs::remove_dir(dir);
        })
    }

    /// Adds `entry` (already last in `entries` order) and persists. On failure
    /// the in-memory list is unchanged.
    fn push_entry(
        &self,
        state: &mut State,
        id: String,
        kind: VaultKind,
        name: String,
    ) -> Result<VaultEntry, HaloError> {
        let entry = VaultEntry {
            id,
            kind,
            name,
            order: state.entries.len() as u32,
        };
        let mut next = state.entries.clone();
        next.push(entry.clone());
        write_registry(&self.root, &next)?;
        state.entries = next;
        Ok(entry)
    }

    fn save(&self, state: &mut State, mut next: Vec<VaultEntry>) -> Result<(), HaloError> {
        renumber(&mut next);
        write_registry(&self.root, &next)?;
        state.entries = next;
        Ok(())
    }

    /// The vault id each registered vault's header carries (not the entry id).
    fn header_ids(&self, state: &mut State) -> Vec<(String, Uuid)> {
        let ids: Vec<String> = state.entries.iter().map(|e| e.id.clone()).collect();
        ids.into_iter()
            .filter_map(|id| {
                let core = self.core_in(state, &id).ok()?;
                let header = core.header_vault_id().or_else(|| Uuid::parse_str(&id).ok());
                header.map(|h| (id, h))
            })
            .collect()
    }

    fn transfer(
        &self,
        from: String,
        node_ids: Vec<String>,
        to: String,
        to_parent: Option<String>,
        trash_source: bool,
    ) -> Result<(Vec<String>, bool), HaloError> {
        if from == to {
            return Err(HaloError::invalid("Choose a different vault."));
        }
        // Only the lookup holds the registry lock; the copy runs without it.
        let (from_core, from_name, to_core, to_name) = {
            let mut state = self.state()?;
            let name = |state: &State, id: &str| {
                state
                    .entries
                    .iter()
                    .find(|e| e.id == id)
                    .map(|e| e.name.clone())
            };
            let (Some(from_name), Some(to_name)) = (name(&state, &from), name(&state, &to)) else {
                return Err(HaloError::not_found());
            };
            (
                self.core_in(&mut state, &from)?,
                from_name,
                self.core_in(&mut state, &to)?,
                to_name,
            )
        };
        crate::transfer::transfer(
            crate::transfer::Side {
                core: &from_core,
                name: &from_name,
            },
            &node_ids,
            crate::transfer::Side {
                core: &to_core,
                name: &to_name,
            },
            to_parent.as_deref(),
            trash_source,
        )
    }

    fn add_restored(
        &self,
        state: &mut State,
        id: Uuid,
        path: &str,
    ) -> Result<VaultEntry, HaloError> {
        let (id, dir) = self.reserve_folder(state, id)?;
        let result = (|| {
            let core = HaloCore::open_with_kdf(&dir, self.kdf)?;
            core.restore_backup(path.to_owned())?;
            let entry =
                self.push_entry(state, id.clone(), VaultKind::Local, DEFAULT_NAME.into())?;
            state.cores.insert(id, core);
            Ok(entry)
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&dir);
        }
        result
    }
}

// --- server vaults (spec 2026-11-08 §5) ------------------------------------

impl VaultRegistry {
    /// The entry with `id`.
    pub(crate) fn entry(&self, id: &str) -> Result<VaultEntry, HaloError> {
        self.state()?
            .entries
            .iter()
            .find(|e| e.id == id)
            .cloned()
            .ok_or_else(HaloError::not_found)
    }

    /// The registered entry whose vault (header id, or entry id before the
    /// vault exists) is `vault_id`.
    pub(crate) fn entry_for_vault(&self, vault_id: Uuid) -> Result<Option<VaultEntry>, HaloError> {
        let mut state = self.state()?;
        let found = self
            .header_ids(&mut state)
            .into_iter()
            .find(|(_, header)| *header == vault_id)
            .map(|(id, _)| id);
        Ok(found.and_then(|id| state.entries.iter().find(|e| e.id == id).cloned()))
    }

    /// Registers a server vault and its (empty) folder. The entry id is the
    /// vault id unless that folder name is taken.
    pub(crate) fn add_server_entry(
        &self,
        vault_id: Uuid,
        url: &str,
        account_id: &str,
        name: &str,
    ) -> Result<VaultEntry, HaloError> {
        let name = clean_name(name).unwrap_or_else(|_| DEFAULT_NAME.to_owned());
        let mut state = self.state()?;
        let kind = VaultKind::Server {
            url: url.to_owned(),
            account_id: account_id.to_owned(),
        };
        self.register_empty(&mut state, vault_id, kind, name)
    }

    /// Switches an entry to a server vault in place (same id, folder, name
    /// and position), for Move to Server and for converting a moved vault.
    pub(crate) fn switch_to_server(
        &self,
        id: &str,
        url: &str,
        account_id: &str,
    ) -> Result<VaultEntry, HaloError> {
        let mut state = self.state()?;
        let mut next = state.entries.clone();
        let entry = next
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or_else(HaloError::not_found)?;
        entry.kind = VaultKind::Server {
            url: url.to_owned(),
            account_id: account_id.to_owned(),
        };
        let switched = entry.clone();
        self.save(&mut state, next)?;
        Ok(switched)
    }

    /// Entries of one server account.
    pub(crate) fn server_entries(&self, account_id: &str) -> Vec<VaultEntry> {
        self.vaults()
            .into_iter()
            .filter(
                |e| matches!(&e.kind, VaultKind::Server { account_id: a, .. } if a == account_id),
            )
            .collect()
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn kdf(&self) -> KdfParams {
        self.kdf
    }

    pub(crate) fn server_accounts_slot(&self) -> &Mutex<crate::server_account::Accounts> {
        &self.accounts
    }

    pub(crate) fn server_timing(&self) -> halo_sync_http::Timing {
        *self.server_timing.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Shorter waits for tests; accounts opened afterwards use them.
    #[cfg(test)]
    pub(crate) fn set_server_timing(&self, timing: halo_sync_http::Timing) {
        *self.server_timing.lock().unwrap_or_else(|e| e.into_inner()) = timing;
    }
}

fn backup_vault_id(path: &str) -> Result<Uuid, HaloError> {
    let header = check_backup(Path::new(path)).map_err(|e| match e {
        halo_core_store::StoreError::TooNew { .. } => {
            HaloError::invalid("This backup was made by a newer version of Halo.")
        }
        other => HaloError::from_store(other),
    })?;
    VaultHeader::from_json(&header)
        .map(|h| h.vault_id)
        .map_err(|_| HaloError::invalid("That file isn't a Halo backup."))
}

fn clean_name(name: &str) -> Result<String, HaloError> {
    VaultSettings::normalize_name(name)
        .ok_or_else(|| HaloError::invalid("A vault name is 1 to 100 characters."))
}

#[uniffi::export]
impl VaultRegistry {
    /// Opens Halo's root folder: reads `vaults.json`, first moving an old
    /// single-vault install into place (resuming an interrupted move).
    #[uniffi::constructor]
    pub fn open(root_dir: String) -> Result<Arc<Self>, HaloError> {
        Self::open_with_kdf(Path::new(&root_dir), KdfParams::DEFAULT)
    }

    /// Registered vaults in sidebar order.
    pub fn vaults(&self) -> Vec<VaultEntry> {
        self.state().map(|s| s.entries.clone()).unwrap_or_default()
    }

    /// The vault's core, opened on first use. Every call returns the same core.
    pub fn core(&self, id: String) -> Result<Arc<HaloCore>, HaloError> {
        let mut state = self.state()?;
        self.core_in(&mut state, &id)
    }

    /// Registers a new Local vault and its folder. The caller then calls
    /// `create_vault(passphrase)` on `core(entry.id)`; the vault's header id
    /// is the entry id.
    pub fn create_local(&self, name: String) -> Result<VaultEntry, HaloError> {
        let name = clean_name(&name)?;
        let mut state = self.state()?;
        self.register_empty(&mut state, Uuid::new_v4(), VaultKind::Local, name)
    }

    /// Registers the iCloud vault (refused with `Invalid` if one exists). The
    /// caller then creates or joins it on `core(entry.id)` with the sync
    /// engine; a joined vault's header id comes from the remote, so it differs
    /// from the entry id.
    pub fn add_icloud(&self) -> Result<VaultEntry, HaloError> {
        let mut state = self.state()?;
        if state.entries.iter().any(|e| e.kind == VaultKind::Icloud) {
            return Err(HaloError::invalid("There is already an iCloud vault."));
        }
        self.register_empty(
            &mut state,
            Uuid::new_v4(),
            VaultKind::Icloud,
            DEFAULT_NAME.into(),
        )
    }

    /// Renames the vault: the plaintext cache, and the encrypted record too
    /// when the vault is unlocked (otherwise `set_cached_name` is all there is).
    pub fn rename(&self, id: String, name: String) -> Result<(), HaloError> {
        let name = clean_name(&name)?;
        // The registry first: if the encrypted record then fails, put the old
        // name back, so a failure leaves both names as they were. The core is
        // called with the registry unlocked: its listeners may call back in.
        let (core, previous) = {
            let mut state = self.state()?;
            let core = self.core_in(&mut state, &id)?;
            let mut next = state.entries.clone();
            let entry = next
                .iter_mut()
                .find(|e| e.id == id)
                .ok_or_else(HaloError::not_found)?;
            let previous = std::mem::replace(&mut entry.name, name.clone());
            self.save(&mut state, next)?;
            (core, previous)
        };
        if core.state() == VaultState::Unlocked {
            if let Err(e) = core.set_vault_name(name.clone()) {
                // Only this entry's name, and only if nothing renamed it since:
                // other changes made meanwhile stay.
                let mut state = self.state()?;
                if let Some(entry) = state
                    .entries
                    .iter_mut()
                    .find(|e| e.id == id && e.name == name)
                {
                    entry.name = previous;
                    let _ = write_registry(&self.root, &state.entries);
                }
                return Err(e);
            }
        }
        Ok(())
    }

    /// Updates only the plaintext cache, for when the synced name arrives.
    pub fn set_cached_name(&self, id: String, name: String) -> Result<(), HaloError> {
        let name = clean_name(&name)?;
        let mut state = self.state()?;
        let mut next = state.entries.clone();
        let entry = next
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or_else(HaloError::not_found)?;
        if entry.name == name {
            return Ok(());
        }
        entry.name = name;
        self.save(&mut state, next)
    }

    /// Sets the sidebar order. `ids` must list every registered vault once.
    pub fn reorder(&self, ids: Vec<String>) -> Result<(), HaloError> {
        let mut state = self.state()?;
        let mut sorted = ids.clone();
        sorted.sort();
        let mut have: Vec<String> = state.entries.iter().map(|e| e.id.clone()).collect();
        have.sort();
        if sorted != have {
            return Err(HaloError::invalid("List every vault exactly once."));
        }
        let next = ids
            .iter()
            .filter_map(|id| state.entries.iter().find(|e| e.id == *id).cloned())
            .collect();
        self.save(&mut state, next)
    }

    /// Removes the vault from the list: locks it, ends its sessions, and drops
    /// the core from the cache (a caller still holding the core keeps a locked
    /// one). With `delete_data` the folder is deleted too.
    pub fn remove(&self, id: String, delete_data: bool) -> Result<(), HaloError> {
        // Locking the core calls its listeners: the registry is unlocked by then.
        let (core, kind) = {
            let mut state = self.state()?;
            let Some(kind) = state
                .entries
                .iter()
                .find(|e| e.id == id)
                .map(|e| e.kind.clone())
            else {
                return Err(HaloError::not_found());
            };
            let next: Vec<VaultEntry> = state
                .entries
                .iter()
                .filter(|e| e.id != id)
                .cloned()
                .collect();
            self.save(&mut state, next)?;
            (state.cores.remove(&id), kind)
        };
        if let (Some(core), VaultKind::Server { account_id, .. }) = (&core, &kind) {
            // A server vault stops syncing before it is locked or deleted.
            let account = self.accounts()?.get(account_id);
            if let Some(account) = account {
                account.detach(core);
            }
        }
        if let Some(core) = core {
            core.lock();
            core.close_sessions();
        }
        if delete_data {
            match fs::remove_dir_all(vault_dir(&self.root, &id)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(storage(format!("Couldn't delete the vault's data: {e}"))),
            }
        }
        Ok(())
    }

    /// Copies nodes (and their descendants) from vault `from` into vault `to`,
    /// under `to_parent` (`None` = top level), after its last child. Fresh ids
    /// everywhere. Credentials they use, directly or by inheritance, are copied
    /// once and re-linked; inherited credentials and protocol settings are
    /// pinned onto each copied top-level node so it resolves the same; trusted
    /// host keys, pinned certificates and insecure acknowledgements for the
    /// copied endpoints come along where the target has none. The target write
    /// is one transaction. Both vaults must be unlocked (`Locked`, naming the
    /// vault). Returns the new ids of the copied top-level nodes, in order.
    pub fn copy_nodes(
        &self,
        from: String,
        node_ids: Vec<String>,
        to: String,
        to_parent: Option<String>,
    ) -> Result<Vec<String>, HaloError> {
        Ok(self.transfer(from, node_ids, to, to_parent, false)?.0)
    }

    /// `copy_nodes`, then the originals go to `from`'s Trash (restorable). The
    /// Trash step comes only after the copy committed. If it then fails (the
    /// source got locked, or trashing stopped part way) this is still `Ok`, with
    /// `source_trashed` false: the copies exist, so the caller must not retry the
    /// move (that would duplicate them) but tell the user to delete the originals.
    pub fn move_nodes(
        &self,
        from: String,
        node_ids: Vec<String>,
        to: String,
        to_parent: Option<String>,
    ) -> Result<MoveOutcome, HaloError> {
        let (new_ids, source_trashed) = self.transfer(from, node_ids, to, to_parent, true)?;
        Ok(MoveOutcome {
            new_ids,
            source_trashed,
        })
    }

    /// Adds the backup at `path` as a new Local vault under its own vault id,
    /// leaving it locked. If a registered vault already has that vault id,
    /// nothing is added and `AlreadyRegistered` names it.
    pub fn add_from_backup(&self, path: String) -> Result<BackupAdd, HaloError> {
        let backup_id = backup_vault_id(&path)?;
        let mut state = self.state()?;
        if let Some((existing, _)) = self
            .header_ids(&mut state)
            .into_iter()
            .find(|(_, header)| *header == backup_id)
        {
            return Ok(BackupAdd::AlreadyRegistered {
                existing_id: existing,
            });
        }
        self.add_restored(&mut state, backup_id, &path)
            .map(|entry| BackupAdd::Added { entry })
    }

    /// Adds the backup as a Local vault under a fresh entry id even though a
    /// registered vault shares its vault id. Its passphrase is the backup's.
    pub fn add_from_backup_keep_both(&self, path: String) -> Result<VaultEntry, HaloError> {
        backup_vault_id(&path)?;
        let mut state = self.state()?;
        self.add_restored(&mut state, Uuid::new_v4(), &path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::halo_core::VaultState;
    use crate::server_members_tests::{add_credential, kind};

    const KDF: KdfParams = KdfParams::INSECURE_FOR_TESTS;

    fn open(root: &Path) -> Arc<VaultRegistry> {
        VaultRegistry::open_with_kdf(root, KDF).unwrap()
    }

    /// An install from before multiple vaults: everything at the root.
    fn old_layout(root: &Path, sync_phase: Option<&str>) -> Uuid {
        let core = HaloCore::open_with_kdf(root, KDF).unwrap();
        core.create_vault("pw".into()).unwrap();
        add_credential(&core, "Old key");
        core.snapshot_if_due().unwrap();
        let id = core.header_vault_id().unwrap();
        drop(core);
        if let Some(phase) = sync_phase {
            let conn = rusqlite::Connection::open(root.join(DB_FILE)).unwrap();
            conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('sync_phase', ?1)",
                [phase.as_bytes()],
            )
            .unwrap();
        }
        std::fs::write(root.join("halo.pre-v1.bak"), b"old backup").unwrap();
        id
    }

    fn assert_moved(root: &Path, id: Uuid, expect: VaultKind) {
        let reg = open(root);
        let vaults = reg.vaults();
        assert_eq!(vaults.len(), 1);
        assert_eq!(vaults[0].id, id.to_string());
        assert_eq!(vaults[0].kind, expect);
        assert_eq!(vaults[0].name, "Halo");
        for gone in ["halo.sqlite", "snapshots", "halo.pre-v1.bak"] {
            assert!(!root.join(gone).exists(), "{gone} left at the root");
        }
        let dir = root.join("vaults").join(id.to_string());
        assert!(dir.join("halo.sqlite").exists());
        assert!(dir.join("snapshots").is_dir());
        assert!(dir.join("halo.pre-v1.bak").exists());
        let core = reg.core(id.to_string()).unwrap();
        core.unlock_with_passphrase("pw".into()).unwrap();
        let creds = core.credentials().unwrap();
        assert_eq!(creds.len(), 1);
        assert_eq!(creds[0].name, "Old key");
    }

    #[test]
    fn local_vaults_persist_rename_reorder_remove() {
        let dir = tempfile::tempdir().unwrap();
        let reg = open(dir.path());
        let a = reg.create_local("  Work ".into()).unwrap();
        let b = reg.create_local("Home".into()).unwrap();
        assert_eq!((a.name.as_str(), a.order, b.order), ("Work", 0, 1));
        assert_eq!(kind(reg.create_local("  ".into())), ErrorKind::Invalid);
        let core = reg.core(a.id.clone()).unwrap();
        assert!(Arc::ptr_eq(&core, &reg.core(a.id.clone()).unwrap()));
        core.create_vault("pw".into()).unwrap();
        assert_eq!(
            core.header_vault_id().unwrap().to_string(),
            a.id,
            "the header id is the entry id"
        );
        reg.rename(a.id.clone(), "Office".into()).unwrap();
        assert_eq!(core.vault_name().unwrap().as_deref(), Some("Office"));
        reg.reorder(vec![b.id.clone(), a.id.clone()]).unwrap();
        assert_eq!(kind(reg.reorder(vec![a.id.clone()])), ErrorKind::Invalid);
        drop(core);
        drop(reg);

        let reg = open(dir.path());
        let names: Vec<_> = reg
            .vaults()
            .into_iter()
            .map(|e| (e.name, e.order))
            .collect();
        assert_eq!(names, [("Home".into(), 0), ("Office".into(), 1)]);
        assert_eq!(reg.core(a.id.clone()).unwrap().state(), VaultState::Locked);
        reg.remove(b.id.clone(), true).unwrap();
        assert!(!dir.path().join("vaults").join(&b.id).exists());
        assert_eq!(kind(reg.core(b.id.clone())), ErrorKind::NotFound);
        assert_eq!(reg.vaults()[0].order, 0);
        drop(reg);
        assert_eq!(open(dir.path()).vaults().len(), 1);
    }

    #[test]
    #[cfg(unix)]
    fn new_registry_and_vault_directories_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("app");
        let registry = VaultRegistry::open_with_kdf(&root, KdfParams::DEFAULT).unwrap();
        let entry = registry.create_local("Private".into()).unwrap();
        for path in [
            root.clone(),
            root.join(VAULTS_DIR),
            vault_dir(&root, &entry.id),
        ] {
            assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
        }
    }

    #[test]
    fn remove_without_delete_keeps_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let reg = open(dir.path());
        let a = reg.create_local("Work".into()).unwrap();
        reg.remove(a.id.clone(), false).unwrap();
        assert!(dir.path().join("vaults").join(&a.id).exists());
        assert!(reg.vaults().is_empty());
    }

    #[test]
    fn set_cached_name_updates_only_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let reg = open(dir.path());
        let a = reg.create_local("Work".into()).unwrap();
        reg.set_cached_name(a.id.clone(), "Synced".into()).unwrap();
        assert_eq!(open(dir.path()).vaults()[0].name, "Synced");
    }

    #[test]
    fn a_second_icloud_vault_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let reg = open(dir.path());
        let first = reg.add_icloud().unwrap();
        assert_eq!(first.kind, VaultKind::Icloud);
        assert_eq!(kind(reg.add_icloud()), ErrorKind::Invalid);
        reg.create_local("Local".into()).unwrap();
        reg.remove(first.id, true).unwrap();
        assert!(reg.add_icloud().is_ok());
    }

    #[test]
    fn a_damaged_or_unsafe_registry_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("vaults.json"), b"{nope").unwrap();
        assert_eq!(
            kind(VaultRegistry::open_with_kdf(dir.path(), KDF)),
            ErrorKind::Corrupt
        );
        std::fs::write(
            dir.path().join("vaults.json"),
            br#"{"version":1,"vaults":[{"id":"../x","kind":"local","name":"x","order":0}]}"#,
        )
        .unwrap();
        assert_eq!(
            kind(VaultRegistry::open_with_kdf(dir.path(), KDF)),
            ErrorKind::Corrupt
        );
    }

    #[test]
    fn duplicate_entry_ids_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let entry = open(dir.path()).create_local("Work".into()).unwrap();
        let mut duplicate = entry.clone();
        duplicate.order = 1;
        write_registry(dir.path(), &[entry, duplicate]).unwrap();
        assert_eq!(
            kind(VaultRegistry::open_with_kdf(dir.path(), KDF)),
            ErrorKind::Corrupt
        );
    }

    #[test]
    fn upgrade_moves_a_local_install() {
        let dir = tempfile::tempdir().unwrap();
        let id = old_layout(dir.path(), None);
        assert_moved(dir.path(), id, VaultKind::Local);
    }

    #[test]
    fn upgrade_marks_a_synced_install_icloud() {
        let dir = tempfile::tempdir().unwrap();
        let id = old_layout(dir.path(), Some("active"));
        assert_moved(dir.path(), id, VaultKind::Icloud);
        let dir = tempfile::tempdir().unwrap();
        let id = old_layout(dir.path(), Some("off"));
        assert_moved(dir.path(), id, VaultKind::Local);
    }

    #[test]
    fn upgrade_leaves_session_tabs_alone() {
        let dir = tempfile::tempdir().unwrap();
        old_layout(dir.path(), None);
        std::fs::write(dir.path().join("session-tabs.json"), b"[]").unwrap();
        open(dir.path());
        assert_eq!(
            std::fs::read(dir.path().join("session-tabs.json")).unwrap(),
            b"[]"
        );
    }

    #[test]
    fn upgrade_finishes_after_a_crash_at_every_step() {
        // Steps in the order the move performs them: snapshots, backups, then the database.
        for done in 0..=3 {
            let dir = tempfile::tempdir().unwrap();
            let id = old_layout(dir.path(), Some("active"));
            let target = dir.path().join("vaults").join(id.to_string());
            std::fs::create_dir_all(&target).unwrap();
            let steps = ["snapshots", "halo.pre-v1.bak", "halo.sqlite"];
            for name in &steps[..done] {
                std::fs::rename(dir.path().join(name), target.join(name)).unwrap();
            }
            assert!(!dir.path().join("vaults.json").exists());
            assert_moved(dir.path(), id, VaultKind::Icloud);
        }
    }

    #[test]
    fn upgrade_resumes_when_only_the_database_moved() {
        let dir = tempfile::tempdir().unwrap();
        let id = old_layout(dir.path(), None);
        let target = dir.path().join("vaults").join(id.to_string());
        std::fs::create_dir_all(&target).unwrap();
        std::fs::rename(dir.path().join("halo.sqlite"), target.join("halo.sqlite")).unwrap();
        assert_moved(dir.path(), id, VaultKind::Local);
    }

    fn folders(root: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(root.join("vaults"))
            .map(|d| {
                d.filter_map(|e| e.ok()?.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    fn damage_header(root: &Path) {
        let conn = rusqlite::Connection::open(root.join(DB_FILE)).unwrap();
        conn.execute(
            "UPDATE meta SET value = x'00' WHERE key = 'vault_header'",
            [],
        )
        .unwrap();
    }

    #[test]
    fn a_damaged_header_moves_under_one_id_even_after_a_crash() {
        let dir = tempfile::tempdir().unwrap();
        old_layout(dir.path(), None);
        damage_header(dir.path());
        // A first attempt moved the snapshots into a folder, then crashed.
        let first = Uuid::new_v4().to_string();
        let target = dir.path().join("vaults").join(&first);
        std::fs::create_dir_all(&target).unwrap();
        std::fs::rename(dir.path().join("snapshots"), target.join("snapshots")).unwrap();
        let reg = open(dir.path());
        assert_eq!(folders(dir.path()), std::slice::from_ref(&first));
        assert_eq!(reg.vaults()[0].id, first);
        assert!(target.join("halo.sqlite").exists());
        assert!(target.join("snapshots").is_dir());
        assert!(target.join("halo.pre-v1.bak").exists());
    }

    #[test]
    fn a_damaged_header_uses_the_fixed_legacy_id() {
        let dir = tempfile::tempdir().unwrap();
        old_layout(dir.path(), None);
        damage_header(dir.path());
        let reg = open(dir.path());
        assert_eq!(reg.vaults()[0].id, LEGACY_VAULT_ID.to_string());
        assert_eq!(folders(dir.path()), [LEGACY_VAULT_ID.to_string()]);
    }

    #[test]
    fn an_unopenable_root_database_is_moved_and_registered_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("halo.sqlite"), b"this is not a database").unwrap();
        std::fs::write(dir.path().join("halo.pre-v1.bak"), b"old backup").unwrap();
        let reg = open(dir.path());
        let vaults = reg.vaults();
        assert_eq!(vaults.len(), 1);
        assert_eq!(vaults[0].kind, VaultKind::Local);
        assert_eq!(vaults[0].name, "Halo");
        let target = dir.path().join("vaults").join(&vaults[0].id);
        assert_eq!(
            std::fs::read(target.join("halo.sqlite")).unwrap(),
            b"this is not a database"
        );
        assert!(target.join("halo.pre-v1.bak").exists());
        assert!(!dir.path().join("halo.sqlite").exists());
        assert!(!dir.path().join("halo.pre-v1.bak").exists());
        assert!(reg.core(vaults[0].id.clone()).is_err());
        // Other vaults still work, and the entry survives a restart.
        let other = reg.create_local("Other".into()).unwrap();
        reg.core(other.id)
            .unwrap()
            .create_vault("pw".into())
            .unwrap();
        drop(reg);
        assert_eq!(open(dir.path()).vaults().len(), 2);
    }

    #[test]
    fn a_never_set_up_store_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        drop(HaloCore::open_with_kdf(dir.path(), KDF).unwrap());
        assert!(dir.path().join("halo.sqlite").exists());
        let reg = open(dir.path());
        assert!(reg.vaults().is_empty());
        assert!(!dir.path().join("halo.sqlite").exists());
        assert!(!dir.path().join("vaults").exists());
        assert!(open(dir.path()).vaults().is_empty());
    }

    #[test]
    fn a_root_store_with_records_but_no_header_is_moved_not_deleted() {
        let dir = tempfile::tempdir().unwrap();
        old_layout(dir.path(), None);
        let conn = rusqlite::Connection::open(dir.path().join(DB_FILE)).unwrap();
        conn.execute("DELETE FROM meta WHERE key = 'vault_header'", [])
            .unwrap();
        drop(conn);
        let reg = open(dir.path());
        let vaults = reg.vaults();
        assert_eq!(vaults.len(), 1, "the store was deleted");
        assert_eq!(vaults[0].id, LEGACY_VAULT_ID.to_string());
        assert_eq!(vaults[0].kind, VaultKind::Local);
        assert_eq!(vaults[0].name, "Halo");
        let target = dir.path().join("vaults").join(&vaults[0].id);
        assert!(target.join("halo.sqlite").exists());
        assert!(target.join("snapshots").is_dir());
        assert!(!dir.path().join("halo.sqlite").exists());
        let conn = rusqlite::Connection::open(target.join(DB_FILE)).unwrap();
        let records: i64 = conn
            .query_row("SELECT count(*) FROM records", [], |r| r.get(0))
            .unwrap();
        assert!(records > 0, "the records came along");
    }

    #[test]
    fn a_header_less_store_with_only_an_outbox_row_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        drop(HaloCore::open_with_kdf(dir.path(), KDF).unwrap());
        let conn = rusqlite::Connection::open(dir.path().join(DB_FILE)).unwrap();
        conn.execute(
            "INSERT INTO outbox (id, queued_at) VALUES (x'00000000000000000000000000000001', 7)",
            [],
        )
        .unwrap();
        drop(conn);
        let reg = open(dir.path());
        assert_eq!(reg.vaults().len(), 1);
        assert!(!dir.path().join("halo.sqlite").exists());
    }

    /// A listener that records whether the registry's lock was free each time it was called.
    struct ReentrantListener {
        reg: std::sync::Weak<VaultRegistry>,
        calls: Mutex<Vec<bool>>,
    }

    impl crate::halo_core::CoreListener for ReentrantListener {
        fn changed(&self, _: ChangeSet) {
            let free = self
                .reg
                .upgrade()
                .is_some_and(|reg| reg.state.try_lock().is_ok());
            self.calls.lock().unwrap().push(free);
        }
    }

    #[test]
    fn listeners_fire_with_the_registry_lock_released() {
        let dir = tempfile::tempdir().unwrap();
        let reg = open(dir.path());
        let a = reg.create_local("Work".into()).unwrap();
        let core = reg.core(a.id.clone()).unwrap();
        core.create_vault("pw".into()).unwrap();
        let listener = Arc::new(ReentrantListener {
            reg: Arc::downgrade(&reg),
            calls: Mutex::new(Vec::new()),
        });
        core.set_listener(Some(listener.clone()));
        reg.rename(a.id.clone(), "Office".into()).unwrap();
        assert_eq!(core.vault_name().unwrap().as_deref(), Some("Office"));
        reg.remove(a.id.clone(), true).unwrap();
        let calls = listener.calls.lock().unwrap().clone();
        assert!(
            calls.len() >= 2,
            "rename and remove both notified: {calls:?}"
        );
        assert!(calls.iter().all(|free| *free), "lock held: {calls:?}");
    }

    #[test]
    fn a_failed_encrypted_rename_puts_back_only_that_name() {
        let dir = tempfile::tempdir().unwrap();
        let reg = open(dir.path());
        let a = reg.create_local("Work".into()).unwrap();
        reg.create_local("Home".into()).unwrap();
        let core = reg.core(a.id.clone()).unwrap();
        core.create_vault("pw".into()).unwrap();
        // The encrypted write fails.
        let db = dir.path().join("vaults").join(&a.id).join("halo.sqlite");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER no_settings BEFORE INSERT ON records
             BEGIN SELECT RAISE(ABORT, 'injected'); END;
             CREATE TRIGGER no_settings_update BEFORE UPDATE ON records
             BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .unwrap();
        assert!(reg.rename(a.id.clone(), "Office".into()).is_err());
        let names: Vec<_> = reg.vaults().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["Work", "Home"]);
        let names: Vec<_> = open(dir.path())
            .vaults()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["Work", "Home"]);
    }

    #[test]
    fn a_backup_with_a_registered_id_is_reported_and_keep_both_adds_it() {
        let dir = tempfile::tempdir().unwrap();
        let reg = open(dir.path());
        let a = reg.create_local("Work".into()).unwrap();
        let core = reg.core(a.id.clone()).unwrap();
        core.create_vault("pw".into()).unwrap();
        add_credential(&core, "Kept");
        let backup = dir.path().join("backup.sqlite");
        core.export_backup(backup.to_str().unwrap().into()).unwrap();
        let path = backup.to_str().unwrap().to_string();

        assert_eq!(
            reg.add_from_backup(path.clone()).unwrap(),
            BackupAdd::AlreadyRegistered {
                existing_id: a.id.clone()
            }
        );
        assert_eq!(reg.vaults().len(), 1);

        let copy = reg.add_from_backup_keep_both(path.clone()).unwrap();
        assert_eq!(copy.kind, VaultKind::Local);
        assert_ne!(copy.id, a.id);
        assert_eq!(reg.vaults().len(), 2);
        let restored = reg.core(copy.id.clone()).unwrap();
        assert_eq!(restored.state(), VaultState::Locked);
        restored.unlock_with_passphrase("pw".into()).unwrap();
        assert_eq!(restored.credentials().unwrap()[0].name, "Kept");
        // Both are registered under one header id; the next clash check still finds the first.
        assert!(matches!(
            reg.add_from_backup(path).unwrap(),
            BackupAdd::AlreadyRegistered { .. }
        ));
    }

    #[test]
    fn importing_a_removed_vault_preserves_its_folder_even_if_registration_fails() {
        let dir = tempfile::tempdir().unwrap();
        let reg = open(dir.path());
        let entry = reg.create_local("Work".into()).unwrap();
        let core = reg.core(entry.id.clone()).unwrap();
        core.create_vault("pw".into()).unwrap();
        let path = dir
            .path()
            .join("backup.sqlite")
            .to_str()
            .unwrap()
            .to_owned();
        core.export_backup(path.clone()).unwrap();
        add_credential(&core, "Newer than backup");
        drop(core);
        let retained = vault_dir(dir.path(), &entry.id);
        reg.remove(entry.id.clone(), false).unwrap();

        // Force a failure after restore, when writing the new registry.
        let blocker = dir.path().join("vaults.json.tmp");
        fs::create_dir(&blocker).unwrap();
        assert!(reg.add_from_backup(path.clone()).is_err());
        fs::remove_dir(blocker).unwrap();
        assert!(reg.vaults().is_empty());
        assert!(retained.join(DB_FILE).is_file());
        assert_eq!(
            fs::read_dir(dir.path().join(VAULTS_DIR)).unwrap().count(),
            1
        );

        let BackupAdd::Added { entry: copy } = reg.add_from_backup(path).unwrap() else {
            panic!("expected Added");
        };
        assert_ne!(copy.id, entry.id);
        let restored = reg.core(copy.id).unwrap();
        restored.unlock_with_passphrase("pw".into()).unwrap();
        assert!(restored.credentials().unwrap().is_empty());
        let original = HaloCore::open_with_kdf(&retained, KDF).unwrap();
        original.unlock_with_passphrase("pw".into()).unwrap();
        assert_eq!(original.credentials().unwrap()[0].name, "Newer than backup");
    }

    #[test]
    fn a_new_backup_is_added_under_its_own_id() {
        let src = tempfile::tempdir().unwrap();
        let other = open(src.path());
        let o = other.create_local("Other".into()).unwrap();
        let oc = other.core(o.id.clone()).unwrap();
        oc.create_vault("pw2".into()).unwrap();
        let backup = src.path().join("b.sqlite");
        oc.export_backup(backup.to_str().unwrap().into()).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let reg = open(dir.path());
        let BackupAdd::Added { entry } = reg
            .add_from_backup(backup.to_str().unwrap().into())
            .unwrap()
        else {
            panic!("expected Added");
        };
        assert_eq!(entry.id, o.id);
        reg.core(entry.id)
            .unwrap()
            .unlock_with_passphrase("pw2".into())
            .unwrap();
        // A bad file adds nothing and leaves no folder.
        let junk = dir.path().join("junk");
        std::fs::write(&junk, b"nope").unwrap();
        assert_eq!(
            kind(reg.add_from_backup(junk.to_str().unwrap().into())),
            ErrorKind::Invalid
        );
        assert_eq!(reg.vaults().len(), 1);
    }

    /// Final review C1: a server vault has no passphrase header, so its
    /// export carries one chosen for the backup and a new Recovery Key.
    #[test]
    fn a_server_vaults_backup_opens_as_a_local_vault() {
        let src = tempfile::tempdir().unwrap();
        let core = HaloCore::open_with_kdf(src.path(), KDF).unwrap();
        let (vault_id, user) = (Uuid::new_v4(), Uuid::new_v4());
        let (keys, cache) = crate::server_trust::test_vault(
            &halo_core_vault::UserKeyPair::generate(),
            user,
            vault_id,
        );
        core.create_server_vault(vault_id, keys, &cache, user)
            .unwrap();
        add_credential(&core, "On the server");
        let backup = src.path().join("server.halobackup");
        let path = backup.to_str().unwrap().to_string();

        assert!(core.backup_needs_passphrase().unwrap());
        assert_eq!(kind(core.export_backup(path.clone())), ErrorKind::Invalid);
        assert!(!backup.exists());
        let code = core
            .export_backup_with_passphrase(path.clone(), "backup pw".into())
            .unwrap();
        // The live vault is still a server vault.
        assert!(core.backup_needs_passphrase().unwrap());
        core.lock();
        assert_eq!(
            kind(core.export_backup_with_passphrase(path.clone(), "pw".into())),
            ErrorKind::Invalid
        );
        drop(core);

        let dir = tempfile::tempdir().unwrap();
        let reg = open(dir.path());
        let BackupAdd::Added { entry } = reg.add_from_backup(path).unwrap() else {
            panic!("expected Added");
        };
        assert_eq!(entry.kind, VaultKind::Local);
        assert_eq!(entry.id, vault_id.to_string());
        let restored = reg.core(entry.id).unwrap();
        assert!(!restored.backup_needs_passphrase().unwrap());
        restored.unlock_with_passphrase("backup pw".into()).unwrap();
        assert_eq!(restored.credentials().unwrap()[0].name, "On the server");
        restored.lock();
        restored.unlock_with_recovery(code).unwrap();
        assert_eq!(restored.credentials().unwrap()[0].name, "On the server");
        // A vault with its own passphrase exports as before, not with a second one.
        let again = dir.path().join("again.sqlite");
        assert_eq!(
            kind(
                restored
                    .export_backup_with_passphrase(again.to_str().unwrap().into(), "other".into())
            ),
            ErrorKind::Invalid
        );
        restored
            .export_backup(again.to_str().unwrap().into())
            .unwrap();
    }

    /// A core's meta `key`.
    fn meta_of(core: &HaloCore, key: &str) -> Option<Vec<u8>> {
        core.with_vault_store(|store| store.meta_get(key).map_err(HaloError::from_store))
            .unwrap()
            .flatten()
    }

    /// A registered server vault (server sync on, a real grant) and its
    /// backup, exported with a passphrase.
    struct ServerVaultWithBackup {
        _dir: tempfile::TempDir,
        reg: Arc<VaultRegistry>,
        entry: VaultEntry,
        core: Arc<HaloCore>,
        keys: halo_core_vault::UserKeyPair,
        backup: PathBuf,
    }

    fn server_vault_with_backup() -> ServerVaultWithBackup {
        let dir = tempfile::tempdir().unwrap();
        let reg = open(&dir.path().join("reg"));
        let (vault_id, user) = (Uuid::new_v4(), Uuid::new_v4());
        let entry = reg
            .add_server_entry(vault_id, "https://halo.test", "account", "Team")
            .unwrap();
        let core = reg.core(entry.id.clone()).unwrap();
        let keys = halo_core_vault::UserKeyPair::generate();
        let (vault_keys, cache) = crate::server_trust::test_vault(&keys, user, vault_id);
        core.create_server_vault(vault_id, vault_keys, &cache, user)
            .unwrap();
        add_credential(&core, "On the server");
        core.clone()
            .sync()
            .enable_server("https://halo.test#account")
            .unwrap();
        let backup = dir.path().join("server.halobackup");
        core.export_backup_with_passphrase(backup.to_str().unwrap().into(), "backup pw".into())
            .unwrap();
        ServerVaultWithBackup {
            _dir: dir,
            reg,
            entry,
            core,
            keys,
            backup,
        }
    }

    fn restored_credential_names(path: String) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let reg = open(dir.path());
        let BackupAdd::Added { entry } = reg.add_from_backup(path).unwrap() else {
            panic!("expected Added");
        };
        let restored = reg.core(entry.id).unwrap();
        restored
            .unlock_with_passphrase("new backup pw".into())
            .unwrap();
        restored
            .credentials()
            .unwrap()
            .into_iter()
            .map(|row| row.name)
            .collect()
    }

    #[test]
    fn backup_reframes_the_credentials_present_at_copy_time() {
        let v = server_vault_with_backup();
        let path = v.backup.to_str().unwrap().to_string();
        v.core
            .export_backup_with_passphrase_using(path.clone(), "new backup pw".into(), || {
                let old = v.core.credentials().unwrap().remove(0);
                v.core.delete_credential(old.id).unwrap();
                add_credential(&v.core, "Added during export");
            })
            .unwrap();
        assert_eq!(restored_credential_names(path), ["Added during export"]);
    }

    #[test]
    fn backup_reframes_only_the_credentials_a_selected_grant_can_read() {
        let v = server_vault_with_backup();
        let path = v.backup.to_str().unwrap().to_string();
        add_credential(&v.core, "Not granted");
        v.core
            .with_unlocked(|repo, _, credentials, _| {
                let id = credentials
                    .values()
                    .find(|c| c.name == "On the server")
                    .unwrap()
                    .id;
                let mut keys = repo.keys().clone();
                keys.cks = repo.credential_keys(&[id]).unwrap();
                keys.cak = None;
                repo.set_keys(keys);
                Ok(())
            })
            .unwrap();
        v.core
            .export_backup_with_passphrase(path.clone(), "new backup pw".into())
            .unwrap();
        assert_eq!(restored_credential_names(path), ["On the server"]);
    }

    /// Re-review: a server vault replaced in place with its own backup stays
    /// the server vault it is registered as: it keeps its grant and account,
    /// unlocks with the grant and syncs again from a first fetch.
    #[test]
    fn a_server_vault_restored_from_its_backup_stays_a_server_vault() {
        use crate::server_vault::{META_SERVER_GRANT, META_SERVER_USER};
        use crate::sync::SyncPhase;
        use halo_core_store::sync_keys;

        let v = server_vault_with_backup();
        let path = v.backup.to_str().unwrap().to_string();
        let grant = meta_of(&v.core, META_SERVER_GRANT);
        let user = meta_of(&v.core, META_SERVER_USER);
        let (log, checkpoint) = (
            meta_of(&v.core, "server_log"),
            meta_of(&v.core, "server_checkpoint"),
        );
        assert!(log.is_some() && checkpoint.is_some());
        let account = meta_of(&v.core, sync_keys::ACCOUNT);
        assert!(grant.is_some() && user.is_some());
        let BackupAdd::AlreadyRegistered { existing_id } =
            v.reg.add_from_backup(path.clone()).unwrap()
        else {
            panic!("expected AlreadyRegistered");
        };
        assert_eq!(existing_id, v.entry.id);

        v.core.restore_backup(path).unwrap();
        assert_eq!(v.core.state(), VaultState::Locked);
        let status = v.core.clone().sync().status().unwrap();
        assert_eq!(status.phase, SyncPhase::AwaitingFirstFetch);
        assert_eq!(
            status.account.as_deref(),
            Some("server:https://halo.test#account")
        );
        assert_eq!(meta_of(&v.core, META_SERVER_GRANT), grant);
        assert_eq!(meta_of(&v.core, META_SERVER_USER), user);
        assert_eq!(meta_of(&v.core, "server_log"), log);
        assert_eq!(meta_of(&v.core, "server_checkpoint"), checkpoint);
        assert_eq!(meta_of(&v.core, sync_keys::ACCOUNT), account);
        assert!(v.core.clone().sync().is_server_mode().unwrap());
        let pins = crate::server_trust::PinStore::new(v._dir.path(), "account");
        v.core.unlock_with_grant(&v.keys, &pins).unwrap();
        assert_eq!(v.core.credentials().unwrap()[0].name, "On the server");
        assert!(v.core.clone().sync().is_server_mode().unwrap());
        assert_eq!(
            v.core.clone().sync().status().unwrap().phase,
            SyncPhase::AwaitingFirstFetch
        );
        // Still registered as the same server vault.
        assert!(matches!(
            v.reg.entry(&v.entry.id).unwrap().kind,
            VaultKind::Server { .. }
        ));
    }

    /// Re-review: Recover from Backup into a server vault whose header is
    /// damaged keeps its grant and account too (its database still opens).
    #[test]
    fn a_server_vault_recovered_from_its_backup_stays_a_server_vault() {
        use crate::sync::SyncPhase;

        let ServerVaultWithBackup {
            _dir: dir,
            reg,
            entry,
            core,
            keys,
            backup,
        } = server_vault_with_backup();
        let vault = vault_dir(&dir.path().join("reg"), &entry.id);
        drop(core);
        drop(reg);
        {
            let mut store = Store::open(&vault.join(DB_FILE)).unwrap();
            store.meta_set(META_HEADER, b"broken").unwrap();
        }
        crate::backup::recover_backup(
            vault.to_str().unwrap().into(),
            backup.to_str().unwrap().into(),
        )
        .unwrap();
        let core = HaloCore::open_with_kdf(&vault, KDF).unwrap();
        assert!(core.clone().sync().is_server_mode().unwrap());
        assert_eq!(
            core.clone().sync().status().unwrap().phase,
            SyncPhase::AwaitingFirstFetch
        );
        let pins = crate::server_trust::PinStore::new(dir.path(), "account");
        core.unlock_with_grant(&keys, &pins).unwrap();
        assert_eq!(core.credentials().unwrap()[0].name, "On the server");
    }

    /// Re-review: a backup that still carries server state (made before
    /// backups dropped it), restored into a Local vault or added as a new one,
    /// comes out a plain Local vault with sync off.
    #[test]
    fn an_old_server_backup_restored_or_added_as_local_has_no_server_state() {
        use crate::server_vault::{META_SERVER_GRANT, META_SERVER_USER};
        use crate::sync::SyncPhase;
        use halo_core_store::sync_keys;

        let v = server_vault_with_backup();
        let server_keys: [(&str, &[u8]); 8] = [
            (META_SERVER_GRANT, b"old grant"),
            (META_SERVER_USER, b"old user"),
            ("server_log", b"old log"),
            ("server_checkpoint", b"old checkpoint"),
            ("server_move", b"{}"),
            ("server_icloud_copy", b"1"),
            (sync_keys::ACCOUNT, b"server:https://halo.test#account"),
            (sync_keys::PHASE, b"active"),
        ];
        {
            // As a backup from before 59c16a3 had it.
            let conn = rusqlite::Connection::open(&v.backup).unwrap();
            for (key, value) in server_keys {
                conn.execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                    rusqlite::params![key, value],
                )
                .unwrap();
            }
        }
        let path = v.backup.to_str().unwrap().to_string();
        let assert_plain = |core: &Arc<HaloCore>| {
            let status = core.clone().sync().status().unwrap();
            assert_eq!(status.phase, SyncPhase::Off);
            assert_eq!(status.account, None);
            assert!(!core.clone().sync().is_server_mode().unwrap());
            for (key, _) in server_keys {
                if key != sync_keys::PHASE {
                    assert_eq!(meta_of(core, key), None, "{key}");
                }
            }
            core.unlock_with_passphrase("backup pw".into()).unwrap();
            assert_eq!(core.credentials().unwrap()[0].name, "On the server");
            assert_eq!(core.clone().sync().status().unwrap().phase, SyncPhase::Off);
        };

        // Added fresh with Add Backup.
        let dir = tempfile::tempdir().unwrap();
        let reg = open(dir.path());
        let BackupAdd::Added { entry } = reg.add_from_backup(path.clone()).unwrap() else {
            panic!("expected Added");
        };
        assert_eq!(entry.kind, VaultKind::Local);
        assert_plain(&reg.core(entry.id).unwrap());

        // Restored into an existing Local vault.
        let local = reg.create_local("Mine".into()).unwrap();
        let core = reg.core(local.id).unwrap();
        core.create_vault("pw".into()).unwrap();
        core.restore_backup(path).unwrap();
        assert_plain(&core);
    }

    /// Leftovers review: a server vault's backup, added with Add Backup, is a
    /// plain Local vault with sync off: no "resume sync", no server account,
    /// grant or move state. The live vault keeps all of it.
    #[test]
    fn a_server_vaults_backup_has_sync_off() {
        use crate::server_vault::{META_SERVER_GRANT, META_SERVER_USER};
        use crate::sync::SyncPhase;
        use halo_core_store::sync_keys;

        let src = tempfile::tempdir().unwrap();
        let core = HaloCore::open_with_kdf(src.path(), KDF).unwrap();
        let (vault_id, user) = (Uuid::new_v4(), Uuid::new_v4());
        let (keys, cache) = crate::server_trust::test_vault(
            &halo_core_vault::UserKeyPair::generate(),
            user,
            vault_id,
        );
        core.create_server_vault(vault_id, keys, &cache, user)
            .unwrap();
        add_credential(&core, "On the server");
        core.clone()
            .sync()
            .enable_server("https://halo.test#account")
            .unwrap();
        for (key, value) in [
            ("server_move", &b"{}"[..]),
            ("server_icloud_copy", b"1"),
            (sync_keys::NOTICE, b"a server notice"),
        ] {
            let mut inner = core.lock_inner().unwrap();
            let crate::halo_core::Phase::Unlocked { repo, .. } = &mut inner.phase else {
                panic!("expected an unlocked vault");
            };
            repo.store_mut().meta_set(key, value).unwrap();
        }
        let live_status = core.clone().sync().status().unwrap();
        assert_eq!(live_status.phase, SyncPhase::Active);
        let backup = src.path().join("server.halobackup");
        core.export_backup_with_passphrase(backup.to_str().unwrap().into(), "backup pw".into())
            .unwrap();

        // The live vault is unchanged.
        assert_eq!(core.clone().sync().status().unwrap(), live_status);
        assert!(core.clone().sync().is_server_mode().unwrap());
        assert!(meta_of(&core, META_SERVER_GRANT).is_some());
        drop(core);

        let dir = tempfile::tempdir().unwrap();
        let reg = open(dir.path());
        let BackupAdd::Added { entry } = reg
            .add_from_backup(backup.to_str().unwrap().into())
            .unwrap()
        else {
            panic!("expected Added");
        };
        assert_eq!(entry.kind, VaultKind::Local);
        let restored = reg.core(entry.id).unwrap();
        let status = restored.clone().sync().status().unwrap();
        assert_eq!(status.phase, SyncPhase::Off);
        assert_eq!(status.account, None);
        assert_eq!(status.notice, None);
        assert!(!restored.clone().sync().is_server_mode().unwrap());
        for key in [
            META_SERVER_GRANT,
            META_SERVER_USER,
            "server_log",
            "server_checkpoint",
            "server_move",
            "server_icloud_copy",
            sync_keys::ACCOUNT,
            sync_keys::NOTICE,
        ] {
            assert_eq!(meta_of(&restored, key), None, "{key}");
        }
        restored.unlock_with_passphrase("backup pw".into()).unwrap();
        assert_eq!(restored.credentials().unwrap()[0].name, "On the server");
        assert_eq!(
            restored.clone().sync().status().unwrap().phase,
            SyncPhase::Off
        );
    }

    #[test]
    fn remove_closes_sessions_and_deletes_data() {
        use halo_session::{ConnectCtx, ConnectError, Driver, ReadEvent, Reader, Writer};
        struct Never;
        struct Idle;
        impl Driver for Never {
            type Reader = Idle;
            type Writer = Idle;
            async fn connect(&mut self, _: ConnectCtx<'_>) -> Result<(Idle, Idle), ConnectError> {
                Ok((Idle, Idle))
            }
        }
        impl Reader for Idle {
            async fn next(&mut self) -> ReadEvent {
                std::future::pending().await
            }
        }
        impl Writer for Idle {
            async fn write(&mut self, _: Vec<u8>) {}
            async fn resize(&mut self, _: halo_session::TermSize) {}
            async fn close(&mut self) {}
        }

        let dir = tempfile::tempdir().unwrap();
        let reg = open(dir.path());
        let a = reg.create_local("Work".into()).unwrap();
        let core = reg.core(a.id.clone()).unwrap();
        core.create_vault("pw".into()).unwrap();
        let handle = core
            .session_manager()
            .unwrap()
            .open(Never, halo_session::TermSize::DEFAULT);
        let rt = core.session_manager().unwrap().runtime().clone();
        let next = |h: &halo_session::SessionHandle| {
            rt.block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(5), h.next_event())
                    .await
                    .expect("an event")
            })
        };
        while next(&handle)
            != halo_session::SessionEvent::State(halo_session::SessionState::Connected)
        {}
        reg.remove(a.id.clone(), true).unwrap();
        loop {
            if let halo_session::SessionEvent::Closed(r) = next(&handle) {
                assert_eq!(r, halo_session::CloseReason::UserClosed);
                break;
            }
        }
        assert_eq!(core.state(), VaultState::Locked);
        assert!(!dir.path().join("vaults").join(&a.id).exists());
    }

    // --- copy and move ---------------------------------------------------------

    use crate::halo_core::ChangeSet;
    use crate::Position;
    use halo_core_model::{
        ColorDepth, CredRef, Credential, Endpoint, Inheritable, InsecureAck, InsecureKind, Node,
        PinnedCert, Protocol, ProtocolSettings, Tree,
    };
    use std::collections::BTreeMap;

    struct Pair {
        _dir: tempfile::TempDir,
        reg: Arc<VaultRegistry>,
        a: VaultEntry,
        b: VaultEntry,
        from: Arc<HaloCore>,
        to: Arc<HaloCore>,
    }

    fn pair() -> Pair {
        let dir = tempfile::tempdir().unwrap();
        let reg = open(dir.path());
        let a = reg.create_local("Source".into()).unwrap();
        let b = reg.create_local("Target".into()).unwrap();
        let from = reg.core(a.id.clone()).unwrap();
        let to = reg.core(b.id.clone()).unwrap();
        from.create_vault("pw".into()).unwrap();
        to.create_vault("pw".into()).unwrap();
        Pair {
            _dir: dir,
            reg,
            a,
            b,
            from,
            to,
        }
    }

    fn put_node(core: &HaloCore, node: Node) {
        core.write(|repo, tree, _, now| {
            repo.save_node(&node, now).map_err(HaloError::from_repo)?;
            tree.upsert(node);
            Ok(((), ChangeSet::default()))
        })
        .unwrap();
    }

    fn put_credential(core: &HaloCore, name: &str) -> Uuid {
        add_credential(core, name);
        let id = core
            .credentials()
            .unwrap()
            .into_iter()
            .find(|c| c.name == name)
            .unwrap()
            .id;
        Uuid::parse_str(&id).unwrap()
    }

    struct Source {
        prod: Uuid,
        linux: Uuid,
        db01: Uuid,
        db02: Uuid,
        prod_key: Uuid,
        shared: Uuid,
    }

    /// Prod (generic cred, SSH port 2222, SSH font 15, RDP 16-bit)
    ///   Linux (empty)
    ///     db01 {SSH, RDP}                       inherits everything
    ///     db02 {SSH}   endpoint cred `shared`
    ///   web {RDP}      host cred `shared`
    fn build_source(core: &HaloCore) -> Source {
        let prod_key = put_credential(core, "prod-key");
        let shared = put_credential(core, "shared");
        let mut prod = Node::new_folder("Prod", None, "m");
        let d = &mut prod.as_folder_mut().unwrap().defaults;
        d.credential = CredRef::Saved(prod_key);
        d.ssh.port = Inheritable::Value(2222);
        d.ssh.settings.font_size = Inheritable::Value(15);
        d.rdp.settings.color_depth = Inheritable::Value(ColorDepth::Bpp16);
        let linux = Node::new_folder("Linux", Some(prod.id), "m");
        let mut db01 = Node::new_host("db01", Some(linux.id), "a", "10.99.4.21");
        let h = db01.as_host_mut().unwrap();
        h.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Ssh)));
        h.add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Rdp)));
        let mut db02 = Node::new_host("db02", Some(linux.id), "b", "10.99.4.22");
        let mut ep = Endpoint::new(ProtocolSettings::new_default(Protocol::Ssh));
        ep.credential = CredRef::Saved(shared);
        db02.as_host_mut().unwrap().add_endpoint(ep);
        let mut web = Node::new_host("web", Some(prod.id), "z", "10.99.1.12");
        web.as_host_mut().unwrap().credential = CredRef::Saved(shared);
        web.as_host_mut()
            .unwrap()
            .add_endpoint(Endpoint::new(ProtocolSettings::new_default(Protocol::Rdp)));
        let ids = Source {
            prod: prod.id,
            linux: linux.id,
            db01: db01.id,
            db02: db02.id,
            prod_key,
            shared,
        };
        for n in [prod, linux, db01, db02, web] {
            put_node(core, n);
        }
        ids
    }

    fn snapshot(core: &HaloCore) -> (Tree, BTreeMap<Uuid, Credential>) {
        core.read(|t, c| Ok((t.clone(), (**c).clone()))).unwrap()
    }

    /// The values a host's endpoints connect with: settings and the secret
    /// behind the credential, by protocol. Where the values came from is not compared.
    type Behaviour = (Protocol, u16, String, Option<(String, String)>, String);

    fn behaviour(tree: &Tree, creds: &BTreeMap<Uuid, Credential>, host: Uuid) -> Vec<Behaviour> {
        use halo_core_model::EffectiveSettings;
        let h = tree.get(host).unwrap().as_host().unwrap();
        let mut out: Vec<_> = h
            .endpoints
            .keys()
            .map(|ep| {
                let e = tree.resolve(host, *ep).unwrap();
                let cred = match e.credential.value {
                    CredRef::Saved(id) => {
                        creds.get(&id).map(|c| (c.name.clone(), c.username.clone()))
                    }
                    _ => None,
                };
                let detail = match &e.settings {
                    EffectiveSettings::Ssh(s) => {
                        format!("{} {}", s.font_size.value, s.theme.value)
                    }
                    EffectiveSettings::Rdp(r) => {
                        format!("{:?} {:?}", r.color_depth.value, r.resolution.value)
                    }
                    _ => String::new(),
                };
                (e.protocol, e.port.value, e.address.value, cred, detail)
            })
            .collect();
        out.sort_by_key(|o| format!("{o:?}"));
        out
    }

    fn find(tree: &Tree, name: &str) -> Uuid {
        tree.iter().find(|n| n.name == name).unwrap().id
    }

    #[test]
    fn copying_a_folder_keeps_structure_and_resolution() {
        let p = pair();
        let s = build_source(&p.from);
        let existing =
            p.to.create_folder(None, "Existing".into(), Position::End)
                .unwrap();
        let new = p
            .reg
            .copy_nodes(
                p.a.id.clone(),
                vec![s.linux.to_string()],
                p.b.id.clone(),
                None,
            )
            .unwrap();
        assert_eq!(new.len(), 1);
        assert_ne!(new[0], s.linux.to_string());
        let (src_tree, src_creds) = snapshot(&p.from);
        let (dst_tree, dst_creds) = snapshot(&p.to);
        // The source is untouched; the copy sits after the existing top-level folder.
        assert_eq!(src_tree.len(), 5);
        let top: Vec<_> =
            p.to.children(None)
                .unwrap()
                .into_iter()
                .map(|n| n.name)
                .collect();
        assert_eq!(top, ["Existing", "Linux"]);
        assert_ne!(existing, new[0]);
        // Descendants exist under fresh ids, in order.
        let linux2 = Uuid::parse_str(&new[0]).unwrap();
        let kids: Vec<_> = dst_tree
            .children(Some(linux2))
            .into_iter()
            .map(|n| n.name.clone())
            .collect();
        assert_eq!(kids, ["db01", "db02"]);
        assert!(src_tree.iter().all(|n| dst_tree.get(n.id).is_none()));
        // Same effective connection settings and the same credential contents.
        for host in ["db01", "db02"] {
            assert_eq!(
                behaviour(&src_tree, &src_creds, find(&src_tree, host)),
                behaviour(&dst_tree, &dst_creds, find(&dst_tree, host)),
                "{host}"
            );
        }
        // The credential db01 inherits from Prod and the one db02 uses were
        // copied, once each, under fresh ids.
        let mut names: Vec<_> = dst_creds.values().map(|c| c.name.clone()).collect();
        names.sort();
        assert_eq!(names, ["prod-key", "shared"]);
        assert!(dst_creds
            .keys()
            .all(|id| *id != s.prod_key && *id != s.shared));
        // Copies decrypt after a lock/unlock (they were sealed and stored).
        p.to.lock();
        p.to.unlock_with_passphrase("pw".into()).unwrap();
        assert_eq!(p.to.credentials().unwrap().len(), 2);
    }

    #[test]
    fn a_credential_shared_by_two_copied_hosts_is_copied_once() {
        let p = pair();
        let s = build_source(&p.from);
        p.reg
            .copy_nodes(
                p.a.id.clone(),
                vec![s.db02.to_string(), s.db01.to_string()],
                p.b.id.clone(),
                None,
            )
            .unwrap();
        // db02 uses `shared` directly: one copy. db01 pins prod-key.
        let names: Vec<_> =
            p.to.credentials()
                .unwrap()
                .into_iter()
                .map(|c| c.name)
                .collect();
        assert_eq!(names.iter().filter(|n| *n == "shared").count(), 1);
        // Copying `web` too (it also uses `shared`) in the same call adds no second copy.
        let p2 = pair();
        let s2 = build_source(&p2.from);
        let web = find(&snapshot(&p2.from).0, "web");
        p2.reg
            .copy_nodes(
                p2.a.id.clone(),
                vec![s2.db02.to_string(), web.to_string()],
                p2.b.id.clone(),
                None,
            )
            .unwrap();
        let names: Vec<_> = p2
            .to
            .credentials()
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["shared"]);
        // Order follows the selection.
        let order: Vec<_> = p2
            .to
            .children(None)
            .unwrap()
            .into_iter()
            .map(|n| n.name)
            .collect();
        assert_eq!(order, ["db02", "web"]);
    }

    #[test]
    fn a_host_copied_under_another_folder_resolves_the_same() {
        let p = pair();
        let s = build_source(&p.from);
        let mut other = Node::new_folder("Other", None, "m");
        let d = &mut other.as_folder_mut().unwrap().defaults;
        d.credential = CredRef::Saved(Uuid::new_v4());
        d.ssh.port = Inheritable::Value(10022);
        d.rdp.settings.color_depth = Inheritable::Value(ColorDepth::Bpp24);
        d.ssh.settings.theme = Inheritable::Value("light".into());
        let other_id = other.id;
        put_node(&p.to, other);
        p.reg
            .copy_nodes(
                p.a.id.clone(),
                vec![s.db01.to_string()],
                p.b.id.clone(),
                Some(other_id.to_string()),
            )
            .unwrap();
        let (src_tree, src_creds) = snapshot(&p.from);
        let (dst_tree, dst_creds) = snapshot(&p.to);
        assert_eq!(
            behaviour(&src_tree, &src_creds, s.db01),
            behaviour(&dst_tree, &dst_creds, find(&dst_tree, "db01"))
        );
        // Into a host, or a folder in the Trash, is refused.
        assert_eq!(
            kind(p.reg.copy_nodes(
                p.a.id.clone(),
                vec![s.db01.to_string()],
                p.b.id.clone(),
                Some(find(&dst_tree, "db01").to_string()),
            )),
            ErrorKind::Invalid
        );
    }

    #[test]
    fn trust_records_come_along_when_the_target_lacks_them() {
        let p = pair();
        let s = build_source(&p.from);
        p.from
            .with_repo(|repo, now| {
                repo.trust_host("10.99.4.21", 2222, "ssh-ed25519", "SHA256:one", now)
                    .map_err(HaloError::from_repo)?;
                repo.trust_host("10.99.4.22", 2222, "ssh-ed25519", "SHA256:two", now)
                    .map_err(HaloError::from_repo)?;
                repo.trust_host("10.9.9.9", 2222, "ssh-ed25519", "SHA256:other", now)
                    .map_err(HaloError::from_repo)?;
                let cert =
                    PinnedCert::new("10.99.4.21", 3389, Protocol::Rdp, "AA:BB", "CN=x", 9, now);
                repo.pin_cert(cert, now).map_err(HaloError::from_repo)?;
                repo.ack_insecure(
                    "10.99.4.21",
                    2222,
                    Protocol::Vnc,
                    InsecureKind::NoPassword,
                    now,
                )
                .map_err(HaloError::from_repo)?;
                Ok(())
            })
            .unwrap();
        // The target already trusts one of the two hosts.
        p.to.with_repo(|repo, now| {
            repo.trust_host("10.99.4.22", 2222, "ssh-ed25519", "SHA256:mine", now)
                .map_err(HaloError::from_repo)?;
            Ok(())
        })
        .unwrap();
        p.reg
            .copy_nodes(
                p.a.id.clone(),
                vec![s.linux.to_string()],
                p.b.id.clone(),
                None,
            )
            .unwrap();
        p.to.with_repo(|repo, now| {
            let known = repo.load_known_hosts(now).unwrap();
            let mut got: Vec<_> = known
                .iter()
                .map(|k| (k.host.clone(), k.fingerprint.clone()))
                .collect();
            got.sort();
            // db01's came over; db02's stayed the target's own; the unrelated one stayed behind.
            assert_eq!(
                got,
                [
                    ("10.99.4.21".to_string(), "SHA256:one".to_string()),
                    ("10.99.4.22".to_string(), "SHA256:mine".to_string())
                ]
            );
            let acks: Vec<InsecureAck> = repo.load_insecure_acks(now).unwrap();
            assert_eq!(acks.len(), 1);
            assert_eq!(repo.load_pinned_certs(now).unwrap().len(), 1);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_move_trashes_the_source_and_can_be_restored() {
        let p = pair();
        let s = build_source(&p.from);
        let new = p
            .reg
            .move_nodes(
                p.a.id.clone(),
                vec![s.linux.to_string(), s.db01.to_string()],
                p.b.id.clone(),
                None,
            )
            .unwrap();
        assert!(new.source_trashed);
        let new = new.new_ids;
        // db01 is inside Linux: it travels with it, not separately.
        assert_eq!(new.len(), 1);
        assert_eq!(p.to.children(None).unwrap().len(), 1);
        let trash: Vec<_> = p
            .from
            .trash()
            .unwrap()
            .into_iter()
            .map(|n| n.name)
            .collect();
        assert_eq!(trash, ["Linux"]);
        assert!(p
            .from
            .children(Some(s.prod.to_string()))
            .unwrap()
            .iter()
            .all(|n| n.name != "Linux"));
        p.from.restore_nodes(vec![s.linux.to_string()]).unwrap();
        assert!(p.from.trash().unwrap().is_empty());
        let kids = p.from.children(Some(s.linux.to_string())).unwrap();
        assert_eq!(kids.len(), 2);
        // The copy is independent: deleting in the source leaves it.
        assert_eq!(p.to.children(Some(new[0].clone())).unwrap().len(), 2);
    }

    #[test]
    fn a_move_whose_source_cannot_be_trashed_reports_the_copy() {
        let p = pair();
        let s = build_source(&p.from);
        // The source refuses updates from now on; the target is untouched.
        let db = p
            ._dir
            .path()
            .join("vaults")
            .join(&p.a.id)
            .join("halo.sqlite");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER no_trash BEFORE UPDATE ON records WHEN new.rtype = 'node'
             BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .unwrap();
        let outcome = p
            .reg
            .move_nodes(
                p.a.id.clone(),
                vec![s.linux.to_string()],
                p.b.id.clone(),
                None,
            )
            .unwrap();
        assert!(!outcome.source_trashed);
        assert_eq!(outcome.new_ids.len(), 1);
        assert_eq!(p.to.children(None).unwrap().len(), 1);
        assert!(p.from.trash().unwrap().is_empty());
    }

    #[test]
    fn a_missing_source_credential_becomes_ask_not_a_dangling_id() {
        let p = pair();
        let mut host = Node::new_host("lost", None, "a", "10.99.9.9");
        host.as_host_mut().unwrap().credential = CredRef::Saved(Uuid::new_v4());
        let id = host.id;
        put_node(&p.from, host);
        let new = p
            .reg
            .copy_nodes(p.a.id.clone(), vec![id.to_string()], p.b.id.clone(), None)
            .unwrap();
        let copy = Uuid::parse_str(&new[0]).unwrap();
        let (tree, creds) = snapshot(&p.to);
        assert!(creds.is_empty());
        assert_eq!(
            tree.get(copy).unwrap().as_host().unwrap().credential,
            CredRef::Prompt
        );
    }

    #[test]
    fn a_failed_write_leaves_both_vaults_unchanged() {
        let p = pair();
        let s = build_source(&p.from);
        // Make the target's database refuse credentials, after the nodes went in.
        let db = p
            ._dir
            .path()
            .join("vaults")
            .join(&p.b.id)
            .join("halo.sqlite");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER no_creds BEFORE INSERT ON records WHEN new.rtype = 'credential'
             BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .unwrap();
        let before_src = snapshot(&p.from);
        let result = p.reg.move_nodes(
            p.a.id.clone(),
            vec![s.linux.to_string()],
            p.b.id.clone(),
            None,
        );
        assert_eq!(kind(result), ErrorKind::Storage);
        let nodes: i64 = conn
            .query_row(
                "SELECT count(*) FROM records WHERE rtype = 'node'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(nodes, 0, "the target kept no partial copy");
        assert!(p.to.children(None).unwrap().is_empty());
        assert!(p.to.credentials().unwrap().is_empty());
        let after_src = snapshot(&p.from);
        assert_eq!(before_src.0.len(), after_src.0.len());
        assert!(p.from.trash().unwrap().is_empty());
        // Once the fault clears the same move works.
        conn.execute_batch("DROP TRIGGER no_creds").unwrap();
        p.reg
            .move_nodes(
                p.a.id.clone(),
                vec![s.linux.to_string()],
                p.b.id.clone(),
                None,
            )
            .unwrap();
        assert_eq!(p.to.children(None).unwrap().len(), 1);
    }

    #[test]
    fn a_locked_vault_or_the_same_vault_is_refused() {
        let p = pair();
        let s = build_source(&p.from);
        let ids = vec![s.linux.to_string()];
        p.to.lock();
        let e = p
            .reg
            .copy_nodes(p.a.id.clone(), ids.clone(), p.b.id.clone(), None)
            .err()
            .unwrap();
        assert_eq!(e.kind(), ErrorKind::Locked);
        assert!(e.to_string().contains("Target"), "{e}");
        p.to.unlock_with_passphrase("pw".into()).unwrap();
        p.from.lock();
        let e = p
            .reg
            .move_nodes(p.a.id.clone(), ids.clone(), p.b.id.clone(), None)
            .err()
            .unwrap();
        assert_eq!(e.kind(), ErrorKind::Locked);
        assert!(e.to_string().contains("Source"), "{e}");
        p.from.unlock_with_passphrase("pw".into()).unwrap();
        assert_eq!(
            kind(
                p.reg
                    .copy_nodes(p.a.id.clone(), ids.clone(), p.a.id.clone(), None)
            ),
            ErrorKind::Invalid
        );
        assert_eq!(
            kind(
                p.reg
                    .copy_nodes(p.a.id.clone(), ids.clone(), "nope".into(), None)
            ),
            ErrorKind::NotFound
        );
        assert_eq!(
            kind(
                p.reg
                    .copy_nodes(p.a.id.clone(), vec![], p.b.id.clone(), None)
            ),
            ErrorKind::Invalid
        );
        assert!(p.to.children(None).unwrap().is_empty());
    }

    #[test]
    fn old_files_read_unchanged_and_server_entries_bump_the_version() {
        let dir = tempfile::tempdir().unwrap();
        let old = r#"{"version":1,"vaults":[{"id":"6b0d4b7e-5d1c-4c47-9a39-6f3d1e1f0a01","kind":"icloud","name":"Home","order":0},{"id":"6b0d4b7e-5d1c-4c47-9a39-6f3d1e1f0a02","kind":"local","name":"Work","order":1}]}"#;
        std::fs::write(dir.path().join(REGISTRY_FILE), old).unwrap();
        let reg = open(dir.path());
        let kinds: Vec<VaultKind> = reg.vaults().into_iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [VaultKind::Icloud, VaultKind::Local]);
        reg.rename(
            "6b0d4b7e-5d1c-4c47-9a39-6f3d1e1f0a02".into(),
            "Work 2".into(),
        )
        .unwrap();
        let text = std::fs::read_to_string(dir.path().join(REGISTRY_FILE)).unwrap();
        assert!(text.contains("\"version\": 1"), "{text}");

        let vault = Uuid::new_v4();
        let entry = reg
            .add_server_entry(vault, "https://halo.example", "acct-1", "Team")
            .unwrap();
        assert_eq!(entry.id, vault.to_string());
        assert!(vault_dir(dir.path(), &entry.id).is_dir());
        let text = std::fs::read_to_string(dir.path().join(REGISTRY_FILE)).unwrap();
        assert!(text.contains("\"version\": 2"), "{text}");
        let file: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            file["vaults"][2]["kind"],
            serde_json::json!({ "server": { "url": "https://halo.example", "account_id": "acct-1" } })
        );
        let reopened = open(dir.path());
        assert_eq!(reopened.vaults()[2].kind, entry.kind);
        assert_eq!(reopened.server_entries("acct-1"), vec![entry.clone()]);
        assert!(reopened.server_entries("other").is_empty());
        // The same vault id again gets a fresh folder.
        let second = reopened
            .add_server_entry(vault, "https://halo.example", "acct-1", "")
            .unwrap();
        assert_ne!(second.id, entry.id);
        assert_eq!(second.name, DEFAULT_NAME);
    }

    #[test]
    fn an_entry_switches_to_server_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let reg = open(dir.path());
        let local = reg.create_local("First".into()).unwrap();
        let cloud = reg.add_icloud().unwrap();
        let core = reg.core(cloud.id.clone()).unwrap();
        core.create_vault("pw".into()).unwrap();
        let vault_id = core.header_vault_id().unwrap();
        let switched = reg
            .switch_to_server(&cloud.id, "https://h.example", "acct")
            .unwrap();
        assert_eq!((switched.id.clone(), switched.order), (cloud.id.clone(), 1));
        assert!(switched.kind.is_server());
        assert!(Arc::ptr_eq(&reg.core(cloud.id.clone()).unwrap(), &core));
        assert_eq!(
            reg.entry_for_vault(vault_id).unwrap(),
            Some(switched.clone())
        );
        assert_eq!(reg.entry(&local.id).unwrap().kind, VaultKind::Local);
        assert!(reg.entry_for_vault(Uuid::new_v4()).unwrap().is_none());
        // A second iCloud vault may be added once the first moved away.
        assert!(reg.add_icloud().is_ok());
        assert_eq!(
            kind(reg.switch_to_server("nope", "u", "a")),
            ErrorKind::NotFound
        );
    }
}

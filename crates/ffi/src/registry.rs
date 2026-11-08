//! The app's list of vaults: one `HaloCore` per entry, each in its own folder.
//!
//! Layout under the root folder:
//!
//! ```text
//! vaults.json                 { "version": 1, "vaults": [{ id, kind, name, order }] }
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
//! told the id before `create_vault`) and backups added as themselves. It
//! differs for "keep both" restores (a fresh id, the header keeps the old one)
//! and for the iCloud vault, whose header arrives from the remote on join.
//! Never assume they match: ask the registry.
//!
//! Like the other synchronous FFI work, these calls touch the disk and must
//! not run on the UI thread.

use std::collections::HashMap;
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
use crate::halo_core::{HaloCore, VaultState};

const REGISTRY_FILE: &str = "vaults.json";
const VAULTS_DIR: &str = "vaults";
const DB_FILE: &str = "halo.sqlite";
const FORMAT_VERSION: u32 = 1;
const DEFAULT_NAME: &str = "Halo";
/// The entry id for an old install whose database or header can't be read, when
/// no half-finished move names a folder. Fixed, so a crashed move resumes into
/// the same folder. Its bytes spell "halo" and "legacy".
const LEGACY_VAULT_ID: Uuid = Uuid::from_u128(0x6861_6c6f_0000_4000_8000_6c65_6761_6379);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "lowercase")]
pub enum VaultKind {
    Icloud,
    Local,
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
    let file = RegistryFile {
        version: FORMAT_VERSION,
        vaults: entries.to_vec(),
    };
    let bytes = serde_json::to_vec_pretty(&file).map_err(|_| corrupt_registry())?;
    fs::create_dir_all(root).map_err(HaloError::io)?;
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
    // Ids become folder names: only UUIDs, never a path.
    if file.vaults.iter().any(|e| Uuid::parse_str(&e.id).is_err()) {
        return Err(corrupt_registry());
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
        let header = Store::open(&old_db)
            .and_then(|store| store.meta_get(META_HEADER))
            .ok();
        let id = match header {
            // Installed but never set up: nothing to keep.
            Some(None) => {
                for name in ["halo.sqlite", "halo.sqlite-wal", "halo.sqlite-shm"] {
                    remove_if_exists(&root.join(name))?;
                }
                write_registry(root, &[])?;
                return Ok(Some(Vec::new()));
            }
            Some(Some(header)) => VaultHeader::from_json(&header).map(|h| h.vault_id).ok(),
            None => None,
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
    fs::create_dir_all(&target).map_err(HaloError::io)?;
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
        fs::create_dir_all(root).map_err(HaloError::io)?;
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

    fn add_restored(
        &self,
        state: &mut State,
        id: Uuid,
        path: &str,
    ) -> Result<VaultEntry, HaloError> {
        let id = id.to_string();
        let dir = vault_dir(&self.root, &id);
        let result = (|| {
            let core = HaloCore::open_with_kdf(&dir, self.kdf)?;
            core.restore_backup(path.to_owned())?;
            let entry =
                self.push_entry(state, id.clone(), VaultKind::Local, DEFAULT_NAME.into())?;
            state.cores.insert(id.clone(), core);
            Ok(entry)
        })();
        if result.is_err() {
            state.cores.remove(&id);
            let _ = fs::remove_dir_all(&dir);
        }
        result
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
        let id = Uuid::new_v4().to_string();
        let dir = vault_dir(&self.root, &id);
        fs::create_dir_all(&dir).map_err(HaloError::io)?;
        match self.push_entry(&mut state, id.clone(), VaultKind::Local, name) {
            Ok(entry) => Ok(entry),
            Err(e) => {
                let _ = fs::remove_dir_all(&dir);
                Err(e)
            }
        }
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
        let id = Uuid::new_v4().to_string();
        let dir = vault_dir(&self.root, &id);
        fs::create_dir_all(&dir).map_err(HaloError::io)?;
        match self.push_entry(&mut state, id, VaultKind::Icloud, DEFAULT_NAME.into()) {
            Ok(entry) => Ok(entry),
            Err(e) => {
                let _ = fs::remove_dir_all(&dir);
                Err(e)
            }
        }
    }

    /// Renames the vault: the plaintext cache, and the encrypted record too
    /// when the vault is unlocked (otherwise `set_cached_name` is all there is).
    pub fn rename(&self, id: String, name: String) -> Result<(), HaloError> {
        let name = clean_name(&name)?;
        let mut state = self.state()?;
        let core = self.core_in(&mut state, &id)?;
        let mut next = state.entries.clone();
        next.iter_mut()
            .find(|e| e.id == id)
            .ok_or_else(HaloError::not_found)?
            .name = name.clone();
        let previous = state.entries.clone();
        // The registry first: if the encrypted record then fails, put it back,
        // so a failure leaves both names as they were.
        self.save(&mut state, next)?;
        if core.state() == VaultState::Unlocked {
            if let Err(e) = core.set_vault_name(name) {
                let _ = write_registry(&self.root, &previous);
                state.entries = previous;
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
        let mut state = self.state()?;
        if !state.entries.iter().any(|e| e.id == id) {
            return Err(HaloError::not_found());
        }
        let next: Vec<VaultEntry> = state
            .entries
            .iter()
            .filter(|e| e.id != id)
            .cloned()
            .collect();
        let core = state.cores.get(&id).cloned();
        self.save(&mut state, next)?;
        state.cores.remove(&id);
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
        // The entry id is the header id, unless a folder of that name is taken.
        let id = if state.entries.iter().any(|e| e.id == backup_id.to_string()) {
            Uuid::new_v4()
        } else {
            backup_id
        };
        self.add_restored(&mut state, id, &path)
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
    use crate::credentials::{CredentialInput, SecretInput};
    use crate::halo_core::VaultState;

    const KDF: KdfParams = KdfParams::INSECURE_FOR_TESTS;

    fn open(root: &Path) -> Arc<VaultRegistry> {
        VaultRegistry::open_with_kdf(root, KDF).unwrap()
    }

    fn kind<T>(r: Result<T, HaloError>) -> ErrorKind {
        r.err().expect("expected an error").kind()
    }

    fn add_credential(core: &HaloCore, name: &str) {
        core.create_credential(CredentialInput {
            name: name.into(),
            username: "root".into(),
            domain: None,
            secret: SecretInput::Password {
                password: "hunter2".into(),
            },
        })
        .unwrap();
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
    fn an_empty_root_has_no_vaults() {
        let dir = tempfile::tempdir().unwrap();
        assert!(open(dir.path()).vaults().is_empty());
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
}

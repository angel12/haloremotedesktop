//! The passive sync engine the CloudKit driver calls (spec 2026-11-01 §4–§5).
//!
//! Swift drives; nothing here does I/O beyond SQLite. Every method takes the
//! core lock briefly and notifies listeners only after releasing it.

use std::path::Path;
use std::sync::Arc;

use halo_core_store::{InboxRow, Repository, Store, StoreError, RTYPE_DELETED_MARKER};
use halo_core_vault::{RecoveryKey, VaultHeader};
use uuid::Uuid;
use zeroize::Zeroize;

use crate::error::HaloError;
use crate::halo_core::{now_ms, ChangeSet, HaloCore, Inner, KeyHandoff, Phase, META_HEADER};
use crate::tree::parse_id;

/// The vault header's fixed record id: the same for every vault, so two
/// vaults racing into one empty zone collide on it.
pub const HEADER_RECORD_ID: &str = "4a1d0000-0000-4000-8000-000000000001";
pub const RTYPE_VAULT_HEADER: &str = "vault_header";

use halo_core_store::sync_keys::{
    ACCOUNT as META_ACCOUNT, ENGINE_STATE as META_ENGINE_STATE, HEADER_DIRTY as META_HEADER_DIRTY,
    HEADER_VERSION as META_HEADER_VERSION, NOTICE as META_NOTICE, PHASE as META_PHASE,
    REMOTE_HEADER as META_REMOTE_HEADER, REMOTE_HEADER_VERSION as META_REMOTE_HEADER_VERSION,
    RESTAMP_PENDING as META_RESTAMP_PENDING,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PauseReason {
    NoAccount,
    AccountChanged,
    DifferentVault,
    HeaderUnverified,
    ZoneDeleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SyncPhase {
    Off,
    AwaitingFirstFetch,
    UploadingHeader,
    Active,
    Paused { reason: PauseReason },
}

impl SyncPhase {
    fn encode(self) -> &'static str {
        match self {
            SyncPhase::Off => "off",
            SyncPhase::AwaitingFirstFetch => "awaiting_first_fetch",
            SyncPhase::UploadingHeader => "uploading_header",
            SyncPhase::Active => "active",
            SyncPhase::Paused { reason } => match reason {
                PauseReason::NoAccount => "paused:no_account",
                PauseReason::AccountChanged => "paused:account_changed",
                PauseReason::DifferentVault => "paused:different_vault",
                PauseReason::HeaderUnverified => "paused:header_unverified",
                PauseReason::ZoneDeleted => "paused:zone_deleted",
            },
        }
    }

    fn decode(s: &[u8]) -> Self {
        let paused = |reason| SyncPhase::Paused { reason };
        match s {
            b"awaiting_first_fetch" => SyncPhase::AwaitingFirstFetch,
            b"uploading_header" => SyncPhase::UploadingHeader,
            b"active" => SyncPhase::Active,
            b"paused:no_account" => paused(PauseReason::NoAccount),
            b"paused:account_changed" => paused(PauseReason::AccountChanged),
            b"paused:different_vault" => paused(PauseReason::DifferentVault),
            b"paused:header_unverified" => paused(PauseReason::HeaderUnverified),
            b"paused:zone_deleted" => paused(PauseReason::ZoneDeleted),
            _ => SyncPhase::Off,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SyncStatus {
    pub phase: SyncPhase,
    /// The iCloud account sync is bound to (`CKCurrentUserDefaultName`'s record name).
    pub account: Option<String>,
    /// Records waiting to upload.
    pub pending: u32,
    /// Records held back after too many conflicts; `retry_flagged` lets one try again.
    pub flagged: Vec<String>,
    /// A one-off message for the user, cleared by `clear_notice`.
    pub notice: Option<String>,
}

/// A change to register with the engine.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PendingChange {
    pub id: String,
    /// Register a delete (`.deleteRecord`) rather than a save.
    pub delete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemoteRecord {
    pub id: String,
    pub record_type: String,
    pub schema: u32,
    /// Opaque: CloudKit's archived system fields.
    pub version: Vec<u8>,
    pub envelope: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OutgoingRecord {
    pub id: String,
    pub record_type: String,
    pub schema: u32,
    pub version: Option<Vec<u8>>,
    pub envelope: Vec<u8>,
    /// Send a delete instead of a save.
    pub deleted: bool,
    /// Pass back to `push_succeeded`.
    pub generation: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct ApplyReport {
    /// Ids to push again: merges that differ from the server's copy.
    pub requeued: Vec<String>,
    /// The vault's contents changed (lists may need reloading).
    pub changed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FetchOutcome {
    /// iCloud was empty: this device's vault header is uploading.
    Uploading,
    /// iCloud holds this vault: syncing normally.
    Active,
    /// iCloud holds a different vault: paused until the user chooses.
    DifferentVault,
    /// Joining, but iCloud holds no vault. Sync was turned off.
    NoVaultInICloud,
    /// Not waiting for a first fetch; nothing changed.
    NotWaiting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AccountCheck {
    /// Sync is off; nothing to compare.
    Disabled,
    /// The account sync is bound to.
    Same,
    /// No iCloud account: paused.
    SignedOut,
    /// Another account: paused until the user confirms it with `use_account`.
    Different,
}

/// Implemented in Swift. Called without any core lock held; may call back in.
#[uniffi::export(with_foreign)]
pub trait SyncListener: Send + Sync {
    /// The outbox may have new entries: register `pending_changes` with the engine.
    fn outbox_changed(&self);
    /// `status()` may have changed.
    fn status_changed(&self);
}

/// What to tell listeners once the lock is released.
#[derive(Default)]
struct Effects {
    outbox: bool,
    status: bool,
    change: Option<ChangeSet>,
}

impl Effects {
    fn status() -> Self {
        Self {
            status: true,
            ..Self::default()
        }
    }
}

fn store_of(phase: &mut Phase) -> Result<&mut Store, HaloError> {
    match phase {
        Phase::NoVault { store } | Phase::Locked { store, .. } => Ok(store),
        Phase::Unlocked { repo, .. } => Ok(repo.store_mut()),
        Phase::Swapping => Err(HaloError::unexpected("The vault is changing state.")),
    }
}

fn st(e: StoreError) -> HaloError {
    HaloError::from_store(e)
}

pub(crate) fn phase_of(store: &Store) -> Result<SyncPhase, StoreError> {
    Ok(store
        .meta_get(META_PHASE)?
        .map(|b| SyncPhase::decode(&b))
        .unwrap_or(SyncPhase::Off))
}

fn set_phase(store: &mut Store, phase: SyncPhase) -> Result<(), StoreError> {
    store.meta_set(META_PHASE, phase.encode().as_bytes())
}

fn enabled(store: &Store) -> Result<bool, StoreError> {
    Ok(phase_of(store)? != SyncPhase::Off)
}

fn header_dirty(store: &Store) -> Result<bool, StoreError> {
    Ok(store.meta_get(META_HEADER_DIRTY)?.is_some())
}

/// The header's dirty generation: 8 little-endian bytes. Any other
/// non-empty value (a restore writes `1`) reads as generation 0.
fn header_generation(store: &Store) -> Result<u64, StoreError> {
    Ok(store
        .meta_get(META_HEADER_DIRTY)?
        .and_then(|b| <[u8; 8]>::try_from(b.as_slice()).ok())
        .map(u64::from_le_bytes)
        .unwrap_or(0))
}

/// Marks the header as needing upload with a fresh generation from the
/// never-repeating counter, so an edit made while a push is in flight
/// isn't lost.
fn mark_header_dirty(store: &mut Store) -> Result<(), StoreError> {
    let next = store.next_generation()?;
    store.meta_set(META_HEADER_DIRTY, &next.to_le_bytes())
}

fn set_notice(store: &mut Store, text: &str) -> Result<(), StoreError> {
    store.meta_set(META_NOTICE, text.as_bytes())
}

/// Forgets every server version, the engine state and waiting remote
/// records, and queues everything (spec §4 `reset_sync_state`).
fn reset(store: &mut Store, has_vault: bool) -> Result<(), StoreError> {
    store.clear_versions()?;
    store.clear_inbox()?;
    for key in [
        META_ENGINE_STATE,
        META_REMOTE_HEADER,
        META_REMOTE_HEADER_VERSION,
        META_HEADER_VERSION,
    ] {
        store.meta_remove(key)?;
    }
    store.mark_all_dirty(now_ms())?;
    if has_vault {
        mark_header_dirty(store)?;
    } else {
        store.meta_remove(META_HEADER_DIRTY)?;
    }
    Ok(())
}

/// `<YYYYMMDDTHHMMSSZ>` for a Unix-milliseconds time (UTC).
fn stamp(now_ms: i64) -> String {
    let secs = now_ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Copies the database aside before a step that replaces or rewrites data:
/// `snapshots/halo-snapshot-<stamp>-presync.sqlite`.
fn presync_snapshot(store: &Store, data_dir: &Path) -> Result<(), HaloError> {
    let dir = data_dir.join("snapshots");
    let base = format!("{}-presync", stamp(now_ms()));
    // Never overwrite an earlier snapshot taken in the same second.
    let mut name = base.clone();
    let mut n = 2;
    while dir
        .join(format!("{}{name}.sqlite", halo_core_store::SNAPSHOT_PREFIX))
        .exists()
    {
        name = format!("{base}-{n}");
        n += 1;
    }
    store.snapshot_to(&dir, &name).map(|_| ()).map_err(st)
}

fn remote_header(store: &Store) -> Result<Option<(VaultHeader, Vec<u8>)>, HaloError> {
    let Some(bytes) = store.meta_get(META_REMOTE_HEADER).map_err(st)? else {
        return Ok(None);
    };
    let header = VaultHeader::from_json(&bytes).map_err(HaloError::from_vault)?;
    let version = store
        .meta_get(META_REMOTE_HEADER_VERSION)
        .map_err(st)?
        .unwrap_or_default();
    Ok(Some((header, version)))
}

/// Makes `remote` this device's header: same vault, verified by the caller.
fn adopt_header(store: &mut Store, remote: &VaultHeader, version: &[u8]) -> Result<(), StoreError> {
    store.meta_set(META_HEADER, &remote.to_json())?;
    store.meta_set(META_HEADER_VERSION, version)?;
    store.meta_remove(META_HEADER_DIRTY)?;
    store.meta_remove(META_REMOTE_HEADER)?;
    store.meta_remove(META_REMOTE_HEADER_VERSION)
}

/// The meta changes that make `json` this device's header, atomically with
/// the record switch.
fn switch_meta<'a>(json: &'a [u8], version: &'a [u8]) -> [(&'static str, Option<&'a [u8]>); 6] {
    [
        (META_HEADER, Some(json)),
        (META_HEADER_VERSION, Some(version)),
        (META_HEADER_DIRTY, None),
        (META_REMOTE_HEADER, None),
        (META_REMOTE_HEADER_VERSION, None),
        (META_PHASE, Some(SyncPhase::Active.encode().as_bytes())),
    ]
}

/// Merges records that waited in the inbox for the zone's header to be
/// confirmed (sync just became `Active`).
fn drain_into(inner: &mut Inner, fx: &mut Effects) -> Result<(), HaloError> {
    let (queued, change) = drain(&mut inner.phase, now_ms())?;
    fx.outbox |= !queued.is_empty();
    if fx.change.is_none() {
        fx.change = change;
    }
    Ok(())
}

/// Sync is off, or the iCloud account isn't the approved one: nothing from
/// the server is accepted (spec §1: never take in another account's zone).
fn ignores_server(store: &Store) -> Result<bool, HaloError> {
    Ok(matches!(
        phase_of(store).map_err(st)?,
        SyncPhase::Off
            | SyncPhase::Paused {
                reason: PauseReason::AccountChanged | PauseReason::NoAccount
            }
    ) || moved_away(store)?)
}

/// The server URL an iCloud vault moved to, as its synced settings said
/// (spec 2026-11-08 §5.4 step 4). While set, iCloud sync stops: nothing is
/// sent or taken in. Cleared when the vault is converted to the server.
pub(crate) const META_MOVED_TO: &str = "sync_moved_to";
/// Progress of Move to Server on the moving device (see `server_move`);
/// its own `moved_to` is then not a "moved" notice.
pub(crate) const META_SERVER_MOVE: &str = "server_move";

fn moved_away(store: &Store) -> Result<bool, HaloError> {
    Ok(store.meta_get(META_MOVED_TO).map_err(st)?.is_some())
}

pub(crate) fn server_store(store: &Store) -> Result<bool, HaloError> {
    Ok(phase_of(store).map_err(st)? != SyncPhase::Off
        && store
            .meta_get(META_ACCOUNT)
            .map_err(st)?
            .is_some_and(|a| a.starts_with(SERVER_ACCOUNT_PREFIX.as_bytes())))
}

/// After remote settings merged into an iCloud vault: if they now say the
/// vault moved to a server, stop syncing it with iCloud and tell the user.
fn check_moved(repo: &mut Repository) -> Result<(), HaloError> {
    let store = repo.store();
    if moved_away(store)?
        || store.meta_get(META_SERVER_MOVE).map_err(st)?.is_some()
        || server_store(store)?
    {
        return Ok(());
    }
    let Some(url) = repo
        .load_vault_settings()
        .ok()
        .flatten()
        .and_then(|s| s.moved_to)
    else {
        return Ok(());
    };
    let store = repo.store_mut();
    store.meta_set(META_MOVED_TO, url.as_bytes()).map_err(st)?;
    set_notice(
        store,
        &format!("This vault moved to {url}. Sign in to keep using it."),
    )
    .map_err(st)
}

/// A failure while tidying up on unlock never blocks unlocking: it becomes
/// a notice, and waiting records stay in the inbox for the next attempt.
fn best_effort(store: &mut Store, result: Result<(), HaloError>) {
    if let Err(e) = result {
        let _ = set_notice(
            store,
            &format!("Some iCloud changes couldn't be merged yet: {e}"),
        );
    }
}

/// Runs inside `HaloCore::install`, before the tree loads: purges old Trash
/// (not in a shared vault this member can't write to),
/// adopts a verified remote header that arrived while locked, and merges
/// remote records that waited for the key.
pub(crate) fn on_unlock(
    repo: &mut Repository,
    header: &mut VaultHeader,
    now: i64,
) -> Result<(), HaloError> {
    if repo
        .store()
        .meta_get(META_RESTAMP_PENDING)
        .map_err(st)?
        .is_some()
    {
        // After a restore: the restored values must win when they meet
        // newer copies from other devices (spec §7).
        repo.reseal_all(None, now, &[(META_RESTAMP_PENDING, None)])
            .map_err(HaloError::from_repo)?;
    }
    // A Viewer's device can't delete anything on the server: the purge is
    // left to a member who can (the server would refuse each tombstone).
    if !crate::server_access::read_only(repo.store()) {
        let purged = repo
            .purge_trash(now)
            .map(|_| ())
            .map_err(HaloError::from_repo);
        best_effort(repo.store_mut(), purged);
    }
    if !enabled(repo.store()).map_err(st)? {
        return Ok(());
    }
    if let Some((remote, version)) = remote_header(repo.store())? {
        if remote.vault_id == header.vault_id {
            if remote.verify_key(repo.key()).is_ok() {
                if remote != *header {
                    set_notice(
                        repo.store_mut(),
                        "The vault's passphrase was changed on another device.",
                    )
                    .map_err(st)?;
                }
                adopt_header(repo.store_mut(), &remote, &version).map_err(st)?;
                *header = remote;
                if phase_of(repo.store()).map_err(st)?
                    == (SyncPhase::Paused {
                        reason: PauseReason::HeaderUnverified,
                    })
                {
                    set_phase(repo.store_mut(), SyncPhase::Active).map_err(st)?;
                }
            } else {
                set_phase(
                    repo.store_mut(),
                    SyncPhase::Paused {
                        reason: PauseReason::HeaderUnverified,
                    },
                )
                .map_err(st)?;
            }
        }
    }
    if may_merge(repo.store())? {
        let drained = repo
            .drain_inbox(now)
            .map(|_| ())
            .map_err(HaloError::from_repo);
        best_effort(repo.store_mut(), drained);
        let moved = check_moved(repo);
        best_effort(repo.store_mut(), moved);
    }
    Ok(())
}

/// Remote records are merged once the zone's header is confirmed to be this
/// vault's; until then they wait in the inbox.
fn may_merge(store: &Store) -> Result<bool, HaloError> {
    Ok(matches!(
        phase_of(store).map_err(st)?,
        SyncPhase::Active
            | SyncPhase::Paused {
                reason: PauseReason::NoAccount | PauseReason::ZoneDeleted
            }
    ))
}

/// Merges waiting remote records into the unlocked vault and refreshes the
/// in-memory tree. Returns the ids queued and what changed.
fn drain(phase: &mut Phase, now: i64) -> Result<(Vec<Uuid>, Option<ChangeSet>), HaloError> {
    let Phase::Unlocked {
        repo,
        tree,
        credentials,
        status,
        ..
    } = phase
    else {
        return Ok((Vec::new(), None));
    };
    if !may_merge(repo.store())? {
        return Ok((Vec::new(), None));
    }
    let report = repo.drain_inbox(now).map_err(HaloError::from_repo)?;
    if report.types.contains(halo_core_store::RTYPE_VAULT_SETTINGS) {
        check_moved(repo)?;
    }
    if report.changed.is_empty() && report.queued.is_empty() && report.quarantined == 0 {
        return Ok((report.queued, None));
    }
    reload(repo, tree, credentials, status, now)?;
    let change = ChangeSet {
        nodes: report.changed.iter().map(Uuid::to_string).collect(),
        structure: true,
        credentials: true,
        vault: false,
    };
    Ok((report.queued, Some(change)))
}

fn reload(
    repo: &mut Repository,
    tree: &mut halo_core_model::Tree,
    credentials: &mut std::collections::BTreeMap<Uuid, halo_core_model::Credential>,
    status: &mut crate::halo_core::CoreStatus,
    now: i64,
) -> Result<(), HaloError> {
    let loaded = repo.load_tree(now).map_err(HaloError::from_repo)?;
    let creds = repo.load_credentials(now).map_err(HaloError::from_repo)?;
    *tree = loaded.tree;
    *credentials = creds.credentials.into_iter().map(|c| (c.id, c)).collect();
    status.quarantined = repo.store().quarantine_count().map_err(st)?;
    status.unreadable = (loaded.unreadable + creds.unreadable) as u32;
    status.newer_schema = (loaded.newer_schema + creds.newer_schema) as u32;
    Ok(())
}

/// The core's own header, if a vault exists.
fn local_header(phase: &Phase) -> Option<&VaultHeader> {
    match phase {
        Phase::Locked { header, .. } | Phase::Unlocked { header, .. } => Some(header),
        _ => None,
    }
}

/// A header arrived from the server (a fetch or a conflict). See spec §5.
fn take_remote_header(
    inner: &mut Inner,
    envelope: &[u8],
    version: &[u8],
    fx: &mut Effects,
) -> Result<(), HaloError> {
    fx.status = true;
    let remote = match VaultHeader::from_json(envelope) {
        Ok(h) => h,
        Err(_) => {
            let store = store_of(&mut inner.phase)?;
            return set_phase(
                store,
                SyncPhase::Paused {
                    reason: PauseReason::HeaderUnverified,
                },
            )
            .map_err(st);
        }
    };
    if let Phase::NoVault { .. } = inner.phase {
        // Joining: this device takes the iCloud vault and becomes Locked.
        let Phase::NoVault { mut store } = std::mem::replace(&mut inner.phase, Phase::Swapping)
        else {
            unreachable!()
        };
        let result = adopt_header(&mut store, &remote, version)
            .and_then(|_| set_phase(&mut store, SyncPhase::Active));
        if let Err(e) = result {
            inner.phase = Phase::NoVault { store };
            return Err(st(e));
        }
        inner.phase = Phase::Locked {
            store,
            header: remote,
        };
        fx.change = Some(ChangeSet {
            structure: true,
            vault: true,
            ..ChangeSet::default()
        });
        return Ok(());
    }
    let local = local_header(&inner.phase)
        .cloned()
        .ok_or_else(|| HaloError::unexpected("The vault is changing state."))?;
    let known = store_of(&mut inner.phase)?
        .meta_get(META_HEADER_VERSION)
        .map_err(st)?;
    let header_unverified = phase_of(store_of(&mut inner.phase)?).map_err(st)?
        == (SyncPhase::Paused {
            reason: PauseReason::HeaderUnverified,
        });
    if known.as_deref() == Some(version) && !header_unverified {
        // Our own save coming back in a fetch: nothing new, and a local
        // change still waiting to upload must not be undone.
        return Ok(());
    }
    let uploading =
        phase_of(store_of(&mut inner.phase)?).map_err(st)? == SyncPhase::UploadingHeader;
    if remote.vault_id != local.vault_id {
        let store = store_of(&mut inner.phase)?;
        store.meta_set(META_REMOTE_HEADER, envelope).map_err(st)?;
        store
            .meta_set(META_REMOTE_HEADER_VERSION, version)
            .map_err(st)?;
        return set_phase(
            store,
            SyncPhase::Paused {
                reason: PauseReason::DifferentVault,
            },
        )
        .map_err(st);
    }
    match &mut inner.phase {
        Phase::Unlocked { repo, header, .. } => {
            if remote == *header {
                adopt_header(repo.store_mut(), &remote, version).map_err(st)?;
            } else if remote.verify_key(repo.key()).is_ok() {
                adopt_header(repo.store_mut(), &remote, version).map_err(st)?;
                set_notice(
                    repo.store_mut(),
                    "The vault's passphrase was changed on another device.",
                )
                .map_err(st)?;
                *header = remote;
                fx.change = Some(ChangeSet {
                    vault: true,
                    ..ChangeSet::default()
                });
            } else {
                return set_phase(
                    repo.store_mut(),
                    SyncPhase::Paused {
                        reason: PauseReason::HeaderUnverified,
                    },
                )
                .map_err(st);
            }
        }
        Phase::Locked { store, header } => {
            if remote == *header && !header_unverified {
                adopt_header(store, &remote, version).map_err(st)?;
            } else {
                // Verified on unlock, when the key is available.
                store.meta_set(META_REMOTE_HEADER, envelope).map_err(st)?;
                store
                    .meta_set(META_REMOTE_HEADER_VERSION, version)
                    .map_err(st)?;
                store.meta_set(META_HEADER_VERSION, version).map_err(st)?;
                store.meta_remove(META_HEADER_DIRTY).map_err(st)?;
            }
        }
        _ => {}
    }
    let recovered = matches!(inner.phase, Phase::Unlocked { .. })
        && phase_of(store_of(&mut inner.phase)?).map_err(st)?
            == (SyncPhase::Paused {
                reason: PauseReason::HeaderUnverified,
            });
    if uploading || recovered {
        // The zone already holds this vault (set up before): sync normally.
        let store = store_of(&mut inner.phase)?;
        set_phase(store, SyncPhase::Active).map_err(st)?;
        fx.outbox = true;
        drain_into(inner, fx)?;
    }
    Ok(())
}

/// The passive sync engine. Get it from [`HaloCore::sync`].
#[derive(uniffi::Object)]
pub struct SyncEngine {
    core: Arc<HaloCore>,
}

impl SyncEngine {
    /// The core this engine syncs.
    pub(crate) fn core(&self) -> &Arc<HaloCore> {
        &self.core
    }

    /// Runs `f` under the core lock, then notifies (lock released).
    fn with<R>(
        &self,
        f: impl FnOnce(&mut Inner, &Path) -> Result<(R, Effects), HaloError>,
    ) -> Result<R, HaloError> {
        let (result, fx) = {
            let mut inner = self.core.lock_inner()?;
            f(&mut inner, &self.core.data_dir)?
        };
        if let Some(change) = fx.change {
            self.core.notify(change);
        }
        if fx.outbox {
            self.core.outbox_changed();
        }
        if fx.status {
            self.status_changed();
        }
        Ok(result)
    }

    fn status_changed(&self) {
        let listener = self
            .core
            .sync_listener
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(listener) = listener {
            listener.status_changed();
        }
    }

    fn set_phase_to(&self, phase: SyncPhase) -> Result<(), HaloError> {
        self.with(|inner, _| {
            set_phase(store_of(&mut inner.phase)?, phase).map_err(st)?;
            Ok(((), Effects::status()))
        })
    }
}

/// `sync_account` of a vault synced with a server: `server:<url>#<account id>`.
pub(crate) const SERVER_ACCOUNT_PREFIX: &str = "server:";

impl SyncEngine {
    /// Switches the engine to a Halo server (spec 2026-11-08 §5.2, §5.4):
    /// snapshots a vault that holds records, forgets every iCloud version
    /// and the engine state, queues everything, and goes straight to
    /// `Active`. The vault header is never uploaded. The driver's first pull
    /// then drops whatever the server already holds unchanged from the queue.
    pub(crate) fn enable_server(&self, label: &str) -> Result<(), HaloError> {
        self.with(|inner, data_dir| {
            let has_vault = local_header(&inner.phase).is_some();
            let store = store_of(&mut inner.phase)?;
            if has_vault && store.holds_rows().map_err(st)? {
                presync_snapshot(store, data_dir)?;
            }
            reset(store, has_vault).map_err(st)?;
            store.meta_remove(META_HEADER_DIRTY).map_err(st)?;
            store.meta_remove(META_MOVED_TO).map_err(st)?;
            store
                .meta_set(
                    META_ACCOUNT,
                    format!("{SERVER_ACCOUNT_PREFIX}{label}").as_bytes(),
                )
                .map_err(st)?;
            set_phase(store, SyncPhase::Active).map_err(st)?;
            Ok((
                (),
                Effects {
                    outbox: true,
                    status: true,
                    change: None,
                },
            ))
        })
    }

    /// The server lost changes it had acknowledged (it was restored from a
    /// backup): starts over as [`Self::enable_server`] does (snapshot, every
    /// version forgotten, everything queued), keeping the account label.
    pub(crate) fn restart_server(&self) -> Result<(), HaloError> {
        let account = self.with(|inner, _| {
            let account = store_of(&mut inner.phase)?
                .meta_get(META_ACCOUNT)
                .map_err(st)?;
            Ok((account, Effects::default()))
        })?;
        let label = account
            .as_deref()
            .and_then(|a| a.strip_prefix(SERVER_ACCOUNT_PREFIX.as_bytes()))
            .map(|l| String::from_utf8_lossy(l).into_owned())
            .ok_or_else(|| HaloError::invalid("This vault doesn't sync with a server."))?;
        self.enable_server(&label)
    }

    /// True once [`Self::enable_server`] ran (until sync is turned off).
    pub(crate) fn is_server_mode(&self) -> Result<bool, HaloError> {
        self.with(|inner, _| {
            let server = server_store(store_of(&mut inner.phase)?)?;
            Ok((server, Effects::default()))
        })
    }
}

#[uniffi::export]
impl HaloCore {
    /// The sync engine for this core.
    pub fn sync(self: Arc<Self>) -> Arc<SyncEngine> {
        Arc::new(SyncEngine { core: self })
    }
}

#[uniffi::export]
impl SyncEngine {
    pub fn status(&self) -> Result<SyncStatus, HaloError> {
        self.with(|inner, _| {
            let store = store_of(&mut inner.phase)?;
            let status = SyncStatus {
                phase: phase_of(store).map_err(st)?,
                account: store
                    .meta_get(META_ACCOUNT)
                    .map_err(st)?
                    .map(|b| String::from_utf8_lossy(&b).into_owned()),
                pending: store.outbox_count().map_err(st)?
                    + u32::from(header_dirty(store).map_err(st)?),
                flagged: store
                    .flagged()
                    .map_err(st)?
                    .iter()
                    .map(Uuid::to_string)
                    .collect(),
                notice: store
                    .meta_get(META_NOTICE)
                    .map_err(st)?
                    .map(|b| String::from_utf8_lossy(&b).into_owned()),
            };
            Ok((status, Effects::default()))
        })
    }

    /// The server this iCloud vault moved to, readable while locked. Known
    /// only once the settings record carrying it was merged: after an iCloud
    /// fetch while unlocked, or at the next unlock (records fetched while
    /// locked wait in the inbox). While set, iCloud sync has stopped for it:
    /// offer "Sign in to keep using it" (`ServerAccount.convert_moved_vault`).
    pub fn moved_to(&self) -> Result<Option<String>, HaloError> {
        self.with(|inner, _| {
            let url = store_of(&mut inner.phase)?
                .meta_get(META_MOVED_TO)
                .map_err(st)?
                .map(|b| String::from_utf8_lossy(&b).into_owned());
            Ok((url, Effects::default()))
        })
    }

    pub fn clear_notice(&self) -> Result<(), HaloError> {
        self.with(|inner, _| {
            store_of(&mut inner.phase)?
                .meta_remove(META_NOTICE)
                .map_err(st)?;
            Ok(((), Effects::status()))
        })
    }

    /// Retains the listener on the core. Use weak owner captures (as Swift
    /// SyncBridge does), or clear with None before tearing down the owner.
    pub fn set_listener(&self, listener: Option<Arc<dyn SyncListener>>) {
        *self
            .core
            .sync_listener
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = listener;
    }

    /// Turns sync on for `account` (spec §5 "Turn on sync" and "Join").
    /// Snapshots an existing vault first. The driver then fetches and calls
    /// `initial_fetch_done`.
    pub fn enable(&self, account: String) -> Result<(), HaloError> {
        self.with(|inner, data_dir| {
            let has_vault = local_header(&inner.phase).is_some();
            let store = store_of(&mut inner.phase)?;
            if has_vault {
                presync_snapshot(store, data_dir)?;
            }
            reset(store, has_vault).map_err(st)?;
            store
                .meta_set(META_ACCOUNT, account.as_bytes())
                .map_err(st)?;
            set_phase(store, SyncPhase::AwaitingFirstFetch).map_err(st)?;
            Ok(((), Effects::status()))
        })
    }

    /// Turns sync off and forgets all sync state. Local data is untouched
    /// (this is also "Keep this vault on this device only").
    pub fn disable(&self) -> Result<(), HaloError> {
        self.with(|inner, _| {
            let has_vault = local_header(&inner.phase).is_some();
            let store = store_of(&mut inner.phase)?;
            reset(store, has_vault).map_err(st)?;
            store.meta_remove(META_ACCOUNT).map_err(st)?;
            set_phase(store, SyncPhase::Off).map_err(st)?;
            Ok(((), Effects::status()))
        })
    }

    /// The first fetch after `enable` (or `use_account`/`upload_again`)
    /// finished. Decides what happens next (spec §5).
    pub fn initial_fetch_done(&self) -> Result<FetchOutcome, HaloError> {
        self.with(|inner, _| {
            let mut fx = Effects::status();
            let local_vault = local_header(&inner.phase).map(|h| h.vault_id);
            let has_vault = local_vault.is_some();
            let store = store_of(&mut inner.phase)?;
            let outcome = match phase_of(store).map_err(st)? {
                SyncPhase::AwaitingFirstFetch => match remote_header(store)? {
                    _ if !has_vault => {
                        // A header would have made this device Locked.
                        reset(store, false).map_err(st)?;
                        store.meta_remove(META_ACCOUNT).map_err(st)?;
                        set_phase(store, SyncPhase::Off).map_err(st)?;
                        FetchOutcome::NoVaultInICloud
                    }
                    None if store.meta_get(META_HEADER_VERSION).map_err(st)?.is_some() => {
                        // The zone already holds this vault's header (adopted
                        // during this fetch): sync normally, no header upload.
                        set_phase(store, SyncPhase::Active).map_err(st)?;
                        fx.outbox = true;
                        FetchOutcome::Active
                    }
                    None => {
                        mark_header_dirty(store).map_err(st)?;
                        set_phase(store, SyncPhase::UploadingHeader).map_err(st)?;
                        fx.outbox = true;
                        FetchOutcome::Uploading
                    }
                    Some((remote, _)) if Some(remote.vault_id) != local_vault => {
                        set_phase(
                            store,
                            SyncPhase::Paused {
                                reason: PauseReason::DifferentVault,
                            },
                        )
                        .map_err(st)?;
                        FetchOutcome::DifferentVault
                    }
                    Some(_) => {
                        // The same vault, its header changed elsewhere and
                        // waits for verification on unlock.
                        set_phase(store, SyncPhase::Active).map_err(st)?;
                        fx.outbox = true;
                        FetchOutcome::Active
                    }
                },
                SyncPhase::Active if !has_vault => FetchOutcome::NotWaiting,
                SyncPhase::Active => FetchOutcome::Active,
                SyncPhase::Paused {
                    reason: PauseReason::DifferentVault,
                } => FetchOutcome::DifferentVault,
                _ => FetchOutcome::NotWaiting,
            };
            if outcome == FetchOutcome::Active {
                drain_into(inner, &mut fx)?;
            }
            if matches!(outcome, FetchOutcome::Active | FetchOutcome::Uploading) {
                // The zone's copies are merged: now re-seal old-format credentials.
                if let Phase::Unlocked { repo, .. } = &mut inner.phase {
                    if crate::halo_core::migrate_credentials_best_effort(repo, now_ms()) > 0 {
                        fx.outbox = true;
                    }
                }
            }
            Ok((outcome, fx))
        })
    }

    /// Changes to register with the engine as pending saves or deletes.
    pub fn pending_changes(&self, limit: u32) -> Result<Vec<PendingChange>, HaloError> {
        self.pending_changes_excluding(limit, Vec::new())
    }

    /// Finds sendable changes beyond suppressed entries without retrying permanent failures.
    pub fn pending_changes_excluding(
        &self,
        limit: u32,
        excluded: Vec<String>,
    ) -> Result<Vec<PendingChange>, HaloError> {
        let excluded: std::collections::HashSet<_> = excluded.into_iter().collect();
        self.with(|inner, _| {
            let store = store_of(&mut inner.phase)?;
            let mut ids = Vec::new();
            if store.meta_get(META_RESTAMP_PENDING).map_err(st)?.is_some() || moved_away(store)? {
                // Nothing uploads until a restored vault is re-stamped on
                // unlock, or once the vault moved to a server.
                return Ok((ids, Effects::default()));
            }
            let phase = phase_of(store).map_err(st)?;
            if matches!(phase, SyncPhase::UploadingHeader | SyncPhase::Active)
                && !excluded.contains(HEADER_RECORD_ID)
                && header_dirty(store).map_err(st)?
            {
                ids.push(PendingChange {
                    id: HEADER_RECORD_ID.to_owned(),
                    delete: false,
                });
            }
            if phase == SyncPhase::Active {
                let mut offset = 0;
                let mut selected = 0;
                while selected < limit {
                    let page = store.outbox_page(5000, offset).map_err(st)?;
                    if page.is_empty() {
                        break;
                    }
                    offset += page.len() as u64;
                    for id in page {
                        if excluded.contains(&id.to_string()) {
                            continue;
                        }
                        if store.in_inbox(id).map_err(st)? {
                            continue;
                        }
                        if let Some(row) = store.get(id).map_err(st)? {
                            // Leave future edits queued for a build that can resolve conflicts.
                            if row.schema > halo_core_model::SCHEMA_VERSION {
                                continue;
                            }
                            ids.push(PendingChange {
                                id: id.to_string(),
                                delete: row.deleted,
                            });
                            selected += 1;
                            if selected == limit {
                                break;
                            }
                        }
                    }
                }
            }
            Ok((ids, Effects::default()))
        })
    }

    /// The record to send for `id`, or `None` when it no longer needs sending.
    pub fn outgoing(&self, id: String) -> Result<Option<OutgoingRecord>, HaloError> {
        self.outgoing_keyed(id).map(|(record, _)| record)
    }

    /// Records fetched from the server. Merged now if the vault is unlocked,
    /// otherwise on unlock.
    pub fn apply_remote(&self, records: Vec<RemoteRecord>) -> Result<ApplyReport, HaloError> {
        self.with(|inner, _| {
            if ignores_server(store_of(&mut inner.phase)?)? {
                return Ok((ApplyReport::default(), Effects::default()));
            }
            let mut fx = Effects::default();
            for r in &records {
                if r.record_type == RTYPE_VAULT_HEADER {
                    take_remote_header(inner, &r.envelope, &r.version, &mut fx)?;
                    continue;
                }
                let Ok(id) = parse_id(&r.id) else {
                    continue;
                };
                let row = InboxRow {
                    id,
                    rtype: r.record_type.clone(),
                    schema: r.schema,
                    envelope: r.envelope.clone(),
                    version: r.version.clone(),
                };
                store_of(&mut inner.phase)?.inbox_put(&row).map_err(st)?;
            }
            let (queued, change) = drain(&mut inner.phase, now_ms())?;
            let report = ApplyReport {
                requeued: queued.iter().map(Uuid::to_string).collect(),
                changed: change.is_some() || fx.change.is_some(),
            };
            fx.outbox |= !queued.is_empty();
            if fx.change.is_none() {
                fx.change = change;
            }
            Ok((report, fx))
        })
    }

    /// Records deleted on the server: removed here too (spec §4 "Purge").
    pub fn remote_deleted(&self, ids: Vec<String>) -> Result<ApplyReport, HaloError> {
        self.with(|inner, _| {
            let store = store_of(&mut inner.phase)?;
            if ignores_server(store)? {
                return Ok((ApplyReport::default(), Effects::default()));
            }
            // Before the zone is confirmed as this vault's, a deletion waits
            // in the inbox as a marker (the engine won't send it again).
            let hold = !may_merge(store)?;
            let unlocked = matches!(inner.phase, Phase::Unlocked { .. });
            let now = now_ms();
            let mut changed = false;
            for id in ids.iter().filter(|id| id.as_str() != HEADER_RECORD_ID) {
                let Ok(uuid) = parse_id(id) else { continue };
                let store = store_of(&mut inner.phase)?;
                if hold || unlocked {
                    store
                        .inbox_put(&InboxRow {
                            id: uuid,
                            rtype: RTYPE_DELETED_MARKER.to_owned(),
                            schema: 0,
                            envelope: Vec::new(),
                            version: Vec::new(),
                        })
                        .map_err(st)?;
                    continue;
                }
                // An unpushed edit is set aside in quarantine, never lost.
                if store.apply_remote_delete(uuid, now).map_err(st)?.is_some() {
                    changed = true;
                }
            }
            let mut fx = Effects::status();
            if unlocked && !hold {
                let (queued, change) = drain(&mut inner.phase, now)?;
                let report = ApplyReport {
                    requeued: queued.iter().map(Uuid::to_string).collect(),
                    changed: change.is_some(),
                };
                fx.outbox = !queued.is_empty();
                fx.change = change;
                return Ok((report, fx));
            }
            let report = ApplyReport {
                requeued: Vec::new(),
                changed,
            };
            Ok((report, fx))
        })
    }

    /// The server saved `id`. Returns true if it was edited again meanwhile
    /// (still dirty: keep it pending).
    pub fn push_succeeded(
        &self,
        id: String,
        version: Vec<u8>,
        generation: u64,
    ) -> Result<bool, HaloError> {
        self.with(|inner, _| {
            let store = store_of(&mut inner.phase)?;
            if id == HEADER_RECORD_ID {
                store.meta_set(META_HEADER_VERSION, &version).map_err(st)?;
                let mut fx = Effects::status();
                // Edited again while this push was in flight: still dirty.
                let edited_since = header_dirty(store).map_err(st)?
                    && header_generation(store).map_err(st)? != generation;
                if edited_since {
                    fx.outbox = true;
                } else {
                    store.meta_remove(META_HEADER_DIRTY).map_err(st)?;
                }
                if phase_of(store).map_err(st)? == SyncPhase::UploadingHeader {
                    // This vault is now the zone's: everything may follow.
                    set_phase(store, SyncPhase::Active).map_err(st)?;
                    fx.outbox = true;
                    drain_into(inner, &mut fx)?;
                }
                return Ok((edited_since, fx));
            }
            let dirty = store
                .push_succeeded(parse_id(&id)?, &version, generation)
                .map_err(st)?;
            Ok((dirty, Effects::status()))
        })
    }

    /// The server deleted `id` as asked (or never had it). Returns true if
    /// it was written again meanwhile (still dirty: register a save).
    pub fn delete_succeeded(&self, id: String) -> Result<bool, HaloError> {
        self.with(|inner, _| {
            let dirty = store_of(&mut inner.phase)?
                .delete_succeeded(parse_id(&id)?)
                .map_err(st)?;
            Ok((dirty, Effects::status()))
        })
    }

    /// The save of `id` failed because the server has a newer copy. Merges
    /// with it (now, or on unlock); the driver then queues `id` again.
    pub fn resolve_conflict(&self, id: String, server: RemoteRecord) -> Result<(), HaloError> {
        self.with(|inner, _| {
            if ignores_server(store_of(&mut inner.phase)?)? {
                return Ok(((), Effects::default()));
            }
            let mut fx = Effects::status();
            if id == HEADER_RECORD_ID {
                take_remote_header(inner, &server.envelope, &server.version, &mut fx)?;
                return Ok(((), fx));
            }
            let uuid = parse_id(&id)?;
            let store = store_of(&mut inner.phase)?;
            store.note_conflict(uuid).map_err(st)?;
            store
                .inbox_put(&InboxRow {
                    id: uuid,
                    rtype: server.record_type.clone(),
                    schema: server.schema,
                    envelope: server.envelope.clone(),
                    version: server.version.clone(),
                })
                .map_err(st)?;
            let (queued, change) = drain(&mut inner.phase, now_ms())?;
            fx.outbox = !queued.is_empty();
            fx.change = change;
            Ok(((), fx))
        })
    }

    /// The server refused to store `id` from this member (`forbidden`): the
    /// unsent local change to it is discarded. The record leaves the vault
    /// here (and the lists are told); for one the server has, the next pull
    /// from the start brings the server's copy back. Returns false, and does
    /// nothing, when `id` has no unsent change (it was already replaced).
    pub(crate) fn discard_pending(&self, id: String) -> Result<bool, HaloError> {
        self.with(|inner, _| {
            let uuid = parse_id(&id)?;
            let store = store_of(&mut inner.phase)?;
            if store.outbox_entry(uuid).map_err(st)?.is_none() {
                return Ok((false, Effects::default()));
            }
            store.remove_record(uuid).map_err(st)?;
            let mut fx = Effects::status();
            if let Phase::Unlocked {
                repo,
                tree,
                credentials,
                status,
                ..
            } = &mut inner.phase
            {
                reload(repo, tree, credentials, status, now_ms())?;
                fx.change = Some(ChangeSet {
                    nodes: vec![id],
                    structure: true,
                    credentials: true,
                    vault: false,
                });
            }
            Ok((true, fx))
        })
    }

    /// The server doesn't know `id` (`unknownItem`): send it as new.
    pub fn record_gone(&self, id: String) -> Result<(), HaloError> {
        self.with(|inner, _| {
            let store = store_of(&mut inner.phase)?;
            if id == HEADER_RECORD_ID {
                store.meta_remove(META_HEADER_VERSION).map_err(st)?;
                mark_header_dirty(store).map_err(st)?;
                return Ok(((), Effects::default()));
            }
            let uuid = parse_id(&id)?;
            match store.get(uuid).map_err(st)? {
                Some(row) if row.deleted => store.remove_record(uuid).map_err(st)?,
                Some(_) => {
                    store.set_version(uuid, None).map_err(st)?;
                    store.requeue(uuid, now_ms()).map_err(st)?;
                }
                None => {}
            }
            Ok(((), Effects::default()))
        })
    }

    pub fn save_engine_state(&self, bytes: Vec<u8>) -> Result<(), HaloError> {
        self.with(|inner, _| {
            store_of(&mut inner.phase)?
                .meta_set(META_ENGINE_STATE, &bytes)
                .map_err(st)?;
            Ok(((), Effects::default()))
        })
    }

    pub fn load_engine_state(&self) -> Result<Option<Vec<u8>>, HaloError> {
        self.with(|inner, _| {
            let bytes = store_of(&mut inner.phase)?
                .meta_get(META_ENGINE_STATE)
                .map_err(st)?;
            Ok((bytes, Effects::default()))
        })
    }

    /// Forgets versions, engine state and waiting records; queues everything.
    pub fn reset_sync_state(&self) -> Result<(), HaloError> {
        self.with(|inner, _| {
            let has_vault = local_header(&inner.phase).is_some();
            reset(store_of(&mut inner.phase)?, has_vault).map_err(st)?;
            Ok((
                (),
                Effects {
                    outbox: true,
                    status: true,
                    change: None,
                },
            ))
        })
    }

    /// The iCloud account at launch or after `accountChange`. Pauses on a
    /// sign-out or a different account (spec §5 "iCloud account changes").
    pub fn account_changed(&self, account: Option<String>) -> Result<AccountCheck, HaloError> {
        self.with(|inner, _| {
            let store = store_of(&mut inner.phase)?;
            let phase = phase_of(store).map_err(st)?;
            if phase == SyncPhase::Off {
                return Ok((AccountCheck::Disabled, Effects::default()));
            }
            let bound = store.meta_get(META_ACCOUNT).map_err(st)?;
            // A late account check from the old CloudKit driver must not pause
            // server sync or tell Swift to restart that driver after conversion.
            if bound
                .as_deref()
                .is_some_and(|a| a.starts_with(SERVER_ACCOUNT_PREFIX.as_bytes()))
            {
                return Ok((AccountCheck::Disabled, Effects::default()));
            }
            // A safety pause (another vault, an unverified header, a deleted
            // zone) is never replaced by an account pause.
            let safety = matches!(
                phase,
                SyncPhase::Paused {
                    reason: PauseReason::DifferentVault
                        | PauseReason::HeaderUnverified
                        | PauseReason::ZoneDeleted
                }
            );
            let check = match account {
                None if safety => AccountCheck::SignedOut,
                Some(ref a) if safety && bound.as_deref() != Some(a.as_bytes()) => {
                    AccountCheck::Different
                }
                None => {
                    set_phase(
                        store,
                        SyncPhase::Paused {
                            reason: PauseReason::NoAccount,
                        },
                    )
                    .map_err(st)?;
                    AccountCheck::SignedOut
                }
                Some(a) if bound.as_deref() == Some(a.as_bytes()) => {
                    if matches!(
                        phase,
                        SyncPhase::Paused {
                            reason: PauseReason::NoAccount | PauseReason::AccountChanged
                        }
                    ) {
                        set_phase(store, SyncPhase::AwaitingFirstFetch).map_err(st)?;
                    }
                    AccountCheck::Same
                }
                Some(_) => {
                    set_phase(
                        store,
                        SyncPhase::Paused {
                            reason: PauseReason::AccountChanged,
                        },
                    )
                    .map_err(st)?;
                    AccountCheck::Different
                }
            };
            Ok((check, Effects::status()))
        })
    }

    /// The user confirmed syncing with a newly signed-in account.
    pub fn use_account(&self, account: String) -> Result<(), HaloError> {
        self.enable(account)
    }

    /// `fetchedDatabaseChanges` reported the `Vault` zone deleted.
    pub fn zone_deleted(&self) -> Result<(), HaloError> {
        self.set_phase_to(SyncPhase::Paused {
            reason: PauseReason::ZoneDeleted,
        })
    }

    /// After the zone was deleted: upload this vault again from scratch.
    pub fn upload_again(&self) -> Result<(), HaloError> {
        self.with(|inner, _| {
            let has_vault = local_header(&inner.phase).is_some();
            let store = store_of(&mut inner.phase)?;
            reset(store, has_vault).map_err(st)?;
            set_phase(store, SyncPhase::AwaitingFirstFetch).map_err(st)?;
            Ok(((), Effects::status()))
        })
    }

    /// Lets a flagged record try uploading again.
    pub fn retry_flagged(&self, id: String) -> Result<(), HaloError> {
        self.with(|inner, _| {
            store_of(&mut inner.phase)?
                .unflag(parse_id(&id)?)
                .map_err(st)?;
            Ok((
                (),
                Effects {
                    outbox: true,
                    status: true,
                    change: None,
                },
            ))
        })
    }

    /// Two vaults: replace this device's vault with the iCloud one. The
    /// local data is snapshotted first; the vault is then Locked and opens
    /// with the iCloud vault's passphrase or Recovery Key.
    pub fn use_remote_vault(&self) -> Result<(), HaloError> {
        self.with(|inner, data_dir| {
            let store = store_of(&mut inner.phase)?;
            if phase_of(store).map_err(st)?
                != (SyncPhase::Paused {
                    reason: PauseReason::DifferentVault,
                })
            {
                return Err(HaloError::invalid("iCloud doesn't hold a different vault."));
            }
            let (remote, version) = remote_header(store)?
                .ok_or_else(|| HaloError::invalid("iCloud's vault hasn't arrived yet."))?;
            presync_snapshot(store, data_dir)?;
            let json = remote.to_json();
            // One transaction: nothing changes on disk unless all of it does.
            store
                .clear_vault_data(&switch_meta(&json, &version))
                .map_err(st)?;
            let store = match std::mem::replace(&mut inner.phase, Phase::Swapping) {
                Phase::Locked { store, .. } => store,
                Phase::Unlocked { repo, .. } => repo.into_store(),
                other => {
                    inner.phase = other;
                    return Err(HaloError::unexpected("The vault is changing state."));
                }
            };
            inner.phase = Phase::Locked {
                store,
                header: remote,
            };
            let fx = Effects {
                status: true,
                outbox: false,
                change: Some(ChangeSet {
                    structure: true,
                    credentials: true,
                    vault: true,
                    ..ChangeSet::default()
                }),
            };
            Ok(((), fx))
        })
    }

    /// Two vaults: re-encrypts every item on this device into the iCloud
    /// vault, unlocking it with its passphrase (or Recovery Key when
    /// `is_recovery_key`). Slow (key derivation). Returns the iCloud vault's
    /// key so Swift can replace the Keychain item.
    pub fn copy_into_remote_vault(
        &self,
        secret: String,
        is_recovery_key: bool,
    ) -> Result<KeyHandoff, HaloError> {
        let (remote, version) = self.with(|inner, _| {
            if !matches!(inner.phase, Phase::Unlocked { .. }) {
                return Err(HaloError::locked());
            }
            let store = store_of(&mut inner.phase)?;
            if phase_of(store).map_err(st)?
                != (SyncPhase::Paused {
                    reason: PauseReason::DifferentVault,
                })
            {
                return Err(HaloError::invalid("iCloud doesn't hold a different vault."));
            }
            let remote = remote_header(store)?
                .ok_or_else(|| HaloError::invalid("iCloud's vault hasn't arrived yet."))?;
            Ok((remote, Effects::default()))
        })?;
        let mut secret = secret;
        let key = if is_recovery_key {
            let parsed = RecoveryKey::parse(&secret);
            secret.zeroize();
            remote.unlock_with_recovery(&parsed.map_err(HaloError::from_vault)?)
        } else {
            let k = remote.unlock_with_passphrase(&secret);
            secret.zeroize();
            k
        }
        .map_err(HaloError::from_vault)?;
        self.with(move |inner, data_dir| {
            let now = now_ms();
            let Phase::Unlocked { repo, .. } = &mut inner.phase else {
                return Err(HaloError::locked());
            };
            // The slow unlock ran without the lock: nothing may have changed.
            let store = repo.store();
            let unchanged = phase_of(store).map_err(st)?
                == (SyncPhase::Paused {
                    reason: PauseReason::DifferentVault,
                })
                && remote_header(store)?.is_some_and(|(h, v)| h == remote && v == version);
            if !unchanged {
                return Err(HaloError::invalid(
                    "Sync changed while this was running. Try again.",
                ));
            }
            presync_snapshot(store, data_dir)?;
            let json = remote.to_json();
            // Re-encryption and the header switch are one transaction; on
            // failure nothing on disk changed and the old repository stays.
            // The copy is sealed keyed under the remote vault's own CAK.
            let remote_cak = halo_core_vault::derive_cak(&key, remote.vault_id);
            repo.reseal_all_with_cak(
                Some((&key, remote.key_id)),
                Some(remote_cak.clone()),
                now,
                &switch_meta(&json, &version),
            )
            .map_err(HaloError::from_repo)?;
            let Phase::Unlocked {
                repo,
                tree,
                credentials,
                status,
                ..
            } = std::mem::replace(&mut inner.phase, Phase::Swapping)
            else {
                unreachable!()
            };
            let handoff = KeyHandoff {
                bytes: key.as_bytes().to_vec(),
            };
            let store = repo.into_store();
            let mut repo = Repository::new_verified(store, key, remote.key_id).with_cak(remote_cak);
            let (mut tree, mut credentials, mut status) = (tree, credentials, status);
            let loaded = repo
                .drain_inbox(now)
                .map_err(HaloError::from_repo)
                .and_then(|_| reload(&mut repo, &mut tree, &mut credentials, &mut status, now));
            // The copy is committed: the new key must reach the Keychain
            // whatever happens next, so a later failure is only a notice.
            best_effort(repo.store_mut(), loaded);
            inner.phase = Phase::Unlocked {
                repo,
                header: remote,
                tree,
                credentials,
                status,
            };
            let fx = Effects {
                status: true,
                outbox: true,
                change: Some(ChangeSet {
                    structure: true,
                    credentials: true,
                    vault: true,
                    ..ChangeSet::default()
                }),
            };
            Ok((handoff, fx))
        })
    }
}

impl SyncEngine {
    /// [`Self::outgoing`] with the key generation the repository holds, read
    /// under the same lock as the envelope (a rekey between two reads would
    /// label an envelope with a generation it isn't sealed under). `None`
    /// while the vault is locked.
    pub(crate) fn outgoing_keyed(
        &self,
        id: String,
    ) -> Result<(Option<OutgoingRecord>, Option<u32>), HaloError> {
        self.with(|inner, _| {
            let key_id = match &inner.phase {
                Phase::Unlocked { repo, .. } => Some(repo.key_id()),
                _ => None,
            };
            let (record, fx) = outgoing_row(inner, id)?;
            Ok(((record, key_id), fx))
        })
    }
}

/// The record to send for `id` (see [`SyncEngine::outgoing`]).
fn outgoing_row(
    inner: &mut Inner,
    id: String,
) -> Result<(Option<OutgoingRecord>, Effects), HaloError> {
    let header = local_header(&inner.phase).cloned();
    let store = store_of(&mut inner.phase)?;
    let phase = phase_of(store).map_err(st)?;
    if store.meta_get(META_RESTAMP_PENDING).map_err(st)?.is_some() || moved_away(store)? {
        return Ok((None, Effects::default()));
    }
    if id == HEADER_RECORD_ID {
        let ready = matches!(phase, SyncPhase::UploadingHeader | SyncPhase::Active)
            && header_dirty(store).map_err(st)?;
        let record = match header {
            Some(h) if ready => Some(OutgoingRecord {
                id,
                record_type: RTYPE_VAULT_HEADER.to_owned(),
                schema: 1,
                version: store.meta_get(META_HEADER_VERSION).map_err(st)?,
                envelope: h.to_json(),
                deleted: false,
                generation: header_generation(store).map_err(st)?,
            }),
            _ => None,
        };
        return Ok((record, Effects::default()));
    }
    if phase != SyncPhase::Active {
        return Ok((None, Effects::default()));
    }
    let uuid = parse_id(&id)?;
    let entry = store.outbox_entry(uuid).map_err(st)?;
    let record = match (entry, store.get(uuid).map_err(st)?) {
        (Some(e), Some(row))
            if row.schema <= halo_core_model::SCHEMA_VERSION
                && !e.flagged
                && !store.in_inbox(uuid).map_err(st)? =>
        {
            Some(OutgoingRecord {
                id,
                record_type: row.rtype,
                schema: row.schema,
                version: row.version,
                envelope: row.envelope,
                deleted: row.deleted,
                generation: e.generation,
            })
        }
        _ => None,
    };
    Ok((record, Effects::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_are_utc_and_sortable() {
        assert_eq!(stamp(0), "19700101T000000Z");
        assert_eq!(stamp(1_793_534_400_000), "20261101T120000Z");
        assert_eq!(stamp(951_782_400_000), "20000229T000000Z");
    }

    #[test]
    fn phases_round_trip_through_meta() {
        for p in [
            SyncPhase::Off,
            SyncPhase::AwaitingFirstFetch,
            SyncPhase::UploadingHeader,
            SyncPhase::Active,
            SyncPhase::Paused {
                reason: PauseReason::NoAccount,
            },
            SyncPhase::Paused {
                reason: PauseReason::AccountChanged,
            },
            SyncPhase::Paused {
                reason: PauseReason::DifferentVault,
            },
            SyncPhase::Paused {
                reason: PauseReason::HeaderUnverified,
            },
            SyncPhase::Paused {
                reason: PauseReason::ZoneDeleted,
            },
        ] {
            assert_eq!(SyncPhase::decode(p.encode().as_bytes()), p);
        }
    }

    use crate::halo_core::unlocked_test_core;

    fn phase(core: &Arc<HaloCore>) -> SyncPhase {
        phase_of(store_of(&mut core.lock_inner().unwrap().phase).unwrap()).unwrap()
    }

    fn inbox_len(core: &Arc<HaloCore>) -> usize {
        store_of(&mut core.lock_inner().unwrap().phase)
            .unwrap()
            .inbox()
            .unwrap()
            .len()
    }

    fn header_of(core: &Arc<HaloCore>) -> VaultHeader {
        local_header(&core.lock_inner().unwrap().phase)
            .unwrap()
            .clone()
    }

    #[test]
    fn future_edits_remain_queued_but_are_not_sent() {
        let (_dir, core) = unlocked_test_core();
        let sync = core.clone().sync();
        let id = Uuid::new_v4();
        {
            let mut inner = core.lock_inner().unwrap();
            let store = store_of(&mut inner.phase).unwrap();
            set_phase(store, SyncPhase::Active).unwrap();
            store
                .put_local(
                    &halo_core_store::RecordRow {
                        id,
                        rtype: halo_core_store::RTYPE_NODE.into(),
                        schema: halo_core_model::SCHEMA_VERSION + 1,
                        envelope: vec![8],
                        deleted: false,
                        version: None,
                    },
                    1,
                )
                .unwrap();
        }
        assert!(!sync
            .pending_changes(50)
            .unwrap()
            .iter()
            .any(|item| item.id == id.to_string()));
        assert!(sync.outgoing(id.to_string()).unwrap().is_none());
        assert!(store_of(&mut core.lock_inner().unwrap().phase)
            .unwrap()
            .outbox_entry(id)
            .unwrap()
            .is_some());
    }

    #[test]
    fn registration_pages_past_5000_suppressed_rows() {
        let (_dir, core) = unlocked_test_core();
        let sync = core.clone().sync();
        let mut suppressed = Vec::new();
        let last = {
            let mut inner = core.lock_inner().unwrap();
            let store = store_of(&mut inner.phase).unwrap();
            set_phase(store, SyncPhase::Active).unwrap();
            for n in 0..5001 {
                let id = Uuid::from_u128(n + 1);
                store
                    .put_local(
                        &halo_core_store::RecordRow {
                            id,
                            rtype: halo_core_store::RTYPE_NODE.into(),
                            schema: 1,
                            envelope: vec![],
                            deleted: false,
                            version: None,
                        },
                        n as i64,
                    )
                    .unwrap();
                if n < 5000 {
                    suppressed.push(id.to_string());
                }
            }
            Uuid::from_u128(5001).to_string()
        };
        let pending = sync
            .pending_changes_excluding(5000, suppressed.clone())
            .unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, last);
        // A new edit clears suppression; ordinary enumeration still sees old rows.
        assert_eq!(sync.pending_changes(5000).unwrap().len(), 5000);
        sync.push_succeeded(suppressed[0].clone(), vec![1], 1)
            .unwrap();
        assert!(sync
            .pending_changes_excluding(5000, suppressed)
            .unwrap()
            .iter()
            .any(|p| p.id == last));
    }

    #[test]
    fn malformed_delete_ids_do_not_skip_cache_reload() {
        let (_dir, core) = unlocked_test_core();
        let sync = core.clone().sync();
        let id = core
            .create_folder(None, "F".into(), crate::Position::End)
            .unwrap();
        {
            let mut inner = core.lock_inner().unwrap();
            set_phase(store_of(&mut inner.phase).unwrap(), SyncPhase::Active).unwrap();
        }
        let report = sync
            .remote_deleted(vec![id.clone(), "malformed".into()])
            .unwrap();
        assert!(report.changed);
        let inner = core.lock_inner().unwrap();
        if let Phase::Unlocked { tree, .. } = &inner.phase {
            assert!(tree.get(parse_id(&id).unwrap()).is_none());
        } else {
            panic!("expected unlocked vault");
        }
    }

    #[test]
    fn verified_header_recovers_only_header_unverified() {
        let (_dir, core) = unlocked_test_core();
        let sync = core.clone().sync();
        let header = header_of(&core);
        for reason in [
            PauseReason::HeaderUnverified,
            PauseReason::ZoneDeleted,
            PauseReason::DifferentVault,
        ] {
            {
                let mut inner = core.lock_inner().unwrap();
                set_phase(
                    store_of(&mut inner.phase).unwrap(),
                    SyncPhase::Paused { reason },
                )
                .unwrap();
                store_of(&mut inner.phase)
                    .unwrap()
                    .meta_remove(META_HEADER_VERSION)
                    .unwrap();
            }
            sync.apply_remote(vec![RemoteRecord {
                id: HEADER_RECORD_ID.into(),
                record_type: RTYPE_VAULT_HEADER.into(),
                schema: 1,
                version: vec![1],
                envelope: header.to_json(),
            }])
            .unwrap();
            assert_eq!(
                phase(&core),
                if reason == PauseReason::HeaderUnverified {
                    SyncPhase::Active
                } else {
                    SyncPhase::Paused { reason }
                }
            );
        }
    }

    #[test]
    fn unlock_verifies_stashed_header_and_resumes_draining() {
        let (_dir, core) = unlocked_test_core();
        let sync = core.clone().sync();
        sync.enable("acct".into()).unwrap();
        let header = header_of(&core);
        core.lock();
        {
            let mut inner = core.lock_inner().unwrap();
            set_phase(
                store_of(&mut inner.phase).unwrap(),
                SyncPhase::Paused {
                    reason: PauseReason::HeaderUnverified,
                },
            )
            .unwrap();
        }
        sync.apply_remote(vec![RemoteRecord {
            id: HEADER_RECORD_ID.into(),
            record_type: RTYPE_VAULT_HEADER.into(),
            schema: 1,
            version: vec![1],
            envelope: header.to_json(),
        }])
        .unwrap();
        assert_eq!(
            phase(&core),
            SyncPhase::Paused {
                reason: PauseReason::HeaderUnverified
            }
        );
        core.unlock_with_passphrase("pw".into()).unwrap();
        assert_eq!(phase(&core), SyncPhase::Active);
        assert_eq!(inbox_len(&core), 0);
    }

    #[test]
    fn signing_out_keeps_a_safety_pause() {
        let (_dir, core) = unlocked_test_core();
        let sync = core.clone().sync();
        sync.enable("acct".into()).unwrap();
        sync.zone_deleted().unwrap();
        let zone = SyncPhase::Paused {
            reason: PauseReason::ZoneDeleted,
        };
        assert_eq!(sync.account_changed(None).unwrap(), AccountCheck::SignedOut);
        assert_eq!(phase(&core), zone);
        assert_eq!(
            sync.account_changed(Some("other".into())).unwrap(),
            AccountCheck::Different
        );
        assert_eq!(phase(&core), zone);
        assert_eq!(
            sync.account_changed(Some("acct".into())).unwrap(),
            AccountCheck::Same
        );
        assert_eq!(phase(&core), zone);
    }

    #[test]
    fn a_stashed_same_vault_header_is_not_a_different_vault() {
        let (_dir, core) = unlocked_test_core();
        let old = header_of(&core);
        core.change_passphrase("pw".into(), "pw2".into()).unwrap();
        core.lock();
        let sync = core.clone().sync();
        sync.enable("acct".into()).unwrap();
        sync.apply_remote(vec![RemoteRecord {
            id: HEADER_RECORD_ID.into(),
            record_type: RTYPE_VAULT_HEADER.into(),
            schema: 1,
            version: b"v1".to_vec(),
            envelope: old.to_json(),
        }])
        .unwrap();
        assert_eq!(sync.initial_fetch_done().unwrap(), FetchOutcome::Active);
        assert_eq!(phase(&core), SyncPhase::Active);
    }

    #[test]
    fn records_wait_until_the_header_is_confirmed() {
        let (_dir, core) = unlocked_test_core();
        let sync = core.clone().sync();
        sync.enable("acct".into()).unwrap();
        let report = sync
            .apply_remote(vec![RemoteRecord {
                id: Uuid::new_v4().to_string(),
                record_type: "node".into(),
                schema: 2,
                version: b"v".to_vec(),
                envelope: vec![1, 2, 3],
            }])
            .unwrap();
        assert!(!report.changed);
        assert_eq!(phase(&core), SyncPhase::AwaitingFirstFetch);
        assert_eq!(inbox_len(&core), 1);
    }

    #[test]
    fn a_header_edit_during_its_upload_stays_dirty() {
        let (_dir, core) = unlocked_test_core();
        let sync = core.clone().sync();
        sync.enable("acct".into()).unwrap();
        assert_eq!(sync.initial_fetch_done().unwrap(), FetchOutcome::Uploading);
        let out = sync.outgoing(HEADER_RECORD_ID.into()).unwrap().unwrap();
        core.change_passphrase("pw".into(), "pw2".into()).unwrap();
        assert!(sync
            .push_succeeded(HEADER_RECORD_ID.into(), b"v".to_vec(), out.generation)
            .unwrap());
        let pending = sync.pending_changes(10).unwrap();
        assert!(pending.iter().any(|p| p.id == HEADER_RECORD_ID));
    }

    /// Sends everything pending as if the server accepted it.
    fn flush(sync: &SyncEngine) {
        for _ in 0..5 {
            for p in sync.pending_changes(1000).unwrap() {
                if let Some(out) = sync.outgoing(p.id.clone()).unwrap() {
                    sync.push_succeeded(p.id, b"v".to_vec(), out.generation)
                        .unwrap();
                }
            }
        }
    }

    /// Turns sync on into an empty zone and uploads everything: `Active`.
    fn activate(core: &Arc<HaloCore>) -> Arc<SyncEngine> {
        let sync = core.clone().sync();
        sync.enable("acct".into()).unwrap();
        assert_eq!(sync.initial_fetch_done().unwrap(), FetchOutcome::Uploading);
        flush(&sync);
        assert_eq!(phase(core), SyncPhase::Active);
        sync
    }

    fn folder(core: &Arc<HaloCore>) -> String {
        core.create_folder(None, "F".into(), crate::Position::End)
            .unwrap()
    }

    fn has_row(core: &Arc<HaloCore>, id: &str) -> bool {
        store_of(&mut core.lock_inner().unwrap().phase)
            .unwrap()
            .get(Uuid::parse_str(id).unwrap())
            .unwrap()
            .is_some()
    }

    #[test]
    fn locked_remote_deletes_report_only_actual_changes() {
        let (_dir, core) = unlocked_test_core();
        let sync = activate(&core);
        let id = folder(&core);
        flush(&sync);
        core.lock();

        let ids = vec![id.clone(), Uuid::new_v4().to_string()];
        assert!(sync.remote_deleted(ids.clone()).unwrap().changed);
        assert!(!has_row(&core, &id));
        assert!(!sync.remote_deleted(ids).unwrap().changed);
        assert_eq!(inbox_len(&core), 0);
    }

    #[test]
    fn stale_icloud_account_checks_cannot_pause_server_pushes() {
        let (_dir, core) = unlocked_test_core();
        let sync = activate(&core);
        sync.enable_server("example").unwrap();
        let id = folder(&core);

        // A restore finishing on the old iCloud controller can still report its account.
        for account in [Some("acct".into()), None] {
            let check = sync.account_changed(account).unwrap();
            assert_eq!(phase(&core), SyncPhase::Active);
            assert_eq!(check, AccountCheck::Disabled);
            assert!(sync
                .pending_changes(100)
                .unwrap()
                .iter()
                .any(|row| row.id == id));
        }
    }

    #[test]
    fn another_account_accepts_nothing_from_the_server() {
        let (_dir, core) = unlocked_test_core();
        let sync = activate(&core);
        let id = folder(&core);
        flush(&sync);
        assert_eq!(
            sync.account_changed(Some("other".into())).unwrap(),
            AccountCheck::Different
        );
        let report = sync
            .apply_remote(vec![RemoteRecord {
                id: Uuid::new_v4().to_string(),
                record_type: "node".into(),
                schema: 2,
                version: b"v".to_vec(),
                envelope: vec![1, 2, 3],
            }])
            .unwrap();
        assert!(!report.changed);
        sync.remote_deleted(vec![id.clone()]).unwrap();
        assert_eq!(inbox_len(&core), 0);
        assert!(has_row(&core, &id));
        assert_eq!(
            phase(&core),
            SyncPhase::Paused {
                reason: PauseReason::AccountChanged
            }
        );
    }

    #[test]
    fn a_deletion_elsewhere_keeps_an_unpushed_edit_in_quarantine() {
        let (_dir, core) = unlocked_test_core();
        let sync = activate(&core);
        let id = folder(&core);
        sync.remote_deleted(vec![id.clone()]).unwrap();
        assert!(!has_row(&core, &id));
        let quarantined = store_of(&mut core.lock_inner().unwrap().phase)
            .unwrap()
            .quarantined()
            .unwrap();
        assert_eq!(quarantined.len(), 1);
        assert_eq!(quarantined[0].id.to_string(), id);
    }

    #[test]
    fn a_deletion_before_the_zone_is_confirmed_waits_for_it() {
        let (_dir, core) = unlocked_test_core();
        let sync = activate(&core);
        let id = folder(&core);
        flush(&sync);
        sync.account_changed(None).unwrap();
        assert_eq!(
            sync.account_changed(Some("acct".into())).unwrap(),
            AccountCheck::Same
        );
        assert_eq!(phase(&core), SyncPhase::AwaitingFirstFetch);
        sync.remote_deleted(vec![id.clone()]).unwrap();
        assert!(has_row(&core, &id), "held, not applied yet");
        assert_eq!(inbox_len(&core), 1);
        assert_eq!(sync.initial_fetch_done().unwrap(), FetchOutcome::Active);
        assert!(!has_row(&core, &id), "applied once the zone is confirmed");
        assert_eq!(inbox_len(&core), 0);
        assert!(core
            .read(|tree, _| Ok(tree.get(Uuid::parse_str(&id).unwrap()).is_none()))
            .unwrap());
    }

    #[test]
    fn resuming_after_a_sign_out_uploads_nothing_again() {
        let (_dir, core) = unlocked_test_core();
        let sync = activate(&core);
        folder(&core);
        flush(&sync);
        assert!(sync.pending_changes(1000).unwrap().is_empty());
        sync.account_changed(None).unwrap();
        assert_eq!(
            sync.account_changed(Some("acct".into())).unwrap(),
            AccountCheck::Same
        );
        assert_eq!(sync.initial_fetch_done().unwrap(), FetchOutcome::Active);
        assert!(sync.pending_changes(1000).unwrap().is_empty());
    }

    #[test]
    fn a_failed_cleanup_on_unlock_becomes_a_notice() {
        let (_dir, core) = unlocked_test_core();
        let mut inner = core.lock_inner().unwrap();
        let store = store_of(&mut inner.phase).unwrap();
        best_effort(store, Ok(()));
        assert_eq!(store.meta_get(META_NOTICE).unwrap(), None);
        best_effort(store, Err(HaloError::invalid("The disk is full.")));
        assert_eq!(
            store.meta_get(META_NOTICE).unwrap().as_deref(),
            Some(&b"Some iCloud changes couldn't be merged yet: The disk is full."[..])
        );
    }
}

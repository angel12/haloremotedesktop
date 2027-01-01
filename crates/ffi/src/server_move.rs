//! Moving the iCloud vault to a server (spec 2026-11-08 §5.4).
//!
//! On the moving device:
//! 1. [`ServerAccount::move_vault_to_server`] creates the vault on the server
//!    with the **same vault id**, the same VK and a new random CAK (key 2),
//!    with a signed genesis committing to both (a 409 for a vault this user
//!    already owns means an earlier move was interrupted: it resumes), uploads
//!    every record in batches of 200 (progress is saved, so a new call
//!    resumes), then sets `moved_to` in the vault settings, which the iCloud
//!    driver pushes like any edit. Credentials are uploaded **re-framed under
//!    the new CAK** (their CKs are kept); the local copy keeps its derived-CAK
//!    frames, which iCloud peers can still read, until the vault switches to
//!    the server (step 2) or is next unlocked as a server vault.
//! 2. Once that push went out, [`ServerAccount::finish_move_to_server`]
//!    switches the engine to the server and the registry entry to
//!    `VaultKind::Server` in place (same id, folder, tabs and selection); an
//!    unlocked vault takes the new keys and re-frames its credentials (a
//!    locked one does at its next unlock; this needs the key pair). The
//!    iCloud data stays as a backup until "Delete iCloud Copy" (Swift and
//!    CloudKit; [`HaloCore::has_icloud_copy`] says whether to offer it).
//!
//! On another device the iCloud engine merges the settings, sees `moved_to`
//! and stops syncing with iCloud (`SyncEngine::moved_to`). Signing in and
//! [`ServerAccount::convert_moved_vault`] converts its entry in place; its
//! unsent edits are pushed to the server and merge as usual.

use std::sync::{Arc, Mutex};

use halo_core_store::RecordRow;
use halo_core_store::VaultKeys;
use halo_core_vault::{derive_cak, open_vault_key, VaultKey, CAK_DERIVED_KEY_ID};
use halo_server_api::{Blob, ErrorCode, PushRequest, PushResult, RecordIn, MAX_BATCH_RECORDS};
use halo_sync_http::{ClientError, ServerUrl};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{ErrorKind, HaloError};
use crate::halo_core::{ChangeSet, HaloCore, Phase};
use crate::registry::{VaultEntry, VaultKind};
#[cfg(test)]
use crate::server_account::placeholder_key_pair;
use crate::server_account::{from_client, ServerAccount};
use crate::server_trust::{new_server_vault, FIRST_KEY_ID};
use crate::sync::{META_MOVED_TO, META_SERVER_MOVE};

/// Set on the device that moved the vault, until "Delete iCloud Copy".
pub(crate) const META_ICLOUD_COPY: &str = "server_icloud_copy";
/// Envelopes per upload request stay well under the server's 16 MiB.
const MAX_BATCH_BYTES: usize = 8 * 1024 * 1024;

/// One verified fetch, consumable once by the same account and vault.
#[derive(uniffi::Object)]
pub struct MovedVaultConversion(Mutex<Option<Conversion>>);

struct Conversion {
    store_generation: u64,
    entry_id: String,
    core: Arc<HaloCore>,
    account: crate::server_account::RecoverySession,
    recipient: halo_core_vault::UserPublicKeys,
    started: Option<crate::halo_core::LockedHeader>,
    fetched: crate::server_trust::Fetched,
}

/// Saved in `server_move` while a move runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct MoveProgress {
    pub(crate) url: String,
    pub(crate) account_id: String,
    /// Records are uploaded in id order; everything up to this id is on the server.
    pub(crate) last_id: Option<String>,
    /// Every record is up and `moved_to` is set: only `finish` remains.
    pub(crate) uploaded: bool,
}

/// What `move_vault_to_server` did.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ServerMoveProgress {
    /// Records uploaded by this call.
    pub uploaded: u32,
    /// Records the vault holds.
    pub total: u32,
    /// True when this call resumed an interrupted move.
    pub resumed: bool,
}

fn st(e: halo_core_store::StoreError) -> HaloError {
    HaloError::from_store(e)
}

impl HaloCore {
    pub(crate) fn meta(&self, key: &str) -> Result<Option<Vec<u8>>, HaloError> {
        self.with_vault_store(|store| store.meta_get(key).map_err(st))
            .map(Option::flatten)
    }

    pub(crate) fn set_meta(&self, key: &str, value: Option<&[u8]>) -> Result<(), HaloError> {
        let mut inner = self.lock_inner()?;
        let store = match &mut inner.phase {
            Phase::Locked { store, .. } => store,
            Phase::Unlocked { repo, .. } => repo.store_mut(),
            _ => return Err(HaloError::invalid("No vault exists yet.")),
        };
        match value {
            Some(v) => store.meta_set(key, v),
            None => store.meta_remove(key),
        }
        .map_err(st)
    }

    fn move_progress(&self) -> Result<Option<MoveProgress>, HaloError> {
        Ok(self
            .meta(META_SERVER_MOVE)?
            .and_then(|b| serde_json::from_slice(&b).ok()))
    }

    pub(crate) fn save_move_progress(&self, progress: &MoveProgress) -> Result<(), HaloError> {
        let bytes = serde_json::to_vec(progress)
            .map_err(|_| HaloError::unexpected("Couldn't save the move's progress."))?;
        self.set_meta(META_SERVER_MOVE, Some(&bytes))
    }

    /// Sets `moved_to` in the vault settings (an edit that syncs to iCloud).
    pub(crate) fn set_moved_to(&self, url: &str) -> Result<(), HaloError> {
        let url = url.to_owned();
        self.write(move |repo, _, _, now| {
            // iCloud can deliver newer records while the upload is running.
            check_move_schema(repo.store())?;
            let mut settings = repo
                .load_vault_settings()
                .map_err(HaloError::from_repo)?
                .unwrap_or(halo_core_model::VaultSettings {
                    name: "Halo".into(),
                    moved_to: None,
                });
            settings.moved_to = Some(url);
            repo.save_vault_settings(&settings, now)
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

    /// `moved_to` from the unlocked vault's settings.
    #[cfg(test)]
    pub(crate) fn settings_moved_to(&self) -> Result<Option<String>, HaloError> {
        self.with_unlocked(|repo, _, _, _| {
            Ok(repo
                .load_vault_settings()
                .map_err(HaloError::from_repo)?
                .and_then(|s| s.moved_to))
        })
    }

    /// The vault settings (and so `moved_to`) reached iCloud: nothing of
    /// them waits to upload and the record carries an iCloud version.
    fn icloud_has_settings(&self) -> Result<bool, HaloError> {
        let id = halo_core_store::VAULT_SETTINGS_RECORD_ID;
        Ok(self
            .with_vault_store(|store| {
                Ok(store.outbox_entry(id).map_err(st)?.is_none()
                    && store
                        .get(id)
                        .map_err(st)?
                        .is_some_and(|r| r.version.is_some()))
            })?
            .unwrap_or(false))
    }

    /// Proves `key` is this vault's (locked or unlocked).
    pub(crate) fn verify_vault_key(&self, key: &VaultKey) -> Result<(), HaloError> {
        match &self.lock_inner()?.phase {
            Phase::Locked { header, .. } | Phase::Unlocked { header, .. } => {
                header.verify_key(key).map_err(HaloError::from_vault)
            }
            _ => Err(HaloError::invalid("No vault exists yet.")),
        }
    }
}

#[uniffi::export]
impl HaloCore {
    /// Check before uploading and when resuming a move from another app version.
    pub fn check_move_schema(&self) -> Result<(), HaloError> {
        self.with_vault_store(check_move_schema)?;
        Ok(())
    }

    /// True on the device that moved this vault to a server, until
    /// `forget_icloud_copy`: offer "Delete iCloud Copy…".
    pub fn has_icloud_copy(&self) -> Result<bool, HaloError> {
        Ok(self.meta(META_ICLOUD_COPY)?.is_some())
    }

    /// Call after Swift deleted the CloudKit zone (or the user declined for good).
    pub fn forget_icloud_copy(&self) -> Result<(), HaloError> {
        self.set_meta(META_ICLOUD_COPY, None)
    }
}

fn check_move_schema(store: &halo_core_store::Store) -> Result<(), HaloError> {
    if store.has_future_records().map_err(st)? {
        return Err(HaloError::invalid(
            "Update Halo before moving this vault. It contains changes from a newer version.",
        ));
    }
    Ok(())
}

// Conflicts are retries of an interrupted batch. Refusals must never
// advance the durable checkpoint, even with the right record IDs.
fn upload_accepted<'a>(
    ids: impl ExactSizeIterator<Item = &'a str>,
    results: &[PushResult],
) -> bool {
    halo_sync_http::validate_push_results(ids, results).is_ok()
        && results
            .iter()
            .all(|r| matches!(r, PushResult::Ok { .. } | PushResult::Conflict { .. }))
}

fn record_in(row: &RecordRow) -> RecordIn {
    RecordIn {
        id: row.id.to_string(),
        rtype: row.rtype.clone(),
        schema: row.schema,
        base_seq: 0,
        envelope: Blob(row.envelope.clone()),
        deleted: false,
        key_id: FIRST_KEY_ID,
    }
}

impl ServerAccount {
    fn check_move_destination(&self, core: &HaloCore) -> Result<(), HaloError> {
        let moved = core
            .meta(META_MOVED_TO)?
            .map(|b| String::from_utf8_lossy(&b).into_owned());
        let same_server = moved
            .as_deref()
            .and_then(|m| ServerUrl::parse(m).ok())
            .is_some_and(|m| m == *self.url());
        if !same_server {
            return Err(HaloError::invalid(&format!(
                "This vault didn't move to {}.",
                self.host()
            )));
        }
        Ok(())
    }

    fn icloud_core(&self, entry_id: &str) -> Result<(VaultEntry, Arc<HaloCore>), HaloError> {
        let registry = self.registry()?;
        let entry = registry.entry(entry_id)?;
        if entry.kind != VaultKind::Icloud {
            return Err(HaloError::invalid(
                "Only the iCloud vault can move to a server.",
            ));
        }
        let core = registry.core(entry.id.clone())?;
        core.check_move_schema()?;
        Ok((entry, core))
    }

    /// Creates the vault on the server (a genesis committing to `vk` and a new
    /// random CAK), or finds it there from an earlier attempt (`vault_exists`:
    /// resume, once its grant is shown to open to this vault's key). Returns
    /// true when resuming.
    fn create_or_resume(
        &self,
        vault: Uuid,
        vk: &VaultKey,
        me: &halo_core_vault::UserKeyPair,
    ) -> Result<bool, HaloError> {
        let new = new_server_vault(me, self.user_id(), vault, vk, &VaultKey::generate())?;
        let created = self.call_raw(|api, access| {
            let request = new.request.clone();
            async move { api.create_vault(&access, &request).await }
        })?;
        let error = match created {
            Ok(_) => return Ok(false),
            Err(ClientError::Api { error, .. }) => error,
            Err(e) => return Err(from_client(e, &self.host())),
        };
        match error.code {
            ErrorCode::VaultExists => {
                let existing = match error.vault {
                    Some(summary) => summary.grant.wrapped_vk.into_bytes(),
                    None => {
                        let list =
                            self.call(|api, access| async move { api.vaults(&access).await })?;
                        list.vaults
                            .into_iter()
                            .find(|v| v.id == vault)
                            .map(|v| v.grant.wrapped_vk.into_bytes())
                            .ok_or_else(HaloError::not_found)?
                    }
                };
                let same = open_vault_key(me, vault, self.user_id(), &existing)
                    .is_ok_and(|k| k.as_bytes() == vk.as_bytes());
                if same {
                    Ok(true)
                } else {
                    Err(HaloError::invalid(
                        "Your vault on this server with this id uses a different key. Delete it on the server first.",
                    ))
                }
            }
            ErrorCode::VaultIdUnavailable => Err(HaloError::invalid(
                "Another account on this server already has a vault with this id.",
            )),
            _ => Err(from_client(
                ClientError::Api {
                    status: error.code.http_status(),
                    error,
                },
                &self.host(),
            )),
        }
    }

    /// Uploads the vault's records, credentials re-framed under `keys`' CAK
    /// (in memory: the local rows are left as they are, see the module docs).
    fn upload(
        &self,
        core: &HaloCore,
        vault: Uuid,
        keys: &VaultKeys,
        progress: &mut MoveProgress,
    ) -> Result<(u32, u32), HaloError> {
        let (mut rows, reframed) = core.with_unlocked(|repo, _, _, _| {
            check_move_schema(repo.store())?;
            let rows = repo.store().all_records().map_err(st)?;
            let reframed = match &keys.cak {
                Some((id, cak)) if *id != CAK_DERIVED_KEY_ID => repo
                    .reframed_credentials(
                        (CAK_DERIVED_KEY_ID, &derive_cak(repo.key(), vault)),
                        (*id, cak),
                    )
                    .map_err(HaloError::from_repo)?,
                _ => Vec::new(),
            };
            Ok((rows, reframed))
        })?;
        let mut by_id: std::collections::HashMap<Uuid, RecordRow> =
            reframed.into_iter().map(|r| (r.id, r)).collect();
        for row in &mut rows {
            if let Some(new) = by_id.remove(&row.id) {
                *row = new;
            }
        }
        rows.retain(|r| !r.deleted);
        rows.sort_by_key(|r| r.id.to_string());
        let total = rows.len() as u32;
        let mut uploaded = 0;
        let pending: Vec<&RecordRow> = rows
            .iter()
            .filter(|r| {
                progress
                    .last_id
                    .as_deref()
                    .is_none_or(|last| r.id.to_string().as_str() > last)
            })
            .collect();
        let mut rest = pending.as_slice();
        while !rest.is_empty() {
            let mut take = 0;
            let mut bytes = 0;
            while take < rest.len() && take < MAX_BATCH_RECORDS {
                let size = rest[take].envelope.len();
                if take > 0 && bytes + size > MAX_BATCH_BYTES {
                    break;
                }
                bytes += size;
                take += 1;
            }
            let (batch, next) = rest.split_at(take);
            let request = PushRequest {
                records: batch.iter().map(|r| record_in(r)).collect(),
            };
            // `conflict` results are records an interrupted attempt already
            // sent: the first sync after the switch merges them.
            let reply = self.call(|api, access| {
                let request = request.clone();
                async move { api.push(&access, vault, &request).await }
            })?;
            if !upload_accepted(
                request.records.iter().map(|r| r.id.as_str()),
                &reply.results,
            ) {
                return Err(HaloError::unexpected(
                    "The server didn't accept the full upload. The vault hasn't switched. Try again.",
                ));
            }
            uploaded += batch.len() as u32;
            progress.last_id = batch.last().map(|r| r.id.to_string());
            core.save_move_progress(progress)?;
            rest = next;
        }
        Ok((uploaded, total))
    }
}

/// The steps of `finish_move_to_server`, in order. Each leaves a state the
/// next launch can repair ([`repair_move`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum FinishStep {
    /// Remember that an iCloud copy exists (for Delete iCloud Copy).
    MarkCopy,
    /// The engine syncs with the server from now on.
    EnableServer,
    /// The registry entry becomes `Server`.
    SwitchEntry,
    /// The move's progress record is gone.
    ClearProgress,
    /// The vault syncs.
    Attach,
}

impl ServerAccount {
    /// Runs `finish_move_to_server` up to and including `last` (tests stop
    /// part way to stand for a crash).
    pub(crate) fn finish_steps(
        &self,
        entry_id: &str,
        last: FinishStep,
    ) -> Result<VaultEntry, HaloError> {
        let (entry, core) = self.icloud_core(entry_id)?;
        let progress = core
            .move_progress()?
            .filter(|p| p.uploaded && p.account_id == self.account_id())
            .ok_or_else(|| HaloError::invalid("Move the vault to the server first."))?;
        if !core.icloud_has_settings()? {
            return Err(HaloError::new(
                ErrorKind::Invalid,
                "Waiting for iCloud to receive the move. Try again once iCloud has synced.",
                true,
            ));
        }
        let registry = self.registry()?;
        let _change = registry.begin_account_change(&progress.account_id)?;
        // A locked vault can finish locally before the account has resumed.
        let session = self.recovery_session().ok();
        if session.is_none() {
            registry
                .clone()
                .server_account(progress.account_id.clone())?;
        }
        // An unlocked vault takes the server keys now, so nothing it sends
        // is framed under the derived CAK; a locked one does so at its unlock.
        if core.state() == crate::VaultState::Unlocked {
            let me = self.keys_copy()?;
            let verified = core.verified_from_cache(&me, &self.pins()?)?;
            core.adopt_server_keys(verified.keys)?;
        }
        core.set_meta(META_ICLOUD_COPY, Some(b"1"))?;
        if last == FinishStep::MarkCopy {
            return Ok(entry);
        }
        core.clone().sync().enable_server(&self.sync_label())?;
        if last == FinishStep::EnableServer {
            return Ok(entry);
        }
        let switched = registry.switch_to_server(&entry.id, &progress.url, &progress.account_id)?;
        // Sign-out could have swept this account before the entry switched.
        if session.is_none_or(|s| s.session.signed_in_guard().is_err()) {
            core.lock();
        }
        if last == FinishStep::SwitchEntry {
            return Ok(switched);
        }
        core.set_meta(META_SERVER_MOVE, None)?;
        if last == FinishStep::ClearProgress {
            return Ok(switched);
        }
        self.attach(&entry.id, &core)?;
        Ok(switched)
    }
}

/// Finishes or tidies moves to this account's server that a crash left
/// half done; runs when the account starts syncing (sign-in, `resume`).
/// - An iCloud entry whose engine already syncs with the server (crash after
///   `EnableServer`) becomes a `Server` entry.
/// - A `Server` entry of this account whose engine isn't in server mode is
///   switched to it.
/// - A leftover progress record on a `Server` entry is removed.
pub(crate) fn repair_move(
    registry: &crate::VaultRegistry,
    entry: &VaultEntry,
    account_id: &str,
    label: &str,
) -> Result<(), HaloError> {
    let Ok(core) = registry.core(entry.id.clone()) else {
        return Ok(());
    };
    if core.header_vault_id().is_none() {
        return Ok(());
    }
    let progress = core.move_progress().ok().flatten();
    let server_mode = core.clone().sync().is_server_mode()?;
    match &entry.kind {
        VaultKind::Icloud => {
            if let Some(p) = progress.filter(|p| p.account_id == account_id && server_mode) {
                registry.switch_to_server(&entry.id, &p.url, &p.account_id)?;
                core.set_meta(META_ICLOUD_COPY, Some(b"1"))?;
                core.set_meta(META_SERVER_MOVE, None)?;
            }
        }
        VaultKind::Server { account_id: a, .. } if a == account_id => {
            if !server_mode {
                core.clone().sync().enable_server(label)?;
            }
            if progress.is_some() {
                core.set_meta(META_SERVER_MOVE, None)?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[uniffi::export]
impl ServerAccount {
    /// Move to Server, steps 1–3: create the vault on this server under the
    /// same id and key, upload every record (resumable: call again after an
    /// interruption), then set `moved_to`, which the iCloud driver pushes.
    /// Needs the vault and the key pair unlocked. Then, once the iCloud
    /// driver has sent the settings change, call `finish_move_to_server`.
    pub fn move_vault_to_server(&self, entry_id: String) -> Result<ServerMoveProgress, HaloError> {
        let (_, core) = self.icloud_core(&entry_id)?;
        let vault = core
            .header_vault_id()
            .ok_or_else(|| HaloError::invalid("No vault exists yet."))?;
        let url = self.url().to_string();
        let account_id = self.account_id();
        let previous = core
            .move_progress()?
            .filter(|p| p.url == url && p.account_id == account_id);
        let mut progress = previous.clone().unwrap_or(MoveProgress {
            url: url.clone(),
            account_id,
            ..MoveProgress::default()
        });
        let vk = core.vault_key()?;
        if core.server_key_id() != Some(FIRST_KEY_ID) {
            return Err(HaloError::invalid(
                "This vault's key was changed and can't move to a server.",
            ));
        }
        let me = self.keys_copy()?;
        let resumed = self.create_or_resume(vault, &vk, &me)?;
        drop(vk);
        if !resumed {
            // A fresh vault on the server: whatever an old attempt recorded is moot.
            progress.last_id = None;
            progress.uploaded = false;
        }
        core.save_move_progress(&progress)?;
        // What the server now holds, verified and cached (pins included).
        let fetched = self.fetch_trust(vault, &core.stored_trust()?, Some(&core), &me)?;
        core.save_trust_cache(&fetched.cache, self.user_id())?;
        let (uploaded, total) = self.upload(&core, vault, &fetched.verified.keys, &mut progress)?;
        core.set_moved_to(&url)?;
        progress.uploaded = true;
        core.save_move_progress(&progress)?;
        Ok(ServerMoveProgress {
            uploaded,
            total,
            resumed: resumed || previous.is_some(),
        })
    }

    /// Move to Server, step 4: switches the vault's sync to this server and
    /// its registry entry to `Server` in place. Swift stops the CloudKit
    /// driver for it first. Refused until `move_vault_to_server` completed,
    /// and while the settings change carrying `moved_to` hasn't reached
    /// iCloud yet (`Invalid`, retryable: other devices would never learn of
    /// the move). Every step can be repaired after a crash: the next sign-in
    /// or launch (`resume`) finishes a half-done switch, and `pending_moves`
    /// lists moves waiting for this call.
    pub fn finish_move_to_server(&self, entry_id: String) -> Result<VaultEntry, HaloError> {
        self.finish_steps(&entry_id, FinishStep::Attach)
    }

    /// iCloud vaults whose move to this server uploaded everything and now
    /// waits for `finish_move_to_server` (e.g. after a relaunch).
    pub fn pending_moves(&self) -> Vec<String> {
        let Ok(registry) = self.registry() else {
            return Vec::new();
        };
        let account = self.account_id();
        registry
            .vaults()
            .into_iter()
            .filter(|e| e.kind == VaultKind::Icloud)
            .filter(|e| {
                registry.core(e.id.clone()).is_ok_and(|core| {
                    core.move_progress()
                        .ok()
                        .flatten()
                        .is_some_and(|p| p.uploaded && p.account_id == account)
                })
            })
            .map(|e| e.id)
            .collect()
    }

    /// On another device: converts an iCloud vault whose settings say it
    /// moved to this server (`SyncEngine.moved_to`) into a server vault in
    /// place. Needs the key pair unlocked; unlocks the vault if it was locked.
    /// Local edits not yet sent are pushed to the server and merge as usual.
    pub fn convert_moved_vault(&self, entry_id: String) -> Result<VaultEntry, HaloError> {
        self.commit_moved_vault(self.prepare_moved_vault(entry_id)?)
    }

    /// Fetch and verify the grant before Swift pauses iCloud or queues an account change.
    pub fn prepare_moved_vault(
        &self,
        entry_id: String,
    ) -> Result<Arc<MovedVaultConversion>, HaloError> {
        let (_, core) = self.icloud_core(&entry_id)?;
        let store_generation = *core.begin_store_change()?;
        self.check_move_destination(&core)?;
        let vault = core
            .header_vault_id()
            .ok_or_else(|| HaloError::invalid("No vault exists yet."))?;
        // A lock during the fetch must leave the converted vault locked.
        let account = self.recovery_session()?;
        let started = (core.state() == crate::VaultState::Locked)
            .then(|| {
                let mut header = core.locked_header()?;
                header.session = Some(account.session.clone());
                Ok::<_, HaloError>(header)
            })
            .transpose()?;
        let me = self.keys_copy()?;
        // The vault's member list and grant, verified; the key must be this
        // vault's (its own header's check).
        let fetched = self.fetch_trust(vault, &core.stored_trust()?, Some(&core), &me)?;
        Ok(Arc::new(MovedVaultConversion(Mutex::new(Some(
            Conversion {
                store_generation,
                entry_id,
                core,
                account,
                recipient: me.public(),
                started,
                fetched,
            },
        )))))
    }

    /// Switch locally after rechecking the identities captured before the network calls.
    pub fn commit_moved_vault(
        &self,
        prepared: Arc<MovedVaultConversion>,
    ) -> Result<VaultEntry, HaloError> {
        let registry = self.registry()?;
        let _change = registry.begin_account_change(&self.account_id())?;
        let Conversion {
            store_generation,
            entry_id,
            core,
            account,
            recipient,
            started,
            fetched,
        } = prepared
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .ok_or_else(|| HaloError::invalid("The conversion was already used."))?;
        let (entry, current) = self.icloud_core(&entry_id)?;
        if !Arc::ptr_eq(&current, &core) {
            return Err(HaloError::invalid("The iCloud vault changed."));
        }
        // A same-vault restore can preserve the grant key and move marker
        // but replace the header that unlock will check after the switch.
        let current_generation = core.begin_store_change()?;
        if *current_generation != store_generation {
            return Err(HaloError::new(
                ErrorKind::Invalid,
                "The vault was restored. Try again.",
                true,
            ));
        }
        if let Some(header) = &started {
            core.check_move_header(header)?;
        }
        // iCloud was still syncing while the grant was in flight.
        self.check_move_destination(&core)?;
        core.verify_vault_key(&fetched.verified.keys.vk)?;
        self.with_current_recovery(&account, |_| ())?;
        let session = account.session;
        let me = self.keys_copy()?;
        // Recovery or resume can replace keys within the same unlocked session.
        // Use this same checked pair to open the cached grant after the switch.
        if me.public() != recipient {
            return Err(HaloError::new(
                ErrorKind::KeyChanged,
                "Your account keys changed. Try moving the vault again.",
                true,
            ));
        }
        drop(
            session
                .signed_in_guard()
                .map_err(|_| HaloError::new(ErrorKind::SignedOut, "Sign in again.", false))?,
        );
        core.save_trust_cache(&fetched.cache, self.user_id())?;
        core.clone().sync().enable_server(&self.sync_label())?;
        let switched =
            registry.switch_to_server(&entry.id, &self.url().to_string(), &self.account_id())?;
        // A sign-out before the registry switch could not see this iCloud
        // entry in its sweep. This also covers a previously unlocked copy.
        if session.signed_in_guard().is_err() {
            core.lock();
        } else if let Some(header) = started.filter(|_| core.state() == crate::VaultState::Locked) {
            // The registry switch is committed. Finish attaching even if a
            // newer lock or sign-out cancelled opening the cached grant.
            if let Err(error) = core.unlock_with_grant_for(header, &me, &self.pins()?) {
                if !matches!(error.kind(), ErrorKind::Locked | ErrorKind::SignedOut) {
                    return Err(error);
                }
            }
        } else {
            core.adopt_server_keys(fetched.verified.keys)?;
        }
        self.attach(&entry.id, &core)?;
        Ok(switched)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_members_tests::kind;
    use crate::server_testing::{eventually, Device, Harness};
    use crate::{Position, ServerStatus, VaultState};

    #[test]
    fn rejected_records_block_the_move_checkpoint() {
        for rejection in [
            PushResult::Forbidden { id: "b".into() },
            PushResult::StaleKey {
                id: "b".into(),
                key_id: 2,
            },
        ] {
            let results = [
                PushResult::Ok {
                    id: "a".into(),
                    seq: 1,
                },
                rejection,
            ];
            assert!(!upload_accepted(["a", "b"].into_iter(), &results));
        }
    }

    /// An iCloud vault with some folders, sync on (as the driver would leave it).
    fn icloud_vault(device: &Device, folders: usize) -> (VaultEntry, Arc<HaloCore>) {
        let entry = device.registry.add_icloud().unwrap();
        let core = device.registry.core(entry.id.clone()).unwrap();
        core.create_vault("pw".into()).unwrap();
        core.set_vault_name("Home".into()).unwrap();
        for n in 0..folders {
            core.create_folder(None, format!("F{n:03}"), Position::End)
                .unwrap();
        }
        let sync = core.clone().sync();
        sync.enable("icloud-user".into()).unwrap();
        sync.initial_fetch_done().unwrap();
        // The driver uploads the header: sync is Active.
        let header = sync
            .outgoing(crate::HEADER_RECORD_ID.into())
            .unwrap()
            .unwrap();
        sync.push_succeeded(header.id, b"tag-1".to_vec(), header.generation)
            .unwrap();
        assert_eq!(sync.status().unwrap().phase, crate::SyncPhase::Active);
        (entry, core)
    }

    /// What the CloudKit driver does with the pending changes: saved, with a tag.
    fn send_to_icloud(core: &Arc<HaloCore>) {
        let sync = core.clone().sync();
        for change in sync.pending_changes(10_000).unwrap() {
            if let Some(out) = sync.outgoing(change.id.clone()).unwrap() {
                sync.push_succeeded(change.id, b"tag-2".to_vec(), out.generation)
                    .unwrap();
            }
        }
    }

    #[test]
    fn future_edits_block_a_move_before_the_server_upload() {
        let h = Harness::new();
        let device = Device::new("Mac");
        let account = h.sign_in(&device).account;
        account.setup_key_pair("pw".into()).unwrap();
        let (entry, core) = icloud_vault(&device, 0);
        let id = Uuid::new_v4();
        {
            let mut inner = core.lock_inner().unwrap();
            let Phase::Unlocked { repo, .. } = &mut inner.phase else {
                unreachable!()
            };
            repo.store_mut()
                .put_local(
                    &RecordRow {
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
        let error = account.move_vault_to_server(entry.id).unwrap_err();
        assert!(error.to_string().contains("Update Halo"));
        assert!(account.list_vaults().unwrap().is_empty());
        assert!(core.settings_moved_to().unwrap().is_none());
        assert!(core
            .with_vault_store(|s| Ok(s.outbox_entry(id).map_err(st)?.is_some()))
            .unwrap()
            .unwrap());
    }

    #[test]
    fn restore_invalidates_a_prepared_conversion() {
        let h = Harness::new();
        let device = Device::new("Mac");
        let account = h.sign_in(&device).account;
        account.setup_key_pair("server pw".into()).unwrap();
        let (entry, core) = icloud_vault(&device, 0);
        account.move_vault_to_server(entry.id.clone()).unwrap();
        // Model a device that received the move marker from iCloud.
        core.set_meta(META_MOVED_TO, Some(h.server.url().as_bytes()))
            .unwrap();
        let path = device.dir.path().join("before.sqlite");
        let backup = path.to_str().unwrap();
        core.export_backup(backup.into()).unwrap();
        core.change_passphrase("pw".into(), "new".into()).unwrap();
        let unlocked = account.prepare_moved_vault(entry.id.clone()).unwrap();
        core.lock();
        let prepared = account.prepare_moved_vault(entry.id.clone()).unwrap();
        let change = core.begin_store_change().unwrap();
        assert!(
            matches!(core.restore_backup(backup.into()), Err(e) if e.kind() == ErrorKind::InUse)
        );
        drop(change);
        core.restore_backup(backup.into()).unwrap();
        for attempt in [prepared, unlocked] {
            assert!(
                matches!(account.commit_moved_vault(attempt), Err(e) if e.kind() == ErrorKind::Invalid)
            );
        }
        assert_eq!(
            device.registry.entry(&entry.id).unwrap().kind,
            VaultKind::Icloud
        );
        assert_eq!(
            core.clone().sync().moved_to().unwrap(),
            Some(h.server.url())
        );
        assert!(account.convert_moved_vault(entry.id).is_ok());
    }

    #[test]
    fn every_crash_point_of_finishing_is_repaired_on_the_next_start() {
        let h = Harness::new();
        for step in [
            FinishStep::MarkCopy,
            FinishStep::EnableServer,
            FinishStep::SwitchEntry,
            FinishStep::ClearProgress,
        ] {
            let mut mac = Device::new("Mac");
            let signed = h.sign_in(&mac);
            let a = signed.account.clone();
            let key = a.setup_key_pair_or_unlock_for_tests("pw");
            let (entry, core) = icloud_vault(&mac, 3);
            a.move_vault_to_server(entry.id.clone()).unwrap();
            send_to_icloud(&core);
            a.finish_steps(&entry.id, step).unwrap();
            // The app dies here; on the next launch the account resumes.
            let account_id = a.account_id();
            a.sign_out_locally_for_tests();
            drop((a, signed.account, core));
            mac.relaunch();
            let a = mac.registry.clone().server_account(account_id).unwrap();
            a.set_listener(Some(mac.listener.clone()));
            a.resume(signed.refresh_token.clone(), Some(key.clone()))
                .unwrap();
            let core = mac.registry.core(entry.id.clone()).unwrap();
            if step == FinishStep::MarkCopy {
                // Not switched yet: Swift finishes it.
                assert_eq!(mac.registry.vaults()[0].kind, VaultKind::Icloud, "{step:?}");
                assert_eq!(a.pending_moves(), vec![entry.id.clone()]);
                a.finish_move_to_server(entry.id.clone()).unwrap();
            }
            assert!(mac.registry.vaults()[0].kind.is_server(), "{step:?}");
            assert!(a.pending_moves().is_empty(), "{step:?}");
            assert!(core.move_progress().unwrap().is_none(), "{step:?}");
            assert!(core.has_icloud_copy().unwrap(), "{step:?}");
            a.unlock_vault(entry.id.clone()).unwrap();
            core.create_folder(None, "After".into(), Position::End)
                .unwrap();
            eventually("syncing", || {
                a.vault_status(entry.id.clone()) == Some(ServerStatus::Synced)
                    && core.clone().sync().status().unwrap().pending == 0
            });
        }
    }

    #[test]
    fn a_resumed_move_checks_the_key_and_records_deleted_meanwhile_follow() {
        let h = Harness::new();
        let mac = Device::new("Mac");
        let a = h.sign_in(&mac).account;
        a.setup_key_pair("pw".into()).unwrap();
        let (entry, core) = icloud_vault(&mac, 5);
        let vault = core.header_vault_id().unwrap();
        a.move_vault_to_server(entry.id.clone()).unwrap();
        // A folder is deleted for good before the move is run again.
        let gone = core.children(None).unwrap()[0].id.clone();
        core.trash_nodes(vec![gone.clone()]).unwrap();
        core.empty_trash().unwrap();
        let again = a.move_vault_to_server(entry.id.clone()).unwrap();
        assert!(again.resumed);
        send_to_icloud(&core);
        a.finish_move_to_server(entry.id.clone()).unwrap();
        eventually("the delete reached the server", || {
            let stats = h
                .admin(halo_server::admin::list_vaults(&h.server.state))
                .unwrap();
            // 4 folders and the settings record.
            stats.iter().any(|v| v.id == vault && v.record_count == 5)
                && core.clone().sync().status().unwrap().pending == 0
        });

        // The same vault id on the server under another key: no resuming.
        let phone = Device::new("iPhone");
        let b = h.sign_in(&phone).account;
        b.unlock_key_pair("pw".into()).unwrap();
        let (other_entry, other) = icloud_vault(&phone, 1);
        let other_id = other.header_vault_id().unwrap();
        let other_vk = VaultKey::generate();
        let request = new_server_vault(
            &b.keys_copy().unwrap(),
            b.user_id(),
            other_id,
            &other_vk,
            &VaultKey::generate(),
        )
        .unwrap()
        .request;
        b.call(|api, access| {
            let request = request.clone();
            async move { api.create_vault(&access, &request).await }
        })
        .unwrap();
        let err = b.move_vault_to_server(other_entry.id).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Invalid);
        assert!(err.to_string().contains("different key"), "{err}");
    }

    #[test]
    fn the_icloud_vault_moves_with_its_id_and_key_and_switches_in_place() {
        let h = Harness::new();
        let (mac, phone) = (Device::new("Mac"), Device::new("iPhone"));
        let a = h.sign_in(&mac).account;
        a.setup_key_pair("pw".into()).unwrap();
        let (entry, core) = icloud_vault(&mac, 250);
        let vault = core.header_vault_id().unwrap();
        assert_eq!(
            kind(a.finish_move_to_server(entry.id.clone())),
            ErrorKind::Invalid
        );

        let moved = a.move_vault_to_server(entry.id.clone()).unwrap();
        // 250 folders and the settings record, in two batches.
        assert_eq!(
            (moved.uploaded, moved.total, moved.resumed),
            (251, 251, false)
        );
        assert_eq!(core.settings_moved_to().unwrap(), Some(h.server.url()));
        // The settings change waits for the iCloud driver.
        let pending = core.clone().sync().pending_changes(1000).unwrap();
        assert!(pending
            .iter()
            .any(|c| c.id == halo_core_store::VAULT_SETTINGS_RECORD_ID.to_string()));
        assert!(!core.has_icloud_copy().unwrap());
        // Not before iCloud has the settings change.
        let waiting = a.finish_move_to_server(entry.id.clone()).unwrap_err();
        assert_eq!(waiting.kind(), ErrorKind::Invalid);
        assert!(waiting.to_string().contains("Waiting for iCloud"));
        assert_eq!(a.pending_moves(), vec![entry.id.clone()]);
        send_to_icloud(&core);

        let old_key = core.vault_key().unwrap().as_bytes().to_vec();
        let switched = a.finish_move_to_server(entry.id.clone()).unwrap();
        assert!(a.pending_moves().is_empty());
        // Swift may still have the iCloud store and its Keychain item while
        // reconciling the registry. Only the server grant may open it now.
        core.lock();
        assert_eq!(kind(core.unlock_with_key(old_key)), ErrorKind::Invalid);
        assert_eq!(core.state(), crate::VaultState::Locked);
        a.unlock_vault(entry.id.clone()).unwrap();
        assert_eq!((switched.id.clone(), switched.order), (entry.id.clone(), 0));
        assert!(switched.kind.is_server());
        assert!(core.has_icloud_copy().unwrap());
        core.forget_icloud_copy().unwrap();
        assert!(!core.has_icloud_copy().unwrap());
        // A new iCloud vault may be added now.
        assert!(mac.registry.add_icloud().is_ok());
        eventually("synced", || {
            a.vault_status(entry.id.clone()) == Some(ServerStatus::Synced)
                && core.clone().sync().status().unwrap().pending == 0
        });

        // Another device attaches it: same vault id and key.
        let b = h.sign_in(&phone).account;
        b.unlock_key_pair("pw".into()).unwrap();
        assert_eq!(b.list_vaults().unwrap()[0].vault_id, vault.to_string());
        let attached = b.attach_vault(vault.to_string()).unwrap();
        let core_b = phone.registry.core(attached.id.clone()).unwrap();
        eventually("everything arrived", || {
            core_b.children(None).map(|c| c.len()).unwrap_or(0) == 250
        });
        assert_eq!(
            core_b.vault_key().unwrap().as_bytes(),
            core.vault_key().unwrap().as_bytes()
        );
        assert_eq!(core_b.vault_name().unwrap().as_deref(), Some("Home"));
        // The moved vault's own settings carry moved_to, but it is a server
        // vault now: nothing is paused.
        assert_eq!(core_b.clone().sync().moved_to().unwrap(), None);
    }

    #[test]
    fn an_interrupted_move_resumes() {
        let h = Harness::new();
        let mac = Device::new("Mac");
        let a = h.sign_in(&mac).account;
        a.setup_key_pair("pw".into()).unwrap();
        let (entry, core) = icloud_vault(&mac, 30);
        let vault = core.header_vault_id().unwrap();
        // An earlier attempt created the vault and sent the first 10 records.
        let mut ids: Vec<String> = core
            .with_unlocked(|repo, _, _, _| repo.store().all_records().map_err(st))
            .unwrap()
            .iter()
            .map(|r| r.id.to_string())
            .collect();
        ids.sort();
        a.create_or_resume(vault, &core.vault_key().unwrap(), &a.keys_copy().unwrap())
            .unwrap();
        core.save_move_progress(&MoveProgress {
            url: h.server.url(),
            account_id: a.account_id(),
            last_id: Some(ids[9].clone()),
            uploaded: false,
        })
        .unwrap();
        let moved = a.move_vault_to_server(entry.id.clone()).unwrap();
        assert!(moved.resumed);
        assert_eq!((moved.uploaded, moved.total), (21, 31));
        // Running it again is harmless (everything conflicts or is skipped).
        let again = a.move_vault_to_server(entry.id.clone()).unwrap();
        assert!(again.resumed);
        send_to_icloud(&core);
        a.finish_move_to_server(entry.id.clone()).unwrap();
        // The first sync after the switch sends what the interrupted attempt missed.
        eventually("all on the server", || {
            let stats = h
                .admin(halo_server::admin::list_vaults(&h.server.state))
                .unwrap();
            stats.iter().any(|v| v.id == vault && v.record_count >= 31)
        });
        assert_eq!(kind(a.move_vault_to_server(entry.id)), ErrorKind::Invalid);
    }

    #[test]
    fn a_vault_id_owned_by_someone_else_is_refused() {
        let h = Harness::new();
        let mac = Device::new("Mac");
        let a = h.sign_in(&mac).account;
        a.setup_key_pair("pw".into()).unwrap();
        let (entry, core) = icloud_vault(&mac, 1);
        let vault = core.header_vault_id().unwrap();
        let bob = h.admin(h.server.add_user("bob", "password-2"));
        let api = halo_sync_http::ApiClient::new(ServerUrl::parse(&h.server.url()).unwrap());
        let signed = h
            .admin(api.sign_in(&halo_server_api::SignInRequest {
                username: "bob".into(),
                password: "password-2".into(),
                totp: h.server.totp(&bob),
                device: halo_server_api::DeviceInfo {
                    name: "x".into(),
                    platform: "y".into(),
                },
            }))
            .unwrap();
        let bobs_keys = halo_core_vault::UserKeyPair::generate();
        h.admin(api.put_key_pair(&signed.access, &placeholder_key_pair(&bobs_keys)))
            .unwrap();
        let request = new_server_vault(
            &bobs_keys,
            signed.user_id,
            vault,
            &VaultKey::generate(),
            &VaultKey::generate(),
        )
        .unwrap()
        .request;
        h.admin(api.create_vault(&signed.access, &request)).unwrap();
        let err = a.move_vault_to_server(entry.id.clone()).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Invalid);
        assert!(err.to_string().contains("already has a vault"));
        assert_eq!(core.settings_moved_to().unwrap(), None);
        // A Local vault can't use this path.
        let local = mac.registry.create_local("L".into()).unwrap();
        assert_eq!(kind(a.move_vault_to_server(local.id)), ErrorKind::Invalid);
        assert_eq!(core.state(), VaultState::Unlocked);
    }
}

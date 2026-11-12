//! Rotating a shared vault's keys and following another member's rotation
//! (shared-vault spec §4.3, §5.3, §6.1, §6.3, §8).
//!
//! # Rotating (a Manager)
//!
//! A Manager's app that has the vault unlocked rotates when the server says
//! `rotation_due`, the verified log has a `remove` or a narrowing `change`
//! after its last `rotate` (the server's flag alone is never trusted to say
//! there is nothing to do), or an administrator cut someone off (a *departed*
//! member),
//! on unlock, when the member list changes, and right after the Manager
//! removed or narrowed someone. The work runs on its own thread, one
//! rotation per vault at a time (a trigger that comes while one runs, which
//! may have looked too early, starts another when it ends), and reports
//! through the listener
//! (`rotation_progress`, then `members_changed` when it ends).
//!
//! 1. A new random Vault Key and CAK. A credential gets a new key (CK) when
//!    anyone who could read it lost access since the last rotation (a removed
//!    or departed member, or a narrowed scope; every credential when an
//!    All-scope reader left or the CAK is still the derived one, §6.3); the
//!    other CKs are kept and re-wrapped under the new CAK. The log since the
//!    last `rotate` says who could read what, so a member who was added and
//!    removed in between counts too.
//! 2. `POST /rotations`, every live record re-encrypted
//!    ([`halo_core_store::Repository::reseal_records_for_rotation`]) and staged in batches
//!    of at most 200 records and 8 MiB (the server's own cap is 16 MiB of
//!    request body; envelopes travel base64-encoded).
//! 3. `commit` with a signed `remove` for every departed member (the server
//!    names them; never the signer themselves, whatever it says: that claim is
//!    reported as `LogMismatch`; once the commit lands each removal signed on
//!    the server's word is reported, `members_removed_by_admin`), the `rotate`
//!    entry (it commits to the new keys and to each Selected member's CKs) and
//!    a fresh grant for everyone left. The Manager seals nothing to a member
//!    whose pinned key changed: the rotation then stops with `KeyChanged` until
//!    that member is removed.
//! 4. `changed_since_stage` (a record was pushed meanwhile): pull, reseal and
//!    stage those records again (a credential that is new since the plan gets
//!    a fresh key when the rotation's taint covers it) (those that no longer exist are unstaged) and
//!    commit again, up to 5 times; then the rotation is abandoned and retried
//!    at the next trigger. `rotation_open` (another Manager is rotating): wait
//!    with backoff, up to 75 minutes (an open rotation is abandoned after an
//!    hour), then give up until the next trigger.
//! 5. After the commit the log and grant are fetched and verified again, and
//!    the vault moves to its new keys ([`HaloCore::adopt_rekey`]) under the
//!    vault's *key lock*, which the follow handler below also takes, so the two
//!    never move the vault at once. Sync then resumes (pull from 0).
//!
//! The §6.3 rotation (a legacy vault leaving the derived CAK) is the same
//! rotation with nobody removed. It runs on the caller's thread *before* the
//! `add` or `change` that needs it, and that change is posted afterwards from
//! a fresh fetch, rather than riding in the commit: one code path serves the
//! `add` as well, which a commit can't carry.
//!
//! # Following (every member)
//!
//! `members_changed`, `rekeyed` and a `stale_key` push result (or a pull that
//! finds records under a key generation this device lacks, which is how a
//! device that was offline for a rotation notices) start a pass on a thread,
//! and so does the stream becoming ready, for every open shared vault (the
//! server doesn't keep events for a stream that is down):
//! fetch and verify the log and grant (pins, checkpoint, commitments), then
//!
//! - **a newer key generation:** every record moves to the new keys, with the
//!   header's key check and the cache, in one transaction
//!   ([`HaloCore::adopt_rekey`]; the old Vault Key lives only inside that
//!   call, so unsent edits are resealed under the new key before they go
//!   out). The vault resumes and pulls from 0, since every `seq` is new;
//! - **the same generation, other keys:** the member's grant changed (a
//!   credential key added or taken away): the keys are swapped
//!   ([`HaloCore::update_server_keys`]);
//! - **a widened scope:** the pull restarts from 0, because the server
//!   held back the newly visible credentials and the cursor already passed
//!   them. Whichever path first sees a wider grant does this (this pass, an
//!   unlock, the members screen): each compares the
//!   credentials the adopted keys cover with the [`Coverage`] stored with the
//!   vault, the one the cursor last advanced under, and `repull`s when it
//!   grew. Only a widening does this: a role change or a narrowing shows
//!   nothing new, and a full re-pull of a large vault isn't free.
//! - **a key generation that can't exist:** records (or a refused push) that
//!   name a generation above the one the verified log reached would pause the
//!   vault for good. The pass reports `vault_trust_problem(KeysMismatch)` and
//!   the sync resumes with the keys held ([`Follow::ignores`]); what it can't
//!   open is left aside as unreadable.
//!
//! Every fetch that is stored (this pass, an unlock, the members screen) runs
//! under the vault's key lock, and
//! [`HaloCore::save_trust_cache`] refuses anything that would move the stored
//! checkpoint or key generation back, so a slow answer can't undo a rekey.
//! Retries between passes wait with the lock released.
//!
//! The listener hears `members_changed`; a failed check is
//! `vault_trust_problem` and the vault keeps waiting for keys it can trust. A
//! pass that fails for lack of the network is retried with backoff; one that
//! fails for lack of the account's key pair waits for it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use halo_core_store::VaultKeys;
use halo_core_vault::{
    commit_cak, commit_credential_key, commit_vault_key, seal_cak, seal_credential_key,
    seal_vault_key, VaultKey, CAK_DERIVED_KEY_ID,
};
use halo_server_api::{
    Blob, CommitRotationRequest, ErrorCode, Escrow, GrantKeys, SealedCk, StageRequest,
    StagedRecord, StartRotationRequest, MAX_BATCH_RECORDS,
};
use halo_sync_http::{version_to_seq, VaultEvent};
use halo_vault_log::{
    replay, CkCommitment, EntryBody, LogEntry, LogError, LogState, MemberCks, Role, Scope,
};
use uuid::Uuid;

use crate::error::{ErrorKind, HaloError};
use crate::halo_core::HaloCore;
use crate::server_account::{from_client, ServerAccount};
use crate::server_members::{public_of, sign, Fresh, RotationReason, VaultMembers};
use crate::server_trust::{now_secs, Fetched};
use crate::VaultState;

/// Commit tries when records keep changing under the staging (spec §6.1).
const MAX_COMMIT_TRIES: usize = 5;
/// Envelope bytes per staging request: half the server's 16 MiB body limit,
/// since the envelopes are base64-encoded inside JSON.
const BATCH_BYTES: usize = 8 * 1024 * 1024;
/// How long a background rotation waits for another Manager's open rotation:
/// the server abandons one an hour after its last request.
const OPEN_WAIT: Duration = Duration::from_secs(75 * 60);

/// Why the app should show a blocking notice for a vault.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum TrustProblem {
    /// A member's key differs from the one this device pinned for them.
    KeyChanged { username: String },
    /// The server's member list is older than, differs from, or isn't validly
    /// signed against what this device verified before.
    LogMismatch,
    /// The keys the server holds for this member don't match the commitments
    /// in the signed member list.
    KeysMismatch,
}

impl TrustProblem {
    /// The problem a failed check is, if it is one.
    pub(crate) fn of(e: &HaloError) -> Option<TrustProblem> {
        match e.kind() {
            ErrorKind::KeyChanged => Some(TrustProblem::KeyChanged {
                username: e.key_changed_username().unwrap_or_default(),
            }),
            ErrorKind::MemberLogMismatch => Some(TrustProblem::LogMismatch),
            ErrorKind::KeysMismatch => Some(TrustProblem::KeysMismatch),
            _ => None,
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What an account keeps about rotations and rekeys in flight.
#[derive(Default)]
pub(crate) struct Follow {
    /// Vaults with a rotation thread or call under way: at most one each.
    busy: Mutex<HashSet<Uuid>>,
    /// Busy vaults asked to rotate meanwhile: the rotation (or check) under
    /// way may have looked before what asked, so another starts when it
    /// ends. Only touched with `busy` locked.
    again: Mutex<HashSet<Uuid>>,
    /// Vaults this device is rotating (or waiting to rotate) now: the busy
    /// ones whose rotation turned out to be due.
    running: Mutex<HashSet<Uuid>>,
    /// Vaults with a follow pass waiting to start (events in between are
    /// answered by that pass).
    queued: Mutex<HashSet<Uuid>>,
    /// Vaults whose follow pass needs the account's key pair, which was locked.
    parked: Mutex<HashSet<Uuid>>,
    /// Held while a vault's grant and log are fetched and stored or its keys
    /// move, so that a rotation's own adoption, a follow pass, an unlock and
    /// the members screen never overlap (a stale fetch can't be stored over
    /// a newer one). Never held across a sleep.
    key_locks: Mutex<HashMap<Uuid, Arc<Mutex<()>>>>,
    /// The key generation each vault's sync waits for (the newest a `rekeyed`
    /// event or a `stale_key` push named), until a follow pass has judged it.
    needed: Mutex<HashMap<Uuid, u32>>,
    /// Vaults whose records named a key generation the verified log never
    /// reached, with the newest generation the log did reach: records above
    /// it are not waited for ([`Follow::ignores`]).
    ignored: Mutex<HashMap<Uuid, u32>>,
    /// Fulfilment passes of pending group grants (see [`crate::server_grants`]).
    pub(crate) grants: crate::server_grants::GrantPasses,
    /// Holder passes re-granting recovered members (see
    /// [`crate::server_recovery_pass`]).
    pub(crate) holders: crate::server_recovery_pass::HolderPasses,
    /// Tests that look at the members between a change and its rotation.
    #[cfg(test)]
    paused: AtomicBool,
    /// Tests that change the vault between staging and committing (once).
    #[cfg(test)]
    after_staging: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Follow {
    /// This device is rotating the vault's keys now (`MembersInfo.rotating`).
    pub(crate) fn is_rotating(&self, vault: Uuid) -> bool {
        lock(&self.running).contains(&vault)
    }

    pub(crate) fn key_lock(&self, vault: Uuid) -> Arc<Mutex<()>> {
        lock(&self.key_locks).entry(vault).or_default().clone()
    }

    /// True when records sealed under key generation `key_id` are not waited
    /// for: a follow pass found that the vault's signed log never got that
    /// far, so the generation can't be had however long the sync waits.
    pub(crate) fn ignores(&self, vault: Uuid, key_id: u32) -> bool {
        lock(&self.ignored)
            .get(&vault)
            .is_some_and(|ceiling| key_id > *ceiling)
    }

    /// Stops automatic rotations (tests that assert the state before one).
    #[cfg(test)]
    pub(crate) fn pause_rotations(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
    }

    /// Runs `hook` once, after the first staging pass and before its commit.
    #[cfg(test)]
    pub(crate) fn after_staging(&self, hook: impl FnOnce() + Send + 'static) {
        *lock(&self.after_staging) = Some(Box::new(hook));
    }

    fn paused(&self) -> bool {
        #[cfg(test)]
        {
            self.paused.load(Ordering::SeqCst)
        }
        #[cfg(not(test))]
        {
            false
        }
    }
}

/// Claims a vault's rotation for as long as it lives, and un-marks it as
/// running at the end.
pub(crate) struct RotationGuard {
    account: Arc<ServerAccount>,
    vault: Uuid,
}

impl Drop for RotationGuard {
    fn drop(&mut self) {
        let follow = self.account.follow();
        lock(&follow.running).remove(&self.vault);
        let asked = {
            let mut busy = lock(&follow.busy);
            busy.remove(&self.vault);
            lock(&follow.again).remove(&self.vault)
        };
        // A trigger that came while this one ran (a member list change it
        // may not have seen) gets its own look.
        if asked {
            if let Some(entry_id) = self.account.entry_for_vault(self.vault) {
                rotate_in_background(&self.account, &entry_id);
            }
        }
    }
}

fn begin(account: &Arc<ServerAccount>, vault: Uuid) -> Option<RotationGuard> {
    claim(account, vault, false)
}

/// Claims the vault's rotation. When another holds it and `retry`, that one
/// starts a background rotation when it ends.
fn claim(account: &Arc<ServerAccount>, vault: Uuid, retry: bool) -> Option<RotationGuard> {
    let follow = account.follow();
    let mut busy = lock(&follow.busy);
    if busy.insert(vault) {
        return Some(RotationGuard {
            account: account.clone(),
            vault,
        });
    }
    if retry {
        lock(&follow.again).insert(vault);
    }
    None
}

/// Marks the vault as rotating until the guard drops (tests).
#[cfg(test)]
pub(crate) fn hold_for_tests(account: &Arc<ServerAccount>, vault: Uuid) -> RotationGuard {
    let guard = begin(account, vault).expect("no rotation was running");
    lock(&account.follow().running).insert(vault);
    guard
}

/// Claims the vault's rotation as a running check would, once no other
/// rotation holds it (tests).
#[cfg(test)]
pub(crate) fn claim_for_tests(account: &Arc<ServerAccount>, vault: Uuid) -> RotationGuard {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(guard) = begin(account, vault) {
            return guard;
        }
        assert!(Instant::now() < deadline, "a rotation kept running");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> bool {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(work)
        .is_ok()
}

fn already_rotating() -> HaloError {
    HaloError::new(
        ErrorKind::Invalid,
        "This vault's keys are being rotated. Try again in a moment.",
        true,
    )
}

// --- starting rotations --------------------------------------------------------------

/// Rotates in the background if this device's account is a Manager of the
/// vault (as the verified, cached member list says) and the vault is unlocked.
/// The rotation itself checks that one is due.
pub(crate) fn rotate_if_due(account: &Arc<ServerAccount>, core: &Arc<HaloCore>, entry_id: &str) {
    let Some(vault) = core.header_vault_id() else {
        return;
    };
    let manager = core
        .stored_trust()
        .ok()
        .and_then(|t| replay(vault, &t.log).ok())
        .is_some_and(|state| state.is_manager(account.user_id()));
    if manager {
        rotate_in_background(account, entry_id);
    }
}

/// Starts a rotation of the vault on a new thread, or, when one is running,
/// another as soon as it ends. Nothing happens when no rotation is due.
pub(crate) fn rotate_in_background(account: &Arc<ServerAccount>, entry_id: &str) {
    if account.follow().paused() {
        return;
    }
    let Some(vault) = account
        .registry()
        .ok()
        .and_then(|r| r.core(entry_id.to_owned()).ok())
        .and_then(|c| c.header_vault_id())
    else {
        return;
    };
    // A rotation (or the check whether one is due) already under way may have
    // looked before this trigger: it runs another when it ends.
    let Some(guard) = claim(account, vault, true) else {
        return;
    };
    let (account, entry_id) = (account.clone(), entry_id.to_owned());
    let started = spawn("halo-rotation", move || {
        rotate_when_due(&account, &entry_id, vault);
        drop(guard);
        // The vault is no longer rotating: the members screen refreshes, and
        // members the rotation removed may be waiting to be granted again.
        crate::server_grants::request(&account, vault, crate::server_grants::Trigger::Routine);
        if let Some(l) = account.listener() {
            l.members_changed(entry_id);
        }
    });
    debug_assert!(started, "the rotation thread starts");
}

/// The background rotation: tries until it is done, not needed, or hopeless.
fn rotate_when_due(account: &Arc<ServerAccount>, entry_id: &str, vault: Uuid) {
    let Ok(members) = account.vault_members(entry_id.to_owned()) else {
        return;
    };
    let timing = account.timing();
    let deadline = Instant::now() + OPEN_WAIT;
    let mut delay = timing.backoff_initial;
    let mut conflicts = 0;
    loop {
        match members.rotate_once(false) {
            Ok(Attempt::Rotated | Attempt::NotNeeded) => return,
            // The log moved, or this device is a step behind another
            // Manager's rotation: look again, a few times.
            Ok(Attempt::Conflict | Attempt::Behind) => {
                conflicts += 1;
                if conflicts > MAX_COMMIT_TRIES {
                    return;
                }
            }
            Ok(Attempt::Open) => {}
            Err(e) => {
                if let Some(problem) = TrustProblem::of(&e) {
                    if let Some(l) = account.listener() {
                        l.vault_trust_problem(entry_id.to_owned(), problem);
                    }
                }
                if !is_retryable(&e) {
                    return;
                }
            }
        }
        if !account.is_syncing(vault) || Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(delay);
        delay = (delay * 2).min(timing.backoff_max);
    }
}

pub(crate) fn is_retryable(e: &HaloError) -> bool {
    matches!(
        e,
        HaloError::Failed {
            retryable: true,
            ..
        }
    )
}

/// [`VaultMembers::rotate_vault`]: one rotation on this thread.
pub(crate) fn rotate_now(members: &VaultMembers, reason: RotationReason) -> Result<(), HaloError> {
    let _guard = begin(&members.account, members.vault).ok_or_else(already_rotating)?;
    let derived = reason == RotationReason::DerivedCak;
    let mut conflicts = 0;
    loop {
        match members.rotate_once(derived)? {
            Attempt::Rotated | Attempt::NotNeeded => return Ok(()),
            Attempt::Open => {
                return Err(HaloError::new(
                    ErrorKind::Invalid,
                    "Another Manager is rotating this vault's keys. Try again in a moment.",
                    true,
                ))
            }
            Attempt::Conflict | Attempt::Behind => {
                conflicts += 1;
                if conflicts > 2 {
                    return Err(HaloError::new(
                        ErrorKind::Unexpected,
                        "The vault keeps changing. Try again.",
                        true,
                    ));
                }
                std::thread::sleep(members.account.timing().backoff_initial);
            }
        }
    }
}

// --- the rotation ---------------------------------------------------------------------

/// How a rotation attempt ended without an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Attempt {
    /// The vault is on new keys.
    Rotated,
    /// Nothing is due (another Manager rotated first).
    NotNeeded,
    /// This device holds keys older than the log's: its follow pass comes first.
    Behind,
    /// The member list changed under the rotation (`log_conflict`).
    Conflict,
    /// Another rotation is open (`rotation_open`).
    Open,
}

/// Who could read what since the log's last `rotate`.
#[derive(Debug, Default, PartialEq, Eq)]
struct Exposure {
    /// Members who had scope All at some point.
    all: BTreeSet<Uuid>,
    /// The credentials each member had a Selected scope for at some point.
    selected: BTreeMap<Uuid, BTreeSet<Uuid>>,
}

impl Exposure {
    fn note(&mut self, state: &LogState) {
        for (user, member) in &state.members {
            match &member.scope {
                Scope::All => {
                    self.all.insert(*user);
                }
                Scope::Selected(ids) => {
                    self.selected.entry(*user).or_default().extend(ids);
                }
                Scope::None => {}
            }
        }
    }
}

/// True when the verified `log` removed a member, narrowed a scope, gave a
/// member new keys (`recover`: the lost ones may be in other hands) or turned
/// recovery off (a holder may have kept the escrowed keys) after its last
/// `rotate` (or genesis): the rotation that answers it hasn't happened,
/// whatever the server's `rotation_due` says. A log that doesn't replay is
/// left to the checks that refuse it.
pub(crate) fn log_rotation_due(vault: Uuid, log: &[LogEntry]) -> bool {
    let Some(epoch) = log.iter().rposition(|e| {
        matches!(
            e.body(),
            EntryBody::Rotate { .. } | EntryBody::Genesis { .. }
        )
    }) else {
        return false;
    };
    let Ok(mut state) = replay(vault, &log[..=epoch]) else {
        return false;
    };
    for entry in &log[epoch + 1..] {
        match entry.body() {
            EntryBody::Remove { .. } | EntryBody::Recover { .. } | EntryBody::RecoveryOff => {
                return true
            }
            EntryBody::Change { user, scope, .. }
                if state
                    .member(*user)
                    .is_some_and(|m| m.scope.narrowed_by(scope)) =>
            {
                return true
            }
            _ => {}
        }
        if state.apply(entry).is_err() {
            return false;
        }
    }
    false
}

/// The exposure from the log's last `rotate` (or genesis) through `entries`
/// and then `pending`, the entries about to be committed.
fn exposure(vault: Uuid, log: &[LogEntry], pending: &[LogEntry]) -> Result<Exposure, LogError> {
    if log.is_empty() {
        return Err(LogError::Empty);
    }
    let epoch = log
        .iter()
        .rposition(|e| matches!(e.body(), EntryBody::Rotate { .. }))
        .unwrap_or(0);
    let mut state = replay(vault, &log[..=epoch])?;
    let mut seen = Exposure::default();
    seen.note(&state);
    for entry in log[epoch + 1..].iter().chain(pending) {
        state.apply(entry)?;
        seen.note(&state);
    }
    Ok(seen)
}

/// The credentials that need a new key: those somebody who could read them
/// can't any more in `after`, and all of them when an All reader went (or
/// `everyone`: the CAK is the derived one, which anyone with the VK derives).
fn tainted(seen: &Exposure, after: &LogState, everyone: bool) -> Taint {
    let all_reader_left = seen
        .all
        .iter()
        .any(|u| !matches!(after.member(*u).map(|m| &m.scope), Some(Scope::All)));
    if everyone || all_reader_left {
        return Taint::Everything;
    }
    let mut ids = BTreeSet::new();
    for (user, held) in &seen.selected {
        for id in held {
            if !after.member(*user).is_some_and(|m| m.scope.covers(*id)) {
                ids.insert(*id);
            }
        }
    }
    Taint::Only(ids)
}

#[derive(Debug, PartialEq, Eq)]
enum Taint {
    Everything,
    Only(BTreeSet<Uuid>),
}

impl Taint {
    fn covers(&self, id: &Uuid) -> bool {
        match self {
            Taint::Everything => true,
            Taint::Only(ids) => ids.contains(id),
        }
    }
}

/// The members the server reports as cut off by an administrator, checked
/// against the verified member list.
#[derive(Debug, PartialEq, Eq)]
struct Departed {
    /// Members of the signed list a Manager may sign the removal of.
    users: Vec<Uuid>,
    /// The server says the signer themselves was cut off: never signed.
    claims_me: bool,
}

impl Departed {
    fn of(listed: &[halo_server_api::MemberOut], state: &LogState, me: Uuid) -> Departed {
        let claimed: Vec<Uuid> = listed
            .iter()
            .filter(|m| m.admin_removed && state.members.contains_key(&m.user_id))
            .map(|m| m.user_id)
            .collect();
        Departed {
            claims_me: claimed.contains(&me),
            users: claimed.into_iter().filter(|u| *u != me).collect(),
        }
    }
}

/// Everything a rotation sends, built before the first request.
struct Plan {
    /// The `remove`s and then the `rotate`.
    entries: Vec<LogEntry>,
    new_keys: VaultKeys,
    /// Every credential's key after the rotation (fresh or kept), for the
    /// credentials known when the plan was made.
    cks: HashMap<Uuid, VaultKey>,
    /// Which credentials need a fresh key: one that turns up while staging
    /// (pushed by another member meanwhile) gets one too.
    taint: Taint,
    grants: Vec<GrantKeys>,
    /// The new keys sealed to the recovery key the log names, while recovery
    /// is on (the server refuses the commit without, and with one otherwise).
    escrow: Option<Escrow>,
}

fn log_failed(e: LogError) -> HaloError {
    HaloError::unexpected(&format!("The member list can't take this rotation: {e}"))
}

impl VaultMembers {
    fn progress(&self, done: usize, total: usize) {
        if let Some(l) = self.account.listener() {
            l.rotation_progress(
                self.entry_id.clone(),
                u32::try_from(done).unwrap_or(u32::MAX),
                u32::try_from(total).unwrap_or(u32::MAX),
            );
        }
    }

    /// One rotation attempt, if one is due (or `derived`: the §6.3 rotation
    /// out of the derived CAK, which isn't due by the server's reckoning).
    pub(crate) fn rotate_once(&self, derived: bool) -> Result<Attempt, HaloError> {
        let fresh = self.refresh_unchecked()?;
        self.require_manager(&fresh)?;
        if fresh.keys.key_id != fresh.state.key_id {
            return Ok(Attempt::Behind);
        }
        let vault = self.vault;
        let listed = self
            .account
            .call(|api, access| async move { api.members(&access, vault).await })?;
        // Who the server says an administrator cut off, among the members the
        // signed list has. The server's word alone never removes the one
        // signing: it claiming this Manager is departed, while the verified
        // list has them as a member, is reported and otherwise ignored.
        let Departed { users, claims_me } =
            Departed::of(&listed.members, &fresh.state, self.my_id());
        if claims_me {
            if let Some(l) = self.account.listener() {
                l.vault_trust_problem(self.entry_id.clone(), TrustProblem::LogMismatch);
            }
        }
        let departed = users;
        if !departed.is_empty() {
            if let Some(l) = self.account.listener() {
                l.members_changed(self.entry_id.clone());
            }
        }
        // The server's `rotation_due` is a hint: a removal or a narrowing in
        // the verified log since its last `rotate` makes a rotation due
        // whatever the server says (§3.2, §6.1).
        let due = if derived {
            fresh.state.cak_key_id == CAK_DERIVED_KEY_ID
        } else {
            listed.rotation_due || !departed.is_empty() || log_rotation_due(vault, &fresh.log)
        };
        if !due {
            return Ok(Attempt::NotNeeded);
        }
        // Until the caller's guard drops this vault counts as being rotated.
        lock(&self.account.follow().running).insert(vault);
        // Catch up first, so what is staged is mostly what the server holds.
        // Offline, the first request below fails the same way.
        let _ = self.account.pull_vault(&self.core);
        let plan = self.plan(&fresh, &departed)?;
        let attempt = self.run(&fresh, &plan)?;
        if attempt == Attempt::Rotated && !departed.is_empty() {
            // The server's word removed these members: say so (§5.4).
            // Members the directory cut off (their groups no longer match a
            // rule) are reported apart from those an administrator removed.
            if let Some(l) = self.account.listener() {
                let (left, removed): (Vec<Uuid>, Vec<Uuid>) = departed.iter().partition(|user| {
                    listed.members.iter().any(|m| {
                        m.user_id == **user
                            && m.removed_reason == Some(halo_server_api::RemovedReason::Directory)
                    })
                });
                let names = |users: Vec<Uuid>| -> Vec<String> {
                    users
                        .iter()
                        .map(|user| self.departed_name(&listed.members, &fresh, *user))
                        .collect()
                };
                if !removed.is_empty() {
                    l.members_removed_by_admin(self.entry_id.clone(), names(removed));
                }
                if !left.is_empty() {
                    l.members_left_groups(self.entry_id.clone(), names(left));
                }
            }
        }
        Ok(attempt)
    }

    /// What to call a member an administrator cut off: the server's name for
    /// them, else the one pinned, else their id.
    fn departed_name(
        &self,
        listed: &[halo_server_api::MemberOut],
        fresh: &Fresh,
        user: Uuid,
    ) -> String {
        listed
            .iter()
            .find(|m| m.user_id == user && !m.username.is_empty())
            .map(|m| m.username.clone())
            .or_else(|| fresh.pins.get(user).ok().flatten().and_then(|p| p.username))
            .unwrap_or_else(|| user.to_string())
    }

    fn plan(&self, fresh: &Fresh, departed: &[Uuid]) -> Result<Plan, HaloError> {
        let (vault, me_id) = (self.vault, self.my_id());
        let state = &fresh.state;
        let now = now_secs();

        // A signed `remove` for everyone an administrator cut off.
        let mut after = state.clone();
        let mut entries = Vec::new();
        // Never the signer's own, whatever the caller passed.
        for user in departed.iter().filter(|u| **u != me_id) {
            let entry = sign(
                &fresh.me,
                after.next_entry(me_id, now, EntryBody::Remove { user: *user }),
            )?;
            after.apply(&entry).map_err(|e| match e {
                LogError::NoManager => HaloError::last_manager(),
                other => log_failed(other),
            })?;
            entries.push(entry);
        }

        // Nobody may be sealed to under a key that isn't the one pinned.
        for (user, member) in after.members.iter().filter(|(u, _)| **u != me_id) {
            if let Some(pin) = fresh.pins.get(*user)? {
                if pin.changed.is_some() {
                    return Err(HaloError::key_changed(
                        pin.username.as_deref().unwrap_or("A member"),
                    ));
                }
            }
            crate::server_members::require_sealable(&fresh.pins, *user, &member.keys)?;
        }

        // Which credentials need a new key.
        let log = self.core.stored_trust()?.log;
        let seen = exposure(vault, &log, &entries).map_err(log_failed)?;
        let taint = tainted(&seen, &after, state.cak_key_id == CAK_DERIVED_KEY_ID);
        let mut ids: BTreeSet<Uuid> = self
            .core
            .with_unlocked(|_, _, credentials, _| Ok(credentials.keys().copied().collect()))?;
        // A Selected scope may still name a credential that was deleted: it
        // gets a key nobody uses, so the entry and the grant stay whole.
        for member in after.members.values() {
            if let Scope::Selected(chosen) = &member.scope {
                ids.extend(chosen);
            }
        }
        let held = self.core.with_unlocked(|repo, _, _, _| {
            Ok(ids
                .iter()
                .filter_map(|id| {
                    let ck = repo.credential_keys(&[*id]).ok()?.remove(id)?;
                    Some((*id, ck))
                })
                .collect::<HashMap<Uuid, VaultKey>>())
        })?;
        let cks: HashMap<Uuid, VaultKey> = ids
            .iter()
            .map(|id| {
                let keep = if taint.covers(id) { None } else { held.get(id) };
                (*id, keep.cloned().unwrap_or_else(VaultKey::generate))
            })
            .collect();

        // The new keys, committed to by the `rotate`.
        let (key_id, cak_id) = (state.key_id + 1, state.cak_key_id + 1);
        let (new_vk, new_cak) = (VaultKey::generate(), VaultKey::generate());
        let selected: Vec<MemberCks> = after
            .members
            .iter()
            .filter_map(|(user, member)| match &member.scope {
                Scope::Selected(chosen) => Some(MemberCks {
                    user: *user,
                    ck_commits: chosen
                        .iter()
                        .map(|id| CkCommitment {
                            credential_id: *id,
                            commitment: commit_credential_key(&cks[id], vault, *id),
                        })
                        .collect(),
                }),
                _ => None,
            })
            .collect();
        let rotate = sign(
            &fresh.me,
            after.next_entry(
                me_id,
                now,
                EntryBody::Rotate {
                    key_id,
                    vk_commit: commit_vault_key(&new_vk, vault, key_id),
                    cak_key_id: cak_id,
                    cak_commit: commit_cak(&new_cak, vault, cak_id),
                    members: selected,
                },
            ),
        )?;
        after.apply(&rotate).map_err(log_failed)?;
        entries.push(rotate);

        // A recoverable vault's escrow moves to the new keys in the commit,
        // sealed to the key the log names (spec 2026-11-11 §4.4).
        let escrow = after
            .recovery
            .map(|to| {
                crate::server_recovery_vault::escrow_of(
                    vault, &to, key_id, &new_vk, cak_id, &new_cak,
                )
            })
            .transpose()?;

        // A fresh grant for each remaining member.
        let mut grants = Vec::new();
        for (user, member) in &after.members {
            let to = public_of(&member.keys);
            let wrapped_vk =
                seal_vault_key(&to, vault, *user, &new_vk).map_err(HaloError::from_vault)?;
            let mut grant = GrantKeys {
                user_id: *user,
                wrapped_vk: Blob(wrapped_vk),
                wrapped_cak: None,
                wrapped_cks: Vec::new(),
            };
            match &member.scope {
                Scope::All => {
                    let sealed =
                        seal_cak(&to, vault, *user, &new_cak).map_err(HaloError::from_vault)?;
                    grant.wrapped_cak = Some(Blob(sealed));
                }
                Scope::Selected(chosen) => {
                    for id in chosen {
                        let sealed = seal_credential_key(&to, vault, *user, *id, &cks[id])
                            .map_err(HaloError::from_vault)?;
                        grant.wrapped_cks.push(SealedCk {
                            credential_id: *id,
                            sealed: Blob(sealed),
                        });
                    }
                }
                Scope::None => {}
            }
            grants.push(grant);
        }

        let mut new_keys = VaultKeys::new(new_vk, key_id).with_cak(cak_id, new_cak);
        new_keys.pk = fresh.keys.pk.clone();
        Ok(Plan {
            entries,
            new_keys,
            cks,
            taint,
            grants,
            escrow,
        })
    }

    /// Opens the rotation, stages and commits it; abandons it on any failure.
    fn run(&self, fresh: &Fresh, plan: &Plan) -> Result<Attempt, HaloError> {
        let (vault, host) = (self.vault, self.account.host());
        let request = StartRotationRequest {
            new_key_id: plan.new_keys.key_id,
            base_seq: fresh.state.head_seq,
        };
        let started = self.account.call_raw(|api, access| {
            let request = request.clone();
            async move { api.start_rotation(&access, vault, &request).await }
        })?;
        let rotation = match started {
            Ok(started) => started.rotation_id,
            Err(e) if e.code() == Some(ErrorCode::RotationOpen) => return Ok(Attempt::Open),
            Err(e) if e.code() == Some(ErrorCode::LogConflict) => return Ok(Attempt::Conflict),
            Err(e) => return Err(from_client(e, &host)),
        };
        let result = self.stage_and_commit(plan, rotation);
        if !matches!(result, Ok(Attempt::Rotated)) {
            // Best effort: an open rotation of ours would turn the next try
            // away for an hour.
            let _ = self.account.call_raw(|api, access| async move {
                api.abandon_rotation(&access, vault, rotation).await
            });
        }
        result
    }

    fn stage_and_commit(&self, plan: &Plan, rotation: Uuid) -> Result<Attempt, HaloError> {
        let (vault, host) = (self.vault, self.account.host());
        let mut only: Option<HashSet<Uuid>> = None;
        let (mut done, mut total) = (0, 0);
        // The plan's keys, plus a fresh one for each tainted credential that
        // arrived since (else it would keep, re-wrapped, the key the departed
        // could already open).
        let mut cks = plan.cks.clone();
        for attempt in 0..MAX_COMMIT_TRIES {
            let sealed = self.core.with_unlocked(|repo, _, credentials, _| {
                for id in credentials.keys() {
                    if plan.taint.covers(id) && !cks.contains_key(id) {
                        cks.insert(*id, VaultKey::generate());
                    }
                }
                repo.reseal_records_for_rotation(&plan.new_keys, &cks, only.as_ref())
                    .map_err(HaloError::from_repo)
            })?;
            // Only records the server has can be staged: one that was never
            // pushed goes out later, under the new key.
            let mut records: Vec<StagedRecord> = sealed
                .iter()
                .filter_map(|r| {
                    let from_seq = version_to_seq(r.from_version.as_deref());
                    (from_seq > 0).then(|| StagedRecord {
                        id: r.id.to_string(),
                        rtype: r.rtype.clone(),
                        schema: r.schema,
                        from_seq,
                        envelope: Blob(r.envelope.clone()),
                        deleted: false,
                    })
                })
                .collect();
            // Records the server named that are gone here: drop their copies.
            if let Some(ids) = &only {
                let kept: HashSet<Uuid> = sealed.iter().map(|r| r.id).collect();
                records.extend(
                    ids.iter()
                        .filter(|id| !kept.contains(id))
                        .map(|id| StagedRecord {
                            id: id.to_string(),
                            rtype: "node".into(),
                            schema: 1,
                            from_seq: 0,
                            envelope: Blob(Vec::new()),
                            deleted: true,
                        }),
                );
            }
            if attempt == 0 {
                total = records.len();
                self.progress(0, total);
            }

            let mut changed: Option<Vec<String>> = None;
            for batch in batches(records) {
                let staged = batch.len();
                let request = StageRequest { records: batch };
                let sent = self.account.call_raw(|api, access| {
                    let request = request.clone();
                    async move { api.stage_records(&access, vault, rotation, &request).await }
                })?;
                match sent {
                    Ok(()) => {
                        if attempt == 0 {
                            done += staged;
                            self.progress(done, total);
                        }
                    }
                    Err(e) if e.code() == Some(ErrorCode::ChangedSinceStage) => {
                        changed = Some(e.ids().map(<[String]>::to_vec).unwrap_or_default());
                        break;
                    }
                    Err(e) => return Err(from_client(e, &host)),
                }
            }
            #[cfg(test)]
            if let Some(hook) = lock(&self.account.follow().after_staging).take() {
                hook();
            }
            if changed.is_none() {
                // Nothing may move this vault between the commit and its
                // adoption but this thread.
                let key_lock = self.account.follow().key_lock(vault);
                let _held = lock(&key_lock);
                let request = CommitRotationRequest {
                    escrow: plan.escrow.clone(),
                    entries: plan
                        .entries
                        .iter()
                        .map(|e| Blob(e.to_bytes().to_vec()))
                        .collect(),
                    grants: plan.grants.clone(),
                };
                let sent = self.account.call_raw(|api, access| {
                    let request = request.clone();
                    async move {
                        api.commit_rotation(&access, vault, rotation, &request)
                            .await
                    }
                })?;
                match sent {
                    Ok(_) => {
                        self.progress(total, total);
                        self.adopt(plan, &cks);
                        return Ok(Attempt::Rotated);
                    }
                    Err(e) if e.code() == Some(ErrorCode::ChangedSinceStage) => {
                        changed = Some(e.ids().map(<[String]>::to_vec).unwrap_or_default());
                    }
                    Err(e) if e.code() == Some(ErrorCode::LogConflict) => {
                        return Ok(Attempt::Conflict)
                    }
                    Err(e) => return Err(from_client(e, &host)),
                }
            }
            // Records were pushed (or deleted) meanwhile: pull them, then
            // stage those again.
            let _ = self.account.pull_vault(&self.core);
            only = Some(
                changed
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|id| Uuid::parse_str(id).ok())
                    .collect(),
            );
        }
        Err(HaloError::new(
            ErrorKind::Unexpected,
            "The vault kept changing while its keys were being rotated. This is tried again later.",
            true,
        ))
    }

    /// The commit landed: fetch and verify what the server now holds, and move
    /// this device to it (with the fresh credential keys this rotation chose,
    /// which an All-scope grant doesn't carry). Failing here leaves the vault
    /// on its old keys for the follow pass the server's `rekeyed` starts.
    fn adopt(&self, plan: &Plan, cks: &HashMap<Uuid, VaultKey>) {
        let (vault, user) = (self.vault, self.account.user_id());
        let adopted = (|| {
            let me = self.account.keys_copy()?;
            let stored = self.core.stored_trust()?;
            let Fetched { verified, cache } =
                self.account
                    .fetch_trust(vault, &stored, Some(&self.core), &me)?;
            if verified.state.key_id != plan.new_keys.key_id {
                // Another rotation followed at once: the follow pass takes it.
                return Ok(false);
            }
            self.core.adopt_rekey(verified.keys, cks, &cache, user)?;
            Ok::<_, HaloError>(true)
        })();
        match adopted {
            Ok(true) => {
                self.account.with_driver(|d| {
                    d.repull(vault);
                    d.keys_changed(vault);
                });
            }
            Ok(false) => {}
            Err(e) => {
                if let (Some(problem), Some(l)) = (TrustProblem::of(&e), self.account.listener()) {
                    l.vault_trust_problem(self.entry_id.clone(), problem);
                }
            }
        }
    }
}

/// Splits records into staging requests of at most 200 records and
/// [`BATCH_BYTES`] of envelopes (a record bigger than that goes alone).
fn batches(records: Vec<StagedRecord>) -> Vec<Vec<StagedRecord>> {
    let mut out: Vec<Vec<StagedRecord>> = Vec::new();
    let mut bytes = 0;
    for record in records {
        let size = record.envelope.len();
        let fits = out
            .last()
            .is_some_and(|b| b.len() < MAX_BATCH_RECORDS && bytes + size <= BATCH_BYTES);
        if !fits {
            out.push(Vec::new());
            bytes = 0;
        }
        bytes += size;
        if let Some(batch) = out.last_mut() {
            batch.push(record);
        }
    }
    out
}

// --- following ------------------------------------------------------------------------

/// A shared-vault event arrived for `vault`: follow it on a thread (the
/// observer runs on the sync runtime and mustn't block). Events that arrive
/// before the pass starts are answered by that same pass.
pub(crate) fn follow_in_background(account: Arc<ServerAccount>, vault: Uuid, event: VaultEvent) {
    if let VaultEvent::Rekeyed { key_id } | VaultEvent::StaleKey { key_id } = event {
        let follow = account.follow();
        lock(&follow.needed)
            .entry(vault)
            .and_modify(|k| *k = (*k).max(key_id))
            .or_insert(key_id);
    }
    if !lock(&account.follow().queued).insert(vault) {
        return;
    }
    let queued = account.clone();
    if !spawn("halo-follow", move || follow(&account, vault)) {
        lock(&queued.follow().queued).remove(&vault);
    }
}

/// The stream became ready (the first connect or a reconnect). The server
/// doesn't keep events for a stream that is down, so a `members_changed` or
/// `rekeyed` sent meanwhile was lost: every shared vault that is open here is
/// followed as on `members_changed`, which also checks whether a rotation is
/// due. A locked vault is checked when it opens, and a legacy vault (no
/// member list yet) has no events to miss. Runs on a thread: the observer
/// mustn't block.
pub(crate) fn catch_up_in_background(account: Arc<ServerAccount>) {
    spawn("halo-catch-up", move || {
        for core in account.live_cores() {
            if core.state() != VaultState::Unlocked {
                continue;
            }
            let Some(vault) = core.header_vault_id() else {
                continue;
            };
            let shared = core.stored_trust().is_ok_and(|t| !t.log.is_empty());
            if shared {
                follow_in_background(account.clone(), vault, VaultEvent::MembersChanged);
                // A `pending_grants` event may have been lost as well.
                crate::server_grants::request(
                    &account,
                    vault,
                    crate::server_grants::Trigger::Event,
                );
            }
        }
    });
}

/// Follow passes that waited for the account's key pair run now.
pub(crate) fn resume_parked(account: &Arc<ServerAccount>) {
    let parked: Vec<Uuid> = lock(&account.follow().parked).drain().collect();
    for vault in parked {
        follow_in_background(account.clone(), vault, VaultEvent::MembersChanged);
    }
}

fn follow(account: &Arc<ServerAccount>, vault: Uuid) {
    lock(&account.follow().queued).remove(&vault);
    let Some(entry_id) = account.entry_for_vault(vault) else {
        return;
    };
    let key_lock = account.follow().key_lock(vault);
    let timing = account.timing();
    let mut delay = timing.backoff_initial;
    loop {
        let needed = lock(&account.follow().needed).remove(&vault);
        // The lock is held for one pass only, never while waiting to retry.
        let result = {
            let _held = lock(&key_lock);
            follow_once(account, vault, &entry_id, needed)
        };
        let Err(e) = result else {
            return;
        };
        if let Some(n) = needed {
            // Not judged: the next pass does it.
            lock(&account.follow().needed)
                .entry(vault)
                .and_modify(|k| *k = (*k).max(n))
                .or_insert(n);
        }
        if let Some(problem) = TrustProblem::of(&e) {
            if let Some(l) = account.listener() {
                l.vault_trust_problem(entry_id, problem);
            }
            return;
        }
        if e.kind() == ErrorKind::Locked {
            lock(&account.follow().parked).insert(vault);
            return;
        }
        if !is_retryable(&e) || !account.is_syncing(vault) {
            return;
        }
        std::thread::sleep(delay);
        delay = (delay * 2).min(timing.backoff_max);
    }
}

/// Whether two sets of keys are the same keys.
fn same_keys(a: &VaultKeys, b: &VaultKeys) -> bool {
    let same = |x: &VaultKey, y: &VaultKey| x.as_bytes() == y.as_bytes();
    let cak = match (&a.cak, &b.cak) {
        (None, None) => true,
        (Some((i, x)), Some((j, y))) => i == j && same(x, y),
        _ => false,
    };
    let pk = match (&a.pk, &b.pk) {
        (None, None) => true,
        (Some(x), Some(y)) => same(x, y),
        _ => false,
    };
    a.key_id == b.key_id
        && same(&a.vk, &b.vk)
        && cak
        && pk
        && a.cks.len() == b.cks.len()
        && a.cks
            .iter()
            .all(|(id, x)| b.cks.get(id).is_some_and(|y| same(x, y)))
}

/// One follow pass (see the module docs), with the vault's key lock held.
/// `needed` is the key generation a `rekeyed` event or a `stale_key` push
/// named, if any.
fn follow_once(
    account: &Arc<ServerAccount>,
    vault: Uuid,
    entry_id: &str,
    needed: Option<u32>,
) -> Result<(), HaloError> {
    let core = account.registry()?.core(entry_id.to_owned())?;
    if core.state() != VaultState::Unlocked {
        // A locked vault follows when it is opened (`ServerAccount::unlock_vault`).
        return Ok(());
    }
    let me = account.keys_copy()?;
    let user = account.user_id();
    let stored = core.stored_trust()?;
    let Fetched {
        verified, cache, ..
    } = account.fetch_trust(vault, &stored, Some(&core), &me)?;
    let held = core.server_keys()?;
    let role = verified.role;
    let keys = verified.keys;
    let generation = keys.key_id;
    let rekeyed = generation > held.key_id;
    if rekeyed {
        core.adopt_rekey(keys, &HashMap::new(), &cache, user)?;
        account.settle_coverage(&core, vault);
    } else {
        // The same generation (or, against the checkpoint, a lie about an
        // older one: refused): stored, with the keys swapped if the grant
        // changed, and a widened scope re-pulled.
        account.adopt_current(&core, vault, keys, &cache)?;
    }

    // Records under a generation the verified log never reached (a server
    // naming a key that can't exist) would pause the vault for good: the
    // problem is reported and the sync resumes with the keys held, the
    // records it can't open left aside.
    let bogus = needed.is_some_and(|n| n > generation);
    let repeat = {
        let mut ignored = lock(&account.follow().ignored);
        if bogus {
            ignored.insert(vault, generation) == Some(generation)
        } else {
            if ignored.get(&vault).is_some_and(|c| generation > *c) {
                ignored.remove(&vault);
            }
            false
        }
    };
    account.with_driver(|d| {
        if rekeyed {
            // Every `seq` is new after a rotation.
            d.repull(vault);
        }
        // Resumes a vault paused for keys it holds now (or, for a bogus
        // generation, ignores). A repeat of the same lie isn't resumed at
        // once, so a server can't spin the sync: it goes on at its next turn.
        if !repeat {
            d.keys_changed(vault);
        }
    });
    if let Some(l) = account.listener() {
        l.members_changed(entry_id.to_owned());
        if bogus {
            l.vault_trust_problem(entry_id.to_owned(), TrustProblem::KeysMismatch);
        }
    }
    if role == Role::Manager {
        rotate_in_background(account, entry_id);
    }
    Ok(())
}

// --- what the cursor has covered --------------------------------------------------------

/// Meta key: the [`Coverage`] the vault's sync cursor last advanced under.
pub(crate) const META_SERVER_COVERAGE: &str = "server_coverage";

/// Which credentials a member's keys can read: the CAK (every credential) or
/// the chosen credentials' keys. The server holds back what a member can't
/// read, so the sync cursor moves past it; when the coverage grows, the
/// cursor starts over (`ServerSync::repull`), whichever path first saw the
/// wider grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Coverage {
    pub(crate) cak: bool,
    pub(crate) cks: BTreeSet<Uuid>,
}

impl Coverage {
    pub(crate) fn of(keys: &VaultKeys) -> Self {
        Coverage {
            cak: keys.cak.is_some(),
            cks: keys.cks.keys().copied().collect(),
        }
    }

    /// `1 | 0` for the CAK, then each credential id (16 bytes, sorted).
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = vec![u8::from(self.cak)];
        for id in &self.cks {
            out.extend_from_slice(id.as_bytes());
        }
        out
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        let (flag, rest) = bytes.split_first()?;
        if *flag > 1 || rest.len() % 16 != 0 {
            return None;
        }
        Some(Coverage {
            cak: *flag == 1,
            cks: rest
                .chunks(16)
                .filter_map(|c| Uuid::from_slice(c).ok())
                .collect(),
        })
    }

    /// True when everything `other` reads is read by `self` too.
    pub(crate) fn covers(&self, other: &Coverage) -> bool {
        self.cak || (!other.cak && other.cks.is_subset(&self.cks))
    }
}

impl ServerAccount {
    /// Compares what the unlocked vault's keys cover now with what the sync
    /// cursor last advanced under (stored with the vault). Wider coverage
    /// re-pulls from the start and stores the new coverage once the driver
    /// has taken the request (without a running driver it is asked again at
    /// the next refresh); the same or narrower coverage is just stored. Call
    /// after any verified refresh has been adopted, with the key lock held.
    pub(crate) fn settle_coverage(&self, core: &HaloCore, vault: Uuid) {
        let Ok(keys) = core.server_keys() else {
            return;
        };
        let now = Coverage::of(&keys);
        let before = core
            .with_vault_store(|store| {
                store
                    .meta_get(META_SERVER_COVERAGE)
                    .map_err(HaloError::from_store)
            })
            .ok()
            .flatten()
            .flatten()
            .and_then(|b| Coverage::decode(&b));
        let settled = match before {
            Some(before) if before == now => return,
            Some(before) if !before.covers(&now) => {
                self.with_driver(|d| d.repull(vault)).unwrap_or(false)
            }
            // Nothing stored yet, or a narrowing: nothing new to see.
            _ => true,
        };
        if settled {
            let _ = core.set_meta(META_SERVER_COVERAGE, Some(&now.encode()));
        }
    }

    /// Moves the unlocked vault to a verified fetch of its own key generation
    /// (`keys` and `cache` from [`ServerAccount::fetch_trust`]; the caller
    /// holds the vault's key lock): the same keys are just cached, other keys
    /// of the same generation (a credential key added or taken away) replace
    /// the held ones, and the coverage is settled. A newer generation isn't
    /// touched ([`Adopted::Newer`]): the follow pass takes it with the rows.
    pub(crate) fn adopt_current(
        &self,
        core: &HaloCore,
        vault: Uuid,
        keys: VaultKeys,
        cache: &crate::server_trust::TrustCache,
    ) -> Result<Adopted, HaloError> {
        let held = core.server_keys()?;
        if keys.key_id < held.key_id {
            return Err(HaloError::log_mismatch());
        }
        if keys.key_id > held.key_id {
            return Ok(Adopted::Newer);
        }
        let user = self.user_id();
        if same_keys(&held, &keys) {
            core.save_trust_cache(cache, user)?;
        } else {
            core.update_server_keys(keys, cache, user)?;
        }
        self.settle_coverage(core, vault);
        Ok(Adopted::Current)
    }
}

/// What [`ServerAccount::adopt_current`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Adopted {
    /// The keys are the vault's current generation and were stored.
    Current,
    /// The server is on a newer generation than this device holds.
    Newer,
}

#[cfg(test)]
mod tests {
    use super::*;
    use halo_core_vault::UserKeyPair;
    use halo_vault_log::{genesis_entry, PublicKeys};

    fn key_pair() -> (UserKeyPair, PublicKeys) {
        let keys = UserKeyPair::generate();
        let p = keys.public();
        (
            keys,
            PublicKeys {
                x25519: p.x25519,
                ed25519: p.ed25519,
            },
        )
    }

    fn signed(keys: &UserKeyPair, unsigned: halo_vault_log::UnsignedEntry) -> LogEntry {
        let message = unsigned.signing_message().unwrap();
        unsigned.into_signed(keys.sign(&message)).unwrap()
    }

    /// ada (Manager) adds bob (Selected {a}), then widens him to {a, b}.
    fn log_of(vault: Uuid, ada: Uuid, bob: Uuid) -> (Vec<LogEntry>, UserKeyPair) {
        let (ada_keys, ada_pub) = key_pair();
        let (_, bob_pub) = key_pair();
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let commit = |id: Uuid| CkCommitment {
            credential_id: id,
            commitment: [id.as_u128() as u8; 32],
        };
        let genesis = signed(
            &ada_keys,
            genesis_entry(vault, 0, ada, ada_pub, 1, [1; 32], 2, [2; 32]),
        );
        let mut state = replay(vault, std::slice::from_ref(&genesis)).unwrap();
        let mut log = vec![genesis];
        for body in [
            EntryBody::Add {
                user: bob,
                keys: bob_pub,
                role: Role::Editor,
                scope: Scope::Selected(vec![a]),
                ck_commits: vec![commit(a)],
                via_rules: Vec::new(),
            },
            EntryBody::Change {
                user: bob,
                role: Role::Editor,
                scope: Scope::Selected(vec![a, b]),
                ck_commits: vec![commit(a), commit(b)],
                via_rules: Vec::new(),
            },
        ] {
            let entry = signed(&ada_keys, state.next_entry(ada, 0, body));
            state.apply(&entry).unwrap();
            log.push(entry);
        }
        (log, ada_keys)
    }

    #[test]
    fn exposure_follows_the_log_since_the_last_rotation() {
        let (vault, ada, bob) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let (log, ada_keys) = log_of(vault, ada, bob);
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let seen = exposure(vault, &log, &[]).unwrap();
        assert_eq!(seen.all, BTreeSet::from([ada]));
        assert_eq!(seen.selected[&bob], BTreeSet::from([a, b]));

        // Bob is removed by an entry about to be committed: his credentials
        // are tainted, and nobody else's.
        let state = replay(vault, &log).unwrap();
        let remove = signed(
            &ada_keys,
            state.next_entry(ada, 0, EntryBody::Remove { user: bob }),
        );
        let mut after = state.clone();
        after.apply(&remove).unwrap();
        let seen = exposure(vault, &log, std::slice::from_ref(&remove)).unwrap();
        assert_eq!(
            tainted(&seen, &after, false),
            Taint::Only(BTreeSet::from([a, b]))
        );
        // Still a member with the same scope: nothing is tainted.
        let seen = exposure(vault, &log, &[]).unwrap();
        assert_eq!(tainted(&seen, &state, false), Taint::Only(BTreeSet::new()));
        // The derived CAK taints everything, whoever stays.
        assert_eq!(tainted(&seen, &state, true), Taint::Everything);
    }

    #[test]
    fn a_departed_all_reader_taints_every_credential() {
        let (vault, ada, bob) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let (ada_keys, ada_pub) = key_pair();
        let (_, bob_pub) = key_pair();
        let genesis = signed(
            &ada_keys,
            genesis_entry(vault, 0, ada, ada_pub, 1, [1; 32], 2, [2; 32]),
        );
        let mut state = replay(vault, std::slice::from_ref(&genesis)).unwrap();
        let add = signed(
            &ada_keys,
            state.next_entry(
                ada,
                0,
                EntryBody::Add {
                    user: bob,
                    keys: bob_pub,
                    role: Role::Viewer,
                    scope: Scope::All,
                    ck_commits: vec![],
                    via_rules: Vec::new(),
                },
            ),
        );
        state.apply(&add).unwrap();
        let log = vec![genesis, add];
        let remove = signed(
            &ada_keys,
            state.next_entry(ada, 0, EntryBody::Remove { user: bob }),
        );
        let mut after = state.clone();
        after.apply(&remove).unwrap();
        let seen = exposure(vault, &log, std::slice::from_ref(&remove)).unwrap();
        assert_eq!(tainted(&seen, &after, false), Taint::Everything);
        // A narrowing counts the same as a removal.
        let narrow = signed(
            &ada_keys,
            state.next_entry(
                ada,
                0,
                EntryBody::Change {
                    user: bob,
                    role: Role::Viewer,
                    scope: Scope::None,
                    ck_commits: vec![],
                    via_rules: Vec::new(),
                },
            ),
        );
        let mut narrowed = state.clone();
        narrowed.apply(&narrow).unwrap();
        let mut log = log;
        log.push(narrow);
        let seen = exposure(vault, &log, &[]).unwrap();
        assert_eq!(tainted(&seen, &narrowed, false), Taint::Everything);
    }

    fn listed(user: Uuid, admin_removed: bool) -> halo_server_api::MemberOut {
        halo_server_api::MemberOut {
            user_id: user,
            username: "x".into(),
            role: halo_server_api::Role::Viewer,
            scope: halo_server_api::Scope::All,
            admin_removed,
            added_at: 0,
            via_rules: Vec::new(),
            removed_reason: None,
        }
    }

    /// The server's `admin_removed` is a claim: it names only members of the
    /// signed list, and never the signer.
    #[test]
    fn a_server_claim_that_the_signer_was_cut_off_names_nobody() {
        let (vault, ada, bob) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let (log, _) = log_of(vault, ada, bob);
        let state = replay(vault, &log).unwrap();
        let stranger = Uuid::new_v4();
        let members = [
            listed(ada, true),
            listed(bob, true),
            listed(stranger, true),
            listed(Uuid::new_v4(), false),
        ];
        // Ada signs: she is never in the list of who to remove, but the
        // claim is noticed; bob is a real member, a stranger isn't.
        assert_eq!(
            Departed::of(&members, &state, ada),
            Departed {
                users: vec![bob],
                claims_me: true
            }
        );
        // Marking only another member is the real administrator path.
        assert_eq!(
            Departed::of(&[listed(bob, true), listed(ada, false)], &state, ada),
            Departed {
                users: vec![bob],
                claims_me: false
            }
        );
        assert_eq!(
            Departed::of(&[listed(ada, true)], &state, ada),
            Departed {
                users: vec![],
                claims_me: true
            }
        );
    }

    /// Even if a caller named the signer, a rotation never signs their own
    /// removal; the other departed member's is signed.
    #[test]
    fn a_rotation_never_signs_the_managers_own_removal() {
        use crate::server_members_tests::{all, trio};
        let t = trio();
        t.add(&t.bob, crate::MemberRole::Editor, all()).unwrap();
        let fresh = t.m.refresh_unchecked().unwrap();
        let (ada, bob) = (t.ada.user_id(), t.bob.user_id());
        let plan = t.m.plan(&fresh, &[ada, bob]).unwrap();
        let kinds: Vec<_> = plan.entries.iter().map(|e| e.body().kind_name()).collect();
        assert_eq!(kinds, ["remove", "rotate"]);
        assert!(matches!(
            plan.entries[0].body(),
            EntryBody::Remove { user } if *user == bob
        ));
        // Only ada is left in the new grants, and ada is still a member.
        assert_eq!(plan.grants.len(), 1);
        assert_eq!(plan.grants[0].user_id, ada);
        let none = t.m.plan(&fresh, &[ada]).unwrap();
        assert_eq!(none.entries.len(), 1, "just the rotate");
    }

    #[test]
    fn coverage_round_trips_and_orders_by_what_it_reads() {
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let selected = |ids: &[Uuid]| Coverage {
            cak: false,
            cks: ids.iter().copied().collect(),
        };
        let all = Coverage {
            cak: true,
            cks: BTreeSet::new(),
        };
        for c in [&all, &selected(&[]), &selected(&[a, b])] {
            assert_eq!(Coverage::decode(&c.encode()).as_ref(), Some(c));
        }
        assert_eq!(Coverage::decode(&[]), None);
        assert_eq!(Coverage::decode(&[2]), None);
        assert_eq!(Coverage::decode(&[0, 1, 2, 3]), None);
        assert!(all.covers(&selected(&[a])));
        assert!(!selected(&[a, b]).covers(&all));
        assert!(selected(&[a, b]).covers(&selected(&[a])));
        assert!(!selected(&[a]).covers(&selected(&[a, b])));
        assert!(selected(&[a]).covers(&selected(&[])));
    }

    fn staged(id: usize, bytes: usize) -> StagedRecord {
        StagedRecord {
            id: format!("r{id}"),
            rtype: "node".into(),
            schema: 2,
            from_seq: 1,
            envelope: Blob(vec![0; bytes]),
            deleted: false,
        }
    }

    #[test]
    fn staging_batches_respect_the_record_and_byte_limits() {
        assert!(batches(Vec::new()).is_empty());
        let many: Vec<_> = (0..450).map(|i| staged(i, 10)).collect();
        let sizes: Vec<usize> = batches(many).iter().map(Vec::len).collect();
        assert_eq!(sizes, [200, 200, 50]);

        let big = BATCH_BYTES / 2 + 1;
        let sizes: Vec<usize> = batches(vec![staged(0, big), staged(1, big), staged(2, 5)])
            .iter()
            .map(Vec::len)
            .collect();
        assert_eq!(sizes, [1, 2], "the second big one starts a new batch");
        // One record over the limit still goes, alone.
        let sizes: Vec<usize> = batches(vec![staged(0, BATCH_BYTES + 1), staged(1, 5)])
            .iter()
            .map(Vec::len)
            .collect();
        assert_eq!(sizes, [1, 1]);
    }

    /// A `recover` and a `recovery_off` each make a rotation due until the
    /// next `rotate`; a `recovery_on` doesn't.
    #[test]
    fn recover_and_recovery_off_make_a_rotation_due() {
        let (vault, ada, bob) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let (log, ada_keys) = log_of(vault, ada, bob);
        assert!(!log_rotation_due(vault, &log));
        let (_, recovery) = key_pair();
        let (_, bob_new) = key_pair();
        let extend = |log: &[LogEntry], body: EntryBody| -> Vec<LogEntry> {
            let state = replay(vault, log).unwrap();
            let mut out = log.to_vec();
            out.push(signed(&ada_keys, state.next_entry(ada, 0, body)));
            out
        };
        let on = extend(&log, EntryBody::RecoveryOn { keys: recovery });
        assert!(!log_rotation_due(vault, &on));
        let off = extend(&on, EntryBody::RecoveryOff);
        assert!(log_rotation_due(vault, &off));
        let recovered = extend(
            &on,
            EntryBody::Recover {
                user: bob,
                keys: bob_new,
            },
        );
        assert!(log_rotation_due(vault, &recovered));
        // A rotation answers it.
        let rotated = extend(
            &recovered,
            EntryBody::Rotate {
                key_id: 2,
                vk_commit: [3; 32],
                cak_key_id: 3,
                cak_commit: [4; 32],
                members: vec![MemberCks {
                    user: bob,
                    ck_commits: vec![
                        CkCommitment {
                            credential_id: Uuid::from_u128(1),
                            commitment: [1; 32],
                        },
                        CkCommitment {
                            credential_id: Uuid::from_u128(2),
                            commitment: [2; 32],
                        },
                    ],
                }],
            },
        );
        assert!(!log_rotation_due(vault, &rotated));
    }
}

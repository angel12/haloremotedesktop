//! The holder pass (spec 2026-11-11 §5.4): a Recovery admin's app (or a
//! break-glass session) re-grants members whose reset a holder approved,
//! in every recoverable vault, through the vault's escrow.
//!
//! When it runs, like [`crate::server_grants`]'s fulfilment pass:
//!
//! - right after this device approves a request (on the caller's thread,
//!   [`run_held`]);
//! - when the server's `recovery_requests` or `pending_recovers` event
//!   arrives, and when the key pair unlocks — see [`request`]: on a thread
//!   of Halo's own, at most one pass per account, triggers in a burst
//!   answered by one pass ([`DEBOUNCE`]) and those that arrive while a pass
//!   runs by one more after it.
//!
//! For each `GET /recovery/pending` item the pass fetches the material and
//! checks, before it signs anything: the log verifies from genesis and its
//! `recovery_on` names this seed's key; the escrow opens to the keys the
//! log commits to (`EscrowMismatch` otherwise); the `key_reset` statement
//! is signed by this key and names the member and exactly the keys the
//! server now holds for them; each selected credential's key, opened from
//! its record with the escrowed CAK, matches the log's commitment. Then it
//! seals the VK and the CAK (scope All, a random CAK) or each live selected
//! credential's key to the new keys, signs `recover` as the recovery signer
//! and posts it; a `log_conflict` is retried from a fresh fetch (at most
//! [`MAX_ATTEMPTS`] times). Progress goes to
//! [`crate::ServerAccountListener::recovery_progress`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use halo_core_model::CREDENTIAL_KEYED_SCHEMA_VERSION;
use halo_core_store::{credential_key_from_envelope, RTYPE_CREDENTIAL};
use halo_core_vault::{
    commit_cak, commit_credential_key, commit_vault_key, open_escrow_cak, open_escrow_vault_key,
    seal_cak, seal_credential_key, seal_vault_key, CAK_DERIVED_KEY_ID,
};
use halo_server_api::{Blob, ErrorCode, GrantKeys, RecoverRequest, RecoveryMaterial, SealedCk};
use halo_vault_log::{replay, EntryBody, LogEntry, Scope, SignedKeyReset, RECOVERY_SIGNER};
use uuid::Uuid;

use crate::error::{ErrorKind, HaloError};
use crate::server_account::{from_client, ServerAccount};
use crate::server_members::sign;
use crate::server_recovery::{count, holder_call_raw, to_user, usable_seed, wire_keys, Usable};
use crate::server_rotation::is_retryable;
use crate::server_trust::now_secs;

/// How long a trigger waits for others to join it before the pass starts.
const DEBOUNCE: Duration = Duration::from_millis(150);

/// Attempts of one recover on `log_conflict`, and of a background pass that
/// fails with something worth retrying.
const MAX_ATTEMPTS: u32 = 4;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Waiting out the debounce.
    Queued,
    /// Running; `again` when a trigger came meanwhile.
    Running { again: bool },
}

/// An account's holder passes.
#[derive(Default)]
pub(crate) struct HolderPasses {
    phase: Mutex<Option<Phase>>,
    /// Held while a pass runs (and through an approval and its pass), so
    /// passes never overlap.
    running: Mutex<()>,
    /// Tests that look at pending recovers before a pass touches them.
    paused: AtomicBool,
}

impl HolderPasses {
    /// Held while a pass runs; an approval holds it through its own pass.
    pub(crate) fn run_lock(&self) -> MutexGuard<'_, ()> {
        lock(&self.running)
    }

    /// Stops passes from doing anything (tests).
    #[cfg(test)]
    pub(crate) fn pause(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
    }

    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }
}

/// Whether this account may be a holder now: flagged as a Recovery admin
/// (as the last token response said), or in a break-glass session. Routine
/// triggers skip everyone else.
fn may_hold(account: &ServerAccount) -> bool {
    account.flags().recovery_admin || account.with_recovery(|m| m.in_break_glass())
}

/// Asks for a holder pass when this account may be a holder (unlock, a
/// vault's `pending_recovers`).
pub(crate) fn request_if_holder(account: &Arc<ServerAccount>) {
    if may_hold(account) {
        request(account);
    }
}

/// Asks for a holder pass on a thread of its own. Returns at once; a pass
/// already queued or running absorbs the request (a running one is
/// followed by one more).
pub(crate) fn request(account: &Arc<ServerAccount>) {
    let passes = &account.follow().holders;
    if passes.is_paused() {
        return;
    }
    {
        let mut phase = lock(&passes.phase);
        match phase.as_mut() {
            Some(Phase::Queued) => return,
            Some(Phase::Running { again }) => {
                *again = true;
                return;
            }
            None => *phase = Some(Phase::Queued),
        }
    }
    if !spawn_loop(account) {
        *lock(&passes.phase) = None;
    }
}

fn spawn_loop(account: &Arc<ServerAccount>) -> bool {
    let worker = account.clone();
    std::thread::Builder::new()
        .name("halo-recovery".to_owned())
        .spawn(move || pass_loop(&worker))
        .is_ok()
}

/// Ends a pass, whether it returned or unwound; true when another is queued.
fn finish(account: &Arc<ServerAccount>) -> bool {
    let mut phase = lock(&account.follow().holders.phase);
    match phase.take() {
        Some(Phase::Running { again: true }) => {
            *phase = Some(Phase::Queued);
            true
        }
        _ => false,
    }
}

struct RunGuard<'a> {
    account: &'a Arc<ServerAccount>,
}

impl Drop for RunGuard<'_> {
    fn drop(&mut self) {
        // Only reached when the pass panicked: the queued pass (if any) gets
        // a thread of its own.
        if finish(self.account) && !spawn_loop(self.account) {
            *lock(&self.account.follow().holders.phase) = None;
        }
    }
}

fn pass_loop(account: &Arc<ServerAccount>) {
    loop {
        std::thread::sleep(DEBOUNCE);
        *lock(&account.follow().holders.phase) = Some(Phase::Running { again: false });
        let guard = RunGuard { account };
        run_in_background(account);
        std::mem::forget(guard);
        if !finish(account) {
            return;
        }
    }
}

/// One background pass, retried with backoff when it fails with something
/// worth retrying. What it refuses is not signed; the vault stays pending.
fn run_in_background(account: &ServerAccount) {
    let timing = account.timing();
    let mut delay = timing.backoff_initial;
    for attempt in 0..MAX_ATTEMPTS {
        let result = {
            let passes = &account.follow().holders;
            let _running = passes.run_lock();
            if passes.is_paused() {
                return;
            }
            pass(account)
        };
        match result {
            Ok(_) => return,
            Err(e) if !is_retryable(&e) || attempt + 1 == MAX_ATTEMPTS => return,
            Err(_) => {}
        }
        std::thread::sleep(delay);
        delay = (delay * 2).min(timing.backoff_max);
    }
}

/// A pass on the caller's thread, which holds [`HolderPasses::run_lock`]
/// (an approval). `Some` when a vault was refused: the error says the
/// request was approved and why vaults weren't recovered. A pass that
/// couldn't run to its end is left to the background passes.
pub(crate) fn run_held(account: &ServerAccount) -> Option<HaloError> {
    if account.follow().holders.is_paused() {
        return None;
    }
    match pass(account) {
        Ok(refused) => refused_error(&refused),
        Err(_) => {
            request(&account.handle());
            None
        }
    }
}

fn refused_error(refused: &[HaloError]) -> Option<HaloError> {
    let first = refused.first()?;
    let vaults = if refused.len() == 1 {
        "1 vault".to_owned()
    } else {
        format!("{} vaults", refused.len())
    };
    Some(HaloError::new(
        first.kind(),
        format!("The request was approved, but {vaults} couldn't be recovered: {first}"),
        false,
    ))
}

/// One pass over the pending recovers. `Ok` with the refusals when it ran
/// to its end.
fn pass(account: &ServerAccount) -> Result<Vec<HaloError>, HaloError> {
    let pending = match holder_call_raw(account, |api, access| async move {
        api.recovery_pending(&access).await
    })? {
        Ok(pending) => pending,
        // Not (or no longer) a holder, or nothing to hold.
        Err(e)
            if matches!(
                e.code(),
                Some(ErrorCode::NotRecoveryAdmin | ErrorCode::RecoveryNotSetUp)
            ) =>
        {
            return Ok(Vec::new())
        }
        Err(e) => return Err(from_client(e, &account.host())),
    };
    if pending.is_empty() {
        return Ok(Vec::new());
    }
    let current = usable_seed(account)?;
    let total = count(pending.len());
    progress(account, 0, total);
    let mut refused = Vec::new();
    let mut done = 0;
    for item in &pending {
        match recover_one(account, &current, item.vault_id, item.user_id) {
            Ok(Outcome::Posted | Outcome::Skipped) => {}
            Ok(Outcome::Refused(e)) => refused.push(e),
            Err(e) => {
                // Say it is over, whichever way it ended.
                progress(account, total, total);
                return Err(e);
            }
        }
        done += 1;
        progress(account, done, total);
    }
    Ok(refused)
}

fn progress(account: &ServerAccount, done: u32, total: u32) {
    if let Some(l) = account.listener() {
        l.recovery_progress(done, total);
    }
}

/// What a pass did with one pending recover.
enum Outcome {
    Posted,
    /// Nothing to do: done already, or no longer pending.
    Skipped,
    /// A check failed; nothing was posted.
    Refused(HaloError),
}

fn no_longer_pending(code: Option<ErrorCode>) -> bool {
    matches!(
        code,
        Some(ErrorCode::NoPendingRecover | ErrorCode::NotFound)
    )
}

/// Re-grants `user` in `vault`: fetch, check, seal, sign and post; a
/// `log_conflict` starts over from a fresh fetch.
fn recover_one(
    account: &ServerAccount,
    current: &Usable,
    vault: Uuid,
    user: Uuid,
) -> Result<Outcome, HaloError> {
    for _ in 0..MAX_ATTEMPTS {
        let material = match holder_call_raw(account, |api, access| async move {
            api.recovery_material(&access, vault, user).await
        })? {
            Ok(material) => material,
            Err(e) if no_longer_pending(e.code()) => return Ok(Outcome::Skipped),
            Err(e) => return Err(from_client(e, &account.host())),
        };
        let request = match recover_request(current, vault, user, &material) {
            Ok(Some(request)) => request,
            Ok(None) => return Ok(Outcome::Skipped),
            Err(e) => return Ok(Outcome::Refused(e)),
        };
        let posted = holder_call_raw(account, |api, access| {
            let request = request.clone();
            async move { api.post_recovery_recover(&access, vault, &request).await }
        })?;
        match posted {
            Ok(_) => return Ok(Outcome::Posted),
            Err(e) if e.code() == Some(ErrorCode::LogConflict) => continue,
            Err(e) if no_longer_pending(e.code()) => return Ok(Outcome::Skipped),
            Err(e) => return Err(from_client(e, &account.host())),
        }
    }
    Err(HaloError::new(
        ErrorKind::Unexpected,
        "The member list keeps changing. Try again.",
        true,
    ))
}

fn escrow_mismatch() -> HaloError {
    HaloError::new(
        ErrorKind::EscrowMismatch,
        "This vault's recovery copy doesn't match its signed member list.",
        false,
    )
}

fn bad_key_reset() -> HaloError {
    HaloError::new(
        ErrorKind::RecoveryKeyChanged,
        "The approval of this reset isn't signed by the recovery key, or names other keys.",
        false,
    )
}

/// The signed `recover` and the sealed grant for `user`, after every check
/// (see the module docs); `None` when they already have their new keys.
/// Pure: nothing is sent.
fn recover_request(
    current: &Usable,
    vault: Uuid,
    user: Uuid,
    material: &RecoveryMaterial,
) -> Result<Option<RecoverRequest>, HaloError> {
    let entries: Vec<LogEntry> = material
        .log
        .iter()
        .map(|b| LogEntry::from_bytes(b.as_bytes()))
        .collect::<Result<_, _>>()
        .map_err(|_| HaloError::log_mismatch())?;
    let state = replay(vault, &entries).map_err(|_| HaloError::log_mismatch())?;
    if state.recovery != Some(current.keys) {
        return Err(HaloError::new(
            ErrorKind::RecoveryKeyChanged,
            "This vault's member list doesn't name the server's current recovery key.",
            false,
        ));
    }

    let escrow = &material.escrow;
    if escrow.key_id != state.key_id || escrow.cak_key_id != state.cak_key_id {
        return Err(escrow_mismatch());
    }
    let pair = current.seed.key_pair();
    let vk = open_escrow_vault_key(&pair, vault, escrow.sealed_vk.as_bytes())
        .map_err(|_| escrow_mismatch())?;
    let cak = open_escrow_cak(&pair, vault, escrow.sealed_cak.as_bytes())
        .map_err(|_| escrow_mismatch())?;
    if commit_vault_key(&vk, vault, state.key_id) != state.vk_commit
        || commit_cak(&cak, vault, state.cak_key_id) != state.cak_commit
    {
        return Err(escrow_mismatch());
    }

    let new = wire_keys(&material.new_public_x25519, &material.new_public_ed25519)
        .ok_or_else(bad_key_reset)?;
    let reset =
        SignedKeyReset::from_bytes(material.key_reset.as_bytes()).map_err(|_| bad_key_reset())?;
    reset
        .verify(&current.keys.ed25519)
        .map_err(|_| bad_key_reset())?;
    if reset.statement.user_id != user || reset.statement.new != new {
        return Err(bad_key_reset());
    }

    let Some(member) = state.member(user) else {
        return Ok(None);
    };
    if member.keys == new {
        return Ok(None);
    }
    let to = to_user(&new);
    let mut grant = GrantKeys {
        user_id: user,
        wrapped_vk: Blob(seal_vault_key(&to, vault, user, &vk).map_err(HaloError::from_vault)?),
        wrapped_cak: None,
        wrapped_cks: Vec::new(),
    };
    match &member.scope {
        Scope::All => {
            if state.cak_key_id != CAK_DERIVED_KEY_ID {
                grant.wrapped_cak = Some(Blob(
                    seal_cak(&to, vault, user, &cak).map_err(HaloError::from_vault)?,
                ));
            }
        }
        Scope::None => {}
        Scope::Selected(ids) => {
            // Only live credentials are served, and only theirs are needed.
            for record in &material.credentials {
                let Ok(id) = Uuid::parse_str(&record.id) else {
                    continue;
                };
                if record.deleted
                    || !ids.contains(&id)
                    || grant.wrapped_cks.iter().any(|c| c.credential_id == id)
                {
                    continue;
                }
                if record.rtype != RTYPE_CREDENTIAL
                    || record.schema != CREDENTIAL_KEYED_SCHEMA_VERSION
                {
                    return Err(escrow_mismatch());
                }
                let ck = credential_key_from_envelope(
                    record.envelope.as_bytes(),
                    id,
                    state.cak_key_id,
                    &cak,
                )
                .map_err(|_| escrow_mismatch())?;
                let committed = member
                    .ck_commits
                    .iter()
                    .find(|c| c.credential_id == id)
                    .map(|c| c.commitment);
                if committed != Some(commit_credential_key(&ck, vault, id)) {
                    return Err(escrow_mismatch());
                }
                grant.wrapped_cks.push(SealedCk {
                    credential_id: id,
                    sealed: Blob(
                        seal_credential_key(&to, vault, user, id, &ck)
                            .map_err(HaloError::from_vault)?,
                    ),
                });
            }
        }
    }

    let entry = sign(
        &pair,
        state.next_entry(
            RECOVERY_SIGNER,
            now_secs(),
            EntryBody::Recover { user, keys: new },
        ),
    )?;
    // Never posted unless the log itself would take it.
    let mut after = state.clone();
    after.apply(&entry).map_err(|_| HaloError::log_mismatch())?;
    Ok(Some(RecoverRequest {
        entry: Blob(entry.to_bytes().to_vec()),
        grant,
    }))
}

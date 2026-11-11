//! Fulfilling pending group grants on a Manager's device (LDAP spec §5.4,
//! §7.1).
//!
//! A directory user a group rule admits has no keys sealed to them until a
//! Manager's app signs the `add` (or a `change` for a member whose result of
//! the rules moved). The server only lists them (`GET /pending-grants`) and
//! checks the entry it is given; it can't seal anything. So each Manager
//! device, with the vault unlocked, runs a *fulfilment pass*:
//!
//! - when the server's `pending_grants` event arrives, when a Manager unlocks
//!   the vault, after each pull of a vault with rules, when the stream
//!   reconnects, and after a rotation (a member it removed may be waiting to
//!   be granted again) — see [`request`];
//! - on a thread of Halo's own (never the caller's, never inside a listener
//!   callback), at most one pass per vault and account; triggers that arrive
//!   in a burst are answered by one pass ([`DEBOUNCE`]), those that arrive
//!   while a pass runs by one more after it;
//! - stopping when the account locks, signs out or stops syncing the vault.
//!
//! The server's list is a hint. For every grant the device checks, against
//! the *verified* log, before it signs anything: the user's keys against
//! their pin (a changed key refuses); every cited rule is live in the log;
//! the role and scope are exactly [`rule_result`] of those rules; never a
//! Manager; a member already present is rule-managed and not a Manager and
//! keeps the keys the log pinned; and, for a Selected scope, this device can
//! open every credential it names (the log needs a key commitment for each).
//! What fails a check is reported ([`ServerAccountListener::group_grant_refused`])
//! and nothing is signed. The entry is the slice 3 `add` / `change`
//! ([`VaultMembers::grant_step`]: same sealing, commitments, signing) with
//! `via_rules` naming the rules.
//!
//! A member another Manager already fulfilled is skipped silently, and so is
//! one the server shows as departed (the rotation that removes them runs
//! first and a pass follows it, which then adds them with their new result).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use halo_server_api::PendingGrantOut;
use halo_vault_log::{replay, rule_result, Checkpoint, PublicKeys, Role, Scope};
use uuid::Uuid;

use crate::error::{ErrorKind, HaloError};
use crate::halo_core::VaultState;
use crate::server_account::{ServerAccount, ServerStatus};
use crate::server_members::{Fresh, Grant, Step, VaultMembers};
use crate::server_rotation::{is_retryable, TrustProblem};
use crate::server_trust::PinCheck;

/// How long a trigger waits for others to join it before the pass starts.
const DEBOUNCE: Duration = Duration::from_millis(150);

/// Most refusals announced by one pass; the rest are counted in one more.
const MAX_REFUSAL_NOTICES: usize = 5;

/// Attempts of one pass when it fails with something worth retrying.
const MAX_ATTEMPTS: u32 = 4;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What asked for a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trigger {
    /// The server said there are pending grants (or an event may have been
    /// lost): look whenever this device manages the vault.
    Event,
    /// Routine moments (unlock, a pull, a rotation's end): look only when the
    /// cached log holds a live rule, so a vault without rules costs nothing.
    Routine,
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    /// Waiting out the debounce.
    Queued { event: bool },
    /// Running; `again` is set when a trigger came meanwhile (with whether
    /// any of those was an event).
    Running { again: Option<bool> },
}

/// An account's fulfilment passes in flight.
#[derive(Default)]
pub(crate) struct GrantPasses {
    phases: Mutex<HashMap<Uuid, Phase>>,
    /// Refusals already reported per vault: `(user, reason)`, so a grant that
    /// stays pending is not announced again at every pass.
    reported: Mutex<HashMap<Uuid, HashSet<(Uuid, String)>>>,
    /// The verified log head each vault had when a pass last ran to its end
    /// with nothing left undecided: routine triggers skip a vault whose head
    /// is still this one.
    heads: Mutex<HashMap<Uuid, Checkpoint>>,
    /// Passes that got past the cheap checks (tests).
    #[cfg(test)]
    pub(crate) runs: std::sync::atomic::AtomicUsize,
    /// Tests that look at the pending grants before a pass touches them.
    #[cfg(test)]
    paused: std::sync::atomic::AtomicBool,
}

impl GrantPasses {
    #[cfg(test)]
    pub(crate) fn pause(&self, paused: bool) {
        self.paused
            .store(paused, std::sync::atomic::Ordering::SeqCst);
    }

    /// Pauses the passes and waits until none is queued or running (one
    /// already running can't be stopped, and a queued one then does nothing).
    #[cfg(test)]
    pub(crate) fn pause_and_drain(&self) {
        self.pause(true);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !lock(&self.phases).is_empty() {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for the passes to drain"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn is_paused(&self) -> bool {
        #[cfg(test)]
        {
            self.paused.load(std::sync::atomic::Ordering::SeqCst)
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    /// No pass is queued or running for `vault` (tests).
    #[cfg(test)]
    pub(crate) fn idle(&self, vault: Uuid) -> bool {
        !lock(&self.phases).contains_key(&vault)
    }
}

/// Asks for a fulfilment pass of `vault`, on a thread of its own. Returns at
/// once; a pass already queued or running absorbs the request (a running one
/// is followed by one more).
pub(crate) fn request(account: &Arc<ServerAccount>, vault: Uuid, trigger: Trigger) {
    let passes = &account.follow().grants;
    if passes.is_paused() {
        return;
    }
    let event = trigger == Trigger::Event;
    {
        let mut phases = lock(&passes.phases);
        match phases.get_mut(&vault) {
            Some(Phase::Queued { event: e }) => {
                *e |= event;
                return;
            }
            Some(Phase::Running { again }) => {
                *again = Some(again.unwrap_or(false) | event);
                return;
            }
            None => {
                phases.insert(vault, Phase::Queued { event });
            }
        }
    }
    if !spawn_loop(account, vault) {
        lock(&passes.phases).remove(&vault);
    }
}

fn spawn_loop(account: &Arc<ServerAccount>, vault: Uuid) -> bool {
    let worker = account.clone();
    std::thread::Builder::new()
        .name("halo-grants".to_owned())
        .spawn(move || pass_loop(&worker, vault))
        .is_ok()
}

/// Ends a pass, whether `run` returned or unwound: the vault's phase is
/// cleared (so a panic can't leave it looking busy for good), and a trigger
/// that came meanwhile gets its pass. Returns whether one is queued.
fn finish(account: &Arc<ServerAccount>, vault: Uuid) -> bool {
    let mut phases = lock(&account.follow().grants.phases);
    match phases.remove(&vault) {
        Some(Phase::Running { again: Some(event) }) => {
            phases.insert(vault, Phase::Queued { event });
            true
        }
        _ => false,
    }
}

struct RunGuard<'a> {
    account: &'a Arc<ServerAccount>,
    vault: Uuid,
}

impl Drop for RunGuard<'_> {
    fn drop(&mut self) {
        // Only reached with work queued when the pass panicked: the loop's
        // thread is unwinding, so the queued pass gets a thread of its own.
        if finish(self.account, self.vault) && !spawn_loop(self.account, self.vault) {
            lock(&self.account.follow().grants.phases).remove(&self.vault);
        }
    }
}

fn pass_loop(account: &Arc<ServerAccount>, vault: Uuid) {
    let passes = &account.follow().grants;
    loop {
        std::thread::sleep(DEBOUNCE);
        let event = {
            let mut phases = lock(&passes.phases);
            let event = match phases.get(&vault) {
                Some(Phase::Queued { event }) => *event,
                _ => true,
            };
            phases.insert(vault, Phase::Running { again: None });
            event
        };
        let guard = RunGuard { account, vault };
        run(account, vault, event);
        std::mem::forget(guard);
        if !finish(account, vault) {
            return;
        }
    }
}

/// One pass with its cheap checks and its retries.
fn run(account: &Arc<ServerAccount>, vault: Uuid, event: bool) {
    if account.follow().grants.is_paused() {
        return;
    }
    let Some(entry_id) = account.entry_for_vault(vault) else {
        return;
    };
    let Some(core) = account
        .registry()
        .ok()
        .and_then(|r| r.core(entry_id.clone()).ok())
    else {
        return;
    };
    if core.state() != VaultState::Unlocked {
        return;
    }
    let managed = core
        .stored_trust()
        .ok()
        .and_then(|t| replay(vault, &t.log).ok())
        .filter(|s| s.is_manager(account.user_id()));
    let Some(state) = managed else {
        return;
    };
    if !event && state.rules.is_empty() {
        return;
    }
    // Nothing in the log moved since a pass last settled everything it saw,
    // and no `pending_grants` event came: nothing new to look at.
    if !event && lock(&account.follow().grants.heads).get(&vault) == Some(&state.checkpoint()) {
        return;
    }
    #[cfg(test)]
    account
        .follow()
        .grants
        .runs
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let Ok(members) = account.vault_members(entry_id.clone()) else {
        return;
    };
    let timing = account.timing();
    let mut delay = timing.backoff_initial;
    for attempt in 0..MAX_ATTEMPTS {
        if !members.still_running() {
            return;
        }
        let Err(e) = members.fulfil_pending() else {
            return;
        };
        if let Some(problem) = TrustProblem::of(&e) {
            if let Some(l) = account.listener() {
                l.vault_trust_problem(entry_id, problem);
            }
            return;
        }
        if !is_retryable(&e) || attempt + 1 == MAX_ATTEMPTS {
            return;
        }
        std::thread::sleep(delay);
        delay = (delay * 2).min(timing.backoff_max);
    }
}

/// What a pass did with one pending grant.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// An entry was posted.
    Posted,
    /// Nothing to do (fulfilled already).
    Skipped,
    /// Can't be decided yet (this device hasn't finished syncing): the next
    /// pass looks again.
    Deferred,
    /// Not fulfilled, and why.
    Refused(String),
}

/// What the checks decided for one grant.
pub(crate) enum Verdict {
    Refuse(String),
    Skip,
    /// Can't be decided yet.
    Defer,
    Go {
        keys: PublicKeys,
        role: Role,
        scope: Scope,
        via: Vec<Uuid>,
        adding: bool,
    },
}

fn role_of(role: halo_server_api::Role) -> Role {
    match role {
        halo_server_api::Role::Viewer => Role::Viewer,
        halo_server_api::Role::Editor => Role::Editor,
        halo_server_api::Role::Manager => Role::Manager,
    }
}

/// The log's canonical form of the server's scope.
fn scope_of(scope: &halo_server_api::Scope) -> Scope {
    match scope {
        halo_server_api::Scope::All => Scope::All,
        halo_server_api::Scope::None => Scope::None,
        halo_server_api::Scope::Selected(ids) => {
            let mut ids = ids.clone();
            ids.sort_unstable();
            ids.dedup();
            Scope::Selected(ids)
        }
    }
}

fn key_bytes(blob: &halo_server_api::Blob) -> Option<[u8; 32]> {
    blob.as_bytes().try_into().ok()
}

fn refuse(reason: &str) -> Result<Verdict, HaloError> {
    Ok(Verdict::Refuse(reason.to_owned()))
}

impl VaultMembers {
    /// Whether this device should go on with a pass: the account's keys are
    /// unlocked, the vault is open and still syncing.
    fn still_running(&self) -> bool {
        self.account.keys_copy().is_ok()
            && self.account.is_syncing(self.vault)
            && self.core.state() == VaultState::Unlocked
    }

    /// Checks one pending grant against the verified vault (see the module
    /// docs). Pure but for pinning the user's keys.
    pub(crate) fn judge(
        &self,
        fresh: &Fresh,
        grant: &PendingGrantOut,
    ) -> Result<Verdict, HaloError> {
        let user = grant.user_id;
        if user == self.my_id() {
            return Ok(Verdict::Skip);
        }
        let mut via = grant.rule_ids.clone();
        via.sort_unstable();
        via.dedup();
        let mut rules = Vec::new();
        for id in &via {
            match fresh.state.rules.get(id) {
                Some(rule) => rules.push(rule),
                None => return refuse("It names group rules this vault doesn't have."),
            }
        }
        let Some((role, scope)) = rule_result(rules) else {
            return refuse("It names group rules this vault doesn't have.");
        };
        if role == Role::Manager {
            return refuse("It would make someone a Manager.");
        }
        if role_of(grant.role) != role || scope_of(&grant.scope) != scope {
            return refuse("It asks for more access than the vault's group rules give.");
        }
        let (Some(x25519), Some(ed25519)) = (
            key_bytes(&grant.public_x25519),
            key_bytes(&grant.public_ed25519),
        ) else {
            return refuse("The server's keys for that person can't be used.");
        };
        let keys = PublicKeys { x25519, ed25519 };

        let member = fresh.state.member(user);
        if let Some(m) = member {
            if m.role == Role::Manager {
                return refuse("It would make someone a Manager.");
            }
            if !m.rule_managed() {
                return refuse("It asks for more access than the vault's group rules give.");
            }
            let mut held = m.via_rules.clone();
            held.sort_unstable();
            if m.role == role && m.scope == scope && held == via {
                // Another Manager got there first.
                return Ok(Verdict::Skip);
            }
            if m.keys != keys {
                return refuse("That person's key changed.");
            }
        }

        if let Scope::Selected(ids) = &scope {
            // The log needs a commitment for each credential: this device must
            // hold their keys. Ones the member already holds are left to the
            // sealing (a deleted one gets a key nobody uses).
            let kept: &[Uuid] = match member.map(|m| &m.scope) {
                Some(Scope::Selected(kept)) => kept,
                _ => &[],
            };
            let wanted: Vec<Uuid> = ids
                .iter()
                .filter(|id| !kept.contains(id))
                .copied()
                .collect();
            let openable = self
                .core
                .with_unlocked(|repo, _, _, _| Ok(repo.credential_keys(&wanted).is_ok()))?;
            if !openable {
                // A credential this device hasn't pulled yet isn't a reason to
                // tell anyone: decided once the vault is in sync.
                if self.account.vault_status(self.entry_id.clone()) != Some(ServerStatus::Synced) {
                    return Ok(Verdict::Defer);
                }
                return refuse("A credential in this rule can't be opened on this device.");
            }
        }
        // Last, so a grant refused for any other reason leaves no pin behind.
        let pins = self.account.pins()?;
        let seen = BTreeMap::from([(user, keys)]);
        let names = HashMap::from([(user, grant.username.clone())]);
        if pins.observe_all(&seen, &names)?.get(&user) == Some(&PinCheck::Changed) {
            return refuse("That person's key changed.");
        }
        Ok(Verdict::Go {
            keys,
            role,
            scope,
            via,
            adding: member.is_none(),
        })
    }

    /// Fulfils one grant: checks it against a fresh, verified vault, signs the
    /// entry and posts it; a `log_conflict` is retried from a fresh fetch
    /// (so a grant another Manager fulfilled meanwhile ends as a skip).
    fn fulfil_one(&self, grant: &PendingGrantOut) -> Result<Outcome, HaloError> {
        let refused: RefCell<Option<String>> = RefCell::new(None);
        let deferred = Cell::new(false);
        let lost_role = Cell::new(false);
        let posted = self.mutate(|fresh| {
            *refused.borrow_mut() = None;
            deferred.set(false);
            if let Err(e) = self.require_manager(fresh) {
                lost_role.set(true);
                return Err(e);
            }
            match self.judge(fresh, grant)? {
                Verdict::Skip => Ok(Step::Nothing),
                Verdict::Defer => {
                    deferred.set(true);
                    Ok(Step::Nothing)
                }
                Verdict::Refuse(reason) => {
                    *refused.borrow_mut() = Some(reason);
                    Ok(Step::Nothing)
                }
                Verdict::Go {
                    keys,
                    role,
                    scope,
                    via,
                    adding,
                } => self.grant_step(
                    fresh,
                    Grant {
                        user: grant.user_id,
                        keys,
                        role,
                        scope,
                        adding,
                        via_rules: via,
                    },
                ),
            }
        });
        match posted {
            Ok(true) => Ok(Outcome::Posted),
            Ok(false) => Ok(match refused.take() {
                Some(reason) => Outcome::Refused(reason),
                None if deferred.get() => Outcome::Deferred,
                None => Outcome::Skipped,
            }),
            // The server checks every fulfilment against its own computation
            // and said no.
            Err(e) if e.kind() == ErrorKind::NotAllowed && !lost_role.get() => Ok(
                Outcome::Refused("The server refused this grant.".to_owned()),
            ),
            Err(e) if e.kind() == ErrorKind::NotAllowed => Err(e),
            // Something about the grant itself that retrying won't change.
            Err(e)
                if !is_retryable(&e)
                    && !matches!(
                        e.kind(),
                        ErrorKind::Locked | ErrorKind::SignedOut | ErrorKind::NotFound
                    )
                    && TrustProblem::of(&e).is_none() =>
            {
                Ok(Outcome::Refused(
                    "Halo couldn't sign this grant.".to_owned(),
                ))
            }
            Err(e) => Err(e),
        }
    }

    /// One fulfilment pass on this thread: every pending grant the server
    /// lists, checked and fulfilled or refused. `Ok` when the pass ran to its
    /// end; an error (retryable or not) when it could not.
    pub(crate) fn fulfil_pending(&self) -> Result<(), HaloError> {
        let fresh = self.refresh()?;
        if !fresh.state.is_manager(self.my_id()) {
            return Ok(());
        }
        let head = fresh.state.checkpoint();
        let vault = self.vault;
        let passes = &self.account.follow().grants;
        let pending = match self
            .account
            .call(|api, access| async move { api.pending_grants(&access, vault).await })
        {
            Ok(listed) => listed.pending,
            // The server doesn't see a Manager here (yet).
            Err(e) if e.kind() == ErrorKind::NotAllowed => return Ok(()),
            Err(e) => return Err(e),
        };
        if pending.is_empty() {
            lock(&passes.reported).remove(&vault);
            lock(&passes.heads).insert(vault, head);
            return Ok(());
        }
        let listed = self
            .account
            .call(|api, access| async move { api.members(&access, vault).await })?;
        let departed: HashSet<Uuid> = listed
            .members
            .iter()
            .filter(|m| m.admin_removed)
            .map(|m| m.user_id)
            .collect();
        let todo: Vec<&PendingGrantOut> = pending
            .iter()
            .filter(|g| !departed.contains(&g.user_id))
            .collect();
        // Departed members wait for their rotation; deferred grants for a sync.
        let mut settled = todo.len() == pending.len();

        let mut remaining = u32::try_from(todo.len()).unwrap_or(u32::MAX);
        let counted = remaining > 0;
        if counted {
            self.grants_progress(remaining);
        }
        let mut refusals: Vec<(Uuid, String, String)> = Vec::new();
        let mut posted = false;
        let mut result = Ok(());
        for grant in todo {
            if !self.still_running() {
                result = Err(HaloError::new(
                    ErrorKind::Locked,
                    "The vault was locked.",
                    false,
                ));
                break;
            }
            match self.fulfil_one(grant) {
                Ok(Outcome::Posted) => posted = true,
                Ok(Outcome::Skipped) => {}
                Ok(Outcome::Deferred) => settled = false,
                Ok(Outcome::Refused(reason)) => {
                    refusals.push((grant.user_id, grant.username.clone(), reason));
                }
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
            remaining = remaining.saturating_sub(1);
            if remaining > 0 {
                self.grants_progress(remaining);
            }
        }
        // Say it is done, whichever way it ended.
        if counted {
            self.grants_progress(0);
        }
        if posted {
            if let Some(l) = self.account.listener() {
                l.members_changed(self.entry_id.clone());
            }
        }
        // What was refused is reported even when the pass ended early. A pass
        // that ran to its end replaces the remembered refusals (a grant no
        // longer refused can be refused again later); an aborted one adds.
        let now: HashSet<(Uuid, String)> =
            refusals.iter().map(|(u, _, r)| (*u, r.clone())).collect();
        let before = {
            let mut reported = lock(&passes.reported);
            if result.is_ok() {
                reported.insert(vault, now).unwrap_or_default()
            } else {
                let held = reported.entry(vault).or_default();
                let before = held.clone();
                held.extend(now);
                before
            }
        };
        let fresh_refusals: Vec<(Uuid, String, String)> = refusals
            .into_iter()
            .filter(|(u, _, r)| !before.contains(&(*u, r.clone())))
            .collect();
        if let Some(l) = self.account.listener() {
            let more = fresh_refusals.len().saturating_sub(MAX_REFUSAL_NOTICES);
            for (_, name, reason) in fresh_refusals.into_iter().take(MAX_REFUSAL_NOTICES) {
                l.group_grant_refused(self.entry_id.clone(), name, reason);
            }
            if more > 0 {
                l.group_grant_refused(
                    self.entry_id.clone(),
                    String::new(),
                    format!("…and {more} more group grants were refused."),
                );
            }
        }
        if result.is_ok() && settled {
            // Remember where the log stood when everything was decided, after
            // this pass's own entries.
            let head = if posted {
                self.refresh_unchecked()
                    .map_or(head, |f| f.state.checkpoint())
            } else {
                head
            };
            lock(&passes.heads).insert(vault, head);
        }
        result
    }

    fn grants_progress(&self, adding: u32) {
        if let Some(l) = self.account.listener() {
            l.group_grants_progress(self.entry_id.clone(), adding);
        }
    }
}

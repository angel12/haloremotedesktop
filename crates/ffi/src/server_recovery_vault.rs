//! A vault's admin recovery from its Managers' apps (spec 2026-11-11 §3.5,
//! §4.4, §4.5, §8.1): the escrow, turning recovery on and off, and moving a
//! vault to a replaced recovery key.
//!
//! # Escrow
//!
//! While a vault's verified log has recovery on, the server keeps its Vault
//! Key and CAK sealed to the recovery key the log names, at the log's current
//! `key_id` and `cak_key_id`. A Manager's app sends it with every
//! `recovery_on` it signs and with every rotation commit
//! ([`crate::server_rotation`]); `recovery_off` makes the server drop it.
//!
//! # Which key a Manager writes
//!
//! A `recovery_on` names the server's current recovery key, and only when
//! this device trusts it ([`server_key`]: the pin, or reached from the pin
//! through signed successors, or pinned now on first sight). Members accept
//! whatever key a Manager signed into the log (it pins on first sight there,
//! [`crate::server_trust::verify`]); the check is on the write side.
//!
//! # At a Manager's open
//!
//! After a Manager unlocks a vault, a pass on a thread of its own
//! ([`check_in_background`]) looks at the vault's verified log and the
//! server's recovery key:
//!
//! - **never set** (no `recovery_on` or `recovery_off` ever): recovery is
//!   turned on with the escrow, and the listener hears `recovery_turned_on`
//!   once per vault on this device (remembered in the vault's meta);
//! - **on, under a key signed successors lead from to the server's:** a
//!   `recovery_on` naming the current key with a fresh escrow
//!   (`PUT /vaults/{v}/escrow`). A vault never moves back: when the server
//!   serves a key the vault's own doesn't lead to, nothing is written (and
//!   when the vault's key is newer than this device's pin, the pin moves up
//!   to it);
//! - **a key this device can't trust** (no successor chain from the pin, or
//!   from the vault's key): nothing is written and the listener hears
//!   `recovery_key_changed` until a Manager compares its fingerprint and
//!   confirms it ([`VaultMembers::trust_new_recovery_key`], bound to that
//!   fingerprint);
//! - **off:** never turned on again by itself.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use halo_core_vault::{seal_escrow_cak, seal_escrow_vault_key, UserKeyPair, VaultKey};
use halo_server_api::{AppendLogRequest, Blob, Escrow, PutEscrow};
use halo_vault_log::{follow_successors, replay, EntryBody, LogEntry, PublicKeys, SignedSuccessor};
use uuid::Uuid;

use crate::error::{ErrorKind, HaloError};
use crate::server_account::ServerAccount;
use crate::server_members::{sign, Fresh, Posting, RotationReason, Step, VaultMembers};
use crate::server_recovery::{
    check_pin, fetch_server_key, fingerprint_of, key_changed, not_set_up, reaches, server_key,
    to_user,
};
use crate::server_trust::{now_secs, refuses_vault};

/// Meta key: present once this device told the listener the vault was
/// turned recoverable by itself (`recovery_turned_on`).
pub(crate) const META_RECOVERY_NOTICE: &str = "server_recovery_notice";

// --- what Swift sees -------------------------------------------------------------

/// Whether a vault is recoverable by the server's Recovery admins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum VaultRecoveryState {
    /// "Recoverable by admins".
    On,
    /// "Not recoverable": a Manager turned it off (never turned on again by
    /// itself).
    Off,
    /// Never turned on or off: a Manager's app turns it on at its next open
    /// once the server has a recovery key.
    NotSet,
}

/// A vault's recovery switch as its verified member list says.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct VaultRecovery {
    /// On, off, or never set.
    pub state: VaultRecoveryState,
    /// The fingerprint (six groups of five digits) of the recovery key the
    /// log names while on.
    pub fingerprint: Option<String>,
}

// --- the escrow --------------------------------------------------------------------

/// `vk` (generation `key_id`) and `cak` (generation `cak_key_id`) of `vault`
/// sealed to the recovery key `to`.
pub(crate) fn escrow_of(
    vault: Uuid,
    to: &PublicKeys,
    key_id: u32,
    vk: &VaultKey,
    cak_key_id: u32,
    cak: &VaultKey,
) -> Result<Escrow, HaloError> {
    let to = to_user(to);
    Ok(Escrow {
        key_id,
        cak_key_id,
        sealed_vk: Blob(seal_escrow_vault_key(&to, vault, vk).map_err(HaloError::from_vault)?),
        sealed_cak: Blob(seal_escrow_cak(&to, vault, cak).map_err(HaloError::from_vault)?),
    })
}

/// The escrow of the unlocked vault's current keys (those the log commits
/// to: `fresh` comes from [`VaultMembers::refresh`]).
fn escrow_now(fresh: &Fresh, to: &PublicKeys) -> Result<Escrow, HaloError> {
    let state = &fresh.state;
    let (_, cak) = fresh
        .keys
        .cak
        .as_ref()
        .filter(|(id, _)| *id == state.cak_key_id)
        .ok_or_else(|| {
            HaloError::new(
                ErrorKind::Invalid,
                "The vault's keys changed meanwhile. Try again.",
                true,
            )
        })?;
    escrow_of(
        state.vault_id,
        to,
        state.key_id,
        &fresh.keys.vk,
        state.cak_key_id,
        cak,
    )
}

// --- a new vault -------------------------------------------------------------------

/// Right after `POST /vaults`: when the server has a recovery key this device
/// trusts, appends `recovery_on` naming it with the escrow of `vk` (key 1)
/// and `cak` (CAK key 2) on top of `log` (the genesis). Returns the entry
/// when the server took it. Best effort: any failure leaves the vault
/// without recovery, and the next open of a Manager turns it on.
pub(crate) fn on_at_creation(
    account: &ServerAccount,
    me: &UserKeyPair,
    log: &[LogEntry],
    vk: &VaultKey,
    cak: &VaultKey,
) -> Option<LogEntry> {
    let server = server_key(account).ok()??;
    if !server.trusted {
        return None;
    }
    let genesis = log.first()?;
    let state = replay(genesis.vault_id(), log).ok()?;
    let escrow = escrow_of(
        state.vault_id,
        &server.keys,
        state.key_id,
        vk,
        state.cak_key_id,
        cak,
    )
    .ok()?;
    let entry = sign(
        me,
        state.next_entry(
            account.user_id(),
            now_secs(),
            EntryBody::RecoveryOn { keys: server.keys },
        ),
    )
    .ok()?;
    let request = AppendLogRequest {
        escrow: Some(escrow),
        entry: Blob(entry.to_bytes().to_vec()),
        grant: None,
    };
    let vault = state.vault_id;
    account
        .call(|api, access| {
            let request = request.clone();
            async move { api.append_log(&access, vault, &request).await }
        })
        .ok()?;
    Some(entry)
}

// --- the members screen -------------------------------------------------------------

/// What the open pass did.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Checked {
    Nothing,
    /// Turned on (the vault had never been set).
    TurnedOn,
    /// Moved to the server's current key.
    Moved,
    /// The server's key can't be trusted: its fingerprint.
    KeyChanged(String),
}

/// What to do about a vault that is on under `logged` while the server
/// serves `server`, another key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Move {
    /// Signed successors lead from the vault's key to the server's: move.
    Forward,
    /// The vault's key is newer than this device's pin (successors lead from
    /// the pin to it): the pin moves up to it, and nothing is written.
    PinTo(PublicKeys),
    /// Neither: nothing is written (never back to an older key), and the
    /// Manager hears of the server's key.
    Refuse,
}

/// The server's current key and whether this device trusts it.
struct Served {
    keys: PublicKeys,
    trusted: bool,
}

/// Never back: a vault on `logged` moves to `server` only when the server's
/// successor chain, followed from `logged`, ends at `server` (a key partway
/// along a chain that goes on is a key that was replaced).
fn move_from(
    logged: &PublicKeys,
    server: &PublicKeys,
    chain: &[SignedSuccessor],
    pin: Option<PublicKeys>,
) -> Move {
    if follow_successors(logged, chain).ok() == Some(*server) {
        Move::Forward
    } else if pin.is_some_and(|p| p != *logged && reaches(&p, chain, logged)) {
        Move::PinTo(*logged)
    } else {
        Move::Refuse
    }
}

fn never_turned_on() -> HaloError {
    HaloError::invalid("Recovery was never turned on for this vault.")
}

fn fingerprint_differs(server: &PublicKeys) -> HaloError {
    HaloError::new(
        ErrorKind::RecoveryKeyChanged,
        format!(
            "The server's recovery key isn't the one you compared: it is now {}. \
             Check it with a Recovery admin again.",
            fingerprint_of(server)
        ),
        false,
    )
}

impl VaultMembers {
    /// The step that makes the vault recoverable under `keys`: a
    /// `recovery_on` with the escrow of the current keys, through
    /// `POST /log` when recovery is off or never set, or `PUT /escrow`
    /// when it is on under another key. Nothing when it is on under `keys`.
    fn recovery_on_step(&self, fresh: &Fresh, keys: &PublicKeys) -> Result<Step, HaloError> {
        if fresh.state.recovery == Some(*keys) {
            return Ok(Step::Nothing);
        }
        let escrow = escrow_now(fresh, keys)?;
        let entry = sign(
            &fresh.me,
            fresh.state.next_entry(
                self.my_id(),
                now_secs(),
                EntryBody::RecoveryOn { keys: *keys },
            ),
        )?;
        let entry = Blob(entry.to_bytes().to_vec());
        let posting = if fresh.state.recovery.is_some() {
            Posting::Escrow(PutEscrow { entry, escrow })
        } else {
            Posting::Append(AppendLogRequest {
                escrow: Some(escrow),
                entry,
                grant: None,
            })
        };
        Ok(Step::Post(posting, None))
    }

    /// [`VaultMembers::recovery`]: from a fresh, verified log, or offline
    /// from the log this device verified and cached last.
    pub(crate) fn recovery_view(&self) -> Result<VaultRecovery, HaloError> {
        let state = match self.refresh_unchecked() {
            Ok(fresh) => fresh.state,
            Err(e) if refuses_vault(&e) => return Err(e),
            Err(e) => {
                let stored = self.core.stored_trust()?;
                if stored.log.is_empty() {
                    return Err(e);
                }
                replay(self.vault, &stored.log).map_err(|_| HaloError::log_mismatch())?
            }
        };
        Ok(match (&state.recovery, state.recovery_ever_set) {
            (Some(keys), _) => VaultRecovery {
                state: VaultRecoveryState::On,
                fingerprint: Some(fingerprint_of(keys)),
            },
            (None, true) => VaultRecovery {
                state: VaultRecoveryState::Off,
                fingerprint: None,
            },
            (None, false) => VaultRecovery {
                state: VaultRecoveryState::NotSet,
                fingerprint: None,
            },
        })
    }

    /// [`VaultMembers::set_recovery`].
    pub(crate) fn switch_recovery(&self, on: bool) -> Result<(), HaloError> {
        let served = if on {
            fetch_server_key(&self.account)?
        } else {
            None
        };
        self.mutate(|fresh| {
            self.require_manager(fresh)?;
            if !on {
                if fresh.state.recovery.is_none() {
                    return if fresh.state.recovery_ever_set {
                        Ok(Step::Nothing)
                    } else {
                        Err(never_turned_on())
                    };
                }
                let entry = sign(
                    &fresh.me,
                    fresh
                        .state
                        .next_entry(self.my_id(), now_secs(), EntryBody::RecoveryOff),
                )?;
                // The server drops the escrow and wants the keys rotated.
                return Ok(Step::Post(
                    Posting::Append(AppendLogRequest {
                        escrow: None,
                        entry: Blob(entry.to_bytes().to_vec()),
                        grant: None,
                    }),
                    Some(RotationReason::RecoveryOff),
                ));
            }
            let (keys, chain) = served.as_ref().ok_or_else(not_set_up)?;
            // After the refresh: a log naming a recovery key pinned it already.
            let server = Served {
                keys: *keys,
                trusted: check_pin(&fresh.pins, keys, chain)?,
            };
            match fresh.state.recovery {
                Some(logged) if logged == server.keys => Ok(Step::Nothing),
                Some(logged) => {
                    match move_from(&logged, &server.keys, chain, fresh.pins.recovery_pin()?) {
                        Move::Forward => self.recovery_on_step(fresh, &server.keys),
                        Move::PinTo(newer) => {
                            fresh.pins.move_recovery_pin(&newer)?;
                            Ok(Step::Nothing)
                        }
                        Move::Refuse => Err(key_changed(&server.keys)),
                    }
                }
                None if server.trusted => self.recovery_on_step(fresh, &server.keys),
                None => Err(key_changed(&server.keys)),
            }
        })?;
        self.cache_after_change();
        Ok(())
    }

    /// [`VaultMembers::trust_new_recovery_key`]: only the key whose
    /// `fingerprint` the Manager compared.
    pub(crate) fn trust_new_key(&self, fingerprint: &str) -> Result<(), HaloError> {
        let served = fetch_server_key(&self.account)?;
        self.mutate(|fresh| {
            self.require_manager(fresh)?;
            let (keys, chain) = served.as_ref().ok_or_else(not_set_up)?;
            let server = Served {
                keys: *keys,
                trusted: true,
            };
            if fingerprint_of(&server.keys) != fingerprint.trim() {
                // The server changed its key since the Manager looked:
                // nothing is pinned or sealed.
                return Err(fingerprint_differs(&server.keys));
            }
            if let Some(logged) = fresh.state.recovery {
                if logged != server.keys && reaches(&server.keys, chain, &logged) {
                    // The vault is on a newer key than the one trusted:
                    // never back; the pin moves up to the vault's.
                    fresh.pins.move_recovery_pin(&logged)?;
                    return Ok(Step::Nothing);
                }
            }
            // The Manager compared the fingerprint and vouches for the key.
            fresh.pins.move_recovery_pin(&server.keys)?;
            if fresh.state.recovery.is_none() && fresh.state.recovery_ever_set {
                // Off: only the pin moves.
                return Ok(Step::Nothing);
            }
            self.recovery_on_step(fresh, &server.keys)
        })?;
        self.cache_after_change();
        Ok(())
    }

    /// After a switch: stores the log with the new entry, so the switch reads
    /// the same offline. Best effort (the follow pass stores it anyway).
    fn cache_after_change(&self) {
        let _ = self.refresh_unchecked();
    }

    /// The open pass (module docs). Writes only as a Manager whose device
    /// holds the log's current keys.
    fn check_recovery(&self) -> Result<Checked, HaloError> {
        let Some((keys, chain)) = fetch_server_key(&self.account)? else {
            return Ok(Checked::Nothing);
        };
        let me = self.my_id();
        let refused = std::cell::Cell::new(false);
        let was_on = std::cell::Cell::new(false);
        let posted = self.mutate(|fresh| {
            let state = &fresh.state;
            if !state.is_manager(me)
                || (state.recovery.is_none() && state.recovery_ever_set)
                || state.recovery == Some(keys)
            {
                return Ok(Step::Nothing);
            }
            // After the refresh, so a log naming a recovery key pinned that
            // first; only a vault without one pins the server's on first sight.
            let server = Served {
                keys,
                trusted: check_pin(&fresh.pins, &keys, &chain)?,
            };
            match state.recovery {
                None if !server.trusted => {
                    refused.set(true);
                    Ok(Step::Nothing)
                }
                None => self.recovery_on_step(fresh, &server.keys),
                Some(logged) => {
                    match move_from(&logged, &server.keys, &chain, fresh.pins.recovery_pin()?) {
                        Move::Forward => {
                            was_on.set(true);
                            self.recovery_on_step(fresh, &server.keys)
                        }
                        Move::PinTo(newer) => {
                            fresh.pins.move_recovery_pin(&newer)?;
                            Ok(Step::Nothing)
                        }
                        Move::Refuse => {
                            refused.set(true);
                            Ok(Step::Nothing)
                        }
                    }
                }
            }
        })?;
        Ok(if refused.get() {
            Checked::KeyChanged(fingerprint_of(&keys))
        } else if !posted {
            Checked::Nothing
        } else if was_on.get() {
            Checked::Moved
        } else {
            Checked::TurnedOn
        })
    }

    /// Tells the listener, once per vault on this device, that the vault
    /// was turned recoverable by itself.
    fn notice_turned_on(&self) {
        if !matches!(self.core.meta(META_RECOVERY_NOTICE), Ok(None)) {
            return;
        }
        if self
            .core
            .set_meta(META_RECOVERY_NOTICE, Some(&[1]))
            .is_err()
        {
            return;
        }
        if let Some(l) = self.account.listener() {
            l.recovery_turned_on(self.entry_id.clone());
        }
    }
}

// --- at a Manager's open ------------------------------------------------------------

/// Vaults with an open pass running (one each).
fn passes() -> &'static Mutex<HashSet<Uuid>> {
    static PASSES: OnceLock<Mutex<HashSet<Uuid>>> = OnceLock::new();
    PASSES.get_or_init(Mutex::default)
}

struct PassGuard(Uuid);

impl PassGuard {
    fn claim(vault: Uuid) -> Option<PassGuard> {
        let mut held = passes().lock().unwrap_or_else(|e| e.into_inner());
        held.insert(vault).then(|| PassGuard(vault))
    }
}

impl Drop for PassGuard {
    fn drop(&mut self) {
        let mut held = passes().lock().unwrap_or_else(|e| e.into_inner());
        held.remove(&self.0);
    }
}

/// After an unlock: the open pass on a thread of its own, so the unlock never
/// waits for the network. Skipped unless the cached log has this account as
/// a Manager and recovery isn't off. Failures are left for the next open.
pub(crate) fn check_in_background(account: &Arc<ServerAccount>, entry_id: &str) {
    let Some(core) = account
        .registry()
        .ok()
        .and_then(|r| r.core(entry_id.to_owned()).ok())
    else {
        return;
    };
    let Some(vault) = core.header_vault_id() else {
        return;
    };
    let wanted = core
        .stored_trust()
        .ok()
        .and_then(|t| replay(vault, &t.log).ok())
        .is_some_and(|s| {
            s.is_manager(account.user_id()) && !(s.recovery.is_none() && s.recovery_ever_set)
        });
    if !wanted {
        return;
    }
    let Some(pass) = PassGuard::claim(vault) else {
        return;
    };
    let (account, entry_id) = (account.clone(), entry_id.to_owned());
    // If the thread can't start, the next open tries again.
    let _ = std::thread::Builder::new()
        .name("halo-recovery-vault".to_owned())
        .spawn(move || {
            let _pass = pass;
            let Ok(members) = account.vault_members(entry_id.clone()) else {
                return;
            };
            match members.check_recovery() {
                Ok(Checked::TurnedOn) => members.notice_turned_on(),
                Ok(Checked::KeyChanged(fp)) => {
                    if let Some(l) = account.listener() {
                        l.recovery_key_changed(entry_id, fp);
                    }
                }
                Ok(Checked::Moved | Checked::Nothing) | Err(_) => {}
            }
        });
}

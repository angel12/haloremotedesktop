//! Recovery requests' decisions (spec §5.2–§5.3, §5.6), shared by the API,
//! the web admin and the nightly job: expiry, approval (the one-transaction
//! key swap), denial, an admin's **Reset keys…**, and the stream notices
//! that follow each.
//!
//! Every function here runs inside the caller's write transaction and writes
//! its audit events there; the caller commits, then calls
//! [`AppState::audit_written`] and the `announce` methods.

use halo_core_vault::{fingerprint, UserPublicKeys};
use halo_server_api::{RequestState, RequestVault, RequestVaultState, SignOutReason};
use halo_vault_log::PublicKeys;
use rusqlite::Connection;
use uuid::Uuid;

use crate::audit::{self, AuditActor, AuditEvent};
use crate::store::recovery::{self as recovery_store, HolderState, RequestRow};
use crate::store::{self, StoredKeyPair};
use crate::{AppState, StoreError};

/// A decided request still shows in sign-in and refresh responses this long
/// after the decision.
pub const RECENT_DECISION_SECS: i64 = 7 * 86_400;

/// The recovery fingerprint of `keys`, six groups of five digits.
pub fn fingerprint_text(keys: &PublicKeys) -> String {
    fingerprint(&UserPublicKeys {
        x25519: keys.x25519,
        ed25519: keys.ed25519,
    })
    .display()
}

fn username(conn: &Connection, user: Uuid) -> Result<String, StoreError> {
    Ok(store::get_user(conn, user)?
        .map(|u| u.username)
        .unwrap_or_default())
}

/// Who to tell how many requests are open (`{ "recovery_requests": n }`):
/// the confirmed holders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestsNotice {
    /// The confirmed holders.
    pub holders: Vec<Uuid>,
    /// Open requests.
    pub open: u32,
}

impl RequestsNotice {
    /// Reads the holders and the open count.
    pub fn read(conn: &Connection) -> Result<RequestsNotice, StoreError> {
        Ok(RequestsNotice {
            holders: recovery_store::confirmed_holders(conn)?,
            open: recovery_store::open_request_count(conn)?,
        })
    }

    /// Sends it.
    pub fn announce(&self, state: &AppState) {
        state.recovery_requests_changed(&self.holders, self.open);
    }
}

/// Marks every open request past its `expires_at` expired, each with
/// `recovery.request_expired` (actor `system`). Returns how many.
pub fn sweep_expired(conn: &Connection, now: i64) -> Result<usize, StoreError> {
    let expired = recovery_store::expire_requests(conn, now)?;
    for request in &expired {
        let event = AuditEvent::new(
            AuditActor::system(),
            audit::recovery::RECOVERY_REQUEST_EXPIRED,
        )
        .target_user(request.user_id, username(conn, request.user_id)?)
        .detail("request_id", request.id.to_string());
        store::audit::append(conn, &event, now)?;
    }
    Ok(expired.len())
}

/// [`sweep_expired`] in a transaction of its own; when it expired any,
/// tells the holders the new open count. Used before the request paths
/// (with the `now` they then use, so they meet no open request past its
/// time) and by the nightly job. A read finds whether any request is due
/// first, so the common case (the app polling its request) takes no write
/// lock.
pub async fn sweep_and_announce(state: &AppState, now: i64) -> Result<usize, StoreError> {
    let (swept, notice) = state
        .db()
        .run(move |conn| -> Result<_, StoreError> {
            if !recovery_store::any_expired(conn, now)? {
                return Ok((0, None));
            }
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let swept = sweep_expired(&tx, now)?;
            let notice = if swept > 0 {
                Some(RequestsNotice::read(&tx)?)
            } else {
                None
            };
            tx.commit()?;
            Ok((swept, notice))
        })
        .await?;
    if let Some(notice) = notice {
        state.audit_written();
        notice.announce(state);
    }
    Ok(swept)
}

/// What sign-in and refresh responses say about the user's latest request:
/// its state while open or for [`RECENT_DECISION_SECS`] after it closed.
/// Call after [`sweep_expired`].
pub fn response_state(
    conn: &Connection,
    user: Uuid,
    now: i64,
) -> Result<Option<RequestState>, StoreError> {
    Ok(
        recovery_store::latest_request(conn, user)?.and_then(|request| {
            let recent = request
                .decided_at
                .is_some_and(|at| now - at <= RECENT_DECISION_SECS);
            (request.state == RequestState::Open || recent).then_some(request.state)
        }),
    )
}

/// Where each vault of an approved request stands for its user: a pending
/// recover waits for a holder (recovery on) or a Manager; a vault whose log
/// pins the user's current keys with nothing pending is recovered.
pub fn request_vaults(
    conn: &Connection,
    request: &RequestRow,
) -> Result<Vec<RequestVault>, StoreError> {
    if request.state != RequestState::Approved {
        return Ok(Vec::new());
    }
    let pending: Vec<Uuid> = recovery_store::pending_recovers_for(conn, request.user_id)?
        .into_iter()
        .filter(|(_, by)| *by == request.id)
        .map(|(vault, _)| vault)
        .collect();
    let current = store::get_key_pair(conn, request.user_id)?;
    let mut out = Vec::new();
    for vault in recovery_store::logged_vaults(conn, request.user_id)? {
        let state = if pending.contains(&vault.vault_id) {
            // Holders act only on an approval with a signed key_reset of
            // the keys this vault's log holds.
            let statement = request.statement.as_deref();
            if vault.recoverable && recovery_store::statement_resets(statement, &vault.keys) {
                RequestVaultState::WaitingForHolder
            } else {
                RequestVaultState::WaitingForManager
            }
        } else if current.as_ref().is_some_and(|pair| {
            pair.public_x25519 == vault.keys.x25519 && pair.public_ed25519 == vault.keys.ed25519
        }) {
            RequestVaultState::Recovered
        } else {
            continue;
        };
        out.push(RequestVault {
            vault_id: vault.vault_id,
            state,
        });
    }
    Ok(out)
}

/// What request views show for a device that has been signed out (or
/// removed) since it asked.
pub const DEVICE_SIGNED_OUT: &str = "Device signed out";

/// The refusal text when the requester can no longer be the one approved.
pub const REQUESTER_GONE: &str =
    "the device that asked for recovery has been signed out; ask the user to request again";

/// Whether the device that filed `request` is still signed in and its user
/// enabled: an approval keeps that device, so a revoked one (or a disabled
/// user) means the request can't be trusted any more.
pub fn requester_live(conn: &Connection, request: &RequestRow) -> Result<bool, StoreError> {
    let device_live = match request.device_id {
        Some(device) => store::get_device(conn, device)?.is_some_and(|d| d.revoked_at.is_none()),
        None => false,
    };
    let enabled = store::get_user(conn, request.user_id)?.is_some_and(|u| !u.disabled);
    Ok(device_live && enabled)
}

/// The asking device's name, or [`DEVICE_SIGNED_OUT`] once it was revoked
/// or removed.
pub fn request_device_label(conn: &Connection, request: &RequestRow) -> Result<String, StoreError> {
    let device = match request.device_id {
        Some(device) => store::get_device(conn, device)?,
        None => None,
    };
    Ok(match device {
        Some(device) if device.revoked_at.is_none() => device.name,
        _ => DEVICE_SIGNED_OUT.to_string(),
    })
}

/// What an approval changed, to announce after the commit.
#[derive(Debug, Clone, Default)]
pub struct Approval {
    /// The user whose keys were replaced.
    pub user_id: Uuid,
    /// Their devices signed out.
    pub revoked: Vec<Uuid>,
    /// Each vault given a pending recover, with whom to tell: its other
    /// Managers, or for a recoverable vault the confirmed holders.
    pub vaults: Vec<(Uuid, Vec<Uuid>)>,
    /// The open-requests notice for holders.
    pub requests: RequestsNotice,
    /// Set when the user was a confirmed holder and now waits: the flagged
    /// users and how many wait.
    pub holders: Option<(Vec<Uuid>, u32)>,
    /// Directory rules recomputed: a directory user with a usable key pair
    /// again may get pending grants.
    pub rules: crate::rules::SyncRulesEffect,
}

impl Approval {
    /// Signs out the revoked devices and pokes the requester, the vaults'
    /// Managers or holders, and the holders.
    pub fn announce(&self, state: &AppState) {
        for device in &self.revoked {
            state.device_signed_out(*device, SignOutReason::Revoked);
        }
        state.recovery_request_decided(self.user_id, RequestState::Approved);
        for (vault, users) in &self.vaults {
            state.pending_recovers_changed(*vault, users);
        }
        self.requests.announce(state);
        if let Some((holders, waiting)) = &self.holders {
            state.recovery_holders_changed(holders, *waiting);
        }
        self.rules.announce(state);
    }
}

/// Recomputes the directory rules when `user` is in a directory group: a
/// pending grant needs a usable key pair, which a reset takes away and an
/// approval gives back (as `PUT /me/keypair` does).
fn recompute_rules(
    conn: &Connection,
    user: Uuid,
    now: i64,
) -> Result<crate::rules::SyncRulesEffect, StoreError> {
    if store::user_groups(conn, user)?.is_empty() {
        return Ok(crate::rules::SyncRulesEffect::default());
    }
    crate::rules::recompute_all(conn, now)
}

/// `device.revoked` for a device an approval or a reset signed out: the
/// owner is the target (so it shows in their activity), the device in the
/// details.
fn device_revoked(
    conn: &Connection,
    actor: &AuditActor,
    user: Uuid,
    name: &str,
    device: Uuid,
    now: i64,
) -> Result<(), StoreError> {
    let device_name = store::get_device(conn, device)?.map(|d| d.name);
    let event = AuditEvent::new(actor.clone(), audit::auth::DEVICE_REVOKED)
        .target_user(user, name)
        .detail("reason", "keys_reset")
        .detail("device_id", device.to_string())
        .detail("device_name", device_name);
    store::audit::append(conn, &event, now)?;
    Ok(())
}

/// Whether `user` is a confirmed holder.
fn is_confirmed(conn: &Connection, user: Uuid) -> Result<bool, StoreError> {
    Ok(recovery_store::holder_state(conn, user)? == Some(HolderState::Confirmed))
}

/// A holder whose keys are replaced or reset loses their copy of the
/// recovery key (it was sealed to the old key) and waits again. If they
/// `was_confirmed`, a lost device may still hold it, so "Consider
/// replacing" is set and `recovery.holder_waiting` written; the holders
/// notice is returned then.
fn unconfirm_holder(
    conn: &Connection,
    actor: &AuditActor,
    user: Uuid,
    name: &str,
    was_confirmed: bool,
    now: i64,
) -> Result<Option<(Vec<Uuid>, u32)>, StoreError> {
    recovery_store::clear_seed(conn, user)?;
    if !was_confirmed {
        return Ok(None);
    }
    recovery_store::set_consider_replacing(conn, now)?;
    let event = AuditEvent::new(actor.clone(), audit::recovery::RECOVERY_HOLDER_WAITING)
        .target_user(user, name)
        .detail("reason", "keys_reset");
    store::audit::append(conn, &event, now)?;
    Ok(Some(recovery_store::holders_notice(conn)?))
}

/// Approves an open request in one transaction (spec §5.3): the user's
/// keys become the request's (with `statement`, the signed `key_reset`, when
/// a recovery key signed it); every other device and web admin session of
/// theirs ends; their overlays go; a confirmed holder waits again; every
/// vault whose log lists them gets a pending recover; the request is
/// approved by `decided_by`. Writes `recovery.request_approved` and a
/// `device.revoked` per device. The caller has checked the request is open
/// and the statement.
pub fn approve(
    conn: &Connection,
    request: &RequestRow,
    statement: Option<&[u8]>,
    decided_by: Option<Uuid>,
    actor: &AuditActor,
    now: i64,
) -> Result<Approval, StoreError> {
    let user = request.user_id;
    let name = username(conn, user)?;
    let pair = StoredKeyPair {
        public_x25519: request.public.x25519.to_vec(),
        public_ed25519: request.public.ed25519.to_vec(),
        wrapped_by_passphrase: request.wrapped_by_passphrase.clone(),
        wrapped_by_recovery: request.wrapped_by_recovery.clone(),
        updated_at: now,
    };
    store::replace_key_pair(conn, user, &pair, statement, now)?;
    let revoked = store::revoke_devices_except(conn, user, request.device_id, now)?;
    store::delete_admin_sessions_for(conn, user)?;
    for vault in recovery_store::overlay_vaults(conn, user)? {
        store::delete_overlays(conn, vault, user)?;
    }
    // The requester's own seed was sealed to the lost key: they aren't one
    // of the holders told about recoverable vaults.
    let was_confirmed = is_confirmed(conn, user)?;
    recovery_store::clear_seed(conn, user)?;
    let confirmed = recovery_store::confirmed_holders(conn)?;
    let mut vaults = Vec::new();
    for vault in recovery_store::logged_vaults(conn, user)? {
        recovery_store::insert_pending_recover(conn, vault.vault_id, user, request.id, now)?;
        // Holders act only with a signed key_reset of the keys this vault's
        // log holds (a vault not re-granted since an earlier recovery logs
        // older ones); otherwise a Manager does.
        let tell = if vault.recoverable && recovery_store::statement_resets(statement, &vault.keys)
        {
            confirmed.clone()
        } else {
            store::list_members(conn, vault.vault_id)?
                .into_iter()
                .filter(|m| {
                    !m.admin_removed
                        && m.role == halo_server_api::Role::Manager
                        && m.user_id != user
                })
                .map(|m| m.user_id)
                .collect()
        };
        vaults.push((vault.vault_id, tell));
    }
    recovery_store::close_request(
        conn,
        request.id,
        RequestState::Approved,
        decided_by,
        statement,
        now,
    )?;
    let event = AuditEvent::new(actor.clone(), audit::recovery::RECOVERY_REQUEST_APPROVED)
        .target_user(user, name.clone())
        .detail("request_id", request.id.to_string())
        .detail("fingerprint", fingerprint_text(&request.public))
        .detail("devices_revoked", revoked.len())
        .detail("pending_recovers", vaults.len())
        .detail("signed", statement.is_some());
    store::audit::append(conn, &event, now)?;
    for device in &revoked {
        device_revoked(conn, actor, user, &name, *device, now)?;
    }
    let holders = unconfirm_holder(conn, actor, user, &name, was_confirmed, now)?;
    Ok(Approval {
        user_id: user,
        revoked,
        vaults,
        requests: RequestsNotice::read(conn)?,
        holders,
        rules: recompute_rules(conn, user, now)?,
    })
}

/// Denies an open request (`recovery.request_denied`). The caller has
/// checked it is open. Returns the holders' notice.
pub fn deny(
    conn: &Connection,
    request: &RequestRow,
    decided_by: Option<Uuid>,
    actor: &AuditActor,
    now: i64,
) -> Result<RequestsNotice, StoreError> {
    recovery_store::close_request(
        conn,
        request.id,
        RequestState::Denied,
        decided_by,
        None,
        now,
    )?;
    let event = AuditEvent::new(actor.clone(), audit::recovery::RECOVERY_REQUEST_DENIED)
        .target_user(request.user_id, username(conn, request.user_id)?)
        .detail("request_id", request.id.to_string());
    store::audit::append(conn, &event, now)?;
    RequestsNotice::read(conn)
}

/// What a **Reset keys…** changed.
#[derive(Debug, Clone, Default)]
pub struct Reset {
    /// The user.
    pub user_id: Uuid,
    /// Set when the user was a confirmed holder and now waits.
    pub holders: Option<(Vec<Uuid>, u32)>,
    /// Directory rules recomputed (their pending grants go).
    pub rules: crate::rules::SyncRulesEffect,
    /// Whether the reset denied a still-open request.
    pub denied: bool,
    /// Updated count after expiry or denial.
    pub requests: Option<RequestsNotice>,
}

impl Reset {
    /// Tells the user a denied request was denied, signs out their streams,
    /// and tells the holders.
    pub fn announce(&self, state: &AppState) {
        if self.denied {
            state.recovery_request_decided(self.user_id, RequestState::Denied);
        }
        if let Some(notice) = &self.requests {
            notice.announce(state);
        }
        state.user_signed_out(self.user_id, SignOutReason::Revoked);
        if let Some((holders, waiting)) = &self.holders {
            state.recovery_holders_changed(holders, *waiting);
        }
        self.rules.announce(state);
    }
}

/// **Reset keys…** (spec §5.6): clears both wraps and sets `reset_at`
/// (the public keys stay, so the logs' pins still describe them), ends every
/// device and web admin session, and a confirmed holder waits again.
/// `user.keys_reset` with the number of devices. An open request is denied
/// (`recovery.request_denied`, reason `keys_reset`): it may have come from
/// the very device the reset is for. `None` (nothing written) without a key
/// pair.
pub fn reset_keys(
    conn: &Connection,
    user: Uuid,
    actor: &AuditActor,
    now: i64,
) -> Result<Option<Reset>, StoreError> {
    if !store::reset_key_pair(conn, user, now)? {
        return Ok(None);
    }
    let name = username(conn, user)?;
    let devices = store::revoke_user_devices(conn, user, now)?;
    store::delete_admin_sessions_for(conn, user)?;
    let event = AuditEvent::new(actor.clone(), audit::admin::USER_KEYS_RESET)
        .target_user(user, name.clone())
        .detail("devices", devices.len());
    store::audit::append(conn, &event, now)?;
    let expired = sweep_expired(conn, now)?;
    let denied = if let Some(request) = recovery_store::open_request_for(conn, user)? {
        recovery_store::close_request(conn, request.id, RequestState::Denied, actor.id, None, now)?;
        let event = AuditEvent::new(actor.clone(), audit::recovery::RECOVERY_REQUEST_DENIED)
            .target_user(user, name.clone())
            .detail("request_id", request.id.to_string())
            .detail("reason", "keys_reset");
        store::audit::append(conn, &event, now)?;
        true
    } else {
        false
    };
    let was_confirmed = is_confirmed(conn, user)?;
    let holders = unconfirm_holder(conn, actor, user, &name, was_confirmed, now)?;
    Ok(Some(Reset {
        user_id: user,
        holders,
        rules: recompute_rules(conn, user, now)?,
        denied,
        requests: if denied || expired > 0 {
            Some(RequestsNotice::read(conn)?)
        } else {
            None
        },
    }))
}

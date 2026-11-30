//! Staged key rotation (spec §5.2, §5.3): `POST /vaults/{v}/rotations`,
//! `PUT .../{r}/records`, `POST .../{r}/commit` and `DELETE .../{r}`.
//!
//! A Manager re-encrypts the vault's records under the new key and stages
//! them; the commit then swaps the records, the log entries and the grants in
//! one transaction, so a vault is never half rotated.
//!
//! Every request on a rotation first checks, lazily, whether it has been idle
//! for [`store::ROTATION_IDLE_SECS`] and so is abandoned. A staging request
//! that succeeds then touches it; a refused request doesn't. Every endpoint
//! answers 404 `not_found` to a user who isn't a member of the vault.

use std::collections::BTreeSet;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use halo_server_api as api;
use halo_server_api::{ApiError, ErrorCode, MAX_BATCH_RECORDS, RTYPE_OVERLAY};
use halo_vault_log as vlog;
use halo_vault_log::{EntryBody, LogEntry, PublicKeys};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use uuid::Uuid;

use super::auth::user_actor;
use super::extract::{ApiJson, Authed, ClientIp};
use super::members::{
    apply_entry, decode_entry, departed_members, forbidden, fresh_grant, holders_can_act,
    log_conflict, replay_stored, PendingNotice,
};
use super::recovery::checked_escrow;
use super::vaults::{check_id_and_type, no_vault, vault_id};
use super::Failure;
use crate::audit::{self, AuditActor, AuditEvent};
use crate::store::recovery as recovery_store;
use crate::store::{self, NewGrant, Rotation, StagedCommit, StoredHead, Vault, VaultRecovery};
use crate::{AppState, StoreError};

fn rotation_id(raw: &str) -> Result<Uuid, Failure> {
    Uuid::parse_str(raw).map_err(|_| Failure::not_found())
}

/// The error for a rotation that doesn't exist (any more): never opened,
/// committed, abandoned by its owner or by idling for [`store::ROTATION_IDLE_SECS`].
fn no_rotation() -> Failure {
    Failure::new(ErrorCode::NotFound, "no such open rotation")
}

fn immediate(conn: &mut Connection) -> Result<Transaction<'_>, Failure> {
    Ok(conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(StoreError::from)?)
}

/// The live vault, when `user` is a Manager of it: 404 `not_found` for no such
/// vault and for a user without a grant (a rotation endpoint is no oracle for
/// which vaults exist), 403 `forbidden` for a member below Manager.
fn vault_for_manager(conn: &Connection, vault_id: Uuid, user: Uuid) -> Result<Vault, Failure> {
    let vault = store::get_vault(conn, vault_id)?
        .filter(|v| v.deleted_at.is_none())
        .ok_or_else(no_vault)?;
    let grant = store::grant_for(conn, vault_id, user)?.ok_or_else(no_vault)?;
    if grant.role != api::Role::Manager {
        return Err(forbidden("only a manager can rotate the vault's keys"));
    }
    Ok(vault)
}

/// A rotation event (spec §6.2) for the vault, with the rotation's id and
/// new key id.
fn rotation_event(
    actor: AuditActor,
    event: &'static str,
    vault_id: Uuid,
    rotation: Uuid,
    key_id: u32,
) -> AuditEvent {
    AuditEvent::new(actor, event)
        .target_vault(vault_id)
        .detail("rotation_id", rotation.to_string())
        .detail("key_id", key_id)
}

/// Abandons the vault's rotation if it has idled too long, appending
/// `rotation.abandoned` (actor `system`, `reason` `idle`) in the same
/// transaction.
fn abandon_stale(conn: &Connection, vault_id: Uuid, now: i64) -> Result<(), StoreError> {
    let open = store::open_rotation(conn, vault_id)?;
    if store::abandon_stale_rotation(conn, vault_id, now)? {
        if let Some(rotation) = open {
            let event = rotation_event(
                AuditActor::system(),
                audit::vault::ROTATION_ABANDONED,
                vault_id,
                rotation.id,
                rotation.new_key_id,
            )
            .detail("reason", "idle");
            store::audit::append(conn, &event, now)?;
        }
    }
    Ok(())
}

/// The vault's open rotation `rotation_id`, abandoning it first if it has
/// been idle too long. `None` when there is no such rotation; the caller then
/// commits the transaction so the abandonment sticks.
fn live_rotation(
    conn: &Connection,
    vault_id: Uuid,
    rotation_id: Uuid,
    now: i64,
) -> Result<Option<Rotation>, Failure> {
    abandon_stale(conn, vault_id, now)?;
    Ok(store::find_rotation(conn, vault_id, rotation_id)?)
}

/// `POST /vaults/{v}/rotations`: opens a rotation to `new_key_id` (the
/// vault's plus one) on the log's head `base_seq`. Manager only. 409
/// `rotation_open` while another is open (one idle over an hour is abandoned
/// first), 409 `log_conflict` (with `log_head`) when `base_seq` isn't the head,
/// 409 `log_missing` before a genesis, 400 for a wrong `new_key_id`.
pub async fn start(
    State(state): State<AppState>,
    auth: Authed,
    ClientIp(ip): ClientIp,
    Path(raw): Path<String>,
    ApiJson(req): ApiJson<api::StartRotationRequest>,
) -> Result<(StatusCode, Json<api::StartRotationResponse>), Failure> {
    let id = vault_id(&raw)?;
    let now = state.now();
    let rotation = Uuid::new_v4();
    let started = state
        .db()
        .run(move |conn| -> Result<(), Failure> {
            let tx = immediate(conn)?;
            let vault = vault_for_manager(&tx, id, auth.user_id)?;
            let log = replay_stored(&tx, id)?.ok_or_else(|| {
                Failure::new(
                    ErrorCode::LogMissing,
                    "this vault has no membership log yet; post its genesis first",
                )
            })?;
            abandon_stale(&tx, id, now)?;
            if store::open_rotation(&tx, id)?.is_some() {
                return Err(Failure::new(
                    ErrorCode::RotationOpen,
                    "another rotation of this vault is open",
                ));
            }
            if vault.key_id.checked_add(1) != Some(req.new_key_id) {
                return Err(Failure::bad_request(format!(
                    "new_key_id must be {}, the vault's key_id plus one",
                    vault.key_id.saturating_add(1)
                )));
            }
            if req.base_seq != log.head_seq {
                return Err(log_conflict(StoredHead {
                    seq: log.head_seq,
                    hash: log.head_hash,
                }));
            }
            if !store::create_rotation(
                &tx,
                id,
                rotation,
                auth.user_id,
                req.new_key_id,
                req.base_seq,
                now,
            )? {
                return Err(Failure::new(
                    ErrorCode::RotationOpen,
                    "another rotation of this vault is open",
                ));
            }
            let actor = user_actor(&tx, &auth, ip)?;
            let event = rotation_event(
                actor,
                audit::vault::ROTATION_STARTED,
                id,
                rotation,
                req.new_key_id,
            );
            store::audit::append(&tx, &event, now)?;
            tx.commit().map_err(StoreError::from)?;
            Ok(())
        })
        .await;
    // A refused start rolls its transaction back, a lazy abandonment with
    // it, so only a started rotation has written audit rows; poking the
    // tailer after a refusal finds nothing new.
    state.audit_written();
    started?;
    Ok((
        StatusCode::CREATED,
        Json(api::StartRotationResponse {
            rotation_id: rotation,
        }),
    ))
}

/// `PUT /vaults/{v}/rotations/{r}/records`: stages re-encrypted records (at
/// most [`MAX_BATCH_RECORDS`] and 16 MiB per request), replacing earlier
/// copies of the same ids. A record with `deleted` unstages its id.
///
/// Every staged id must be a live, non-overlay record of the vault right now,
/// with `from_seq` its current `seq`, or the request is refused whole with
/// 409 `changed_since_stage` and the offending `ids`. The envelopes staged so far (counting each id once) may
/// not pass [`store::staging_cap`], the larger of
/// [`store::MIN_STAGED_BYTES`] (256 MiB, smaller in some tests) and twice the vault's live
/// envelope bytes: past it the request is refused whole with 413
/// `payload_too_large`. Only a request that succeeds counts as activity on the
/// rotation.
pub async fn stage(
    State(state): State<AppState>,
    auth: Authed,
    Path((raw_vault, raw_rotation)): Path<(String, String)>,
    ApiJson(req): ApiJson<api::StageRequest>,
) -> Result<StatusCode, Failure> {
    let (id, rotation_id) = (vault_id(&raw_vault)?, rotation_id(&raw_rotation)?);
    if req.records.len() > MAX_BATCH_RECORDS {
        return Err(Failure::new(
            ErrorCode::TooManyRecords,
            format!("at most {MAX_BATCH_RECORDS} records per request"),
        ));
    }
    for record in &req.records {
        check_id_and_type(&record.id, &record.rtype)?;
        if record.rtype == RTYPE_OVERLAY {
            return Err(Failure::bad_request(
                "overlay records are not re-encrypted by a rotation",
            ));
        }
    }
    let now = state.now();
    let min_staged = state.min_staged_bytes();
    let staged = state
        .db()
        .run(move |conn| -> Result<(), Failure> {
            let tx = immediate(conn)?;
            vault_for_manager(&tx, id, auth.user_id)?;
            let Some(rotation) = live_rotation(&tx, id, rotation_id, now)? else {
                tx.commit().map_err(StoreError::from)?;
                return Err(no_rotation());
            };
            let unknown = store::unstageable_ids(&tx, id, &req.records)?;
            if !unknown.is_empty() {
                return Err(Failure(ApiError {
                    ids: Some(unknown),
                    ..ApiError::new(
                        ErrorCode::ChangedSinceStage,
                        "these are not live records of the vault at the seq they were made from",
                    )
                }));
            }
            store::stage_records(&tx, rotation.id, &req.records)?;
            if store::staged_bytes(&tx, rotation.id)? > store::staging_cap(&tx, id, min_staged)? {
                return Err(Failure::new(
                    ErrorCode::PayloadTooLarge,
                    "too much is staged for this rotation",
                ));
            }
            store::touch_rotation(&tx, rotation.id, now)?;
            tx.commit().map_err(StoreError::from)?;
            Ok(())
        })
        .await;
    // A refused stage rolls its transaction back, a lazy abandonment with
    // it, except when the rotation itself was found abandoned (that commits
    // before refusing with `no_rotation`), so audit rows may be new either
    // way.
    state.audit_written();
    staged?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /vaults/{v}/rotations/{r}`: abandons the rotation and its staged
/// records.
pub async fn abandon(
    State(state): State<AppState>,
    auth: Authed,
    ClientIp(ip): ClientIp,
    Path((raw_vault, raw_rotation)): Path<(String, String)>,
) -> Result<StatusCode, Failure> {
    let (id, rotation_id) = (vault_id(&raw_vault)?, rotation_id(&raw_rotation)?);
    let now = state.now();
    let done = state
        .db()
        .run(move |conn| -> Result<(), Failure> {
            let tx = immediate(conn)?;
            vault_for_manager(&tx, id, auth.user_id)?;
            let open = live_rotation(&tx, id, rotation_id, now)?;
            let found = match open {
                Some(rotation) if store::abandon_rotation(&tx, id, rotation_id)? => {
                    let event = rotation_event(
                        user_actor(&tx, &auth, ip)?,
                        audit::vault::ROTATION_ABANDONED,
                        id,
                        rotation_id,
                        rotation.new_key_id,
                    );
                    store::audit::append(&tx, &event, now)?;
                    true
                }
                _ => false,
            };
            tx.commit().map_err(StoreError::from)?;
            found.then_some(()).ok_or_else(no_rotation)
        })
        .await;
    state.audit_written();
    done?;
    Ok(StatusCode::NO_CONTENT)
}

/// What a commit did, for the response and the pokes after it.
struct Committed {
    key_id: u32,
    head: StoredHead,
    /// The members after the rotation.
    members: Vec<Uuid>,
    /// Everyone who lost access: removed by the entries or by an
    /// administrator.
    departed: Vec<Uuid>,
    /// What recomputing the pending grants after the rotation changed.
    rules: crate::rules::RecomputeEffect,
    /// Set when a removal ended pending recovers.
    pending: Option<PendingNotice>,
}

/// The shape a commit's entries must have: any `remove` or `change` entries,
/// then exactly one `rotate`, to the rotation's `new_key_id`.
fn check_entry_shape(entries: &[LogEntry], new_key_id: u32) -> Result<(), Failure> {
    let invalid = |message: &str| Failure::new(ErrorCode::LogInvalid, message.to_string());
    let Some((last, before)) = entries.split_last() else {
        return Err(invalid("a rotation commits at least its rotate entry"));
    };
    match last.body() {
        EntryBody::Rotate { key_id, .. } if *key_id == new_key_id => {}
        EntryBody::Rotate { .. } => {
            return Err(invalid("the rotate entry's key_id is not the rotation's"))
        }
        _ => return Err(invalid("the last entry must be the rotate")),
    }
    if before.iter().any(|e| {
        !matches!(
            e.body(),
            EntryBody::Remove { .. } | EntryBody::Change { .. }
        )
    }) {
        return Err(invalid(
            "only remove and change entries may precede the rotate",
        ));
    }
    // Rule fulfilments are `/log` business; an honest client never puts
    // `via_rules` on a rotation's entries.
    if before.iter().any(|e| {
        matches!(
            e.body(),
            EntryBody::Add { via_rules, .. } | EntryBody::Change { via_rules, .. }
                if !via_rules.is_empty()
        )
    }) {
        return Err(invalid("a rotation's entries may not carry via_rules"));
    }
    Ok(())
}

/// The grants a commit installs: exactly one per member of `state`, each
/// holding the keys its scope needs, at the state's key ids.
fn grants_for(state: &vlog::LogState, given: &[api::GrantKeys]) -> Result<Vec<NewGrant>, Failure> {
    let mut seen = BTreeSet::new();
    let mut grants = Vec::with_capacity(given.len());
    for grant in given {
        let member = state.member(grant.user_id).ok_or_else(|| {
            Failure::bad_request(format!(
                "a grant for {}, who is not a member after the rotation",
                grant.user_id
            ))
        })?;
        if !seen.insert(grant.user_id) {
            return Err(Failure::bad_request(format!(
                "two grants for {}",
                grant.user_id
            )));
        }
        grants.push(fresh_grant(
            grant.user_id,
            member.role,
            &member.scope,
            state.key_id,
            state.cak_key_id,
            grant,
        )?);
    }
    if let Some(missing) = state.members.keys().find(|user| !seen.contains(user)) {
        return Err(Failure::bad_request(format!("no grant for {missing}")));
    }
    Ok(grants)
}

/// The commit proper (spec §5.3). Any error leaves the caller to roll the
/// whole thing back.
fn commit_rotation(
    conn: &Connection,
    vault: &Vault,
    rotation: &Rotation,
    caller: Uuid,
    actor: &AuditActor,
    req: &api::CommitRotationRequest,
    now: i64,
) -> Result<Committed, Failure> {
    let vault_id = vault.id;
    let mut state = replay_stored(conn, vault_id)?
        .ok_or_else(|| Failure::new(ErrorCode::LogMissing, "this vault has no membership log"))?;
    if state.head_seq != rotation.base_seq {
        return Err(log_conflict(StoredHead {
            seq: state.head_seq,
            hash: state.head_hash,
        }));
    }
    let entries = req
        .entries
        .iter()
        .map(decode_entry)
        .collect::<Result<Vec<_>, _>>()?;
    check_entry_shape(&entries, rotation.new_key_id)?;
    let mut before = store::vault_members(conn, vault_id)?;
    let live_before = before.clone();
    let admin_removed: Vec<Uuid> = store::list_members(conn, vault_id)?
        .into_iter()
        .filter(|m| m.removed_reason == Some(api::RemovedReason::Admin))
        .map(|m| m.user_id)
        .collect();
    let departed = departed_members(conn, &state)?;
    before.extend(&departed);
    // The keys the log held for each member before the rotation, for
    // whether holders could act on a pending recover that ends.
    let keys_before: Vec<(Uuid, PublicKeys)> = state
        .members
        .iter()
        .map(|(user, member)| (*user, member.keys))
        .collect();
    for entry in &entries {
        if entry.signer() != caller {
            return Err(forbidden("entries must be signed by you"));
        }
        apply_entry(conn, &mut state, entry)?;
    }
    if state.key_id != rotation.new_key_id {
        return Err(Failure::new(
            ErrorCode::LogInvalid,
            "the rotate entry's key_id is not the rotation's",
        ));
    }
    if let Some(kept) = departed
        .iter()
        .find(|user| state.members.contains_key(user))
    {
        return Err(Failure::new(
            ErrorCode::LogInvalid,
            format!("{kept} no longer has access (removed by an administrator or deleted): the entries must remove them"),
        ));
    }
    let grants = grants_for(&state, &req.grants)?;
    // A recoverable vault's escrow moves to the new keys in the same commit.
    let escrow = match &state.recovery {
        Some(recovery) if vault.recovery == VaultRecovery::On => Some(checked_escrow(
            conn,
            req.escrow.as_ref(),
            recovery,
            state.key_id,
            state.cak_key_id,
            now,
        )?),
        _ if req.escrow.is_some() => {
            return Err(Failure::new(
                ErrorCode::EscrowInvalid,
                "this vault is not recoverable by admins: send no escrow",
            ))
        }
        _ => None,
    };

    match store::commit_staged_rotation(conn, rotation, now)? {
        StagedCommit::Committed { .. } => {}
        StagedCommit::ChangedSinceStage(ids) => {
            return Err(Failure(ApiError {
                ids: Some(ids),
                ..ApiError::new(
                    ErrorCode::ChangedSinceStage,
                    "records changed since they were staged; stage them again",
                )
            }))
        }
    }
    let head = store::append_log(conn, vault_id, &entries, actor, now)?;
    store::replace_grants(conn, vault_id, &grants, now)?;
    store::clear_rotation_due(conn, vault_id)?;
    if let Some(escrow) = &escrow {
        recovery_store::put_escrow(conn, vault_id, escrow)?;
    }
    let departed: Vec<Uuid> = before
        .into_iter()
        .filter(|user| !state.members.contains_key(user))
        .collect();
    // Pending recovers that ended, and whether holders could act on one.
    let mut ended_recovers: Option<bool> = None;
    for user in &departed {
        store::delete_overlays(conn, vault_id, *user)?;
        if recovery_store::delete_pending_recover(conn, vault_id, *user)? {
            let keys = keys_before
                .iter()
                .find(|(u, _)| u == user)
                .map(|(_, keys)| keys);
            let holders = holders_can_act(conn, vault.recovery, *user, keys)?;
            ended_recovers = Some(ended_recovers.unwrap_or(false) || holders);
        }
        // A Manager removing a member with live access sticks (like `/log`);
        // removing one the directory or an administrator already cut off
        // is only the log catching up.
        if live_before.contains(user) || admin_removed.contains(user) {
            store::add_exclusion(conn, vault_id, *user, now)?;
        }
    }
    let committed = rotation_event(
        actor.clone(),
        audit::vault::ROTATION_COMMITTED,
        vault_id,
        rotation.id,
        state.key_id,
    );
    store::audit::append(conn, &committed, now)?;
    let rules = crate::rules::recompute(conn, vault_id, now)?;
    let pending = ended_recovers
        .map(|holders| PendingNotice::read(conn, vault_id, holders, None))
        .transpose()?;
    Ok(Committed {
        rules,
        pending,
        key_id: state.key_id,
        head,
        members: state.members.keys().copied().collect(),
        departed,
    })
}

/// `POST /vaults/{v}/rotations/{r}/commit`: appends the entries (any
/// `remove` or `change`, then one `rotate`, all signed by the caller),
/// replaces the live records with the staged ones under the new key, replaces
/// the grants and clears `rotation_due`, in one transaction. 409
/// `log_conflict` when the log moved since the rotation started, 409
/// `changed_since_stage` (with `ids`) when a live record has no up-to-date
/// staged copy, 400 `log_invalid` for entries that don't replay, don't end in
/// the rotate or leave an administrator-removed member in, 400 `bad_request`
/// for grants that aren't one per remaining member with the right keys. While
/// the vault is recoverable by admins the commit carries `escrow` at the new
/// `key_id` and `cak_key_id` (409 `escrow_required`, 400 `escrow_invalid`),
/// which replaces the vault's; any other vault takes none (400
/// `escrow_invalid`). A removed member's pending recover ends. A failed
/// commit changes nothing.
///
/// Afterwards every remaining member's stream gets `members_changed` and then
/// `rekeyed` (a rotation re-keys everyone's grant, so the member list is worth
/// refetching even when only the `rotate` was committed), and every member
/// who lost access gets `vault_gone`.
pub async fn commit(
    State(state): State<AppState>,
    auth: Authed,
    ClientIp(ip): ClientIp,
    Path((raw_vault, raw_rotation)): Path<(String, String)>,
    ApiJson(req): ApiJson<api::CommitRotationRequest>,
) -> Result<Json<api::CommitRotationResponse>, Failure> {
    let (id, rotation_id) = (vault_id(&raw_vault)?, rotation_id(&raw_rotation)?);
    let now = state.now();
    let done = state
        .db()
        .run(move |conn| -> Result<Committed, Failure> {
            let mut tx = immediate(conn)?;
            let vault = vault_for_manager(&tx, id, auth.user_id)?;
            let Some(rotation) = live_rotation(&tx, id, rotation_id, now)? else {
                tx.commit().map_err(StoreError::from)?;
                return Err(no_rotation());
            };
            // The commit runs in a savepoint so a refusal undoes all of it
            // (a refused commit isn't activity on the rotation); a lazy
            // abandonment above still sticks.
            let actor = user_actor(&tx, &auth, ip)?;
            let mut work = tx.savepoint().map_err(StoreError::from)?;
            let outcome =
                commit_rotation(&work, &vault, &rotation, auth.user_id, &actor, &req, now);
            if outcome.is_ok() {
                work.commit().map_err(StoreError::from)?;
            } else {
                work.rollback().map_err(StoreError::from)?;
                work.commit().map_err(StoreError::from)?;
            }
            tx.commit().map_err(StoreError::from)?;
            outcome
        })
        .await;
    state.audit_written();
    let done = done?;
    done.rules.announce(&state, id, false);
    state.vault_gone(id, &done.departed);
    state.members_changed(id, &done.members);
    state.rekeyed(id, done.key_id, &done.members);
    if let Some(pending) = &done.pending {
        pending.announce(&state);
    }
    Ok(Json(api::CommitRotationResponse {
        key_id: done.key_id,
        head: api::LogHead {
            seq: done.head.seq,
            hash: done.head.hash.to_vec().into(),
        },
    }))
}

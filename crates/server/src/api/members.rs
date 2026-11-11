//! `GET /users`, `GET /vaults/{v}/log`, `GET /vaults/{v}/members`,
//! `POST /vaults/{v}/log` and `POST /vaults/{v}/leave` (spec §4.6, §5.2, §6.2),
//! plus the genesis checks `POST /vaults` shares with the legacy genesis.
//!
//! Every append replays the stored log with `halo-vault-log` and applies the
//! new entry to it, then updates the grants in the same transaction so the
//! log and the grants never disagree.

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use halo_server_api as api;
use halo_server_api::{ApiError, ErrorCode};
use halo_vault_log as vlog;
use halo_vault_log::{EntryBody, LogEntry, LogError, LogState, PublicKeys};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use uuid::Uuid;

use super::auth::{user_actor, MAX_WRAPPED_KEY};
use super::extract::{ApiJson, Authed, ClientIp};
use super::vaults::{no_vault, vault_id};
use super::Failure;
use crate::audit::AuditActor;
use crate::store::{self, GrantRow, NewGrant, StoredHead};
use crate::{rules, AppState, StoreError};

/// The API role for a log role. The one place the two enums are converted.
pub(super) fn role_from_log(role: vlog::Role) -> api::Role {
    match role {
        vlog::Role::Viewer => api::Role::Viewer,
        vlog::Role::Editor => api::Role::Editor,
        vlog::Role::Manager => api::Role::Manager,
    }
}

/// The API scope for a log scope. The one place the two enums are converted.
pub(super) fn scope_from_log(scope: &vlog::Scope) -> api::Scope {
    match scope {
        vlog::Scope::All => api::Scope::All,
        vlog::Scope::None => api::Scope::None,
        vlog::Scope::Selected(ids) => api::Scope::Selected(ids.clone()),
    }
}

/// A log error as the API reports it: `NoManager` is `last_manager`, every
/// other error `log_invalid` naming it.
pub(super) fn log_failure(err: LogError) -> Failure {
    match err {
        LogError::NoManager => Failure::new(
            ErrorCode::LastManager,
            "the vault would be left without a manager",
        ),
        other => Failure::new(ErrorCode::LogInvalid, other.to_string()),
    }
}

pub(super) fn log_conflict(head: StoredHead) -> Failure {
    Failure(ApiError {
        log_head: Some(Box::new(api::LogHead {
            seq: head.seq,
            hash: head.hash.to_vec().into(),
        })),
        ..ApiError::new(
            ErrorCode::LogConflict,
            "the entry doesn't follow the log's head; fetch the log and redo it",
        )
    })
}

pub(super) fn forbidden(message: &str) -> Failure {
    Failure::new(ErrorCode::Forbidden, message)
}

pub(super) fn decode_entry(blob: &api::Blob) -> Result<LogEntry, Failure> {
    LogEntry::from_bytes(blob.as_bytes()).map_err(log_failure)
}

/// The vault's stored log replayed, or `None` while it has no genesis. A
/// stored log that no longer decodes or replays is a server fault, not the
/// caller's.
pub(super) fn replay_stored(
    conn: &Connection,
    vault_id: Uuid,
) -> Result<Option<LogState>, Failure> {
    let entries: Vec<LogEntry> = store::load_log(conn, vault_id)?
        .iter()
        .map(|bytes| LogEntry::from_bytes(bytes))
        .collect::<Result<_, _>>()
        .map_err(|err| {
            tracing::error!("stored log of {vault_id} doesn't decode: {err}");
            Failure::internal()
        })?;
    if entries.is_empty() {
        return Ok(None);
    }
    vlog::replay(vault_id, &entries).map(Some).map_err(|err| {
        tracing::error!("stored log of {vault_id} doesn't replay: {err}");
        Failure::internal()
    })
}

/// The members of the replayed log who hold no live grant: those an
/// administrator removed (their grant row waits for the rotation) and those
/// whose user was deleted (no row at all). Each still needs a `remove` in
/// the log.
pub(super) fn departed_members(conn: &Connection, state: &LogState) -> Result<Vec<Uuid>, Failure> {
    let live = store::vault_members(conn, state.vault_id)?;
    Ok(state
        .members
        .keys()
        .filter(|user| !live.contains(user))
        .copied()
        .collect())
}

/// Fails with `key_mismatch` unless `keys` are the server's keys for `user`.
fn check_keys(conn: &Connection, user: Uuid, keys: &PublicKeys) -> Result<(), Failure> {
    let stored = store::get_key_pair(conn, user)?;
    let same = stored.is_some_and(|pair| {
        pair.public_x25519 == keys.x25519 && pair.public_ed25519 == keys.ed25519
    });
    if same {
        Ok(())
    } else {
        Err(Failure::new(
            ErrorCode::KeyMismatch,
            format!("the public keys for {user} are not the ones the server holds"),
        ))
    }
}

/// The genesis rules shared by `POST /vaults` (`cak_key_id` 2) and the legacy
/// genesis through `POST /log` (`cak_key_id` 1): this vault, the caller as
/// creator and signer, `key_id` 1, a verifying signature, and the creator's
/// keys equal to the server's.
pub(super) fn check_genesis(
    conn: &Connection,
    vault_id: Uuid,
    caller: Uuid,
    entry: &LogEntry,
    cak_key_id: u32,
) -> Result<(), Failure> {
    let EntryBody::Genesis {
        creator,
        keys,
        key_id,
        cak_key_id: genesis_cak,
        ..
    } = entry.body()
    else {
        return Err(Failure::new(
            ErrorCode::LogInvalid,
            "the entry is not a genesis",
        ));
    };
    let wrong = |message: String| Failure::new(ErrorCode::LogInvalid, message);
    if entry.vault_id() != vault_id {
        return Err(wrong("the genesis belongs to another vault".into()));
    }
    if *creator != caller || entry.signer() != caller {
        return Err(wrong(
            "the genesis must be created and signed by you".into(),
        ));
    }
    if *key_id != 1 || *genesis_cak != cak_key_id {
        return Err(wrong(format!(
            "the genesis must use key_id 1 and cak_key_id {cak_key_id}"
        )));
    }
    LogState::from_genesis(entry).map_err(log_failure)?;
    check_keys(conn, caller, keys)
}

/// A sealed key within the size every wrapped key obeys.
pub(super) fn sealed(blob: &api::Blob, what: &str) -> Result<Vec<u8>, Failure> {
    if blob.is_empty() || blob.len() > MAX_WRAPPED_KEY {
        return Err(Failure::bad_request(format!(
            "{what} must be 1-{MAX_WRAPPED_KEY} bytes"
        )));
    }
    Ok(blob.as_bytes().to_vec())
}

/// The keys a member holds after an add or change: those `grant` brings
/// plus, for a change, those they already `held` and still need.
///
/// - Scope All needs a CAK once the vault's is no longer derived
///   (`cak_key_id` 2 or more), and none before.
/// - Selected needs a credential key for each id of the scope, exactly one
///   per id; none for an id outside it.
/// - None needs nothing.
///
/// Anything a scope doesn't need and `grant` still carries is refused.
pub(super) fn build_keys(
    scope: &vlog::Scope,
    cak_key_id: u32,
    grant: Option<&api::GrantKeys>,
    held: Option<&GrantRow>,
) -> Result<store::GrantKeys, Failure> {
    let given_cak = grant.and_then(|g| g.wrapped_cak.as_ref());
    let given_cks = grant.map_or(&[][..], |g| &g.wrapped_cks[..]);
    let wrapped_cak = if matches!(scope, vlog::Scope::All) && cak_key_id >= 2 {
        match (given_cak, held.and_then(|h| h.wrapped_cak.as_ref())) {
            (Some(new), _) => Some(sealed(new, "wrapped_cak")?),
            (None, Some(old)) => Some(old.clone()),
            (None, None) => return Err(Failure::bad_request("the grant needs a wrapped_cak")),
        }
    } else if given_cak.is_some() {
        return Err(Failure::bad_request(
            "wrapped_cak is only for scope All once the CAK is no longer derived",
        ));
    } else {
        None
    };
    let mut wrapped_cks = Vec::new();
    match scope {
        vlog::Scope::Selected(ids) => {
            if let Some(extra) = given_cks.iter().find(|c| !ids.contains(&c.credential_id)) {
                return Err(Failure::bad_request(format!(
                    "a credential key for {} is outside the scope",
                    extra.credential_id
                )));
            }
            for id in ids {
                let mut given = given_cks.iter().filter(|c| c.credential_id == *id);
                let sealed_ck = match (given.next(), given.next()) {
                    (Some(_), Some(_)) => {
                        return Err(Failure::bad_request(format!(
                            "two credential keys for {id}"
                        )))
                    }
                    (Some(new), None) => sealed(&new.sealed, "a sealed credential key")?,
                    (None, None) => held
                        .and_then(|h| h.wrapped_cks.iter().find(|(ck, _)| ck == id))
                        .map(|(_, old)| old.clone())
                        .ok_or_else(|| {
                            Failure::bad_request(format!(
                                "the grant needs a credential key for {id}"
                            ))
                        })?,
                    (None, Some(_)) => unreachable!("an iterator never yields after None"),
                };
                wrapped_cks.push((*id, sealed_ck));
            }
        }
        _ if !given_cks.is_empty() => {
            return Err(Failure::bad_request(
                "credential keys are only for a Selected scope",
            ))
        }
        _ => {}
    }
    Ok(store::GrantKeys {
        wrapped_cak,
        wrapped_cks,
    })
}

/// While the CAK is derived from the vault key (`cak_key_id` 1), giving
/// anyone less than every credential can't be done without a rotation.
fn check_derived_cak(cak_key_id: u32, scope: &vlog::Scope) -> Result<(), Failure> {
    if cak_key_id == 1 && !matches!(scope, vlog::Scope::All) {
        return Err(Failure::new(
            ErrorCode::RotationRequired,
            "the credentials key is still derived from the vault key: rotate first",
        ));
    }
    Ok(())
}

/// The rules every appended entry obeys, on `/log` and in a rotation's
/// commit: it follows the state's head (409 `log_conflict`), its signer is a
/// manager unless they are leaving (403), an `add` carries the server's keys
/// for that user (409 `key_mismatch`), and it replays (400 `log_invalid`,
/// 409 `last_manager`). On success `state` includes the entry.
pub(super) fn apply_entry(
    conn: &Connection,
    state: &mut LogState,
    entry: &LogEntry,
) -> Result<(), Failure> {
    if entry.unsigned().prev_hash != state.head_hash {
        return Err(log_conflict(StoredHead {
            seq: state.head_seq,
            hash: state.head_hash,
        }));
    }
    let signer = entry.signer();
    let leaving = matches!(entry.body(), EntryBody::Remove { user } if *user == signer);
    if !state.is_manager(signer) && !leaving {
        return Err(forbidden("only a manager can change the members"));
    }
    if let EntryBody::Add { user, keys, .. } = entry.body() {
        check_keys(conn, *user, keys)?;
    }
    state.apply(entry).map_err(log_failure)
}

/// A member's new grant at the state's key ids, holding exactly the keys
/// their scope needs from `grant`.
pub(super) fn fresh_grant(
    user: Uuid,
    role: vlog::Role,
    scope: &vlog::Scope,
    key_id: u32,
    cak_key_id: u32,
    grant: &api::GrantKeys,
) -> Result<NewGrant, Failure> {
    Ok(NewGrant {
        user_id: user,
        role: role_from_log(role),
        scope: scope_from_log(scope),
        key_id,
        cak_key_id,
        wrapped_vk: sealed(&grant.wrapped_vk, "wrapped_vk")?,
        keys: build_keys(scope, cak_key_id, Some(grant), None)?,
    })
}

/// What an appended entry changed, for the pokes after the commit.
struct Appended {
    head: StoredHead,
    rotation_due: bool,
    /// The members after the change.
    members: Vec<Uuid>,
    /// Whoever lost access.
    gone: Option<Uuid>,
    /// What recomputing the vault's pending grants changed (spec §5.4).
    rules: rules::RecomputeEffect,
}

fn finish(
    tx: &Transaction<'_>,
    vault_id: Uuid,
    entry: &LogEntry,
    gone: Option<Uuid>,
    actor: &AuditActor,
    now: i64,
) -> Result<Appended, Failure> {
    let head = store::append_log(tx, vault_id, std::slice::from_ref(entry), actor, now)?;
    // After any append: pending grants follow the log, and members who no
    // longer match a rule are cut off (which can set `rotation_due`).
    let rules = rules::recompute(tx, vault_id, now)?;
    let vault = store::get_vault(tx, vault_id)?.ok_or_else(no_vault)?;
    Ok(Appended {
        head,
        rotation_due: vault.rotation_due.is_some(),
        members: store::vault_members(tx, vault_id)?,
        gone,
        rules,
    })
}

/// The first entry of a legacy vault's log (spec §6.2): only the owner's
/// genesis, committing to the VK as key 1 and the derived CAK as key 1.
fn append_genesis(
    tx: &Transaction<'_>,
    vault_id: Uuid,
    owner: Uuid,
    caller: Uuid,
    entry: &LogEntry,
    actor: &AuditActor,
    now: i64,
) -> Result<Appended, Failure> {
    if !matches!(entry.body(), EntryBody::Genesis { .. }) {
        return Err(Failure::new(
            ErrorCode::LogMissing,
            "this vault has no membership log yet; post its genesis first",
        ));
    }
    if owner != caller {
        return Err(forbidden("only the owner can start this vault's log"));
    }
    check_genesis(tx, vault_id, caller, entry, 1)?;
    finish(tx, vault_id, entry, None, actor, now)
}

/// Appends `entry` for `caller` and applies it to the grants.
fn append_entry(
    tx: &Transaction<'_>,
    vault_id: Uuid,
    caller: Uuid,
    entry: &LogEntry,
    grant: Option<&api::GrantKeys>,
    actor: &AuditActor,
    now: i64,
) -> Result<Appended, Failure> {
    let vault = store::get_vault(tx, vault_id)?
        .filter(|v| v.deleted_at.is_none())
        .ok_or_else(no_vault)?;
    if store::grant_for(tx, vault_id, caller)?.is_none() {
        return Err(no_vault());
    }
    if entry.signer() != caller {
        return Err(forbidden("entries must be signed by you"));
    }
    let Some(mut state) = replay_stored(tx, vault_id)? else {
        return append_genesis(tx, vault_id, vault.owner_id, caller, entry, actor, now);
    };
    // A fulfilment must be what the server's own rules computation gives
    // that user (403), before anything is written.
    if let EntryBody::Add {
        user,
        role,
        scope,
        via_rules,
        ..
    }
    | EntryBody::Change {
        user,
        role,
        scope,
        via_rules,
        ..
    } = entry.body()
    {
        if !via_rules.is_empty()
            && !rules::fulfilment_allowed(tx, vault_id, *user, *role, scope, via_rules)?
        {
            return Err(forbidden(
                "the rules don't give that user this role and scope",
            ));
        }
    }
    let before = match entry.body() {
        EntryBody::Change { user, .. } => state.member(*user).cloned(),
        _ => None,
    };
    apply_entry(tx, &mut state, entry)?;

    let mut gone = None;
    match entry.body() {
        EntryBody::Add {
            user,
            role,
            scope,
            via_rules,
            ..
        } => {
            if store::get_user(tx, *user)?.is_some_and(|u| u.disabled) {
                return Err(Failure::bad_request("that user is disabled"));
            }
            check_derived_cak(state.cak_key_id, scope)?;
            let grant = grant
                .filter(|g| g.user_id == *user)
                .ok_or_else(|| Failure::bad_request("an add needs that member's sealed keys"))?;
            let new = fresh_grant(*user, *role, scope, state.key_id, state.cak_key_id, grant)?;
            store::insert_grant(tx, vault_id, &new, now)?;
            // Added by hand (or by the rules): any exclusion is over.
            store::delete_exclusion(tx, vault_id, *user)?;
            // After the insert (which leaves the member manual). Replay has
            // checked the rules are live and give exactly this role and scope.
            if !via_rules.is_empty() {
                store::set_via_rules(tx, vault_id, *user, via_rules)?;
            }
        }
        EntryBody::Change {
            user,
            role,
            scope,
            via_rules,
            ..
        } => {
            check_derived_cak(state.cak_key_id, scope)?;
            let held = store::grant_for(tx, vault_id, *user)?.ok_or_else(|| {
                Failure::new(ErrorCode::NotAMember, "that member has no access to change")
            })?;
            let grant = match grant {
                Some(g) if g.user_id != *user => {
                    return Err(Failure::bad_request("the grant is for another member"))
                }
                other => other,
            };
            let keys = build_keys(scope, state.cak_key_id, grant, Some(&held))?;
            store::update_grant(
                tx,
                vault_id,
                *user,
                role_from_log(*role),
                &scope_from_log(scope),
                &keys,
            )?;
            // After the update (which makes the member manual).
            if !via_rules.is_empty() {
                store::set_via_rules(tx, vault_id, *user, via_rules)?;
            }
            if before.is_some_and(|old| old.scope.narrowed_by(scope)) {
                store::set_rotation_due(tx, vault_id, now)?;
            }
        }
        EntryBody::Remove { user } => {
            // Removing a live member (or leaving) sticks while rules would
            // bring them back, and so does an administrator's removal; a
            // directory-departed member's remove is only the log catching up
            // (they are offered again).
            let by_admin = store::list_members(tx, vault_id)?
                .iter()
                .any(|m| m.user_id == *user && m.removed_reason == Some(api::RemovedReason::Admin));
            if by_admin || store::grant_for(tx, vault_id, *user)?.is_some() {
                store::add_exclusion(tx, vault_id, *user, now)?;
            }
            store::delete_grant(tx, vault_id, *user)?;
            store::delete_overlays(tx, vault_id, *user)?;
            store::set_rotation_due(tx, vault_id, now)?;
            gone = Some(*user);
        }
        EntryBody::Genesis { .. } | EntryBody::Rotate { .. } => {
            return Err(Failure::new(
                ErrorCode::LogInvalid,
                "rotations are committed through /rotations",
            ))
        }
        // Mirror the rule (R7); replay has validated the entry.
        EntryBody::RuleAdd { rule } => store::insert_rule(tx, vault_id, rule, now)?,
        EntryBody::RuleRemove { rule_id } => {
            store::remove_rule(tx, vault_id, *rule_id)?;
        }
        EntryBody::RecoveryOn { .. } | EntryBody::RecoveryOff | EntryBody::Recover { .. } => {
            return Err(Failure::new(
                ErrorCode::LogInvalid,
                "recovery entries are not supported yet",
            ));
        }
    }
    finish(tx, vault_id, entry, gone, actor, now)
}

async fn run_append(
    state: &AppState,
    auth: Authed,
    ip: std::net::IpAddr,
    vault_id: Uuid,
    entry: LogEntry,
    grant: Option<api::GrantKeys>,
) -> Result<StoredHeadAndDue, Failure> {
    let now = state.now();
    let appended = state
        .db()
        .run(move |conn| -> Result<Appended, Failure> {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(StoreError::from)?;
            let actor = user_actor(&tx, &auth, ip)?;
            let appended = append_entry(
                &tx,
                vault_id,
                auth.user_id,
                &entry,
                grant.as_ref(),
                &actor,
                now,
            )?;
            tx.commit().map_err(StoreError::from)?;
            Ok(appended)
        })
        .await?;
    state.audit_written();
    state.members_changed(vault_id, &appended.members);
    if let Some(user) = appended.gone {
        state.vault_gone(vault_id, &[user]);
    }
    appended.rules.announce(state, vault_id, false);
    Ok(StoredHeadAndDue {
        head: appended.head,
        rotation_due: appended.rotation_due,
    })
}

struct StoredHeadAndDue {
    head: StoredHead,
    rotation_due: bool,
}

/// `POST /vaults/{v}/log`: a `genesis` (legacy vaults), `add`, `change`,
/// `rule_add`, `rule_remove` or `remove` signed by the caller, with the
/// subject's sealed keys for an add or a widening change. An `add` or
/// `change` with `via_rules` is accepted like any other (the log checks the
/// rules); a rule entry is mirrored into `vault_rules`; afterwards the
/// vault's pending grants are recomputed (spec §5.4) and members matching no
/// rule are cut off (§5.5). 409 `log_conflict` (with `log_head`) when it doesn't
/// follow the head, 409 `log_missing` before a genesis, 400 `log_invalid`
/// when it doesn't replay, 409 `last_manager`, `key_mismatch` and
/// `rotation_required` as documented on those codes.
pub async fn append(
    State(state): State<AppState>,
    auth: Authed,
    ClientIp(ip): ClientIp,
    Path(raw): Path<String>,
    ApiJson(req): ApiJson<api::AppendLogRequest>,
) -> Result<Json<api::AppendLogResponse>, Failure> {
    let id = vault_id(&raw)?;
    let entry = decode_entry(&req.entry)?;
    let done = run_append(&state, auth, ip, id, entry, req.grant).await?;
    Ok(Json(api::AppendLogResponse {
        head: api::LogHead {
            seq: done.head.seq,
            hash: done.head.hash.to_vec().into(),
        },
        rotation_due: done.rotation_due,
    }))
}

/// `POST /vaults/{v}/leave`: the caller's own signed `remove`.
pub async fn leave(
    State(state): State<AppState>,
    auth: Authed,
    ClientIp(ip): ClientIp,
    Path(raw): Path<String>,
    ApiJson(req): ApiJson<api::LeaveRequest>,
) -> Result<StatusCode, Failure> {
    let id = vault_id(&raw)?;
    let entry = decode_entry(&req.entry)?;
    if !matches!(entry.body(), EntryBody::Remove { user } if *user == auth.user_id) {
        return Err(Failure::bad_request("a leave entry must remove yourself"));
    }
    run_append(&state, auth, ip, id, entry, None).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /vaults/{v}/log?after=`: the entries after `seq`, oldest first.
pub async fn log(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
    query: Result<Query<api::LogQuery>, QueryRejection>,
) -> Result<Json<api::LogResponse>, Failure> {
    let id = vault_id(&raw)?;
    let Query(query) = query.map_err(|e| Failure::bad_request(e.body_text()))?;
    let entries = state
        .db()
        .run(move |conn| -> Result<Vec<Vec<u8>>, Failure> {
            let tx = conn.transaction().map_err(StoreError::from)?;
            if store::grant_for(&tx, id, auth.user_id)?.is_none() {
                return Err(no_vault());
            }
            Ok(store::load_log_after(&tx, id, query.after)?)
        })
        .await?;
    Ok(Json(api::LogResponse {
        entries: entries.into_iter().map(Into::into).collect(),
    }))
}

/// `GET /vaults/{v}/members`: any member sees everyone, including departed
/// members (an administrator removed them, or their user was deleted) whose
/// `remove` is still owed to the log.
pub async fn members(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
) -> Result<Json<api::MembersResponse>, Failure> {
    let id = vault_id(&raw)?;
    let response = state
        .db()
        .run(move |conn| -> Result<api::MembersResponse, Failure> {
            let tx = conn.transaction().map_err(StoreError::from)?;
            if store::grant_for(&tx, id, auth.user_id)?.is_none() {
                return Err(no_vault());
            }
            let vault = store::get_vault(&tx, id)?.ok_or_else(no_vault)?;
            let mut members: Vec<api::MemberOut> = store::list_members(&tx, id)?
                .into_iter()
                .map(|m| api::MemberOut {
                    user_id: m.user_id,
                    username: m.username,
                    role: m.role,
                    scope: m.scope,
                    admin_removed: m.admin_removed,
                    added_at: m.added_at,
                    via_rules: m.via_rules,
                    removed_reason: m.removed_reason,
                })
                .collect();
            // Log members with no grant row (their user was deleted).
            if let Some(log) = replay_stored(&tx, id)? {
                for (user, member) in &log.members {
                    if members.iter().any(|m| m.user_id == *user) {
                        continue;
                    }
                    members.push(api::MemberOut {
                        user_id: *user,
                        username: store::get_user(&tx, *user)?
                            .map(|u| u.username)
                            .unwrap_or_default(),
                        role: role_from_log(member.role),
                        scope: scope_from_log(&member.scope),
                        admin_removed: true,
                        added_at: 0,
                        via_rules: Vec::new(),
                        removed_reason: Some(api::RemovedReason::Admin),
                    });
                }
            }
            Ok(api::MembersResponse {
                members,
                rotation_due: vault.rotation_due.is_some(),
                key_id: vault.key_id,
            })
        })
        .await?;
    Ok(Json(response))
}

/// `GET /users?q=`: users with a key pair who aren't disabled and whose
/// username starts with `q`, for the member picker.
pub async fn users(
    State(state): State<AppState>,
    _auth: Authed,
    query: Result<Query<api::UsersQuery>, QueryRejection>,
) -> Result<Json<api::UsersResponse>, Failure> {
    let Query(query) = query.map_err(|e| Failure::bad_request(e.body_text()))?;
    let found = state
        .db()
        .run(move |conn| store::search_users(conn, &query.q))
        .await?;
    Ok(Json(api::UsersResponse {
        users: found
            .into_iter()
            .map(|u| api::UserOut {
                id: u.id,
                username: u.username,
                public_x25519: u.public_x25519.into(),
                public_ed25519: u.public_ed25519.into(),
            })
            .collect(),
    }))
}

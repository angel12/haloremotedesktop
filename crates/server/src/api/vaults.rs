//! `/vaults`, `/vaults/{v}`, `/vaults/{v}/changes`, `/vaults/{v}/records`.

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use halo_server_api::{
    ApiError, ChangesQuery, ChangesResponse, CreateVaultRequest, ErrorCode, Grant, LogHead,
    PushRequest, PushResponse, SealedCk, VaultList, VaultSummary, MAX_BATCH_RECORDS,
    MAX_CHANGES_LIMIT,
};
use halo_vault_log::LogEntry;
use rusqlite::TransactionBehavior;
use uuid::Uuid;

use super::auth::{user_actor, MAX_WRAPPED_KEY};
use super::extract::{ApiJson, Authed, ClientIp};
use super::members::check_genesis;
use super::Failure;
use crate::access::Caller;
use crate::audit::{self, AuditEvent};
use crate::store::{self, CreateVault, GrantRow, Vault};
use crate::{AppState, StoreError};

/// Longest record id and record type accepted.
pub const MAX_RECORD_ID: usize = 200;
pub const MAX_RECORD_TYPE: usize = 64;

fn summary(vault: Vault, grant: GrantRow) -> VaultSummary {
    VaultSummary {
        id: vault.id,
        owner_id: vault.owner_id,
        created_at: vault.created_at,
        grant: Grant {
            role: grant.role,
            scope: grant.scope,
            key_id: grant.key_id,
            cak_key_id: grant.cak_key_id,
            wrapped_vk: grant.wrapped_vk.into(),
            wrapped_cak: grant.wrapped_cak.map(Into::into),
            wrapped_cks: grant
                .wrapped_cks
                .into_iter()
                .map(|(credential_id, sealed)| SealedCk {
                    credential_id,
                    sealed: sealed.into(),
                })
                .collect(),
        },
        log_head: vault.log_head.map(|head| LogHead {
            seq: head.seq,
            hash: head.hash.to_vec().into(),
        }),
        rotation_due: vault.rotation_due.is_some(),
    }
}

/// A vault id from the path; anything unparsable is simply not found.
pub(super) fn vault_id(raw: &str) -> Result<Uuid, Failure> {
    Uuid::parse_str(raw).map_err(|_| Failure::not_found())
}

pub(super) fn no_vault() -> Failure {
    Failure::new(ErrorCode::NotFound, "no such vault")
}

/// `GET /vaults`: live vaults I hold a grant on, with that grant.
pub async fn list(State(state): State<AppState>, auth: Authed) -> Result<Json<VaultList>, Failure> {
    let rows = state
        .db()
        .run(move |conn| store::vaults_for_user(conn, auth.user_id))
        .await?;
    Ok(Json(VaultList {
        vaults: rows.into_iter().map(|(v, g)| summary(v, g)).collect(),
    }))
}

/// `POST /vaults`: creates the vault with my self-grant (Manager, All), or
/// re-creates one of my deleted vaults under the same id. 409
/// `vault_exists` (with my vault in the body) if I already have it live,
/// 409 `vault_id_unavailable` if the id is someone else's. The genesis must
/// be the caller's, for this vault, `key_id` 1 and `cak_key_id` 2, signed,
/// with the caller's own public keys (409 `key_mismatch` otherwise).
pub async fn create(
    State(state): State<AppState>,
    auth: Authed,
    ClientIp(ip): ClientIp,
    ApiJson(req): ApiJson<CreateVaultRequest>,
) -> Result<(StatusCode, Json<VaultSummary>), Failure> {
    if req.wrapped_vk.is_empty() || req.wrapped_vk.len() > MAX_WRAPPED_KEY {
        return Err(Failure::bad_request(format!(
            "wrapped_vk must be 1-{MAX_WRAPPED_KEY} bytes"
        )));
    }
    if req.wrapped_cak.is_empty() || req.wrapped_cak.len() > MAX_WRAPPED_KEY {
        return Err(Failure::bad_request(format!(
            "wrapped_cak must be 1-{MAX_WRAPPED_KEY} bytes"
        )));
    }
    let genesis = LogEntry::from_bytes(req.genesis.as_bytes())
        .map_err(|err| Failure::new(ErrorCode::LogInvalid, err.to_string()))?;
    let now = state.now();
    let (outcome, existing) = state
        .db()
        .run(
            move |conn| -> Result<(CreateVault, Option<VaultSummary>), Failure> {
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(StoreError::from)?;
                check_genesis(&tx, req.id, auth.user_id, &genesis, 2)?;
                let outcome = store::create_vault_with_genesis(
                    &tx,
                    &genesis,
                    req.wrapped_vk.as_bytes(),
                    req.wrapped_cak.as_bytes(),
                    now,
                )?;
                if matches!(outcome, CreateVault::Created | CreateVault::Recreated) {
                    let event =
                        AuditEvent::new(user_actor(&tx, &auth, ip)?, audit::vault::VAULT_CREATED)
                            .target_vault(req.id);
                    store::audit::append(&tx, &event, now)?;
                }
                let vault = store::get_vault(&tx, req.id)?;
                let grant = store::grant_for(&tx, req.id, auth.user_id)?;
                tx.commit().map_err(StoreError::from)?;
                Ok((outcome, vault.zip(grant).map(|(v, g)| summary(v, g))))
            },
        )
        .await?;
    state.audit_written();
    match (outcome, existing) {
        (CreateVault::Created | CreateVault::Recreated, Some(created)) => {
            Ok((StatusCode::CREATED, Json(created)))
        }
        (CreateVault::ExistsLive, Some(mine)) => Err(Failure(ApiError {
            vault: Some(Box::new(mine)),
            ..ApiError::new(ErrorCode::VaultExists, "you already have this vault")
        })),
        (CreateVault::Unavailable, _) => Err(Failure::new(
            ErrorCode::VaultIdUnavailable,
            "this vault id is taken; use a new one",
        )),
        _ => Err(Failure::internal()),
    }
}

/// `DELETE /vaults/{v}`: owner only. Tombstones the vault, erases its
/// records and tells every member's stream `vault_gone`.
pub async fn delete(
    State(state): State<AppState>,
    auth: Authed,
    ClientIp(ip): ClientIp,
    Path(raw): Path<String>,
) -> Result<StatusCode, Failure> {
    let id = vault_id(&raw)?;
    let now = state.now();
    let members = state
        .db()
        .run(move |conn| -> Result<Vec<Uuid>, Failure> {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(StoreError::from)?;
            let vault = store::get_vault(&tx, id)?
                .filter(|v| v.deleted_at.is_none())
                .ok_or_else(no_vault)?;
            if store::grant_for(&tx, id, auth.user_id)?.is_none() {
                return Err(no_vault());
            }
            if vault.owner_id != auth.user_id {
                return Err(Failure::new(
                    ErrorCode::Forbidden,
                    "only the owner can delete a vault",
                ));
            }
            let members = store::delete_vault(&tx, id, now)?.unwrap_or_default();
            let event = AuditEvent::new(user_actor(&tx, &auth, ip)?, audit::vault::VAULT_DELETED)
                .target_vault(id);
            store::audit::append(&tx, &event, now)?;
            tx.commit().map_err(StoreError::from)?;
            Ok(members)
        })
        .await?;
    state.audit_written();
    state.vault_gone(id, &members);
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /vaults/{v}/changes?cursor=&limit=`: the records my grant may read
/// (spec §2); the others only advance the cursor.
pub async fn changes(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
    query: Result<Query<ChangesQuery>, QueryRejection>,
) -> Result<Json<ChangesResponse>, Failure> {
    let id = vault_id(&raw)?;
    let Query(query) = query.map_err(|e| Failure::bad_request(e.body_text()))?;
    let cursor = query.cursor.unwrap_or(0);
    let limit = query
        .limit
        .unwrap_or(MAX_CHANGES_LIMIT)
        .clamp(1, MAX_CHANGES_LIMIT);
    let page = state
        .db()
        .run(move |conn| -> Result<ChangesResponse, Failure> {
            // One read transaction: the grant check and the page see the same snapshot.
            let tx = conn.transaction().map_err(StoreError::from)?;
            let grant = store::grant_for(&tx, id, auth.user_id)?.ok_or_else(no_vault)?;
            let caller = Caller::new(auth.user_id, grant.role, grant.scope);
            let page = store::changes(&tx, id, &caller, cursor, limit)?;
            tx.commit().map_err(StoreError::from)?;
            if cursor > page.head {
                return Err(Failure(ApiError {
                    head: Some(page.head),
                    ..ApiError::new(
                        ErrorCode::CursorAhead,
                        "the server has fewer changes than this cursor; pull from 0",
                    )
                }));
            }
            Ok(page)
        })
        .await?;
    Ok(Json(page))
}

/// A record id and type within the limits every record obeys.
pub(super) fn check_id_and_type(id: &str, rtype: &str) -> Result<(), Failure> {
    if id.is_empty() || id.len() > MAX_RECORD_ID {
        return Err(Failure::bad_request(format!(
            "record ids must be 1-{MAX_RECORD_ID} bytes"
        )));
    }
    if rtype.is_empty() || rtype.len() > MAX_RECORD_TYPE {
        return Err(Failure::bad_request(format!(
            "record types must be 1-{MAX_RECORD_TYPE} bytes"
        )));
    }
    Ok(())
}

fn check_batch(req: &PushRequest) -> Result<(), Failure> {
    if req.records.len() > MAX_BATCH_RECORDS {
        return Err(Failure::new(
            ErrorCode::TooManyRecords,
            format!("at most {MAX_BATCH_RECORDS} records per request"),
        ));
    }
    req.records
        .iter()
        .try_for_each(|record| check_id_and_type(&record.id, &record.rtype))
}

/// `POST /vaults/{v}/records`: per record `ok(seq)`, `conflict(server copy)`,
/// `stale_key` or `forbidden`, as my role and scope allow (spec §2).
pub async fn push(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
    ApiJson(req): ApiJson<PushRequest>,
) -> Result<Json<PushResponse>, Failure> {
    let id = vault_id(&raw)?;
    check_batch(&req)?;
    let now = state.now();
    let (outcome, members) = state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(StoreError::from)?;
            let grant = store::grant_for(&tx, id, auth.user_id)?.ok_or_else(no_vault)?;
            let caller = Caller::new(auth.user_id, grant.role, grant.scope);
            let outcome = store::apply_push(&tx, id, &caller, &req.records, now)?;
            let members = store::vault_members(&tx, id)?;
            tx.commit().map_err(StoreError::from)?;
            Ok((outcome, members))
        })
        .await?;
    if let Some(seq) = outcome.last_seq {
        state.vault_changed(id, seq, &members);
    }
    Ok(Json(PushResponse {
        results: outcome.results,
    }))
}

//! The server's recovery key and its holders (spec §3, §7.3):
//! `/recovery/key`, `/recovery/successor`, `/recovery/holders`,
//! `/recovery/seed`, and break-glass challenges (`/recovery/challenge`);
//! recovery requests (`/me/recovery-request`, `/recovery/requests`) and
//! `/users/{id}/key-reset`.
//!
//! "Holder" means a confirmed Recovery admin, or an access token that
//! proved the recovery key by answering a challenge ([`require_holder`]).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use ed25519_dalek::{Signature, VerifyingKey};
use halo_core_vault::{fingerprint, UserPublicKeys};
use halo_server_api::{
    ApproveRequest, Blob, Challenge, ChallengeAnswer, ErrorCode, Holder,
    HolderState as WireHolderState, MyRecoveryRequest, MySeed, OpenRequest, PostSuccessor,
    PutRecoveryKey, RecoveryKeyInfo, RecoveryRequestBody, RequestState, ShareSeed,
};
use halo_vault_log::{PublicKeys, SignedKeyReset, SignedSuccessor};
use rand::rngs::OsRng;
use rand::RngCore;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use uuid::Uuid;

use super::auth::{check_wrapped, user_actor};
use super::extract::{ApiJson, Authed, ClientIp};
use super::Failure;
use crate::audit::{self, AuditActor, AuditEvent};
use crate::recovery::{self as requests, RequestsNotice};
use crate::store::recovery::{self as recovery_store, HolderState, RecoveryKeyRow, RequestRow};
use crate::store::{self};
use crate::{AppState, StoreError};

/// Longest sealed seed accepted (as for wrapped keys).
pub const MAX_SEALED_SEED: usize = 4096;

/// How long a break-glass challenge can be answered.
pub const CHALLENGE_TTL_SECS: i64 = 5 * 60;

/// Length of a challenge nonce.
pub const NONCE_LEN: usize = 32;

/// Domain separation prefix of a break-glass answer: the recovery Ed25519
/// key signs `PROOF_CONTEXT ‖ nonce ‖ device id`.
pub const PROOF_CONTEXT: &[u8] = b"halo recovery proof v1";

fn immediate(conn: &mut Connection) -> Result<Transaction<'_>, Failure> {
    Ok(conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(StoreError::from)?)
}

fn not_set_up() -> Failure {
    Failure::new(
        ErrorCode::RecoveryNotSetUp,
        "this server has no recovery key yet",
    )
}

fn not_holder() -> Failure {
    Failure::new(
        ErrorCode::NotRecoveryAdmin,
        "only a Recovery admin holding the recovery key can do this",
    )
}

fn statement_invalid(message: &str) -> Failure {
    Failure::new(ErrorCode::StatementInvalid, message)
}

/// Two 32-byte public keys, else 400.
fn public_keys(x25519: &Blob, ed25519: &Blob) -> Result<PublicKeys, Failure> {
    let keys = UserPublicKeys::from_slices(x25519.as_bytes(), ed25519.as_bytes())
        .map_err(|_| Failure::bad_request("public keys must be 32 bytes each"))?;
    Ok(PublicKeys {
        x25519: keys.x25519,
        ed25519: keys.ed25519,
    })
}

/// A sealed seed of 1–[`MAX_SEALED_SEED`] bytes, else 400.
fn sealed_seed(blob: &Blob) -> Result<&[u8], Failure> {
    if blob.is_empty() || blob.len() > MAX_SEALED_SEED {
        return Err(Failure::bad_request(format!(
            "a sealed seed must be 1-{MAX_SEALED_SEED} bytes"
        )));
    }
    Ok(blob.as_bytes())
}

/// The recovery fingerprint as six groups of five digits.
fn fingerprint_text(keys: &PublicKeys) -> String {
    fingerprint(&UserPublicKeys {
        x25519: keys.x25519,
        ed25519: keys.ed25519,
    })
    .display()
}

/// The current key and every successor statement, oldest first.
fn key_info(conn: &Connection) -> Result<Option<RecoveryKeyInfo>, StoreError> {
    let chain = recovery_store::key_chain(conn)?;
    let Some(current) = chain.iter().find(|k| k.replaced_at.is_none()) else {
        return Ok(None);
    };
    Ok(Some(RecoveryKeyInfo {
        public_x25519: Blob(current.public.x25519.to_vec()),
        public_ed25519: Blob(current.public.ed25519.to_vec()),
        created_at: current.created_at,
        successors: chain
            .iter()
            .filter_map(|k| k.successor.clone())
            .map(Blob)
            .collect(),
    }))
}

/// How a caller holds the recovery key.
#[derive(Debug, Clone)]
pub(crate) struct HolderAccess {
    /// The current key.
    pub key: RecoveryKeyRow,
    /// Through a break-glass proof rather than as a confirmed holder.
    pub break_glass: bool,
}

impl HolderAccess {
    /// The audit actor: the user, or for a break-glass session the user
    /// acting through the recovery key (`actor_kind` `recovery`).
    pub fn actor(
        &self,
        conn: &Connection,
        auth: &Authed,
        ip: std::net::IpAddr,
    ) -> Result<AuditActor, StoreError> {
        let actor = user_actor(conn, auth, ip)?;
        Ok(if self.break_glass {
            AuditActor::recovery(auth.user_id, actor.name, Some(ip), Some(auth.device_id))
        } else {
            actor
        })
    }
}

/// The holder check: a confirmed holder (`recovery_admin` set and a seed
/// for the current key), or an access token with a live proof for the
/// current key. 404 `recovery_not_set_up` without a key, 403
/// `not_recovery_admin` otherwise.
pub(crate) fn require_holder(
    conn: &Connection,
    auth: &Authed,
    token_hash: &[u8; 32],
    now: i64,
) -> Result<HolderAccess, Failure> {
    let key = recovery_store::current_key(conn)?.ok_or_else(not_set_up)?;
    if store::is_recovery_admin(conn, auth.user_id)?
        && recovery_store::holder_seed(conn, auth.user_id)?.is_some()
    {
        return Ok(HolderAccess {
            key,
            break_glass: false,
        });
    }
    if recovery_store::proof_for(conn, token_hash, now)? == Some(key.id) {
        return Ok(HolderAccess {
            key,
            break_glass: true,
        });
    }
    Err(not_holder())
}

/// Tells the flagged users other than `except` how many holders wait.
fn notice(conn: &Connection, except: Uuid) -> Result<(Vec<Uuid>, u32), StoreError> {
    let (mut holders, waiting) = recovery_store::holders_notice(conn)?;
    holders.retain(|h| *h != except);
    Ok((holders, waiting))
}

/// `GET /recovery/key` (any signed-in user): the current key and its
/// successor chain; 404 `recovery_not_set_up`.
pub async fn get_key(
    State(state): State<AppState>,
    _auth: Authed,
) -> Result<Json<RecoveryKeyInfo>, Failure> {
    let info = state.db().run(|conn| key_info(conn)).await?;
    info.map(Json).ok_or_else(not_set_up)
}

/// `PUT /recovery/key`: a flagged user with a key pair sets up the first
/// key and becomes its first confirmed holder. 409 `recovery_exists` once
/// the server has one.
pub async fn put_key(
    State(state): State<AppState>,
    auth: Authed,
    ClientIp(ip): ClientIp,
    ApiJson(req): ApiJson<PutRecoveryKey>,
) -> Result<(StatusCode, Json<RecoveryKeyInfo>), Failure> {
    let public = public_keys(&req.public_x25519, &req.public_ed25519)?;
    sealed_seed(&req.sealed_seed)?;
    let now = state.now();
    let (info, notice) = state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            let tx = immediate(conn)?;
            if !store::is_recovery_admin(&tx, auth.user_id)? {
                return Err(not_holder());
            }
            if store::get_key_pair(&tx, auth.user_id)?.is_none() {
                return Err(Failure::new(
                    ErrorCode::Forbidden,
                    "set up your Halo keys before the recovery key",
                ));
            }
            let Some(id) = recovery_store::insert_first_key(&tx, &public, auth.user_id, now)?
            else {
                return Err(Failure::new(
                    ErrorCode::RecoveryExists,
                    "this server already has a recovery key",
                ));
            };
            recovery_store::flag_holder(&tx, auth.user_id, Some(auth.user_id), now)?;
            recovery_store::share_seed(
                &tx,
                auth.user_id,
                req.sealed_seed.as_bytes(),
                id,
                auth.user_id,
                now,
            )?;
            let event = AuditEvent::new(
                user_actor(&tx, &auth, ip)?,
                audit::recovery::RECOVERY_KEY_CREATED,
            )
            .detail("key_id", id)
            .detail("fingerprint", fingerprint_text(&public));
            store::audit::append(&tx, &event, now)?;
            let info = key_info(&tx)?.ok_or_else(Failure::internal)?;
            let notice = notice(&tx, auth.user_id)?;
            tx.commit().map_err(StoreError::from)?;
            Ok((info, notice))
        })
        .await?;
    state.audit_written();
    state.recovery_holders_changed(&notice.0, notice.1);
    Ok((StatusCode::CREATED, Json(info)))
}

/// `POST /recovery/successor` (holder): replaces the key with the one a
/// valid `successor` statement from the current key names, storing the new
/// seed for the confirmed holders it was sealed to; every other holder
/// waits again.
pub async fn successor(
    State(state): State<AppState>,
    auth: Authed,
    ClientIp(ip): ClientIp,
    ApiJson(req): ApiJson<PostSuccessor>,
) -> Result<Json<RecoveryKeyInfo>, Failure> {
    let new = public_keys(&req.public_x25519, &req.public_ed25519)?;
    let signed = SignedSuccessor::from_bytes(req.statement.as_bytes())
        .map_err(|_| statement_invalid("the successor statement is malformed"))?;
    signed
        .verify()
        .map_err(|_| statement_invalid("the successor statement's signature is invalid"))?;
    let mut keep = Vec::with_capacity(req.sealed_seeds.len());
    for seed in &req.sealed_seeds {
        sealed_seed(&seed.sealed)?;
        if keep.contains(&seed.user_id) {
            return Err(Failure::bad_request("a holder is named twice"));
        }
        keep.push(seed.user_id);
    }
    let now = state.now();
    let (info, notice) = state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            let tx = immediate(conn)?;
            let access = require_holder(&tx, &auth, &auth.token_hash, now)?;
            let st = signed.statement;
            if st.old != access.key.public {
                return Err(statement_invalid(
                    "the statement doesn't start from the current recovery key",
                ));
            }
            if st.new != new {
                return Err(statement_invalid(
                    "the statement names other keys than the ones sent",
                ));
            }
            if recovery_store::key_chain(&tx)?
                .iter()
                .any(|k| k.public == new)
            {
                return Err(statement_invalid(
                    "the new key is the current key or an earlier one",
                ));
            }
            for user in &keep {
                if !store::is_recovery_admin(&tx, *user)?
                    || recovery_store::holder_seed(&tx, *user)?.is_none()
                {
                    return Err(Failure::bad_request(format!(
                        "{user} is not a confirmed Recovery admin"
                    )));
                }
            }
            let actor = access.actor(&tx, &auth, ip)?;
            let id = recovery_store::replace_key(
                &tx,
                &new,
                req.statement.as_bytes(),
                auth.user_id,
                now,
            )?;
            recovery_store::clear_seeds_except(&tx, &keep)?;
            for seed in &req.sealed_seeds {
                recovery_store::share_seed(
                    &tx,
                    seed.user_id,
                    seed.sealed.as_bytes(),
                    id,
                    auth.user_id,
                    now,
                )?;
            }
            let event = AuditEvent::new(actor, audit::recovery::RECOVERY_KEY_REPLACED)
                .detail("key_id", id)
                .detail("fingerprint", fingerprint_text(&new))
                .detail("holders_kept", keep.len());
            store::audit::append(&tx, &event, now)?;
            let info = key_info(&tx)?.ok_or_else(Failure::internal)?;
            let notice = notice(&tx, auth.user_id)?;
            tx.commit().map_err(StoreError::from)?;
            Ok((info, notice))
        })
        .await?;
    state.audit_written();
    state.recovery_holders_changed(&notice.0, notice.1);
    Ok(Json(info))
}

/// `GET /recovery/holders` (holder): every flagged user with a key pair,
/// confirmed or waiting, with their public keys.
pub async fn holders(
    State(state): State<AppState>,
    auth: Authed,
) -> Result<Json<Vec<Holder>>, Failure> {
    let now = state.now();
    let rows = state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            require_holder(conn, &auth, &auth.token_hash, now)?;
            Ok(recovery_store::holders(conn)?)
        })
        .await?;
    Ok(Json(
        rows.into_iter()
            .filter_map(|row| {
                let public = row.public?;
                Some(Holder {
                    user_id: row.user_id,
                    username: row.username,
                    state: match row.state {
                        HolderState::Waiting => WireHolderState::Waiting,
                        HolderState::Confirmed => WireHolderState::Confirmed,
                    },
                    public_x25519: Blob(public.x25519.to_vec()),
                    public_ed25519: Blob(public.ed25519.to_vec()),
                })
            })
            .collect(),
    ))
}

/// `PUT /recovery/holders/{user}` (holder): shares the current seed with a
/// waiting Recovery admin. 404 if the user isn't flagged, 400 without a key
/// pair, 409 if already confirmed.
pub async fn share(
    State(state): State<AppState>,
    auth: Authed,
    ClientIp(ip): ClientIp,
    Path(raw): Path<String>,
    ApiJson(req): ApiJson<ShareSeed>,
) -> Result<StatusCode, Failure> {
    let user_id = Uuid::parse_str(&raw).map_err(|_| Failure::not_found())?;
    sealed_seed(&req.sealed_seed)?;
    let now = state.now();
    let notice = state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            let tx = immediate(conn)?;
            let access = require_holder(&tx, &auth, &auth.token_hash, now)?;
            let target = store::get_user(&tx, user_id)?;
            let flagged = store::is_recovery_admin(&tx, user_id)?;
            let state = recovery_store::holder_state(&tx, user_id)?;
            let (Some(target), true, Some(state)) = (target, flagged, state) else {
                return Err(Failure::new(
                    ErrorCode::NotFound,
                    "that user is not a Recovery admin",
                ));
            };
            if state == HolderState::Confirmed {
                return Err(Failure::new(
                    ErrorCode::Conflict,
                    "that Recovery admin already has the recovery key",
                ));
            }
            if store::get_key_pair(&tx, user_id)?.is_none() {
                return Err(Failure::bad_request("that user has no key pair"));
            }
            recovery_store::share_seed(
                &tx,
                user_id,
                req.sealed_seed.as_bytes(),
                access.key.id,
                auth.user_id,
                now,
            )?;
            let event = AuditEvent::new(
                access.actor(&tx, &auth, ip)?,
                audit::recovery::RECOVERY_HOLDER_CONFIRMED,
            )
            .target_user(user_id, target.username);
            store::audit::append(&tx, &event, now)?;
            let notice = notice(&tx, auth.user_id)?;
            tx.commit().map_err(StoreError::from)?;
            Ok(notice)
        })
        .await?;
    state.audit_written();
    state.recovery_holders_changed(&notice.0, notice.1);
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /recovery/seed`: the caller's own sealed seed. 404 while they wait;
/// 403 unless they are a Recovery admin.
pub async fn seed(State(state): State<AppState>, auth: Authed) -> Result<Json<MySeed>, Failure> {
    let mine = state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            let key = recovery_store::current_key(conn)?.ok_or_else(not_set_up)?;
            if !store::is_recovery_admin(conn, auth.user_id)? {
                return Err(not_holder());
            }
            let (sealed, _) =
                recovery_store::holder_seed(conn, auth.user_id)?.ok_or_else(|| {
                    Failure::new(
                        ErrorCode::NotFound,
                        "waiting for a Recovery admin to share the recovery key",
                    )
                })?;
            Ok(MySeed {
                sealed_seed: Blob(sealed),
                recovery_key_created_at: key.created_at,
            })
        })
        .await?;
    Ok(Json(mine))
}

/// `POST /recovery/challenge` (any signed-in user, while a key exists): a
/// nonce for this device to sign with the recovery key, valid
/// [`CHALLENGE_TTL_SECS`].
pub async fn challenge(
    State(state): State<AppState>,
    auth: Authed,
) -> Result<Json<Challenge>, Failure> {
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let now = state.now();
    state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            let tx = immediate(conn)?;
            recovery_store::current_key(&tx)?.ok_or_else(not_set_up)?;
            recovery_store::insert_challenge(
                &tx,
                &nonce,
                auth.device_id,
                now + CHALLENGE_TTL_SECS,
                now,
            )?;
            tx.commit().map_err(StoreError::from)?;
            Ok(())
        })
        .await?;
    Ok(Json(Challenge {
        nonce: Blob(nonce.to_vec()),
    }))
}

/// Whether `signature` is the recovery key's over
/// `PROOF_CONTEXT ‖ nonce ‖ device`.
fn proof_verifies(key: &PublicKeys, nonce: &[u8], device: Uuid, signature: &[u8]) -> bool {
    let Ok(signature) = <[u8; 64]>::try_from(signature) else {
        return false;
    };
    let Ok(key) = VerifyingKey::from_bytes(&key.ed25519) else {
        return false;
    };
    let mut message = Vec::with_capacity(PROOF_CONTEXT.len() + nonce.len() + 16);
    message.extend_from_slice(PROOF_CONTEXT);
    message.extend_from_slice(nonce);
    message.extend_from_slice(device.as_bytes());
    key.verify_strict(&message, &Signature::from_bytes(&signature))
        .is_ok()
}

/// `POST /recovery/challenge/answer`: a valid signature by the current key
/// over this device's unexpired challenge lets the calling access token use
/// the holder endpoints until it expires. Each nonce is answered once,
/// right or wrong; 400 `statement_invalid` otherwise. A right answer is
/// recorded as `recovery.break_glass_used`.
pub async fn answer(
    State(state): State<AppState>,
    auth: Authed,
    ClientIp(ip): ClientIp,
    ApiJson(req): ApiJson<ChallengeAnswer>,
) -> Result<StatusCode, Failure> {
    let now = state.now();
    state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            let tx = immediate(conn)?;
            let key = recovery_store::current_key(&tx)?.ok_or_else(not_set_up)?;
            let live =
                recovery_store::take_challenge(&tx, req.nonce.as_bytes(), auth.device_id, now)?;
            let valid = live
                && proof_verifies(
                    &key.public,
                    req.nonce.as_bytes(),
                    auth.device_id,
                    req.signature.as_bytes(),
                );
            if valid {
                let expires_at = recovery_store::access_token_expiry(&tx, &auth.token_hash)?
                    .ok_or_else(Failure::unauthorized)?;
                recovery_store::insert_proof(&tx, &auth.token_hash, key.id, expires_at, now)?;
                let event = AuditEvent::new(
                    user_actor(&tx, &auth, ip)?,
                    audit::recovery::RECOVERY_BREAK_GLASS_USED,
                )
                .detail("key_id", key.id);
                store::audit::append(&tx, &event, now)?;
            }
            // Commit either way: a wrong answer still uses up the nonce.
            tx.commit().map_err(StoreError::from)?;
            if valid {
                Ok(())
            } else {
                Err(statement_invalid(
                    "that answer doesn't match a challenge for this device and the recovery key",
                ))
            }
        })
        .await?;
    state.audit_written();
    Ok(StatusCode::NO_CONTENT)
}

fn no_request() -> Failure {
    Failure::new(ErrorCode::NoRequest, "there is no open recovery request")
}

/// Expires overdue requests before a request path reads or decides one
/// ([`requests::sweep_and_announce`]).
async fn sweep(state: &AppState, now: i64) -> Result<(), Failure> {
    requests::sweep_and_announce(state, now).await?;
    Ok(())
}

fn my_view(conn: &Connection, request: &RequestRow) -> Result<MyRecoveryRequest, StoreError> {
    Ok(MyRecoveryRequest {
        id: request.id,
        state: request.state,
        created_at: request.created_at,
        expires_at: request.expires_at,
        vaults: requests::request_vaults(conn, request)?,
    })
}

/// `POST /me/recovery-request`: asks for a recovery with a new key pair (a
/// user with a key pair, or whose keys an admin reset). Validated like
/// `PUT /me/keypair`; 404 without a key pair (set one up instead), 409
/// `request_pending` while one is open. 201 with the request.
pub async fn create_request(
    State(state): State<AppState>,
    auth: Authed,
    ClientIp(ip): ClientIp,
    ApiJson(req): ApiJson<RecoveryRequestBody>,
) -> Result<(StatusCode, Json<MyRecoveryRequest>), Failure> {
    let public = public_keys(&req.public_x25519, &req.public_ed25519)?;
    check_wrapped(
        req.wrapped_by_passphrase.as_bytes(),
        "wrapped_by_passphrase",
    )?;
    check_wrapped(req.wrapped_by_recovery.as_bytes(), "wrapped_by_recovery")?;
    let now = state.now();
    sweep(&state, now).await?;
    let (view, notice) = state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            let tx = immediate(conn)?;
            let old = store::stored_public_keys(&tx, auth.user_id)?.ok_or_else(|| {
                Failure::new(
                    ErrorCode::NotFound,
                    "no key pair to recover; set one up instead",
                )
            })?;
            if old == public {
                return Err(Failure::bad_request(
                    "the new keys are the ones the server already has",
                ));
            }
            let ip_text = ip.to_string();
            let new = recovery_store::NewRequest {
                user_id: auth.user_id,
                public: &public,
                wrapped_by_passphrase: req.wrapped_by_passphrase.as_bytes(),
                wrapped_by_recovery: req.wrapped_by_recovery.as_bytes(),
                device_id: auth.device_id,
                ip: &ip_text,
            };
            let request = recovery_store::insert_request(&tx, &new, now)?.ok_or_else(|| {
                Failure::new(
                    ErrorCode::RequestPending,
                    "a recovery request is already open; cancel it first",
                )
            })?;
            let actor = user_actor(&tx, &auth, ip)?;
            let event = AuditEvent::new(actor.clone(), audit::recovery::RECOVERY_REQUEST_CREATED)
                .target_user(auth.user_id, actor.name.clone().unwrap_or_default())
                .detail("request_id", request.id.to_string())
                .detail("fingerprint", requests::fingerprint_text(&public))
                .detail("expires_at", request.expires_at);
            store::audit::append(&tx, &event, now)?;
            let view = my_view(&tx, &request)?;
            let notice = RequestsNotice::read(&tx)?;
            tx.commit().map_err(StoreError::from)?;
            Ok((view, notice))
        })
        .await?;
    state.audit_written();
    notice.announce(&state);
    Ok((StatusCode::CREATED, Json(view)))
}

/// `GET /me/recovery-request`: the caller's latest request, with its vaults
/// once approved; 404 `no_request`.
pub async fn my_request(
    State(state): State<AppState>,
    auth: Authed,
) -> Result<Json<MyRecoveryRequest>, Failure> {
    let now = state.now();
    sweep(&state, now).await?;
    let view = state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            let request = recovery_store::latest_request(conn, auth.user_id)?.ok_or_else(|| {
                Failure::new(ErrorCode::NoRequest, "you have no recovery request")
            })?;
            Ok(my_view(conn, &request)?)
        })
        .await?;
    Ok(Json(view))
}

/// `DELETE /me/recovery-request`: cancels the caller's open request
/// (`recovery.request_cancelled`); 404 `no_request`.
pub async fn cancel_request(
    State(state): State<AppState>,
    auth: Authed,
    ClientIp(ip): ClientIp,
) -> Result<StatusCode, Failure> {
    let now = state.now();
    sweep(&state, now).await?;
    let notice = state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            let tx = immediate(conn)?;
            let request =
                recovery_store::open_request_for(&tx, auth.user_id)?.ok_or_else(no_request)?;
            recovery_store::close_request(
                &tx,
                request.id,
                RequestState::Cancelled,
                None,
                None,
                now,
            )?;
            let actor = user_actor(&tx, &auth, ip)?;
            let event = AuditEvent::new(actor.clone(), audit::recovery::RECOVERY_REQUEST_CANCELLED)
                .target_user(auth.user_id, actor.name.clone().unwrap_or_default())
                .detail("request_id", request.id.to_string());
            store::audit::append(&tx, &event, now)?;
            let notice = RequestsNotice::read(&tx)?;
            tx.commit().map_err(StoreError::from)?;
            Ok(notice)
        })
        .await?;
    state.audit_written();
    notice.announce(&state);
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /recovery/requests` (holder): the open requests, oldest first, with
/// the user's vault counts: `recoverable_vaults` (log lists them, recovery
/// on) and `manager_vaults` (the others).
pub async fn requests(
    State(state): State<AppState>,
    auth: Authed,
) -> Result<Json<Vec<OpenRequest>>, Failure> {
    let now = state.now();
    sweep(&state, now).await?;
    let list = state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            require_holder(conn, &auth, &auth.token_hash, now)?;
            let mut out = Vec::new();
            for request in recovery_store::open_requests(conn)? {
                let username = store::get_user(conn, request.user_id)?
                    .map(|u| u.username)
                    .unwrap_or_default();
                let device_name = Some(requests::request_device_label(conn, &request)?);
                let old = store::stored_public_keys(conn, request.user_id)?;
                let vaults = recovery_store::logged_vaults(conn, request.user_id)?;
                let recoverable = vaults.iter().filter(|v| v.recoverable).count();
                let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
                out.push(OpenRequest {
                    id: request.id,
                    user_id: request.user_id,
                    username,
                    created_at: request.created_at,
                    expires_at: request.expires_at,
                    device_name,
                    ip: request.ip,
                    public_x25519: Blob(request.public.x25519.to_vec()),
                    public_ed25519: Blob(request.public.ed25519.to_vec()),
                    old_public_x25519: old.map(|k| Blob(k.x25519.to_vec())),
                    old_public_ed25519: old.map(|k| Blob(k.ed25519.to_vec())),
                    recoverable_vaults: count(recoverable),
                    manager_vaults: count(vaults.len() - recoverable),
                });
            }
            Ok(out)
        })
        .await?;
    Ok(Json(list))
}

/// The open request `id`: 404 `no_request` when unknown or decided, 404
/// `request_expired` when it expired.
fn open_request(conn: &Connection, id: Uuid) -> Result<RequestRow, Failure> {
    let request = recovery_store::get_request(conn, id)?.ok_or_else(no_request)?;
    match request.state {
        RequestState::Open => Ok(request),
        RequestState::Expired => Err(Failure::new(
            ErrorCode::RequestExpired,
            "this recovery request expired",
        )),
        _ => Err(no_request()),
    }
}

/// `POST /recovery/requests/{id}/approve` (holder): checks the signed
/// `key_reset` against the current recovery key, the request (its id, user
/// and new keys) and the user's current public keys, else 400
/// `statement_invalid`; then swaps the keys in one transaction
/// ([`requests::approve`]). Holders can't approve their own request (403).
pub async fn approve(
    State(state): State<AppState>,
    auth: Authed,
    ClientIp(ip): ClientIp,
    Path(raw): Path<String>,
    ApiJson(req): ApiJson<ApproveRequest>,
) -> Result<StatusCode, Failure> {
    let id = Uuid::parse_str(&raw).map_err(|_| no_request())?;
    let now = state.now();
    sweep(&state, now).await?;
    let approval = state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            let tx = immediate(conn)?;
            let access = require_holder(&tx, &auth, &auth.token_hash, now)?;
            let request = open_request(&tx, id)?;
            if request.user_id == auth.user_id {
                return Err(Failure::new(
                    ErrorCode::Forbidden,
                    "another Recovery admin must approve your own request",
                ));
            }
            if !requests::requester_live(&tx, &request)? {
                return Err(Failure::new(ErrorCode::Forbidden, requests::REQUESTER_GONE));
            }
            let signed = SignedKeyReset::from_bytes(req.statement.as_bytes())
                .map_err(|_| statement_invalid("the key_reset statement is malformed"))?;
            signed
                .verify(&access.key.public.ed25519)
                .map_err(|_| statement_invalid("the statement isn't signed by the recovery key"))?;
            let st = &signed.statement;
            let old = store::stored_public_keys(&tx, request.user_id)?;
            if st.request_id != request.id
                || st.user_id != request.user_id
                || st.new != request.public
                || Some(st.old) != old
            {
                return Err(statement_invalid(
                    "the statement doesn't match this request and the user's keys",
                ));
            }
            let user = store::get_user(&tx, auth.user_id)?.map(|u| u.username);
            let actor = AuditActor::recovery(auth.user_id, user, Some(ip), Some(auth.device_id));
            let approval = requests::approve(
                &tx,
                &request,
                Some(req.statement.as_bytes()),
                Some(auth.user_id),
                &actor,
                now,
            )?;
            tx.commit().map_err(StoreError::from)?;
            Ok(approval)
        })
        .await?;
    state.audit_written();
    approval.announce(&state);
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /recovery/requests/{id}/deny` (holder): ends an open request
/// (`recovery.request_denied`).
pub async fn deny(
    State(state): State<AppState>,
    auth: Authed,
    ClientIp(ip): ClientIp,
    Path(raw): Path<String>,
) -> Result<StatusCode, Failure> {
    let id = Uuid::parse_str(&raw).map_err(|_| no_request())?;
    let now = state.now();
    sweep(&state, now).await?;
    let (user, notice) = state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            let tx = immediate(conn)?;
            let access = require_holder(&tx, &auth, &auth.token_hash, now)?;
            let request = open_request(&tx, id)?;
            let actor = access.actor(&tx, &auth, ip)?;
            let notice = requests::deny(&tx, &request, Some(auth.user_id), &actor, now)?;
            tx.commit().map_err(StoreError::from)?;
            Ok((request.user_id, notice))
        })
        .await?;
    state.audit_written();
    state.recovery_request_decided(user, RequestState::Denied);
    notice.announce(&state);
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /users/{id}/key-reset` (any signed-in user): the signed `key_reset`
/// statement of the user's latest approved recovery, as
/// `{ "statement": … }`; 404 when there is none.
pub async fn key_reset(
    State(state): State<AppState>,
    _auth: Authed,
    Path(raw): Path<String>,
) -> Result<Json<ApproveRequest>, Failure> {
    let user = Uuid::parse_str(&raw).map_err(|_| Failure::not_found())?;
    let statement = state
        .db()
        .run(move |conn| store::key_reset_statement(conn, user))
        .await?
        .ok_or_else(|| Failure::new(ErrorCode::NotFound, "no key reset for that user"))?;
    Ok(Json(ApproveRequest {
        statement: Blob(statement),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use halo_core_vault::RecoverySeed;

    #[test]
    fn proofs_verify_only_for_the_key_nonce_and_device() {
        let seed = RecoverySeed::generate();
        let pair = seed.key_pair();
        let public = pair.public();
        let key = PublicKeys {
            x25519: public.x25519,
            ed25519: public.ed25519,
        };
        let device = Uuid::from_u128(7);
        let nonce = [5u8; NONCE_LEN];
        let mut message = PROOF_CONTEXT.to_vec();
        message.extend_from_slice(&nonce);
        message.extend_from_slice(device.as_bytes());
        let signature = pair.sign(&message);
        assert!(proof_verifies(&key, &nonce, device, &signature));
        assert!(!proof_verifies(&key, &[6; NONCE_LEN], device, &signature));
        assert!(!proof_verifies(
            &key,
            &nonce,
            Uuid::from_u128(8),
            &signature
        ));
        assert!(!proof_verifies(&key, &nonce, device, &signature[..63]));
        let other = RecoverySeed::generate().key_pair().public();
        let other = PublicKeys {
            x25519: other.x25519,
            ed25519: other.ed25519,
        };
        assert!(!proof_verifies(&other, &nonce, device, &signature));
    }
}

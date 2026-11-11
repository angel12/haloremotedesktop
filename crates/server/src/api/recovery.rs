//! The server's recovery key and its holders (spec §3, §7.3):
//! `/recovery/key`, `/recovery/successor`, `/recovery/holders`,
//! `/recovery/seed`, and break-glass challenges (`/recovery/challenge`).
//!
//! "Holder" means a confirmed Recovery admin, or an access token that
//! proved the recovery key by answering a challenge ([`require_holder`]).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use ed25519_dalek::{Signature, VerifyingKey};
use halo_core_vault::{fingerprint, UserPublicKeys};
use halo_server_api::{
    Blob, Challenge, ChallengeAnswer, ErrorCode, Holder, HolderState as WireHolderState, MySeed,
    PostSuccessor, PutRecoveryKey, RecoveryKeyInfo, ShareSeed,
};
use halo_vault_log::{PublicKeys, SignedSuccessor};
use rand::rngs::OsRng;
use rand::RngCore;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use uuid::Uuid;

use super::auth::user_actor;
use super::extract::{ApiJson, Authed, ClientIp};
use super::Failure;
use crate::audit::{self, AuditActor, AuditEvent};
use crate::store::recovery::{self as recovery_store, HolderState, RecoveryKeyRow};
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

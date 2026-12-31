//! `/auth/*`, `/invite/{token}` and `/me/*`.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use halo_server_api::{
    AccountSource, ApiError, ChangePasswordRequest, DeviceInfo, DeviceRename, EnrolTotpRequest,
    EnrolmentInfo, ErrorCode, InviteInfo, KeyPair, PassphraseUpdate, RecoveryKeyUpdate,
    RefreshRequest, RefreshResponse, SignInRequest, SignInResponse,
};
use halo_server_auth::{
    check_password_strength, hash_token, invite_is_usable, new_token, otpauth_uri, AuthError,
    TotpSecret, SIGN_IN_BACKOFF,
};
use rusqlite::{Connection, TransactionBehavior};
use uuid::Uuid;

use super::extract::{ApiJson, Authed, ClientIp};
use super::Failure;
use crate::audit::{self, AuditActor, AuditEvent};
use crate::directory_check::{self, CheckError};
use crate::signin::{self, SignInCheck};
use crate::store::{self, ServerSettings, StoredKeyPair};
use crate::{AppState, StoreError};

const MAX_DEVICE_NAME: usize = 100;
const MAX_PLATFORM: usize = 40;
/// Upper bound on each wrapped private key.
pub(crate) const MAX_WRAPPED_KEY: usize = 4096;

/// Creates an access token for the device; returns it and its expiry.
pub(crate) fn issue_access(
    conn: &Connection,
    device_id: Uuid,
    settings: &ServerSettings,
    now: i64,
) -> Result<(String, i64), StoreError> {
    let access = new_token();
    let expires_at = now + settings.access_ttl_secs;
    store::create_access_token(conn, device_id, &access.hash, expires_at)?;
    Ok((access.token, expires_at))
}

fn clip(text: &str, max: usize, fallback: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        fallback.to_string()
    } else {
        text.chars().take(max).collect()
    }
}

fn immediate(conn: &mut Connection) -> Result<rusqlite::Transaction<'_>, StoreError> {
    Ok(conn.transaction_with_behavior(TransactionBehavior::Immediate)?)
}

/// The authenticated user acting from their device (looked up for the name
/// they have now).
pub(super) fn user_actor(
    conn: &Connection,
    auth: &Authed,
    ip: std::net::IpAddr,
) -> Result<AuditActor, StoreError> {
    let name = store::get_user(conn, auth.user_id)?.map(|u| u.username);
    Ok(AuditActor::user(
        auth.user_id,
        name,
        Some(ip),
        Some(auth.device_id),
    ))
}

fn check_failure(check: SignInCheck) -> Result<Box<store::UserSecrets>, Failure> {
    match check {
        SignInCheck::Ok(secrets) => Ok(secrets),
        SignInCheck::Throttled { retry_after } => Err(Failure::retry_after(
            ErrorCode::Throttled,
            "too many failed sign-ins; try again later",
            retry_after,
        )),
        SignInCheck::TotpLocked { retry_after } => Err(Failure::retry_after(
            ErrorCode::TotpLocked,
            "too many wrong codes; try again in 15 minutes",
            retry_after,
        )),
        SignInCheck::WrongCredentials => Err(Failure::new(
            ErrorCode::InvalidCredentials,
            "wrong username, password or code",
        )),
        SignInCheck::Disabled => Err(Failure::new(
            ErrorCode::UserDisabled,
            "this account is disabled",
        )),
        SignInCheck::TotpRequired => Err(Failure::new(
            ErrorCode::TotpRequired,
            "enter the code from your authenticator",
        )),
        SignInCheck::TotpEnrolment {
            token,
            secret,
            username,
        } => {
            let secret = TotpSecret::from_bytes(secret).map_err(|_| Failure::internal())?;
            Err(Failure(ApiError {
                enrolment: Some(Box::new(EnrolmentInfo {
                    token,
                    secret_base32: secret.to_base32(),
                    otpauth_uri: otpauth_uri("Halo", &username, &secret),
                })),
                ..ApiError::new(
                    ErrorCode::TotpEnrolmentRequired,
                    "set up an authenticator to finish signing in",
                )
            }))
        }
        SignInCheck::DirectoryUnavailable => Err(Failure::retry_after(
            ErrorCode::DirectoryUnavailable,
            "can't reach the directory; try again later",
            DIRECTORY_RETRY_SECS,
        )),
    }
}

/// Expires overdue recovery requests in the caller's transaction (sign-in
/// and refresh report the user's request state); the holders' notice to
/// send after the commit when any expired.
fn expiry_notice(
    conn: &Connection,
    now: i64,
) -> Result<Option<crate::recovery::RequestsNotice>, StoreError> {
    if crate::recovery::sweep_expired(conn, now)? == 0 {
        return Ok(None);
    }
    Ok(Some(crate::recovery::RequestsNotice::read(conn)?))
}

/// The `retry_after` of a `directory_unavailable` answer.
pub(crate) const DIRECTORY_RETRY_SECS: u64 = 60;

/// Creates the device and its tokens for a signed-in user.
async fn start_device(
    state: &AppState,
    verified: store::UserSecrets,
    device: DeviceInfo,
    ip: std::net::IpAddr,
) -> Result<SignInResponse, Failure> {
    let now = state.now();
    let (response, notice) = state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            let tx = immediate(conn)?;
            // A reset can commit after verification but before device issuance.
            let user = store::user_secrets(&tx, verified.user.id)?
                .filter(|current| {
                    !current.user.disabled
                        && current.totp_secret == verified.totp_secret
                        && current.password_hash == verified.password_hash
                })
                .ok_or_else(|| {
                    Failure::new(
                        ErrorCode::InvalidCredentials,
                        "credentials changed; sign in again",
                    )
                })?
                .user;
            let settings = store::get_settings(&tx)?;
            let refresh = new_token();
            let device = store::create_device(
                &tx,
                user.id,
                &clip(&device.name, MAX_DEVICE_NAME, "Unnamed device"),
                &clip(&device.platform, MAX_PLATFORM, "unknown"),
                &refresh.hash,
                Some(&ip.to_string()),
                now,
            )?;
            let (access, expires_at) = issue_access(&tx, device.id, &settings, now)?;
            let has_keypair = store::get_key_pair(&tx, user.id)?.is_some();
            let keys_reset = store::keys_reset_at(&tx, user.id)?.is_some();
            let recovery_admin = store::is_recovery_admin(&tx, user.id)?;
            let notice = expiry_notice(&tx, now)?;
            let recovery_request = crate::recovery::response_state(&tx, user.id, now)?;
            let actor = AuditActor::user(
                user.id,
                Some(user.username.clone()),
                Some(ip),
                Some(device.id),
            );
            let event = AuditEvent::new(actor, audit::auth::SIGNIN_OK)
                .target_user(user.id, user.username.clone());
            store::audit::append(&tx, &event, now)?;
            tx.commit().map_err(StoreError::from)?;
            tracing::info!(user = %user.username, device = %device.id, "device signed in");
            let response = SignInResponse {
                device_id: device.id,
                user_id: user.id,
                refresh: refresh.token,
                access,
                expires_at,
                settings: settings.to_api(),
                has_keypair,
                source: user.source,
                keys_reset,
                recovery_admin,
                recovery_request,
            };
            Ok((response, notice))
        })
        .await?;
    state.audit_written();
    if let Some(notice) = notice {
        notice.announce(state);
    }
    Ok(response)
}

/// `POST /auth/signin`.
pub async fn signin(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(req): ApiJson<SignInRequest>,
) -> Result<Json<SignInResponse>, Failure> {
    let check =
        signin::check_sign_in(&state, ip, &req.username, &req.password, &req.totp, false).await?;
    let verified = check_failure(check)?;
    Ok(Json(start_device(&state, *verified, req.device, ip).await?))
}

/// `POST /auth/signin/enrol`: finishes a directory user's first TOTP
/// enrolment (the token from `totp_enrolment_required`) and signs the
/// device in. Throttled by `ip:`.
pub async fn enrol(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(req): ApiJson<EnrolTotpRequest>,
) -> Result<Json<SignInResponse>, Failure> {
    let (key, now) = (signin::ip_key(ip), state.now());
    if let Err(retry_after) = state
        .db()
        .run(move |conn| signin::check_key(conn, &key, SIGN_IN_BACKOFF, now))
        .await?
    {
        return Err(Failure::retry_after(
            ErrorCode::Throttled,
            "too many failed sign-ins; try again later",
            retry_after,
        ));
    }
    let check = signin::complete_enrolment(&state, ip, &req.enrolment_token, &req.totp, false)
        .await?
        .ok_or_else(|| {
            Failure::new(
                ErrorCode::EnrolmentExpired,
                "this enrolment expired or was used; sign in again",
            )
        })?;
    let verified = check_failure(check)?;
    Ok(Json(start_device(&state, *verified, req.device, ip).await?))
}

/// `POST /auth/refresh`: rotates the refresh token and issues an access token.
pub async fn refresh(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(req): ApiJson<RefreshRequest>,
) -> Result<Json<RefreshResponse>, Failure> {
    let presented = hash_token(&req.refresh);
    recheck_directory(&state, &presented).await?;
    let now = state.now();
    let ((outcome, revoked), notice) = state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            let tx = immediate(conn)?;
            let notice = expiry_notice(&tx, now)?;
            let result = refresh_in(&tx, &presented, ip, now)?;
            tx.commit().map_err(StoreError::from)?;
            Ok((result, notice))
        })
        .await?;
    state.audit_written();
    if let Some(notice) = notice {
        notice.announce(&state);
    }
    if let Some(device) = revoked {
        state.device_signed_out(device, halo_server_api::SignOutReason::Revoked);
    }
    outcome.map(Json)
}

/// What a refresh needs to know before deciding whether to ask the
/// directory.
struct RecheckPeek {
    device: Uuid,
    user: Uuid,
    checked_at: Option<i64>,
    recheck_secs: i64,
    /// The stored LDAP settings say the source is on.
    ldap_enabled: bool,
}

/// Reads (no transaction kept) the live device a refresh token belongs to
/// (current or retired) and, for an enabled directory user, when they were
/// last checked. `None`: nothing to re-check (the refresh decision itself
/// handles unknown tokens, revoked devices and disabled accounts).
fn peek_recheck(
    conn: &Connection,
    presented: &halo_server_auth::TokenHash,
) -> Result<Option<RecheckPeek>, StoreError> {
    let device = match store::device_by_refresh(conn, presented)? {
        Some(device) => device,
        None => match store::device_by_retired_refresh(conn, presented)? {
            Some(id) => match store::get_device(conn, id)? {
                Some(device) => device,
                None => return Ok(None),
            },
            None => return Ok(None),
        },
    };
    if device.revoked_at.is_some() {
        return Ok(None);
    }
    let Some(user) = store::get_user(conn, device.user_id)? else {
        return Ok(None);
    };
    if user.disabled || user.source != AccountSource::Ldap {
        return Ok(None);
    }
    let Some(link) = store::directory_link(conn, user.id)? else {
        return Ok(None);
    };
    Ok(Some(RecheckPeek {
        device: device.id,
        user: user.id,
        checked_at: link.checked_at,
        recheck_secs: store::get_settings(conn)?.access_ttl_secs,
        ldap_enabled: store::get_ldap_settings(conn)?.is_some_and(|s| s.enabled),
    }))
}

/// Directory users are checked again when their devices renew, at most once
/// per access-token lifetime (spec §4.1). Runs before the refresh decision
/// and outside any transaction. A directory that can't answer is a 503 that
/// leaves the device and its refresh token untouched.
async fn recheck_directory(
    state: &AppState,
    presented: &halo_server_auth::TokenHash,
) -> Result<(), Failure> {
    let peeked = {
        let presented = *presented;
        state
            .db()
            .run(move |conn| peek_recheck(conn, &presented))
            .await?
    };
    let Some(peek) = peeked else {
        return Ok(());
    };
    let unavailable = || {
        Failure::retry_after(
            ErrorCode::DirectoryUnavailable,
            "can't reach the directory; try again later",
            DIRECTORY_RETRY_SECS,
        )
    };
    // Off in the stored settings: sign the device out. Enabled but without
    // a usable handle (unusable settings, or between a save and the
    // rebuild) is an outage, not a switch-off: the device stays.
    let off_or_unavailable = |enabled: bool| async move {
        if enabled {
            return unavailable();
        }
        let now = state.now();
        let device = peek.device;
        match state
            .db()
            .run(move |conn| store::revoke_device(conn, device, now))
            .await
        {
            Ok(_) => {
                state.device_signed_out(device, halo_server_api::SignOutReason::Revoked);
                Failure::new(
                    ErrorCode::DirectoryDisabled,
                    "the directory sign-in was turned off; sign in again",
                )
            }
            Err(err) => Failure::from(err),
        }
    };
    if state.directory().is_none() {
        return Err(off_or_unavailable(peek.ldap_enabled).await);
    }
    let now = state.now();
    let fresh = peek
        .checked_at
        .is_some_and(|at| (0..=peek.recheck_secs).contains(&(now - at)));
    if fresh {
        return Ok(());
    }
    match directory_check::check_user(state, peek.user).await {
        // Disabled by this very check: its devices are revoked already, so
        // say why rather than "device revoked".
        Ok(effect) if effect.disabled_now => Err(Failure::new(
            ErrorCode::UserDisabled,
            "this account is disabled",
        )),
        Ok(_) | Err(CheckError::NotDirectoryUser) => Ok(()),
        Err(CheckError::NoDirectory) => {
            // The handle vanished meanwhile: decide by the stored flag.
            let enabled = state
                .db()
                .run(|conn| store::get_ldap_settings(conn))
                .await?
                .is_some_and(|s| s.enabled);
            Err(off_or_unavailable(enabled).await)
        }
        Err(CheckError::Directory(err)) => {
            tracing::warn!("directory re-check at refresh failed: {err}");
            Err(unavailable())
        }
        Err(CheckError::Store(err)) => Err(err.into()),
    }
}

type RefreshOutcome = (Result<RefreshResponse, Failure>, Option<Uuid>);

/// Rotated refresh tokens are remembered this long when the idle limit is
/// "Never" (otherwise for the idle limit), to recognise their reuse.
const HISTORY_WITHOUT_IDLE_LIMIT_SECS: i64 = 400 * 86_400;

fn refused(code: ErrorCode, message: &str) -> RefreshOutcome {
    (Err(Failure::new(code, message)), None)
}

/// The refresh decision inside one write transaction. Returns the response
/// (or refusal) and a device revoked along the way, to notify the hub.
///
/// - The device's current token: rotate.
/// - Its immediately previous token, once, within
///   [`store::REFRESH_GRACE_SECS`] of the rotation (the app never got the
///   response): rotate again; the token that was lost becomes retired.
/// - Any other retired token, or the previous one again or later: someone
///   kept a copy, so the device is revoked (`refresh_reused`).
/// - A revoked device's tokens: `device_revoked`.
fn refresh_in(
    conn: &Connection,
    presented: &halo_server_auth::TokenHash,
    client_ip: std::net::IpAddr,
    now: i64,
) -> Result<RefreshOutcome, StoreError> {
    let ip = client_ip.to_string();
    let ip = ip.as_str();
    // The device's owner, on the device, for the events a refresh can write.
    let revoked_event = |device: &store::Device, user: &store::User, event: &'static str| {
        let actor = AuditActor::user(
            user.id,
            Some(user.username.clone()),
            Some(client_ip),
            Some(device.id),
        );
        AuditEvent::new(actor, event)
            .target_device(device.id, Some(device.name.clone()))
            .detail("last_seen_at", device.last_seen_at)
    };
    let (device, current) = match store::device_by_refresh(conn, presented)? {
        Some(device) => (device, true),
        None => match store::device_by_retired_refresh(conn, presented)? {
            Some(id) => match store::get_device(conn, id)? {
                Some(device) => (device, false),
                None => return Ok(refused(ErrorCode::InvalidToken, "unknown refresh token")),
            },
            None => return Ok(refused(ErrorCode::InvalidToken, "unknown refresh token")),
        },
    };
    if device.revoked_at.is_some() {
        return Ok(refused(
            ErrorCode::DeviceRevoked,
            "this device was signed out",
        ));
    }
    let Some(user) = store::get_user(conn, device.user_id)? else {
        return Ok(refused(ErrorCode::InvalidToken, "unknown refresh token"));
    };
    if user.disabled {
        return Ok(refused(ErrorCode::UserDisabled, "this account is disabled"));
    }
    let settings = store::get_settings(conn)?;
    if let Some(limit) = settings.idle_limit_secs() {
        if now - device.last_seen_at > limit {
            store::revoke_device(conn, device.id, now)?;
            let event = revoked_event(&device, &user, audit::auth::DEVICE_IDLE_EXPIRED);
            store::audit::append(conn, &event, now)?;
            return Ok((
                Err(Failure::new(
                    ErrorCode::IdleExpired,
                    "this device was idle too long; sign in again",
                )),
                Some(device.id),
            ));
        }
    }
    let next = new_token();
    let rotated = if current {
        store::rotate_refresh(conn, device.id, presented, &next.hash, Some(ip), now)?
    } else if store::take_refresh_grace(conn, presented, now)?.is_some() {
        tracing::info!(device = %device.id, "previous refresh token retried within the grace");
        store::replace_current_refresh(conn, device.id, &next.hash, Some(ip), now)?
    } else {
        store::revoke_device(conn, device.id, now)?;
        tracing::warn!(device = %device.id, "refresh token reused; device revoked");
        let event = revoked_event(&device, &user, audit::auth::REFRESH_REUSE);
        store::audit::append(conn, &event, now)?;
        return Ok((
            Err(Failure::new(
                ErrorCode::RefreshReused,
                "this sign-in was used elsewhere; sign in again",
            )),
            Some(device.id),
        ));
    };
    if !rotated {
        return Ok(refused(ErrorCode::InvalidToken, "unknown refresh token"));
    }
    let keep_history = settings
        .idle_limit_secs()
        .unwrap_or(HISTORY_WITHOUT_IDLE_LIMIT_SECS)
        .max(store::REFRESH_GRACE_SECS);
    store::purge_stale(conn, now, now - keep_history)?;
    let (access, expires_at) = issue_access(conn, device.id, &settings, now)?;
    Ok((
        Ok(RefreshResponse {
            refresh: next.token,
            access,
            expires_at,
            settings: settings.to_api(),
            source: user.source,
            keys_reset: store::keys_reset_at(conn, user.id)?.is_some(),
            recovery_admin: store::is_recovery_admin(conn, user.id)?,
            recovery_request: crate::recovery::response_state(conn, user.id, now)?,
        }),
        None,
    ))
}

/// `POST /auth/signout`: revokes the calling device.
pub async fn signout(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    auth: Authed,
) -> Result<StatusCode, Failure> {
    let now = state.now();
    state
        .db()
        .run(move |conn| -> Result<(), StoreError> {
            let tx = immediate(conn)?;
            if store::revoke_device(&tx, auth.device_id, now)? {
                let event = AuditEvent::new(user_actor(&tx, &auth, ip)?, audit::auth::SIGNOUT)
                    .target_device(auth.device_id, None);
                store::audit::append(&tx, &event, now)?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?;
    state.audit_written();
    state.device_signed_out(auth.device_id, halo_server_api::SignOutReason::Revoked);
    Ok(StatusCode::NO_CONTENT)
}

/// `PATCH /me/device`: renames the calling device (same rules as at sign-in).
pub async fn rename_device(
    State(state): State<AppState>,
    auth: Authed,
    ApiJson(req): ApiJson<DeviceRename>,
) -> Result<StatusCode, Failure> {
    let name = clip(&req.name, MAX_DEVICE_NAME, "Unnamed device");
    state
        .db()
        .run(move |conn| store::rename_device(conn, auth.device_id, &name))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /invite/{token}`: who the invite is for. Failed lookups count
/// against the caller's address.
pub async fn invite(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Path(token): Path<String>,
) -> Result<Json<InviteInfo>, Failure> {
    let now = state.now();
    let hash = hash_token(&token);
    let server = state.public_url().to_string();
    let info = state
        .db()
        .run(move |conn| -> Result<InviteInfo, Failure> {
            let key = signin::invite_ip_key(ip);
            if let Err(retry_after) = signin::check_key(conn, &key, SIGN_IN_BACKOFF, now)? {
                return Err(Failure::retry_after(
                    ErrorCode::Throttled,
                    "too many invalid invite links; try again later",
                    retry_after,
                ));
            }
            let user = match store::find_invite(conn, &hash)? {
                Some(inv) if invite_is_usable(inv.expires_at, inv.used_at, now) => {
                    store::get_user(conn, inv.user_id)?
                }
                _ => None,
            };
            match user {
                Some(user) => Ok(InviteInfo {
                    username: user.username,
                    server,
                }),
                None => {
                    signin::fail_key(conn, &key, SIGN_IN_BACKOFF, now)?;
                    Err(Failure::new(
                        ErrorCode::InviteInvalid,
                        "this invite link is invalid, used or expired",
                    ))
                }
            }
        })
        .await?;
    Ok(Json(info))
}

/// `POST /me/password`: needs the current password and a TOTP code.
pub async fn change_password(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    auth: Authed,
    ApiJson(req): ApiJson<ChangePasswordRequest>,
) -> Result<StatusCode, Failure> {
    match check_password_strength(&req.new) {
        Ok(()) => {}
        Err(AuthError::WeakPassword { min }) => {
            return Err(Failure::new(
                ErrorCode::WeakPassword,
                format!("passwords need at least {min} characters"),
            ))
        }
        Err(_) => return Err(Failure::bad_request("password is too long")),
    }
    let account = state
        .db()
        .run(move |conn| store::get_user(conn, auth.user_id))
        .await?
        .ok_or_else(Failure::unauthorized)?;
    if account.source == AccountSource::Ldap {
        return Err(Failure::new(
            ErrorCode::PasswordManagedByDirectory,
            "this account's password is managed by the directory",
        ));
    }
    let username = account.username;
    let check =
        signin::check_sign_in(&state, ip, &username, &req.current, &req.totp, false).await?;
    check_failure(check)?;
    // Hash with no database connection held.
    let hash = state
        .hash_password(&req.new)
        .await
        .map_err(|_| Failure::internal())?;
    // Whoever else knew the old password is signed out: every other device
    // and every web admin session (final review I1).
    let now = state.now();
    let revoked = state
        .db()
        .run(move |conn| {
            let tx = immediate(conn)?;
            store::set_password_hash(&tx, auth.user_id, &hash)?;
            let revoked = store::revoke_other_devices(&tx, auth.user_id, auth.device_id, now)?;
            store::delete_admin_sessions_for(&tx, auth.user_id)?;
            let actor = user_actor(&tx, &auth, ip)?;
            let changed = AuditEvent::new(actor.clone(), audit::auth::PASSWORD_CHANGED)
                .target_user(auth.user_id, actor.name.clone().unwrap_or_default());
            store::audit::append(&tx, &changed, now)?;
            for device in &revoked {
                let event = AuditEvent::new(actor.clone(), audit::auth::DEVICE_REVOKED)
                    .target_device(*device, None)
                    .detail("reason", "password_changed");
                store::audit::append(&tx, &event, now)?;
            }
            tx.commit()?;
            Ok::<_, StoreError>(revoked)
        })
        .await?;
    state.audit_written();
    for device in &revoked {
        state.device_signed_out(*device, halo_server_api::SignOutReason::Revoked);
    }
    tracing::info!(user = %username, devices = revoked.len(), "password changed");
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /me/keypair`: 404 until the first upload, and while an admin's
/// **Reset keys…** stands.
pub async fn get_keypair(
    State(state): State<AppState>,
    auth: Authed,
) -> Result<Json<KeyPair>, Failure> {
    let pair = state
        .db()
        .run(move |conn| store::get_key_pair(conn, auth.user_id))
        .await?
        .ok_or_else(|| Failure::new(ErrorCode::NotFound, "no key pair yet"))?;
    Ok(Json(KeyPair {
        public_x25519: pair.public_x25519.into(),
        public_ed25519: pair.public_ed25519.into(),
        wrapped_by_passphrase: pair.wrapped_by_passphrase.into(),
        wrapped_by_recovery: pair.wrapped_by_recovery.into(),
    }))
}

/// A wrapped private key of 1–[`MAX_WRAPPED_KEY`] bytes, else 400.
pub(super) fn check_wrapped(blob: &[u8], what: &str) -> Result<(), Failure> {
    if blob.is_empty() || blob.len() > MAX_WRAPPED_KEY {
        return Err(Failure::bad_request(format!(
            "{what} must be 1-{MAX_WRAPPED_KEY} bytes"
        )));
    }
    Ok(())
}

/// `PUT /me/keypair`: the first upload; 409 `conflict` if one exists, 409
/// `keys_reset` after an admin's **Reset keys…** (a new key pair then comes
/// only through an approved recovery request).
pub async fn put_keypair(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    auth: Authed,
    ApiJson(pair): ApiJson<KeyPair>,
) -> Result<StatusCode, Failure> {
    if pair.public_x25519.len() != 32 || pair.public_ed25519.len() != 32 {
        return Err(Failure::bad_request("public keys must be 32 bytes"));
    }
    check_wrapped(
        pair.wrapped_by_passphrase.as_bytes(),
        "wrapped_by_passphrase",
    )?;
    check_wrapped(pair.wrapped_by_recovery.as_bytes(), "wrapped_by_recovery")?;
    let now = state.now();
    let stored = StoredKeyPair {
        public_x25519: pair.public_x25519.into_bytes(),
        public_ed25519: pair.public_ed25519.into_bytes(),
        wrapped_by_passphrase: pair.wrapped_by_passphrase.into_bytes(),
        wrapped_by_recovery: pair.wrapped_by_recovery.into_bytes(),
        updated_at: now,
    };
    let (inserted, rules) = state
        .db()
        .run(move |conn| -> Result<_, Failure> {
            let tx = immediate(conn)?;
            if store::keys_reset_at(&tx, auth.user_id)?.is_some() {
                return Err(Failure::new(
                    ErrorCode::KeysReset,
                    "your keys were reset; ask for a recovery to set up new ones",
                ));
            }
            let inserted = store::insert_key_pair(&tx, auth.user_id, &stored, now)?;
            let mut rules = crate::rules::SyncRulesEffect::default();
            if inserted {
                let event =
                    AuditEvent::new(user_actor(&tx, &auth, ip)?, audit::auth::KEYPAIR_CREATED);
                store::audit::append(&tx, &event, now)?;
                store::set_passphrase_at(&tx, auth.device_id, now)?;
                // A directory user with a key pair can now get pending grants.
                // Only a user in some directory group can be affected.
                if !store::user_groups(&tx, auth.user_id)?.is_empty() {
                    rules = crate::rules::recompute_all(&tx, now)?;
                }
            }
            tx.commit().map_err(StoreError::from)?;
            Ok((inserted, rules))
        })
        .await?;
    rules.announce(&state);
    state.audit_written();
    if inserted {
        Ok(StatusCode::CREATED)
    } else {
        Err(Failure::new(
            ErrorCode::Conflict,
            "a key pair already exists",
        ))
    }
}

/// `POST /me/keypair/passphrase`: replaces only the passphrase wrap.
pub async fn update_passphrase(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    auth: Authed,
    ApiJson(update): ApiJson<PassphraseUpdate>,
) -> Result<StatusCode, Failure> {
    check_wrapped(
        update.wrapped_by_passphrase.as_bytes(),
        "wrapped_by_passphrase",
    )?;
    let now = state.now();
    let updated = state
        .db()
        .run(move |conn| -> Result<bool, StoreError> {
            let tx = immediate(conn)?;
            let updated = store::update_passphrase_wrap(
                &tx,
                auth.user_id,
                update.wrapped_by_passphrase.as_bytes(),
                now,
            )?;
            if updated {
                store::set_passphrase_at(&tx, auth.device_id, now)?;
                let event =
                    AuditEvent::new(user_actor(&tx, &auth, ip)?, audit::auth::PASSPHRASE_CHANGED);
                store::audit::append(&tx, &event, now)?;
            }
            tx.commit()?;
            Ok(updated)
        })
        .await?;
    state.audit_written();
    if updated {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Failure::new(ErrorCode::NotFound, "no key pair yet"))
    }
}

/// `POST /me/keypair/recovery`: replaces only the Recovery Key wrap (a new
/// Recovery Key, spec §5.1); `recovery_key.changed`. 404 without a usable
/// key pair.
pub async fn update_recovery_wrap(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    auth: Authed,
    ApiJson(update): ApiJson<RecoveryKeyUpdate>,
) -> Result<StatusCode, Failure> {
    check_wrapped(update.wrapped_by_recovery.as_bytes(), "wrapped_by_recovery")?;
    let now = state.now();
    let updated = state
        .db()
        .run(move |conn| -> Result<bool, StoreError> {
            let tx = immediate(conn)?;
            let updated = store::update_recovery_wrap(
                &tx,
                auth.user_id,
                update.wrapped_by_recovery.as_bytes(),
                now,
            )?;
            if updated {
                let event = AuditEvent::new(
                    user_actor(&tx, &auth, ip)?,
                    audit::auth::RECOVERY_KEY_CHANGED,
                );
                store::audit::append(&tx, &event, now)?;
            }
            tx.commit()?;
            Ok(updated)
        })
        .await?;
    state.audit_written();
    if updated {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(Failure::new(ErrorCode::NotFound, "no key pair yet"))
    }
}

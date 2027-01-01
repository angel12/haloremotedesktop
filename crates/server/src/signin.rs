//! Throttled password + TOTP checks, shared by the app's `/auth/signin`,
//! `/me/password` and the web admin's sign-in (plan S2).
//!
//! Throttle keys: `ip:<addr>` (IPv6 by /64) and `user:<lowercased username>`
//! with [`SIGN_IN_BACKOFF`], `totp:<lowercased username>` with
//! [`TOTP_LOCKOUT`], and `invite-ip:<addr>` for invite lookups.
//!
//! A sign-in runs in three steps so parallel requests can't slip past the
//! throttles and no database connection is held while argon2 runs:
//!
//! 1. **Reserve** (one transaction): check the three keys, counting attempts
//!    still in flight for them as failures ([`ThrottlePolicy::check_pending`]),
//!    register this attempt as in flight, and read the account (only a
//!    `source = local` account is kept).
//! 2. **Verify**, no connection held: a local account's password and code on
//!    the hashing pool; any other username through the directory (search,
//!    then the user's own bind) when one is configured, else a dummy hash.
//! 3. **Settle** (one write transaction): record the failure (a wrong
//!    password counts against `ip:` and `user:`; a wrong code against those
//!    and `totp:`, so both look alike from outside), or on success mark the
//!    code's step used and clear the user's keys. For a directory user this
//!    also finds or creates the account, applies the directory's state
//!    (spec §4.1, §4.2) and checks the code (spec §3.3). Then the attempt
//!    leaves the in-flight set.
//!
//! An empty code is asked for ([`SignInCheck::TotpRequired`]) and counts as
//! no failure; a directory that can't answer is no failure either.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard};

use halo_server_api::{AccountSource, SignOutReason};
use halo_server_auth::{
    check_totp, IdentitySource, Local, StoredCredentials, ThrottlePolicy, TotpCheck, TotpSecret,
    Verdict, SIGN_IN_BACKOFF, TOTP_LOCKOUT,
};
use halo_server_ldap::{BindOutcome, DirectoryUser, LdapSettings, Provisioning};
use rusqlite::{Connection, TransactionBehavior};
use uuid::Uuid;

use crate::audit::{self, ActorKind, AuditActor, AuditEvent};
use crate::directory_check;
use crate::store::{self, UserSecrets};
use crate::{AppState, StoreError};

/// The address a throttle counts: IPv4 as is (IPv4-mapped IPv6 too), IPv6
/// by its /64, since one host usually holds a whole /64.
pub fn throttle_addr(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let prefix = u128::from(v6) & !((1u128 << 64) - 1);
                format!("{}/64", Ipv6Addr::from(prefix))
            }
        },
    }
}

/// Recheck in the transaction that issues a device or admin session. A reset,
/// disable, or password change may have committed since verification.
pub(crate) fn current_user(
    conn: &Connection,
    verified: &UserSecrets,
) -> Result<Option<store::User>, StoreError> {
    Ok(store::user_secrets(conn, verified.user.id)?
        .filter(|current| {
            !current.user.disabled
                && current.totp_secret == verified.totp_secret
                && current.password_hash == verified.password_hash
        })
        .map(|current| current.user))
}

pub fn ip_key(ip: IpAddr) -> String {
    format!("ip:{}", throttle_addr(ip))
}

// Bound raw input before copying or normalizing it, including directory aliases.
const MAX_SIGNIN_NAME_BYTES: usize = 256;

fn throttle_name(username: &str) -> String {
    if username.len() > MAX_SIGNIN_NAME_BYTES {
        return String::new();
    }
    username.trim().to_lowercase()
}

pub fn user_key(username: &str) -> String {
    format!("user:{}", throttle_name(username))
}

pub fn totp_key(username: &str) -> String {
    format!("totp:{}", throttle_name(username))
}

pub fn invite_ip_key(ip: IpAddr) -> String {
    format!("invite-ip:{}", throttle_addr(ip))
}

/// The result of a throttled sign-in check.
#[derive(Debug)]
pub enum SignInCheck {
    /// Password and TOTP are right and the account is enabled.
    Ok(Box<UserSecrets>),
    /// Too many failures from this address or for this username.
    Throttled { retry_after: u64 },
    /// Five wrong TOTP codes; locked for 15 minutes.
    TotpLocked { retry_after: u64 },
    /// Wrong username, password or TOTP code (or a code already used).
    WrongCredentials,
    /// Right password and code, but the account is disabled.
    Disabled,
    /// Right password; the account needs a code and none was given.
    TotpRequired,
    /// Right password; a directory account that must enrol an authenticator
    /// first. `token` finishes it ([`complete_enrolment`]); `secret` is the
    /// new TOTP secret; `username` is the account's name for the QR label.
    TotpEnrolment {
        token: String,
        secret: Vec<u8>,
        username: String,
    },
    /// The directory couldn't be asked. Not counted as a failure.
    DirectoryUnavailable,
}

/// What a sign-in's audit rows need to know about the attempt (spec §6.2).
#[derive(Debug, Clone)]
pub(crate) struct AuditContext {
    /// The client's address.
    pub ip: IpAddr,
    /// The username as typed.
    pub username: String,
    /// A web admin sign-in (`admin.signin.*`, actor `admin`).
    pub web: bool,
    /// A directory was asked, so a name with no local account may still be a
    /// directory user (whose wrong password is `password`, not
    /// `unknown_user`).
    pub directory: bool,
}

/// A user the attempt resolved to: id and stored name.
type Who = (Uuid, String);

/// Longest typed username kept as an unknown actor's name.
const TYPED_NAME_MAX: usize = 64;

impl AuditContext {
    fn actor(&self, who: Option<&Who>) -> AuditActor {
        AuditActor {
            kind: if self.web {
                ActorKind::Admin
            } else {
                ActorKind::User
            },
            id: who.map(|w| w.0),
            name: Some(match who {
                Some(w) => w.1.clone(),
                None => self.username.trim().chars().take(TYPED_NAME_MAX).collect(),
            }),
            ip: Some(self.ip.to_string()),
            device_id: None,
        }
    }

    /// Appends `signin.failed` / `admin.signin.failed` with `reason`.
    fn failed(
        &self,
        conn: &Connection,
        who: Option<&Who>,
        reason: &str,
        now: i64,
    ) -> Result<(), StoreError> {
        let name = if self.web {
            audit::admin::ADMIN_SIGNIN_FAILED
        } else {
            audit::auth::SIGNIN_FAILED
        };
        let mut event = AuditEvent::new(self.actor(who), name).detail("reason", reason);
        if let Some((id, username)) = who {
            event = event.target_user(*id, username.clone());
        }
        crate::store::audit::append(conn, &event, now)?;
        Ok(())
    }
}

/// What step 2 found out.
enum Verified {
    /// A local account's check (or the dummy check for an unknown name).
    Local(Verdict),
    /// The directory accepted the user's own bind.
    Directory {
        user: Box<DirectoryUser>,
        settings: Box<LdapSettings>,
    },
    /// The directory couldn't be asked.
    Unavailable,
}

/// [`complete_enrolment`]'s transaction result: the check, and whether it
/// appended audit rows.
type Enrolled = (Option<SignInCheck>, bool);

/// What to tell the streams once the transaction committed.
#[derive(Default)]
struct SignOut {
    /// A user to sign out of every stream (the directory disabled them).
    user: Option<Uuid>,
    /// Pending grants and cut-offs the user's groups changed.
    rules: crate::rules::SyncRulesEffect,
    /// The transaction appended audit rows (wake the tailer).
    audited: bool,
}

/// `Err(seconds)` if `key` is locked under `policy`.
pub fn check_key(
    conn: &Connection,
    key: &str,
    policy: ThrottlePolicy,
    now: i64,
) -> Result<Result<(), u64>, StoreError> {
    Ok(policy.check(store::get_throttle(conn, key)?, now))
}

/// Records a failure for `key`; returns the remaining lock, if the failure locked it.
pub fn fail_key(
    conn: &Connection,
    key: &str,
    policy: ThrottlePolicy,
    now: i64,
) -> Result<Option<u64>, StoreError> {
    let next = policy.record_failure(store::get_throttle(conn, key)?, now);
    store::put_throttle(conn, key, next)?;
    Ok(policy.check(next, now).err())
}

/// Sign-in attempts in flight, per throttle key (one per server process).
#[derive(Debug, Default)]
pub struct SignInGate {
    pending: Mutex<HashMap<String, u32>>,
}

impl SignInGate {
    pub fn new() -> Arc<SignInGate> {
        Arc::new(SignInGate::default())
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, u32>> {
        match self.pending.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Attempts in flight for `key`.
    pub fn pending(&self, key: &str) -> u32 {
        self.lock().get(key).copied().unwrap_or(0)
    }
}

/// One attempt's place in the in-flight set; leaving it (drop) happens after
/// the attempt's failure is recorded, or if the attempt is abandoned.
struct Reservation {
    gate: Arc<SignInGate>,
    keys: [String; 3],
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut pending = self.gate.lock();
        for key in &self.keys {
            if let Some(count) = pending.get_mut(key) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    pending.remove(key);
                }
            }
        }
    }
}

enum Reserved {
    Refused(SignInCheck),
    Go(Reservation, Option<Box<UserSecrets>>),
}

/// The keys of one attempt: `[ip, user, totp]`.
fn keys_for(ip: IpAddr, username: &str) -> [String; 3] {
    [ip_key(ip), user_key(username), totp_key(username)]
}

/// Step 1: checks the throttles (attempts in flight count as failures),
/// joins the in-flight set and reads the account.
fn reserve(
    conn: &mut Connection,
    gate: &Arc<SignInGate>,
    keys: [String; 3],
    username: &str,
    now: i64,
) -> Result<Reserved, StoreError> {
    let tx = conn.transaction()?;
    let [ip, user, totp] = &keys;
    {
        let mut pending = gate.lock();
        let state = |key: &String| -> Result<_, StoreError> {
            Ok((
                store::get_throttle(&tx, key)?,
                pending.get(key).copied().unwrap_or(0),
            ))
        };
        let (totp_state, totp_pending) = state(totp)?;
        if let Err(retry_after) = TOTP_LOCKOUT.check_pending(totp_state, totp_pending, now) {
            return Ok(Reserved::Refused(SignInCheck::TotpLocked { retry_after }));
        }
        for key in [ip, user] {
            let (row, in_flight) = state(key)?;
            if let Err(retry_after) = SIGN_IN_BACKOFF.check_pending(row, in_flight, now) {
                return Ok(Reserved::Refused(SignInCheck::Throttled { retry_after }));
            }
        }
        for key in &keys {
            *pending.entry(key.clone()).or_default() += 1;
        }
    }
    let reservation = Reservation {
        gate: gate.clone(),
        keys: keys.clone(),
    };
    // Only a local account is verified locally; a directory account (or an
    // unknown name) goes to the directory.
    let secrets = store::user_secrets_by_name(&tx, username)?
        .filter(|s| s.user.source == AccountSource::Local)
        .map(Box::new);
    tx.commit()?;
    Ok(Reserved::Go(reservation, secrets))
}

/// Step 2: the password and code check. Pure CPU (argon2); no connection.
fn verify(
    identity: &dyn IdentitySource,
    secrets: Option<&UserSecrets>,
    password: &str,
    totp: &str,
    now: i64,
) -> Verdict {
    let stored = secrets.map(|s| StoredCredentials {
        password_hash: s.password_hash.as_deref(),
        totp_secret: s.totp_secret.as_deref(),
        totp_last_step: s.totp_last_step,
    });
    identity.verify(stored, password, totp, now)
}

/// Step 3: records the outcome in one write transaction. The second value
/// is a user whose streams to sign out after the commit (the directory
/// disabled them).
#[allow(clippy::too_many_arguments)]
fn settle(
    conn: &mut Connection,
    keys: &[String; 3],
    verified: Verified,
    secrets: Option<Box<UserSecrets>>,
    code: &str,
    require_totp_override: bool,
    now: i64,
    audit: &AuditContext,
) -> Result<(SignInCheck, SignOut), StoreError> {
    let [_, user, totp] = keys;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut signed_out = SignOut::default();
    let rows_before = crate::store::audit::max_seq(&tx)?;
    let mut who: Option<Who> = secrets
        .as_ref()
        .map(|s| (s.user.id, s.user.username.clone()));
    if who.is_none() && audit.directory {
        // A directory user's Halo account, if it exists, is the actor.
        who = store::find_user_by_name(&tx, audit.username.trim())?.map(|u| (u.id, u.username));
    }
    let check = match (verified, secrets) {
        (Verified::Unavailable, _) => {
            // Not a throttle failure, but worth a row.
            audit.failed(&tx, who.as_ref(), "directory", now)?;
            SignInCheck::DirectoryUnavailable
        }
        (
            Verified::Directory {
                user: found,
                settings,
            },
            _,
        ) => settle_directory(
            &tx,
            keys,
            &found,
            &settings,
            code,
            require_totp_override,
            now,
            &mut signed_out,
            audit,
        )?,
        (Verified::Local(Verdict::Ok { totp_step }), Some(secrets)) => {
            if secrets.user.disabled {
                audit.failed(&tx, who.as_ref(), "disabled", now)?;
                SignInCheck::Disabled
            } else if store::accept_totp_step(&tx, secrets.user.id, totp_step)? {
                store::clear_throttle(&tx, user)?;
                store::clear_throttle(&tx, totp)?;
                SignInCheck::Ok(secrets)
            } else {
                // Another request used this code a moment ago.
                wrong_totp(&tx, keys, now, audit, who.as_ref())?
            }
        }
        (Verified::Local(Verdict::WrongTotp), Some(_)) => {
            wrong_totp(&tx, keys, now, audit, who.as_ref())?
        }
        (Verified::Local(Verdict::MissingTotp), Some(_)) => SignInCheck::TotpRequired,
        _ => {
            // A wrong directory password is a wrong password (spec §3.2).
            let reason = if who.is_none() && !audit.directory {
                "unknown_user"
            } else {
                "password"
            };
            wrong_password(&tx, keys, now, audit, who.as_ref(), reason)?
        }
    };
    signed_out.audited = crate::store::audit::max_seq(&tx)? != rows_before;
    tx.commit()?;
    Ok((check, signed_out))
}

fn wrong_password(
    conn: &Connection,
    keys: &[String; 3],
    now: i64,
    audit: &AuditContext,
    who: Option<&Who>,
    reason: &str,
) -> Result<SignInCheck, StoreError> {
    let [ip, user, _] = keys;
    fail_key(conn, ip, SIGN_IN_BACKOFF, now)?;
    fail_key(conn, user, SIGN_IN_BACKOFF, now)?;
    audit.failed(conn, who, reason, now)?;
    Ok(SignInCheck::WrongCredentials)
}

/// Spec §3.2 steps 5–7 for a user the directory just authenticated.
#[allow(clippy::too_many_arguments)]
fn settle_directory(
    tx: &Connection,
    keys: &[String; 3],
    found: &DirectoryUser,
    settings: &LdapSettings,
    code: &str,
    require_totp_override: bool,
    now: i64,
    signed_out: &mut SignOut,
    audit: &AuditContext,
) -> Result<SignInCheck, StoreError> {
    let [_, user, totp] = keys;
    let allowed = directory_check::in_required_group(found, settings);

    let id = match store::user_by_directory_id(tx, &found.directory_id)? {
        Some(existing) => existing.id,
        None => {
            if settings.provisioning != Provisioning::Automatic || !allowed {
                tracing::info!(
                    user = %found.username,
                    "directory user refused: no Halo account and none may be created"
                );
                return wrong_password(tx, keys, now, audit, None, "directory");
            }
            match store::create_directory_user(
                tx,
                &found.username,
                &found.directory_id,
                &found.dn,
                now,
            ) {
                Ok(created) => {
                    tracing::info!(user = %created.username, "directory user created at sign-in");
                    let event = AuditEvent::new(
                        AuditActor::directory(),
                        audit::directory::USER_PROVISIONED,
                    )
                    .target_user(created.id, created.username.clone());
                    crate::store::audit::append(tx, &event, now)?;
                    created.id
                }
                Err(StoreError::InvalidUsername) => {
                    tracing::warn!(
                        user = %found.username,
                        "directory user refused: the directory username isn't a valid Halo username"
                    );
                    return wrong_password(tx, keys, now, audit, None, "directory");
                }
                Err(StoreError::UsernameTaken) => {
                    tracing::info!(
                        user = %found.username,
                        "directory user refused: the name is taken by another account"
                    );
                    return wrong_password(tx, keys, now, audit, None, "directory");
                }
                Err(err) => return Err(err),
            }
        }
    };

    let groups_before = store::user_groups(tx, id)?;
    let effect = directory_check::apply_found(tx, id, Some(found), settings, now)?;
    if effect.disabled_now {
        signed_out.user = Some(id);
    }
    // Pending grants and cut-offs follow a change of groups or of whether
    // the account is enabled (§5.4); otherwise nothing they depend on moved.
    if effect.disabled_now || effect.enabled_now || groups_before != store::user_groups(tx, id)? {
        signed_out.rules = crate::rules::recompute_all(tx, now)?;
    }
    let secrets = store::user_secrets(tx, id)?.ok_or(StoreError::Corrupt("directory user"))?;
    let disabled = secrets.user.disabled;
    let who: Who = (id, secrets.user.username.clone());

    // A disabled account is reported only after what a sign-in needs
    // passed (the password, and the code if one can be asked for), as for
    // local accounts; it is never enrolled or marked as having used a code.
    if !(settings.require_totp || require_totp_override) {
        return if disabled {
            audit.failed(tx, Some(&who), "disabled", now)?;
            Ok(SignInCheck::Disabled)
        } else {
            store::clear_throttle(tx, user)?;
            store::clear_throttle(tx, totp)?;
            Ok(SignInCheck::Ok(Box::new(secrets)))
        };
    }
    let Some(secret) = secrets.totp_secret.as_deref() else {
        if disabled {
            audit.failed(tx, Some(&who), "disabled", now)?;
            return Ok(SignInCheck::Disabled);
        }
        let fresh = TotpSecret::generate();
        let token = store::create_enrolment(tx, id, fresh.as_bytes(), now)?;
        return Ok(SignInCheck::TotpEnrolment {
            token: token.token,
            secret: fresh.as_bytes().to_vec(),
            username: secrets.user.username,
        });
    };
    match check_totp(Some(secret), secrets.totp_last_step, code, now) {
        TotpCheck::Missing => Ok(SignInCheck::TotpRequired),
        TotpCheck::Wrong => wrong_totp(tx, keys, now, audit, Some(&who)),
        TotpCheck::Ok(_) if disabled => {
            audit.failed(tx, Some(&who), "disabled", now)?;
            Ok(SignInCheck::Disabled)
        }
        TotpCheck::Ok(step) => {
            if store::accept_totp_step(tx, id, step)? {
                store::clear_throttle(tx, user)?;
                store::clear_throttle(tx, totp)?;
                Ok(SignInCheck::Ok(Box::new(secrets)))
            } else {
                wrong_totp(tx, keys, now, audit, Some(&who))
            }
        }
    }
}

fn wrong_totp(
    conn: &Connection,
    keys: &[String; 3],
    now: i64,
    audit: &AuditContext,
    who: Option<&Who>,
) -> Result<SignInCheck, StoreError> {
    let [ip, user, totp] = keys;
    fail_key(conn, ip, SIGN_IN_BACKOFF, now)?;
    fail_key(conn, user, SIGN_IN_BACKOFF, now)?;
    audit.failed(conn, who, "totp", now)?;
    Ok(match fail_key(conn, totp, TOTP_LOCKOUT, now)? {
        Some(retry_after) => SignInCheck::TotpLocked { retry_after },
        None => SignInCheck::WrongCredentials,
    })
}

/// Checks the throttles, then the password and TOTP code, recording
/// failures; on success marks the code used and clears the username's
/// counters. Parallel attempts for the same address or username count
/// against each other while they run.
///
/// A local username is checked locally; any other through the directory,
/// if one is configured (no database connection is held meanwhile).
/// `require_totp_override` makes a directory user need a code even when the
/// directory settings don't (the web admin passes `true`).
///
/// The work runs in its own task, so a client hanging up mid-check can't
/// skip the failure being recorded.
pub async fn check_sign_in(
    state: &AppState,
    ip: IpAddr,
    username: &str,
    password: &str,
    totp: &str,
    require_totp_override: bool,
) -> Result<SignInCheck, StoreError> {
    let state = state.clone();
    let oversized = username.len() > MAX_SIGNIN_NAME_BYTES;
    let (username, password, totp) = if oversized {
        (
            username.chars().take(TYPED_NAME_MAX).collect(),
            String::new(),
            String::new(),
        )
    } else {
        (username.to_string(), password.to_string(), totp.to_string())
    };
    let task = tokio::spawn(async move {
        let now = state.now();
        if oversized {
            // No account lookup or user bucket. Check and charge the address in
            // one transaction, including attempts already being verified.
            let gate = state.sign_in_gate().clone();
            let check = state
                .db()
                .run(move |conn| {
                    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                    let key = ip_key(ip);
                    let pending = gate.lock().get(&key).copied().unwrap_or(0);
                    if let Err(retry_after) =
                        SIGN_IN_BACKOFF.check_pending(store::get_throttle(&tx, &key)?, pending, now)
                    {
                        return Ok(SignInCheck::Throttled { retry_after });
                    }
                    fail_key(&tx, &key, SIGN_IN_BACKOFF, now)?;
                    let audit = AuditContext {
                        ip,
                        username,
                        web: require_totp_override,
                        directory: false,
                    };
                    audit.failed(&tx, None, "unknown_user", now)?;
                    tx.commit()?;
                    Ok::<_, StoreError>(SignInCheck::WrongCredentials)
                })
                .await?;
            if matches!(check, SignInCheck::Throttled { .. }) {
                state.throttle_summary().note(&ip_key(ip), now);
            } else {
                state.audit_written();
            }
            return Ok(check);
        }
        let keys = keys_for(ip, &username);
        let gate = state.sign_in_gate().clone();
        let reserved = {
            let keys = keys.clone();
            let name = username.clone();
            state
                .db()
                .run(move |conn| reserve(conn, &gate, keys, &name, now))
                .await?
        };
        let (reservation, secrets) = match reserved {
            Reserved::Refused(check) => {
                // Refusals aren't rows; they're counted and summarised
                // (spec §6.2). The user's key, or the address when no name.
                let key = if username.trim().is_empty() {
                    ip_key(ip)
                } else {
                    user_key(&username)
                };
                state.throttle_summary().note(&key, now);
                return Ok(check);
            }
            Reserved::Go(reservation, secrets) => (reservation, secrets),
        };
        let directory = if secrets.is_none() {
            state.directory()
        } else {
            None
        };
        let directory_asked = directory.is_some();
        let (verified, secrets) = match directory {
            Some(directory) => {
                let verified = match directory.authenticate(username.trim(), &password).await {
                    Ok(BindOutcome::Ok(user)) => Verified::Directory {
                        user: Box::new(user),
                        settings: Box::new(directory.settings().clone()),
                    },
                    Ok(BindOutcome::WrongCredentials) => Verified::Local(Verdict::WrongPassword),
                    Err(err) => {
                        tracing::warn!("directory sign-in failed: {err}");
                        Verified::Unavailable
                    }
                };
                (verified, None)
            }
            None => {
                let code = totp.clone();
                let (verdict, secrets) = state
                    .with_hasher(move |local: &Local| {
                        let verdict = verify(local, secrets.as_deref(), &password, &code, now);
                        (verdict, secrets)
                    })
                    .await
                    .map_err(|e| StoreError::Worker(e.to_string()))?;
                (Verified::Local(verdict), secrets)
            }
        };
        let audit = AuditContext {
            ip,
            username: username.clone(),
            // The web admin is the caller that passes `true`.
            web: require_totp_override,
            directory: directory_asked,
        };
        let settled = state
            .db()
            .run(move |conn| {
                settle(
                    conn,
                    &keys,
                    verified,
                    secrets,
                    &totp,
                    require_totp_override,
                    now,
                    &audit,
                )
            })
            .await;
        drop(reservation);
        let (check, signed_out) = settled?;
        if signed_out.audited {
            state.audit_written();
        }
        if let Some(user) = signed_out.user {
            state.user_signed_out(user, SignOutReason::Disabled);
        }
        signed_out.rules.announce(&state);
        Ok(check)
    });
    task.await.map_err(|e| StoreError::Worker(e.to_string()))?
}

/// Finishes an in-app enrolment (`POST /auth/signin/enrol`, the web
/// enrolment page): takes the single-use token, checks `code` against its
/// secret and stores secret and step. A right code spends the token. The caller has checked the `ip:`
/// throttle. `Ok(None)` is an expired or used token, or one that can no
/// longer be honoured: the account isn't a directory account, the directory
/// is off, or it already has a TOTP secret (which is never overwritten). A
/// wrong or empty code is [`SignInCheck::WrongCredentials`]: the token
/// stays usable for the person to retype, up to
/// [`store::ENROLMENT_MAX_WRONG_CODES`] wrong codes (the last spends it, and
/// the next try is `Ok(None)`). It counts against `ip:` only. The account must still be enabled.
///
/// With `admin_only` a non-admin gets `Ok(Some(SignInCheck::Ok(..)))` with
/// nothing stored and the token left unused (the web admin refuses them).
pub async fn complete_enrolment(
    state: &AppState,
    ip: IpAddr,
    token: &str,
    code: &str,
    admin_only: bool,
) -> Result<Option<SignInCheck>, StoreError> {
    let now = state.now();
    let hash = halo_server_auth::hash_token(token);
    let code = code.to_string();
    let client_ip = ip;
    let ip = ip_key(ip);
    let directory_on = state.directory().is_some();
    let result = state
        .db()
        .run(move |conn| -> Result<Enrolled, StoreError> {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let Some((user_id, secret)) = store::find_enrolment(&tx, &hash, now)? else {
                tx.commit()?;
                return Ok((None, false));
            };
            let usable = store::user_secrets(&tx, user_id)?.filter(|u| {
                directory_on && u.user.source == AccountSource::Ldap && u.totp_secret.is_none()
            });
            let Some(user) = usable else {
                store::delete_enrolment(&tx, &hash)?;
                tx.commit()?;
                return Ok((None, false));
            };
            if admin_only && !user.user.is_admin {
                // Dropped, not committed: the token stays usable.
                return Ok((Some(SignInCheck::Ok(Box::new(user))), false));
            }
            // The check and the delete share this write transaction, so of
            // two requests with the right code only one gets here.
            let audit = AuditContext {
                ip: client_ip,
                username: user.user.username.clone(),
                web: admin_only,
                directory: true,
            };
            let who: Who = (user.user.id, user.user.username.clone());
            let check = match check_totp(Some(&secret), None, &code, now) {
                TotpCheck::Ok(step) if !user.user.disabled => {
                    store::delete_enrolment(&tx, &hash)?;
                    store::set_totp_secret(&tx, user_id, &secret, Some(step))?;
                    let event =
                        AuditEvent::new(audit.actor(Some(&who)), audit::auth::TOTP_ENROLLED)
                            .target_user(who.0, who.1.clone());
                    store::audit::append(&tx, &event, now)?;
                    let enrolled = store::user_secrets(&tx, user_id)?
                        .ok_or(StoreError::Corrupt("enrolled user"))?;
                    SignInCheck::Ok(Box::new(enrolled))
                }
                TotpCheck::Ok(_) => {
                    store::delete_enrolment(&tx, &hash)?;
                    audit.failed(&tx, Some(&who), "disabled", now)?;
                    SignInCheck::Disabled
                }
                TotpCheck::Missing | TotpCheck::Wrong => {
                    store::record_wrong_enrolment_code(&tx, &hash)?;
                    fail_key(&tx, &ip, SIGN_IN_BACKOFF, now)?;
                    audit.failed(&tx, Some(&who), "totp", now)?;
                    SignInCheck::WrongCredentials
                }
            };
            tx.commit()?;
            Ok((Some(check), true))
        })
        .await;
    let (check, wrote) = result?;
    if wrote {
        state.audit_written();
    }
    Ok(check)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::test_conn;
    use halo_server_auth::{totp_at, PasswordHasher, PasswordParams, TotpSecret};

    struct Fixture {
        conn: Connection,
        gate: Arc<SignInGate>,
        local: Local,
        secret: TotpSecret,
    }

    fn fixture() -> Fixture {
        let conn = test_conn();
        let local = Local::new(PasswordHasher::new(PasswordParams::INSECURE_FOR_TESTS).unwrap());
        let secret = TotpSecret::generate();
        let user = store::create_user(&conn, "Ada", false, 0).unwrap();
        let hash = local.hasher().hash("password-1").unwrap();
        store::set_credentials(&conn, user.id, Some(&hash), Some(secret.as_bytes())).unwrap();
        Fixture {
            conn,
            gate: SignInGate::new(),
            local,
            secret,
        }
    }

    impl Fixture {
        /// The three steps on one connection, in order.
        fn check(
            &mut self,
            ip: IpAddr,
            username: &str,
            password: &str,
            totp: &str,
            now: i64,
        ) -> SignInCheck {
            let keys = keys_for(ip, username);
            match reserve(&mut self.conn, &self.gate, keys.clone(), username, now).unwrap() {
                Reserved::Refused(check) => check,
                Reserved::Go(reservation, secrets) => {
                    let verdict = verify(&self.local, secrets.as_deref(), password, totp, now);
                    let (check, _) = settle(
                        &mut self.conn,
                        &keys,
                        Verified::Local(verdict),
                        secrets,
                        totp,
                        false,
                        now,
                        &AuditContext {
                            ip,
                            username: username.to_string(),
                            web: false,
                            directory: false,
                        },
                    )
                    .unwrap();
                    drop(reservation);
                    check
                }
            }
        }

        fn code(&self, now: i64) -> String {
            format!("{:06}", totp_at(self.secret.as_bytes(), now as u64))
        }

        fn wrong_code(&self, now: i64) -> String {
            crate::testing::wrong_totp(self.secret.as_bytes(), now)
        }
    }

    const NOW: i64 = 1_700_000_000;

    fn ip() -> IpAddr {
        "198.51.100.1".parse().unwrap()
    }

    #[test]
    fn right_credentials_pass_and_wrong_ones_back_off() {
        let mut f = fixture();
        let code = f.code(NOW);
        let ok = f.check(ip(), "ada", "password-1", &code, NOW);
        assert!(matches!(ok, SignInCheck::Ok(s) if s.user.username == "Ada"));
        for _ in 0..3 {
            let r = f.check(ip(), "ada", "nope", "000000", NOW);
            assert!(matches!(r, SignInCheck::WrongCredentials));
        }
        // The 4th failure sets a 2 s wait; the next attempt is refused.
        f.check(ip(), "ada", "nope", "000000", NOW);
        let r = f.check(ip(), "ada", "password-1", &f.code(NOW + 30), NOW);
        assert!(matches!(r, SignInCheck::Throttled { retry_after: 2 }));
        // Another address is still blocked by the username counter.
        let other: IpAddr = "198.51.100.2".parse().unwrap();
        let r = f.check(other, "ADA", "password-1", &f.code(NOW + 30), NOW);
        assert!(matches!(r, SignInCheck::Throttled { .. }));
        let later = NOW + 2;
        let r = f.check(other, "ada", "password-1", &f.code(later + 30), later);
        assert!(matches!(r, SignInCheck::Ok(_)));
        assert_eq!(
            store::get_throttle(&f.conn, &user_key("ada")).unwrap(),
            Default::default()
        );
        assert_eq!(
            f.gate.pending(&user_key("ada")),
            0,
            "nothing left in flight"
        );
    }

    #[test]
    fn oversized_names_never_enter_throttle_keys() {
        let long = "é".repeat(129);
        assert_eq!(user_key(&long), "user:");
        assert_eq!(totp_key(&long), "totp:");
        assert_eq!(user_key(" ADA "), "user:ada");
    }

    #[test]
    fn unknown_users_count_as_failures() {
        let mut f = fixture();
        for _ in 0..4 {
            let r = f.check(ip(), "ghost", "x", "000000", NOW);
            assert!(matches!(r, SignInCheck::WrongCredentials));
        }
        let r = f.check(ip(), "ada", "password-1", &f.code(NOW), NOW);
        assert!(matches!(r, SignInCheck::Throttled { .. }), "ip counter");
    }

    #[test]
    fn a_code_works_once() {
        let mut f = fixture();
        let code = f.code(NOW);
        assert!(matches!(
            f.check(ip(), "ada", "password-1", &code, NOW),
            SignInCheck::Ok(_)
        ));
        assert!(matches!(
            f.check(ip(), "ada", "password-1", &code, NOW + 1),
            SignInCheck::WrongCredentials
        ));
        // The next step's code works.
        let next = f.code(NOW + 30);
        assert!(matches!(
            f.check(ip(), "ada", "password-1", &next, NOW + 1),
            SignInCheck::Ok(_)
        ));
    }

    #[test]
    fn wrong_codes_back_off_like_wrong_passwords_then_lock() {
        let mut f = fixture();
        let mut now = NOW;
        // Wrong codes count against the username like wrong passwords, so
        // the backoff can't tell a right password from a wrong one.
        for _ in 0..3 {
            let r = f.check(ip(), "ada", "password-1", &f.wrong_code(now), now);
            assert!(matches!(r, SignInCheck::WrongCredentials));
        }
        let r = f.check(ip(), "ada", "password-1", &f.wrong_code(now), now);
        assert!(matches!(r, SignInCheck::WrongCredentials));
        let r = f.check(ip(), "ada", "password-1", &f.code(now), now);
        assert!(matches!(r, SignInCheck::Throttled { retry_after: 2 }));
        // The fifth wrong code locks the username for 15 minutes.
        now += 2;
        let r = f.check(ip(), "ada", "password-1", &f.wrong_code(now), now);
        assert!(matches!(r, SignInCheck::TotpLocked { retry_after: 900 }));
        let r = f.check(ip(), "ada", "password-1", &f.code(now + 899), now + 899);
        assert!(matches!(r, SignInCheck::TotpLocked { retry_after: 1 }));
        now += 900;
        let r = f.check(ip(), "ada", "password-1", &f.code(now), now);
        assert!(matches!(r, SignInCheck::Ok(_)));
    }

    #[test]
    fn attempts_in_flight_count_against_new_ones() {
        let mut f = fixture();
        // Three attempts for "ada" are being verified elsewhere.
        for key in keys_for(ip(), "ada") {
            f.gate.lock().insert(key, 3);
        }
        let other: IpAddr = "203.0.113.4".parse().unwrap();
        let r = f.check(other, "ada", "password-1", &f.code(NOW), NOW);
        assert!(matches!(r, SignInCheck::Ok(_)), "a fourth may run");
        f.gate.lock().insert(user_key("ada"), 4);
        let r = f.check(other, "ada", "password-1", &f.code(NOW + 30), NOW);
        assert!(matches!(r, SignInCheck::Throttled { retry_after: 2 }));
        assert_eq!(f.gate.pending(&ip_key(other)), 0);
    }

    #[test]
    fn disabled_accounts_are_reported_only_after_both_factors() {
        let mut f = fixture();
        let user = store::find_user_by_name(&f.conn, "ada").unwrap().unwrap();
        store::set_disabled(&f.conn, user.id, true).unwrap();
        let r = f.check(ip(), "ada", "bad-password", "000000", NOW);
        assert!(matches!(r, SignInCheck::WrongCredentials));
        let r = f.check(ip(), "ada", "password-1", &f.code(NOW), NOW);
        assert!(matches!(r, SignInCheck::Disabled));
    }

    #[test]
    fn an_empty_code_is_asked_for_and_never_counted() {
        let mut f = fixture();
        for _ in 0..10 {
            let r = f.check(ip(), "ada", "password-1", "", NOW);
            assert!(matches!(r, SignInCheck::TotpRequired));
        }
        for key in keys_for(ip(), "ada") {
            assert_eq!(
                store::get_throttle(&f.conn, &key).unwrap(),
                Default::default()
            );
        }
        // A wrong password with an empty code is still a wrong password.
        let r = f.check(ip(), "ada", "nope", "", NOW);
        assert!(matches!(r, SignInCheck::WrongCredentials));
        let r = f.check(ip(), "ada", "password-1", &f.code(NOW), NOW);
        assert!(matches!(r, SignInCheck::Ok(_)));
    }

    #[test]
    fn a_directory_that_cannot_answer_counts_as_nothing() {
        let mut f = fixture();
        let keys = keys_for(ip(), "dana");
        let Reserved::Go(reservation, None) =
            reserve(&mut f.conn, &f.gate, keys.clone(), "dana", NOW).unwrap()
        else {
            panic!("an unknown name is reserved without an account");
        };
        let (check, _) = settle(
            &mut f.conn,
            &keys,
            Verified::Unavailable,
            None,
            "",
            false,
            NOW,
            &AuditContext {
                ip: ip(),
                username: "dana".into(),
                web: false,
                directory: true,
            },
        )
        .unwrap();
        drop(reservation);
        assert!(matches!(check, SignInCheck::DirectoryUnavailable));
        for key in &keys {
            assert_eq!(
                store::get_throttle(&f.conn, key).unwrap(),
                Default::default()
            );
        }
    }

    #[test]
    fn ipv6_addresses_are_throttled_by_slash_64() {
        let a: IpAddr = "2001:db8:1:2:aaaa::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
        let c: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert_eq!(ip_key(a), "ip:2001:db8:1:2::/64");
        assert_eq!(ip_key(a), ip_key(b));
        assert_ne!(ip_key(a), ip_key(c));
        assert_eq!(invite_ip_key(b), "invite-ip:2001:db8:1:2::/64");
        let mapped: IpAddr = "::ffff:198.51.100.1".parse().unwrap();
        assert_eq!(ip_key(mapped), ip_key(ip()));
    }
}

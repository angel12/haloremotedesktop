//! Services behind the web admin (plan S2) and the CLI: users and invites,
//! devices, vaults, session settings, first-run setup and `reset-admin`.
//!
//! Every function takes the [`AppState`], runs its database work in one
//! transaction on the blocking pool, and pokes the WebSocket hub where a
//! change affects open streams. None of them check who is asking: the
//! admin UI's session and CSRF checks (S2) come first.

use std::fmt;

use halo_server_api::SignOutReason;
use halo_server_auth::{
    check_password_strength, hash_token, invite_is_usable, new_token, verify_totp, AuthError,
    TotpSecret, INVITE_TTL_SECS,
};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use uuid::Uuid;

use crate::backup::{self, BackupInfo};
use crate::store::{self, Device, ServerSettings, User, VaultStats};
use crate::{AppState, StoreError};

/// `reset-admin` links last a day.
pub const RESET_LINK_TTL_SECS: i64 = 24 * 3600;

#[derive(Debug, thiserror::Error)]
pub enum AdminError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("no such user")]
    NoSuchUser,
    #[error("no such device")]
    NoSuchDevice,
    #[error("no such vault")]
    NoSuchVault,
    #[error("the server must keep at least one admin")]
    LastAdmin,
    #[error("{0} is not an admin")]
    NotAdmin(String),
    #[error("an admin already exists")]
    AdminExists,
    #[error("this link is invalid, used or expired")]
    InvalidLink,
    #[error("that code is wrong; check the time on your phone")]
    WrongCode,
    #[error("passwords need at least {0} characters")]
    WeakPassword(usize),
    #[error("password is too long")]
    PasswordTooLong,
    #[error("a username is required")]
    UsernameRequired,
    #[error("password hashing failed")]
    Hash,
    #[error("backup failed: {0}")]
    Backup(String),
}

impl From<AuthError> for AdminError {
    fn from(err: AuthError) -> Self {
        match err {
            AuthError::WeakPassword { min } => AdminError::WeakPassword(min),
            AuthError::PasswordTooLong => AdminError::PasswordTooLong,
            AuthError::Hash(_) | AuthError::InvalidSecret => AdminError::Hash,
        }
    }
}

impl From<rusqlite::Error> for AdminError {
    fn from(err: rusqlite::Error) -> Self {
        AdminError::Store(StoreError::Sql(err))
    }
}

/// A link to show once (invite, setup or reset). It embeds a secret token,
/// so `Debug` hides it.
#[derive(Clone, PartialEq, Eq)]
pub struct Link {
    pub url: String,
    /// `None` for the first-run setup link (valid until an admin exists).
    pub expires_at: Option<i64>,
}

impl fmt::Debug for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Link")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// `<public_url>/invite/<token>`: the web page where an invited user sets
/// their password and TOTP.
pub fn invite_url(public_url: &str, token: &str) -> String {
    format!("{public_url}/invite/{token}")
}

/// `<public_url>/admin/setup?token=<token>`: first-run and reset-admin page.
pub fn setup_url(public_url: &str, token: &str) -> String {
    format!("{public_url}/admin/setup?token={token}")
}

/// A row of the Users page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSummary {
    pub user: User,
    /// Devices not revoked.
    pub live_devices: u32,
    /// Live vaults the user owns (deleting asks what to do with them).
    pub owned_vaults: u32,
    /// An unused, unexpired invite is outstanding.
    pub invite_pending: bool,
}

/// A row of the Devices page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSummary {
    pub device: Device,
    pub username: String,
}

/// What deleting a user does with the vaults they own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultDisposition {
    /// Delete them (members get `vault_gone`).
    Delete,
    /// Keep them, unreachable until slice 3 can transfer ownership.
    Keep,
}

/// What a setup token is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupTarget {
    /// Create the first admin (choose a username).
    FirstAdmin,
    /// Reset this admin's password and TOTP.
    ResetAdmin { user_id: Uuid, username: String },
}

/// Runs `f` on the blocking pool with `AdminError` as the error type.
async fn db<T: Send + 'static>(
    state: &AppState,
    f: impl FnOnce(&mut Connection) -> Result<T, AdminError> + Send + 'static,
) -> Result<T, AdminError> {
    state.db().run(f).await
}

fn write_tx(conn: &mut Connection) -> Result<Transaction<'_>, AdminError> {
    Ok(conn.transaction_with_behavior(TransactionBehavior::Immediate)?)
}

fn require_user(conn: &Connection, user_id: Uuid) -> Result<User, AdminError> {
    store::get_user(conn, user_id)?.ok_or(AdminError::NoSuchUser)
}

/// Fails with `LastAdmin` if `user` is the only enabled admin (disabled
/// admins can't sign in, so they don't count).
fn guard_last_admin(conn: &Connection, user: &User) -> Result<(), AdminError> {
    if user.is_admin && !user.disabled && store::count_admins(conn, true)? <= 1 {
        return Err(AdminError::LastAdmin);
    }
    Ok(())
}

fn new_invite(
    conn: &Connection,
    user_id: Uuid,
    public_url: &str,
    now: i64,
) -> Result<Link, AdminError> {
    let token = new_token();
    let expires_at = now + INVITE_TTL_SECS;
    store::create_invite(conn, user_id, &token.hash, expires_at)?;
    Ok(Link {
        url: invite_url(public_url, &token.token),
        expires_at: Some(expires_at),
    })
}

/// Adds a user (no password or TOTP yet) and returns their 7-day invite link.
pub async fn create_user(
    state: &AppState,
    username: &str,
    is_admin: bool,
) -> Result<(User, Link), AdminError> {
    let (username, now, url) = (
        username.to_string(),
        state.now(),
        state.public_url().to_string(),
    );
    db(state, move |conn| {
        let tx = write_tx(conn)?;
        let user = store::create_user(&tx, &username, is_admin, now)?;
        let link = new_invite(&tx, user.id, &url, now)?;
        tx.commit()?;
        tracing::info!(user = %user.username, "user created");
        Ok((user, link))
    })
    .await
}

/// Clears the user's password and TOTP, signs out all their devices and
/// admin sessions, and replaces any invite with a fresh one. Refused for the
/// last enabled admin.
pub async fn reissue_invite(state: &AppState, user_id: Uuid) -> Result<Link, AdminError> {
    let (now, url) = (state.now(), state.public_url().to_string());
    let link = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let user = require_user(&tx, user_id)?;
        // Clearing the last enabled admin's credentials would leave no one
        // able to sign in to the admin.
        if user.is_admin && !user.disabled && store::count_admins(&tx, true)? <= 1 {
            return Err(AdminError::LastAdmin);
        }
        store::set_credentials(&tx, user_id, None, None)?;
        store::revoke_user_devices(&tx, user_id, now)?;
        store::delete_admin_sessions_for(&tx, user_id)?;
        store::delete_invites_for(&tx, user_id)?;
        let link = new_invite(&tx, user_id, &url, now)?;
        tx.commit()?;
        Ok(link)
    })
    .await?;
    state.user_signed_out(user_id, SignOutReason::Deleted);
    Ok(link)
}

/// Disables or enables an account. Disabling signs out its streams and admin
/// sessions (its tokens stop working at once); the last admin can't be disabled.
pub async fn set_disabled(
    state: &AppState,
    user_id: Uuid,
    disabled: bool,
) -> Result<(), AdminError> {
    db(state, move |conn| {
        let tx = write_tx(conn)?;
        let user = require_user(&tx, user_id)?;
        if disabled {
            guard_last_admin(&tx, &user)?;
        }
        store::set_disabled(&tx, user_id, disabled)?;
        if disabled {
            store::delete_admin_sessions_for(&tx, user_id)?;
        }
        tx.commit()?;
        Ok(())
    })
    .await?;
    if disabled {
        state.user_signed_out(user_id, SignOutReason::Disabled);
    }
    Ok(())
}

/// Makes or removes an admin; never removes the last one.
pub async fn set_admin(state: &AppState, user_id: Uuid, is_admin: bool) -> Result<(), AdminError> {
    db(state, move |conn| {
        let tx = write_tx(conn)?;
        let user = require_user(&tx, user_id)?;
        if !is_admin {
            guard_last_admin(&tx, &user)?;
            store::delete_admin_sessions_for(&tx, user_id)?;
        }
        store::set_admin(&tx, user_id, is_admin)?;
        tx.commit()?;
        Ok(())
    })
    .await
}

/// Revokes all of the user's devices. Returns how many were live.
pub async fn sign_out_all(state: &AppState, user_id: Uuid) -> Result<usize, AdminError> {
    let now = state.now();
    let devices = db(state, move |conn| {
        let tx = write_tx(conn)?;
        require_user(&tx, user_id)?;
        let devices = store::revoke_user_devices(&tx, user_id, now)?;
        tx.commit()?;
        Ok::<_, AdminError>(devices)
    })
    .await?;
    state.user_signed_out(user_id, SignOutReason::Revoked);
    Ok(devices.len())
}

/// Deletes a user (never the last admin), first deleting or keeping the
/// vaults they own.
pub async fn delete_user(
    state: &AppState,
    user_id: Uuid,
    vaults: VaultDisposition,
) -> Result<(), AdminError> {
    let now = state.now();
    let gone = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let user = require_user(&tx, user_id)?;
        guard_last_admin(&tx, &user)?;
        let mut gone = Vec::new();
        if vaults == VaultDisposition::Delete {
            for vault in store::vaults_owned_by(&tx, user_id)? {
                if let Some(members) = store::delete_vault(&tx, vault, now)? {
                    gone.push((vault, members));
                }
            }
        }
        store::delete_user(&tx, user_id)?;
        tx.commit()?;
        tracing::info!(user = %user.username, ?vaults, "user deleted");
        Ok::<_, AdminError>(gone)
    })
    .await?;
    state.user_signed_out(user_id, SignOutReason::Deleted);
    for (vault, members) in gone {
        state.vault_gone(vault, &members);
    }
    Ok(())
}

/// Every user with device and vault counts, by username.
pub async fn list_users(state: &AppState) -> Result<Vec<UserSummary>, AdminError> {
    let now = state.now();
    db(state, move |conn| {
            let users = store::list_users(conn)?;
            let mut out = Vec::with_capacity(users.len());
            for user in users {
                let (live_devices, owned_vaults, invite_pending): (u32, u32, bool) = conn.query_row(
                    "SELECT
                        (SELECT COUNT(*) FROM devices WHERE user_id = ?1 AND revoked_at IS NULL),
                        (SELECT COUNT(*) FROM vaults WHERE owner_id = ?1 AND deleted_at IS NULL),
                        EXISTS (SELECT 1 FROM invites WHERE user_id = ?1 AND used_at IS NULL AND expires_at > ?2)",
                    rusqlite::params![user.id, now],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?;
                out.push(UserSummary {
                    user,
                    live_devices,
                    owned_vaults,
                    invite_pending,
                });
            }
            Ok(out)
        })
        .await
}

/// Every device, newest first, with its user's name.
pub async fn list_devices(state: &AppState) -> Result<Vec<DeviceSummary>, AdminError> {
    db(state, |conn| {
        let users: std::collections::HashMap<Uuid, String> = store::list_users(conn)?
            .into_iter()
            .map(|u| (u.id, u.username))
            .collect();
        Ok(store::list_devices(conn, None)?
            .into_iter()
            .map(|device| DeviceSummary {
                username: users.get(&device.user_id).cloned().unwrap_or_default(),
                device,
            })
            .collect())
    })
    .await
}

/// Revokes one device and closes its stream.
pub async fn revoke_device(state: &AppState, device_id: Uuid) -> Result<(), AdminError> {
    let now = state.now();
    db(state, move |conn| {
        store::get_device(conn, device_id)?.ok_or(AdminError::NoSuchDevice)?;
        store::revoke_device(conn, device_id, now)?;
        Ok(())
    })
    .await?;
    state.device_signed_out(device_id, SignOutReason::Revoked);
    Ok(())
}

/// Live vaults with owner, record count, size and last change.
pub async fn list_vaults(state: &AppState) -> Result<Vec<VaultStats>, AdminError> {
    db(state, |conn| Ok(store::vault_stats(conn)?)).await
}

/// Deletes a vault (members get `vault_gone`).
pub async fn delete_vault(state: &AppState, vault_id: Uuid) -> Result<(), AdminError> {
    let now = state.now();
    let members = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let members = store::delete_vault(&tx, vault_id, now)?.ok_or(AdminError::NoSuchVault)?;
        tx.commit()?;
        Ok(members)
    })
    .await?;
    state.vault_gone(vault_id, &members);
    Ok(())
}

pub async fn get_settings(state: &AppState) -> Result<ServerSettings, AdminError> {
    db(state, |conn| Ok(store::get_settings(conn)?)).await
}

/// Validates and stores the session settings. New values apply to the next
/// token issued.
pub async fn set_settings(state: &AppState, settings: ServerSettings) -> Result<(), AdminError> {
    db(state, move |conn| Ok(store::set_settings(conn, &settings)?)).await
}

/// While no admin exists: a fresh single-use setup link (replacing earlier
/// ones), for the log at startup. `None` once an admin exists.
pub async fn ensure_setup_link(state: &AppState) -> Result<Option<Link>, AdminError> {
    let url = state.public_url().to_string();
    db(state, move |conn| {
        let tx = write_tx(conn)?;
        if store::count_admins(&tx, false)? > 0 {
            store::delete_first_admin_setup_tokens(&tx)?;
            tx.commit()?;
            return Ok(None);
        }
        store::delete_first_admin_setup_tokens(&tx)?;
        let token = new_token();
        store::create_setup_token(&tx, &token.hash, None, None)?;
        tx.commit()?;
        Ok(Some(Link {
            url: setup_url(&url, &token.token),
            expires_at: None,
        }))
    })
    .await
}

/// A setup-style link that resets an admin's password and TOTP (valid
/// [`RESET_LINK_TTL_SECS`]). Works from the CLI while the server runs.
pub fn reset_admin_link_blocking(
    conn: &mut Connection,
    public_url: &str,
    username: &str,
    now: i64,
) -> Result<Link, AdminError> {
    let tx = write_tx(conn)?;
    let user = store::find_user_by_name(&tx, username)?.ok_or(AdminError::NoSuchUser)?;
    if !user.is_admin {
        return Err(AdminError::NotAdmin(user.username));
    }
    let token = new_token();
    let expires_at = now + RESET_LINK_TTL_SECS;
    store::create_setup_token(&tx, &token.hash, Some(user.id), Some(expires_at))?;
    tx.commit()?;
    Ok(Link {
        url: setup_url(public_url, &token.token),
        expires_at: Some(expires_at),
    })
}

/// [`reset_admin_link_blocking`] on the blocking pool.
pub async fn reset_admin_link(state: &AppState, username: &str) -> Result<Link, AdminError> {
    let (url, username, now) = (
        state.public_url().to_string(),
        username.to_string(),
        state.now(),
    );
    db(state, move |conn| {
        reset_admin_link_blocking(conn, &url, &username, now)
    })
    .await
}

fn setup_target(conn: &Connection, token: &str, now: i64) -> Result<SetupTarget, AdminError> {
    let row = store::find_setup_token(conn, &hash_token(token))?.ok_or(AdminError::InvalidLink)?;
    if row.used_at.is_some() || row.expires_at.is_some_and(|at| now >= at) {
        return Err(AdminError::InvalidLink);
    }
    match row.user_id {
        None if store::count_admins(conn, false)? > 0 => Err(AdminError::InvalidLink),
        None => Ok(SetupTarget::FirstAdmin),
        Some(user_id) => {
            let user = require_user(conn, user_id).map_err(|_| AdminError::InvalidLink)?;
            // Demoted since the link was made: it no longer applies.
            if !user.is_admin {
                return Err(AdminError::InvalidLink);
            }
            Ok(SetupTarget::ResetAdmin {
                user_id,
                username: user.username,
            })
        }
    }
}

/// What a setup link is for, if it's still usable (for the setup page's GET).
pub async fn check_setup_token(state: &AppState, token: &str) -> Result<SetupTarget, AdminError> {
    let (token, now) = (token.to_string(), state.now());
    db(state, move |conn| setup_target(conn, &token, now)).await
}

/// Hashes the password after checking it and the TOTP code; returns the
/// hash and the code's step (recorded as used, so the enrolment code can't
/// sign in afterwards). The hash runs on the hashing pool, with no database
/// connection held.
async fn credentials(
    state: &AppState,
    password: &str,
    totp_secret: &TotpSecret,
    code: &str,
    now: i64,
) -> Result<(String, u64), AdminError> {
    check_password_strength(password)?;
    let step = verify_totp(
        totp_secret.as_bytes(),
        code,
        u64::try_from(now).unwrap_or(0),
    )
    .ok_or(AdminError::WrongCode)?;
    Ok((state.hash_password(password).await?, step))
}

/// Completes a setup link: creates the first admin (`username` required) or
/// resets the linked admin's password and TOTP. The TOTP secret is the one
/// the page showed; `code` proves the user enrolled it.
///
/// A reset also re-enables the admin (a disabled last admin is how a server
/// ends up needing `reset-admin`), signs out their app devices and admin
/// sessions: whoever had the old credentials loses access.
pub async fn complete_setup(
    state: &AppState,
    token: &str,
    username: Option<&str>,
    password: &str,
    totp_secret: &TotpSecret,
    code: &str,
) -> Result<User, AdminError> {
    let now = state.now();
    let (hash, step) = credentials(state, password, totp_secret, code, now).await?;
    let (token, username, secret) = (
        token.to_string(),
        username.map(str::to_string),
        totp_secret.as_bytes().to_vec(),
    );
    let (user, reset) = db(state, move |conn| {
        let tx = write_tx(conn)?;
        let target = setup_target(&tx, &token, now)?;
        if !store::mark_setup_token_used(&tx, &hash_token(&token), now)? {
            return Err(AdminError::InvalidLink);
        }
        let (user, reset) = match target {
            SetupTarget::FirstAdmin => {
                let name = username.ok_or(AdminError::UsernameRequired)?;
                let user = store::create_user(&tx, &name, true, now)?;
                store::delete_first_admin_setup_tokens(&tx)?;
                (user, false)
            }
            SetupTarget::ResetAdmin { user_id, .. } => {
                store::delete_admin_sessions_for(&tx, user_id)?;
                store::revoke_user_devices(&tx, user_id, now)?;
                store::set_disabled(&tx, user_id, false)?;
                (require_user(&tx, user_id)?, true)
            }
        };
        store::set_credentials(&tx, user.id, Some(&hash), Some(&secret))?;
        store::accept_totp_step(&tx, user.id, step)?;
        let user = require_user(&tx, user.id)?;
        tx.commit()?;
        tracing::info!(user = %user.username, "admin set up");
        Ok((user, reset))
    })
    .await?;
    if reset {
        state.user_signed_out(user.id, SignOutReason::Revoked);
    }
    Ok(user)
}

/// The user an invite link is for, if it's usable (for the invite page's GET).
pub async fn invite_target(state: &AppState, token: &str) -> Result<User, AdminError> {
    let (hash, now) = (hash_token(token), state.now());
    db(state, move |conn| {
        let invite = store::find_invite(conn, &hash)?
            .filter(|i| invite_is_usable(i.expires_at, i.used_at, now))
            .ok_or(AdminError::InvalidLink)?;
        require_user(conn, invite.user_id).map_err(|_| AdminError::InvalidLink)
    })
    .await
}

/// Completes an invite: sets the password and TOTP secret (confirmed by
/// `code`) and uses up the link.
pub async fn complete_invite(
    state: &AppState,
    token: &str,
    password: &str,
    totp_secret: &TotpSecret,
    code: &str,
) -> Result<User, AdminError> {
    let now = state.now();
    let (hash, step) = credentials(state, password, totp_secret, code, now).await?;
    let (token_hash, secret) = (hash_token(token), totp_secret.as_bytes().to_vec());
    db(state, move |conn| {
        let tx = write_tx(conn)?;
        let invite = store::find_invite(&tx, &token_hash)?
            .filter(|i| invite_is_usable(i.expires_at, i.used_at, now))
            .ok_or(AdminError::InvalidLink)?;
        if !store::mark_invite_used(&tx, &token_hash, now)? {
            return Err(AdminError::InvalidLink);
        }
        store::set_credentials(&tx, invite.user_id, Some(&hash), Some(&secret))?;
        store::accept_totp_step(&tx, invite.user_id, step)?;
        let user = require_user(&tx, invite.user_id)?;
        tx.commit()?;
        tracing::info!(user = %user.username, "invite completed");
        Ok(user)
    })
    .await
}

/// "Back up now": writes a backup into `<data>/backups` and prunes to
/// `backup_keep`, like the nightly run.
pub async fn backup_now(state: &AppState) -> Result<BackupInfo, AdminError> {
    let (db, dir, now, keep) = (
        state.db().clone(),
        state.data_dir().backups_dir(),
        state.now(),
        state.config().backup_keep as usize,
    );
    tokio::task::spawn_blocking(move || backup::backup_into(&db, &dir, now, keep))
        .await
        .map_err(|e| AdminError::Backup(e.to_string()))?
        .map_err(|e| AdminError::Backup(e.to_string()))
}

/// The newest backup in `<data>/backups` (nightly or manual), if any.
pub async fn last_backup(state: &AppState) -> Result<Option<BackupInfo>, AdminError> {
    let dir = state.data_dir().backups_dir();
    tokio::task::spawn_blocking(move || backup::last_backup(&dir))
        .await
        .map_err(|e| AdminError::Backup(e.to_string()))?
        .map_err(|e| AdminError::Backup(e.to_string()))
}
